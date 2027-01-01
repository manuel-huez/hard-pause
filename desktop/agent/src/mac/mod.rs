//! Reads browsers with Accessibility.

mod apps;
mod ax;
mod events;
pub(crate) mod process;
mod scan;
pub mod screen_time;

use std::collections::VecDeque;
use std::process::Command;
use std::sync::Arc;

use objc2_application_services::AXError;
use objc2_core_graphics::{CGEvent, CGEventFlags};

use crate::checker::{Foreground, Front, Navigation, Page, Platform, Tab};
use crate::schedule::Scheduler;
use crate::{unix, Lockout, ProcessIdentity, UrlPolicy};

use ax::Element;

const RETURN_KEY: u16 = 36;

pub(crate) struct Mac;

impl Platform for Mac {
    type Address = Element;
    type Events = events::Events;

    fn start() -> Option<Self> {
        Some(Self)
    }

    fn watch(scheduler: Arc<Scheduler>) -> Option<events::Events> {
        Some(events::Events::start(scheduler))
    }

    fn access() -> Option<bool> {
        Some(ax::trusted())
    }

    fn foreground(&mut self) -> Foreground {
        let Some(app) = apps::front() else {
            return Foreground::Between;
        };
        if u32::try_from(app.processIdentifier()) == Ok(std::process::id()) {
            return Foreground::Between;
        }
        apps::browser(&app).map_or(Foreground::Other, Foreground::Browser)
    }

    fn is_running(process: &ProcessIdentity) -> bool {
        unix::is_running(process)
    }

    fn lockout(&self, _: &ProcessIdentity) -> Option<Lockout> {
        (!ax::trusted()).then_some(Lockout::Accessibility)
    }

    fn browsers(&mut self) -> Vec<Front> {
        apps::running()
    }

    fn read(&self, front: &Front) -> Tab<Element> {
        let pid = unix::pid(&front.process);
        let application = Element::application(pid);
        // Some browsers build a web area only after a client asks for it.
        application.enable("AXManualAccessibility");
        let focused = match application.get("AXFocusedWindow") {
            Err(AXError::NoValue) => return Tab::NoWindow,
            _ => application.element("AXFocusedWindow"),
        };
        // A dialog, such as the one to choose a file, is a sheet on the browser window.
        let mut window = focused.clone();
        while let Some(sheet) = window
            .as_ref()
            .filter(|it| it.text("AXRole").as_deref() == Some("AXSheet"))
        {
            window = sheet.element("AXParent");
        }
        let has_dialog = window != focused;
        let scan = window.as_ref().and_then(|window| scan::scan(window, pid));
        let Some(scan) = scan else {
            // Chromium counts requests and restarts its two-second delay on each write.
            if !application.flag("AXEnhancedUserInterface") {
                application.enable("AXEnhancedUserInterface");
            }
            return Tab::Unreadable {
                window: window.as_ref().map_or(0, Element::hash),
            };
        };
        Tab::Page(Page {
            urls: vec![scan.url],
            address: scan
                .address
                // Return could confirm the dialog.
                .filter(|address| !has_dialog && !is_being_edited(address, &application)),
        })
    }

    fn navigate(&self, front: &Front, address: &Element, page: &str) -> Navigation {
        let pid = unix::pid(&front.process);
        // Qt browsers such as Ladybird ignore new text until a key edits it, so type the
        // last character.
        let qt = address
            .text("AXIdentifier")
            .is_some_and(|id| id.starts_with("QApplication."));
        let split = page
            .char_indices()
            .next_back()
            .map_or(0, |(index, _)| index);
        let (text, last) = page.split_at(if qt { split } else { page.len() });
        if !address.settable("AXValue")
            || !address.enable("AXFocused")
            || !address.set_text("AXValue", text)
        {
            return Navigation::Refused;
        }
        let typed = last.is_empty() || press(pid, 0, last);
        let submitted = typed
            && if address.has_action("AXConfirm") {
                address.perform("AXConfirm")
            } else {
                press(pid, RETURN_KEY, "")
            };
        if submitted {
            Navigation::Submitted
        } else {
            Navigation::Failed
        }
    }

    fn open_tab(&self, front: &Front, page: &str) -> bool {
        apps::bundle_path(unix::pid(&front.process)).is_some_and(|bundle| {
            Command::new("/usr/bin/open")
                .arg("-a")
                .arg(bundle)
                .arg(page)
                .status()
                .is_ok_and(|status| status.success())
        })
    }

    fn close(process: &ProcessIdentity, _: &dyn UrlPolicy) -> bool {
        unix::terminate(process)
    }
}

/// Some browsers report a text child of the address field as the focused element.
fn is_being_edited(address: &Element, application: &Element) -> bool {
    if address.flag("AXFocused") {
        return true;
    }
    let Some(focused) = application.element("AXFocusedUIElement") else {
        return false;
    };
    let mut queue = VecDeque::from([address.clone()]);
    for _ in 0..16 {
        let Some(element) = queue.pop_front() else {
            return false;
        };
        if element == focused {
            return true;
        }
        queue.extend(element.children());
    }
    false
}

/// Sends one key press to a process. `text` replaces the key's own character.
fn press(pid: i32, key: u16, text: &str) -> bool {
    let characters: Vec<u16> = text.encode_utf16().collect();
    let events = [true, false].map(|down| CGEvent::new_keyboard_event(None, key, down));
    if events.iter().any(Option::is_none) {
        return false;
    }
    for event in events.iter().flatten() {
        CGEvent::set_flags(Some(event), CGEventFlags(0));
        if !characters.is_empty() {
            // SAFETY: the pointer and length describe `characters`.
            unsafe {
                CGEvent::keyboard_set_unicode_string(
                    Some(event),
                    characters.len() as _,
                    characters.as_ptr(),
                );
            }
        }
        CGEvent::post_to_pid(pid, Some(event));
    }
    true
}
