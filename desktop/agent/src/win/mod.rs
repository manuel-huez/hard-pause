//! Reads browsers with UI Automation, on a thread with COM.

mod hook;
mod process;
mod registry;
mod uia;

use std::process::Command;
use std::sync::Arc;

use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP,
    VK_RETURN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetAncestor, GetForegroundWindow, IsWindowVisible, GA_ROOTOWNER,
};

use crate::checker::{Foreground, Front, Navigation, Page, Platform, Tab};
use crate::schedule::Scheduler;
use crate::{Lockout, ProcessIdentity, UrlPolicy};

use hook::HookThread;
use registry::BrowserCatalog;
use uia::{AddressField, Uia};

/// Balances one successful `CoInitializeEx` on this thread.
struct Com;

impl Drop for Com {
    fn drop(&mut self) {
        // SAFETY: created only after CoInitializeEx succeeded on this thread.
        unsafe { CoUninitialize() };
    }
}

/// Fields drop in order: the COM objects go before COM itself.
pub(crate) struct Windows {
    uia: Uia,
    catalog: BrowserCatalog,
    _com: Com,
}

/// The browser window in front, also when a dialog that it owns is above it.
fn foreground_window() -> HWND {
    // SAFETY: plain Win32 calls.
    unsafe {
        let window = GetForegroundWindow();
        let owner = GetAncestor(window, GA_ROOTOWNER);
        // Some apps own their windows with one that never shows.
        if IsWindowVisible(owner).as_bool() {
            owner
        } else {
            window
        }
    }
}

impl Platform for Windows {
    type Address = AddressField;
    type Events = HookThread;

    fn start() -> Option<Self> {
        // SAFETY: balanced by `Com`.
        if unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_err() {
            return None;
        }
        let com = Com;
        Some(Self {
            uia: Uia::new().ok()?,
            catalog: BrowserCatalog::default(),
            _com: com,
        })
    }

    fn watch(scheduler: Arc<Scheduler>) -> Option<HookThread> {
        HookThread::spawn(scheduler).ok()
    }

    fn access() -> Option<bool> {
        None
    }

    fn foreground(&mut self) -> Foreground {
        let window = foreground_window();
        if window.is_invalid() {
            return Foreground::Between;
        }
        let Some(process) = process::window_process(window) else {
            return Foreground::Other;
        };
        if process.pid == std::process::id() {
            return Foreground::Between;
        }
        match self.catalog.get().name_of(&process.image_path) {
            Some(name) => Foreground::Browser(Front {
                window: window.0 as isize,
                name: name.to_string(),
                process,
            }),
            None => Foreground::Other,
        }
    }

    fn is_running(process: &ProcessIdentity) -> bool {
        process::is_running(process)
    }

    /// UI Automation cannot read a process with higher rights.
    fn lockout(&self, process: &ProcessIdentity) -> Option<Lockout> {
        process::has_higher_rights(process).then_some(Lockout::Administrator)
    }

    fn browsers(&mut self) -> Vec<Front> {
        let browsers = self.catalog.get();
        process::window_owners()
            .into_iter()
            .filter_map(|process| {
                let name = browsers.name_of(&process.image_path)?.to_string();
                Some(Front {
                    window: 0,
                    process,
                    name,
                })
            })
            .collect()
    }

    fn read(&self, front: &Front) -> Tab<AddressField> {
        let window = HWND(front.window as *mut _);
        // SAFETY: plain Win32 call.
        if !unsafe { IsWindowVisible(window) }.as_bool() {
            return Tab::NoWindow;
        }
        match self
            .uia
            .scan(window, front.process.pid)
            .filter(uia::Scan::readable)
        {
            Some(scan) => Tab::Page(Page {
                urls: scan.urls(),
                address: scan.address.filter(|address| !address.focused),
            }),
            None => Tab::Unreadable {
                window: front.window,
            },
        }
    }

    fn navigate(&self, front: &Front, address: &AddressField, page: &str) -> Navigation {
        if !address.focus_and_set(page) {
            return Navigation::Refused;
        }
        let still_front = foreground_window().0 as isize == front.window;
        if still_front && address.has_focus() && press_enter() {
            Navigation::Submitted
        } else {
            Navigation::Failed
        }
    }

    fn open_tab(&self, front: &Front, page: &str) -> bool {
        Command::new(&front.process.image_path)
            .arg(page)
            .spawn()
            .is_ok()
    }

    /// This user process cannot close a process with higher rights, so the service does.
    fn close(process: &ProcessIdentity, policy: &dyn UrlPolicy) -> bool {
        policy.close_unreadable(process)
    }
}

/// Presses Enter in the focused control of the foreground window.
fn press_enter() -> bool {
    let key = |flags: KEYBD_EVENT_FLAGS| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VK_RETURN,
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let inputs = [key(KEYBD_EVENT_FLAGS(0)), key(KEYEVENTF_KEYUP)];
    let size = i32::try_from(std::mem::size_of::<INPUT>()).unwrap_or(i32::MAX);
    // SAFETY: the inputs array is valid for the call.
    unsafe { SendInput(&inputs, size) == 2 }
}
