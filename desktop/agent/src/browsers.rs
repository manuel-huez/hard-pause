//! The set of browser programs, keyed by lowercase executable file name.

use std::collections::HashMap;

/// Covered even when the registry does not list them as web browsers.
const KNOWN_BROWSERS: &[(&str, &str)] = &[
    ("chrome.exe", "Google Chrome"),
    ("msedge.exe", "Microsoft Edge"),
    ("firefox.exe", "Firefox"),
    ("brave.exe", "Brave"),
    ("opera.exe", "Opera"),
    ("vivaldi.exe", "Vivaldi"),
    ("arc.exe", "Arc"),
    ("zen.exe", "Zen"),
    ("duckduckgo.exe", "DuckDuckGo"),
    ("librewolf.exe", "LibreWolf"),
    ("waterfox.exe", "Waterfox"),
    ("floorp.exe", "Floorp"),
    ("thorium.exe", "Thorium"),
    ("iexplore.exe", "Internet Explorer"),
];

/// The display name of a built-in known browser executable path or file name. The
/// service uses it to check a browser before it closes one; registry-only browsers
/// are not included.
pub fn known_browser_name(path: &str) -> Option<&'static str> {
    let exe = file_name(path);
    KNOWN_BROWSERS
        .iter()
        .find(|(known, _)| *known == exe)
        .map(|(_, name)| *name)
}

#[derive(Debug)]
pub(crate) struct BrowserSet {
    names: HashMap<String, String>,
}

impl Default for BrowserSet {
    fn default() -> Self {
        let mut set = Self {
            names: HashMap::new(),
        };
        for (exe, name) in KNOWN_BROWSERS {
            set.names.insert((*exe).to_string(), (*name).to_string());
        }
        set
    }
}

impl BrowserSet {
    /// Adds the program from a registry `shell\open\command` value. Hard Pause itself is
    /// never a browser. Known browsers keep their names.
    pub(crate) fn add_command(&mut self, command: &str, name: Option<&str>) {
        let Some(exe) = command_executable(command).map(file_name) else {
            return;
        };
        if !exe.ends_with(".exe") || exe.starts_with("hard-pause") || exe.starts_with("hardpause") {
            return;
        }
        let fallback = || exe.trim_end_matches(".exe").to_string();
        let name = name
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map_or_else(fallback, str::to_string);
        self.names.entry(exe).or_insert(name);
    }

    /// The display name of a browser executable path or file name.
    pub(crate) fn name_of(&self, path: &str) -> Option<&str> {
        self.names.get(&file_name(path)).map(String::as_str)
    }
}

/// Lowercase file name of a Windows or Unix path.
pub(crate) fn file_name(path: &str) -> String {
    path.rsplit(['\\', '/'])
        .next()
        .unwrap_or(path)
        .to_lowercase()
}

/// The executable in a command line such as `"C:\x\chrome.exe" -- "%1"`.
pub(crate) fn command_executable(command: &str) -> Option<&str> {
    let command = command.trim();
    let path = if let Some(rest) = command.strip_prefix('"') {
        &rest[..rest.find('"')?]
    } else {
        let end = command
            .to_ascii_lowercase()
            .find(".exe")
            .map_or(command.len(), |index| index + 4);
        &command[..end]
    };
    let path = path.trim();
    (!path.is_empty()).then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_registry_commands() {
        assert_eq!(
            command_executable(
                r#""C:\Program Files\Google\Chrome\Application\chrome.exe" -- "%1""#
            ),
            Some(r"C:\Program Files\Google\Chrome\Application\chrome.exe")
        );
        assert_eq!(
            command_executable(r"C:\Program Files\Mozilla Firefox\firefox.exe -osint -url %1"),
            Some(r"C:\Program Files\Mozilla Firefox\firefox.exe")
        );
        assert_eq!(command_executable("\"unterminated"), None);
        assert_eq!(command_executable("  "), None);
    }

    #[test]
    fn names_known_browsers_only() {
        assert_eq!(
            known_browser_name(r"C:\Program Files\Microsoft\Edge\Application\MSEDGE.EXE"),
            Some("Microsoft Edge")
        );
        assert_eq!(known_browser_name(r"C:\Windows\notepad.exe"), None);
    }

    #[test]
    fn builds_the_browser_set() {
        let mut set = BrowserSet::default();
        assert_eq!(
            set.name_of(r"C:\Program Files\Google\Chrome\Application\CHROME.EXE"),
            Some("Google Chrome")
        );
        set.add_command(
            r#""C:\Apps\Mullvad\mullvadbrowser.exe" "%1""#,
            Some("Mullvad Browser"),
        );
        set.add_command(r#""C:\Apps\Odd\odd.exe" "%1""#, None);
        set.add_command(
            r#""C:\Program Files\Hard Pause\hard-pause-app.exe" "%1""#,
            Some("Hard Pause"),
        );
        set.add_command(r#""C:\x\chrome.exe""#, Some("Other"));
        set.add_command(r"C:\Windows\notepad.com", Some("No"));
        assert_eq!(set.name_of("mullvadbrowser.exe"), Some("Mullvad Browser"));
        assert_eq!(set.name_of("ODD.exe"), Some("odd"));
        assert_eq!(set.name_of("hard-pause-app.exe"), None);
        assert_eq!(set.name_of("chrome.exe"), Some("Google Chrome"));
        assert_eq!(set.name_of("Firefox.exe"), Some("Firefox"));
        assert_eq!(set.name_of("notepad.com"), None);
    }
}
