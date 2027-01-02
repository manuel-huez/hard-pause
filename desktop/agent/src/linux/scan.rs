//! Reads the current tab of a browser window.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use super::bus::{Bus, Node, FOCUSED, SELECTED, SHOWING};
use crate::address::{is_address_field, normalize};

/// Elements read per window.
const SCAN_LIMIT: usize = 400;
/// A browser that stops responding must not block every other check.
const TIMEOUT: Duration = Duration::from_secs(5);

/// Roles of elements.
const COMBO_BOX: u32 = 11;
const PAGE_TAB: u32 = 37;
const TEXT: u32 = 61;
const ENTRY: u32 = 79;
const DOCUMENT_FRAME: u32 = 82;
const DOCUMENT_WEB: u32 = 95;

#[derive(Default)]
pub(crate) struct Scan {
    /// Every page that shows, as in a split view, and the address field, unless the user
    /// edits it.
    pub(crate) urls: Vec<String>,
    /// The close button of the current tab, when only its page shows.
    pub(crate) close: Option<Node>,
}

/// Breadth-first scan of the elements that show, without the content of web pages.
/// `None` when there is no page and no address field.
pub(crate) fn scan(bus: &Bus, window: &Node) -> Option<Scan> {
    bus.attributes(window);
    let mut scan = Scan::default();
    let mut readable = false;
    let mut queue = VecDeque::from([window.clone()]);
    let mut pages = 0;
    let deadline = Instant::now() + TIMEOUT;
    for _ in 0..SCAN_LIMIT {
        if Instant::now() >= deadline {
            return None;
        }
        let Some(node) = queue.pop_front() else {
            break;
        };
        if !bus.has_state(&node, SHOWING) {
            continue;
        }
        match bus.role(&node) {
            DOCUMENT_FRAME | DOCUMENT_WEB => {
                let attributes = bus.document_attributes(&node);
                let url = ["DocURL", "URI"]
                    .iter()
                    .filter_map(|key| attributes.get(*key))
                    .find_map(|url| normalize(url));
                // Without one it is a dialog, or a window made of HTML that holds the page.
                if let Some(url) = url {
                    readable = true;
                    pages += 1;
                    scan.urls.push(url);
                    continue;
                }
            }
            ENTRY | COMBO_BOX | TEXT => {
                let attributes = bus.attributes(&node);
                let attribute = |key: &str| attributes.get(key).map_or("", String::as_str);
                let text = bus.text(&node);
                // Qt browsers give the field no name.
                if text.contains("://")
                    || is_address_field(&bus.name(&node), attribute("id"), attribute("class"))
                {
                    readable = true;
                    if !bus.has_state(&node, FOCUSED) {
                        scan.urls.extend(normalize(&text));
                    }
                    continue;
                }
            }
            PAGE_TAB => {
                if bus.has_state(&node, SELECTED) {
                    scan.close = bus.children(&node).into_iter().find(|child| {
                        bus.attributes(child)
                            .get("class")
                            .is_some_and(|class| class.to_lowercase().contains("close"))
                    });
                }
                continue;
            }
            _ => {}
        }
        queue.extend(bus.children(&node));
    }
    if pages > 1 {
        scan.close = None;
    }
    scan.urls.dedup();
    readable.then_some(scan)
}
