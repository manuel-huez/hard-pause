//! A small safe layer over the Accessibility C API.

use std::ptr::{self, NonNull};

use objc2_application_services::{
    kAXTrustedCheckOptionPrompt, AXError, AXIsProcessTrusted, AXIsProcessTrustedWithOptions,
    AXUIElement,
};
use objc2_core_foundation::{
    CFArray, CFBoolean, CFDictionary, CFEqual, CFHash, CFRetained, CFString, CFType, CFURL,
};

/// An app that stops responding must not block every other check.
const TIMEOUT_SECONDS: f32 = 1.0;

#[derive(Clone)]
pub(crate) struct Element(CFRetained<AXUIElement>);

impl PartialEq for Element {
    fn eq(&self, other: &Self) -> bool {
        CFEqual(Some(self.0.as_ref()), Some(other.0.as_ref()))
    }
}

pub(crate) fn trusted() -> bool {
    // SAFETY: plain call without arguments.
    unsafe { AXIsProcessTrusted() }
}

/// Shows Apple's question about Accessibility access, once, and lists the app in System
/// Settings.
pub(crate) fn ask_for_trust() {
    let options = CFDictionary::from_slices(
        // SAFETY: the constant exists for the life of the process.
        &[unsafe { kAXTrustedCheckOptionPrompt }],
        &[CFBoolean::new(true)],
    );
    // SAFETY: the dictionary has the documented key and value.
    unsafe { AXIsProcessTrustedWithOptions(Some(options.as_opaque())) };
}

impl Element {
    pub(crate) fn application(pid: i32) -> Self {
        // SAFETY: any pid is allowed; calls on a wrong one fail.
        unsafe {
            let element = AXUIElement::new_application(pid);
            element.set_messaging_timeout(TIMEOUT_SECONDS);
            Self(element)
        }
    }

    /// The whole screen, for the element that has the keyboard focus.
    pub(crate) fn system_wide() -> Self {
        // SAFETY: plain call without arguments.
        Self(unsafe { AXUIElement::new_system_wide() })
    }

    pub(crate) fn raw(&self) -> &AXUIElement {
        &self.0
    }

    pub(crate) fn hash(&self) -> isize {
        CFHash(Some(self.0.as_ref())).cast_signed()
    }

    pub(crate) fn pid(&self) -> Option<i32> {
        let mut pid = 0;
        // SAFETY: the out pointer is valid for the call.
        let result = unsafe { self.0.pid(NonNull::from(&mut pid)) };
        (result == AXError::Success).then_some(pid)
    }

    pub(crate) fn get(&self, name: &str) -> Result<CFRetained<CFType>, AXError> {
        let mut value: *const CFType = ptr::null();
        // SAFETY: the out pointer is valid, and a copied value is owned by the caller.
        unsafe {
            let result = self
                .0
                .copy_attribute_value(&CFString::from_str(name), NonNull::from(&mut value));
            match NonNull::new(value.cast_mut()) {
                Some(value) if result == AXError::Success => Ok(CFRetained::from_raw(value)),
                _ if result == AXError::Success => Err(AXError::NoValue),
                _ => Err(result),
            }
        }
    }

    pub(crate) fn element(&self, name: &str) -> Option<Self> {
        self.get(name).ok().and_then(Self::from_value)
    }

    pub(crate) fn from_value(value: CFRetained<CFType>) -> Option<Self> {
        value.downcast().ok().map(Self)
    }

    /// The elements of an array value; `None` when `value` is not an array.
    pub(crate) fn list(value: CFRetained<CFType>) -> Option<Vec<Self>> {
        let array = value.downcast::<CFArray>().ok()?;
        // SAFETY: every Core Foundation array from Accessibility holds CF objects.
        let array = unsafe { CFRetained::cast_unchecked::<CFArray<CFType>>(array) };
        Some(array.iter().filter_map(Self::from_value).collect())
    }

    pub(crate) fn children(&self) -> Vec<Self> {
        self.get("AXChildren")
            .ok()
            .and_then(Self::list)
            .unwrap_or_default()
    }

    /// A string attribute. A URL gives its text.
    pub(crate) fn text(&self, name: &str) -> Option<String> {
        let value = self.get(name).ok()?;
        if let Some(text) = value.downcast_ref::<CFString>() {
            return Some(text.to_string());
        }
        value
            .downcast_ref::<CFURL>()
            .map(|url| url.string().to_string())
    }

    pub(crate) fn flag(&self, name: &str) -> bool {
        self.get(name).is_ok_and(|value| {
            value
                .downcast_ref::<CFBoolean>()
                .is_some_and(CFBoolean::value)
        })
    }

    pub(crate) fn set_text(&self, name: &str, text: &str) -> bool {
        self.set(name, CFString::from_str(text).as_ref())
    }

    pub(crate) fn enable(&self, name: &str) -> bool {
        self.set(name, CFBoolean::new(true).as_ref())
    }

    pub(crate) fn disable(&self, name: &str) -> bool {
        self.set(name, CFBoolean::new(false).as_ref())
    }

    fn set(&self, name: &str, value: &CFType) -> bool {
        // SAFETY: both arguments are valid Core Foundation objects.
        unsafe { self.0.set_attribute_value(&CFString::from_str(name), value) == AXError::Success }
    }

    pub(crate) fn settable(&self, name: &str) -> bool {
        let mut settable = 0;
        // SAFETY: the out pointer is valid for the call.
        let result = unsafe {
            self.0
                .is_attribute_settable(&CFString::from_str(name), NonNull::from(&mut settable))
        };
        result == AXError::Success && settable != 0
    }

    /// `None` when the attributes cannot be read.
    pub(crate) fn has_attribute(&self, name: &str) -> Option<bool> {
        let mut names: *const CFArray = ptr::null();
        // SAFETY: the out pointer is valid, and a copied array is owned by the caller. It
        // holds only strings.
        unsafe {
            let result = self.0.copy_attribute_names(NonNull::from(&mut names));
            let names = CFRetained::from_raw(NonNull::new(names.cast_mut())?);
            let names = CFRetained::cast_unchecked::<CFArray<CFString>>(names);
            (result == AXError::Success).then(|| names.iter().any(|it| it.to_string() == name))
        }
    }

    pub(crate) fn has_action(&self, name: &str) -> bool {
        let mut names: *const CFArray = ptr::null();
        // SAFETY: the out pointer is valid, and a copied array is owned by the caller. It
        // holds only strings.
        unsafe {
            let result = self.0.copy_action_names(NonNull::from(&mut names));
            let Some(names) = NonNull::new(names.cast_mut()) else {
                return false;
            };
            let names =
                CFRetained::cast_unchecked::<CFArray<CFString>>(CFRetained::from_raw(names));
            result == AXError::Success && names.iter().any(|action| action.to_string() == name)
        }
    }

    pub(crate) fn perform(&self, action: &str) -> bool {
        // SAFETY: the action name is a valid string.
        unsafe { self.0.perform_action(&CFString::from_str(action)) == AXError::Success }
    }
}
