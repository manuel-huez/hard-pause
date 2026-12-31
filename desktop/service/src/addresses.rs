//! The literal IP addresses of the rules.

use std::collections::BTreeSet;
use std::net::IpAddr;

use hard_pause_engine::Error;

pub fn parse(addresses: &[String]) -> Result<BTreeSet<IpAddr>, Error> {
    addresses
        .iter()
        .map(|address| {
            address.parse().map_err(|_| {
                Error::EnforcementFailed("the IP rules contain an invalid address".to_owned())
            })
        })
        .collect()
}
