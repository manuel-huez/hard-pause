//! The website lists in Screen Time: the changes that bring them to the active plans.

use hard_pause_agent::screen_time::{Failure, ScreenTime, Website, WebsiteChanges, Websites};
use hard_pause_engine::screen_time::{
    ScreenTimeRequest, WebsiteSync, WebsiteSyncClaim, WebsiteSyncCompletion, WebsiteTargets,
};

use super::{call, Host, Outcome, Overwrite, Run, Stop};
use crate::service::HostError;

fn website_sync(request: ScreenTimeRequest) -> Result<WebsiteSync, HostError> {
    call(request)?
        .website_sync
        .ok_or_else(|| HostError::unavailable("The website list is missing."))
}

fn texts<'a>(entries: impl IntoIterator<Item = &'a Website>) -> Vec<String> {
    entries
        .into_iter()
        .map(|entry| entry.text.clone())
        .collect()
}

fn domains(entries: &[Website]) -> Vec<String> {
    let mut domains: Vec<String> = entries
        .iter()
        .filter_map(|entry| entry.domain.clone())
        .collect();
    domains.sort_unstable();
    domains.dedup();
    domains
}

/// The changes that bring one list to `required`.
struct Changes {
    add: Vec<String>,
    remove: Vec<String>,
    /// The part of `remove` that Hard Pause did not add.
    foreign: Vec<String>,
}

fn changes(entries: &[Website], required: &[String], owned: &[String]) -> Changes {
    let is_in = |list: &[String], entry: &Website| {
        entry
            .domain
            .as_ref()
            .is_some_and(|domain| list.contains(domain))
    };
    let present = domains(entries);
    let extra: Vec<&Website> = entries.iter().filter(|it| !is_in(required, it)).collect();
    Changes {
        add: required
            .iter()
            .filter(|domain| !present.contains(domain))
            .cloned()
            .collect(),
        foreign: texts(extra.iter().copied().filter(|it| !is_in(owned, it))),
        remove: texts(extra),
    }
}

fn is_exactly(entries: &[Website], required: &[String]) -> bool {
    let mut required = required.to_vec();
    required.sort_unstable();
    domains(entries) == required && entries.len() == required.len()
}

fn both(a: &[String], b: &[String]) -> Vec<String> {
    a.iter().filter(|it| b.contains(it)).cloned().collect()
}

impl Host {
    /// Brings the lists in Screen Time to the active plans.
    pub(super) fn sync_websites(
        &self,
        screen: &ScreenTime,
        replace: Option<Overwrite>,
        message: &'static str,
    ) -> Run<Outcome> {
        self.step("Checking the code…");
        if !screen.has_code()? {
            return Err(Failure::ProtectionMissing.into());
        }
        self.sync_verified_websites(screen, replace, message)
    }

    /// Call it only when Screen Time was just seen to have a code.
    pub(super) fn sync_verified_websites(
        &self,
        screen: &ScreenTime,
        replace: Option<Overwrite>,
        message: &'static str,
    ) -> Run<Outcome> {
        self.step("Syncing websites…");
        let sync = website_sync(ScreenTimeRequest::InspectWebsites)?;
        let plan = |found: &Websites| {
            let restricted = changes(
                &found.restricted,
                &sync.targets.restricted,
                &sync.mirrored.restricted,
            );
            let allowed = changes(
                &found.allowed,
                &sync.targets.allowed,
                &sync.mirrored.allowed,
            );
            let foreign = Overwrite {
                restricted: restricted.foreign.clone(),
                allowed: allowed.foreign.clone(),
            };
            if foreign != Overwrite::default() && replace.as_ref() != Some(&foreign) {
                return Err(Stop::Overwrite(foreign));
            }
            Ok((restricted, allowed))
        };
        let updated = self.change_websites(screen, &sync, plan, |updated| {
            is_exactly(&updated.restricted, &sync.targets.restricted)
                && is_exactly(&updated.allowed, &sync.targets.allowed)
        })?;
        if !updated {
            return Err(Failure::ProtectionMissing.into());
        }
        self.local().missing = false;
        Ok(Outcome::done(message))
    }

    /// Before the code goes, removes every website that Hard Pause added, and no other.
    pub(super) fn remove_own_websites(&self, screen: &ScreenTime) -> Result<(), Stop> {
        let sync = website_sync(ScreenTimeRequest::InspectWebsites)?;
        if sync.mirrored == WebsiteTargets::default() && sync.operation_id.is_none() {
            return Ok(());
        }
        let own = |entries: &[Website], mirrored: &[String]| Changes {
            add: Vec::new(),
            foreign: Vec::new(),
            remove: texts(entries.iter().filter(|entry| {
                entry
                    .domain
                    .as_ref()
                    .is_some_and(|domain| mirrored.contains(domain))
            })),
        };
        let plan = |found: &Websites| {
            Ok((
                own(&found.restricted, &sync.mirrored.restricted),
                own(&found.allowed, &sync.mirrored.allowed),
            ))
        };
        let removed = self.change_websites(screen, &sync, plan, |updated| {
            both(&domains(&updated.restricted), &sync.mirrored.restricted).is_empty()
                && both(&domains(&updated.allowed), &sync.mirrored.allowed).is_empty()
        })?;
        if removed {
            Ok(())
        } else {
            Err(Failure::WebsiteSyncUnavailable.into())
        }
    }

    /// Tells the service first, changes the lists, and completes ONLY a verified result.
    fn change_websites(
        &self,
        screen: &ScreenTime,
        sync: &WebsiteSync,
        plan: impl Fn(&Websites) -> Run<(Changes, Changes)>,
        verify: impl Fn(&Websites) -> bool,
    ) -> Run<bool> {
        let mut claimed = None;
        let updated = screen.sync_websites(sync.passcode.as_str(), |found| {
            let (restricted, allowed) = plan(found)?;
            claimed = Some(website_sync(ScreenTimeRequest::ClaimWebsites(
                WebsiteSyncClaim {
                    domains: restricted.add.clone(),
                    allowed_domains: allowed.add.clone(),
                    expected_domains: sync.targets.restricted.clone(),
                    expected_allowed_domains: sync.targets.allowed.clone(),
                },
            ))?);
            Ok::<_, Stop>(WebsiteChanges {
                add_restricted: restricted.add,
                remove_restricted: restricted.remove,
                add_allowed: allowed.add,
                remove_allowed: allowed.remove,
            })
        })??;
        if !verify(&updated) {
            return Ok(false);
        }
        let (operation_id, mirrored) = claimed
            .and_then(|claimed| Some((claimed.operation_id?, claimed.mirrored)))
            .ok_or_else(|| HostError::unavailable("The website sync did not start."))?;
        call(ScreenTimeRequest::CompleteWebsites(WebsiteSyncCompletion {
            operation_id,
            verified_domains: domains(&updated.restricted),
            verified_allowed_domains: domains(&updated.allowed),
            mirrored_domains: both(&mirrored.restricted, &sync.targets.restricted),
            mirrored_allowed_domains: both(&mirrored.allowed, &sync.targets.allowed),
        }))?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries(texts: &[&str]) -> Vec<Website> {
        texts
            .iter()
            .map(|text| Website {
                text: (*text).to_owned(),
                domain: (!text.contains('/')).then(|| (*text).to_owned()),
            })
            .collect()
    }

    #[test]
    fn plans_the_website_changes() {
        let found = entries(&["keep.com", "old.com", "user.com", "keep.com/page"]);
        let changes = changes(
            &found,
            &["keep.com", "new.com"].map(String::from),
            &["keep.com", "old.com"].map(String::from),
        );
        assert_eq!(changes.add, ["new.com"]);
        assert_eq!(changes.remove, ["old.com", "user.com", "keep.com/page"]);
        // The user must agree to lose these.
        assert_eq!(changes.foreign, ["user.com", "keep.com/page"]);
        assert!(!is_exactly(&found, &["keep.com"].map(String::from)));
        assert!(is_exactly(
            &entries(&["b.com", "a.com"]),
            &["a.com", "b.com"].map(String::from)
        ));
    }
}
