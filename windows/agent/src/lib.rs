//! Browser protection for Hard Pause on Windows.
//!
//! The agent reads the current tab of the foreground browser with UI Automation, asks the
//! injected [`UrlPolicy`] whether to block it, and sends blocked tabs to a local pause
//! page. It never logs or stores URLs. On other systems [`Agent::start`] returns an agent
//! that reports `supported: false`.

// The pure modules are used only by the Windows runtime and by tests.
#![cfg_attr(not(windows), allow(dead_code))]

use std::collections::BTreeMap;
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;

mod address;
mod browsers;
pub use browsers::known_browser_name;
mod guard;
mod notice;
pub mod pause_server;
mod recovery;
mod schedule;

#[cfg(windows)]
mod win;

/// The key of the browser status in [`Readiness::browser_statuses`].
pub const BROWSER_STATUS_KEY: &str = "browsers";

/// What to do with a page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Allow,
    Block,
}

/// What the policy knows about website rules.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrowserRules {
    /// No service reply and no saved rules yet.
    Unknown,
    /// No active, waiting-for-break or waiting-for-full-unlock block has website rules.
    None,
    Apply,
}

/// Decides which pages to block. Called on the agent's thread.
pub trait UrlPolicy: Send + Sync {
    /// Called only with `http` and `https` URLs, never with the pause page. Keep it fast.
    fn should_block(&self, url: &str) -> Decision;
    /// The current rules, from the service or the last saved copy. Keep it fast.
    fn browser_rules(&self) -> BrowserRules;
    /// True only if a service reply at most 10 s old says it enforces with no issues. May
    /// ask the service and block for a few seconds.
    fn live_enforcing(&self) -> bool;
    /// Asks the service to close a browser that runs with higher rights. The agent checked
    /// the identity just before. True when the service closed it. Blocks until it replies.
    fn close_unreadable(&self, process: &ProcessIdentity) -> bool;
}

/// A process, identified so that a reused process ID never matches.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessIdentity {
    pub pid: u32,
    /// Creation time as a Windows FILETIME (100 ns since 1601).
    pub created: u64,
    pub image_path: String,
}

/// Messages from the agent to the app.
#[derive(Clone, Debug, PartialEq)]
pub enum AgentEvent {
    /// Readiness changed (ignoring `observedAt`).
    Readiness(Readiness),
    /// The browser in front cannot be read while rules apply. Sent each time the user
    /// switches to it and every 5 minutes while they stay. `closes`: it runs with higher
    /// rights, so it closes after 30 s.
    BrowserUnreadable { name: String, closes: bool },
    /// Browsers closed because they stayed unreadable with higher rights while rules applied.
    BrowsersClosedForUnreadable(Vec<String>),
}

/// Browser protection state for the app, like the macOS worker readiness JSON.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Readiness {
    /// Milliseconds since the Unix epoch.
    pub observed_at: u64,
    /// False when browser checks do not exist on this system.
    pub supported: bool,
    pub running: bool,
    pub pause_page_ready: bool,
    #[serde(rename = "pausePageURL")]
    pub pause_page_url: Option<String>,
    pub browser_statuses: BTreeMap<String, String>,
    pub browser_read_warning: Option<String>,
    pub browsers_closed_for_unreadable: Vec<String>,
}

impl Readiness {
    fn new(supported: bool, status: &str) -> Self {
        Self {
            observed_at: now_millis(),
            supported,
            running: supported,
            pause_page_ready: false,
            pause_page_url: None,
            browser_statuses: BTreeMap::from([(
                BROWSER_STATUS_KEY.to_string(),
                status.to_string(),
            )]),
            browser_read_warning: None,
            browsers_closed_for_unreadable: Vec::new(),
        }
    }

    /// Equal apart from `observedAt`.
    fn same_state(&self, other: &Self) -> bool {
        Self {
            observed_at: other.observed_at,
            ..self.clone()
        } == *other
    }
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}

/// Starts browser protection.
pub struct Agent;

impl Agent {
    /// Starts the agent threads. Events go to `events`; a closed receiver is ignored.
    pub fn start(policy: Arc<dyn UrlPolicy>, events: Sender<AgentEvent>) -> AgentHandle {
        AgentHandle {
            runtime: imp::Runtime::start(policy, events),
        }
    }
}

/// Controls a running agent. Dropping it stops the agent.
pub struct AgentHandle {
    runtime: imp::Runtime,
}

impl AgentHandle {
    /// Asks for a check soon, for example after the rules changed. Bursts merge into one check.
    pub fn trigger_check(&self) {
        self.runtime.trigger_check();
    }

    pub fn readiness(&self) -> Readiness {
        let mut readiness = self.runtime.readiness();
        readiness.observed_at = now_millis();
        readiness
    }

    /// Stops the threads and the pause page server.
    pub fn stop(self) {}
}

#[cfg(windows)]
use win as imp;

#[cfg(not(windows))]
mod imp {
    use super::*;

    pub(crate) struct Runtime;

    impl Runtime {
        pub(crate) fn start(_: Arc<dyn UrlPolicy>, _: Sender<AgentEvent>) -> Self {
            Self
        }

        pub(crate) fn trigger_check(&self) {}

        pub(crate) fn readiness(&self) -> Readiness {
            Readiness::new(false, "Browser checks are not supported on this system.")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readiness_json_uses_the_shared_field_names() {
        let mut readiness = Readiness::new(true, "Checking current tab");
        readiness.observed_at = 1;
        readiness.pause_page_url = Some("http://127.0.0.1:1/BlockedPage/index.html".into());
        let json = serde_json::to_value(&readiness).unwrap();
        let keys: Vec<&str> = json
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            [
                "browserReadWarning",
                "browserStatuses",
                "browsersClosedForUnreadable",
                "observedAt",
                "pausePageReady",
                "pausePageURL",
                "running",
                "supported",
            ]
        );
        let mut later = readiness.clone();
        later.observed_at = 2;
        assert!(readiness.same_state(&later));
    }

    #[cfg(not(windows))]
    #[test]
    fn other_systems_report_unsupported() {
        let (sender, _receiver) = std::sync::mpsc::channel();
        struct Never;
        impl UrlPolicy for Never {
            fn should_block(&self, _: &str) -> Decision {
                Decision::Allow
            }
            fn browser_rules(&self) -> BrowserRules {
                BrowserRules::None
            }
            fn live_enforcing(&self) -> bool {
                false
            }
            fn close_unreadable(&self, _: &ProcessIdentity) -> bool {
                false
            }
        }
        let handle = Agent::start(Arc::new(Never), sender);
        handle.trigger_check();
        let readiness = handle.readiness();
        assert!(!readiness.supported && !readiness.running);
        handle.stop();
    }
}
