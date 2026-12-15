//! When to start a new audio engine after PipeWire went away or the engine
//! could not start, and when to tell the user that it does not come back.

use std::time::{Duration, Instant};

/// The wait before the first attempt, since a restarting PipeWire takes a
/// moment to come back.
const FIRST_TRY: Duration = Duration::from_secs(1);
/// The wait after a failed attempt.
pub const RETRY: Duration = Duration::from_secs(2);
/// How long audio may stay away before the user is told.
const TELL_AFTER: Duration = Duration::from_secs(10);

/// Attempts to start a new engine after the connection to PipeWire was lost
/// or the engine could not start.
#[derive(Debug)]
pub struct AudioRestart {
    lost_at: Instant,
    next: Instant,
    told: bool,
}

impl AudioRestart {
    /// For a connection lost at `now`.
    pub fn new(now: Instant) -> AudioRestart {
        AudioRestart {
            lost_at: now,
            next: now + FIRST_TRY,
            told: false,
        }
    }

    /// For an engine that failed to start at `now` when the session
    /// connected. The user was told then, so is not told again.
    pub fn after_failed_start(now: Instant) -> AudioRestart {
        AudioRestart {
            lost_at: now,
            next: now + RETRY,
            told: true,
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
    fn tries_after_a_second_then_every_two_seconds() {
        let t0 = Instant::now();
        let mut restart = AudioRestart::new(t0);
        assert!(!restart.due(t0));
        assert!(!restart.due(t0 + Duration::from_millis(999)));
        let first = t0 + Duration::from_secs(1);
        assert!(restart.due(first));
        assert!(!restart.failed(first));
        assert!(!restart.due(first + RETRY - Duration::from_millis(1)));
        assert!(restart.due(first + RETRY));
        let late = first + RETRY + Duration::from_millis(300);
        assert!(!restart.failed(late));
        assert!(!restart.due(late + RETRY - Duration::from_millis(1)));
        assert!(restart.due(late + RETRY));
    }

    #[test]
    fn tells_once_after_ten_seconds() {
        let t0 = Instant::now();
        let mut restart = AudioRestart::new(t0);
        for attempt in 0..5 {
            let at = t0 + Duration::from_secs(1) + RETRY * attempt;
            assert!(!restart.failed(at), "attempt {attempt}");
        }
        assert!(restart.failed(t0 + Duration::from_secs(11)));
        assert!(!restart.failed(t0 + Duration::from_secs(13)));
        assert!(!restart.failed(t0 + Duration::from_secs(60)));
    }

    #[test]
    fn a_failed_start_at_connect_is_retried_quietly() {
        let t0 = Instant::now();
        let mut restart = AudioRestart::after_failed_start(t0);
        assert!(!restart.due(t0 + RETRY - Duration::from_millis(1)));
        assert!(restart.due(t0 + RETRY));
        // The user was told at connect already.
        for secs in [2, 4, 10, 12, 60] {
            assert!(!restart.failed(t0 + Duration::from_secs(secs)));
        }
    }
}
