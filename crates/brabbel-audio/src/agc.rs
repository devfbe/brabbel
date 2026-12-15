//! Automatic gain control for the microphone.
//!
//! The caller decides which frames are speech. On speech frames the gain
//! moves towards the value that brings the frame to [`AGC_TARGET_DB`]
//! (RMS dBFS), clamped to `0 ..= max_gain_db`. It falls by up to
//! [`FALL_DB_PER_FRAME`] (2 dB per 10 ms frame, so a loud burst is tamed
//! within about 100 ms) and rises by at most [`RISE_DB_PER_FRAME`]
//! (0.06 dB per frame, 6 dB/s). On other frames the gain is frozen, so
//! pauses never pull up room noise. The gain is ramped linearly across each
//! frame, and a per-frame peak limiter keeps the output within +-0.98
//! without added latency.

use crate::{FRAME, level_db};

/// Level the AGC aims for, in dBFS RMS.
pub const AGC_TARGET_DB: f32 = -20.0;
const FALL_DB_PER_FRAME: f32 = 2.0;
const RISE_DB_PER_FRAME: f32 = 0.06;
const PEAK_LIMIT: f32 = 0.98;

pub struct Agc {
    gain_db: f32,
    /// Linear gain at the end of the previous frame, including the limiter.
    last_gain: f32,
}

impl Default for Agc {
    fn default() -> Self {
        Self::new()
    }
}

impl Agc {
    pub fn new() -> Self {
        Self {
            gain_db: 0.0,
            last_gain: 1.0,
        }
    }

    pub fn gain_db(&self) -> f32 {
        self.gain_db
    }

    pub fn process(&mut self, frame: &mut [f32; FRAME], speech: bool, max_gain_db: f32) {
        for s in frame.iter_mut() {
            if !s.is_finite() {
                *s = 0.0;
            }
        }
        let max_gain_db = if max_gain_db.is_finite() {
            max_gain_db.max(0.0)
        } else {
            0.0
        };

        if speech {
            let wanted = AGC_TARGET_DB - level_db(frame);
            if wanted.is_finite() {
                let wanted = wanted.clamp(0.0, max_gain_db);
                self.gain_db = if wanted < self.gain_db {
                    wanted.max(self.gain_db - FALL_DB_PER_FRAME)
                } else {
                    wanted.min(self.gain_db + RISE_DB_PER_FRAME)
                };
            }
        }
        self.gain_db = self.gain_db.clamp(0.0, max_gain_db);

        let mut end = 10f32.powf(self.gain_db / 20.0);
        let peak = frame.iter().fold(0.0f32, |p, s| p.max(s.abs()));
        let mut start = self.last_gain;
        if peak > 0.0 {
            let limit = PEAK_LIMIT / peak;
            end = end.min(limit);
            start = start.min(limit);
        }

        let step = (end - start) / FRAME as f32;
        for (i, s) in frame.iter_mut().enumerate() {
            let g = start + step * (i + 1) as f32;
            *s = (*s * g).clamp(-1.0, 1.0);
        }
        self.last_gain = end;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    fn tone(amplitude: f32) -> [f32; FRAME] {
        let mut f = [0.0; FRAME];
        for (i, s) in f.iter_mut().enumerate() {
            // 220 Hz at 48 kHz: 480 samples hold a whole number of periods.
            *s = amplitude * (TAU * 220.0 * i as f32 / 48_000.0).sin();
        }
        f
    }

    fn run(agc: &mut Agc, amplitude: f32, speech: bool, max: f32, frames: usize) -> [f32; FRAME] {
        let mut out = tone(amplitude);
        for _ in 0..frames {
            out = tone(amplitude);
            agc.process(&mut out, speech, max);
        }
        out
    }

    #[test]
    fn quiet_speech_reaches_target() {
        let mut agc = Agc::new();
        let out = run(&mut agc, 0.01, true, 30.0, 500);
        assert!(
            (level_db(&out) - AGC_TARGET_DB).abs() < 2.0,
            "{}",
            level_db(&out)
        );
    }

    #[test]
    fn gain_is_capped_by_max() {
        let mut agc = Agc::new();
        run(&mut agc, 0.001, true, 20.0, 1000);
        assert!(agc.gain_db() <= 20.0 + 1e-3);
    }

    #[test]
    fn silence_freezes_gain() {
        let mut agc = Agc::new();
        run(&mut agc, 0.01, true, 30.0, 300);
        let g = agc.gain_db();
        assert!(g > 1.0);
        run(&mut agc, 0.0001, false, 30.0, 3000);
        assert!((agc.gain_db() - g).abs() < 1e-6);
    }

    #[test]
    fn never_rises_without_speech() {
        let mut agc = Agc::new();
        run(&mut agc, 0.01, false, 30.0, 3000);
        assert_eq!(agc.gain_db(), 0.0);
    }

    #[test]
    fn loud_burst_lowers_gain_fast() {
        let mut agc = Agc::new();
        for _ in 0..2000 {
            let mut f = tone(0.01);
            agc.process(&mut f, true, 20.0);
        }
        let before = agc.gain_db();
        assert!(before > 19.0, "{before}");
        for _ in 0..10 {
            let mut f = tone(0.5);
            agc.process(&mut f, true, 20.0);
            assert!(f.iter().all(|s| s.abs() <= 1.0));
        }
        assert!(agc.gain_db() <= before - 10.0, "{}", agc.gain_db());
    }

    #[test]
    fn zero_max_gain_never_amplifies() {
        let mut agc = Agc::new();
        for _ in 0..500 {
            let input = tone(0.01);
            let mut f = input;
            agc.process(&mut f, true, 0.0);
            for (o, i) in f.iter().zip(input.iter()) {
                assert!((o - i).abs() < 1e-6);
            }
        }
    }

    #[test]
    fn extreme_input_stays_bounded() {
        let mut agc = Agc::new();
        let square: [f32; FRAME] = std::array::from_fn(|i| if i % 2 == 0 { 1.0 } else { -1.0 });
        for base in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut f = [base; FRAME];
            agc.process(&mut f, true, 30.0);
            assert!(f.iter().all(|s| s.is_finite() && s.abs() <= 1.0));
            assert!(agc.gain_db().is_finite());
        }
        for _ in 0..5 {
            let mut f = square;
            agc.process(&mut f, true, 30.0);
            assert!(f.iter().all(|s| s.is_finite() && s.abs() <= 1.0));
            assert!(agc.gain_db().is_finite());
        }
    }

    #[test]
    fn gain_changes_without_steps() {
        let mut agc = Agc::new();
        let mut prev: Option<f32> = None;
        for _ in 0..40 {
            let input = tone(0.01);
            let mut f = input;
            agc.process(&mut f, true, 30.0);
            for (o, i) in f.iter().zip(input.iter()) {
                if i.abs() < 1e-3 {
                    continue;
                }
                let g_db = 20.0 * (o / i).log10();
                if let Some(p) = prev {
                    assert!((g_db - p).abs() <= 0.5, "{p} -> {g_db}");
                }
                prev = Some(g_db);
            }
        }
        assert!(agc.gain_db() > 1.0);
    }
}
