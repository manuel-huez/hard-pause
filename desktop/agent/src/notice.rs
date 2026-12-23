//! Decides when to show the message about a browser whose pages cannot be read: each time
//! the user switches to it, and again while they stay in it.

use std::time::{Duration, Instant};

pub(crate) const REPEAT: Duration = Duration::from_secs(300);

pub(crate) struct NoticeTimer<B> {
    shown: Option<(B, Instant)>,
}

impl<B> Default for NoticeTimer<B> {
    fn default() -> Self {
        Self { shown: None }
    }
}

impl<B: PartialEq + Clone> NoticeTimer<B> {
    /// `front` is the browser in front if its pages cannot be read. True when the message
    /// is due now.
    pub(crate) fn update(&mut self, front: Option<&B>, now: Instant) -> bool {
        let Some(front) = front else {
            self.shown = None;
            return false;
        };
        let due = self
            .shown
            .as_ref()
            .is_none_or(|(browser, at)| browser != front || now >= *at + REPEAT);
        if due {
            self.shown = Some((front.clone(), now));
        }
        due
    }

    pub(crate) fn next(&self) -> Option<Instant> {
        self.shown.as_ref().map(|(_, at)| *at + REPEAT)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shows_on_each_switch_and_every_five_minutes() {
        let start = Instant::now();
        let mut timer = NoticeTimer::default();
        assert!(timer.update(Some(&1), start));
        assert!(!timer.update(Some(&1), start + Duration::from_secs(299)));
        assert_eq!(timer.next(), Some(start + REPEAT));
        assert!(timer.update(Some(&1), start + REPEAT));
        assert!(!timer.update(Some(&1), start + REPEAT + Duration::from_secs(1)));

        // Another app, then back; then straight to another unreadable browser.
        let later = start + Duration::from_secs(310);
        assert!(!timer.update(None, later));
        assert_eq!(timer.next(), None);
        assert!(timer.update(Some(&1), later));
        assert!(timer.update(Some(&2), later));
    }
}
