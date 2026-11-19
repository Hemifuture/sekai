use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use thiserror::Error;

/// The stable result of checking a cancellation signal after it was requested.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("build cancellation requested")]
pub struct BuildCancellationError;

/// A cheap cloneable signal for cooperatively cancelling one build attempt.
#[derive(Debug, Clone)]
pub struct BuildCancellation(Arc<CancellationState>);

#[derive(Debug, Default)]
struct CancellationState {
    cancelled: AtomicBool,
    observation_count: Option<AtomicU64>,
}

impl BuildCancellation {
    /// Creates a running signal that records cooperative polls.
    pub fn new() -> Self {
        Self(Arc::new(CancellationState {
            cancelled: AtomicBool::new(false),
            observation_count: Some(AtomicU64::new(0)),
        }))
    }

    /// Starts an application build with a read-only cancellation polling path.
    pub(crate) fn for_build() -> Self {
        Self(Arc::default())
    }

    /// Requests cancellation. Repeated requests are harmless.
    pub fn cancel(&self) {
        self.0.cancelled.store(true, Ordering::Release);
    }

    /// Returns whether cancellation has been requested.
    #[inline]
    pub fn is_cancelled(&self) -> bool {
        if let Some(count) = &self.0.observation_count {
            count.fetch_add(1, Ordering::Relaxed);
        }
        self.0.cancelled.load(Ordering::Acquire)
    }

    /// Returns the number of cooperative polls across all clones of the signal.
    pub fn observation_count(&self) -> u64 {
        self.0
            .observation_count
            .as_ref()
            .map_or(0, |count| count.load(Ordering::Relaxed))
    }

    /// Converts the current signal into a convenient cooperative result.
    pub fn check_cancelled(&self) -> Result<(), BuildCancellationError> {
        if self.is_cancelled() {
            Err(BuildCancellationError)
        } else {
            Ok(())
        }
    }
}

impl Default for BuildCancellation {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::{BuildCancellation, BuildCancellationError};

    #[test]
    fn clones_observe_the_same_monotonic_signal() {
        let first = BuildCancellation::for_build();
        let second = first.clone();
        assert!(!first.is_cancelled());
        second.cancel();
        assert_eq!(first.check_cancelled(), Err(BuildCancellationError));
        assert_eq!(first.observation_count(), 0);
    }

    #[test]
    fn counting_is_shared_across_clones() {
        let first = BuildCancellation::new();
        let second = first.clone();
        assert!(!first.is_cancelled());
        assert!(!second.is_cancelled());
        assert_eq!(first.check_cancelled(), Ok(()));
        assert_eq!(first.observation_count(), 3);

        second.cancel();

        assert!(first.is_cancelled());
        assert!(second.is_cancelled());
        assert_eq!(first.check_cancelled(), Err(BuildCancellationError));
        assert_eq!(second.observation_count(), 6);
        first.cancel();
        assert!(second.is_cancelled());
    }
}
