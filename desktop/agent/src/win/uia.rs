//! Reads the current tab of a browser window with UI Automation.

use std::collections::VecDeque;

use windows::core::{Interface, BSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Accessibility::{
    CUIAutomation8, IUIAutomation, IUIAutomation2, IUIAutomationCacheRequest, IUIAutomationElement,
    IUIAutomationTreeWalker, IUIAutomationValuePattern, UIA_AutomationIdPropertyId,
    UIA_ClassNamePropertyId, UIA_ComboBoxControlTypeId, UIA_ControlTypePropertyId,
    UIA_DocumentControlTypeId, UIA_EditControlTypeId, UIA_HasKeyboardFocusPropertyId,
    UIA_MenuBarControlTypeId, UIA_NamePropertyId, UIA_ProcessIdPropertyId,
    UIA_ScrollBarControlTypeId, UIA_TabControlTypeId, UIA_TitleBarControlTypeId,
    UIA_ValuePatternId, UIA_ValueValuePropertyId,
};

use crate::address::{is_address_field, normalize};

/// Elements read per window, like the macOS worker.
const SCAN_LIMIT: usize = 400;
/// A browser that stops responding must not block every other check.
const TIMEOUT_MS: u32 = 1_000;

pub(crate) struct Uia {
    automation: IUIAutomation,
    walker: IUIAutomationTreeWalker,
    cache: IUIAutomationCacheRequest,
}

pub(crate) struct AddressField {
    element: IUIAutomationElement,
    value: IUIAutomationValuePattern,
    text: String,
    /// The user may be typing in it.
    pub(crate) focused: bool,
}

pub(crate) struct Scan {
    document: Option<String>,
    pub(crate) address: Option<AddressField>,
}

impl Scan {
    pub(crate) fn readable(&self) -> bool {
        self.document.is_some() || self.address.is_some()
    }

    /// The URLs to check: the first document value and the address field, unless the user
    /// edits it. The first document can be a side panel, such as Edge Copilot, so a page
    /// is blocked if either URL matches.
    pub(crate) fn urls(&self) -> Vec<String> {
        let address = self
            .address
            .as_ref()
            .filter(|address| !address.focused)
            .and_then(|address| normalize(&address.text));
        let mut urls: Vec<String> = self
            .document
            .as_deref()
            .and_then(normalize)
            .into_iter()
            .chain(address)
            .collect();
        urls.dedup();
        urls
    }
}

impl Uia {
    /// Must run on a thread with COM initialized.
    pub(crate) fn new() -> windows::core::Result<Self> {
        // SAFETY: COM is initialized on this thread by the caller.
        unsafe {
            let automation: IUIAutomation =
                CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)?;
            if let Ok(timeouts) = automation.cast::<IUIAutomation2>() {
                // Without them the checks still run, with the longer system timeouts.
                if let Err(error) = timeouts.SetConnectionTimeout(TIMEOUT_MS) {
                    eprintln!("Hard Pause could not set the connection timeout: {error}");
                }
                if let Err(error) = timeouts.SetTransactionTimeout(TIMEOUT_MS) {
                    eprintln!("Hard Pause could not set the transaction timeout: {error}");
                }
            }
            let walker = automation.ControlViewWalker()?;
            let cache = automation.CreateCacheRequest()?;
            for property in [
                UIA_ControlTypePropertyId,
                UIA_NamePropertyId,
                UIA_AutomationIdPropertyId,
                UIA_ClassNamePropertyId,
                UIA_HasKeyboardFocusPropertyId,
                UIA_ProcessIdPropertyId,
                // A cached Value pattern reads its value from this cached property.
                UIA_ValueValuePropertyId,
            ] {
                cache.AddProperty(property)?;
            }
            cache.AddPattern(UIA_ValuePatternId)?;
            Ok(Self {
                automation,
                walker,
                cache,
            })
        }
    }

    /// Breadth-first scan of the window, at most [`SCAN_LIMIT`] elements, only elements of
    /// process `pid`. The first document gives the page; it is not entered.
    pub(crate) fn scan(&self, window: HWND, pid: u32) -> Option<Scan> {
        // SAFETY: COM calls on interfaces owned by this value; failures end the scan.
        unsafe {
            let root = self
                .automation
                .ElementFromHandleBuildCache(window, &self.cache)
                .ok()?;
            let mut scan = Scan {
                document: None,
                address: None,
            };
            let mut queue = VecDeque::from([root]);
            let mut seen = 1usize;
            while let Some(element) = queue.pop_front() {
                if u32::try_from(element.CachedProcessId().unwrap_or(-1)).ok() != Some(pid) {
                    continue;
                }
                let kind = element.CachedControlType().unwrap_or_default();
                if kind == UIA_DocumentControlTypeId {
                    if scan.document.is_none() {
                        scan.document = cached_value(&element).filter(|value| !value.is_empty());
                    }
                    continue;
                }
                if scan.address.is_none()
                    && (kind == UIA_EditControlTypeId || kind == UIA_ComboBoxControlTypeId)
                {
                    scan.address = self.address_field(&element);
                }
                if scan.document.is_some() && scan.address.is_some() {
                    break;
                }
                if [
                    UIA_TabControlTypeId,
                    UIA_MenuBarControlTypeId,
                    UIA_TitleBarControlTypeId,
                    UIA_ScrollBarControlTypeId,
                ]
                .contains(&kind)
                {
                    continue;
                }
                let mut child = self
                    .walker
                    .GetFirstChildElementBuildCache(&element, &self.cache)
                    .ok();
                while let Some(next) = child {
                    if seen >= SCAN_LIMIT {
                        break;
                    }
                    seen += 1;
                    child = self
                        .walker
                        .GetNextSiblingElementBuildCache(&next, &self.cache)
                        .ok();
                    queue.push_back(next);
                }
            }
            Some(scan)
        }
    }

    unsafe fn address_field(&self, element: &IUIAutomationElement) -> Option<AddressField> {
        // SAFETY: cached reads on a live element.
        unsafe {
            let text = |value: windows::core::Result<BSTR>| {
                value
                    .map(|v| String::from_utf16_lossy(&v))
                    .unwrap_or_default()
            };
            let matches = is_address_field(
                &text(element.CachedName()),
                &text(element.CachedAutomationId()),
                &text(element.CachedClassName()),
            );
            if !matches {
                return None;
            }
            let value: IUIAutomationValuePattern =
                element.GetCachedPatternAs(UIA_ValuePatternId).ok()?;
            Some(AddressField {
                text: value
                    .CachedValue()
                    .map(|v| String::from_utf16_lossy(&v))
                    .unwrap_or_default(),
                focused: element
                    .CachedHasKeyboardFocus()
                    .is_ok_and(|focused| focused.as_bool()),
                element: element.clone(),
                value,
            })
        }
    }
}

impl AddressField {
    /// Focuses the field and replaces its text. False when the browser refuses.
    pub(crate) fn focus_and_set(&self, text: &str) -> bool {
        // SAFETY: COM calls on a live element; failures are reported as false.
        unsafe { self.element.SetFocus().is_ok() && self.value.SetValue(&BSTR::from(text)).is_ok() }
    }

    pub(crate) fn has_focus(&self) -> bool {
        // SAFETY: COM call on a live element.
        unsafe {
            self.element
                .CurrentHasKeyboardFocus()
                .is_ok_and(|focused| focused.as_bool())
        }
    }
}

unsafe fn cached_value(element: &IUIAutomationElement) -> Option<String> {
    // SAFETY: cached reads on a live element.
    unsafe {
        let value: IUIAutomationValuePattern =
            element.GetCachedPatternAs(UIA_ValuePatternId).ok()?;
        value
            .CachedValue()
            .ok()
            .map(|value| String::from_utf16_lossy(&value))
    }
}
