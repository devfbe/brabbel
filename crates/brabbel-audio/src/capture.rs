//! Capture side: noise suppression, voice activation (ADR 0009) or
//! push-to-talk (ADR 0011), and Opus encoding.

use brabbel_protocol::{TARGET_NORMAL, TARGET_SERVER_LOOPBACK};
use brabbel_session::OutgoingAudio;
use bytes::Bytes;
use nnnoiseless::DenoiseState;

use crate::{FRAME, SAMPLE_RATE, level_db};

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
            pending: Vec::with_capacity(FRAME * FRAMES_PER_PACKET),
            frame_counter: 0,
            hold: 0,
            transmitting: false,
            out: vec![0; 1275 * 3],
        })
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
