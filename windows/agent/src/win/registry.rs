//! Finds installed browsers in the registry. The result is cached for 30 s.

use std::time::{Duration, Instant};

use windows_registry::{Key, CLASSES_ROOT, CURRENT_USER, LOCAL_MACHINE};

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
    pub(crate) fn get(&mut self) -> &BrowserSet {
        if self.loaded_at.is_none_or(|at| at.elapsed() >= CACHE_FOR) {
            self.set = discover();
            self.loaded_at = Some(Instant::now());
        }
        &self.set
    }
}

fn discover() -> BrowserSet {
    let mut set = BrowserSet::default();
    for root in [CURRENT_USER, LOCAL_MACHINE] {
        let Ok(clients) = root.open(CLIENTS) else {
            continue;
        };
        let Ok(names) = clients.keys() else { continue };
        for name in names {
            let Ok(client) = clients.open(&name) else {
                continue;
            };
            if let Some(command) = open_command(&client) {
                set.add_command(
                    &command,
                    display_name(client.get_string("").ok()).as_deref(),
                );
            }
        }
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
    set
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
