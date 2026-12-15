//! Capture side: noise suppression, voice activation (ADR 0009) or
//! push-to-talk (ADR 0011), and Opus encoding.

use brabbel_protocol::{TARGET_NORMAL, TARGET_SERVER_LOOPBACK};
use brabbel_session::OutgoingAudio;
use bytes::Bytes;
use nnnoiseless::DenoiseState;

use crate::{Agc, FRAME, NoiseFloor, SAMPLE_RATE, level_db};

/// Frames per Opus packet: 2 × 10 ms keeps latency low at moderate overhead.
const FRAMES_PER_PACKET: usize = 2;
/// Keep transmitting this many frames after the last voiced one.
const HOLD_FRAMES: u32 = 25;
/// Keep transmitting this many frames after the push-to-talk key is released.
const RELEASE_FRAMES: u32 = 5;
const BITRATE: i32 = 48_000;
/// RNNoise works on 16-bit sample values.
const PCM_SCALE: f32 = 32_768.0;

/// What decides when the microphone is sent.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TransmitMode {
    #[default]
    VoiceActivation,
    PushToTalk,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CaptureSettings {
    /// Never transmit while muted.
    pub muted: bool,
    pub noise_suppression: bool,
    /// Signal level above which a frame may count as speech.
    pub threshold_db: f32,
    /// Send to the server loopback target to hear oneself.
    pub loopback: bool,
    pub mode: TransmitMode,
    /// Whether the push-to-talk key or button is held.
    pub talk_pressed: bool,
    /// Level the microphone to a constant loudness.
    pub agc: bool,
    /// Upper limit of the AGC gain in dB.
    pub agc_max_gain_db: f32,
}

impl Default for CaptureSettings {
    fn default() -> Self {
        Self {
            muted: false,
            noise_suppression: true,
            threshold_db: -50.0,
            loopback: false,
            mode: TransmitMode::VoiceActivation,
            talk_pressed: false,
            agc: true,
            agc_max_gain_db: 20.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FrameResult {
    /// Level of the processed frame in dBFS, for the level meter.
    pub level_db: f32,
    pub transmitting: bool,
    pub packet: Option<OutgoingAudio>,
}

/// Turns 10 ms frames of microphone samples into Opus packets.
pub struct CapturePipeline {
    denoise: Box<DenoiseState<'static>>,
    encoder: opus::Encoder,
    scaled: [f32; FRAME],
    denoised: [f32; FRAME],
    agc: Agc,
    noise_floor: NoiseFloor,
    pending: Vec<f32>,
    frame_counter: u64,
    hold: u32,
    transmitting: bool,
    out: Vec<u8>,
}

impl CapturePipeline {
    pub fn new() -> Result<Self, opus::Error> {
        let mut encoder =
            opus::Encoder::new(SAMPLE_RATE, opus::Channels::Mono, opus::Application::Voip)?;
        encoder.set_bitrate(opus::Bitrate::Bits(BITRATE))?;
        encoder.set_vbr(true)?;
        encoder.set_signal(opus::Signal::Voice)?;
        Ok(Self {
            denoise: DenoiseState::new(),
            encoder,
            scaled: [0.0; FRAME],
            denoised: [0.0; FRAME],
            agc: Agc::new(),
            noise_floor: NoiseFloor::new(),
            pending: Vec::with_capacity(FRAME * FRAMES_PER_PACKET),
            frame_counter: 0,
            hold: 0,
            transmitting: false,
            out: vec![0; 1275 * 3],
        })
    }

    /// Current AGC gain in dB, for tests and diagnostics.
    pub fn agc_gain_db(&self) -> f32 {
        self.agc.gain_db()
    }

    /// Processes one frame of samples in [-1, 1].
    pub fn process(&mut self, frame: &[f32; FRAME], settings: &CaptureSettings) -> FrameResult {
        let voice_probability = if settings.noise_suppression {
            for (dst, src) in self.scaled.iter_mut().zip(frame) {
                *dst = src * PCM_SCALE;
            }
            let probability = self.denoise.process_frame(&mut self.denoised, &self.scaled);
            for s in &mut self.denoised {
                *s /= PCM_SCALE;
            }
            Some(probability)
        } else {
            self.denoised.copy_from_slice(frame);
            None
        };
        let level = level_db(&self.denoised);

        let (voiced, hold) = match settings.mode {
            TransmitMode::VoiceActivation => (
                is_speech(level, voice_probability, settings.threshold_db),
                HOLD_FRAMES,
            ),
            TransmitMode::PushToTalk => (settings.talk_pressed, RELEASE_FRAMES),
        };
        let voiced = !settings.muted && voiced;
        let speak = !settings.muted && (voiced || self.hold > 0);
        // RNNoise rates steady tones as voice, so speech must also stand
        // above the background.
        let above_floor = self.noise_floor.is_above(level);
        if !settings.muted {
            self.noise_floor.update(level);
        }
        if settings.agc {
            let agc_speech = !settings.muted
                && above_floor
                && match voice_probability {
                    Some(p) => p >= 0.5,
                    None => level >= settings.threshold_db,
                };
            self.agc
                .process(&mut self.denoised, agc_speech, settings.agc_max_gain_db);
        } else {
            // Switching the AGC on then starts from 0 dB.
            self.agc = Agc::new();
        }
        if voiced {
            self.hold = hold;
        } else {
            self.hold = self.hold.saturating_sub(1);
        }

        let target = if settings.loopback {
            TARGET_SERVER_LOOPBACK
        } else {
            TARGET_NORMAL
        };
        let packet = self.encode(speak, target);
        FrameResult {
            level_db: level,
            transmitting: self.transmitting,
            packet,
        }
    }

    fn encode(&mut self, speak: bool, target: u32) -> Option<OutgoingAudio> {
        let terminator = match (speak, self.transmitting) {
            (false, false) => return None,
            (true, false) => {
                // A fresh encoder state avoids artefacts from the end of the last
                // transmission.
                let _ = self.encoder.reset_state();
                self.transmitting = true;
                false
            }
            (true, true) => false,
            (false, true) => {
                self.transmitting = false;
                true
            }
        };
        self.pending.extend_from_slice(&self.denoised);
        if !terminator && self.pending.len() < FRAME * FRAMES_PER_PACKET {
            return None;
        }

        let frames = (self.pending.len() / FRAME) as u64;
        let result = self.encoder.encode_float(&self.pending, &mut self.out);
        self.pending.clear();
        let frame_number = self.frame_counter;
        self.frame_counter += frames;
        match result {
            Ok(len) => Some(OutgoingAudio {
                frame_number,
                opus: Bytes::copy_from_slice(&self.out[..len]),
                terminator,
                target,
            }),
            Err(err) => {
                tracing::warn!("Opus encoding failed: {err}");
                None
            }
        }
    }
}

/// A frame is speech when it is loud enough and either RNNoise considers it
/// voice or it is clearly above the threshold.
fn is_speech(level_db: f32, voice_probability: Option<f32>, threshold_db: f32) -> bool {
    if level_db < threshold_db {
        return false;
    }
    match voice_probability {
        Some(p) => p >= 0.5 || level_db >= threshold_db + 15.0,
        None => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(amplitude: f32, offset: usize) -> [f32; FRAME] {
        std::array::from_fn(|i| {
            let t = (offset + i) as f32 / SAMPLE_RATE as f32;
            amplitude * (2.0 * std::f32::consts::PI * 220.0 * t).sin()
        })
    }

    fn settings() -> CaptureSettings {
        CaptureSettings {
            noise_suppression: false,
            ..Default::default()
        }
    }

    #[test]
    fn silence_is_not_sent() {
        let mut p = CapturePipeline::new().unwrap();
        for _ in 0..50 {
            let r = p.process(&[0.0; FRAME], &settings());
            assert!(r.packet.is_none() && !r.transmitting);
        }
    }

    #[test]
    fn loud_signal_produces_20ms_packets_then_a_terminator() {
        let mut p = CapturePipeline::new().unwrap();
        let mut packets = Vec::new();
        for i in 0..10 {
            if let Some(pkt) = p.process(&tone(0.5, i * FRAME), &settings()).packet {
                packets.push(pkt);
            }
        }
        assert_eq!(packets.len(), 5);
        let numbers: Vec<_> = packets.iter().map(|p| p.frame_number).collect();
        assert_eq!(numbers, vec![0, 2, 4, 6, 8]);
        assert!(
            packets
                .iter()
                .all(|p| !p.terminator && p.target == TARGET_NORMAL)
        );

        // Silence keeps the gate open for the hold time, then terminates.
        let mut tail = Vec::new();
        for _ in 0..HOLD_FRAMES + 5 {
            if let Some(pkt) = p.process(&[0.0; FRAME], &settings()).packet {
                tail.push(pkt);
            }
        }
        let last = tail.last().unwrap();
        assert!(last.terminator);
        assert_eq!(tail.iter().filter(|p| p.terminator).count(), 1);
        assert!(!p.process(&[0.0; FRAME], &settings()).transmitting);
    }

    #[test]
    fn mute_stops_transmission_immediately() {
        let mut p = CapturePipeline::new().unwrap();
        p.process(&tone(0.5, 0), &settings());
        let muted = CaptureSettings {
            muted: true,
            ..settings()
        };
        let r = p.process(&tone(0.5, FRAME), &muted);
        assert!(r.packet.unwrap().terminator);
        assert!(!r.transmitting);
        assert!(p.process(&tone(0.5, 2 * FRAME), &muted).packet.is_none());
    }

    #[test]
    fn loopback_uses_the_loopback_target() {
        let mut p = CapturePipeline::new().unwrap();
        let s = CaptureSettings {
            loopback: true,
            ..settings()
        };
        p.process(&tone(0.5, 0), &s);
        let pkt = p.process(&tone(0.5, FRAME), &s).packet.unwrap();
        assert_eq!(pkt.target, TARGET_SERVER_LOOPBACK);
    }

    fn push_to_talk(pressed: bool) -> CaptureSettings {
        CaptureSettings {
            mode: TransmitMode::PushToTalk,
            talk_pressed: pressed,
            ..settings()
        }
    }

    #[test]
    fn push_to_talk_ignores_the_level() {
        let mut p = CapturePipeline::new().unwrap();
        for i in 0..10 {
            let r = p.process(&tone(0.5, i * FRAME), &push_to_talk(false));
            assert!(r.packet.is_none() && !r.transmitting);
        }
        // Silence is sent while the key is held.
        let r = p.process(&[0.0; FRAME], &push_to_talk(true));
        assert!(r.transmitting);
        assert!(
            p.process(&[0.0; FRAME], &push_to_talk(true))
                .packet
                .is_some()
        );
    }

    #[test]
    fn push_to_talk_stops_shortly_after_release() {
        let mut p = CapturePipeline::new().unwrap();
        for i in 0..4 {
            p.process(&tone(0.5, i * FRAME), &push_to_talk(true));
        }
        let mut released = Vec::new();
        for i in 0..RELEASE_FRAMES + 3 {
            released.push(p.process(&tone(0.5, i as usize * FRAME), &push_to_talk(false)));
        }
        let stop = released.iter().position(|r| !r.transmitting).unwrap();
        assert_eq!(stop, RELEASE_FRAMES as usize);
        assert!(released[stop].packet.as_ref().unwrap().terminator);
        assert!(released[stop + 1..].iter().all(|r| r.packet.is_none()));
    }

    #[test]
    fn mute_overrides_push_to_talk() {
        let mut p = CapturePipeline::new().unwrap();
        let s = CaptureSettings {
            muted: true,
            ..push_to_talk(true)
        };
        assert!(!p.process(&tone(0.5, 0), &s).transmitting);
    }

    #[test]
    fn speech_decision() {
        assert!(!is_speech(-60.0, Some(1.0), -50.0));
        assert!(is_speech(-40.0, Some(0.9), -50.0));
        assert!(!is_speech(-40.0, Some(0.1), -50.0));
        assert!(is_speech(-30.0, Some(0.1), -50.0));
        assert!(is_speech(-40.0, None, -50.0));
    }

    fn no_agc() -> CaptureSettings {
        CaptureSettings {
            agc: false,
            ..settings()
        }
    }

    #[test]
    fn agc_off_leaves_signal_alone() {
        let mut off = CapturePipeline::new().unwrap();
        let mut on = CapturePipeline::new().unwrap();
        let capped = CaptureSettings {
            agc: true,
            agc_max_gain_db: 0.0,
            ..settings()
        };
        let mut packets = 0;
        for i in 0..300 {
            let frame = tone(0.01, i * FRAME);
            let a = off.process(&frame, &no_agc());
            let b = on.process(&frame, &capped);
            packets += usize::from(a.packet.is_some());
            assert_eq!(a.packet, b.packet);
        }
        assert!(packets > 0);
        assert_eq!(off.agc_gain_db(), 0.0);
    }

    #[test]
    fn meter_level_is_before_agc() {
        let mut p = CapturePipeline::new().unwrap();
        let s = CaptureSettings {
            agc: true,
            agc_max_gain_db: 30.0,
            threshold_db: -60.0,
            ..settings()
        };
        let mut result = None;
        // Ends on a voiced frame.
        for i in 0..290 {
            result = Some(p.process(&syllables(-43.0, i), &s));
        }
        assert!(p.agc_gain_db() > 5.0);
        let expected = level_db(&syllables(-43.0, 289));
        assert!((result.unwrap().level_db - expected).abs() < 1.0);
    }

    #[test]
    fn agc_freezes_on_hold_frames() {
        let mut p = CapturePipeline::new().unwrap();
        let s = CaptureSettings {
            agc: true,
            threshold_db: -50.0,
            ..settings()
        };
        for i in 0..100 {
            p.process(&tone(0.01, i * FRAME), &s);
        }
        let gain = p.agc_gain_db();
        assert!(gain > 0.0);
        // Below the threshold, but still transmitted during the hold time.
        for i in 0..10 {
            let r = p.process(&tone(0.0005, i * FRAME), &s);
            assert!(r.transmitting);
            assert_eq!(p.agc_gain_db(), gain);
        }
    }

    #[test]
    fn muted_frames_freeze_agc() {
        let mut p = CapturePipeline::new().unwrap();
        let s = CaptureSettings {
            agc: true,
            threshold_db: -60.0,
            ..settings()
        };
        for i in 0..100 {
            p.process(&tone(0.01, i * FRAME), &s);
        }
        let gain = p.agc_gain_db();
        assert!(gain > 0.0);
        let muted = CaptureSettings {
            muted: true,
            noise_suppression: true,
            ..s
        };
        for i in 0..100 {
            p.process(&tone(0.01, i * FRAME), &muted);
            assert_eq!(p.agc_gain_db(), gain);
        }
    }

    /// Sum of sines at `freqs` (amplitudes 1/n for the n-th entry), scaled to
    /// an RMS level of `db` dBFS, starting at sample `offset`.
    fn harmonic(freqs: &[f32], db: f32, offset: usize) -> [f32; FRAME] {
        let power: f32 = (1..=freqs.len()).map(|n| 0.5 / (n * n) as f32).sum();
        let scale = 10f32.powf(db / 20.0) / power.sqrt();
        std::array::from_fn(|i| {
            let t = (offset + i) as f32 / SAMPLE_RATE as f32;
            freqs
                .iter()
                .enumerate()
                .map(|(n, f)| (std::f32::consts::TAU * f * t).sin() / (n + 1) as f32)
                .sum::<f32>()
                * scale
        })
    }

    /// Speech-like input for frame `i`: a 150 Hz buzz with harmonics at `db`
    /// dBFS, 200 ms on and 100 ms of silence.
    fn syllables(db: f32, i: usize) -> [f32; FRAME] {
        let freqs: Vec<f32> = (1..=10).map(|n| 150.0 * n as f32).collect();
        if i % 30 < 20 {
            harmonic(&freqs, db, i * FRAME)
        } else {
            [0.0; FRAME]
        }
    }

    /// AGC gain after each frame, with noise suppression and AGC on.
    fn agc_gains(
        threshold_db: f32,
        signal: impl Fn(usize) -> [f32; FRAME],
        frames: usize,
    ) -> Vec<f32> {
        let mut p = CapturePipeline::new().unwrap();
        let s = CaptureSettings {
            threshold_db,
            ..Default::default()
        };
        assert!(s.noise_suppression && s.agc);
        (0..frames)
            .map(|i| {
                p.process(&signal(i), &s);
                p.agc_gain_db()
            })
            .collect()
    }

    /// A steady tone may raise the gain while the floor catches up with it
    /// from -96 dB, then the gain is frozen.
    fn assert_steady_tone_freezes_gain(signal: impl Fn(usize) -> [f32; FRAME]) {
        let gains = agc_gains(-50.0, signal, 1000);
        let last = gains[999];
        assert!(last < 4.0, "{last}");
        assert!(
            gains[199..].iter().all(|&g| g == last),
            "{} -> {last}",
            gains[199]
        );
    }

    #[test]
    fn steady_buzz_does_not_raise_gain_with_noise_suppression() {
        let freqs: Vec<f32> = (1..=6).map(|n| 120.0 * n as f32).collect();
        assert_steady_tone_freezes_gain(|i| harmonic(&freqs, -56.0, i * FRAME));
    }

    #[test]
    fn steady_whine_does_not_raise_gain_with_noise_suppression() {
        assert_steady_tone_freezes_gain(|i| harmonic(&[1000.0], -63.0, i * FRAME));
    }

    #[test]
    fn quiet_syllables_raise_gain_with_noise_suppression() {
        // Below the threshold, so only RNNoise marks it as speech.
        let gain = agc_gains(-35.0, |i| syllables(-45.0, i), 1000)[999];
        assert!(gain > 5.0, "{gain}");
    }

    #[test]
    fn agc_starts_from_zero_when_switched_back_on() {
        let mut p = CapturePipeline::new().unwrap();
        let on = CaptureSettings {
            agc: true,
            threshold_db: -60.0,
            ..settings()
        };
        for i in 0..300 {
            p.process(&syllables(-43.0, i), &on);
        }
        assert!(p.agc_gain_db() > 5.0);
        p.process(&syllables(-43.0, 300), &no_agc());
        // Below the threshold, so not AGC speech: the gain cannot move.
        p.process(&tone(0.0001, 301 * FRAME), &on);
        assert_eq!(p.agc_gain_db(), 0.0);
    }

    #[test]
    fn noise_suppression_runs() {
        let mut p = CapturePipeline::new().unwrap();
        let s = CaptureSettings::default();
        for i in 0..20 {
            let r = p.process(&tone(0.3, i * FRAME), &s);
            assert!(r.level_db.is_finite());
        }
    }
}
