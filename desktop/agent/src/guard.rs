//! Decides when Hard Pause has been locked out of a browser long enough to
//! close it. The checker verifies the process again before it acts.

use std::collections::HashMap;
use std::hash::Hash;
use std::time::{Duration, Instant};

pub(crate) const CLOSE_AFTER: Duration = Duration::from_secs(30);

pub(crate) struct LockoutTracker<K> {
    since: HashMap<K, Instant>,
}

impl<K: Eq + Hash + Clone> Default for LockoutTracker<K> {
    fn default() -> Self {
        Self {
            since: HashMap::new(),
        }
    }
}

impl<K: Eq + Hash + Clone> LockoutTracker<K> {
    /// Records the locked processes. Returns those locked for at least
    /// [`CLOSE_AFTER`] and the next time another one becomes eligible.
    pub(crate) fn update(
        &mut self,
        now: Instant,
        locked: impl IntoIterator<Item = K>,
    ) -> (Vec<K>, Option<Instant>) {
        let current: HashMap<K, Instant> = locked
            .into_iter()
            .map(|key| {
                let since = self.since.get(&key).copied().unwrap_or(now);
                (key, since)
            })
            .collect();
        self.since = current;
        let mut eligible = Vec::new();
        let mut next: Option<Instant> = None;
        for (key, since) in &self.since {
            let due = *since + CLOSE_AFTER;
            if now >= due {
                eligible.push(key.clone());
            } else {
                next = Some(next.map_or(due, |next| next.min(due)));
            }
        }
        (eligible, next)
    }

    /// Restarts the wait for a process after a close attempt.
    pub(crate) fn forget(&mut self, key: &K) {
        self.since.remove(key);
    }

    pub(crate) fn reset(&mut self) {
        self.since.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closes_only_after_a_continuous_streak() {
        let start = Instant::now();
        let mut tracker = LockoutTracker::default();
        let (eligible, next) = tracker.update(start, [1, 2]);
        assert!(eligible.is_empty());
        assert_eq!(next, Some(start + CLOSE_AFTER));

        // Process 2 is no longer locked, then returns: its wait restarts.
        let later = start + Duration::from_secs(10);
        tracker.update(later, [1]);
        let (eligible, next) = tracker.update(later, [1, 2]);
        assert!(eligible.is_empty());
        assert_eq!(next, Some(start + CLOSE_AFTER));

        let (mut eligible, next) = tracker.update(start + CLOSE_AFTER, [1, 2]);
        eligible.sort();
        assert_eq!(eligible, vec![1]);
        assert_eq!(next, Some(later + CLOSE_AFTER));

        tracker.forget(&1);
        let (eligible, _) = tracker.update(start + CLOSE_AFTER, [1]);
        assert!(eligible.is_empty());
        tracker.reset();
        let (eligible, next) = tracker.update(start + CLOSE_AFTER * 3, Vec::<u32>::new());
        assert!(eligible.is_empty());
        assert_eq!(next, None);
    }
}
