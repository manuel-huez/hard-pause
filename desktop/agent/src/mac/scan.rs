//! Finds the page and the address field in a browser window. It reads the document's own
//! URL, never text typed in the address field.

use std::collections::VecDeque;

use crate::address::is_address_field;

use super::ax::Element;

const SCAN_LIMIT: usize = 400;

/// The parts of an Accessibility element that a scan reads.
pub(crate) trait Node: Clone + PartialEq {
    fn pid(&self) -> Option<i32>;
    fn text(&self, name: &str) -> Option<String>;
    fn children(&self) -> Vec<Self>;
}

impl Node for Element {
    fn pid(&self) -> Option<i32> {
        self.pid()
    }

    fn text(&self, name: &str) -> Option<String> {
        self.text(name)
    }

    fn children(&self) -> Vec<Self> {
        self.children()
    }
}

pub(crate) struct Scan<N> {
    pub(crate) url: String,
    pub(crate) address: Option<N>,
}

fn url<N: Node>(node: &N, attribute: &str) -> Option<String> {
    let text = node.text(attribute)?;
    let (scheme, _) = text.split_once(':')?;
    (!scheme.is_empty()
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c)))
    .then_some(text)
}

pub(crate) fn scan<N: Node>(window: &N, pid: i32) -> Option<Scan<N>> {
    if window.pid() != Some(pid) {
        return None;
    }
    let mut queue = VecDeque::from([window.clone()]);
    let mut page: Option<String> = None;
    let mut address = None;
    for _ in 0..SCAN_LIMIT {
        if page.is_some() && address.is_some() {
            break;
        }
        let Some(node) = queue.pop_front() else { break };
        if node.pid() != Some(pid) {
            continue;
        }
        let role = node.text("AXRole").unwrap_or_default();
        if role == "AXWebArea" {
            // Page content is large and cannot contain the browser's address field.
            if let Some(url) = url(&node, "AXURL") {
                page.get_or_insert(url);
            } else {
                // Ladybird puts the page's web area in a scroll area inside a web area
                // without a URL.
                queue.extend(node.children().into_iter().filter(|child| {
                    matches!(
                        child.text("AXRole").as_deref(),
                        Some("AXWebArea" | "AXScrollArea")
                    )
                }));
            }
            continue;
        }
        if address.is_none() && (role == "AXComboBox" || role == "AXTextField") {
            let text = ["AXTitle", "AXDescription", "AXHelp"]
                .iter()
                .filter_map(|name| node.text(name))
                .collect::<Vec<_>>()
                .join(" ");
            let id = node.text("AXIdentifier").unwrap_or_default();
            if is_address_field(&text, &id, "") {
                address = Some(node.clone());
            }
        }
        queue.extend(node.children());
    }
    // Chromium browsers can expose the current URL on the window without a web area.
    let url = page.or_else(|| url(window, "AXDocument"))?;
    Some(Scan { url, address })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, PartialEq, Default)]
    struct Fake {
        pid: i32,
        values: Vec<(&'static str, &'static str)>,
        children: Vec<Fake>,
    }

    impl Node for Fake {
        fn pid(&self) -> Option<i32> {
            Some(self.pid)
        }
        fn text(&self, name: &str) -> Option<String> {
            assert_ne!(name, "AXValue", "a scan never reads typed text");
            let (_, value) = self.values.iter().find(|(key, _)| *key == name)?;
            Some((*value).to_string())
        }
        fn children(&self) -> Vec<Self> {
            self.children.clone()
        }
    }

    fn node(values: &[(&'static str, &'static str)], children: Vec<Fake>) -> Fake {
        Fake {
            pid: 7,
            values: values.to_vec(),
            children,
        }
    }

    #[test]
    fn finds_the_page_in_nested_web_areas() {
        let page = node(
            &[("AXRole", "AXWebArea"), ("AXURL", "https://example.com/a")],
            vec![node(
                &[("AXRole", "AXTextField"), ("AXTitle", "Email address")],
                vec![],
            )],
        );
        let scroll = node(&[("AXRole", "AXScrollArea")], vec![page]);
        let field = node(
            &[
                ("AXRole", "AXTextField"),
                ("AXIdentifier", "QApplication.LadybirdLocationEdit"),
            ],
            vec![],
        );
        let window = node(
            &[("AXRole", "AXWindow")],
            vec![
                node(&[("AXRole", "AXWebArea")], vec![scroll]),
                field.clone(),
            ],
        );
        let scan = scan(&window, 7).unwrap();
        assert_eq!(scan.url, "https://example.com/a");
        assert!(scan.address == Some(field), "not the field in the page");
        assert!(super::scan(&window, 8).is_none(), "another process");
    }

    #[test]
    fn falls_back_to_the_window_document() {
        let window = |document| node(&[("AXRole", "AXWindow"), ("AXDocument", document)], vec![]);
        assert_eq!(
            scan(&window("https://example.com/"), 7).unwrap().url,
            "https://example.com/"
        );
        assert!(scan(&window("relative/path"), 7).is_none());
    }
}
