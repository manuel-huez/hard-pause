//! Reads browsers with AT-SPI, the accessibility service of Linux desktops.
//!
//! Wayland lets no app type into another one, so a blocked page is replaced with the pause
//! page in a new tab, and its own tab is closed.

mod bus;
mod events;
pub(crate) mod process;
mod scan;

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::process::{Command, Stdio};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::Duration;

use crate::checker::{Foreground, Front, Navigation, Page, Platform, Tab};
use crate::schedule::Scheduler;
use crate::{unix, Lockout, ProcessIdentity, UrlPolicy};

use bus::{Bus, Node, ACTIVE};

/// A browser joins the accessibility bus within this time after its start.
const START_SECONDS: u64 = 10;
/// The longest wait for a browser to take the pause page.
const OPEN_WAIT: Duration = Duration::from_secs(3);

pub(crate) struct Linux {
    bus: Option<Bus>,
    /// The window in front, when it is a browser.
    window: Option<Node>,
}

impl Linux {
    /// Connects again when the bus does not answer, and gives the apps that take part. After
    /// a second failure there is no bus and nobody takes part, so a bus that the user
    /// stopped does not end the checks.
    fn connect(&mut self) -> Vec<(Node, u32)> {
        if let Some(Ok(apps)) = self.bus.as_ref().map(Bus::apps) {
            return apps;
        }
        let connected = Bus::connect().and_then(|bus| Ok((bus.apps()?, bus)));
        let (apps, bus) = connected.ok().unzip();
        self.bus = bus;
        apps.unwrap_or_default()
    }

    fn active_window(&self, app: &Node) -> Option<Node> {
        let bus = self.bus.as_ref()?;
        bus.children(app)
            .into_iter()
            .find(|window| bus.has_state(window, ACTIVE))
    }
}

/// True for a browser that had time to start and does not take part.
fn absent(apps: &[(Node, u32)], process: &ProcessIdentity) -> bool {
    process::seconds_running(process) >= START_SECONDS
        && !apps.iter().any(|(_, pid)| process::connects(*pid, process))
}

impl Platform for Linux {
    /// The close button of the tab.
    type Address = Node;
    type Events = ();

    fn start() -> Option<Self> {
        Some(Self {
            bus: None,
            window: None,
        })
    }

    fn watch(scheduler: Arc<Scheduler>) -> Option<()> {
        events::start(&scheduler)
    }

    fn access() -> Option<bool> {
        None
    }

    /// Asks only browsers and Hard Pause for their windows, never other apps.
    fn foreground(&mut self) -> Foreground {
        let apps = self.connect();
        self.window = None;
        let browsers = process::browsers();
        for browser in &browsers {
            let window = apps
                .iter()
                .filter(|(_, pid)| process::connects(*pid, &browser.process))
                .find_map(|(app, _)| self.active_window(app));
            if let Some(window) = window {
                let mut hasher = DefaultHasher::new();
                window.hash(&mut hasher);
                self.window = Some(window);
                return Foreground::Browser(Front {
                    window: hasher.finish() as isize,
                    ..browser.clone()
                });
            }
        }
        if apps
            .iter()
            .any(|(app, pid)| *pid == std::process::id() && self.active_window(app).is_some())
        {
            return Foreground::Between;
        }
        // Nothing tells if a browser that does not take part is in front. Assume it, so
        // that the user sees why it closes.
        browsers
            .into_iter()
            .find(|browser| absent(&apps, &browser.process))
            .map_or(Foreground::Other, Foreground::Browser)
    }

    fn is_running(process: &ProcessIdentity) -> bool {
        unix::is_running(process)
    }

    fn lockout(&self, process: &ProcessIdentity) -> Option<Lockout> {
        let apps = match &self.bus {
            // No answer in time says nothing about the browser.
            Some(bus) => bus.apps().ok()?,
            None => Vec::new(),
        };
        absent(&apps, process).then_some(Lockout::Unexposed)
    }

    fn browsers(&mut self) -> Vec<Front> {
        process::browsers()
    }

    fn read(&self, front: &Front) -> Tab<Node> {
        let scan = self
            .bus
            .as_ref()
            .zip(self.window.as_ref())
            .and_then(|(bus, window)| scan::scan(bus, window));
        match scan {
            Some(scan) => Tab::Page(Page {
                urls: scan.urls,
                address: scan.close,
            }),
            None => Tab::Unreadable {
                window: front.window,
            },
        }
    }

    /// Opens the pause page first: a browser quits when its last tab closes.
    fn navigate(&self, front: &Front, close: &Node, page: &str) -> Navigation {
        let opened = self.open_tab(front, page);
        let closed = self.bus.as_ref().is_some_and(|bus| bus.press(close));
        if opened && closed {
            Navigation::Submitted
        } else {
            Navigation::Failed
        }
    }

    /// Waits until the running browser took the page, which ends the command.
    fn open_tab(&self, front: &Front, page: &str) -> bool {
        let command = process::open_command(&front.process);
        let child = Command::new(&command[0])
            .args(&command[1..])
            .arg(page)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        let Ok(mut child) = child else {
            return false;
        };
        let (done, ended) = mpsc::channel();
        thread::spawn(move || {
            let _ = done.send(child.wait());
        });
        // A command that still runs became the browser itself.
        ended
            .recv_timeout(OPEN_WAIT)
            .map_or(true, |status| status.is_ok_and(|status| status.success()))
    }

    fn close(process: &ProcessIdentity, _: &dyn UrlPolicy) -> bool {
        unix::terminate(process)
    }
}
