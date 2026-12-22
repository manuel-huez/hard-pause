//! The browser URL policy for the agent. It keeps the rules of the last service snapshot
//! and saves them, so checks go on with them while the service is unreachable or a reply
//! cannot be read, also after a restart. Only the rules are saved, never URLs.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, PoisonError, RwLock};
use std::time::{Duration, Instant};

use hard_pause_agent::{BrowserRules, Decision, ProcessIdentity, UrlPolicy};
use hard_pause_engine::browser::{self, AdultDomainIndex};
use hard_pause_engine::ipc::{BrowserProcessRequest, Request};
use hard_pause_engine::model::{Rules, Snapshot};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::adult::{write_atomic, AdultDatabase};
use crate::rating::{self, Check, RatingStore};
use crate::service;

/// Starts a site rating in the background. Set once at startup.
pub type RatingFetcher = Box<dyn Fn(String, url::Url) + Send + Sync>;

/// How old a service reply may be to allow closing a browser.
const LIVE_FOR: Duration = Duration::from_secs(10);
/// The largest saved rules file read at start.
const MAXIMUM_SAVED_BYTES: u64 = 8 * 1024 * 1024;

/// The saved file: the rules of the blocks that enforce them.
#[derive(Serialize, Deserialize)]
struct Saved {
    rules: Vec<Rules>,
}

pub struct Policy {
    /// `None` until a snapshot or a saved copy is known.
    rules: RwLock<Option<Vec<Rules>>>,
    /// When the last snapshot arrived, and whether it enforced with no issues.
    live: Mutex<Option<(Instant, bool)>>,
    saved: PathBuf,
    adult: Arc<AdultDatabase>,
    ratings: Arc<RatingStore>,
    fetcher: OnceLock<RatingFetcher>,
}

impl Policy {
    /// Loads the rules saved at `saved`, if the file is valid.
    pub fn new(saved: PathBuf, adult: Arc<AdultDatabase>, ratings: Arc<RatingStore>) -> Self {
        let rules = std::fs::metadata(&saved)
            .ok()
            .filter(|metadata| metadata.len() <= MAXIMUM_SAVED_BYTES)
            .and_then(|_| std::fs::read(&saved).ok())
            .and_then(|data| serde_json::from_slice::<Saved>(&data).ok())
            .map(|saved| saved.rules);
        Self {
            rules: RwLock::new(rules),
            live: Mutex::new(None),
            saved,
            adult,
            ratings,
            fetcher: OnceLock::new(),
        }
    }

    pub fn set_fetcher(&self, fetcher: RatingFetcher) {
        let _ = self.fetcher.set(fetcher);
    }

    /// Uses a snapshot from a service reply and saves its rules when they changed.
    /// Failed calls and unreadable replies keep the old rules.
    pub fn update(&self, snapshot: &Snapshot) {
        let healthy = snapshot.protection.is_enforcing && snapshot.protection.issues.is_empty();
        *self.live.lock().unwrap_or_else(PoisonError::into_inner) = Some((Instant::now(), healthy));
        let next: Vec<Rules> = browser::rules_from(snapshot).into_iter().cloned().collect();
        let mut rules = self.rules.write().unwrap_or_else(PoisonError::into_inner);
        if rules.as_ref() == Some(&next) {
            return;
        }
        if let Ok(data) = serde_json::to_vec(&Saved {
            rules: next.clone(),
        }) {
            // A failed write keeps the old file; the rules in memory are current.
            let _ = write_atomic(&self.saved, &data);
        }
        *rules = Some(next);
    }

    /// Uses a service reply: a readable snapshot updates the rules. Returns it.
    pub fn take_reply(&self, reply: &Value) -> Option<Snapshot> {
        let snapshot = reply
            .get("snapshot")
            .and_then(|value| serde_json::from_value::<Snapshot>(value.clone()).ok())?;
        self.update(&snapshot);
        Some(snapshot)
    }

    fn live(&self) -> Option<bool> {
        self.live
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .and_then(|(at, healthy)| (at.elapsed() <= LIVE_FOR).then_some(healthy))
    }
}

impl UrlPolicy for Policy {
    fn should_block(&self, url: &str) -> Decision {
        let adult = self.adult.current();
        let rules = self.rules.read().unwrap_or_else(PoisonError::into_inner);
        let Some(rules) = rules.as_ref() else {
            return Decision::Allow;
        };
        let rules: Vec<&Rules> = rules.iter().collect();
        let blocked = browser::matches(
            url,
            &rules,
            adult.as_deref().map(|index| index as &dyn AdultDomainIndex),
            || match self.ratings.check(url, rating::now_seconds()) {
                Check::Blocked(blocked) => blocked,
                Check::Fetch { key, url } => {
                    if let Some(fetch) = self.fetcher.get() {
                        fetch(key, url);
                    }
                    false
                }
            },
        );
        if blocked {
            Decision::Block
        } else {
            Decision::Allow
        }
    }

    fn browser_rules(&self) -> BrowserRules {
        match self
            .rules
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
        {
            None => BrowserRules::Unknown,
            Some(rules) if rules.iter().any(has_browser_rules) => BrowserRules::Apply,
            Some(_) => BrowserRules::None,
        }
    }

    fn live_enforcing(&self) -> bool {
        if let Some(healthy) = self.live() {
            return healthy;
        }
        if let Ok(reply) = service::call(&service::list_request()) {
            self.take_reply(&reply);
        }
        self.live() == Some(true)
    }

    fn close_unreadable(&self, process: &ProcessIdentity) -> bool {
        let request = Request::CloseUnreadableBrowser(BrowserProcessRequest {
            pid: process.pid,
            created: process.created,
            image_path: process.image_path.clone(),
        });
        request
            .encode()
            .ok()
            .and_then(|bytes| service::call(&bytes).ok())
            .and_then(|reply| self.take_reply(&reply))
            .is_some()
    }
}

fn has_browser_rules(rule: &Rules) -> bool {
    rule.all_blocked_domains().next().is_some()
        || !rule.blocked_url_patterns.is_empty()
        || rule.blocks_adult_websites
}

/// Blocks that are not inactive.
pub fn active_count(snapshot: &Snapshot) -> usize {
    snapshot
        .blocks
        .iter()
        .filter(|block| !matches!(block.phase, hard_pause_engine::model::Phase::Inactive {}))
        .count()
}

/// What the UI shows from a `list` reply, without the countdowns: block IDs, revisions
/// and phase names, enforcement, issues and the error code. A change means "refresh".
pub fn shape(reply: &Value) -> String {
    let mut parts = Vec::new();
    if let Some(blocks) = reply["snapshot"]["blocks"].as_array() {
        for block in blocks {
            let phase = block["phase"]
                .as_object()
                .and_then(|phase| phase.keys().next().cloned())
                .unwrap_or_default();
            parts.push(format!("{}:{}:{phase}", block["id"], block["revision"]));
        }
    }
    let protection = &reply["snapshot"]["protection"];
    parts.push(format!(
        "{}|{}|{}|{}",
        protection["isEnforcing"],
        protection["issues"],
        protection["releaseBuild"],
        reply["error"]["code"]
    ));
    parts.join(";")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn policy(folder: &std::path::Path) -> Policy {
        Policy::new(
            folder.join("enforced-rules.json"),
            Arc::new(AdultDatabase::new(folder.join("domains.txt"))),
            Arc::new(RatingStore::new(None)),
        )
    }

    #[test]
    fn keeps_the_saved_rules_until_a_snapshot_arrives() {
        let folder = std::env::temp_dir().join(format!("hard-pause-policy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        let saved = folder.join("enforced-rules.json");

        // Nothing saved, or an unreadable file: the rules are unknown.
        assert_eq!(policy(&folder).browser_rules(), BrowserRules::Unknown);
        std::fs::write(&saved, b"not json").unwrap();
        let unknown = policy(&folder);
        assert_eq!(unknown.browser_rules(), BrowserRules::Unknown);
        assert_eq!(
            unknown.should_block("https://example.com/"),
            Decision::Allow
        );

        // Saved rules apply after a restart, and an unreadable reply keeps them.
        std::fs::write(
            &saved,
            br#"{"rules":[{"blockedDomains":["example.com"],"blockedAdultDomains":[],"blockedURLPatterns":[]}]}"#,
        )
        .unwrap();
        let cached = policy(&folder);
        assert_eq!(cached.browser_rules(), BrowserRules::Apply);
        assert_eq!(
            cached.should_block("https://example.com/a"),
            Decision::Block
        );
        assert!(cached
            .take_reply(&json!({ "snapshot": { "blocks": 1 } }))
            .is_none());
        assert!(cached
            .take_reply(&json!({ "error": { "code": "service_unavailable" } }))
            .is_none());
        assert_eq!(cached.browser_rules(), BrowserRules::Apply);
        assert!(!cached.live_enforcing());

        // A snapshot without rules replaces them, also on disk.
        let reply = json!({ "snapshot": {
            "blocks": [],
            "effectiveRestrictions": {
                "blockedDomains": [], "contributingBlockIDs": [], "blockedURLPatterns": []
            },
            "protection": { "serviceVersion": "1", "isEnforcing": true, "issues": [] }
        } });
        assert!(cached.take_reply(&reply).is_some());
        assert_eq!(cached.browser_rules(), BrowserRules::None);
        assert!(cached.live_enforcing());
        assert_eq!(policy(&folder).browser_rules(), BrowserRules::None);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn shape_ignores_countdowns() {
        let reply = |remaining: u32, phase: &str| {
            json!({
                "snapshot": {
                    "blocks": [{ "id": "A", "revision": 2, "phase": { phase: { "remaining": remaining } } }],
                    "protection": { "isEnforcing": true, "issues": [] }
                }
            })
        };
        assert_eq!(shape(&reply(10, "active")), shape(&reply(9, "active")));
        assert_ne!(
            shape(&reply(10, "active")),
            shape(&reply(10, "breakActive"))
        );
        assert_ne!(
            shape(&reply(10, "active")),
            shape(&json!({ "error": { "code": "service_unavailable" } }))
        );
    }
}
