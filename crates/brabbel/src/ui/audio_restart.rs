//! When to start a new audio engine after PipeWire went away, and when to
//! tell the user that it does not come back.

use std::time::{Duration, Instant};

/// The wait after a failed attempt.
pub const RETRY: Duration = Duration::from_secs(2);
/// How long audio may stay away before the user is told.
const TELL_AFTER: Duration = Duration::from_secs(10);

/// Attempts to start a new engine after the connection to PipeWire was lost.
#[derive(Debug)]
pub struct AudioRestart {
    lost_at: Instant,
    next: Instant,
    told: bool,
}

impl AudioRestart {
    /// The first attempt is due at once.
    pub fn new(now: Instant) -> AudioRestart {
        AudioRestart {
            lost_at: now,
            next: now,
            told: false,
        }
    }

    pub fn due(&self, now: Instant) -> bool {
        now >= self.next
    }

    /// Records an attempt that failed at `now`. Returns whether to tell the
    /// user now, which happens once.
    pub fn failed(&mut self, now: Instant) -> bool {
        self.next = now + RETRY;
        let tell = !self.told && now.duration_since(self.lost_at) >= TELL_AFTER;
        self.told |= tell;
        tell
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tries_at_once_then_every_two_seconds() {
        let t0 = Instant::now();
        let mut restart = AudioRestart::new(t0);
        assert!(restart.due(t0));
        assert!(!restart.failed(t0));
        assert!(!restart.due(t0 + Duration::from_millis(1999)));
        assert!(restart.due(t0 + RETRY));
        let late = t0 + RETRY + Duration::from_millis(300);
        assert!(!restart.failed(late));
        assert!(!restart.due(late + RETRY - Duration::from_millis(1)));
        assert!(restart.due(late + RETRY));
    }

    #[test]
    fn tells_once_after_ten_seconds() {
        let t0 = Instant::now();
        let mut restart = AudioRestart::new(t0);
        for attempt in 0..5 {
            assert!(!restart.failed(t0 + RETRY * attempt), "attempt {attempt}");
        }
        assert!(restart.failed(t0 + Duration::from_secs(10)));
        assert!(!restart.failed(t0 + Duration::from_secs(12)));
        assert!(!restart.failed(t0 + Duration::from_secs(60)));
    }
}
