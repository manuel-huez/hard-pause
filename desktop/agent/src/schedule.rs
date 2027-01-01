//! Merges check requests: one check at a time, bursts merge into one deadline, and an
//! earlier deadline is never pushed back. A safety check runs when nothing else does.

use std::sync::{Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// Delay that merges bursts of browser events and rule changes.
pub(crate) const EVENT_DELAY: Duration = Duration::from_secs(1);
/// Longest time between two checks.
pub(crate) const SAFETY_INTERVAL: Duration = Duration::from_secs(30);

#[derive(Default)]
struct State {
    deadline: Option<Instant>,
    stopped: bool,
}

#[derive(Default)]
pub(crate) struct Scheduler {
    state: Mutex<State>,
    changed: Condvar,
}

impl Scheduler {
    /// Asks for a check at `at`, unless one is already due earlier.
    pub(crate) fn request(&self, at: Instant) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.deadline.is_none_or(|deadline| at < deadline) {
            state.deadline = Some(at);
            self.changed.notify_all();
        }
    }

    pub(crate) fn request_soon(&self) {
        self.request(Instant::now() + EVENT_DELAY);
    }

    pub(crate) fn stop(&self) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.stopped = true;
        self.changed.notify_all();
    }

    /// Waits until the next check is due. `last` is when the previous check started.
    /// Returns `false` after [`Scheduler::stop`].
    pub(crate) fn wait(&self, last: Instant) -> bool {
        self.wait_with(last, || ())
    }

    /// `blocking` runs each time just before this blocks. A `request` or `stop` that
    /// starts after it can only run once this blocks.
    fn wait_with(&self, last: Instant, mut blocking: impl FnMut()) -> bool {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if state.stopped {
                return false;
            }
            let safety = last + SAFETY_INTERVAL;
            let due = state
                .deadline
                .map_or(safety, |deadline| deadline.min(safety));
            let now = Instant::now();
            if now >= due {
                state.deadline = None;
                return true;
            }
            blocking();
            state = self
                .changed
                .wait_timeout(state, due - now)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{self, Receiver};
    use std::sync::Arc;
    use std::thread;

    /// Shorter than the safety interval, which would also end a wait.
    const WAKE_LIMIT: Duration = Duration::from_secs(20);

    /// Starts a check that finds nothing due. The first channel tells when it blocks, the
    /// second what `wait` returned.
    fn blocked_check(scheduler: &Arc<Scheduler>) -> (Receiver<()>, Receiver<bool>) {
        let scheduler = Arc::clone(scheduler);
        let (blocking, blocked) = mpsc::channel();
        let (returning, returned) = mpsc::channel();
        thread::spawn(move || {
            let ran = scheduler.wait_with(Instant::now(), || {
                let _ = blocking.send(());
            });
            let _ = returning.send(ran);
        });
        (blocked, returned)
    }

    #[test]
    fn merges_requests_and_keeps_the_earliest() {
        let scheduler = Arc::new(Scheduler::default());
        let now = Instant::now();
        scheduler.request(now + Duration::from_millis(50));
        scheduler.request(now + Duration::from_secs(10));
        let started = Instant::now();
        assert!(scheduler.wait(now));
        let waited = started.elapsed();
        assert!(waited < Duration::from_secs(5), "{waited:?}");
        // The merged request is consumed: the next check blocks.
        let (blocked, returned) = blocked_check(&scheduler);
        blocked.recv().unwrap();
        scheduler.stop();
        assert_eq!(returned.recv_timeout(WAKE_LIMIT), Ok(false));
    }

    #[test]
    fn safety_interval_runs_without_requests() {
        let scheduler = Scheduler::default();
        assert!(scheduler.wait(Instant::now() - SAFETY_INTERVAL));
    }

    #[test]
    fn a_request_wakes_a_waiting_check() {
        let scheduler = Arc::new(Scheduler::default());
        let (blocked, returned) = blocked_check(&scheduler);
        blocked.recv().unwrap();
        scheduler.request(Instant::now());
        assert_eq!(returned.recv_timeout(WAKE_LIMIT), Ok(true));
    }
}
