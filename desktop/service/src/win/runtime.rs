//! The running service: one lock around the protected engine and browser protection.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use hard_pause_desktop::names::control;
use hard_pause_desktop::release;
use hard_pause_desktop::update::InstallationStatus;
use hard_pause_engine::browser::rules_from;
use hard_pause_engine::browser_protection::SealedBrowserProtectionStore;
use hard_pause_engine::ipc::{
    BrowserProcessRequest, BrowserProtectionRequest, ProtectedRequest, Reply, SERVICE_VERSION,
};
use hard_pause_engine::store::{
    require_safe_uninstall, ProtectedFile, SecretItem, StateStore, MAXIMUM_FILE_BYTES,
};
use hard_pause_engine::sync::{SyncReply, SyncRequest};
use hard_pause_engine::{CompositeEnforcer, Engine, EngineConfig, Error, Snapshot};
use hard_pause_policies::BrowserProtection;
use hard_pause_sync::node::{Exchange, Node, NodeConfig};
use hard_pause_sync::time::Roughtime;

use super::clock::SystemClock;
use super::files::{
    self, DataFiles, PolicyStateFile, BACKUPS_DIR, DATA_DIR_SDDL, PRIVATE_DIR_SDDL, SYNC_DIR,
    SYNC_FILE, UPDATES_DIR,
};
use super::hosts::HostsFile;
use super::secrets::RegistrySecrets;
use super::signal::{RulesChanged, Wake};
use super::wfp::{self, WfpRules};
use super::{firewall, log, process};
use crate::recovery::Captured;
use crate::update_check;

/// Creates the data folders with their ACLs and the secrets key.
pub fn prepare_storage(data_dir: &Path) -> Result<(), Error> {
    files::prepare_dir(data_dir, DATA_DIR_SDDL)?;
    files::prepare_dir(&data_dir.join(BACKUPS_DIR), DATA_DIR_SDDL)?;
    files::prepare_dir(&data_dir.join(UPDATES_DIR), PRIVATE_DIR_SDDL)?;
    files::prepare_dir(&data_dir.join(SYNC_DIR), PRIVATE_DIR_SDDL)?;
    RegistrySecrets::prepare()
}

pub type ProtectedEngine = Engine<
    StateStore<RegistrySecrets, DataFiles>,
    CompositeEnforcer<HostsFile, WfpRules>,
    SystemClock,
    RulesChanged,
>;
pub type Policies =
    BrowserProtection<SealedBrowserProtectionStore<RegistrySecrets, PolicyStateFile>, SystemClock>;

/// How often an unreadable state is loaded again, like launchd restarting the Mac service.
const RELOAD_INTERVAL: Duration = Duration::from_secs(5);

struct Core {
    /// `Err` holds why the protected state cannot be read. Existing OS rules stay.
    engine: Result<ProtectedEngine, String>,
    policies: Policies,
    last_load: Instant,
    update_in_progress: bool,
    /// Uninstall removed the rules; nothing may apply them again.
    removed: bool,
}

pub struct Runtime {
    core: Mutex<Core>,
    data_dir: PathBuf,
    hosts_path: PathBuf,
    rules_dirty: Arc<AtomicBool>,
    /// One event for every engine this service loads.
    notifier: RulesChanged,
    enrolled_sid: Option<String>,
    sync: Option<Node>,
}

/// The largest saved device list.
const MAXIMUM_SYNC_BYTES: usize = 256 * 1024;

fn start_sync(data_dir: &Path) -> Option<Node> {
    if let Err(error) = firewall::allow_local_network() {
        log(&format!("other devices may not reach this one: {error}"));
    }
    let saved = files::read_protected(&sync_path(data_dir), MAXIMUM_SYNC_BYTES);
    let node = saved.map_err(|error| error.to_string()).and_then(|saved| {
        let config = NodeConfig {
            name: std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows PC".to_owned()),
            platform: "windows".to_owned(),
            saved,
            discovery: true,
            log: Box::new(log),
        };
        Node::start(config, Roughtime)
    });
    node.map_err(|error| log(&format!("device sync is off: {error}")))
        .ok()
}

fn sync_path(data_dir: &Path) -> PathBuf {
    data_dir.join(SYNC_DIR).join(SYNC_FILE)
}

impl Runtime {
    /// Loads both states. Call [`prepare_storage`] first. An unreadable protected state
    /// does not stop the service; see [`Self::tick`].
    pub fn start(
        data_dir: PathBuf,
        hosts_path: PathBuf,
        keeper: Arc<Wake>,
        enrolled_sid: Option<String>,
    ) -> Result<Arc<Self>, Error> {
        let rules_dirty = Arc::new(AtomicBool::new(false));
        let sync = start_sync(&data_dir);
        let notifier = RulesChanged::create(keeper, rules_dirty.clone());
        let mut runtime = Self {
            core: Mutex::new(Core {
                engine: Err(String::new()),
                policies: BrowserProtection::new(
                    SealedBrowserProtectionStore::new(
                        RegistrySecrets,
                        PolicyStateFile::new(&data_dir),
                    ),
                    SystemClock,
                ),
                last_load: Instant::now(),
                update_in_progress: false,
                removed: false,
            }),
            data_dir,
            hosts_path,
            rules_dirty,
            notifier,
            enrolled_sid,
            sync,
        };
        let engine = runtime.load_engine();
        if let Err(error) = &engine {
            log(&format!("protected state unreadable: {error}"));
        }
        runtime.core.get_mut().map_err(poisoned)?.engine = engine;
        Ok(Arc::new(runtime))
    }

    /// Call only under the lock, so that two engines never exist at once.
    fn load_engine(&self) -> Result<ProtectedEngine, String> {
        Engine::new(
            StateStore::new(RegistrySecrets, DataFiles::new(self.data_dir.clone())),
            CompositeEnforcer {
                hosts: HostsFile::new(self.hosts_path.clone()),
                addresses: WfpRules::default(),
            },
            SystemClock,
            self.notifier.clone(),
            EngineConfig {
                release_version: Some(release::VERSION.to_owned()),
                release_build: Some(release::BUILD.to_owned()),
            },
        )
        .map_err(|error| error.to_string())
    }

    fn lock(&self) -> MutexGuard<'_, Core> {
        self.core
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Runs `work` under the one lock, then tells browser protection about rule changes.
    fn with_core<T>(&self, work: impl FnOnce(&mut Core) -> T) -> T {
        let mut core = self.lock();
        let result = work(&mut core);
        if self.rules_dirty.swap(false, Ordering::AcqRel) {
            let core = &mut *core;
            if let Ok(engine) = &mut core.engine {
                let snapshot = engine.list();
                core.policies.rules_changed(&snapshot);
            }
        }
        result
    }

    pub fn perform(&self, request: &ProtectedRequest) -> Reply {
        self.with_core(|core| {
            let engine = match &mut core.engine {
                Ok(engine) => engine,
                Err(detail) => return Reply::failure(&Error::UnreadableState(detail.clone())),
            };
            let changes = !matches!(request, ProtectedRequest::List);
            if changes && (core.update_in_progress || core.removed) {
                return Reply::failure(&Error::UpdateInProgress);
            }
            if matches!(request, ProtectedRequest::Activate(_)) && core.policies.blocks_activation()
            {
                return Reply::failure(&Error::ProtectionNotActive);
            }
            let lockdown_allowed = core.policies.is_active_for_lockdown();
            Reply::from_result(engine.perform(request, lockdown_allowed))
        })
    }

    pub fn browser_protection(&self, request: &BrowserProtectionRequest) -> Vec<u8> {
        self.with_core(|core| {
            let engine = match &mut core.engine {
                Ok(engine) => engine,
                Err(detail) => {
                    return Reply::failure(&Error::UnreadableState(detail.clone()))
                        .encode_for_wire()
                }
            };
            let changes = !matches!(request, BrowserProtectionRequest::Status);
            if changes && (core.update_in_progress || core.removed) {
                return Reply::failure(&Error::UpdateInProgress).encode_for_wire();
            }
            let snapshot = engine.list();
            core.policies.handle(request, &snapshot).encode_for_wire()
        })
    }

    /// Closes an unreadable browser for the agent, only while browser rules apply and
    /// only in the enrolled user's console session.
    pub fn close_unreadable_browser(&self, request: &BrowserProcessRequest) -> Reply {
        let snapshot = match self.snapshot() {
            Ok(snapshot) => snapshot,
            Err(error) => return Reply::failure(&error),
        };
        if rules_from(&snapshot).is_empty() {
            return Reply::failure(&Error::Invalid(
                "Browser rules are not active, so Hard Pause does not close browsers.".to_owned(),
            ));
        }
        let (Some(sid), Some(session)) = (
            self.enrolled_sid.as_deref(),
            self.enrolled_console_session(),
        ) else {
            return Reply::failure(&Error::Invalid(
                "The enrolled user is not signed in at the console.".to_owned(),
            ));
        };
        match process::close_browser(request, session, sid) {
            Ok(()) => Reply::success(snapshot),
            Err(error) => Reply::failure(&error),
        }
    }

    fn snapshot(&self) -> Result<Snapshot, Error> {
        self.with_core(|core| match &mut core.engine {
            Ok(engine) => Ok(engine.list()),
            Err(detail) => Err(Error::UnreadableState(detail.clone())),
        })
    }

    pub fn enrolled_sid(&self) -> Option<&str> {
        self.enrolled_sid.as_deref()
    }

    /// The console session when the enrolled user is signed in there.
    pub fn enrolled_console_session(&self) -> Option<u32> {
        let sid = self.enrolled_sid.as_deref()?;
        let (session, token) = process::console_user()?;
        use std::os::windows::io::AsRawHandle;
        let user =
            process::token_user_sid(windows::Win32::Foundation::HANDLE(token.as_raw_handle()))?;
        user.eq_ignore_ascii_case(sid).then_some(session)
    }

    /// True while any block that is not inactive or on a break has rules.
    pub fn browser_rules_apply(&self) -> bool {
        self.snapshot()
            .is_ok_and(|snapshot| !rules_from(&snapshot).is_empty())
    }

    /// Every second: protected time, enforcement retries and browser policies. While the
    /// state is unreadable, it is loaded again every 5 seconds.
    pub fn tick(&self) {
        self.with_core(|core| {
            if core.removed {
                return;
            }
            if core.engine.is_err() && core.last_load.elapsed() >= RELOAD_INTERVAL {
                core.engine = self.load_engine();
                core.last_load = Instant::now();
            }
            if let Ok(engine) = &mut core.engine {
                engine.tick();
                // Rules must not change while the installer replaces the service, and no
                // plan may start while browser protection is being released.
                if !core.update_in_progress && !core.policies.blocks_activation() {
                    self.synchronize(engine, &mut core.policies);
                }
                let snapshot = engine.list();
                core.policies.tick(&snapshot);
            }
        });
    }

    /// Shares the state with paired devices, and takes their changes and signed time.
    fn synchronize(&self, engine: &mut ProtectedEngine, policies: &mut Policies) {
        let Some(node) = &self.sync else { return };
        let mut result = Exchange::default();
        let committed = engine.synchronize(|state, reading| {
            result = node.exchange(state, reading, policies.engine().is_waiting());
            result.state.take()
        });
        if let Err(error) = committed {
            log(&format!("synced changes were not saved: {error}"));
        }
        if let Some(sample) = &result.sample {
            policies.engine_mut().credit(sample);
        }
        if let Some(save) = &result.save {
            match files::write_atomic(&sync_path(&self.data_dir), save) {
                Ok(()) => node.saved(),
                Err(error) => log(&format!("paired devices were not saved: {error}")),
            }
        }
    }

    pub fn sync(&self, request: &SyncRequest) -> SyncReply {
        match &self.sync {
            Some(node) => node.reply(request),
            None => SyncReply::failure("Sync is not available on this device."),
        }
    }

    pub fn repair_hosts(&self) {
        self.with_core(|core| {
            if let (Ok(engine), false) = (&mut core.engine, core.removed) {
                engine.repair_hosts();
            }
        });
    }

    pub fn installation_status(&self) -> InstallationStatus {
        InstallationStatus {
            service_version: SERVICE_VERSION.to_owned(),
            release_version: release::VERSION.to_owned(),
            updates_enabled: update_check::PUBLIC_KEY.is_some(),
            update_in_progress: self.lock().update_in_progress,
        }
    }

    /// Holds the in-memory update gate until the installer stops this service, or ends
    /// while it still runs. The service must be healthy, but blocks may be active: hosts
    /// entries and IP filters persist while the installer replaces the service. Browser
    /// protection must be inactive.
    pub fn begin_update(&self) -> Result<(), Error> {
        self.with_core(|core| {
            let engine = core
                .engine
                .as_mut()
                .map_err(|detail| Error::UnreadableState(detail.clone()))?;
            if core.update_in_progress || core.removed {
                return Err(Error::UpdateInProgress);
            }
            let snapshot = engine.list();
            let healthy = snapshot.protection.is_enforcing
                && snapshot.protection.last_applied_at.is_some()
                && snapshot.protection.issues.is_empty();
            if !healthy {
                return Err(Error::UpdateUnavailable);
            }
            core.policies.require_safe_maintenance()?;
            core.update_in_progress = true;
            Ok(())
        })
    }

    pub fn end_update(&self) {
        self.lock().update_in_progress = false;
    }

    /// Uninstall control: only when every block and browser protection are inactive.
    /// Removes the hosts section, the IP filters and their provider, the data folder and
    /// the secrets, like the Mac uninstall removes its support folder, and marks the
    /// service for deletion. Returns a control result code on failure.
    pub fn uninstall(&self) -> Result<(), u32> {
        self.with_core(|core| {
            let engine = core
                .engine
                .as_mut()
                .map_err(|_| control::STATE_UNREADABLE)?;
            engine.list();
            let safe = require_safe_uninstall(engine.state()).is_ok()
                && core.policies.require_safe_maintenance().is_ok()
                && !core.update_in_progress;
            if !safe {
                return Err(control::BLOCKED_BY_ACTIVE_PROTECTION);
            }
            core.removed = true;
            let result = engine
                .enforcer_mut()
                .remove_owned_rules()
                .and_then(|()| wfp::remove_provider())
                .and_then(|()| firewall::remove())
                .and_then(|()| files::remove_data_dir(&self.data_dir))
                .and_then(|()| RegistrySecrets::delete_all())
                .map_err(|error| error.to_string())
                .and_then(|()| super::admin::delete_own_service());
            result.map_err(|error| {
                log(&format!("uninstall cleanup failed: {error}"));
                core.removed = false;
                control::CLEANUP_FAILED
            })
        })
    }

    /// Explicit administrator recovery, only while the protected state is damaged.
    /// Moves the state files into `backups` as `recovered-*`, forgets the anchor,
    /// removes the hosts section and IP filters, and starts again with an empty state.
    /// The master key stays, so the backups can still be decrypted.
    ///
    /// Refused when the state loads now (`STATE_READABLE`), or when a file or secret
    /// cannot be read (`STATE_ACCESS_FAILED`): an unreadable input is not proof that
    /// the state is damaged, nor that a block has ended.
    pub fn recover(&self) -> Result<(), u32> {
        let mut core = self.lock();
        if core.engine.is_ok() || core.removed {
            return Err(control::STATE_READABLE);
        }
        core.last_load = Instant::now();
        core.engine = self.load_engine();
        if core.engine.is_ok() {
            return Err(control::STATE_READABLE);
        }
        let damaged = match self.capture() {
            Ok(captured) => captured.fails_to_load(),
            Err(error) => {
                log(&format!("recovery refused: {error}"));
                return Err(control::STATE_ACCESS_FAILED);
            }
        };
        if !damaged {
            log("recovery refused: a fresh read of the state loads; the failure was I/O");
            return Err(control::STATE_ACCESS_FAILED);
        }
        if let Err(error) = self.reset_unreadable_state() {
            log(&format!("recovery failed: {error}"));
            return Err(control::CLEANUP_FAILED);
        }
        core.engine = self.load_engine();
        core.last_load = Instant::now();
        core.engine.as_ref().map(drop).map_err(|error| {
            log(&format!("recovery could not start a new state: {error}"));
            control::CLEANUP_FAILED
        })
    }

    /// Reads every input of the protected state once. `Err` when one cannot be read.
    fn capture(&self) -> Result<Captured, String> {
        let data_files = DataFiles::new(self.data_dir.clone());
        let mut captured = Captured::default();
        for file in [ProtectedFile::Primary, ProtectedFile::Pending] {
            if let Some(data) = files::read_raw(&data_files.path(file), MAXIMUM_FILE_BYTES)? {
                captured.files.insert(file, data);
            }
        }
        for item in [
            SecretItem::MasterKey,
            SecretItem::CommittedMarker,
            SecretItem::Anchor,
        ] {
            if let Some(value) = RegistrySecrets::read_classified(item.name())?.transpose() {
                captured.secrets.insert(item, value);
            }
        }
        Ok(captured)
    }

    fn reset_unreadable_state(&self) -> Result<(), Error> {
        let files = DataFiles::new(self.data_dir.clone());
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_millis())
            .unwrap_or(0);
        for file in [ProtectedFile::Primary, ProtectedFile::Pending] {
            let path = files.path(file);
            if path.exists() {
                let name = path
                    .file_name()
                    .map(Path::new)
                    .unwrap_or(Path::new("state"));
                let target = files
                    .backups_dir()
                    .join(format!("recovered-{stamp}-{}", name.display()));
                std::fs::rename(&path, &target)
                    .map_err(|error| Error::StateWriteFailed(error.to_string()))?;
            }
        }
        RegistrySecrets::delete(SecretItem::Anchor.name())?;
        RegistrySecrets::delete(SecretItem::CommittedMarker.name())?;
        CompositeEnforcer {
            hosts: HostsFile::new(self.hosts_path.clone()),
            addresses: WfpRules::default(),
        }
        .remove_owned_rules()
    }
}

fn poisoned<T>(_: std::sync::PoisonError<T>) -> Error {
    Error::StateWriteFailed("the service lock failed".to_owned())
}
