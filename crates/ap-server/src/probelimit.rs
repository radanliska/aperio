//! Limits on connection tests (`POST /api/connection-test`, ARCHITECTURE 5.42): a test makes the
//! server connect to an address a user typed, so the number running at once is small, in total
//! and per caller, and a test that cannot start is refused at once (429) instead of queued.

use std::collections::HashSet;
use std::sync::Mutex;

use tokio::sync::{Semaphore, SemaphorePermit};

/// Connection tests running at once, in total.
pub const MAX_CONCURRENT_PROBES: usize = 4;

/// Who runs a test: the application user, or everybody without a session as one caller.
pub struct ProbeLimiter {
    total: Semaphore,
    callers: Mutex<HashSet<String>>,
}

impl Default for ProbeLimiter {
    fn default() -> Self {
        Self {
            total: Semaphore::new(MAX_CONCURRENT_PROBES),
            callers: Mutex::new(HashSet::new()),
        }
    }
}

/// A running test; dropping it frees its place.
pub struct ProbeSlot<'a> {
    limiter: &'a ProbeLimiter,
    caller: String,
    _permit: SemaphorePermit<'a>,
}

impl Drop for ProbeSlot<'_> {
    fn drop(&mut self) {
        self.limiter
            .callers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.caller);
    }
}

impl ProbeLimiter {
    /// A place for a test of `caller`, or None when the caller already has a test running or the
    /// server runs [`MAX_CONCURRENT_PROBES`].
    pub fn try_acquire(&self, caller: &str) -> Option<ProbeSlot<'_>> {
        {
            let mut callers = self.callers.lock().unwrap_or_else(|e| e.into_inner());
            if !callers.insert(caller.to_owned()) {
                return None;
            }
        }
        match self.total.try_acquire() {
            Ok(permit) => Some(ProbeSlot {
                limiter: self,
                caller: caller.to_owned(),
                _permit: permit,
            }),
            Err(_) => {
                self.callers
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(caller);
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_test_per_caller_and_a_few_in_total() {
        let l = ProbeLimiter::default();
        let a = l.try_acquire("alice").expect("first");
        assert!(l.try_acquire("alice").is_none(), "one per caller");
        let _b = l.try_acquire("bob").expect("another caller");
        let _c = l.try_acquire("carol").expect("third");
        let _d = l.try_acquire("dave").expect("fourth");
        assert!(l.try_acquire("erin").is_none(), "four in total");
        // A refused caller is not remembered as running.
        drop(a);
        let _e = l.try_acquire("erin").expect("a slot is free again");
        assert!(l.try_acquire("alice").is_none(), "four again");
    }

    #[test]
    fn a_finished_test_frees_the_caller() {
        let l = ProbeLimiter::default();
        drop(l.try_acquire("alice").expect("first"));
        assert!(l.try_acquire("alice").is_some());
    }
}
