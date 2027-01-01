//! Playback side: a jitter buffer and Opus decoder per speaker, and a mixer.
//!
//! Time is counted in 10 ms ticks: every call to [`Mixer::mix`] produces one
//! frame. Packets are ordered by their frame number, so reordering and loss
//! on UDP are handled here; lost frames are concealed by Opus PLC.

use std::collections::{BTreeMap, HashMap, VecDeque};

use brabbel_session::IncomingAudio;
use bytes::Bytes;

use crate::cue::CuePlayer;
use crate::{Cue, FRAME, SAMPLE_RATE};

/// Packets buffered before playout starts (2 × 20 ms).
const PREBUFFER_PACKETS: usize = 2;
/// Start anyway after this many ticks, so short utterances are not delayed.
const PREBUFFER_MAX_TICKS: u32 = 6;
/// Beyond this many buffered packets the buffer drops the oldest to catch up.
const MAX_BUFFERED_PACKETS: usize = 10;
/// Conceal at most this many missing frames; larger gaps are skipped.
const MAX_CONCEALED_FRAMES: u64 = 5;
/// After an underrun, conceal this many frames before going silent.
const UNDERRUN_CONCEALED_FRAMES: u32 = 3;
/// Frame numbers this far from the expected one mean the stream restarted.
const RESET_DISTANCE: u64 = 300;
/// Speakers without packets for this long are dropped.
const IDLE_TICKS: u32 = 500;
/// A speaker counts as talking for this long after its last real audio.
const TALKING_HOLD_TICKS: u32 = 20;
/// Largest Opus packet duration (120 ms).
const MAX_PACKET_SAMPLES: usize = 5760;

struct Packet {
    opus: Bytes,
    terminator: bool,
}

struct Speaker {
    decoder: opus::Decoder,
    packets: BTreeMap<u64, Packet>,
    next_frame: Option<u64>,
    decoded: VecDeque<f32>,
    playing: bool,
    waiting_ticks: u32,
    idle_ticks: u32,
    concealed_in_row: u32,
    ended: bool,
    volume: f32,
    ticks_since_audio: u32,
    talking: bool,
}

impl Speaker {
    fn new() -> Result<Self, opus::Error> {
        Ok(Self {
            decoder: opus::Decoder::new(SAMPLE_RATE, opus::Channels::Mono)?,
            packets: BTreeMap::new(),
            next_frame: None,
            decoded: VecDeque::with_capacity(MAX_PACKET_SAMPLES),
            playing: false,
            waiting_ticks: 0,
            idle_ticks: 0,
            concealed_in_row: 0,
            ended: false,
            volume: 1.0,
            ticks_since_audio: u32::MAX,
            talking: false,
        })
    }

    fn push(&mut self, audio: IncomingAudio) {
        self.idle_ticks = 0;
        self.volume = audio.volume;
        if let Some(next) = self.next_frame {
            if audio.frame_number.abs_diff(next) > RESET_DISTANCE {
                self.reset();
            } else if audio.frame_number < next {
                return; // Too late, already played or concealed.
            }
        }
        if self.ended && self.packets.is_empty() && self.decoded.is_empty() {
            // A new transmission after the previous one ended.
            self.reset();
        }
        self.ended = false;
        self.packets.insert(
            audio.frame_number,
            Packet {
                opus: audio.opus,
                terminator: audio.terminator,
            },
        );
    }

    fn reset(&mut self) {
        self.packets.clear();
        self.decoded.clear();
        self.next_frame = None;
        self.playing = false;
        self.waiting_ticks = 0;
        self.concealed_in_row = 0;
        self.ended = false;
        let _ = self.decoder.reset_state();
    }

    fn should_start(&self) -> bool {
        self.packets.len() >= PREBUFFER_PACKETS
            || self.packets.values().any(|p| p.terminator)
            || self.waiting_ticks >= PREBUFFER_MAX_TICKS
    }

    /// Adds one frame of this speaker's audio to `out`.
    fn mix_into(&mut self, out: &mut [f32; FRAME], scratch: &mut [f32], gain: f32) {
        self.idle_ticks = self.idle_ticks.saturating_add(1);
        self.ticks_since_audio = self.ticks_since_audio.saturating_add(1);

        if !self.playing {
            if self.packets.is_empty() {
                return;
            }
            if !self.should_start() {
                self.waiting_ticks += 1;
                return;
            }
            self.playing = true;
            self.next_frame = self.packets.keys().next().copied();
        }

        while self.packets.len() > MAX_BUFFERED_PACKETS {
            // The sender's clock runs faster than ours or a burst arrived:
            // drop the oldest audio to keep latency bounded.
            if let Some((frame, _)) = self.packets.pop_first() {
                self.next_frame = Some(frame + 1);
            }
        }

        while self.decoded.len() < FRAME {
            if !self.decode_next(scratch) {
                break;
            }
        }

        if self.decoded.len() < FRAME {
            // Nothing left to play.
            self.decoded.clear();
            self.playing = false;
            self.waiting_ticks = 0;
            return;
        }
        let scale = self.volume * gain;
        for sample in out.iter_mut() {
            *sample += self.decoded.pop_front().unwrap_or(0.0) * scale;
        }
    }

    /// Decodes or conceals the next chunk of audio. Returns false when there is
    /// nothing more to produce for now.
    fn decode_next(&mut self, scratch: &mut [f32]) -> bool {
        let Some(next) = self.next_frame else {
            return false;
        };
        match self.packets.first_key_value().map(|(&k, _)| k) {
            Some(frame) if frame <= next => {
                let packet = self.packets.pop_first().map(|(_, p)| p);
                let Some(packet) = packet else { return false };
                let samples = match self.decoder.decode_float(&packet.opus, scratch, false) {
                    Ok(n) => n,
                    Err(err) => {
                        tracing::debug!("dropping undecodable packet: {err}");
                        self.next_frame = Some(frame + 1);
                        return true;
                    }
                };
                self.decoded.extend(&scratch[..samples]);
                self.next_frame = Some(frame + (samples / FRAME).max(1) as u64);
                self.concealed_in_row = 0;
                self.ticks_since_audio = 0;
                if packet.terminator {
                    self.ended = true;
                }
                true
            }
            Some(frame) => {
                if frame - next > MAX_CONCEALED_FRAMES {
                    // Too much is missing to conceal sensibly; skip ahead.
                    self.next_frame = Some(frame);
                    return true;
                }
                self.conceal(scratch);
                self.next_frame = Some(next + 1);
                true
            }
            None if self.ended => false,
            None => {
                if self.concealed_in_row >= UNDERRUN_CONCEALED_FRAMES {
                    return false;
                }
                self.concealed_in_row += 1;
                self.conceal(scratch);
                self.next_frame = Some(next + 1);
                true
            }
        }
    }

    fn conceal(&mut self, scratch: &mut [f32]) {
        match self.decoder.decode_float(&[], &mut scratch[..FRAME], false) {
            Ok(n) => self.decoded.extend(&scratch[..n]),
            Err(_) => self.decoded.extend([0.0; FRAME]),
        }
    }

    fn is_finished(&self) -> bool {
        self.idle_ticks > IDLE_TICKS
    }

    fn update_talking(&mut self) -> Option<bool> {
        let talking = self.ticks_since_audio < TALKING_HOLD_TICKS && !self.ended
            || (self.ended && !self.decoded.is_empty());
        (talking != self.talking).then(|| {
            self.talking = talking;
            talking
        })
    }
}

/// A change in whether a user is audibly talking.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TalkingChange {
    pub session: u32,
    pub talking: bool,
}

/// Mixes all speakers and the cues into one stream.
pub struct Mixer {
    speakers: HashMap<u32, Speaker>,
    /// Local per-user gain by session; outlives the speaker entries.
    gains: HashMap<u32, f32>,
    cues: CuePlayer,
    scratch: Vec<f32>,
}

impl Default for Mixer {
    fn default() -> Self {
        Self::new()
    }
}

impl Mixer {
    pub fn new() -> Self {
        Self {
            speakers: HashMap::new(),
            gains: HashMap::new(),
            cues: CuePlayer::new(),
            scratch: vec![0.0; MAX_PACKET_SAMPLES],
        }
    }

    /// Sets the local gain for `session` (1.0 = unchanged, 0.0 = muted).
    pub fn set_gain(&mut self, session: u32, gain: f32) {
        self.gains.insert(session, gain);
    }

    /// Replaces all local gains.
    pub fn replace_gains(&mut self, gains: &HashMap<u32, f32>) {
        self.gains.clone_from(gains);
    }

    /// Plays `cue` over the speakers, unless another one is still sounding.
    pub fn play_cue(&mut self, cue: Cue) {
        self.cues.play(cue);
    }

    pub fn push(&mut self, audio: IncomingAudio) {
        let session = audio.session;
        let speaker = match self.speakers.entry(session) {
            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::hash_map::Entry::Vacant(e) => match Speaker::new() {
                Ok(s) => e.insert(s),
                Err(err) => {
                    tracing::warn!("could not create Opus decoder: {err}");
                    return;
                }
            },
        };
        speaker.push(audio);
    }

    /// Drops all buffered audio, e.g. when deafened.
    pub fn clear(&mut self, changes: &mut Vec<TalkingChange>) {
        for (&session, speaker) in &self.speakers {
            if speaker.talking {
                changes.push(TalkingChange {
                    session,
                    talking: false,
                });
            }
        }
        self.speakers.clear();
        self.cues.stop();
    }

    /// Produces the next 10 ms of mixed audio and appends talking changes.
    pub fn mix(&mut self, out: &mut [f32; FRAME], changes: &mut Vec<TalkingChange>) {
        out.fill(0.0);
        for (&session, speaker) in &mut self.speakers {
            let gain = self.gains.get(&session).copied().unwrap_or(1.0);
            speaker.mix_into(out, &mut self.scratch, gain);
            if let Some(talking) = speaker.update_talking() {
                changes.push(TalkingChange { session, talking });
            }
        }
        self.speakers.retain(|&session, speaker| {
            if !speaker.is_finished() {
                return true;
            }
            if speaker.talking {
                changes.push(TalkingChange {
                    session,
                    talking: false,
                });
            }
            false
        });
        self.cues.mix_into(out);
        for sample in out.iter_mut() {
            *sample = soft_clip(*sample);
        }
    }
}

/// Linear up to ±0.9, then smoothly limited to ±1.
fn soft_clip(x: f32) -> f32 {
    const KNEE: f32 = 0.9;
    let a = x.abs();
    if a <= KNEE {
        x
    } else {
        let over = (a - KNEE) / (1.0 - KNEE);
        (KNEE + (1.0 - KNEE) * over.tanh()).copysign(x)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Encodes `packets` 20 ms packets of a tone.
    fn encode_stream(packets: usize) -> Vec<Bytes> {
        let mut enc =
            opus::Encoder::new(SAMPLE_RATE, opus::Channels::Mono, opus::Application::Voip).unwrap();
        let mut out = vec![0u8; 4000];
        (0..packets)
            .map(|p| {
                let pcm: Vec<f32> = (0..2 * FRAME)
                    .map(|i| {
                        let t = (p * 2 * FRAME + i) as f32 / SAMPLE_RATE as f32;
                        0.5 * (2.0 * std::f32::consts::PI * 440.0 * t).sin()
                    })
                    .collect();
                let n = enc.encode_float(&pcm, &mut out).unwrap();
                Bytes::copy_from_slice(&out[..n])
            })
            .collect()
    }

    fn audio(session: u32, frame: u64, opus: Bytes, terminator: bool) -> IncomingAudio {
        IncomingAudio {
            session,
            frame_number: frame,
            opus,
            terminator,
            volume: 1.0,
        }
    }

    fn run(mixer: &mut Mixer, ticks: usize) -> (Vec<f32>, Vec<TalkingChange>) {
        let mut all = Vec::new();
        let mut changes = Vec::new();
        let mut out = [0.0; FRAME];
        for _ in 0..ticks {
            mixer.mix(&mut out, &mut changes);
            all.extend_from_slice(&out);
        }
        (all, changes)
    }

    #[test]
    fn plays_a_transmission_and_reports_talking() {
        let mut mixer = Mixer::new();
        let stream = encode_stream(10);
        let last = stream.len() - 1;
        for (i, p) in stream.into_iter().enumerate() {
            mixer.push(audio(3, i as u64 * 2, p, i == last));
        }
        let (samples, changes) = run(&mut mixer, 40);
        let energy: f32 = samples[..20 * FRAME].iter().map(|s| s * s).sum();
        assert!(energy > 100.0, "expected audible output, energy {energy}");
        assert_eq!(
            changes,
            vec![
                TalkingChange {
                    session: 3,
                    talking: true
                },
                TalkingChange {
                    session: 3,
                    talking: false
                }
            ]
        );
        assert!(samples[25 * FRAME..].iter().all(|&s| s == 0.0));
    }

    #[test]
    fn a_cue_is_mixed_without_counting_as_talking() {
        let mut mixer = Mixer::new();
        mixer.play_cue(Cue::Joined);
        let (samples, changes) = run(&mut mixer, 100);
        assert!(samples.iter().any(|s| s.abs() > 0.1));
        assert!(changes.is_empty());

        mixer.play_cue(Cue::Left);
        mixer.clear(&mut Vec::new());
        let (samples, _) = run(&mut mixer, 100);
        assert!(samples.iter().all(|&s| s == 0.0));
    }

    #[test]
    fn waits_for_prebuffer() {
        let mut mixer = Mixer::new();
        let stream = encode_stream(2);
        mixer.push(audio(1, 0, stream[0].clone(), false));
        let (samples, _) = run(&mut mixer, 1);
        assert!(samples.iter().all(|&s| s == 0.0));
        mixer.push(audio(1, 2, stream[1].clone(), false));
        let (samples, _) = run(&mut mixer, 1);
        assert!(samples.iter().any(|&s| s != 0.0));
    }

    #[test]
    fn reordered_and_lost_packets_still_play() {
        let mut mixer = Mixer::new();
        let stream = encode_stream(8);
        // Packet 3 is lost, 5 and 4 swapped.
        for i in [0usize, 1, 2, 5, 4, 6, 7] {
            mixer.push(audio(1, i as u64 * 2, stream[i].clone(), i == 7));
        }
        let (samples, _) = run(&mut mixer, 16);
        // All 16 frames produce audio: the lost 20 ms are concealed.
        for (tick, chunk) in samples.chunks(FRAME).enumerate() {
            assert!(chunk.iter().any(|&s| s != 0.0), "silent tick {tick}");
        }
    }

    #[test]
    fn late_packets_are_dropped() {
        let mut mixer = Mixer::new();
        let stream = encode_stream(4);
        for i in 0..3 {
            mixer.push(audio(1, i * 2, stream[i as usize].clone(), false));
        }
        run(&mut mixer, 6);
        // Packet 0 again, long after it was played.
        mixer.push(audio(1, 0, stream[0].clone(), false));
        let speaker = &mixer.speakers[&1];
        assert!(speaker.packets.is_empty());
    }

    #[test]
    fn two_speakers_are_mixed() {
        let mut mixer = Mixer::new();
        let stream = encode_stream(4);
        for (i, p) in stream.iter().enumerate() {
            mixer.push(audio(1, i as u64 * 2, p.clone(), false));
            mixer.push(audio(2, 100 + i as u64 * 2, p.clone(), false));
        }
        let (samples, changes) = run(&mut mixer, 4);
        assert!(samples.iter().all(|s| s.abs() <= 1.0));
        assert_eq!(changes.iter().filter(|c| c.talking).count(), 2);
    }

    #[test]
    fn idle_speakers_are_removed() {
        let mut mixer = Mixer::new();
        let stream = encode_stream(2);
        mixer.push(audio(1, 0, stream[0].clone(), false));
        mixer.push(audio(1, 2, stream[1].clone(), false));
        let (_, changes) = run(&mut mixer, IDLE_TICKS as usize + 2);
        assert!(mixer.speakers.is_empty());
        assert_eq!(changes.last().map(|c| c.talking), Some(false));
    }

    #[test]
    fn soft_clip_is_bounded_and_monotonic() {
        assert_eq!(soft_clip(0.5), 0.5);
        assert!(soft_clip(3.0) <= 1.0 && soft_clip(3.0) > soft_clip(1.0));
        assert_eq!(soft_clip(-3.0), -soft_clip(3.0));
    }

    fn peak_with_gain(gain: Option<f32>) -> (f32, Vec<TalkingChange>) {
        let mut mixer = Mixer::new();
        if let Some(g) = gain {
            mixer.set_gain(7, g);
        }
        for (i, p) in encode_stream(10).into_iter().enumerate() {
            mixer.push(audio(7, i as u64 * 2, p, false));
        }
        let (samples, changes) = run(&mut mixer, 10);
        (samples.iter().fold(0.0, |m, s| s.abs().max(m)), changes)
    }

    #[test]
    fn user_gain_scales_the_output() {
        let (full, _) = peak_with_gain(Some(1.0));
        let (half, _) = peak_with_gain(Some(0.5));
        assert!(full > 0.1);
        assert!((half / full - 0.5).abs() < 0.025, "{half} vs {full}");
    }

    #[test]
    fn zero_gain_is_silent_but_still_reports_talking() {
        let (peak, changes) = peak_with_gain(Some(0.0));
        assert_eq!(peak, 0.0);
        assert!(changes.iter().any(|c| c.session == 7 && c.talking));
    }

    #[test]
    fn gain_above_one_stays_within_full_scale() {
        let mut mixer = Mixer::new();
        mixer.set_gain(1, 2.0);
        let mut enc =
            opus::Encoder::new(SAMPLE_RATE, opus::Channels::Mono, opus::Application::Voip).unwrap();
        let mut buf = vec![0u8; 4000];
        for p in 0..10usize {
            let pcm: Vec<f32> = (0..2 * FRAME)
                .map(|i| {
                    let t = (p * 2 * FRAME + i) as f32 / SAMPLE_RATE as f32;
                    0.95 * (2.0 * std::f32::consts::PI * 440.0 * t).sin()
                })
                .collect();
            let n = enc.encode_float(&pcm, &mut buf).unwrap();
            mixer.push(audio(
                1,
                p as u64 * 2,
                Bytes::copy_from_slice(&buf[..n]),
                false,
            ));
        }
        let (samples, _) = run(&mut mixer, 10);
        assert!(samples.iter().any(|s| s.abs() > 0.9));
        assert!(samples.iter().all(|s| (-1.0..=1.0).contains(s)));
    }

    #[test]
    fn gain_set_before_first_packet_applies() {
        let (full, _) = peak_with_gain(None);
        let (muted, _) = peak_with_gain(Some(0.0));
        assert!(full > 0.1);
        assert_eq!(muted, 0.0);
    }

    #[test]
    fn gain_survives_an_idle_speaker_being_dropped() {
        let mut mixer = Mixer::new();
        mixer.set_gain(1, 0.0);
        let stream = encode_stream(2);
        mixer.push(audio(1, 0, stream[0].clone(), false));
        mixer.push(audio(1, 2, stream[1].clone(), false));
        run(&mut mixer, IDLE_TICKS as usize + 2);
        assert!(mixer.speakers.is_empty());
        mixer.push(audio(1, 100, stream[0].clone(), false));
        mixer.push(audio(1, 102, stream[1].clone(), false));
        let (samples, _) = run(&mut mixer, 4);
        assert!(samples.iter().all(|&s| s == 0.0));
    }
}
