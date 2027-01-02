//! The browser check, shared by every system. A [`Platform`] reads windows and acts on them.

use std::collections::BTreeSet;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::address::is_pause_page;
use crate::guard::LockoutTracker;
use crate::notice::NoticeTimer;
use crate::pause_server::PauseServer;
use crate::recovery::ReadRecovery;
use crate::schedule::Scheduler;
use crate::{
    AgentEvent, BrowserRules, Decision, Lockout, ProcessIdentity, Readiness, UrlPolicy,
    BROWSER_STATUS_KEY,
};

const NEW_TAB_DEBOUNCE: Duration = Duration::from_secs(5);
/// The next close attempt while the service is not live and enforcing.
const CLOSE_RETRY: Duration = Duration::from_secs(5);

const NO_RULES: &str = "Connected · no website rules apply.";
const UNREACHABLE: &str = "Protection service unreachable.";
const NO_BROWSER: &str = "Connected · open a browser to check its current tab.";
const NO_WINDOW: &str = "Connected · open a browser window to check its current tab.";
const READING: &str = "Trying to read the current tab…";
const CHECKING: &str = "Checking current tab";
const CHANGED: &str = "The browser changed before the blocked page could be redirected.";
const REDIRECTED: &str = "Redirected blocked page.";
const CANNOT_OPEN: &str = "Cannot open the local pause page.";
const PAGE_FAILED: &str = "The local pause page could not start.";
const START_FAILED: &str = "Browser checks could not start.";

#[derive(Clone)]
pub(crate) struct Front {
    /// The system's window handle, or 0 where windows have none.
    pub(crate) window: isize,
    pub(crate) process: ProcessIdentity,
    pub(crate) name: String,
}

pub(crate) enum Foreground {
    /// Nothing is in front, as between two windows, or Hard Pause is.
    Between,
    Other,
    Browser(Front),
}

pub(crate) struct Page<A> {
    /// The URLs to check. A page is blocked if one matches.
    pub(crate) urls: Vec<String>,
    /// What `navigate` acts on: the address field, unless the user edits it, or on Linux
    /// the close button of the tab.
    pub(crate) address: Option<A>,
}

pub(crate) enum Tab<A> {
    #[cfg_attr(target_os = "linux", allow(dead_code))]
    NoWindow,
    /// `window` tells apart two windows of one browser.
    Unreadable {
        window: isize,
    },
    Page(Page<A>),
}

pub(crate) enum Navigation {
    Submitted,
    Failed,
    /// The address cannot be used and nothing changed.
    #[cfg_attr(target_os = "linux", allow(dead_code))]
    Refused,
}

/// Lives on the check thread.
pub(crate) trait Platform: Sized {
    type Address;
    /// Keeps the browser events coming until it is dropped.
    type Events: Send;

    fn start() -> Option<Self>;
    fn watch(scheduler: Arc<Scheduler>) -> Option<Self::Events>;
    /// Whether the user gave the access that the checks need. `None` when none is needed.
    fn access() -> Option<bool>;

    fn foreground(&mut self) -> Foreground;
    fn is_running(process: &ProcessIdentity) -> bool;
    /// Why Hard Pause cannot read this process at all.
    fn lockout(&self, process: &ProcessIdentity) -> Option<Lockout>;
    /// Every running browser.
    fn browsers(&mut self) -> Vec<Front>;
    fn read(&self, front: &Front) -> Tab<Self::Address>;
    fn navigate(&self, front: &Front, address: &Self::Address, page: &str) -> Navigation;
    fn open_tab(&self, front: &Front, page: &str) -> bool;
    /// Closes a browser that Hard Pause is locked out of.
    fn close(process: &ProcessIdentity, policy: &dyn UrlPolicy) -> bool;
}

struct Shared {
    scheduler: Arc<Scheduler>,
    readiness: Mutex<Readiness>,
}

impl Shared {
    fn set(&self, readiness: Readiness, events: &Sender<AgentEvent>) {
        let mut current = self
            .readiness
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let changed = !current.same_state(&readiness);
        *current = readiness.clone();
        drop(current);
        if changed {
            let _ = events.send(AgentEvent::Readiness(readiness));
        }
    }
}

pub(crate) struct Runtime<P: Platform> {
    shared: Arc<Shared>,
    checker: Option<JoinHandle<()>>,
    watch: Option<P::Events>,
}

impl<P: Platform + 'static> Runtime<P> {
    pub(crate) fn start(policy: Arc<dyn UrlPolicy>, events: Sender<AgentEvent>) -> Self {
        let shared = Arc::new(Shared {
            scheduler: Arc::default(),
            readiness: Mutex::new(Readiness::new(true, READING)),
        });
        let watch = P::watch(Arc::clone(&shared.scheduler));
        let worker = Arc::clone(&shared);
        let checker = thread::Builder::new()
            .name("hard-pause-browser-checks".into())
            .spawn(move || run::<P>(&worker, policy, &events))
            .ok();
        if checker.is_none() {
            *shared
                .readiness
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = stopped(START_FAILED);
        }
        Self {
            shared,
            checker,
            watch,
        }
    }

    pub(crate) fn trigger_check(&self) {
        self.shared.scheduler.request_soon();
    }

    pub(crate) fn readiness(&self) -> Readiness {
        self.shared
            .readiness
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl<P: Platform> Drop for Runtime<P> {
    fn drop(&mut self) {
        self.shared.scheduler.stop();
        self.watch = None;
        if let Some(checker) = self.checker.take() {
            let _ = checker.join();
        }
    }
}

fn stopped(status: &str) -> Readiness {
    let mut readiness = Readiness::new(true, status);
    readiness.running = false;
    readiness
}

fn run<P: Platform>(shared: &Shared, policy: Arc<dyn UrlPolicy>, events: &Sender<AgentEvent>) {
    let Some(platform) = P::start() else {
        shared.set(stopped(START_FAILED), events);
        return;
    };
    let mut checker = Checker::new(platform, policy, events.clone());
    let mut last = Instant::now();
    shared.scheduler.request(last);
    while shared.scheduler.wait(last) {
        last = Instant::now();
        let (readiness, next) = checker.pass(last);
        shared.set(readiness, events);
        if let Some(next) = next {
            shared.scheduler.request(next);
        }
    }
    let mut readiness = shared
        .readiness
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    readiness.running = false;
    shared.set(readiness, events);
}

struct Checker<P> {
    platform: P,
    policy: Arc<dyn UrlPolicy>,
    events: Sender<AgentEvent>,
    server: Option<PauseServer>,
    recovery: ReadRecovery<ProcessIdentity>,
    notices: NoticeTimer<ProcessIdentity>,
    lockouts: LockoutTracker<ProcessIdentity>,
    /// Process ID, URL and time of the last pause page opened in a new tab.
    last_new_tab: Option<(u32, String, Instant)>,
    closed: BTreeSet<String>,
}

impl<P: Platform> Checker<P> {
    fn new(platform: P, policy: Arc<dyn UrlPolicy>, events: Sender<AgentEvent>) -> Self {
        Self {
            platform,
            policy,
            events,
            server: None,
            recovery: ReadRecovery::default(),
            notices: NoticeTimer::default(),
            lockouts: LockoutTracker::default(),
            last_new_tab: None,
            closed: BTreeSet::new(),
        }
    }

    /// One check of the current tab and of locked browsers. Returns the new readiness and
    /// the time of an extra check, if one is needed.
    fn pass(&mut self, now: Instant) -> (Readiness, Option<Instant>) {
        let status = self.check_tab(now);
        let notice_next = self.notice(now);
        let next = [self.recovery.retry_at(), notice_next, self.guard(now)]
            .into_iter()
            .flatten()
            .min();
        let status = self.recovery.warning().unwrap_or(status);
        (self.readiness(status), next)
    }

    fn readiness(&self, status: String) -> Readiness {
        let mut readiness = Readiness::new(true, &status);
        readiness.access = P::access();
        readiness.pause_page_url = self.server.as_ref().map(PauseServer::url);
        readiness.pause_page_ready = readiness.pause_page_url.is_some();
        readiness.browser_read_warning = self.recovery.warning();
        readiness.browsers_closed_for_unreadable = self.closed.iter().cloned().collect();
        readiness
            .browser_statuses
            .insert(BROWSER_STATUS_KEY.to_string(), status);
        readiness
    }

    fn front(&mut self) -> Option<Front> {
        match self.platform.foreground() {
            Foreground::Browser(front) => Some(front),
            Foreground::Between | Foreground::Other => None,
        }
    }

    /// Asks the app to show the message when the browser in front cannot be read. Returns
    /// when to show it again.
    fn notice(&mut self, now: Instant) -> Option<Instant> {
        let front = match self.platform.foreground() {
            // The user did not leave the browser. The regular safety check looks again.
            Foreground::Between => return None,
            Foreground::Other => None,
            Foreground::Browser(front) => Some(front),
        }
        .filter(|front| self.recovery.is_unreadable(&front.process));
        let process = front.as_ref().map(|front| &front.process);
        if self.notices.update(process, now) {
            if let Some(front) = front {
                let _ = self.events.send(AgentEvent::BrowserUnreadable {
                    lockout: self.platform.lockout(&front.process),
                    name: front.name,
                });
            }
        }
        self.notices.next()
    }

    fn check_tab(&mut self, now: Instant) -> String {
        if self.server.is_none() {
            self.server = PauseServer::start().ok();
        }
        let Some(page) = self.server.as_ref().map(PauseServer::url) else {
            return PAGE_FAILED.into();
        };
        let rules = self.policy.browser_rules();
        let front = self.front();
        self.recovery.begin_check(
            front.as_ref().map(|front| &front.process),
            rules == BrowserRules::Apply,
            P::is_running,
        );
        match rules {
            BrowserRules::Unknown => return UNREACHABLE.into(),
            BrowserRules::None => return NO_RULES.into(),
            BrowserRules::Apply => {}
        }
        let Some(front) = front else {
            return NO_BROWSER.into();
        };
        if self.platform.lockout(&front.process).is_some() {
            self.recovery.mark_unreadable(&front.process, &front.name);
            return READING.into();
        }
        let tab = match self.platform.read(&front) {
            Tab::NoWindow => {
                self.recovery.resolved(&front.process);
                return NO_WINDOW.into();
            }
            Tab::Unreadable { window } => {
                self.recovery
                    .failed(&front.process, &front.name, window, now);
                return READING.into();
            }
            Tab::Page(tab) => tab,
        };
        self.recovery.resolved(&front.process);
        let blocked = tab.urls.into_iter().find(|url| {
            !is_pause_page(url, &page) && self.policy.should_block(url) == Decision::Block
        });
        match blocked {
            Some(url) => self.redirect(&front, &url, &page, now),
            None => CHECKING.into(),
        }
    }

    /// Re-reads everything right before acting; a change makes this check a no-op.
    fn redirect(&mut self, front: &Front, url: &str, page: &str, now: Instant) -> String {
        let same_front = self
            .front()
            .is_some_and(|now| now.process == front.process && now.window == front.window);
        let current = match same_front.then(|| self.platform.read(front)) {
            Some(Tab::Page(tab)) if tab.urls.iter().any(|current| current == url) => tab,
            _ => return CHANGED.into(),
        };
        if self.policy.should_block(url) != Decision::Block {
            return CHANGED.into();
        }
        if let Some(address) = &current.address {
            match self.platform.navigate(front, address, page) {
                Navigation::Submitted => return REDIRECTED.into(),
                Navigation::Failed => return CANNOT_OPEN.into(),
                Navigation::Refused => {}
            }
        }
        if let Some((pid, last, at)) = &self.last_new_tab {
            if *pid == front.process.pid
                && last == url
                && now.duration_since(*at) < NEW_TAB_DEBOUNCE
            {
                return REDIRECTED.into();
            }
        }
        self.last_new_tab = Some((front.process.pid, url.to_string(), now));
        if self.platform.open_tab(front, page) {
            REDIRECTED.into()
        } else {
            CANNOT_OPEN.into()
        }
    }

    /// Closes browsers that Hard Pause was locked out of for 30 s while rules apply, only
    /// while a fresh service reply says it enforces with no issues.
    fn guard(&mut self, now: Instant) -> Option<Instant> {
        if self.policy.browser_rules() != BrowserRules::Apply {
            self.lockouts.reset();
            self.closed.clear();
            return None;
        }
        let locked: Vec<Front> = self
            .platform
            .browsers()
            .into_iter()
            .filter(|browser| self.platform.lockout(&browser.process).is_some())
            .collect();
        let (eligible, next) = self
            .lockouts
            .update(now, locked.iter().map(|browser| browser.process.clone()));
        if eligible.is_empty() {
            return next;
        }
        if !self.policy.live_enforcing() {
            // Keep the streaks and try again soon.
            let retry = now + CLOSE_RETRY;
            return Some(next.map_or(retry, |next| next.min(retry)));
        }
        let mut closed = Vec::new();
        for browser in locked
            .iter()
            .filter(|browser| eligible.contains(&browser.process))
        {
            // Consume the streak first: a failed attempt restarts the wait.
            self.lockouts.forget(&browser.process);
            if self.policy.browser_rules() != BrowserRules::Apply {
                break;
            }
            if P::is_running(&browser.process)
                && self.platform.lockout(&browser.process).is_some()
                && P::close(&browser.process, self.policy.as_ref())
            {
                self.closed.insert(browser.name.clone());
                closed.push(browser.name.clone());
            }
        }
        if !closed.is_empty() {
            closed.sort();
            closed.dedup();
            let _ = self
                .events
                .send(AgentEvent::BrowsersClosedForUnreadable(closed));
        }
        next
    }
}
