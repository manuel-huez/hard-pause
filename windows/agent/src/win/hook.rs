//! Window events that schedule a check: foreground changes, and title or value changes in
//! the foreground window. Runs on its own thread with a message loop.

use std::cell::RefCell;
use std::io;
use std::sync::mpsc;
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetForegroundWindow, GetMessageW, GetWindowThreadProcessId, PeekMessageW,
    PostThreadMessageW, TranslateMessage, CHILDID_SELF, EVENT_OBJECT_NAMECHANGE,
    EVENT_OBJECT_VALUECHANGE, EVENT_SYSTEM_FOREGROUND, MSG, OBJID_WINDOW, PM_NOREMOVE,
    WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_QUIT, WM_USER,
};

use crate::schedule::Scheduler;

struct HookState {
    scheduler: Arc<Scheduler>,
    foreground: HWND,
    pid: u32,
    object_hook: Option<HWINEVENTHOOK>,
}

thread_local! {
    static STATE: RefCell<Option<HookState>> = const { RefCell::new(None) };
}

pub(crate) struct HookThread {
    thread: Option<JoinHandle<()>>,
    thread_id: u32,
}

impl HookThread {
    pub(crate) fn spawn(scheduler: Arc<Scheduler>) -> io::Result<Self> {
        let (ready, started) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("hard-pause-browser-events".into())
            .spawn(move || run(scheduler, &ready))?;
        let thread_id = started
            .recv()
            .map_err(|_| io::Error::other("browser event thread did not start"))?;
        Ok(Self {
            thread: Some(thread),
            thread_id,
        })
    }
}

impl Drop for HookThread {
    fn drop(&mut self) {
        // SAFETY: the thread created its message queue before it reported its ID.
        unsafe {
            let _ = PostThreadMessageW(
                self.thread_id,
                WM_QUIT,
                Default::default(),
                Default::default(),
            );
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run(scheduler: Arc<Scheduler>, ready: &mpsc::Sender<u32>) {
    let mut message = MSG::default();
    // SAFETY: Win32 calls on this thread; hooks are removed before the thread ends.
    unsafe {
        // Create the message queue so that WM_QUIT can be posted.
        let _ = PeekMessageW(&mut message, None, WM_USER, WM_USER, PM_NOREMOVE);
        let _ = ready.send(windows::Win32::System::Threading::GetCurrentThreadId());
        STATE.with(|state| {
            *state.borrow_mut() = Some(HookState {
                scheduler,
                foreground: HWND::default(),
                pid: 0,
                object_hook: None,
            });
        });
        let foreground_hook = SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            None,
            Some(on_event),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        );
        follow(GetForegroundWindow());
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        if !foreground_hook.is_invalid() {
            let _ = UnhookWinEvent(foreground_hook);
        }
        STATE.with(|state| {
            if let Some(hook) = state
                .borrow_mut()
                .take()
                .and_then(|state| state.object_hook)
            {
                let _ = UnhookWinEvent(hook);
            }
        });
    }
}

/// Watches title and value changes of the foreground process only.
unsafe fn follow(window: HWND) {
    let mut pid = 0u32;
    // SAFETY: plain Win32 calls on the hook thread.
    unsafe {
        GetWindowThreadProcessId(window, Some(&mut pid));
        STATE.with(|state| {
            let mut state = state.borrow_mut();
            let Some(state) = state.as_mut() else { return };
            state.foreground = window;
            if state.pid == pid && state.object_hook.is_some() {
                return;
            }
            if let Some(hook) = state.object_hook.take() {
                let _ = UnhookWinEvent(hook);
            }
            state.pid = pid;
            if pid == 0 {
                return;
            }
            let hook = SetWinEventHook(
                EVENT_OBJECT_NAMECHANGE,
                EVENT_OBJECT_VALUECHANGE,
                None,
                Some(on_event),
                pid,
                0,
                WINEVENT_OUTOFCONTEXT,
            );
            state.object_hook = (!hook.is_invalid()).then_some(hook);
        });
    }
}

unsafe extern "system" fn on_event(
    _hook: HWINEVENTHOOK,
    event: u32,
    window: HWND,
    object: i32,
    child: i32,
    _thread: u32,
    _time: u32,
) {
    if event == EVENT_SYSTEM_FOREGROUND {
        // SAFETY: called on the hook thread by its message loop.
        unsafe { follow(window) };
    }
    STATE.with(|state| {
        let state = state.borrow();
        let Some(state) = state.as_ref() else { return };
        let title = event == EVENT_OBJECT_NAMECHANGE
            && object == OBJID_WINDOW.0
            && u32::try_from(child).ok() == Some(CHILDID_SELF);
        let relevant = event == EVENT_SYSTEM_FOREGROUND
            || (window == state.foreground && (title || event == EVENT_OBJECT_VALUECHANGE));
        if relevant {
            state.scheduler.request_soon();
        }
    });
}
