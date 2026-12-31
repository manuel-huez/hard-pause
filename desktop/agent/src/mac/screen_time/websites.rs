//! The Allowed and Blocked website lists of Screen Time.

use std::collections::HashSet;
use std::thread::sleep;
use std::time::{Duration, Instant};

use hard_pause_core::policy::normalize_domain;
use url::{Host, Url};

use super::strings::{row_parts, Stage, WebFilter};
use super::ui::{is_secure, settle, wait_for, Result, POLL, WEBSITE_LIST};
use super::{Element, Failure, ScreenTime, BUTTON};

/// An entry of a Screen Time website list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Website {
    /// The text that Screen Time shows.
    pub text: String,
    /// The domain, when the entry covers a whole website.
    pub domain: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Websites {
    pub restricted: Vec<Website>,
    pub allowed: Vec<Website>,
}

/// Domains to add, and the texts of the entries to remove.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WebsiteChanges {
    pub add_restricted: Vec<String>,
    pub remove_restricted: Vec<String>,
    pub add_allowed: Vec<String>,
    pub remove_allowed: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Shown {
    Alone,
    /// The list also has apps, which stay as they are.
    WithApps,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Restricted,
    Allowed,
}

struct Row {
    element: Element,
    website: Website,
}

struct List {
    rows: Vec<Row>,
    add: Element,
    remove: Option<Element>,
}

impl List {
    fn has(&self, domain: &str) -> bool {
        self.rows
            .iter()
            .any(|row| row.website.domain.as_deref() == Some(domain))
    }
}

pub(super) struct Form {
    field: Element,
    done: Element,
    cancel: Element,
}

const UNAVAILABLE: Failure = Failure::WebsiteSyncUnavailable;

/// The address in the texts of a row. A row can also show a page title.
fn website(texts: &[String]) -> Option<Website> {
    let addresses: Vec<(&str, String)> = texts
        .iter()
        .flat_map(|text| std::iter::once(text.trim()).chain(row_parts(text)))
        .filter(|text| text.contains('.'))
        .filter_map(|text| Some((text, address_domain(text)?)))
        .collect();
    let domains: HashSet<&String> = addresses.iter().map(|(_, domain)| domain).collect();
    if domains.len() != 1 {
        return None;
    }
    let (text, domain) = addresses.into_iter().next()?;
    Some(Website {
        text: text.to_owned(),
        domain: covers_whole_website(text).then_some(domain),
    })
}

fn address_domain(text: &str) -> Option<String> {
    match web_url(text).as_ref().and_then(Url::host) {
        Some(Host::Domain(host)) => normalize_domain(host),
        Some(address) => normalize_domain(&address.to_string()),
        None => normalize_domain(text),
    }
}

fn web_url(text: &str) -> Option<Url> {
    Url::parse(text)
        .ok()
        .filter(|url| ["http", "https"].contains(&url.scheme()))
}

fn covers_whole_website(text: &str) -> bool {
    web_url(text).is_none_or(|url| {
        url.port().is_none()
            && url.path() == "/"
            && url.query().is_none()
            && url.fragment().is_none()
    })
}

impl ScreenTime {
    /// Reads the lists, asks `plan` for the changes and makes them in the same visit. After a
    /// change it reads the lists again from the start. Returns the final lists. A second
    /// attempt asks `plan` again.
    pub fn sync_websites<E>(
        &self,
        code: &str,
        mut plan: impl FnMut(&Websites) -> std::result::Result<WebsiteChanges, E>,
    ) -> Result<std::result::Result<Websites, E>> {
        self.run("sync_websites", || {
            self.open_websites(code)?;
            let found = self.read_lists()?;
            let changes = match plan(&found) {
                Ok(changes) => changes,
                Err(stop) => {
                    self.close_websites()?;
                    return Ok(Err(stop));
                }
            };
            for text in &changes.remove_allowed {
                self.remove_website(text, Kind::Allowed, code)?;
            }
            for domain in &changes.add_restricted {
                self.add_website(domain, Kind::Restricted, code)?;
            }
            for text in &changes.remove_restricted {
                self.remove_website(text, Kind::Restricted, code)?;
            }
            for domain in &changes.add_allowed {
                self.add_website(domain, Kind::Allowed, code)?;
            }
            self.close_websites()?;
            if changes == WebsiteChanges::default() {
                return Ok(Ok(found));
            }
            self.open_websites(code)?;
            let updated = self.read_lists()?;
            self.close_websites()?;
            Ok(Ok(updated))
        })
    }

    fn read_lists(&self) -> Result<Websites> {
        let read = |kind| -> Result<Vec<Website>> {
            let rows = self.website_list(kind)?.rows;
            Ok(rows.into_iter().map(|row| row.website).collect())
        };
        Ok(Websites {
            restricted: read(Kind::Restricted)?,
            allowed: read(Kind::Allowed)?,
        })
    }

    fn open_websites(&self, code: &str) -> Result {
        self.require_restrictions(Some(code))?;
        match self.web_filter()? {
            WebFilter::LimitAdult => {}
            other => {
                self.close_restrictions()?;
                return Err(if other == WebFilter::ApprovedOnly {
                    Failure::UnsupportedWebsitePolicy
                } else {
                    Failure::WebFilterNotVerified
                });
            }
        }
        let sheet = self.prompt()?.ok_or(Failure::MissingControl("Filtering"))?;
        if self.0.role(&self.filter_control_in(&sheet)?) == "AXButton" {
            self.dismiss(&sheet)?;
            self.website_picker().map(drop)
        } else {
            let customize = self
                .0
                .control(&self.0.nodes(&sheet)?, BUTTON, &[], &["Customize…"])?;
            self.press_authorized(&customize, Some(code))
        }
    }

    fn close_websites(&self) -> Result {
        if let Some(sheet) = self.prompt()? {
            self.website_section(Kind::Allowed, &sheet)?;
            self.dismiss(&sheet)?;
            self.close_restrictions()
        } else {
            self.website_picker()?;
            self.go_back()?;
            self.apps_row(&self.home_controls()?)?
                .ok_or(Failure::MissingControl("Apps & Websites"))?;
            self.require_summary(WebFilter::LimitAdult)
        }
    }

    // MARK: - Changes

    fn add_website(&self, domain: &str, kind: Kind, code: &str) -> Result {
        let mut phase = "checking the website list";
        let result = self.enter_website(domain, kind, code, &mut phase);
        result.map_err(|reason| {
            self.0.save_report(phase);
            if let Ok(form) = self.website_form() {
                let _ = self.0.press(&form.cancel);
                settle();
            }
            Failure::WebsiteEntry {
                phase,
                reason: Box::new(reason),
            }
        })
    }

    fn asks_for_code(&self) -> bool {
        self.code_prompt(Some(Stage::Authenticate)).is_ok()
    }

    fn enter_website(
        &self,
        domain: &str,
        kind: Kind,
        code: &str,
        phase: &mut &'static str,
    ) -> Result {
        let list = self.website_list(kind)?;
        if list.has(domain) {
            return Ok(());
        }
        let form = self.open_website_form(&list.add, kind, code, phase)?;
        let is_on = |node: &Element, name| self.0.flag(node, name) == Some(true);

        *phase = "waiting for the URL field";
        if !is_on(&form.field, "AXFocused")
            && form.field.settable("AXFocused")
            && !form.field.enable("AXFocused")
        {
            return Err(UNAVAILABLE);
        }
        wait_for(3, || {
            Ok((is_on(&form.field, "AXEnabled") && is_on(&form.field, "AXFocused")).then_some(()))
        })
        .ok_or(UNAVAILABLE)?;

        *phase = "writing the URL";
        let url = format!("https://{domain}");
        if !form.field.set_text("AXValue", &url) {
            return Err(UNAVAILABLE);
        }
        *phase = "checking the entered URL and Done button";
        self.wait_for_url(&form, &url)?;

        *phase = "saving the website";
        self.0.press(&form.done)?;
        self.confirm_website(kind, phase)?;
        settle();
        let is_listed = || Ok(self.website_list(kind)?.has(domain).then_some(()));
        wait_for(3, || {
            if self.asks_for_code() {
                Ok(Some(()))
            } else {
                is_listed()
            }
        });
        if self.asks_for_code() {
            *phase = "authorizing the website change";
            self.authorize(code)?;
        }
        *phase = "verifying the website list";
        // The list can change a moment after the form closes.
        wait_for(3, is_listed).ok_or(UNAVAILABLE)
    }

    fn open_website_form(
        &self,
        add: &Element,
        kind: Kind,
        code: &str,
        phase: &mut &'static str,
    ) -> Result<Form> {
        *phase = "opening the URL form";
        self.0.press(add)?;
        let form = || self.website_form().map(Some);
        wait_for(3, || {
            Ok((self.asks_for_code() || form().is_ok()).then_some(()))
        });
        if self.asks_for_code() {
            *phase = "authorizing the website change";
            self.authorize(code)?;
            // Some macOS versions open the form now, others need a second press.
            if wait_for(1, form).is_none() {
                // Without a list, the form is still opening.
                if let Some(list) = wait_for(2, || self.website_list(kind).map(Some)) {
                    *phase = "opening the URL form again";
                    self.0.press(&list.add)?;
                }
            }
        }
        *phase = "recognizing the URL form";
        wait_for(3, form).ok_or(UNAVAILABLE)
    }

    fn wait_for_url(&self, form: &Form, url: &str) -> Result {
        let suggestion = format!("website-suggestion-{url}");
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let written = self.0.read_text(&form.field, "AXValue")?.as_deref() == Some(url);
            if written && self.0.read_flag(&form.done, "AXEnabled")? == Some(true) {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(UNAVAILABLE);
            }
            // macOS 27 enables Done only after a choice from its suggestions. Take ONLY this
            // exact address.
            if let Some(sheet) = self.prompt()? {
                let nodes = self.0.nodes(&sheet)?;
                let exact = nodes
                    .iter()
                    .find(|node| self.0.role(node) == "AXButton" && self.0.id(node) == suggestion);
                if let Some(exact) = exact {
                    self.0.press(exact)?;
                }
            }
            sleep(POLL);
        }
    }

    /// macOS 27 asks to confirm after Done. Answers only that question.
    fn confirm_website(&self, kind: Kind, phase: &mut &'static str) -> Result {
        let key = match kind {
            Kind::Allowed => "Allow Website",
            Kind::Restricted => "Block Website",
        };
        let confirm = wait_for(3, || {
            let Some(sheet) = self.prompt()? else {
                return Ok(Some(None));
            };
            if self.code_prompt(None).is_ok() {
                return Ok(Some(None));
            }
            if self.website_form().is_ok() {
                return Ok(None);
            }
            let confirm = self.0.find(&self.0.nodes(&sheet)?, BUTTON, &[], &[key])?;
            Ok(confirm.map(Some))
        });
        if let Some(Some(confirm)) = confirm {
            *phase = "confirming the website";
            if self.0.flag(&confirm, "AXEnabled") != Some(true) {
                return Err(UNAVAILABLE);
            }
            // This press can report an error even when it works. The list proves the result.
            confirm.perform("AXPress");
        }
        Ok(())
    }

    fn is_selected(&self, row: &Row) -> Result<bool> {
        self.0
            .read_flag(&row.element, "AXSelected")?
            .ok_or(UNAVAILABLE)
    }

    fn remove_website(&self, text: &str, kind: Kind, code: &str) -> Result {
        for _ in 0..2 {
            let rows = self.website_list(kind)?.rows;
            let mut target = None;
            for row in &rows {
                if row.website.text == text {
                    if target.replace(row).is_some() {
                        return Err(UNAVAILABLE);
                    }
                } else if self.is_selected(row)? && !row.element.disable("AXSelected") {
                    return Err(UNAVAILABLE);
                }
            }
            let Some(target) = target else { return Ok(()) };
            if !target.element.enable("AXSelected") {
                self.0.press(&target.element)?;
            }
            // Remove ONLY when this one row is selected.
            let list = self.website_list(kind)?;
            let mut selected = Vec::new();
            for row in &list.rows {
                if self.is_selected(row)? {
                    selected.push(row);
                }
            }
            let [row] = selected.as_slice() else {
                return Err(UNAVAILABLE);
            };
            if row.website.text != text {
                return Err(UNAVAILABLE);
            }
            match &list.remove {
                Some(remove) => self.0.press(remove)?,
                // A list that also has apps has no remove button.
                None if row.element.has_action("AXDelete") && row.element.perform("AXDelete") => {}
                None => return Err(Failure::MissingControl("Remove website")),
            }
            settle();
            if !self.asks_for_code() {
                break;
            }
            self.authorize(code)?;
        }
        let rows = self.website_list(kind)?.rows;
        if rows.iter().any(|row| row.website.text == text) {
            return Err(UNAVAILABLE);
        }
        Ok(())
    }

    pub(super) fn website_form(&self) -> Result<Form> {
        let sheet = self.prompt()?.ok_or(UNAVAILABLE)?;
        let controls = self.0.nodes(&sheet)?;
        let fields: Vec<&Element> = controls
            .iter()
            .filter(|node| {
                let role = self.0.role(node);
                ["AXTextField", "AXTextArea"].contains(&role.as_str())
                    && !is_secure(&role, &self.0.text(node, "AXSubrole"))
                    && (self.0.id(node) == "search-for-website-textfield"
                        || self
                            .0
                            .matches(node, &["URLHeaderAndLabel", "Enter website URLs"]))
            })
            .collect();
        let [field] = fields.as_slice() else {
            return Err(UNAVAILABLE);
        };
        Ok(Form {
            field: (*field).clone(),
            done: self.0.control(
                &controls,
                BUTTON,
                &["confirm-button"],
                &[
                    "DoneButton",
                    "Done",
                    "Add",
                    "Allow Website",
                    "Block Website",
                ],
            )?,
            cancel: self.0.control(
                &controls,
                BUTTON,
                &["dismiss-button"],
                &["CancelButton", "Cancel"],
            )?,
        })
    }

    // MARK: - Lists

    fn website_picker(&self) -> Result<Element> {
        self.0.control(
            &self.personal_controls()?,
            &["AXRadioGroup"],
            &["allow-block-picker"],
            &["Allowed/Blocked Apps & Websites"],
        )
    }

    pub(super) fn is_website_sheet(&self, sheet: &Element) -> bool {
        self.website_section(Kind::Allowed, sheet).is_ok()
    }

    /// Earlier macOS versions show both lists in a sheet; macOS 27 has a page with a picker.
    fn website_list(&self, kind: Kind) -> Result<List> {
        if let Some(sheet) = self.prompt()? {
            let section = self.website_section(kind, &sheet)?;
            let controls = self.0.nodes(&section)?;
            return Ok(List {
                rows: self.website_rows(&controls, Shown::Alone)?,
                add: self.0.control(&controls, BUTTON, &[], &["Add"])?,
                remove: Some(self.0.control(&controls, BUTTON, &[], &["Remove"])?),
            });
        }
        let segment = |picker: &Element| -> Result<Element> {
            let (id, key) = match kind {
                Kind::Allowed => ("allowed-segment", "Allowed"),
                Kind::Restricted => ("blocked-segment", "Blocked"),
            };
            self.0
                .control(&self.0.nodes(picker)?, &["AXRadioButton"], &[id], &[key])
        };
        let target = segment(&self.website_picker()?)?;
        if !self.0.is_on(&target)? {
            self.0.press(&target)?;
            settle();
        }
        let picker = self.website_picker()?;
        let missing = Failure::MissingControl("Allowed or Blocked websites");
        if !self.0.is_on(&segment(&picker)?)? {
            return Err(missing);
        }
        let section = picker.element("AXParent").ok_or_else(|| missing.clone())?;
        let children = self.0.read_list(&section, "AXChildren")?.ok_or(missing)?;
        let add = self
            .0
            .control(&children, BUTTON, &["add-website-button"], &["Add…"])?;
        let areas: Vec<&Element> = children
            .iter()
            .filter(|node| self.0.role(node) == "AXScrollArea")
            .collect();
        // macOS 27 shows a message instead of an empty list.
        let is_empty = || {
            children.iter().any(|node| {
                self.0.role(node) == "AXStaticText"
                    && self.0.matches(
                        node,
                        &[
                            "You have no blocked apps or websites.",
                            "There are no apps or websites.",
                        ],
                    )
            })
        };
        match areas.as_slice() {
            [] if is_empty() => Ok(List {
                rows: Vec::new(),
                add,
                remove: None,
            }),
            [area] => {
                let controls = self.0.read_list(area, "AXChildren")?.unwrap_or_default();
                Ok(List {
                    rows: self.website_rows(&controls, Shown::WithApps)?,
                    add,
                    remove: self.0.find(&children, BUTTON, &[], &["Remove", "Delete"])?,
                })
            }
            _ => Err(Failure::MissingControl("Website list")),
        }
    }

    /// The group just after the heading of a list.
    fn website_section(&self, kind: Kind, sheet: &Element) -> Result<Element> {
        let key = match kind {
            Kind::Allowed => "Allowed",
            Kind::Restricted => "RestrictedTitle",
        };
        let heading = self
            .0
            .control(&self.0.nodes(sheet)?, &["AXHeading"], &[], &[key])?;
        let siblings = heading
            .element("AXParent")
            .map(|parent| parent.children())
            .unwrap_or_default();
        siblings
            .iter()
            .position(|node| *node == heading)
            .and_then(|index| siblings.get(index + 1))
            .filter(|node| self.0.role(node) == "AXGroup")
            .cloned()
            .ok_or(UNAVAILABLE)
    }

    fn website_rows(&self, controls: &[Element], shown: Shown) -> Result<Vec<Row>> {
        let is_mixed = shown == Shown::WithApps;
        let missing = || Failure::MissingControl("Website list");
        let lists: Vec<&Element> = controls
            .iter()
            .filter(|node| ["AXList", "AXOutline"].contains(&self.0.role(node).as_str()))
            .collect();
        let [list] = lists.as_slice() else {
            return Err(missing());
        };
        if is_mixed && self.0.id(list) != WEBSITE_LIST {
            return Err(missing());
        }
        self.0.read_list(list, "AXChildren")?.ok_or(UNAVAILABLE)?;
        let candidates = if is_mixed {
            self.0.read_list(list, "AXRows")?.ok_or(UNAVAILABLE)?
        } else {
            self.0.nodes(list)?
        };
        let mut rows = Vec::new();
        for element in candidates {
            if self.0.read_text(&element, "AXRole")?.ok_or(UNAVAILABLE)? != "AXRow" {
                continue;
            }
            let content = self.0.nodes(&element)?;
            if is_mixed
                && content
                    .iter()
                    .any(|node| self.0.id(node).starts_with("app-list-row-"))
            {
                continue;
            }
            // ONLY the visible content names a website, not help texts or identifiers.
            let mut texts = Vec::new();
            for name in ["AXTitle", "AXValue", "AXDescription"] {
                texts.extend(self.0.read_text(&element, name)?);
            }
            for node in &content {
                if self.0.read_text(node, "AXRole")?.as_deref() == Some("AXStaticText") {
                    texts.extend(self.0.read_text(node, "AXValue")?);
                }
            }
            // An unreadable row could be a rule of the user, so stop.
            let website = website(&texts).ok_or(UNAVAILABLE)?;
            rows.push(Row { element, website });
        }
        Ok(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(texts: &[&str]) -> Option<(String, Option<String>)> {
        let texts: Vec<String> = texts.iter().map(|text| (*text).to_owned()).collect();
        website(&texts).map(|website| (website.text, website.domain))
    }

    #[test]
    fn reads_the_address_of_a_row() {
        let whole = |text: &str| Some((text.to_owned(), Some("example.com".to_owned())));
        assert_eq!(read(&["example.com"]), whole("example.com"));
        assert_eq!(
            read(&["https://example.com/"]),
            whole("https://example.com/")
        );
        assert_eq!(
            read(&["Example, https://example.com", "example.com"]),
            whole("https://example.com")
        );
        // A page of a website is not the whole website.
        for page in [
            "https://example.com/a",
            "https://example.com:8443",
            "https://example.com/?q",
        ] {
            assert_eq!(read(&[page]), Some((page.to_owned(), None)), "{page}");
        }
        assert_eq!(read(&["example.com", "other.com"]), None);
        assert_eq!(read(&["A title"]), None);
    }
}
