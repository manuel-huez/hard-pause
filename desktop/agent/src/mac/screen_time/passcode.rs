//! Apple's Screen Time passcode window.

use std::thread::sleep;
use std::time::Duration;

use super::strings::Stage;
use super::ui::{
    bring_to_front, is_screen_time_process, press_key, settle, wait_for, Result, POLL,
};
use super::{Element, Failure, ScreenTime, BUTTON};

const ESCAPE_KEY: u16 = 53;
/// The number pad keys for 0 to 9. They do not depend on the keyboard layout.
const KEYPAD: [u16; 10] = [82, 83, 84, 85, 86, 87, 88, 89, 91, 92];

/// What must happen after macOS accepts a code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Next {
    Prompt(Stage),
    /// The settings that asked for the code are back.
    Authenticated,
    Closed,
}

pub(super) struct CodePrompt {
    stage: Stage,
    fields: Vec<Element>,
    is_focused: bool,
    pid: i32,
}

fn is_valid(code: &str) -> bool {
    code.len() == 4 && code.bytes().all(|byte| byte.is_ascii_digit())
}

impl ScreenTime {
    /// The sheet or dialog in front, if any.
    pub(super) fn prompt(&self) -> Result<Option<Element>> {
        let screen = &self.0;
        let controls = screen.settings_controls()?;
        let role = |node: &Element| {
            screen
                .read_text(node, "AXRole")?
                .ok_or(Failure::UnsupportedScreen)
        };
        let mut sheets = Vec::new();
        for node in &controls {
            if role(node)? == "AXSheet" {
                sheets.push(node);
            }
        }
        // The code window can be a sheet inside the settings sheet.
        let mut front = Vec::new();
        for sheet in &sheets {
            let mut has_sheet = false;
            for node in screen.nodes(sheet)?.iter().skip(1) {
                has_sheet |= role(node)? == "AXSheet";
            }
            if !has_sheet {
                front.push(*sheet);
            }
        }
        if let [sheet] = front.as_slice() {
            return Ok(Some((*sheet).clone()));
        }
        if !sheets.is_empty() {
            return Err(Failure::UnsupportedScreen);
        }
        let mut dialogs = Vec::new();
        for node in &controls {
            if screen.read_text(node, "AXSubrole")?.as_deref() != Some("AXDialog") {
                continue;
            }
            let modal = screen
                .read_flag(node, "AXModal")?
                .ok_or(Failure::UnsupportedScreen)?;
            let focused = super::Screen::application()
                .and_then(|app| app.element("AXFocusedWindow"))
                .ok_or(Failure::UnsupportedScreen)?;
            // A code window counts also while another window has the focus.
            if modal || focused == *node || self.stage(&screen.nodes(node)?, None).is_some() {
                dialogs.push(node);
            }
        }
        match dialogs.as_slice() {
            [] => Ok(None),
            [dialog] => Ok(Some((*dialog).clone())),
            _ => Err(Failure::UnsupportedScreen),
        }
    }

    fn stage(&self, controls: &[Element], expected: Option<Stage>) -> Option<Stage> {
        let mut labels = Vec::new();
        for node in controls.iter().filter(|node| !self.0.is_secure(node)) {
            labels.extend(self.0.labels(node).ok()?);
        }
        self.0.strings.stage(&labels, expected)
    }

    fn is_code_field(&self, node: &Element, focusable: bool) -> bool {
        self.0.is_secure(node) || (focusable && self.0.matches(node, &["Passcode"]))
    }

    pub(super) fn code_prompt(&self, expected: Option<Stage>) -> Result<CodePrompt> {
        let prompt = self.prompt()?.ok_or(Failure::UnsupportedPasscodeFlow)?;
        self.code_prompt_in(&self.0.nodes(&prompt)?, expected)
    }

    fn code_prompt_in(&self, controls: &[Element], expected: Option<Stage>) -> Result<CodePrompt> {
        let has_focus = |node: &Element| self.0.flag(node, "AXFocused") == Some(true);
        let fields: Vec<Element> = controls
            .iter()
            .filter(|node| {
                self.0.flag(node, "AXEnabled") != Some(false)
                    && self.is_code_field(node, has_focus(node) || node.settable("AXFocused"))
            })
            .cloned()
            .collect();
        let stage = self
            .stage(controls, expected)
            .filter(|stage| !matches!(stage, Stage::Recovery | Stage::ConfirmRecoverySkip))
            .ok_or(Failure::UnsupportedPasscodeFlow)?;
        let pid = fields.first().and_then(Element::pid);
        match pid {
            // One field for the code, or one for each digit, all of Apple's program.
            Some(pid)
                if [1, 4].contains(&fields.len())
                    && is_screen_time_process(pid)
                    && fields.iter().all(|field| field.pid() == Some(pid)) =>
            {
                Ok(CodePrompt {
                    stage,
                    is_focused: fields.iter().any(has_focus),
                    fields,
                    pid,
                })
            }
            _ => Err(Failure::UnsupportedPasscodeFlow),
        }
    }

    pub(super) fn cancel_code_prompt(&self) -> Result {
        let prompt = self.prompt()?.ok_or(Failure::UnsupportedPasscodeFlow)?;
        if let Some(cancel) = prompt.element("AXCancelButton") {
            return self.0.press(&cancel);
        }
        let cancel = self.0.find(
            &self.0.nodes(&prompt)?,
            BUTTON,
            &["change-pin-dismiss-button"],
            &["Cancel", "CancelButton", "Close"],
        )?;
        match cancel {
            Some(cancel) => self.0.press(&cancel),
            // Some windows have only the Escape key.
            None => press_key(ESCAPE_KEY, None, self.code_prompt(None)?.pid, None),
        }
    }

    /// Enters the code when macOS asks for it to change a setting.
    pub(super) fn authorize(&self, code: &str) -> Result {
        if self.code_prompt(Some(Stage::Authenticate)).is_ok() {
            self.enter_code(code, Stage::Authenticate, Next::Authenticated)?;
        }
        Ok(())
    }

    pub(super) fn open_change_code(&self, controls: &[Element]) -> Result {
        self.open_code_action(controls, &[], &["Change Screen Time Passcode"])
    }

    /// Newer macOS versions first ask whether to change or turn off the code.
    pub(super) fn open_code_action(
        &self,
        controls: &[Element],
        ids: &[&str],
        keys: &[&'static str],
    ) -> Result {
        let change = self.0.control(
            controls,
            BUTTON,
            &["change-screen-time-passcode"],
            &["Change Screen Time Passcode", "Change Passcode…"],
        )?;
        self.0.press(&change)?;
        let choice = wait_for(3, || {
            if self.code_prompt(None).is_ok() {
                return Ok(Some(None));
            }
            let Some(chooser) = self.prompt()? else {
                return Ok(None);
            };
            let choice = self.0.find(&self.0.nodes(&chooser)?, BUTTON, ids, keys)?;
            Ok(choice.map(Some))
        })
        .ok_or(Failure::UnsupportedPasscodeFlow)?;
        if let Some(choice) = choice {
            if self.0.flag(&choice, "AXEnabled") != Some(true) {
                return Err(Failure::UnsupportedScreen);
            }
            // macOS 27 reports an error for this press even when it works. The code window
            // proves it.
            choice.perform("AXPress");
            wait_for(3, || self.code_prompt(None).map(Some))
                .ok_or(Failure::UnsupportedPasscodeFlow)?;
        }
        Ok(())
    }

    /// Enters `code` in the window for `stage` and waits for `next`.
    pub(super) fn enter_code(&self, code: &str, stage: Stage, next: Next) -> Result {
        let start = self.code_prompt(Some(stage))?;
        let is_known_step = matches!(
            (stage, next),
            (Stage::AuthenticateChange, Next::Prompt(Stage::Create))
                | (Stage::Create, Next::Prompt(Stage::Confirm))
                | (Stage::Authenticate, Next::Authenticated | Next::Closed)
                | (Stage::Confirm, Next::Closed)
        );
        if !is_valid(code) || !is_known_step {
            return Err(Failure::UnsupportedPasscodeFlow);
        }
        self.type_code(code, &start)?;
        self.wait_for_next(&start, next)
    }

    fn type_code(&self, code: &str, start: &CodePrompt) -> Result {
        if let [field] = start.fields.as_slice() {
            if field.settable("AXValue") {
                return if field.set_text("AXValue", code) {
                    Ok(())
                } else {
                    Err(Failure::UnsupportedPasscodeFlow)
                };
            }
        }
        // Separate boxes can take a written value without using it, so press keys.
        if !start.is_focused {
            return Err(Failure::UnsupportedPasscodeFlow);
        }
        bring_to_front(start.pid)?;
        for digit in code.bytes() {
            // macOS 27 replaces the box by one dot for each digit. Follow the focus inside
            // the same window.
            let field = wait_for(1, || {
                let Some(prompt) = self.prompt()? else {
                    return Ok(None);
                };
                let stage = self.stage(&self.0.nodes(&prompt)?, Some(start.stage));
                Ok((stage == Some(start.stage))
                    .then(|| self.focused_field(&prompt, start.pid))
                    .flatten())
            })
            .ok_or(Failure::VerificationRequired)?;
            let key = KEYPAD[usize::from(digit - b'0')];
            press_key(key, Some(digit), start.pid, Some(&field))?;
            sleep(Duration::from_millis(90));
        }
        Ok(())
    }

    /// The code field with the keyboard focus, ONLY if it is in `prompt`.
    fn focused_field(&self, prompt: &Element, pid: i32) -> Option<Element> {
        let focused = Element::system_wide().element("AXFocusedUIElement")?;
        if focused.pid() != Some(pid) || !self.is_code_field(&focused, true) {
            return None;
        }
        let mut node = focused.clone();
        for _ in 0..30 {
            if node == *prompt {
                return Some(focused);
            }
            node = node.element("AXParent")?;
        }
        None
    }

    fn wait_for_next(&self, start: &CodePrompt, next: Next) -> Result {
        let mut closed = 0;
        let mut skipped = 0;
        for sample in 0..25 {
            sleep(POLL);
            // A window that closes or changes can fail to answer. That means "not yet".
            let prompt = match self.prompt() {
                Ok(Some(prompt)) => prompt,
                Ok(None) => {
                    closed += 1;
                    if closed >= 5 && matches!(next, Next::Closed | Next::Authenticated) {
                        return Ok(());
                    }
                    continue;
                }
                Err(_) => {
                    closed = 0;
                    continue;
                }
            };
            closed = 0;
            let Ok(controls) = self.0.nodes(&prompt) else {
                continue;
            };
            if matches!(
                self.stage(&controls, None),
                Some(Stage::Recovery | Stage::ConfirmRecoverySkip)
            ) {
                // An Apple Account could then reset the private code, so skip it.
                if skipped == 2 {
                    return Err(Failure::UnsupportedPasscodeFlow);
                }
                skipped += 1;
                let skip = self.0.control(
                    &controls,
                    BUTTON,
                    &[],
                    &["Skip", "RecoveryAppleIDAlertSkipButton"],
                )?;
                self.0.press(&skip)?;
                settle();
                continue;
            }
            let same = self.code_prompt_in(&controls, Some(start.stage)).ok();
            if let Next::Prompt(expected) = next {
                if self.code_prompt_in(&controls, Some(expected)).is_ok()
                    && self.stage(&controls, Some(start.stage)).is_none()
                {
                    return Ok(());
                }
            }
            if next == Next::Authenticated
                && same.is_none()
                && self.is_settings_sheet(&prompt, &controls)
            {
                return Ok(());
            }
            // Some windows wait for their default button.
            if sample == 6 && same.is_some_and(|same| same.pid == start.pid) {
                let button = prompt.element("AXDefaultButton");
                if button.is_some() && button != prompt.element("AXCancelButton") {
                    button.map_or(Ok(()), |button| self.0.press(&button))?;
                }
            }
        }
        Err(Failure::VerificationRequired)
    }

    fn is_settings_sheet(&self, prompt: &Element, controls: &[Element]) -> bool {
        controls
            .iter()
            .any(|node| self.0.id(node) == "webContent.filterPolicy.section")
            || self.filter_control_in(prompt).is_ok()
            || self.is_website_sheet(prompt)
            || self.website_form().is_ok()
    }
}
