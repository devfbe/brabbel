//! Automatic gain control for the microphone.
//!
//! The caller decides which frames are speech. On speech frames the gain
//! moves towards the value that brings the frame to [`AGC_TARGET_DB`]
//! (RMS dBFS), clamped to `0 ..= max_gain_db`. It falls by up to
//! [`FALL_DB_PER_FRAME`] (2 dB per 10 ms frame, so a loud burst is tamed
//! within about 100 ms) and rises by at most [`RISE_DB_PER_FRAME`]
//! (0.06 dB per frame, 6 dB/s). On other frames the gain is frozen, so it
//! does not rise in pauses; only a steady sound that starts in a pause can
//! raise it by a few dB once, until [`NoiseFloor`] has caught up with it.
//! The gain is ramped linearly across each frame, and a per-frame peak
//! limiter keeps the output within +-0.98 without added latency. Because the
//! limiter has no look-ahead, a loud onset can step the gain at the start of
//! its frame.
//!
//! The processor is never a passthrough: even at 0 dB it limits peaks and
//! replaces non-finite samples. Callers must skip it when the AGC is off.
//!
//! [`NoiseFloor`] tracks the background level, so that the caller can
//! refuse to count steady tones (hum, whine) as speech: a frame must stand
//! [`AGC_FLOOR_MARGIN_DB`] above the floor.

use crate::{FRAME, level_db};

/// Level the AGC aims for, in dBFS RMS.
pub const AGC_TARGET_DB: f32 = -20.0;
const FALL_DB_PER_FRAME: f32 = 2.0;
const RISE_DB_PER_FRAME: f32 = 0.06;
const PEAK_LIMIT: f32 = 0.98;

/// How far above the noise floor a frame must be to count as AGC speech.
pub const AGC_FLOOR_MARGIN_DB: f32 = 10.0;
const FLOOR_INITIAL_DB: f32 = -96.0;
/// Reaches a steady tone within about 1-2 s; a word gap pulls it down again.
const FLOOR_RISE_DB_PER_FRAME: f32 = 0.5;

/// Slow tracker of the background level in dBFS: it follows a falling level
/// at once and rises by at most 0.5 dB per frame.
pub struct NoiseFloor {
    floor_db: f32,
}

impl Default for NoiseFloor {
    fn default() -> Self {
        Self::new()
    }
}

impl NoiseFloor {
    pub fn new() -> Self {
        Self {
            floor_db: FLOOR_INITIAL_DB,
        }
    }

    pub fn floor_db(&self) -> f32 {
        self.floor_db
    }

    /// Feeds one frame's level in dBFS.
    pub fn update(&mut self, level_db: f32) {
        if level_db.is_nan() {
            return;
        }
        self.floor_db = if level_db < self.floor_db {
            level_db
        } else {
            level_db.min(self.floor_db + FLOOR_RISE_DB_PER_FRAME)
        };
    }

    /// Whether `level_db` stands clearly above the floor.
    pub fn is_above(&self, level_db: f32) -> bool {
        level_db >= self.floor_db + AGC_FLOOR_MARGIN_DB
    }
}

/// Automatic gain control state. See the module documentation.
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

    /// Applies the gain to one frame in place.
    ///
    /// `speech` is the caller's decision that this frame contains speech;
    /// only then does the gain adapt, otherwise it is frozen. `max_gain_db`
    /// caps the gain at once, even if it was higher before.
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
        assert!(agc.gain_db() > 19.9, "{}", agc.gain_db());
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
            assert!(f.iter().all(|s| s.abs() <= 0.98 + 1e-6));
        }
        assert!(agc.gain_db() <= before - 18.0, "{}", agc.gain_db());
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
            assert!(f.iter().all(|s| s.is_finite() && s.abs() <= 0.98 + 1e-6));
            assert!(agc.gain_db().is_finite());
        }
        let mut f = [1e30; FRAME];
        agc.process(&mut f, true, 30.0);
        assert!(f.iter().all(|s| s.is_finite() && s.abs() <= 0.98 + 1e-6));
        assert!(agc.gain_db().is_finite());
    }

    #[test]
    fn recovers_after_extreme_input() {
        let mut agc = Agc::new();
        let square: [f32; FRAME] = std::array::from_fn(|i| if i % 2 == 0 { 1.0 } else { -1.0 });
        for mut f in [
            [f32::NAN; FRAME],
            [f32::INFINITY; FRAME],
            [f32::NEG_INFINITY; FRAME],
            square,
            [1e30; FRAME],
        ] {
            agc.process(&mut f, true, 30.0);
        }
        let before = agc.gain_db();
        assert!(before.is_finite());
        for _ in 0..100 {
            let mut f = tone(0.01);
            agc.process(&mut f, true, 30.0);
            assert!(f.iter().all(|s| s.is_finite() && s.abs() <= 0.98 + 1e-6));
            assert!(agc.gain_db().is_finite());
        }
        assert!(
            agc.gain_db() > before + 5.0,
            "{before} -> {}",
            agc.gain_db()
        );
    }

    #[test]
    fn gain_changes_without_steps() {
        // Rising: from 0 dB towards the target.
        let mut agc = Agc::new();
        let mut amps = vec![0.01; 40];
        assert_smooth(&mut agc, &amps);
        assert!(agc.gain_db() > 1.0);

        // Falling: settle at a high gain, then feed frames that want about
        // 2 dB less, while staying below the limiter.
        let mut agc = Agc::new();
        for _ in 0..3000 {
            agc.process(&mut tone(0.01), true, 30.0);
        }
        let high = agc.gain_db();
        amps = vec![0.01 * 10f32.powf(4.0 / 20.0); 3];
        assert_smooth(&mut agc, &amps);
        assert!(agc.gain_db() < high - 1.0, "{high} -> {}", agc.gain_db());
    }

    #[test]
    fn floor_follows_down_at_once() {
        let mut floor = NoiseFloor::new();
        for _ in 0..1000 {
            floor.update(-40.0);
        }
        floor.update(-70.0);
        assert_eq!(floor.floor_db(), -70.0);
    }

    #[test]
    fn floor_rises_at_the_configured_rate() {
        let mut floor = NoiseFloor::new();
        assert_eq!(floor.floor_db(), FLOOR_INITIAL_DB);
        for n in 1..=10 {
            floor.update(-20.0);
            let expected = FLOOR_INITIAL_DB + FLOOR_RISE_DB_PER_FRAME * n as f32;
            assert!((floor.floor_db() - expected).abs() < 1e-4);
        }
    }

    #[test]
    fn floor_converges_on_a_steady_level() {
        let mut floor = NoiseFloor::new();
        // 2 s of a steady level 40 dB above the start.
        for _ in 0..200 {
            floor.update(-56.0);
        }
        assert_eq!(floor.floor_db(), -56.0);
        assert!(!floor.is_above(-56.0));
        assert!(!floor.is_above(-56.0 + AGC_FLOOR_MARGIN_DB - 0.1));
        assert!(floor.is_above(-56.0 + AGC_FLOOR_MARGIN_DB));
    }

    fn assert_smooth(agc: &mut Agc, amplitudes: &[f32]) {
        let mut prev: Option<f32> = None;
        for &a in amplitudes {
            let input = tone(a);
            let mut f = input;
            agc.process(&mut f, true, 30.0);
            assert!(f.iter().all(|s| s.abs() < 0.9), "limiter must not act");
            for (o, i) in f.iter().zip(input.iter()) {
                if i.abs() < 1e-3 {
                    // Only truly adjacent samples are compared.
                    prev = None;
                    continue;
                }
                let g_db = 20.0 * (o / i).log10();
                if let Some(p) = prev {
                    assert!((g_db - p).abs() <= 0.02, "{p} -> {g_db}");
                }
                prev = Some(g_db);
            }
        }
    }
}
