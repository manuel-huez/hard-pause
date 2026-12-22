//! Watches `HKLM\SOFTWARE\Policies` and its subkeys for changes.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct Shared {
    changed: AtomicBool,
    error: Mutex<Option<String>>,
}

impl Shared {
    #[cfg_attr(
        not(windows),
        allow(dead_code, reason = "only the Windows watcher fails")
    )]
    fn set_error(&self, error: Option<String>) {
        if let Ok(mut current) = self.error.lock() {
            *current = error;
        }
    }
}

/// Reports whether any policy value or key changed since the last check.
/// Off Windows it never reports a change.
pub struct PolicyWatcher {
    shared: Arc<Shared>,
    #[cfg(windows)]
    thread: Option<windows_watch::Thread>,
}

impl PolicyWatcher {
    pub fn start() -> Self {
        let shared = Arc::new(Shared::default());
        #[cfg(windows)]
        {
            let thread = match windows_watch::Thread::spawn(shared.clone()) {
                Ok(thread) => Some(thread),
                Err(error) => {
                    shared.set_error(Some(format!(
                        "Hard Pause cannot watch browser policies: {error}. It checks them every 30 seconds instead."
                    )));
                    None
                }
            };
            Self { shared, thread }
        }
        #[cfg(not(windows))]
        Self { shared }
    }

    /// True once after each change.
    pub fn take_change(&self) -> bool {
        self.shared.changed.swap(false, Ordering::AcqRel)
    }

    /// Why watching does not work right now, if it does not.
    pub fn error(&self) -> Option<String> {
        self.shared
            .error
            .lock()
            .ok()
            .and_then(|error| error.clone())
    }

    #[cfg(test)]
    pub(crate) fn signal(&self) {
        self.shared.changed.store(true, Ordering::Release);
    }
}

#[cfg(windows)]
impl Drop for PolicyWatcher {
    fn drop(&mut self) {
        if let Some(thread) = self.thread.take() {
            thread.stop();
        }
    }
}

#[cfg(windows)]
mod windows_watch {
    use std::sync::atomic::Ordering;
    use std::sync::Arc;
    use std::thread::JoinHandle;

    use windows::Win32::Foundation::{
        CloseHandle, ERROR_SUCCESS, HANDLE, WAIT_EVENT, WAIT_OBJECT_0,
    };
    use windows::Win32::System::Registry::{
        RegNotifyChangeKeyValue, HKEY, REG_NOTIFY_CHANGE_LAST_SET, REG_NOTIFY_CHANGE_NAME,
        REG_NOTIFY_FILTER,
    };
    use windows::Win32::System::Threading::{
        CreateEventW, SetEvent, WaitForMultipleObjects, WaitForSingleObject, INFINITE,
    };

    use super::Shared;

    const WATCHED_KEY: &str = r"SOFTWARE\Policies";
    const RETRY_MILLISECONDS: u32 = 1_000;

    /// An event handle that moves to the watch thread.
    #[derive(Clone, Copy)]
    struct Event(HANDLE);

    // SAFETY: an event handle is a kernel handle that any thread may wait on or signal.
    unsafe impl Send for Event {}

    pub(super) struct Thread {
        stop: Event,
        handle: JoinHandle<()>,
    }

    impl Thread {
        pub(super) fn spawn(shared: Arc<Shared>) -> windows::core::Result<Self> {
            // SAFETY: plain manual-reset event with default security and no name.
            let stop = Event(unsafe { CreateEventW(None, true, false, None)? });
            let handle = std::thread::Builder::new()
                .name("browser-policy-watch".to_owned())
                .spawn(move || run(&shared, stop))
                .map_err(|_| windows::core::Error::from_thread())?;
            Ok(Self { stop, handle })
        }

        pub(super) fn stop(self) {
            // SAFETY: the stop event stays open until the thread has finished.
            unsafe {
                let _ = SetEvent(self.stop.0);
            }
            let _ = self.handle.join();
            // SAFETY: nothing uses the event after the join.
            unsafe {
                let _ = CloseHandle(self.stop.0);
            }
        }
    }

    /// Waits for changes until stopped. A failed registration (for example after the
    /// key was deleted) is reported and retried every second, and counts as a change.
    fn run(shared: &Shared, stop: Event) {
        // SAFETY: plain auto-reset event, closed below.
        let change = match unsafe { CreateEventW(None, false, false, None) } {
            Ok(event) => event,
            Err(error) => {
                shared.set_error(Some(format!(
                    "Hard Pause cannot watch browser policies: {error}."
                )));
                return;
            }
        };
        loop {
            match watch_until_failure(shared, change, stop) {
                Ok(()) => break,
                Err(message) => {
                    shared.set_error(Some(message));
                    shared.changed.store(true, Ordering::Release);
                    // SAFETY: the stop event is open while this thread runs.
                    if unsafe { WaitForSingleObject(stop.0, RETRY_MILLISECONDS) } == WAIT_OBJECT_0 {
                        break;
                    }
                }
            }
        }
        // SAFETY: the change event is owned by this thread.
        unsafe {
            let _ = CloseHandle(change);
        }
    }

    /// Returns `Ok` when stopped, `Err` when watching failed.
    fn watch_until_failure(shared: &Shared, change: HANDLE, stop: Event) -> Result<(), String> {
        let key = windows_registry::LOCAL_MACHINE
            .options()
            .read()
            .open(WATCHED_KEY)
            .map_err(|error| format!("Hard Pause cannot watch browser policies: {error}."))?;
        shared.set_error(None);
        let filter = REG_NOTIFY_FILTER(REG_NOTIFY_CHANGE_NAME.0 | REG_NOTIFY_CHANGE_LAST_SET.0);
        loop {
            // SAFETY: `key` stays open for the whole registration and `change` is a valid event.
            let status = unsafe {
                RegNotifyChangeKeyValue(HKEY(key.as_raw()), true, filter, Some(change), true)
            };
            if status != ERROR_SUCCESS {
                return Err(format!(
                    "Hard Pause cannot watch browser policies (error {}).",
                    status.0
                ));
            }
            // SAFETY: both events are open.
            let signaled = unsafe { WaitForMultipleObjects(&[change, stop.0], false, INFINITE) };
            if signaled == WAIT_EVENT(WAIT_OBJECT_0.0 + 1) {
                return Ok(());
            }
            if signaled != WAIT_OBJECT_0 {
                return Err("Hard Pause stopped watching browser policies.".to_owned());
            }
            shared.changed.store(true, Ordering::Release);
        }
    }
}
