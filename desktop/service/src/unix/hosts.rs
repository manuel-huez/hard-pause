//! `/etc/hosts`: the owned section. Both systems read the file again after each change.

use std::fs::File;
use std::io::Read as _;
use std::path::PathBuf;

use hard_pause_engine::hosts::MAXIMUM_HOSTS_BYTES;
use hard_pause_engine::{Error, HostsRules};

use super::files;
use crate::hosts_text;

pub struct HostsFile {
    path: PathBuf,
}

impl HostsFile {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    fn read(&self) -> std::io::Result<Vec<u8>> {
        let mut data = Vec::new();
        match File::open(&self.path) {
            Ok(file) => {
                file.take(MAXIMUM_HOSTS_BYTES as u64 + 1)
                    .read_to_end(&mut data)?;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        Ok(data)
    }
}

impl HostsRules for HostsFile {
    fn apply(&mut self, domains: &[String]) -> Result<(), Error> {
        let failed = |error: std::io::Error| {
            Error::EnforcementFailed(format!("the hosts file cannot be updated: {error}"))
        };
        let original = self.read().map_err(failed)?;
        match hosts_text::rewrite(&original, &hosts_text::ascii_domains(domains))? {
            Some(next) => files::replace(&self.path, &next, 0o644).map_err(failed),
            None => Ok(()),
        }
    }
}
