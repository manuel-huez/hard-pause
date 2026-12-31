use std::cell::RefCell;
use std::rc::Rc;

use hard_pause_engine::{
    AppleDate, Clock, ClockReading, Draft, EffectiveRestrictions, Enforcer, Error, Notifier,
    ProtectionIssue, ProtectionMode, Rules, State, StateStorage,
};

pub fn reading(elapsed: f64) -> ClockReading {
    reading_on(elapsed, elapsed, "boot-a")
}

pub fn reading_on(elapsed: f64, continuous: f64, boot: &str) -> ClockReading {
    ClockReading {
        wall_time: AppleDate(1_000.0 + elapsed),
        continuous_time: continuous,
        boot_identifier: Some(boot.to_owned()),
    }
}

pub fn domains(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| value.to_string()).collect()
}

pub fn rules(values: &[&str]) -> Rules {
    Rules::normalized(domains(values), Vec::new(), false, Vec::new(), false)
}

/// Focus: example.com, soft lock, break delay 60, full unlock 180, break 60.
pub fn draft() -> Draft {
    Draft {
        name: "Focus".to_owned(),
        rules: rules(&["example.com"]),
        protection_mode: ProtectionMode::SoftLock,
        break_delay: 60.0,
        full_unlock_delay: 180.0,
        break_duration: 60.0,
        elapsed_duration: None,
    }
}

pub fn named(name: &str, domains: &[&str]) -> Draft {
    Draft {
        name: name.to_owned(),
        rules: rules(domains),
        ..draft()
    }
}

pub type Events = Rc<RefCell<Vec<String>>>;

#[derive(Default)]
pub struct StoreInner {
    pub persisted: State,
    pub pending: Option<State>,
    pub main_save_failures: usize,
    pub pending_save_failures: usize,
    pub clear_failures: usize,
    pub main_save_count: usize,
}

/// A store with injected failures. Clones share contents.
#[derive(Clone, Default)]
pub struct FakeStore {
    pub inner: Rc<RefCell<StoreInner>>,
    pub events: Events,
}

impl FakeStore {
    pub fn with(state: State, events: &Events) -> Self {
        let store = Self {
            inner: Rc::default(),
            events: events.clone(),
        };
        store.inner.borrow_mut().persisted = state;
        store
    }

    pub fn persisted(&self) -> State {
        self.inner.borrow().persisted.clone()
    }

    pub fn pending(&self) -> Option<State> {
        self.inner.borrow().pending.clone()
    }
}

fn take_failure(count: &mut usize, message: &str) -> Result<(), Error> {
    if *count > 0 {
        *count -= 1;
        return Err(Error::StateWriteFailed(message.to_owned()));
    }
    Ok(())
}

impl StateStorage for FakeStore {
    fn load(&mut self) -> Result<State, Error> {
        let inner = self.inner.borrow();
        Ok(inner
            .pending
            .clone()
            .unwrap_or_else(|| inner.persisted.clone()))
    }

    fn save(&mut self, state: &State) -> Result<(), Error> {
        self.events.borrow_mut().push("save-main".to_owned());
        let mut inner = self.inner.borrow_mut();
        inner.main_save_count += 1;
        take_failure(&mut inner.main_save_failures, "injected main save failure")?;
        inner.persisted = state.clone();
        Ok(())
    }

    fn save_pending(&mut self, state: &State) -> Result<(), Error> {
        self.events.borrow_mut().push("save-pending".to_owned());
        let mut inner = self.inner.borrow_mut();
        take_failure(
            &mut inner.pending_save_failures,
            "injected pending save failure",
        )?;
        inner.pending = Some(state.clone());
        Ok(())
    }

    fn clear_pending(&mut self) -> Result<(), Error> {
        self.events.borrow_mut().push("clear-pending".to_owned());
        let mut inner = self.inner.borrow_mut();
        take_failure(&mut inner.clear_failures, "injected pending clear failure")?;
        inner.pending = None;
        Ok(())
    }
}

#[derive(Default)]
pub struct EnforcerInner {
    pub applied: Vec<EffectiveRestrictions>,
    pub hosts_repairs: Vec<EffectiveRestrictions>,
    pub apply_failures: usize,
    pub issues: Vec<ProtectionIssue>,
}

#[derive(Clone, Default)]
pub struct FakeEnforcer {
    pub inner: Rc<RefCell<EnforcerInner>>,
    pub events: Events,
}

impl FakeEnforcer {
    pub fn with(events: &Events) -> Self {
        Self {
            inner: Rc::default(),
            events: events.clone(),
        }
    }

    pub fn applied_domains(&self) -> Vec<Vec<String>> {
        self.inner
            .borrow()
            .applied
            .iter()
            .map(|value| value.blocked_domains.clone())
            .collect()
    }

    pub fn clear(&self) {
        self.inner.borrow_mut().applied.clear();
    }
}

impl Enforcer for FakeEnforcer {
    fn apply(
        &mut self,
        restrictions: &EffectiveRestrictions,
    ) -> Result<Vec<ProtectionIssue>, Error> {
        self.events
            .borrow_mut()
            .push(format!("apply:{}", restrictions.blocked_domains.join(",")));
        let mut inner = self.inner.borrow_mut();
        if inner.apply_failures > 0 {
            inner.apply_failures -= 1;
            return Err(Error::EnforcementFailed(
                "injected apply failure".to_owned(),
            ));
        }
        inner.applied.push(restrictions.clone());
        Ok(inner.issues.clone())
    }

    fn repair_hosts(&mut self, restrictions: &EffectiveRestrictions) -> Result<(), Error> {
        self.inner
            .borrow_mut()
            .hosts_repairs
            .push(restrictions.clone());
        Ok(())
    }
}

#[derive(Clone)]
pub struct FakeClock(pub Rc<RefCell<ClockReading>>);

impl FakeClock {
    pub fn at(elapsed: f64) -> Self {
        Self(Rc::new(RefCell::new(reading(elapsed))))
    }

    pub fn set(&self, elapsed: f64) {
        *self.0.borrow_mut() = reading(elapsed);
    }
}

impl Clock for FakeClock {
    fn read(&self) -> ClockReading {
        self.0.borrow().clone()
    }
}

#[derive(Clone, Default)]
pub struct CountingNotifier(pub Rc<RefCell<usize>>);

impl CountingNotifier {
    pub fn count(&self) -> usize {
        *self.0.borrow()
    }
}

impl Notifier for CountingNotifier {
    fn rules_changed(&self) {
        *self.0.borrow_mut() += 1;
    }
}
