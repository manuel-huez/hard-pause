//! The running service: one lock around the protected engine and the protection that its
//! strictest plans need (Screen Time on Mac, nothing on Windows).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use hard_pause_desktop::names::control;
use hard_pause_desktop::release;
use hard_pause_desktop::update::InstallationStatus;
use hard_pause_engine::browser::rules_from;
use hard_pause_engine::ipc::{self, ProtectedRequest, Reply, Request, SERVICE_VERSION};
use hard_pause_engine::store::{
    require_safe_uninstall, ProtectedFile, SecretItem, StateStore, MAXIMUM_FILE_BYTES,
};
use hard_pause_engine::sync::{SyncReply, SyncRequest};
use hard_pause_engine::{CompositeEnforcer, Engine, EngineConfig, Error, Snapshot};
use hard_pause_sync::node::{Exchange, Node, NodeConfig};
use hard_pause_sync::time::Roughtime;

use crate::recovery::Captured;
use crate::storage::{self, DataFiles};
use crate::system::{
    self, files, log, AddressFilter, HostsFile, Protection, RulesChanged, Secrets, SystemClock,
};
use crate::update_check;
use crate::wake::Wake;

pub type ProtectedEngine = Engine<
    StateStore<Secrets, DataFiles>,
    CompositeEnforcer<HostsFile, AddressFilter>,
    SystemClock,
    RulesChanged,
>;

/// How often an unreadable state is loaded again, like launchd restarting the Mac service.
const RELOAD_INTERVAL: Duration = Duration::from_secs(5);

struct Core {
    /// `Err` holds why the protected state cannot be read. Existing OS rules stay.
    engine: Result<ProtectedEngine, String>,
    protection: Protection,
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
    sync: Option<Node>,
}

/// The largest saved device list.
const MAXIMUM_SYNC_BYTES: usize = 256 * 1024;

fn start_sync(data_dir: &Path) -> Option<Node> {
    let saved = files::read_protected(&system::sync_path(data_dir), MAXIMUM_SYNC_BYTES);
    let node = saved.map_err(|error| error.to_string()).and_then(|saved| {
        let config = NodeConfig {
            name: system::device_name(),
            platform: system::PLATFORM.to_owned(),
            version: release::VERSION.to_owned(),
            saved,
            discovery: true,
            log: Box::new(log),
        };
        Node::start(config, Roughtime)
    });
    node.map_err(|error| log(&format!("device sync is off: {error}")))
        .ok()
}

impl Runtime {
    /// Loads both states. Call `system::prepare_storage` first. An unreadable protected state
    /// does not stop the service; see [`Self::tick`].
    pub fn start(
        data_dir: PathBuf,
        hosts_path: PathBuf,
        keeper: Arc<Wake>,
    ) -> Result<Arc<Self>, Error> {
        let rules_dirty = Arc::new(AtomicBool::new(false));
        let sync = start_sync(&data_dir);
        let notifier = RulesChanged::create(keeper, rules_dirty.clone());
        let mut runtime = Self {
            core: Mutex::new(Core {
                engine: Err(String::new()),
                protection: Protection::new(&data_dir),
                last_load: Instant::now(),
                update_in_progress: false,
                removed: false,
            }),
            data_dir,
            hosts_path,
            rules_dirty,
            notifier,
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
            StateStore::new(
                system::state_secrets(),
                DataFiles::new(self.data_dir.clone()),
            ),
            CompositeEnforcer {
                hosts: HostsFile::new(self.hosts_path.clone()),
                addresses: AddressFilter::new(&self.data_dir),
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
        self.core.lock().unwrap_or_else(|poisoned| {
            log("a panic interrupted an earlier operation; the service continues");
            self.core.clear_poison();
            poisoned.into_inner()
        })
    }

    /// Runs `work` under the one lock, then tells the protection about rule changes.
    fn with_core<T>(&self, work: impl FnOnce(&mut Core) -> T) -> T {
        let mut core = self.lock();
        let result = work(&mut core);
        let core = &mut *core;
        // While the state is unreadable, the change waits for the next readable state.
        if let Ok(engine) = &mut core.engine {
            if self.rules_dirty.swap(false, Ordering::AcqRel) {
                let snapshot = engine.list();
                core.protection.rules_changed(&snapshot);
            }
        }
        result
    }

    fn perform(&self, request: &ProtectedRequest) -> Reply {
        self.with_core(|core| {
            let engine = match &mut core.engine {
                Ok(engine) => engine,
                Err(detail) => return Reply::failure(&Error::UnreadableState(detail.clone())),
            };
            let changes = !matches!(request, ProtectedRequest::List);
            if changes && (core.update_in_progress || core.removed) {
                return Reply::failure(&Error::UpdateInProgress);
            }
            if let Some(refusal) = core.protection.refuses(request) {
                return refusal;
            }
            let lockdown_allowed = core.protection.is_active_for_lockdown();
            Reply::from_result(engine.perform(request, lockdown_allowed))
        })
    }

    fn protect(&self, request: &Request) -> Vec<u8> {
        self.with_core(|core| {
            let engine = match &mut core.engine {
                Ok(engine) => engine,
                Err(detail) => {
                    return Reply::failure(&Error::UnreadableState(detail.clone()))
                        .encode_for_wire()
                }
            };
            if !system::only_reads(request) && (core.update_in_progress || core.removed) {
                return Reply::failure(&Error::UpdateInProgress).encode_for_wire();
            }
            let snapshot = engine.list();
            core.protection.handle(request, &snapshot)
        })
    }

    /// Runs one request from an approved client and encodes the reply.
    pub fn handle(&self, request: &Request) -> Vec<u8> {
        match request {
            Request::Protected(request) => self.perform(request).encode_for_wire(),
            Request::Sync(request) => ipc::encode(&self.sync(request)).unwrap_or_default(),
            _ => self.protect(request),
        }
    }

    pub fn snapshot(&self) -> Result<Snapshot, Error> {
        self.with_core(|core| match &mut core.engine {
            Ok(engine) => Ok(engine.list()),
            Err(detail) => Err(Error::UnreadableState(detail.clone())),
        })
    }

    /// True while any block that is not inactive or on a break has rules.
    pub fn browser_rules_apply(&self) -> bool {
        self.snapshot()
            .is_ok_and(|snapshot| !rules_from(&snapshot).is_empty())
    }

    /// Every second: protected time, enforcement retries and Screen Time. While the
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
                // plan may start while Screen Time protection is being released.
                if !core.update_in_progress && core.protection.allows_sync() {
                    self.synchronize(engine, &mut core.protection);
                }
                let snapshot = engine.list();
                core.protection.tick(&snapshot);
            }
        });
    }

    /// One step of the tick that runs every second, so no caller can react to a failure.
    /// Each part runs even when an earlier one failed. A failure is logged; the exchange and
    /// the save are tried again on the next tick, and a signed-time credit waits for the next
    /// time sample.
    fn synchronize(&self, engine: &mut ProtectedEngine, protection: &mut Protection) {
        let Some(node) = &self.sync else { return };
        let mut result = Exchange::default();
        let committed = engine.synchronize(|state, reading| {
            result = node.exchange(state, reading, protection.is_waiting());
            result.state.take()
        });
        if let Err(error) = committed {
            log(&format!("synced changes were not saved: {error}"));
        }
        if let Some(sample) = &result.sample {
            if let Err(error) = protection.credit(sample) {
                log(&format!("signed time was not credited: {error}"));
            }
        }
        if let Some(save) = &result.save {
            match files::write_atomic(&system::sync_path(&self.data_dir), save) {
                Ok(()) => node.saved(),
                Err(error) => log(&format!("paired devices were not saved: {error}")),
            }
        }
    }

    fn sync(&self, request: &SyncRequest) -> SyncReply {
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
    /// while it still runs. Blocks may be active: the saved state, hosts entries and IP
    /// filters persist while the installer replaces the service. A protection problem does
    /// not refuse the update, because the update can be its fix. Screen Time must not be in
    /// the middle of a setup or a release.
    pub fn begin_update(&self) -> Result<(), Error> {
        self.with_core(|core| {
            if core.update_in_progress || core.removed {
                return Err(Error::UpdateInProgress);
            }
            core.protection.require_safe_update()?;
            core.update_in_progress = true;
            Ok(())
        })
    }

    /// True while the state is readable and its rules are in force.
    #[cfg(target_os = "macos")]
    pub fn is_healthy(&self) -> bool {
        self.with_core(|core| {
            core.protection.is_readable()
                && core
                    .engine
                    .as_mut()
                    .is_ok_and(|engine| engine.list().protection.is_enforcing)
        })
    }

    pub fn end_update(&self) {
        self.lock().update_in_progress = false;
    }

    /// Uninstall control: only when every block and Screen Time protection are inactive.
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
                && core.protection.require_safe_removal().is_ok()
                && !core.update_in_progress;
            if !safe {
                return Err(control::BLOCKED_BY_ACTIVE_PROTECTION);
            }
            core.removed = true;
            let result = engine
                .enforcer_mut()
                .remove_owned_rules()
                .and_then(|()| system::remove_system_rules())
                .and_then(|()| storage::remove_data_dir(&self.data_dir))
                .and_then(|()| Secrets::delete_all())
                .map_err(|error| error.to_string())
                .and_then(|()| system::delete_own_service());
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
            if let Some(value) = Secrets::read_classified(item.name())?.transpose() {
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
        Secrets::delete(SecretItem::Anchor.name())?;
        Secrets::delete(SecretItem::CommittedMarker.name())?;
        CompositeEnforcer {
            hosts: HostsFile::new(self.hosts_path.clone()),
            addresses: AddressFilter::new(&self.data_dir),
        }
        .remove_owned_rules()
    }
}

fn poisoned<T>(_: std::sync::PoisonError<T>) -> Error {
    Error::StateWriteFailed("the service lock failed".to_owned())
}
