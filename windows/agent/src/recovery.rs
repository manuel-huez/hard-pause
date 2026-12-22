//! Tracks browsers whose current tab cannot be read.
//!
//! Only a second failure in the same window, at least 2 s after the first, marks a
//! browser unreadable. Browsers that run with higher rights are unreadable at once.

use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::time::{Duration, Instant};

use crate::address::join_names;

pub(crate) const RETRY_DELAY: Duration = Duration::from_secs(2);

pub(crate) struct ReadRecovery<B> {
    unreadable: HashMap<B, String>,
    announced: HashSet<B>,
    pending: Option<(B, isize, Instant)>,
}

impl<B: Eq + Hash + Clone> Default for ReadRecovery<B> {
    fn default() -> Self {
        Self {
            unreadable: HashMap::new(),
            announced: HashSet::new(),
            pending: None,
        }
    }
}

impl<B: Eq + Hash + Clone> ReadRecovery<B> {
    pub(crate) fn retry_at(&self) -> Option<Instant> {
        self.pending.as_ref().map(|(_, _, deadline)| *deadline)
    }

    pub(crate) fn warning(&self) -> Option<String> {
        let mut names: Vec<String> = self.unreadable.values().cloned().collect();
        names.sort();
        names.dedup();
        (!names.is_empty()).then(|| format!("Cannot check pages in {}", join_names(&names)))
    }

    /// Forgets browsers that exited and everything when no rules apply.
    pub(crate) fn begin_check(
        &mut self,
        browser: Option<&B>,
        rules_apply: bool,
        running: impl Fn(&B) -> bool,
    ) {
        self.unreadable.retain(|key, _| rules_apply && running(key));
        self.announced.retain(|key| running(key));
        let same =
            matches!((&self.pending, browser), (Some((pending, _, _)), Some(b)) if pending == b);
        if !rules_apply || !same {
            self.pending = None;
        }
    }

    /// Returns the name of an unreadable browser once per process, so the message does not
    /// repeat on every page.
    pub(crate) fn take_unannounced(&mut self) -> Option<String> {
        let (browser, name) = self
            .unreadable
            .iter()
            .find(|(browser, _)| !self.announced.contains(browser))?;
        self.announced.insert(browser.clone());
        Some(name.clone())
    }

    pub(crate) fn resolved(&mut self, browser: &B) {
        self.pending = None;
        self.unreadable.remove(browser);
    }

    pub(crate) fn failed(&mut self, browser: &B, name: &str, window: isize, now: Instant) {
        if self.unreadable.contains_key(browser) {
            return;
        }
        if let Some((pending, pending_window, deadline)) = &self.pending {
            if pending == browser && *pending_window == window {
                if now >= *deadline {
                    self.mark_unreadable(browser, name);
                }
                return;
            }
        }
        self.pending = Some((browser.clone(), window, now + RETRY_DELAY));
    }

    pub(crate) fn mark_unreadable(&mut self, browser: &B, name: &str) {
        if matches!(&self.pending, Some((pending, _, _)) if pending == browser) {
            self.pending = None;
        }
        self.unreadable.insert(browser.clone(), name.to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_failure_after_deadline_marks_unreadable() {
        let start = Instant::now();
        let mut recovery = ReadRecovery::<u32>::default();
        recovery.begin_check(Some(&1), true, |_| true);
        recovery.failed(&1, "Edge", 10, start);
        assert_eq!(recovery.retry_at(), Some(start + RETRY_DELAY));
        assert_eq!(recovery.warning(), None);

        recovery.begin_check(Some(&1), true, |_| true);
        recovery.failed(&1, "Edge", 10, start + Duration::from_secs(1));
        assert_eq!(recovery.warning(), None, "too early");

        recovery.begin_check(Some(&1), true, |_| true);
        recovery.failed(&1, "Edge", 10, start + RETRY_DELAY);
        assert_eq!(
            recovery.warning().as_deref(),
            Some("Cannot check pages in Edge")
        );
        assert_eq!(recovery.retry_at(), None);
        assert_eq!(recovery.take_unannounced().as_deref(), Some("Edge"));
        assert_eq!(recovery.take_unannounced(), None, "one message per process");

        // The warning stays while another app is in front.
        recovery.begin_check(None, true, |_| true);
        assert!(recovery.warning().is_some());
        recovery.resolved(&1);
        assert_eq!(recovery.warning(), None);
    }

    #[test]
    fn another_window_restarts_the_wait() {
        let start = Instant::now();
        let mut recovery = ReadRecovery::<u32>::default();
        recovery.failed(&1, "Edge", 10, start);
        recovery.failed(&1, "Edge", 11, start + Duration::from_secs(3));
        assert_eq!(recovery.warning(), None);
        assert_eq!(recovery.retry_at(), Some(start + Duration::from_secs(5)));
    }

    #[test]
    fn forgets_exited_browsers_and_inactive_rules() {
        let mut recovery = ReadRecovery::<u32>::default();
        recovery.mark_unreadable(&1, "Firefox");
        recovery.mark_unreadable(&2, "Edge");
        assert_eq!(
            recovery.warning().as_deref(),
            Some("Cannot check pages in Edge and Firefox")
        );
        recovery.begin_check(None, true, |key| *key == 2);
        assert_eq!(
            recovery.warning().as_deref(),
            Some("Cannot check pages in Edge")
        );
        recovery.begin_check(None, false, |_| true);
        assert_eq!(recovery.warning(), None);
    }
}
