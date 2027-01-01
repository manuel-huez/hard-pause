//! Reads and presses the controls of System Settings. An unknown or ambiguous screen is an
//! error; NEVER guess a control or a position.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::fs;
use std::io::{self, Write as _};
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use objc2_app_kit::{NSApplicationActivationOptions, NSRunningApplication};
use objc2_application_services::AXError;
use objc2_core_foundation::{CFBoolean, CFNumber, CFRetained, CFString, CFType};
use objc2_core_graphics::{
    CGEvent, CGEventFlags, CGEventSource, CGEventSourceStateID, CGEventTapLocation,
};
use objc2_foundation::{NSBundle, NSString};

use super::strings::{row_parts, Strings};
use super::Failure;
use crate::mac::{apps, ax::Element, process};
use crate::unix;

const SETTINGS: &str = "com.apple.systempreferences";
/// The only programs that show Screen Time controls, and where macOS keeps them.
const PROGRAMS: [(&str, &str); 3] = [
    (SETTINGS, "/System/Applications/System Settings.app"),
    (
        "com.apple.Screen-Time-Settings.extension",
        "/System/Library/ExtensionKit/Extensions/ScreenTimePreferencesExtension.appex",
    ),
    (
        "com.apple.ScreenTimeViewService",
        "/System/Library/PrivateFrameworks/ScreenTimeServiceUI.framework/Versions/A/XPCServices/ScreenTimeViewService.xpc",
    ),
];
const SIDEBAR: &str = "com.apple.settings.sidebar.collectionView";
pub(super) const WEBSITE_LIST: &str = "apps-and-websites-list";
const MAXIMUM_NODES: usize = 1_500;
const MAXIMUM_DEPTH: usize = 20;
const KEPT_REPORTS: usize = 5;
pub(super) const POLL: Duration = Duration::from_millis(100);

pub(super) type Result<T = ()> = std::result::Result<T, Failure>;

pub(super) const BUTTON: &[&str] = &["AXButton"];
pub(super) const CHECKBOX: &[&str] = &["AXCheckBox"];

pub(super) struct Screen {
    pub(super) strings: &'static Strings,
    /// While set, reads after this moment fail.
    pub(super) deadline: Cell<Option<Instant>>,
    pub(super) report: RefCell<Option<PathBuf>>,
}

/// True for the Apple programs that show Screen Time controls.
pub(super) fn is_screen_time_process(pid: i32) -> bool {
    let known = || {
        let app = NSRunningApplication::runningApplicationWithProcessIdentifier(pid)?;
        let identifier = app.bundleIdentifier()?.to_string();
        let (_, bundle) = PROGRAMS.iter().find(|(id, _)| *id == identifier)?;
        let expected = NSBundle::bundleWithPath(&NSString::from_str(bundle))?.executablePath()?;
        let actual = app.executableURL()?.path()?;
        let resolve = |path: String| fs::canonicalize(path).ok();
        Some(resolve(expected.to_string())? == resolve(actual.to_string())?)
    };
    pid > 0 && known().unwrap_or(false)
}

fn is_front(pid: i32) -> bool {
    apps::front().is_some_and(|app| app.processIdentifier() == pid)
}

/// Passcode boxes take keys from the system keyboard only, and those go to the app in front.
/// Bring the passcode window there, so the code is NEVER typed elsewhere.
pub(super) fn bring_to_front(pid: i32) -> Result {
    if !is_screen_time_process(pid) {
        return Err(Failure::UnsupportedPasscodeFlow);
    }
    let app = NSRunningApplication::runningApplicationWithProcessIdentifier(pid)
        .ok_or(Failure::UnsupportedPasscodeFlow)?;
    for _ in 0..20 {
        if is_front(pid) {
            return Ok(());
        }
        app.activateWithOptions(NSApplicationActivationOptions::empty());
        sleep(POLL);
    }
    if is_front(pid) {
        Ok(())
    } else {
        Err(Failure::UnsupportedPasscodeFlow)
    }
}

/// One key press for the program in front. `field` must still have the keyboard focus.
pub(super) fn press_key(
    key: u16,
    character: Option<u8>,
    pid: i32,
    field: Option<&Element>,
) -> Result {
    let source = CGEventSource::new(CGEventSourceStateID::HIDSystemState);
    let events =
        [true, false].map(|down| CGEvent::new_keyboard_event(source.as_deref(), key, down));
    if !is_screen_time_process(pid) || source.is_none() || events.iter().any(Option::is_none) {
        return Err(Failure::UnsupportedPasscodeFlow);
    }
    // Check just before the press, and once for both events so that no key stays down.
    let focused = || Element::system_wide().element("AXFocusedUIElement");
    if !is_front(pid) || field.is_some_and(|field| focused().as_ref() != Some(field)) {
        return Err(Failure::VerificationRequired);
    }
    for event in events.iter().flatten() {
        if let Some(character) = character {
            let text = [u16::from(character)];
            CGEvent::set_flags(Some(event), CGEventFlags::MaskNumericPad);
            // SAFETY: the pointer and length describe `text`.
            unsafe { CGEvent::keyboard_set_unicode_string(Some(event), 1, text.as_ptr()) };
        }
        CGEvent::post(CGEventTapLocation::HIDEventTap, Some(event));
    }
    Ok(())
}

pub(super) fn settle() {
    sleep(Duration::from_millis(350));
}

/// Asks `probe` until it returns a value. An error while a sheet moves means "not yet".
pub(super) fn wait_for<T>(seconds: u64, probe: impl Fn() -> Result<Option<T>>) -> Option<T> {
    let deadline = Instant::now() + Duration::from_secs(seconds);
    loop {
        if let Ok(Some(value)) = probe() {
            return Some(value);
        }
        if Instant::now() >= deadline {
            return None;
        }
        sleep(POLL);
    }
}

fn truth(value: &CFType) -> Option<bool> {
    if let Some(value) = value.downcast_ref::<CFBoolean>() {
        return Some(value.value());
    }
    value
        .downcast_ref::<CFNumber>()?
        .as_i64()
        .map(|value| value != 0)
}

pub(super) fn is_secure(role: &str, subrole: &str) -> bool {
    role == "AXSecureTextField" || ["AXPasscodeBox", "AXSecureTextField"].contains(&subrole)
}

impl Screen {
    /// System Settings, if Apple's own copy runs.
    pub(super) fn application() -> Option<Element> {
        Self::settings_pid().map(Element::application)
    }

    /// Ends System Settings. True when it no longer runs.
    pub(super) fn quit() -> bool {
        Self::settings_pid()
            .and_then(process::identity)
            .is_none_or(|settings| unix::terminate(&settings))
    }

    fn settings_pid() -> Option<i32> {
        let running = NSRunningApplication::runningApplicationsWithBundleIdentifier(
            &NSString::from_str(SETTINGS),
        );
        let pid = running
            .iter()
            .map(|app| app.processIdentifier())
            .find(|pid| is_screen_time_process(*pid));
        pid
    }

    pub(super) fn read(&self, node: &Element, name: &str) -> Result<Option<CFRetained<CFType>>> {
        if self
            .deadline
            .get()
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            return Err(Failure::NotResponding);
        }
        match node.get(name) {
            Ok(value) => Ok(Some(value)),
            Err(AXError::NoValue | AXError::AttributeUnsupported) => Ok(None),
            // Some Screen Time controls have other labels but fail to give a description.
            Err(AXError::Failure) if name == "AXDescription" => Ok(None),
            Err(AXError::CannotComplete) => Err(Failure::NotResponding),
            Err(_) => Err(Failure::UnsupportedScreen),
        }
    }

    pub(super) fn read_text(&self, node: &Element, name: &str) -> Result<Option<String>> {
        Ok(self
            .read(node, name)?
            .and_then(|value| value.downcast_ref::<CFString>().map(ToString::to_string)))
    }

    pub(super) fn read_flag(&self, node: &Element, name: &str) -> Result<Option<bool>> {
        Ok(self.read(node, name)?.and_then(|value| truth(&value)))
    }

    /// `None` when the attribute is absent or is not a list.
    pub(super) fn read_list(&self, node: &Element, name: &str) -> Result<Option<Vec<Element>>> {
        Ok(self.read(node, name)?.and_then(Element::list))
    }

    pub(super) fn text(&self, node: &Element, name: &str) -> String {
        self.read_text(node, name)
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    pub(super) fn role(&self, node: &Element) -> String {
        self.text(node, "AXRole")
    }

    pub(super) fn id(&self, node: &Element) -> String {
        self.text(node, "AXIdentifier")
    }

    pub(super) fn flag(&self, node: &Element, name: &str) -> Option<bool> {
        self.read_flag(node, name).ok().flatten()
    }

    pub(super) fn is_secure(&self, node: &Element) -> bool {
        is_secure(&self.role(node), &self.text(node, "AXSubrole"))
    }

    /// The state of a switch. An unreadable switch is an error, never "off".
    pub(super) fn is_on(&self, node: &Element) -> Result<bool> {
        self.flag(node, "AXValue").ok_or(Failure::UnsupportedScreen)
    }

    pub(super) fn press(&self, node: &Element) -> Result {
        if self.flag(node, "AXEnabled") == Some(true) && node.perform("AXPress") {
            Ok(())
        } else {
            Err(Failure::UnsupportedScreen)
        }
    }

    /// Every text that can name a control. Follows the title link once; it can point back.
    pub(super) fn labels(&self, node: &Element) -> Result<Vec<String>> {
        let direct = |node: &Element| -> Result<Vec<String>> {
            let mut names = vec![
                "AXTitle",
                "AXDescription",
                "AXHelp",
                "AXIdentifier",
                "AXPlaceholderValue",
            ];
            let role = self.read_text(node, "AXRole")?.unwrap_or_default();
            let subrole = self.read_text(node, "AXSubrole")?.unwrap_or_default();
            if !is_secure(&role, &subrole) {
                names.push("AXValue");
            }
            let mut texts = Vec::new();
            for name in names {
                texts.extend(self.read_text(node, name)?.filter(|text| !text.is_empty()));
            }
            Ok(texts)
        };
        let mut result = direct(node)?;
        if let Some(title) = self.read(node, "AXTitleUIElement")? {
            let title = Element::from_value(title).ok_or(Failure::UnsupportedScreen)?;
            result.extend(direct(&title)?);
        }
        Ok(result)
    }

    pub(super) fn matches(&self, node: &Element, keys: &[&str]) -> bool {
        self.labels(node)
            .is_ok_and(|labels| labels.iter().any(|it| self.strings.matches(it, keys)))
    }

    /// `root` and everything in it, in screen order.
    pub(super) fn nodes(&self, root: &Element) -> Result<Vec<Element>> {
        self.collect(root, false)
    }

    fn collect(&self, root: &Element, is_window: bool) -> Result<Vec<Element>> {
        let mut result = Vec::new();
        let mut pending = vec![(root.clone(), 0)];
        while let Some((node, depth)) = pending.pop() {
            if is_window {
                // Settings keeps broken elements in its scroll bars, sidebar and window
                // buttons.
                let role = self.role(&node);
                if ["AXScrollBar", "AXToolbar"].contains(&role.as_str())
                    || (depth == 1 && role == "AXButton" && self.role(root) == "AXWindow")
                    || [SIDEBAR, WEBSITE_LIST].contains(&self.id(&node).as_str())
                {
                    continue;
                }
            }
            if result.len() >= MAXIMUM_NODES {
                return Err(Failure::UnsupportedScreen);
            }
            if let Some(children) = self.read(&node, "AXChildren")? {
                let children = Element::list(children).ok_or(Failure::UnsupportedScreen)?;
                if !children.is_empty() && depth >= MAXIMUM_DEPTH {
                    return Err(Failure::UnsupportedScreen);
                }
                pending.extend(children.into_iter().rev().map(|child| (child, depth + 1)));
            }
            result.push(node);
        }
        Ok(result)
    }

    /// Every control in the windows of System Settings, without the sidebar.
    pub(super) fn settings_controls(&self) -> Result<Vec<Element>> {
        let application = Self::application().ok_or(Failure::UnsupportedScreen)?;
        let windows = self
            .read_list(&application, "AXWindows")?
            .unwrap_or_else(|| vec![application]);
        let mut result = Vec::new();
        for window in windows {
            result.extend(self.collect(&window, true)?);
        }
        Ok(result)
    }

    /// The one control with one of `ids`, or with a label that matches `keys`. Two equally
    /// good controls are an error.
    pub(super) fn find(
        &self,
        controls: &[Element],
        roles: &[&str],
        ids: &[&str],
        keys: &[&'static str],
    ) -> Result<Option<Element>> {
        let has_role = |node: &Element| roles.contains(&self.role(node).as_str());
        let mut hits: Vec<&Element> = controls
            .iter()
            .filter(|node| !ids.is_empty() && ids.contains(&self.id(node).as_str()))
            .collect();
        if hits.is_empty() {
            let passive = roles == ["AXHeading"] || roles == ["AXRadioGroup"];
            for node in controls {
                let labels = self.labels(node)?;
                if labels.iter().any(|it| self.strings.row_matches(it, keys))
                    && (passive || node.has_action("AXPress"))
                {
                    hits.push(node);
                }
            }
        }
        if hits.len() > 1 {
            let preferred: Vec<_> = hits.iter().copied().filter(|node| has_role(node)).collect();
            if !preferred.is_empty() {
                hits = preferred;
            }
        }
        // Some switches have their label beside them only.
        if hits.is_empty() && roles.contains(&"AXCheckBox") {
            let is_switch =
                |node: &Element| self.flag(node, "AXValue").is_some() && node.has_action("AXPress");
            let labelled = |node: &&Element| {
                let siblings = node
                    .element("AXParent")
                    .map(|group| group.children())
                    .unwrap_or_default();
                is_switch(node)
                    && siblings.iter().filter(|it| is_switch(it)).count() == 1
                    && siblings
                        .iter()
                        .any(|it| self.role(it) == "AXStaticText" && self.matches(it, keys))
            };
            hits = controls.iter().filter(labelled).collect();
        }
        match hits.as_slice() {
            [] => Ok(None),
            [hit] => Ok(Some((*hit).clone())),
            _ => Err(Failure::MissingControl(keys[0])),
        }
    }

    pub(super) fn control(
        &self,
        controls: &[Element],
        roles: &[&str],
        ids: &[&str],
        keys: &[&'static str],
    ) -> Result<Element> {
        self.find(controls, roles, ids, keys)?
            .ok_or(Failure::MissingControl(keys[0]))
    }

    /// Saves which controls the screen has when Hard Pause does not know it. It holds ONLY
    /// words that come from macOS: no names, websites, digits or codes.
    pub(super) fn save_report(&self, step: &str) {
        if self.report.borrow().is_some() {
            return;
        }
        let window = Self::application().and_then(|app| {
            app.element("AXFocusedWindow")
                .or_else(|| app.element("AXMainWindow"))
        });
        let mut lines = vec![format!("Step: {step}")];
        let unread = self.strings.unread.iter();
        lines.extend(unread.map(|bundle| format!("Words not read: {bundle}")));
        match window {
            Some(window) => self.describe(&window, 0, &mut lines),
            None => lines.push("No System Settings window".to_owned()),
        }
        *self.report.borrow_mut() = save(&(lines.join("\n") + "\n")).ok();
    }

    fn describe(&self, node: &Element, depth: usize, lines: &mut Vec<String>) {
        let id = self.id(node);
        if depth > MAXIMUM_DEPTH
            || lines.len() > MAXIMUM_NODES
            || [SIDEBAR, WEBSITE_LIST].contains(&id.as_str())
        {
            return;
        }
        let role = self.role(node);
        let id = if id.contains(['/', '@']) {
            "[redacted]"
        } else {
            &id
        };
        let flag = |name| {
            self.flag(node, name)
                .map_or("-", |on| if on { "yes" } else { "no" })
        };
        let mut line = format!(
            "{role} subrole={} id={id} enabled={} focused={}",
            self.text(node, "AXSubrole"),
            flag("AXEnabled"),
            flag("AXFocused"),
        );
        if !self.is_secure(node) {
            let labels: BTreeSet<String> = self
                .labels(node)
                .unwrap_or_default()
                .iter()
                .filter_map(|label| {
                    [Some(label.as_str()), row_parts(label).next()]
                        .into_iter()
                        .flatten()
                        .find(|text| self.strings.known(text))
                        .map(str::to_owned)
                })
                .collect();
            if !labels.is_empty() {
                line += " labels=";
                line += &labels.into_iter().collect::<Vec<_>>().join(" | ");
            }
        }
        let line: String = line
            .chars()
            .map(|c| match c {
                c if c.is_numeric() => '#',
                c if c.is_control() => ' ',
                c => c,
            })
            .collect();
        lines.push("  ".repeat(depth) + &line);
        for child in node.children() {
            self.describe(&child, depth + 1, lines);
        }
    }
}

/// Writes a report that only the user can read and removes all but the newest five.
fn save(text: &str) -> io::Result<PathBuf> {
    let home = std::env::var_os("HOME").ok_or(io::ErrorKind::NotFound)?;
    let folder = Path::new(&home).join("Library/Logs/Hard Pause");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&folder)?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let path = folder.join(format!("screen-time-{:016}.txt", now.as_micros()));
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?
        .write_all(text.as_bytes())?;
    let mut reports: Vec<PathBuf> = fs::read_dir(&folder)?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| is_report(path))
        .collect();
    reports.sort_unstable();
    for old in reports.iter().rev().skip(KEPT_REPORTS) {
        let _ = fs::remove_file(old);
    }
    Ok(path)
}

fn is_report(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| {
            name.to_str()?
                .strip_prefix("screen-time-")?
                .strip_suffix(".txt")
        })
        .is_some_and(|time| time.len() == 16 && time.bytes().all(|it| it.is_ascii_digit()))
}
