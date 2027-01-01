//! Literal IP rules in our own nftables table. Each change is one transaction, so there is
//! no moment without rules. The tables of other firewalls stay as they are.

use std::collections::BTreeSet;
use std::net::IpAddr;
use std::path::Path;
use std::time::Duration;

use hard_pause_engine::{AddressRules, Error, Id, ProtectionIssue};

use super::command;
use crate::addresses;

/// Removes the table, also when it does not exist.
const REMOVE: &str = "table inet hard_pause {}\ndelete table inet hard_pause\n";
const TIMEOUT: Duration = Duration::from_secs(10);

pub struct NftRules;

impl NftRules {
    pub fn new(_: &Path) -> Self {
        Self
    }
}

impl AddressRules for NftRules {
    fn apply(&mut self, addresses: &[String], _: &[Id]) -> Result<Vec<ProtectionIssue>, Error> {
        let rules = ruleset(&addresses::parse(addresses)?);
        command::run_with("/usr/sbin/nft", &["-f", "-"], rules.as_bytes(), TIMEOUT)
            .map(|_| Vec::new())
            .map_err(Error::EnforcementFailed)
    }
}

/// Programs on this computer pass the output hook; containers and virtual machines pass the
/// forward hook. The rules also end connections that are open.
fn ruleset(addresses: &BTreeSet<IpAddr>) -> String {
    if addresses.is_empty() {
        return REMOVE.to_owned();
    }
    let rules: String = addresses
        .iter()
        .map(|address| {
            let family = if address.is_ipv6() { "ip6" } else { "ip" };
            format!("{family} daddr {address} reject\n")
        })
        .collect();
    let chains: String = ["output", "forward"]
        .iter()
        .map(|hook| {
            format!(
                "chain {hook} {{\ntype filter hook {hook} priority 0; policy accept;\n{rules}}}\n"
            )
        })
        .collect();
    format!("{REMOVE}table inet hard_pause {{\n{chains}}}\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaces_the_table_in_one_transaction() {
        let addresses =
            addresses::parse(&["203.0.113.7".to_owned(), "2001:db8::1".to_owned()]).unwrap();
        let rules = ruleset(&addresses);
        assert!(rules.starts_with(REMOVE));
        assert_eq!(rules.matches("ip daddr 203.0.113.7 reject\n").count(), 2);
        assert_eq!(rules.matches("ip6 daddr 2001:db8::1 reject\n").count(), 2);
        assert_eq!(ruleset(&BTreeSet::new()), REMOVE);
    }
}
