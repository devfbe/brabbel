//! Short marimba sounds for people entering and leaving the channel
//! (ADR 0019). They are synthesised, so there are no sound files to ship.

use std::f32::consts::{PI, TAU};

use crate::SAMPLE_RATE;

const LOW_HZ: f32 = 659.26; // E5
const HIGH_HZ: f32 = 880.0; // A5
/// Time between the two strokes.
const STROKE_GAP_SECS: f32 = 0.12;
const LENGTH_SECS: f32 = 0.7;
const ATTACK_SECS: f32 = 0.002;
const FADE_OUT_SECS: f32 = 0.05;
/// Loudest sample of a cue, about -16 dBFS, to stay below speech.
const PEAK: f32 = 0.16;
/// Frequency ratio, amplitude and decay time of the partials. Marimba bars
/// are cut so that their overtones lie near 4 and 10 times the fundamental;
/// these die out quickly and leave a warm, almost pure tone.
const PARTIALS: [(f32, f32, f32); 3] = [(1.0, 1.0, 0.11), (3.93, 0.3, 0.035), (9.5, 0.1, 0.012)];

/// A sound that says what happened without words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cue {
    /// Someone entered the channel: two notes going up.
    Joined,
    /// Someone left the channel: the same notes going down.
    Left,
}

impl Cue {
    /// The whole sound as mono samples at [`SAMPLE_RATE`].
    pub fn render(self) -> Vec<f32> {
        let (first, second) = match self {
            Self::Joined => (LOW_HZ, HIGH_HZ),
            Self::Left => (HIGH_HZ, LOW_HZ),
        };
        let rate = SAMPLE_RATE as f32;
        let mut samples: Vec<f32> = (0..(LENGTH_SECS * rate) as usize)
            .map(|i| {
                let t = i as f32 / rate;
                let fade = ((LENGTH_SECS - t) / FADE_OUT_SECS).min(1.0);
                (stroke(first, t) + stroke(second, t - STROKE_GAP_SECS)) * fade
            })
            .collect();
        let peak = samples.iter().fold(0.0f32, |peak, s| peak.max(s.abs()));
        for sample in &mut samples {
            *sample *= PEAK / peak;
        }
        samples
    }
}

/// One mallet stroke on the bar tuned to `hz`, `t` seconds after the hit.
fn stroke(hz: f32, t: f32) -> f32 {
    if t < 0.0 {
        return 0.0;
    }
    let attack = 0.5 - 0.5 * (PI * (t / ATTACK_SECS).min(1.0)).cos();
    let tone: f32 = PARTIALS
        .iter()
        .map(|(ratio, amplitude, decay)| {
            amplitude * (-t / decay).exp() * (TAU * hz * ratio * t).sin()
        })
        .sum();
    attack * tone
}

/// Plays one cue at a time.
pub(crate) struct CuePlayer {
    joined: Vec<f32>,
    left: Vec<f32>,
    playing: Option<(Cue, usize)>,
}

impl CuePlayer {
    pub fn new() -> Self {
        Self {
            joined: Cue::Joined.render(),
            left: Cue::Left.render(),
            playing: None,
        }
    }

    /// Starts `cue`, unless one is still sounding: many people moving at once
    /// make one sound, not a rattle.
    pub fn play(&mut self, cue: Cue) {
        self.playing.get_or_insert((cue, 0));
    }

    pub fn stop(&mut self) {
        self.playing = None;
    }

    /// Adds the next samples of the current cue to `out`.
    pub fn mix_into(&mut self, out: &mut [f32]) {
        let Some((cue, position)) = &mut self.playing else {
            return;
        };
        let samples = match cue {
            Cue::Joined => &self.joined,
            Cue::Left => &self.left,
        };
        let rest = &samples[*position..];
        for (out, sample) in out.iter_mut().zip(rest) {
            *out += sample;
        }
        *position += out.len();
        if *position >= samples.len() {
            self.playing = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Strength of `hz` in `samples` (one DFT bin).
    fn strength(samples: &[f32], hz: f32) -> f32 {
        let (mut re, mut im) = (0.0, 0.0);
        for (i, s) in samples.iter().enumerate() {
            let phase = TAU * hz * i as f32 / SAMPLE_RATE as f32;
            re += s * phase.cos();
            im += s * phase.sin();
        }
        re.hypot(im)
    }

    /// Whether each stroke's own note is the louder one: (first, second).
    fn notes_rise(cue: Cue) -> (bool, bool) {
        let samples = cue.render();
        let (first, second) = samples.split_at((STROKE_GAP_SECS * SAMPLE_RATE as f32) as usize);
        let second = &second[..first.len()];
        (
            strength(first, LOW_HZ) > strength(first, HIGH_HZ),
            strength(second, HIGH_HZ) > strength(second, LOW_HZ),
        )
    }

    #[test]
    fn joining_goes_up_and_leaving_goes_down() {
        assert_eq!(notes_rise(Cue::Joined), (true, true));
        assert_eq!(notes_rise(Cue::Left), (false, false));
    }

    #[test]
    fn cues_are_quiet_and_start_and_end_without_a_click() {
        for cue in [Cue::Joined, Cue::Left] {
            let samples = cue.render();
            let peak = samples.iter().fold(0.0f32, |p, s| p.max(s.abs()));
            assert!((peak - PEAK).abs() < 1e-4, "{peak}");
            assert!(samples[0].abs() < 1e-3);
            assert!(samples[samples.len() - 1].abs() < 1e-3);
        }
    }

    #[test]
    fn a_cue_plays_once_and_is_not_interrupted() {
        let mut player = CuePlayer::new();
        player.play(Cue::Joined);
        let mut played = Vec::new();
        while player.playing.is_some() {
            let mut out = [0.0; crate::FRAME];
            player.mix_into(&mut out);
            player.play(Cue::Left);
            played.extend(out);
            if played.len() >= player.joined.len() {
                break;
            }
        }
        assert_eq!(played[..player.joined.len()], player.joined);
    }

    #[test]
    fn a_stopped_cue_is_silent() {
        let mut player = CuePlayer::new();
        player.play(Cue::Left);
        player.stop();
        let mut out = [0.0; crate::FRAME];
        player.mix_into(&mut out);
        assert_eq!(out, [0.0; crate::FRAME]);
    }
}
