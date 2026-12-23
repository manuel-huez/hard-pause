//! Literal IP rules in our own anchor of the macOS packet filter (PF). PF must stay enabled
//! while the rules apply: an enable token, kept in a file, does that for one boot.

use std::collections::BTreeSet;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use hard_pause_engine::{AddressRules, Error, Id, ProtectionIssue};
use serde::{Deserialize, Serialize};

use super::clock::boot_identifier;
use super::command;
use super::files;

const ANCHOR: &str = "com.apple/hard-pause";
const TOKEN_FILE: &str = "pf-enable-token";
const TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EnableToken {
    boot_identifier: String,
    value: String,
}

pub struct PacketFilter {
    token_path: PathBuf,
    /// Addresses applied by this process, to drop connections only to new ones.
    applied: BTreeSet<IpAddr>,
}

fn pfctl(arguments: &[&str], input: &str) -> Result<String, Error> {
    command::run_with("/sbin/pfctl", arguments, input.as_bytes(), TIMEOUT)
        .map_err(Error::EnforcementFailed)
}

impl PacketFilter {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            token_path: data_dir.join(TOKEN_FILE),
            applied: BTreeSet::new(),
        }
    }

    /// The token of this boot. A restart ends every older token.
    fn token(&self, boot: &str) -> Result<Option<EnableToken>, Error> {
        let Some(data) = files::read_protected(&self.token_path, 512)? else {
            return Ok(None);
        };
        serde_json::from_slice(&data)
            .ok()
            .filter(|token: &EnableToken| is_token(&token.value))
            .ok_or_else(|| Error::EnforcementFailed("the PF token file is invalid".to_owned()))
            .map(|token| Some(token).filter(|token| token.boot_identifier == boot))
    }

    fn enable(&self, boot: &str) -> Result<(), Error> {
        let output = pfctl(&["-E"], "")?;
        let value = token_in(&output).ok_or_else(|| {
            Error::EnforcementFailed("pfctl did not return an enable token".to_owned())
        })?;
        let token = EnableToken {
            boot_identifier: boot.to_owned(),
            value: value.to_owned(),
        };
        let saved = serde_json::to_vec(&token)
            .map_err(|error| Error::EnforcementFailed(error.to_string()))
            .and_then(|data| files::write_atomic(&self.token_path, &data));
        if saved.is_err() {
            let _ = pfctl(&["-X", value], "");
        }
        saved
    }

    fn clear(&mut self) -> Result<(), Error> {
        pfctl(&["-a", ANCHOR, "-F", "rules"], "")?;
        self.applied.clear();
        // Without a boot ID the token stays, because it may belong to this boot.
        if let Some(boot) = boot_identifier() {
            if let Some(token) = self.token(&boot)? {
                pfctl(&["-X", &token.value], "")?;
            }
            files::delete_file(&self.token_path)?;
        }
        Ok(())
    }
}

impl AddressRules for PacketFilter {
    fn apply(
        &mut self,
        addresses: &[String],
        block_ids: &[Id],
    ) -> Result<Vec<ProtectionIssue>, Error> {
        let addresses: BTreeSet<IpAddr> = addresses
            .iter()
            .map(|address| {
                address.parse().map_err(|_| {
                    Error::EnforcementFailed("the IP rules contain an invalid address".to_owned())
                })
            })
            .collect::<Result<_, _>>()?;
        if addresses.is_empty() {
            return self.clear().map(|()| Vec::new());
        }
        let unavailable = |reason: &str| {
            Ok(vec![ProtectionIssue {
                code: "ip_filter_unavailable".to_owned(),
                message: format!("IP address blocking is unavailable because {reason}."),
                block_ids: block_ids.to_vec(),
            }])
        };
        let Some(boot) = boot_identifier() else {
            return unavailable("macOS does not identify the current start");
        };
        if !dispatches_apple_anchors(&pfctl(&["-sr"], "")?) {
            return unavailable("the active firewall rules do not include Apple's anchors");
        }
        if self.token(&boot)?.is_none() {
            self.enable(&boot)?;
        }
        let rules: String = addresses
            .iter()
            .map(|address| format!("block drop quick to {address}\n"))
            .collect();
        pfctl(&["-a", ANCHOR, "-f", "-"], &rules)?;
        for address in addresses.difference(&self.applied) {
            let any = if address.is_ipv6() {
                "::/0"
            } else {
                "0.0.0.0/0"
            };
            pfctl(&["-k", any, "-k", &address.to_string()], "")?;
        }
        self.applied = addresses;
        Ok(Vec::new())
    }
}

fn is_token(value: &str) -> bool {
    (1..=32).contains(&value.len()) && value.bytes().all(|byte| byte.is_ascii_digit())
}

/// The number in the line `Token : 1234`.
fn token_in(output: &str) -> Option<&str> {
    output.lines().find_map(|line| {
        let value = line.strip_prefix("Token")?.trim_start().strip_prefix(':')?;
        Some(value.trim()).filter(|value| is_token(value))
    })
}

fn dispatches_apple_anchors(rules: &str) -> bool {
    rules.lines().any(|line| {
        let line = line.trim();
        line.starts_with("anchor \"com.apple/*\"") || line.contains(" anchor \"com.apple/*\"")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_pfctl_output() {
        let output = "No ALTQ support in kernel\nToken : 15263748\npf enabled";
        assert_eq!(token_in(output), Some("15263748"));
        assert_eq!(token_in("Token : x"), None);
        assert!(dispatches_apple_anchors(
            "scrub-anchor \"com.apple/*\" all\nanchor \"com.apple/*\" all"
        ));
        assert!(!dispatches_apple_anchors("anchor \"other/*\" all"));
    }
}
