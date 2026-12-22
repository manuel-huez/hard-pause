//! The Windows agent: a check thread (COM, UI Automation) and an event thread.

mod hook;
mod process;
mod registry;
mod uia;

use std::collections::hash_map::DefaultHasher;
use std::collections::BTreeSet;
use std::hash::{Hash, Hasher};
use std::process::Command;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP,
    VK_RETURN,
};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, IsWindowVisible};

use crate::address::is_pause_page;
use crate::guard::ElevationTracker;
use crate::notice::NoticeTimer;
use crate::pause_server::PauseServer;
use crate::recovery::ReadRecovery;
use crate::schedule::Scheduler;
use crate::{
    AgentEvent, BrowserRules, Decision, ProcessIdentity, Readiness, UrlPolicy, BROWSER_STATUS_KEY,
};

use hook::HookThread;
use registry::BrowserCatalog;
use uia::Uia;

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
        if !current.same_state(&readiness) {
            *current = readiness.clone();
            let _ = events.send(AgentEvent::Readiness(readiness));
        }
    }
}

pub(crate) struct Runtime {
    shared: Arc<Shared>,
    checker: Option<JoinHandle<()>>,
    hook: Option<HookThread>,
}

impl Runtime {
    pub(crate) fn start(policy: Arc<dyn UrlPolicy>, events: Sender<AgentEvent>) -> Self {
        let shared = Arc::new(Shared {
            scheduler: Arc::new(Scheduler::default()),
            readiness: Mutex::new(Readiness::new(true, READING)),
        });
        shared.scheduler.request(Instant::now());
        let hook = HookThread::spawn(Arc::clone(&shared.scheduler)).ok();
        let worker = Arc::clone(&shared);
        let checker = thread::Builder::new()
            .name("hard-pause-browser-checks".into())
            .spawn(move || run(&worker, policy, &events))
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
            hook,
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

impl Drop for Runtime {
    fn drop(&mut self) {
        self.shared.scheduler.stop();
        self.hook = None;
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

fn run(shared: &Shared, policy: Arc<dyn UrlPolicy>, events: &Sender<AgentEvent>) {
    // SAFETY: COM is initialized for this thread and uninitialized after all COM objects drop.
    if unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_err() {
        shared.set(stopped(START_FAILED), events);
        return;
    }
    match Uia::new() {
        Ok(uia) => {
            let mut checker = Checker::new(policy, events.clone(), uia);
            let mut last = Instant::now();
            while shared.scheduler.wait(last) {
                last = Instant::now();
                let (readiness, next) = checker.pass();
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
        Err(_) => shared.set(stopped(START_FAILED), events),
    }
    // SAFETY: balances the successful CoInitializeEx above; COM objects were dropped.
    unsafe { CoUninitialize() };
}

/// The foreground browser window.
struct Front {
    window: HWND,
    process: ProcessIdentity,
    name: String,
}

struct Checker {
    policy: Arc<dyn UrlPolicy>,
    events: Sender<AgentEvent>,
    uia: Uia,
    catalog: BrowserCatalog,
    server: Option<PauseServer>,
    recovery: ReadRecovery<ProcessIdentity>,
    notices: NoticeTimer<ProcessIdentity>,
    elevated: ElevationTracker<ProcessIdentity>,
    /// Process ID, URL hash and time of the last pause page opened in a new tab.
    last_new_tab: Option<(u32, u64, Instant)>,
    closed: BTreeSet<String>,
}

impl Checker {
    fn new(policy: Arc<dyn UrlPolicy>, events: Sender<AgentEvent>, uia: Uia) -> Self {
        Self {
            policy,
            events,
            uia,
            catalog: BrowserCatalog::default(),
            server: None,
            recovery: ReadRecovery::default(),
            notices: NoticeTimer::default(),
            elevated: ElevationTracker::default(),
            last_new_tab: None,
            closed: BTreeSet::new(),
        }
    }

    /// One check of the current tab and of elevated browsers. Returns the new readiness and
    /// the time of an extra check, if one is needed.
    fn pass(&mut self) -> (Readiness, Option<Instant>) {
        let status = self.check_tab();
        let notice_next = self.notice();
        let next = [self.recovery.retry_at(), notice_next, self.guard()]
            .into_iter()
            .flatten()
            .min();
        let status = self.recovery.warning().unwrap_or(status);
        (self.readiness(status), next)
    }

    fn readiness(&self, status: String) -> Readiness {
        let mut readiness = Readiness::new(true, &status);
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
        // SAFETY: plain Win32 call.
        let window = unsafe { GetForegroundWindow() };
        if window.is_invalid() {
            return None;
        }
        let process = process::window_process(window)?;
        let name = self.catalog.get().name_of(&process.image_path)?.to_string();
        Some(Front {
            window,
            process,
            name,
        })
    }

    /// Asks the app to show the message when the browser in front cannot be read. Returns
    /// when to show it again.
    fn notice(&mut self) -> Option<Instant> {
        // SAFETY: plain Win32 call.
        let window = unsafe { GetForegroundWindow() };
        // Between two windows nothing is in front, and the message itself can be. Neither
        // means that the user left the browser.
        let own = process::window_process(window).is_some_and(|p| p.pid == std::process::id());
        if window.is_invalid() || own {
            // The regular safety check looks again.
            return None;
        }
        let front = self
            .front()
            .filter(|front| self.recovery.is_unreadable(&front.process));
        let process = front.as_ref().map(|front| &front.process);
        if self.notices.update(process, Instant::now()) {
            if let Some(front) = front {
                let _ = self.events.send(AgentEvent::BrowserUnreadable {
                    closes: process::has_higher_rights(&front.process),
                    name: front.name,
                });
            }
        }
        self.notices.next()
    }

    fn check_tab(&mut self) -> String {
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
            process::is_running,
        );
        match rules {
            BrowserRules::Unknown => return UNREACHABLE.into(),
            BrowserRules::None => return NO_RULES.into(),
            BrowserRules::Apply => {}
        }
        let Some(front) = front else {
            return NO_BROWSER.into();
        };
        // SAFETY: plain Win32 call.
        if !unsafe { IsWindowVisible(front.window) }.as_bool() {
            return NO_WINDOW.into();
        }
        // UI Automation cannot read a process with higher rights.
        if process::has_higher_rights(&front.process) {
            self.recovery.mark_unreadable(&front.process, &front.name);
            return READING.into();
        }
        let scan = self
            .uia
            .scan(front.window, front.process.pid)
            .filter(uia::Scan::readable);
        let Some(scan) = scan else {
            self.recovery.failed(
                &front.process,
                &front.name,
                front.window.0 as isize,
                Instant::now(),
            );
            return READING.into();
        };
        self.recovery.resolved(&front.process);
        let blocked = scan.urls().into_iter().find(|url| {
            !is_pause_page(url, &page) && self.policy.should_block(url) == Decision::Block
        });
        match blocked {
            Some(url) => self.redirect(&front, &url, &page),
            None => CHECKING.into(),
        }
    }

    /// Re-reads everything right before acting; a change makes this check a no-op.
    fn redirect(&mut self, front: &Front, url: &str, page: &str) -> String {
        let same_front = self
            .front()
            .is_some_and(|now| now.window == front.window && now.process == front.process);
        let current = same_front
            .then(|| self.uia.scan(front.window, front.process.pid))
            .flatten()
            .filter(|scan| scan.urls().iter().any(|current| current == url));
        let Some(current) = current.filter(|_| self.policy.should_block(url) == Decision::Block)
        else {
            return CHANGED.into();
        };
        if let Some(address) = current.address.as_ref().filter(|address| !address.focused) {
            if address.focus_and_set(page) {
                // SAFETY: plain Win32 call.
                let still_front = unsafe { GetForegroundWindow() } == front.window;
                let submitted = still_front && address.has_focus() && press_enter();
                return if submitted { REDIRECTED } else { CANNOT_OPEN }.into();
            }
        }
        // Without a usable address field, open the pause page in a new tab.
        let mut hasher = DefaultHasher::new();
        url.hash(&mut hasher);
        let url_hash = hasher.finish();
        if let Some((pid, hash, at)) = self.last_new_tab {
            if pid == front.process.pid && hash == url_hash && at.elapsed() < NEW_TAB_DEBOUNCE {
                return REDIRECTED.into();
            }
        }
        self.last_new_tab = Some((front.process.pid, url_hash, Instant::now()));
        match Command::new(&front.process.image_path).arg(page).spawn() {
            Ok(_) => REDIRECTED.into(),
            Err(_) => CANNOT_OPEN.into(),
        }
    }

    /// Closes browsers that stayed unreadable with higher rights for 30 s while rules apply.
    /// This user process cannot close a process with higher rights, so the service closes
    /// it, only while a fresh service reply says it enforces with no issues.
    fn guard(&mut self) -> Option<Instant> {
        if self.policy.browser_rules() != BrowserRules::Apply {
            self.elevated.reset();
            self.closed.clear();
            return None;
        }
        let browsers = self.catalog.get();
        let candidates: Vec<(ProcessIdentity, String)> = process::window_owners()
            .into_iter()
            .filter_map(|process| {
                let name = browsers.name_of(&process.image_path)?.to_string();
                process::has_higher_rights(&process).then_some((process, name))
            })
            .collect();
        let (eligible, next) = self.elevated.update(
            Instant::now(),
            candidates.iter().map(|(process, _)| process.clone()),
        );
        if eligible.is_empty() {
            return next;
        }
        if !self.policy.live_enforcing() {
            // Keep the streaks and try again soon.
            let retry = Instant::now() + CLOSE_RETRY;
            return Some(next.map_or(retry, |next| next.min(retry)));
        }
        let mut closed = Vec::new();
        for (process, name) in candidates
            .iter()
            .filter(|(process, _)| eligible.contains(process))
        {
            // Consume the streak first: a failed attempt restarts the wait.
            self.elevated.forget(process);
            if self.policy.browser_rules() != BrowserRules::Apply {
                break;
            }
            // Same process, still unreadable.
            if process::has_higher_rights(process) && self.policy.close_unreadable(process) {
                self.closed.insert(name.clone());
                closed.push(name.clone());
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

/// Presses Enter in the focused control of the foreground window.
fn press_enter() -> bool {
    let key = |flags: KEYBD_EVENT_FLAGS| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VK_RETURN,
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let inputs = [key(KEYBD_EVENT_FLAGS(0)), key(KEYEVENTF_KEYUP)];
    let size = i32::try_from(std::mem::size_of::<INPUT>()).unwrap_or(i32::MAX);
    // SAFETY: the inputs array is valid for the call.
    unsafe { SendInput(&inputs, size) == 2 }
}
