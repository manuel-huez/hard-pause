//! Sets, checks and removes the private Screen Time code in System Settings. Apple has no
//! API for it, so this uses the same controls as a person, through Accessibility.
//!
//! It stops on any screen that it does not know. A code goes ONLY into Apple's passcode
//! window, and never into a log, a report or an error.

mod passcode;
mod strings;
mod ui;
mod websites;

use std::cell::{Cell, RefCell};
use std::fmt;
use std::path::PathBuf;
use std::thread::sleep;
use std::time::{Duration, Instant};

use objc2_app_kit::NSWorkspace;
use objc2_foundation::{NSString, NSURL};

use super::ax::{self, Element};
use strings::{Stage, Strings, WebFilter};
use ui::{settle, wait_for, Result, Screen, BUTTON, CHECKBOX, POLL};

pub use websites::{Website, WebsiteChanges, Websites};

const SCREEN_TIME_URL: &str = "x-apple.systempreferences:com.apple.Screen-Time-Settings.extension";
const ACCESSIBILITY_URL: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility";
const OPEN_TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    AccessibilityRequired,
    UnsupportedScreen,
    ProtectionMissing,
    MissingControl(&'static str),
    UnsupportedPasscodeFlow,
    CurrentCodeRequired,
    VerificationRequired,
    WebFilterNotVerified,
    WebsiteSyncUnavailable,
    WebsiteEntry {
        phase: &'static str,
        reason: Box<Failure>,
    },
    ContentRestrictionsRequired,
    UnsupportedWebsitePolicy,
    PersonalSettingsRequired,
    NotResponding,
    SharingRequired,
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::AccessibilityRequired => "Allow Hard Pause in Accessibility first.",
            Self::UnsupportedScreen => "Hard Pause cannot find the Screen Time settings. Keep System Settings open and try again. The saved code is kept.",
            Self::ProtectionMissing => "Screen Time protection was removed outside Hard Pause.",
            Self::MissingControl(name) => {
                return write!(f, "Hard Pause cannot find “{name}” in the Screen Time settings. Keep System Settings open and try again.")
            }
            Self::UnsupportedPasscodeFlow => "Hard Pause cannot set a Screen Time code on this macOS version. Your plans stay active.",
            Self::CurrentCodeRequired => "Enter the current four-digit Screen Time code to replace it. Hard Pause will not remove an unknown code.",
            Self::VerificationRequired => "Screen Time did not confirm the code. The saved code is kept. Close the code prompt and try again.",
            Self::WebFilterNotVerified => "Apple's adult website filter was not applied. Keep System Settings open and try again.",
            Self::WebsiteSyncUnavailable => "Hard Pause cannot confirm the websites in Screen Time. Check Content & Privacy in System Settings, then try again.",
            Self::WebsiteEntry { phase, reason } => {
                return write!(f, "Could not add the Screen Time website while {phase}. {reason}")
            }
            Self::ContentRestrictionsRequired => "To block websites in Screen Time, turn on Content & Privacy there first. Or set up Screen Time without the website block.",
            Self::UnsupportedWebsitePolicy => "Screen Time allows only approved websites now, so Hard Pause cannot add its own. Or set up Screen Time without the website block.",
            Self::PersonalSettingsRequired => "Hard Pause cannot tell whose Screen Time settings are open in this family, so it cannot set them up.",
            Self::NotResponding => "System Settings did not respond. Wait until it is ready, then try again.",
            Self::SharingRequired => "Turn on Share Across Devices in Screen Time and confirm Apple's settings warning, then try again.",
        })
    }
}

impl std::error::Error for Failure {}

impl Failure {
    /// The screen was not as expected. The other failures are clear answers.
    fn is_from_screen(&self) -> bool {
        match self {
            Self::NotResponding
            | Self::UnsupportedScreen
            | Self::UnsupportedPasscodeFlow
            | Self::MissingControl(_)
            | Self::WebsiteSyncUnavailable => true,
            Self::WebsiteEntry { reason, .. } => reason.is_from_screen(),
            _ => false,
        }
    }
}

/// What Screen Time uses now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Inspection {
    pub has_code: bool,
    pub filters_adult_websites: bool,
    pub shares_across_devices: bool,
}

/// True when the user allowed Hard Pause in Accessibility.
pub fn is_allowed() -> bool {
    ax::trusted()
}

/// Opens the Accessibility list, with Hard Pause in it.
pub fn open_access_settings() {
    ax::ask_for_trust();
    open_settings(ACCESSIBILITY_URL);
}

fn open_settings(page: &str) -> bool {
    NSURL::URLWithString(&NSString::from_str(page))
        .is_some_and(|url| NSWorkspace::sharedWorkspace().openURL(&url))
}

/// One run through System Settings. Run ONE at a time, and off the main thread. Each method
/// starts at the first Screen Time page and blocks for some seconds up to minutes.
pub struct ScreenTime(Screen);

struct Management {
    controls: Vec<Element>,
    /// The code settings have their own page.
    is_subpage: bool,
}

/// `action` adds the code when Screen Time has none, or else turns it off. Newer macOS
/// versions have "turn off" behind "change", so a locked state can have no action.
struct Lock {
    locked: bool,
    action: Option<Element>,
}

impl Default for ScreenTime {
    fn default() -> Self {
        Self(Screen {
            strings: Strings::installed(),
            deadline: Cell::new(None),
            report: RefCell::new(None),
        })
    }
}

impl ScreenTime {
    /// Describes the screen that stopped a step, for a bug report. See `save_report`.
    pub fn report(&self) -> Option<PathBuf> {
        self.0.report.borrow().clone()
    }

    pub fn has_code(&self) -> Result<bool> {
        self.run("has_code", || {
            let page = self.management()?;
            let locked = self.lock(&page.controls)?.locked;
            self.leave(&page)?;
            Ok(locked)
        })
    }

    /// Turns on Share Across Devices. If macOS warns that this replaces settings, the user
    /// must confirm it.
    pub fn enable_sharing(&self, code: Option<&str>) -> Result {
        self.run("enable_sharing", || {
            let page = self.management()?;
            self.share(&page.controls, code)?;
            self.leave(&page)
        })
    }

    fn share(&self, controls: &[Element], code: Option<&str>) -> Result {
        let toggle = self.sharing_switch(controls)?;
        if self.0.is_on(&toggle)? {
            return Ok(());
        }
        self.0.press(&toggle)?;
        settle();
        if let Some(code) = code {
            self.authorize(code)?;
        }
        if let Some(prompt) = self.prompt()? {
            if let Some(cancel) = prompt.element("AXCancelButton") {
                self.0.press(&cancel)?;
            }
            return Err(Failure::SharingRequired);
        }
        if self
            .0
            .is_on(&self.sharing_switch(&self.personal_controls()?)?)?
        {
            Ok(())
        } else {
            Err(Failure::SharingRequired)
        }
    }

    /// `share` turns on Share Across Devices first.
    pub fn inspect(
        &self,
        check_filter: bool,
        share: bool,
        code: Option<&str>,
    ) -> Result<Inspection> {
        self.run("inspect", || {
            let page = self.management()?;
            let read_lock = |controls: &[Element]| {
                let has_code = self.lock(controls)?.locked;
                if has_code && code.is_none() {
                    return Err(Failure::CurrentCodeRequired);
                }
                Ok(has_code)
            };
            let mut has_code = read_lock(&page.controls)?;
            let mut shares_across_devices = self.0.is_on(&self.sharing_switch(&page.controls)?)?;
            if share && !shares_across_devices {
                self.share(&page.controls, code)?;
                shares_across_devices = true;
                // The code of another device can arrive now.
                has_code = read_lock(&self.personal_controls()?)?;
            }
            self.leave(&page)?;
            Ok(Inspection {
                has_code,
                filters_adult_websites: check_filter && self.filters_adult_websites(code)?,
                shares_across_devices,
            })
        })
    }

    fn filters_adult_websites(&self, code: Option<&str>) -> Result<bool> {
        self.require_restrictions(code)?;
        let filter = self.web_filter()?;
        self.close_restrictions()?;
        if filter == WebFilter::ApprovedOnly {
            return Err(Failure::UnsupportedWebsitePolicy);
        }
        Ok(filter == WebFilter::LimitAdult)
    }

    /// Sets the filter and opens the window for a new code. After an error here the code in
    /// Screen Time is unchanged. Returns false when a repair finds `new` as the code already;
    /// else call [`Self::install_code`] next.
    pub fn prepare_code(
        &self,
        new: &str,
        current: Option<&str>,
        enable_filter: bool,
        repairing: bool,
    ) -> Result<bool> {
        self.run("prepare_code", || {
            if enable_filter {
                self.require_restrictions(current)?;
                match self.web_filter()? {
                    WebFilter::ApprovedOnly => return Err(Failure::UnsupportedWebsitePolicy),
                    WebFilter::Off => self.select_web_filter(WebFilter::LimitAdult, current)?,
                    WebFilter::LimitAdult => {}
                }
                self.close_restrictions()?;
            }
            let page = self.management()?;
            let lock = self.lock(&page.controls)?;
            if lock.locked {
                let current = current.ok_or(Failure::CurrentCodeRequired)?;
                if repairing && current == new {
                    self.leave(&page)?;
                    return Ok(false);
                }
                self.open_change_code(&page.controls)?;
                self.enter_code(
                    current,
                    Stage::AuthenticateChange,
                    passcode::Next::Prompt(Stage::Create),
                )?;
            } else if let Some(add) = lock.action {
                self.0.press(&add)?;
                settle();
            }
            self.code_prompt(Some(Stage::Create))?;
            Ok(true)
        })
    }

    /// Enters the new code twice. After an error the code can be set or not; verify it.
    pub fn install_code(&self, code: &str) -> Result {
        self.reported("install_code", || {
            self.enter_code(code, Stage::Create, passcode::Next::Prompt(Stage::Confirm))?;
            self.enter_code(code, Stage::Confirm, passcode::Next::Closed)?;
            if self.prompt()?.is_some() {
                return Err(Failure::VerificationRequired);
            }
            Ok(())
        })
    }

    /// Proves that Screen Time accepts `code`, without changing it. Returns whether Screen
    /// Time shares across devices.
    pub fn verify(&self, code: &str, needs_filter: bool, needs_sharing: bool) -> Result<bool> {
        self.run("verify", || {
            if needs_filter && !self.filters_adult_websites(Some(code))? {
                return Err(Failure::WebFilterNotVerified);
            }
            let page = self.management()?;
            if !self.lock(&page.controls)?.locked {
                return Err(Failure::ProtectionMissing);
            }
            let shares = self.0.is_on(&self.sharing_switch(&page.controls)?)?;
            if needs_sharing && !shares {
                return Err(Failure::SharingRequired);
            }
            self.open_change_code(&page.controls)?;
            let accepted = self.enter_code(
                code,
                Stage::AuthenticateChange,
                passcode::Next::Prompt(Stage::Create),
            );
            if accepted == Err(Failure::VerificationRequired)
                && self.code_prompt(Some(Stage::AuthenticateChange)).is_ok()
            {
                self.cancel_code_prompt()?;
                settle();
            }
            accepted?;
            // macOS accepted the code. NEVER enter a new one here.
            self.cancel_code_prompt()?;
            wait_for(3, || Ok(self.prompt()?.is_none().then_some(())))
                .ok_or(Failure::VerificationRequired)?;
            if !self.lock(&self.personal_controls()?)?.locked {
                return Err(Failure::VerificationRequired);
            }
            self.leave(&page)?;
            Ok(shares)
        })
    }

    /// Removes the code. Call it ONLY after the service allowed the full release.
    pub fn release(&self, code: &str, turn_off_filter: bool) -> Result {
        self.run("release", || {
            if turn_off_filter {
                if self.open_restrictions(Some(code))? {
                    match self.web_filter()? {
                        WebFilter::LimitAdult => {
                            self.select_web_filter(WebFilter::Off, Some(code))?;
                        }
                        WebFilter::Off => {}
                        // Someone chose a stricter policy after setup. Do not weaken it.
                        WebFilter::ApprovedOnly => return Err(Failure::VerificationRequired),
                    }
                    self.close_restrictions()?;
                } else {
                    self.go_back()?;
                }
            }
            let page = self.management()?;
            let lock = self.lock(&page.controls)?;
            if lock.locked {
                match lock.action {
                    Some(turn_off) => {
                        self.0.press(&turn_off)?;
                        settle();
                    }
                    None => self.open_code_action(
                        &page.controls,
                        &["turn-off-screen-time-passcode"],
                        &["Turn Off Screen Time Passcode"],
                    )?,
                }
                self.enter_code(code, Stage::Authenticate, passcode::Next::Closed)?;
            }
            if self.lock(&self.personal_controls()?)?.locked {
                return Err(Failure::VerificationRequired);
            }
            Ok(())
        })
    }

    // MARK: - Pages

    /// Does `work` from the first Screen Time page. When the screen stops it, starts again
    /// once with a new System Settings, so `work` must be safe to repeat. After some days
    /// macOS can show a page that Accessibility sees as empty. ONLY a restart ends that.
    fn run<T>(&self, step: &str, mut work: impl FnMut() -> Result<T>) -> Result<T> {
        let mut attempt = || {
            self.reported(step, || {
                if !ax::trusted() {
                    return Err(Failure::AccessibilityRequired);
                }
                // macOS refuses for a moment after System Settings ended.
                wait_for(5, || Ok(open_settings(SCREEN_TIME_URL).then_some(())))
                    .ok_or(Failure::NotResponding)?;
                self.wait_for_home()?;
                work()
            })
        };
        match attempt() {
            Err(failure) if failure.is_from_screen() && Screen::quit() => {
                self.0.report.take();
                attempt()
            }
            result => result,
        }
    }

    fn reported<T>(&self, step: &str, work: impl FnOnce() -> Result<T>) -> Result<T> {
        let result = work();
        if result.as_ref().is_err_and(Failure::is_from_screen) {
            self.0.save_report(step);
        }
        result
    }

    /// Waits for the first Screen Time page. System Settings can open on a page of an
    /// earlier run; then goes back up to three times.
    fn wait_for_home(&self) -> Result {
        let deadline = Instant::now() + OPEN_TIMEOUT;
        self.0.deadline.set(Some(deadline));
        let mut steps = 0;
        let mut failure = Failure::MissingControl("Passcode & Management");
        let result = loop {
            match self.home_controls() {
                Ok(_) => break Ok(()),
                Err(Failure::PersonalSettingsRequired) => {
                    break Err(Failure::PersonalSettingsRequired)
                }
                // Reads can fail for a moment while the page changes.
                Err(Failure::NotResponding) => failure = Failure::NotResponding,
                Err(_) => {
                    let back = || -> Result<bool> {
                        let leave = steps < 3
                            && self.is_subpage(&self.personal_controls()?)?
                            && self.prompt()?.is_none();
                        if leave {
                            self.go_back()?;
                        }
                        Ok(leave)
                    };
                    match back() {
                        Ok(true) => steps += 1,
                        Err(Failure::NotResponding) => failure = Failure::NotResponding,
                        _ => {}
                    }
                }
            }
            if Instant::now() >= deadline {
                break Err(failure);
            }
            sleep(POLL);
        };
        self.0.deadline.set(None);
        result
    }

    /// The controls of the user's own settings. Refuses the settings of a family member.
    fn personal_controls(&self) -> Result<Vec<Element>> {
        let controls = self.0.settings_controls()?;
        for node in &controls {
            let labels = self.0.labels(node)?;
            if labels
                .iter()
                .any(|it| self.0.strings.matches(it, &["Family Member"]))
            {
                return Err(Failure::PersonalSettingsRequired);
            }
        }
        Ok(controls)
    }

    fn management_row(&self, controls: &[Element]) -> Result<Option<Element>> {
        self.0.find(
            controls,
            BUTTON,
            &["ManageScreenTimeRow"],
            &["Passcode & Management"],
        )
    }

    fn apps_row(&self, controls: &[Element]) -> Result<Option<Element>> {
        self.0.find(
            controls,
            BUTTON,
            &["ScreenTime.AppsAndWebsitesRow"],
            &["Apps & Websites"],
        )
    }

    fn lock_control(&self, controls: &[Element]) -> Result<Option<Element>> {
        self.0.find(
            controls,
            &["AXCheckBox", "AXButton"],
            &["add-screen-time-passcode"],
            &[
                "Lock Screen Time Settings",
                "Use a passcode to secure Screen Time settings.",
            ],
        )
    }

    fn home_controls(&self) -> Result<Vec<Element>> {
        let controls = self.personal_controls()?;
        // Another page can have labels that look like the rows of the first page.
        let is_home = !self.is_subpage(&controls)?
            && (self.management_row(&controls)?.is_some()
                || self.apps_row(&controls)?.is_some()
                || self
                    .lock_control(&controls)?
                    .is_some_and(|lock| self.0.flag(&lock, "AXValue").is_some()));
        if is_home {
            Ok(controls)
        } else {
            Err(Failure::MissingControl("Passcode & Management"))
        }
    }

    fn is_subpage(&self, controls: &[Element]) -> Result<bool> {
        Ok(self
            .0
            .find(
                controls,
                BUTTON,
                &["app-restrictions-row"],
                &["Restrictions"],
            )?
            .is_some()
            || controls
                .iter()
                .any(|node| self.0.id(node) == "allow-block-picker")
            || self
                .0
                .find(
                    controls,
                    CHECKBOX,
                    &["share-across-devices-toggle", "all-restrictions-toggle"],
                    &["Content & Privacy", "ContentPrivacyTitle"],
                )?
                .is_some())
    }

    fn management(&self) -> Result<Management> {
        let home = self.home_controls()?;
        let Some(row) = self.management_row(&home)? else {
            return Ok(Management {
                controls: home,
                is_subpage: false,
            });
        };
        self.0.press(&row)?;
        settle();
        Ok(Management {
            controls: self.personal_controls()?,
            is_subpage: true,
        })
    }

    fn leave(&self, page: &Management) -> Result {
        if page.is_subpage {
            self.go_back()?;
        }
        Ok(())
    }

    fn lock(&self, controls: &[Element]) -> Result<Lock> {
        let add = self.lock_control(controls)?;
        let turn_off = self.0.find(
            controls,
            BUTTON,
            &["turn-off-screen-time-passcode"],
            &["Turn Off Screen Time Passcode"],
        )?;
        let unknown = Failure::MissingControl("Lock Screen Time Settings");
        match (add, turn_off) {
            (Some(add), None) => {
                // A plain button means "add". An unreadable switch NEVER means "no code".
                let is_button = self.0.id(&add) == "add-screen-time-passcode"
                    || !add
                        .has_attribute("AXValue")
                        .ok_or(Failure::UnsupportedScreen)?;
                Ok(Lock {
                    locked: !is_button && self.0.is_on(&add)?,
                    action: Some(add),
                })
            }
            (None, Some(turn_off)) => Ok(Lock {
                locked: true,
                action: Some(turn_off),
            }),
            (None, None) => self
                .0
                .find(
                    controls,
                    BUTTON,
                    &["change-screen-time-passcode"],
                    &["Change Screen Time Passcode"],
                )?
                .map(|_| Lock {
                    locked: true,
                    action: None,
                })
                .ok_or(unknown),
            (Some(_), Some(_)) => Err(unknown),
        }
    }

    fn sharing_switch(&self, controls: &[Element]) -> Result<Element> {
        self.0.control(
            controls,
            CHECKBOX,
            &["share-across-devices-toggle", "Share across devices"],
            &["Share Across Devices", "ShareAcrossDevicesFeatureName"],
        )
    }

    fn go_back(&self) -> Result {
        let toolbar = Screen::application()
            .and_then(|app| app.element("AXMainWindow"))
            .and_then(|window| {
                window
                    .children()
                    .into_iter()
                    .find(|node| self.0.role(node) == "AXToolbar")
            })
            .ok_or(Failure::MissingControl("Go Back"))?;
        let back = self.0.control(
            &self.0.nodes(&toolbar)?,
            &["AXButton", "AXMenuButton"],
            &["chevron.backward"],
            &["Go Back"],
        )?;
        self.0.press(&back)?;
        settle();
        Ok(())
    }

    // MARK: - Website filter

    /// Opens the website filter. False when Content & Privacy is off; the page stays open.
    fn open_restrictions(&self, code: Option<&str>) -> Result<bool> {
        let home = self.home_controls()?;
        let row = match self.apps_row(&home)? {
            Some(row) => row,
            None => self.0.control(
                &home,
                BUTTON,
                &[],
                &["Content & Privacy", "Content & Privacy Restrictions"],
            )?,
        };
        self.press_authorized(&row, code)?;
        let page = self.personal_controls()?;
        let combined = self
            .0
            .find(&page, BUTTON, &["app-restrictions-row"], &["Restrictions"])?;
        let restrictions = match combined {
            Some(row) => row,
            None => {
                let toggle = self.0.control(
                    &page,
                    CHECKBOX,
                    &["all-restrictions-toggle"],
                    &[
                        "Content & Privacy",
                        "ContentPrivacyTitle",
                        "Restrict explicit content, purchases, downloads, and privacy settings.",
                    ],
                )?;
                if !self.0.is_on(&toggle)? {
                    return Ok(false);
                }
                self.0.control(
                    &page,
                    BUTTON,
                    &[],
                    &[
                        "ContentRestrictionsTitle",
                        "ContentRestrictionsTitle_GreyMatterAlternate",
                        "AADC_ContentRestrictionsTitle",
                    ],
                )?
            }
        };
        self.press_authorized(&restrictions, code)?;
        self.filter_control()?;
        Ok(true)
    }

    fn require_restrictions(&self, code: Option<&str>) -> Result {
        if self.open_restrictions(code)? {
            return Ok(());
        }
        self.go_back()?;
        Err(Failure::ContentRestrictionsRequired)
    }

    fn press_authorized(&self, node: &Element, code: Option<&str>) -> Result {
        self.0.press(node)?;
        settle();
        match code {
            Some(code) => self.authorize(code),
            None => Ok(()),
        }
    }

    fn filter_control(&self) -> Result<Element> {
        let sheet = self
            .prompt()?
            .ok_or(Failure::MissingControl("Restrictions"))?;
        self.filter_control_in(&sheet)
    }

    fn filter_control_in(&self, sheet: &Element) -> Result<Element> {
        self.0.control(
            &self.0.nodes(sheet)?,
            &["AXPopUpButton", "AXButton"],
            &["web-filtering"],
            &[
                "Filtering",
                "Access to Web Content",
                "WebContentSpecifierName",
            ],
        )
    }

    fn web_filter(&self) -> Result<WebFilter> {
        self.0
            .strings
            .web_filter(&self.0.labels(&self.filter_control()?)?)
            .ok_or(Failure::MissingControl("Filtering policy"))
    }

    fn select_web_filter(&self, filter: WebFilter, code: Option<&str>) -> Result {
        let row = self.filter_control()?;
        let is_popup = self.0.role(&row) == "AXPopUpButton";
        self.press_authorized(&row, code)?;
        let sheet = self
            .prompt()?
            .ok_or(Failure::MissingControl("Restrictions"))?;
        let controls = if is_popup {
            self.0.settings_controls()?
        } else {
            let controls = self.0.nodes(&sheet)?;
            // The choices replace the row, or have their own section.
            let is_open = controls
                .iter()
                .any(|node| self.0.id(node) == "webContent.filterPolicy.section");
            if !is_open && controls.contains(&row) {
                return Err(Failure::MissingControl("Restriction choices"));
            }
            controls
        };
        let mut choices = Vec::new();
        for node in controls.iter().filter(|node| **node != row) {
            if let Some(value) = self.0.strings.web_filter(&self.0.labels(node)?) {
                if node.has_action("AXPress") {
                    choices.push((value, node));
                }
            }
        }
        // Exactly one control for each of the three policies.
        let all = [
            WebFilter::Off,
            WebFilter::LimitAdult,
            WebFilter::ApprovedOnly,
        ];
        let complete = choices.len() == all.len()
            && all
                .iter()
                .all(|value| choices.iter().any(|(choice, _)| choice == value));
        let choice = choices
            .iter()
            .find(|(value, _)| complete && *value == filter)
            .ok_or(Failure::MissingControl("Website filtering choices"))?;
        self.press_authorized(choice.1, code)?;
        if !is_popup && self.prompt()?.as_ref() == Some(&sheet) {
            self.dismiss(&sheet)?;
        }
        if self.web_filter()? == filter {
            Ok(())
        } else {
            Err(Failure::WebFilterNotVerified)
        }
    }

    fn dismiss(&self, sheet: &Element) -> Result {
        let done = self
            .0
            .control(&self.0.nodes(sheet)?, BUTTON, &[], &["Done", "DoneButton"])?;
        self.0.press(&done)?;
        settle();
        Ok(())
    }

    fn close_restrictions(&self) -> Result {
        let sheet = self
            .prompt()?
            .ok_or(Failure::MissingControl("Restrictions"))?;
        let filter = match self.0.role(&self.filter_control_in(&sheet)?).as_str() {
            "AXButton" => Some(self.web_filter()?),
            _ => None,
        };
        self.dismiss(&sheet)?;
        self.go_back()?;
        match filter {
            Some(filter) => self.require_summary(filter),
            None => Ok(()),
        }
    }

    /// The first page also shows the filter on some macOS versions. It must agree.
    fn require_summary(&self, filter: WebFilter) -> Result {
        let Some(row) = self.apps_row(&self.home_controls()?)? else {
            return Ok(());
        };
        match self.0.strings.web_filter(&self.0.labels(&row)?) {
            Some(shown) if shown != filter => Err(Failure::WebFilterNotVerified),
            _ => Ok(()),
        }
    }
}
