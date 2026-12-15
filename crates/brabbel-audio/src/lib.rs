//! Audio for brabbel: capture → noise suppression → voice activation or
//! push-to-talk → Opus,
//! and Opus → per-speaker jitter buffer → mixer → playback (ADR 0005, 0006).
//!
//! The DSP parts ([`CapturePipeline`], [`Mixer`]) are plain synchronous code
//! and can be tested without PipeWire; [`AudioEngine`] wires them to
//! PipeWire streams and to a session.

mod agc;
mod backend;
mod capture;
pub mod devices;
mod engine;
mod playback;

pub use agc::{AGC_FLOOR_MARGIN_DB, AGC_TARGET_DB, Agc, NoiseFloor};
pub use backend::StreamTargets;
pub use capture::{CapturePipeline, CaptureSettings, FrameResult, TransmitMode};
pub use engine::{AudioControls, AudioEngine, AudioError, AudioEvent, AudioMeter};
pub use playback::{Mixer, TalkingChange};

/// Samples per 10 ms frame at 48 kHz.
pub const FRAME: usize = brabbel_protocol::FRAME_SIZE;
pub const SAMPLE_RATE: u32 = brabbel_protocol::SAMPLE_RATE;

/// RMS level of a frame in dBFS, floored at -96 dB.
pub fn level_db(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return -96.0;
    }
    let mean_square = samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32;
    (10.0 * mean_square.max(1e-12).log10()).max(-96.0)
}

#[cfg(test)]
mod tests {
    #[test]
    fn level_of_full_scale_square_is_zero_db() {
        assert!((super::level_db(&[1.0, -1.0, 1.0, -1.0])).abs() < 1e-4);
        assert_eq!(super::level_db(&[0.0; 10]), -96.0);
    }
}
