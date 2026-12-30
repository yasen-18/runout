//! How long to wait before trying again. Pure.

use std::time::Duration;

const FIRST: Duration = Duration::from_millis(500);
const LONGEST: Duration = Duration::from_secs(30);

/// Something that worked this long was healthy, so earlier failures no longer count.
const HEALTHY: Duration = Duration::from_secs(5);

/// Counts failures in a row. There is no last attempt: Explorer or the graphics driver can come
/// back at any time, and one try every `LONGEST` costs next to nothing.
#[derive(Debug, Default)]
pub struct Retry {
    failures: u32,
}

impl Retry {
    /// `worked_for` is how long the thing that failed had been drawing, zero if it never did.
    /// Only that counts as recovery; time spent waiting or failing does not.
    pub fn after_failure(&mut self, worked_for: Duration) -> Duration {
        if worked_for >= HEALTHY {
            self.failures = 0;
        }
        let delay = FIRST
            .saturating_mul(2u32.saturating_pow(self.failures))
            .min(LONGEST);
        self.failures = self.failures.saturating_add(1);
        delay
    }

    pub fn failures(&self) -> u32 {
        self.failures
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_longer_each_time_up_to_a_limit() {
        let mut retry = Retry::default();
        let waits: Vec<u128> = (0..9)
            .map(|_| retry.after_failure(Duration::ZERO).as_millis())
            .collect();
        assert_eq!(
            waits,
            [500, 1000, 2000, 4000, 8000, 16000, 30000, 30000, 30000]
        );
        assert_eq!(retry.failures(), 9);
        retry.failures = u32::MAX;
        assert_eq!(retry.after_failure(Duration::ZERO), LONGEST);
    }

    #[test]
    fn only_a_healthy_run_starts_the_count_again() {
        let mut retry = Retry::default();
        retry.after_failure(Duration::ZERO);
        retry.after_failure(HEALTHY - Duration::from_millis(1));
        assert_eq!(retry.failures(), 2);
        assert_eq!(retry.after_failure(HEALTHY), FIRST);
        assert_eq!(retry.failures(), 1);
    }
}
