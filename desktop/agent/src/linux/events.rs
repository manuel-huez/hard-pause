//! Asks for a check when a browser window comes to the front or shows another page.

use std::sync::{Arc, Weak};
use std::thread;
use std::time::Duration;

use zbus::blocking::MessageIterator;

use super::bus::{Bus, REGISTRY};
use crate::schedule::Scheduler;

/// The name for the registry and the match rule for the signal.
const EVENTS: [(&str, &str); 3] = [
    (
        "window:activate",
        "type='signal',interface='org.a11y.atspi.Event.Window',member='Activate'",
    ),
    (
        "document:load-complete",
        "type='signal',interface='org.a11y.atspi.Event.Document',member='LoadComplete'",
    ),
    // The title of the window.
    (
        "object:property-change:accessible-name",
        "type='signal',interface='org.a11y.atspi.Event.Object',member='PropertyChange',arg0='accessible-name'",
    ),
];

/// Runs until the scheduler is dropped.
pub(crate) fn start(scheduler: &Arc<Scheduler>) -> Option<()> {
    let scheduler = Arc::downgrade(scheduler);
    thread::Builder::new()
        .name("hard-pause-browser-events".into())
        .spawn(move || {
            while scheduler.strong_count() > 0 {
                if let Err(error) = listen(&scheduler) {
                    eprintln!("Hard Pause lost the browser events: {error}");
                }
                thread::sleep(Duration::from_secs(5));
            }
        })
        .ok()
        .map(drop)
}

fn listen(scheduler: &Weak<Scheduler>) -> zbus::Result<()> {
    let Bus(connection) = Bus::connect()?;
    for (event, rule) in EVENTS {
        connection.call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "AddMatch",
            &rule,
        )?;
        connection.call_method(
            Some(REGISTRY),
            "/org/a11y/atspi/registry",
            Some(REGISTRY),
            "RegisterEvent",
            &event,
        )?;
    }
    for message in MessageIterator::from(connection) {
        message?;
        let Some(scheduler) = scheduler.upgrade() else {
            break;
        };
        scheduler.request_soon();
    }
    Ok(())
}
