use std::time::{Duration, Instant};

/// Search context with deadline — inspired by Go's context.Context.
/// Passed from bot via `timeout_ms`, checked on each search iteration.
/// When expired, search stops and returns best-so-far.
#[derive(Debug, Clone)]
pub struct SearchContext {
    deadline: Option<Instant>,
}

impl SearchContext {
    /// No deadline — search runs to completion.
    pub fn no_deadline() -> Self {
        Self { deadline: None }
    }

    /// Create context with deadline `timeout_ms` from now. 0 = no deadline.
    pub fn with_timeout(timeout_ms: u64) -> Self {
        if timeout_ms == 0 {
            Self::no_deadline()
        } else {
            Self {
                deadline: Some(Instant::now() + Duration::from_millis(timeout_ms)),
            }
        }
    }

    /// Create context with absolute deadline.
    pub fn with_deadline(deadline: Instant) -> Self {
        Self {
            deadline: Some(deadline),
        }
    }

    /// True if the deadline has passed.
    pub fn is_expired(&self) -> bool {
        self.deadline.is_some_and(|d| Instant::now() >= d)
    }

    /// Remaining time until deadline, or None if no deadline.
    pub fn remaining(&self) -> Option<Duration> {
        self.deadline
            .map(|d| d.saturating_duration_since(Instant::now()))
    }

    pub fn has_deadline(&self) -> bool {
        self.deadline.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_deadline_never_expires() {
        let ctx = SearchContext::no_deadline();
        assert!(!ctx.is_expired());
        assert!(!ctx.has_deadline());
        assert!(ctx.remaining().is_none());
    }

    #[test]
    fn zero_timeout_means_no_deadline() {
        let ctx = SearchContext::with_timeout(0);
        assert!(!ctx.is_expired());
        assert!(!ctx.has_deadline());
    }

    #[test]
    fn expired_deadline() {
        let ctx = SearchContext::with_deadline(Instant::now() - Duration::from_millis(1));
        assert!(ctx.is_expired());
        assert!(ctx.has_deadline());
    }

    #[test]
    fn future_deadline_not_expired() {
        let ctx = SearchContext::with_timeout(60_000);
        assert!(!ctx.is_expired());
        assert!(ctx.has_deadline());
        assert!(ctx.remaining().unwrap() > Duration::from_secs(50));
    }
}
