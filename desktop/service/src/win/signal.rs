//! The rules-changed event and the state writer fence.

use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use hard_pause_desktop::names::{RULES_CHANGED_EVENT, STATE_WRITER_MUTEX, STATE_WRITER_NAMESPACE};
use hard_pause_desktop::security::{is_owned_by_system, SecurityDescriptor};
use hard_pause_engine::Notifier;
use windows::core::HSTRING;
use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, HANDLE, WAIT_ABANDONED, WAIT_OBJECT_0};
use windows::Win32::Security::Authorization::SE_KERNEL_OBJECT;
use windows::Win32::Security::{
    CreateWellKnownSid, WinLocalSystemSid, PSID, SECURITY_MAX_SID_SIZE,
};
use windows::Win32::System::Threading::{
    AddSIDToBoundaryDescriptor, ClosePrivateNamespace, CreateBoundaryDescriptorW, CreateEventW,
    CreateMutexW, CreatePrivateNamespaceW, DeleteBoundaryDescriptor, OpenPrivateNamespaceW,
    ResetEvent, SetEvent, WaitForSingleObject,
};

use super::{log, owned};

/// SYSTEM full access; signed-in users may only wait and read the owner.
const EVENT_SDDL: &str = "O:SYD:P(A;;GA;;;SY)(A;;0x00120000;;;AU)";
const SYSTEM_ONLY_SDDL: &str = "O:SYD:P(A;;GA;;;SY)";

/// Wakes a waiting thread early, such as the agent keeper.
#[derive(Default)]
pub struct Wake {
    pending: Mutex<bool>,
    condvar: Condvar,
}

impl Wake {
    pub fn notify(&self) {
        if let Ok(mut pending) = self.pending.lock() {
            *pending = true;
            self.condvar.notify_all();
        }
    }

    /// Waits for a notification or `timeout`, then clears the notification.
    pub fn wait(&self, timeout: Duration) {
        let Ok(pending) = self.pending.lock() else {
            std::thread::sleep(timeout);
            return;
        };
        if let Ok((mut pending, _)) = self
            .condvar
            .wait_timeout_while(pending, timeout, |pending| !*pending)
        {
            *pending = false;
        }
    }
}

/// Pulses `Global\HardPause.RulesChanged`, marks the rules dirty for browser protection
/// and wakes the agent keeper. Clones share one event.
#[derive(Clone)]
pub struct RulesChanged(Arc<Shared>);

struct Shared {
    /// `None` while the event cannot be created; tried again on each change.
    event: Mutex<Option<OwnedHandle>>,
    keeper: Arc<Wake>,
    dirty: Arc<AtomicBool>,
}

impl RulesChanged {
    pub fn create(keeper: Arc<Wake>, dirty: Arc<AtomicBool>) -> Self {
        Self(Arc::new(Shared {
            event: Mutex::new(open_event()),
            keeper,
            dirty,
        }))
    }
}

/// Creates the event, or opens the one an earlier service process left. Any user can
/// create a `Global\` event first, so the event must be owned by SYSTEM. Without it,
/// clients see changes at their next periodic check.
fn open_event() -> Option<OwnedHandle> {
    let descriptor = SecurityDescriptor::from_sddl(EVENT_SDDL).ok()?;
    let attributes = descriptor.attributes();
    // SAFETY: the attributes point at `descriptor`, which outlives the call.
    let event = unsafe {
        CreateEventW(
            Some(&attributes),
            true,
            false,
            &HSTRING::from(RULES_CHANGED_EVENT),
        )
    };
    match event.map(owned) {
        Ok(event) if is_owned_by_system(HANDLE(event.as_raw_handle()), SE_KERNEL_OBJECT) => {
            Some(event)
        }
        Ok(_) => {
            log("rules_changed_event_taken: another program owns the rules-changed event");
            None
        }
        Err(error) => {
            log(&format!("rules_changed_event_unavailable: {error}"));
            None
        }
    }
}

impl Notifier for RulesChanged {
    fn rules_changed(&self) {
        if let Ok(mut event) = self.0.event.lock() {
            if event.is_none() {
                *event = open_event();
            }
            if let Some(event) = event.as_ref() {
                let event = HANDLE(event.as_raw_handle());
                // SAFETY: the event handle is owned by self. Setting a manual-reset event
                // releases every thread waiting on it; the reset makes the next change
                // visible again.
                unsafe {
                    let _ = SetEvent(event);
                    let _ = ResetEvent(event);
                }
            }
        }
        self.0.dirty.store(true, Ordering::Release);
        self.0.keeper.notify();
    }
}

/// Owns the state writer mutex for the life of the process. The mutex lives in a private
/// namespace whose boundary requires the SYSTEM SID, so only SYSTEM processes can create
/// or open the namespace, and no user can take the mutex name first.
pub struct WriterFence {
    _mutex: OwnedHandle,
    _namespace: Namespace,
}

struct Namespace(HANDLE);

impl Drop for Namespace {
    fn drop(&mut self) {
        // SAFETY: the handle was opened by `system_namespace` and is closed once. The
        // namespace is not destroyed: another service process may still use it.
        unsafe {
            ClosePrivateNamespace(self.0, 0);
        }
    }
}

impl WriterFence {
    pub fn acquire() -> Result<Self, String> {
        let namespace = system_namespace()
            .map_err(|error| format!("the state writer namespace is unavailable: {error}"))?;
        let descriptor =
            SecurityDescriptor::from_sddl(SYSTEM_ONLY_SDDL).map_err(|error| error.to_string())?;
        let attributes = descriptor.attributes();
        // SAFETY: the attributes point at `descriptor`, which outlives the call.
        let mutex =
            unsafe { CreateMutexW(Some(&attributes), false, &HSTRING::from(STATE_WRITER_MUTEX)) }
                .map_err(|error| format!("the state writer fence is unavailable: {error}"))?;
        let mutex = owned(mutex);
        // SAFETY: the mutex handle is owned above.
        let result = unsafe { WaitForSingleObject(HANDLE(mutex.as_raw_handle()), 0) };
        if result == WAIT_OBJECT_0 || result == WAIT_ABANDONED {
            Ok(Self {
                _mutex: mutex,
                _namespace: namespace,
            })
        } else {
            Err("another state writer is active".to_owned())
        }
    }
}

/// Creates the private namespace, or opens it while another service process holds it.
fn system_namespace() -> windows::core::Result<Namespace> {
    let name = HSTRING::from(STATE_WRITER_NAMESPACE);
    // SAFETY: plain Win32 calls. The boundary descriptor is deleted before returning and
    // the SID buffer outlives its use.
    unsafe {
        let mut boundary = CreateBoundaryDescriptorW(&name, 0);
        if boundary.is_invalid() {
            return Err(windows::core::Error::from_thread());
        }
        let result = (|| {
            let mut buffer = [0u8; SECURITY_MAX_SID_SIZE as usize];
            let mut size = SECURITY_MAX_SID_SIZE;
            let sid = PSID(buffer.as_mut_ptr().cast());
            CreateWellKnownSid(WinLocalSystemSid, None, Some(sid), &mut size)?;
            AddSIDToBoundaryDescriptor(&mut boundary, sid)?;
            let descriptor = SecurityDescriptor::from_sddl(SYSTEM_ONLY_SDDL)?;
            let attributes = descriptor.attributes();
            let created = CreatePrivateNamespaceW(Some(&attributes), boundary.0, &name);
            if !created.is_invalid() {
                return Ok(Namespace(created));
            }
            let error = windows::core::Error::from_thread();
            if error.code() != ERROR_ALREADY_EXISTS.to_hresult() {
                return Err(error);
            }
            let opened = OpenPrivateNamespaceW(boundary.0, &name);
            if opened.is_invalid() {
                return Err(windows::core::Error::from_thread());
            }
            Ok(Namespace(opened))
        })();
        DeleteBoundaryDescriptor(boundary);
        result
    }
}
