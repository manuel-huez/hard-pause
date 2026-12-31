//! Finds installed browsers in the registry. The result is cached for 30 s.

use std::time::{Duration, Instant};

use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows_registry::{Key, Result, CLASSES_ROOT, CURRENT_USER, LOCAL_MACHINE};

use crate::browsers::BrowserSet;

const CACHE_FOR: Duration = Duration::from_secs(30);
const CLIENTS: &str = r"Software\Clients\StartMenuInternet";
const HTTPS_CHOICE: &str = r"Software\Microsoft\Windows\Shell\Associations\UrlAssociations\https";

#[derive(Default)]
pub(crate) struct BrowserCatalog {
    set: BrowserSet,
    loaded_at: Option<Instant>,
}

impl BrowserCatalog {
    /// The registered browsers, read again after `CACHE_FOR`. When some cannot be read, the
    /// rest are still used and the failure is logged, so checks go on for the known browsers.
    pub(crate) fn get(&mut self) -> &BrowserSet {
        if self.loaded_at.is_none_or(|at| at.elapsed() >= CACHE_FOR) {
            self.set = BrowserSet::default();
            if let Err(error) = discover(&mut self.set) {
                eprintln!("Hard Pause could not read every registered browser: {error}");
            }
            self.loaded_at = Some(Instant::now());
        }
        &self.set
    }
}

/// Adds every browser that it can read. An error means that some can be missing.
fn discover(set: &mut BrowserSet) -> Result<()> {
    let mut complete = Ok(());
    for root in [CURRENT_USER, LOCAL_MACHINE] {
        complete = add_clients(set, root).and(complete);
    }
    // The default https handler, which may not register as a Start menu browser.
    for choice in ["UserChoiceLatest", "UserChoice"] {
        let Ok(prog_id) = CURRENT_USER
            .open(format!(r"{HTTPS_CHOICE}\{choice}"))
            .and_then(|key| key.get_string("ProgId"))
        else {
            continue;
        };
        let Ok(class) = CLASSES_ROOT.open(&prog_id) else {
            continue;
        };
        if let Some(command) = open_command(&class) {
            let name = class
                .open("Application")
                .and_then(|key| key.get_string("ApplicationName"))
                .ok();
            set.add_command(&command, display_name(name).as_deref());
        }
    }
    complete
}

fn add_clients(set: &mut BrowserSet, root: &Key) -> Result<()> {
    let clients = match root.open(CLIENTS) {
        // A user who registered no browser has no such key.
        Err(error) if error.code() == ERROR_FILE_NOT_FOUND.to_hresult() => return Ok(()),
        clients => clients?,
    };
    let mut complete = Ok(());
    for name in clients.keys()? {
        match clients.open(&name) {
            Ok(client) => {
                if let Some(command) = open_command(&client) {
                    set.add_command(
                        &command,
                        display_name(client.get_string("").ok()).as_deref(),
                    );
                }
            }
            Err(error) => complete = Err(error),
        }
    }
    complete
}

fn open_command(key: &Key) -> Option<String> {
    key.open(r"shell\open\command")
        .and_then(|command| command.get_string(""))
        .ok()
}

/// Indirect strings such as `@C:\app.dll,-100` are not names.
fn display_name(name: Option<String>) -> Option<String> {
    name.filter(|name| !name.starts_with('@'))
}
