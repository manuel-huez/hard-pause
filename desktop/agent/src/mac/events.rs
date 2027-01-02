//! Schedules a check when the front app, window, tab title or page load changes. It watches
//! only the front browser, so other apps cause no work. Events arrive on the main run loop.

use std::ffi::c_void;
use std::ptr::{self, NonNull};
use std::sync::{Arc, Mutex, PoisonError};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2_app_kit::{
    NSWorkspace, NSWorkspaceDidActivateApplicationNotification,
    NSWorkspaceDidLaunchApplicationNotification, NSWorkspaceDidTerminateApplicationNotification,
};
use objc2_application_services::{AXError, AXObserver, AXUIElement};
use objc2_core_foundation::{kCFRunLoopDefaultMode, CFRetained, CFRunLoop, CFString};
use objc2_foundation::{NSNotification, NSObjectProtocol};

use crate::schedule::Scheduler;
use crate::unix;

use super::apps;
use super::ax::{self, Element};

const NOTIFICATIONS: &[&str] = &[
    "AXFocusedWindowChanged",
    "AXMainWindowChanged",
    "AXTitleChanged",
    "AXLoadComplete",
];

type Token = Retained<ProtocolObject<dyn NSObjectProtocol>>;

struct Observed {
    pid: i32,
    observer: CFRetained<AXObserver>,
}

struct State {
    scheduler: Arc<Scheduler>,
    observed: Mutex<Option<Observed>>,
}

// SAFETY: AXObserver is only created, used and released under the lock.
unsafe impl Send for State {}
// SAFETY: see above.
unsafe impl Sync for State {}

pub(crate) struct Events {
    state: Arc<State>,
    tokens: Vec<Token>,
}

// SAFETY: the notification center accepts removal of its tokens from any thread.
unsafe impl Send for Events {}

unsafe extern "C-unwind" fn changed(
    _: NonNull<AXObserver>,
    _: NonNull<AXUIElement>,
    _: NonNull<CFString>,
    scheduler: *mut c_void,
) {
    // SAFETY: the context is the scheduler, which outlives the observer.
    unsafe { &*scheduler.cast::<Scheduler>() }.request_soon();
}

impl State {
    fn front_changed(&self) {
        let pid = apps::front()
            .and_then(|app| apps::browser(&app))
            .map(|front| unix::pid(&front.process));
        let mut observed = self.observed.lock().unwrap_or_else(PoisonError::into_inner);
        if observed.as_ref().map(|observed| observed.pid) != pid {
            if let Some(old) = observed.take() {
                stop(&old.observer);
            }
            *observed = pid.and_then(|pid| self.observe(pid));
        }
        drop(observed);
        self.scheduler.request_soon();
    }

    fn observe(&self, pid: i32) -> Option<Observed> {
        if !ax::trusted() {
            return None;
        }
        let mut observer: *mut AXObserver = ptr::null_mut();
        // SAFETY: the callback matches the type, the out pointer is valid, and the scheduler
        // pointer stays valid while `State` lives; `Drop` removes the observer first.
        unsafe {
            if AXObserver::create(pid, Some(changed), NonNull::from(&mut observer))
                != AXError::Success
            {
                return None;
            }
            let observer = CFRetained::from_raw(NonNull::new(observer)?);
            let application = Element::application(pid);
            let context = Arc::as_ptr(&self.scheduler).cast_mut().cast();
            for name in NOTIFICATIONS {
                observer.add_notification(application.raw(), &CFString::from_str(name), context);
            }
            CFRunLoop::main()?.add_source(Some(&observer.run_loop_source()), kCFRunLoopDefaultMode);
            Some(Observed { pid, observer })
        }
    }
}

fn stop(observer: &AXObserver) {
    // SAFETY: the source belongs to this observer.
    unsafe {
        if let Some(main) = CFRunLoop::main() {
            main.remove_source(Some(&observer.run_loop_source()), kCFRunLoopDefaultMode);
        }
    }
}

impl Events {
    pub(crate) fn start(scheduler: Arc<Scheduler>) -> Self {
        let state = Arc::new(State {
            scheduler,
            observed: Mutex::new(None),
        });
        let center = NSWorkspace::sharedWorkspace().notificationCenter();
        // SAFETY: the names are constants, and the block owns what it uses.
        let tokens = unsafe {
            [
                NSWorkspaceDidActivateApplicationNotification,
                NSWorkspaceDidLaunchApplicationNotification,
                NSWorkspaceDidTerminateApplicationNotification,
            ]
            .map(|name| {
                let state = Arc::clone(&state);
                let block = RcBlock::new(move |_: NonNull<NSNotification>| state.front_changed());
                center.addObserverForName_object_queue_usingBlock(Some(name), None, None, &block)
            })
        };
        state.front_changed();
        Self {
            state,
            tokens: tokens.into(),
        }
    }
}

impl Drop for Events {
    fn drop(&mut self) {
        let center = NSWorkspace::sharedWorkspace().notificationCenter();
        for token in &self.tokens {
            let token: &AnyObject = (**token).as_ref();
            // SAFETY: the token came from this center.
            unsafe { center.removeObserver(token) };
        }
        let observed = self
            .state
            .observed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(observed) = observed {
            stop(&observed.observer);
        }
    }
}
