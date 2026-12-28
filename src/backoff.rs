use std::time::Duration;

/// How long to wait before each reconnection attempt.
///
/// The wait doubles after every failure, up to a maximum. Part of it is random,
/// so that clients do not all come back at the same moment when a server
/// restarts. Pass it to [`infinite_events_stream_with_backoff`](crate::resilient::infinite_events_stream_with_backoff) or
/// [`connect_resilient_with_backoff`](crate::resilient::connect_resilient_with_backoff).
///
/// ```rust
/// use asterisk_manager::resilient::Backoff;
/// use std::time::Duration;
///
/// let backoff = Backoff::new(Duration::from_millis(500), Duration::from_secs(30))
///     .max_attempts(20);
/// ```
#[derive(Debug, Clone)]
pub struct Backoff {
    initial: Duration,
    max: Duration,
    max_attempts: Option<u32>,
}

impl Backoff {
    /// Waits about `initial` before the first attempt, and never more than `max`.
    pub fn new(initial: Duration, max: Duration) -> Self {
        Self {
            initial,
            max,
            max_attempts: None,
        }
    }

    /// Gives up after this many failed attempts in a row. There is no limit by default.
    pub fn max_attempts(mut self, attempts: u32) -> Self {
        self.max_attempts = Some(attempts);
        self
    }

    /// The wait after a number of failures: between half and all of the time
    /// that the doubling gives.
    pub(crate) fn delay(&self, failures: u32) -> Duration {
        let full = self
            .initial
            .saturating_mul(2u32.saturating_pow(failures))
            .min(self.max);
        let random = f64::from(uuid::Uuid::new_v4().as_u128() as u32) / f64::from(u32::MAX);
        full.mul_f64(0.5 + random / 2.0)
    }

    pub(crate) fn gives_up_after(&self, failures: u32) -> bool {
        self.max_attempts.is_some_and(|max| failures >= max)
    }
}

impl Default for Backoff {
    /// From one second to one minute, without a limit of attempts.
    fn default() -> Self {
        Self::new(Duration::from_secs(1), Duration::from_secs(60))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_backoff_doubles_up_to_the_maximum_with_jitter() {
        let backoff = Backoff::new(Duration::from_secs(1), Duration::from_secs(10));
        for (failures, full) in [(0, 1), (1, 2), (2, 4), (3, 8), (4, 10), (u32::MAX, 10)] {
            let full = Duration::from_secs(full);
            let delays: Vec<_> = (0..50).map(|_| backoff.delay(failures)).collect();
            assert!(delays.iter().all(|d| *d >= full / 2 && *d <= full));
            assert!(delays.iter().any(|d| *d != delays[0]), "no jitter");
        }
        assert!(!backoff.gives_up_after(u32::MAX));
        assert!(!backoff.clone().max_attempts(3).gives_up_after(2));
        assert!(backoff.max_attempts(3).gives_up_after(3));
    }
}
