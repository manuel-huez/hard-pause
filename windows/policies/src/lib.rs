//! Browser protection policies on Windows: the registry adapter, the policy-key
//! watcher and [`BrowserProtection`], which the service owns.
//!
//! All decisions live in `hard_pause_engine::browser_protection`. This crate only
//! reads and writes `HKEY_LOCAL_MACHINE` and reports policy-key changes. Other
//! systems build it with the in-memory registry so its tests run everywhere.

use hard_pause_engine::browser_protection::{
    BrowserProtectionEngine, BrowserProtectionReply, BrowserProtectionStorage, PolicyRegistry,
};
use hard_pause_engine::ipc::BrowserProtectionRequest;
use hard_pause_engine::{Clock, Error, Snapshot};

pub use hard_pause_engine::browser_protection;

#[cfg(windows)]
mod registry;
mod watcher;

/// Off Windows there is no machine policy registry; this keeps the crate testable.
#[cfg(not(windows))]
pub use hard_pause_engine::browser_protection::MemoryRegistry as SystemRegistry;
#[cfg(windows)]
pub use registry::WindowsRegistry as SystemRegistry;
pub use watcher::PolicyWatcher;

/// Browser protection as the service uses it. Call [`Self::tick`] every second
/// with the current protected snapshot; drift is repaired on the next tick.
pub struct BrowserProtection<S, C, R = SystemRegistry> {
    engine: BrowserProtectionEngine<S, C, R>,
    watcher: PolicyWatcher,
}

impl<S: BrowserProtectionStorage, C: Clock> BrowserProtection<S, C, SystemRegistry> {
    /// Loads the state, puts owned policies back and starts watching the policy keys.
    #[allow(
        clippy::default_constructed_unit_structs,
        reason = "the system registry is a unit struct only on Windows"
    )]
    pub fn new(store: S, clock: C) -> Self {
        Self::with_registry(store, clock, SystemRegistry::default())
    }
}

impl<S: BrowserProtectionStorage, C: Clock, R: PolicyRegistry> BrowserProtection<S, C, R> {
    pub fn with_registry(store: S, clock: C, registry: R) -> Self {
        let watcher = PolicyWatcher::start();
        let mut engine = BrowserProtectionEngine::new(store, clock, registry);
        engine.record_watch_issue(watcher.error().as_deref());
        Self { engine, watcher }
    }

    /// Runs one IPC operation. `snapshot` is the protected engine's current list.
    pub fn handle(
        &mut self,
        request: &BrowserProtectionRequest,
        snapshot: &Snapshot,
    ) -> BrowserProtectionReply {
        self.engine.handle(request, snapshot)
    }

    pub fn tick(&mut self, snapshot: &Snapshot) {
        if self.watcher.take_change() {
            self.engine.policies_changed();
        }
        self.engine
            .record_watch_issue(self.watcher.error().as_deref());
        self.engine.tick(snapshot);
    }

    /// Resynchronizes the website lists after a rule change.
    pub fn rules_changed(&mut self, snapshot: &Snapshot) {
        self.engine.rules_changed(snapshot);
    }

    /// A Hard Pause (lockdown) plan may start only while this is true.
    pub fn is_active_for_lockdown(&self) -> bool {
        self.engine.is_active_for_lockdown()
    }

    /// While true, refuse every plan activation with `Error::ProtectionNotActive`.
    pub fn blocks_activation(&self) -> bool {
        self.engine.blocks_activation()
    }

    /// Refuses service update and uninstall until protection is inactive.
    pub fn require_safe_maintenance(&self) -> Result<(), Error> {
        self.engine.require_safe_maintenance()
    }

    pub fn engine(&self) -> &BrowserProtectionEngine<S, C, R> {
        &self.engine
    }

    pub fn engine_mut(&mut self) -> &mut BrowserProtectionEngine<S, C, R> {
        &mut self.engine
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use hard_pause_engine::browser_protection::{
        BrowserProtectionError, BrowserProtectionState, MemoryRegistry, PolicyValue, PublicPhase,
        SetupRequest,
    };
    use hard_pause_engine::{AppleDate, ClockReading, EffectiveRestrictions, ProtectionStatus};

    use super::*;

    const CHROME: &str = r"SOFTWARE\Policies\Google\Chrome";

    struct FixedClock;

    impl Clock for FixedClock {
        fn read(&self) -> ClockReading {
            ClockReading {
                wall_time: AppleDate(0.0),
                continuous_time: 0.0,
                boot_identifier: Some("boot".to_owned()),
            }
        }
    }

    #[derive(Clone, Default)]
    struct Store(Rc<RefCell<BrowserProtectionState>>);

    impl BrowserProtectionStorage for Store {
        fn load(&mut self) -> Result<BrowserProtectionState, BrowserProtectionError> {
            Ok(self.0.borrow().clone())
        }

        fn save(&mut self, state: &BrowserProtectionState) -> Result<(), BrowserProtectionError> {
            *self.0.borrow_mut() = state.clone();
            Ok(())
        }
    }

    fn snapshot() -> Snapshot {
        Snapshot {
            generated_at: None,
            blocks: Vec::new(),
            effective_restrictions: EffectiveRestrictions::default(),
            protection: ProtectionStatus::new("18", true, Some(AppleDate(1.0)), &[], None, None),
        }
    }

    #[test]
    fn watcher_signal_repairs_drift_on_the_next_tick() {
        let mut protection = BrowserProtection::with_registry(
            Store::default(),
            FixedClock,
            MemoryRegistry::default(),
        );
        let setup = BrowserProtectionRequest::BeginSetup(SetupRequest {
            replace_foreign: false,
            safe_search: true,
            full_unlock_delay: 0.0,
        });
        let reply = protection.handle(&setup, &snapshot());
        assert_eq!(reply.browser_protection.unwrap().phase, PublicPhase::Active);
        assert!(protection.is_active_for_lockdown());
        assert!(protection.require_safe_maintenance().is_err());

        protection.engine_mut().registry_mut().set(
            CHROME,
            "ForceGoogleSafeSearch",
            PolicyValue::Dword(0),
        );
        protection.watcher.signal();
        protection.tick(&snapshot());
        assert_eq!(
            protection
                .engine()
                .registry()
                .get(CHROME, "ForceGoogleSafeSearch"),
            Some(&PolicyValue::Dword(1))
        );
    }
}
