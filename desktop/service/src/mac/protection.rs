//! What Hard Pause plans need on Mac: the Screen Time code.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use hard_pause_core::policy::exact_domain;
use hard_pause_desktop::names::RULES_CHANGED_NOTIFICATION;
use hard_pause_desktop::notify;
use hard_pause_engine::ipc::{ErrorPayload, ProtectedRequest, Reply, Request};
use hard_pause_engine::screen_time::{
    ScreenTimeEngine, ScreenTimeError, ScreenTimeReply, SealedScreenTimeStore, StoredPhase,
    WebFilter, STATE_FILE_NAME,
};
use hard_pause_engine::signed_time::SignedSample;
use hard_pause_engine::store::StateFile;
use hard_pause_engine::{Error, Snapshot};
use plist::{Dictionary, Value};

use super::clock::SystemClock;
use super::files::{read_protected, write_atomic, FileWatch};
use super::keychain::{Secrets, Vault};
use super::{enrollment, log};

/// The sealed Screen Time state file, with the same checks as the protected state.
pub struct SealedFile {
    path: PathBuf,
}

impl SealedFile {
    fn new(path: PathBuf) -> Self {
        Self { path }
    }
}

impl StateFile for SealedFile {
    fn read(&self, maximum_bytes: usize) -> Result<Option<Vec<u8>>, Error> {
        read_protected(&self.path, maximum_bytes)
    }

    fn write_atomic(&mut self, data: &[u8]) -> Result<(), Error> {
        write_atomic(&self.path, data)
    }
}

type Store = SealedScreenTimeStore<Secrets, SealedFile>;
type ScreenTime = ScreenTimeEngine<Store, Vault, SystemClock>;

const RELOAD_INTERVAL: Duration = Duration::from_secs(5);

pub fn store(data_dir: &Path) -> Store {
    SealedScreenTimeStore::new(
        Secrets::screen_time(),
        SealedFile::new(data_dir.join(STATE_FILE_NAME)),
    )
}

pub struct Protection {
    data_dir: PathBuf,
    /// `Err` holds why the saved Screen Time state cannot be read. Nothing replaces it.
    engine: Result<ScreenTime, Error>,
    last_load: Instant,
    filter: Option<FileWatch>,
    /// The last look at the filter failed, so look again.
    filter_unread: bool,
}

fn load(data_dir: &Path) -> Result<ScreenTime, Error> {
    ScreenTimeEngine::new(store(data_dir), Vault, SystemClock)
        .inspect_err(|error| log(&format!("Screen Time state unreadable: {error}")))
}

impl Protection {
    pub fn new(data_dir: &Path) -> Self {
        let user = enrollment::read(data_dir).ok().and_then(|user| user.name());
        Self {
            data_dir: data_dir.to_owned(),
            engine: load(data_dir),
            last_load: Instant::now(),
            filter: user.map(|user| {
                FileWatch::new(
                    Path::new("/Library/Managed Preferences")
                        .join(user)
                        .join("com.apple.familycontrols.contentfilter.plist"),
                )
            }),
            filter_unread: false,
        }
    }

    /// Runs a Screen Time operation.
    pub fn handle(&mut self, request: &Request, snapshot: &Snapshot) -> Vec<u8> {
        let Request::ScreenTime(request) = request else {
            return Reply::failure(&Error::InvalidRequest(
                "This operation is not available on a Mac.".to_owned(),
            ))
            .encode_for_wire();
        };
        self.update(|engine| engine.handle(request, snapshot))
            .unwrap_or_else(|error| ScreenTimeReply::failure(&ScreenTimeError::Storage(error)))
            .encode_for_wire()
    }

    /// Runs `work` and tells the app when it changed what the app shows.
    fn update<T>(&mut self, work: impl FnOnce(&mut ScreenTime) -> T) -> Result<T, Error> {
        let engine = self.engine.as_mut().map_err(|error| error.clone())?;
        let shown = |engine: &ScreenTime| {
            let state = engine.state();
            (state.phase, state.pending_website_sync.is_some())
        };
        let before = shown(engine);
        let result = work(engine);
        if shown(engine) != before {
            notify::post(RULES_CHANGED_NOTIFICATION);
        }
        Ok(result)
    }

    /// Why no plan may start now, also not from another device.
    fn transition(&self) -> Result<(), ScreenTimeError> {
        match &self.engine {
            Ok(engine) => engine.require_no_transition(),
            Err(error) => Err(ScreenTimeError::Storage(error.clone())),
        }
    }

    /// Why a plan change cannot run now.
    pub fn refuses(&self, request: &ProtectedRequest) -> Option<Reply> {
        let error = match (request, self.transition()) {
            (ProtectedRequest::Activate(_), Err(error)) => error,
            (ProtectedRequest::Update(_), Err(error @ ScreenTimeError::WebsiteSyncPending)) => {
                error
            }
            _ => return None,
        };
        Some(Reply {
            snapshot: None,
            error: Some(ErrorPayload {
                code: error.code().to_owned(),
                message: error.to_string(),
            }),
        })
    }

    pub fn allows_sync(&self) -> bool {
        self.transition().is_ok()
    }

    pub fn is_active_for_lockdown(&self) -> bool {
        self.engine
            .as_ref()
            .is_ok_and(ScreenTimeEngine::is_active_for_lockdown)
    }

    pub fn is_readable(&self) -> bool {
        self.engine.is_ok()
    }

    pub fn rules_changed(&mut self, snapshot: &Snapshot) {
        let _ = self.update(|engine| engine.tick(snapshot));
    }

    pub fn tick(&mut self, snapshot: &Snapshot) {
        if self.engine.is_err() && self.last_load.elapsed() >= RELOAD_INTERVAL {
            self.engine = load(&self.data_dir);
            self.last_load = Instant::now();
        }
        self.rules_changed(snapshot);
        let Some(file) = &mut self.filter else { return };
        if !file.changed() && !self.filter_unread {
            return;
        }
        let filter = read_filter(file.path());
        self.filter_unread = filter.is_none();
        if self
            .engine
            .as_mut()
            .is_ok_and(|engine| engine.set_filter(filter))
        {
            notify::post(RULES_CHANGED_NOTIFICATION);
        }
    }

    pub fn is_waiting(&self) -> bool {
        self.engine.as_ref().is_ok_and(ScreenTimeEngine::is_waiting)
    }

    pub fn credit(&mut self, sample: &SignedSample) -> Result<(), ScreenTimeError> {
        self.update(|engine| engine.credit(sample))?
    }

    /// An update may run while Screen Time protection is active, but not in the middle of
    /// a setup or a release. An update can fix a state that this version cannot read.
    pub fn require_safe_update(&self) -> Result<(), Error> {
        match self.engine.as_ref().map(|engine| engine.state().phase) {
            Err(_)
            | Ok(StoredPhase::Inactive | StoredPhase::Active | StoredPhase::WaitingForFullUnlock) => {
                Ok(())
            }
            Ok(_) => Err(Error::UpdateUnavailable),
        }
    }

    pub fn require_safe_removal(&self) -> Result<(), Error> {
        let engine = self.engine.as_ref().map_err(|error| error.clone())?;
        engine
            .require_safe_removal()
            .map_err(|error| Error::Invalid(error.to_string()))
    }
}

/// The web filter that macOS applies for Screen Time. No file means no filter; `None`
/// means the file cannot be read.
fn read_filter(path: &Path) -> Option<WebFilter> {
    let settings = match std::fs::read(path) {
        Ok(data) => Value::from_reader(std::io::Cursor::new(data))
            .ok()?
            .into_dictionary()?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Dictionary::new(),
        Err(_) => return None,
    };
    Some(filter_from(&settings))
}

fn filter_from(settings: &Dictionary) -> WebFilter {
    let is_on = |key| settings.get(key).and_then(Value::as_boolean) == Some(true);
    // The entries are addresses, or dictionaries with an `address`.
    let domains = |keys: &[&str]| -> BTreeSet<String> {
        keys.iter()
            .filter_map(|key| settings.get(key)?.as_array())
            .flatten()
            .filter_map(|entry| match entry {
                Value::String(address) => Some(address.as_str()),
                Value::Dictionary(entry) => entry.get("address")?.as_string(),
                _ => None,
            })
            .filter_map(exact_domain)
            .collect()
    };
    WebFilter {
        enabled: is_on("restrictWeb") && is_on("useContentFilter"),
        denied: domains(&["filterDenyList", "filterBlacklist"]),
        allowed: domains(&[
            "filterAllowList",
            "filterWhitelist",
            "siteAllowList",
            "siteWhitelist",
        ]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_screen_time_web_filter() {
        let list = |values: Vec<Value>| Value::Array(values);
        let mut site = Dictionary::new();
        site.insert("address".to_owned(), "https://allowed.example/".into());
        let settings: Dictionary = [
            ("restrictWeb".to_owned(), Value::Boolean(true)),
            ("useContentFilter".to_owned(), Value::Boolean(true)),
            (
                "filterDenyList".to_owned(),
                list(vec!["https://blocked.example".into()]),
            ),
            ("siteAllowList".to_owned(), list(vec![site.into()])),
        ]
        .into_iter()
        .collect();
        let filter = filter_from(&settings);
        assert!(filter.enabled);
        assert!(filter.denied.contains("blocked.example"));
        assert!(filter.allowed.contains("allowed.example"));
        assert_eq!(filter_from(&Dictionary::new()), WebFilter::default());
    }
}
