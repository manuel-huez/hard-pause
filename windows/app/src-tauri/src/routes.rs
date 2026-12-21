//! `hardpause://` links and the `navigate` event they send to the UI.

use serde::Serialize;
use url::Url;

/// The `navigate` event payload: `{ pane, action? }`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Navigate {
    pub pane: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<&'static str>,
}

impl Navigate {
    pub const HOME: Self = Self {
        pane: "home",
        action: None,
    };
    pub const CHECK_FOR_UPDATES: Self = Self {
        pane: "home",
        action: Some("check-for-updates"),
    };
    pub const SETTINGS: Self = Self {
        pane: "settings",
        action: None,
    };
}

/// The route of a `hardpause://` link, or `None` for any other link.
///
/// - `hardpause://check-for-updates`: Home, then check for updates.
/// - `hardpause://browser-access/<id>`: Settings. No user, password, query or fragment.
/// - `hardpause://restore-screen-time`: Home. Windows has no Screen Time.
pub fn route(link: &str) -> Option<Navigate> {
    let url = Url::parse(link).ok()?;
    if url.scheme() != "hardpause"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    let path: Vec<&str> = url
        .path()
        .split('/')
        .filter(|part| !part.is_empty())
        .collect();
    match (url.host_str()?, path.as_slice()) {
        ("check-for-updates", []) => Some(Navigate::CHECK_FOR_UPDATES),
        ("restore-screen-time", []) => Some(Navigate::HOME),
        ("browser-access", [id]) if !id.is_empty() => Some(Navigate::SETTINGS),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_known_links_only() {
        assert_eq!(
            route("hardpause://check-for-updates"),
            Some(Navigate::CHECK_FOR_UPDATES)
        );
        assert_eq!(
            route("hardpause://browser-access/accessibility"),
            Some(Navigate::SETTINGS)
        );
        assert_eq!(
            route("hardpause://restore-screen-time"),
            Some(Navigate::HOME)
        );
        for rejected in [
            "hardpause://browser-access",
            "hardpause://browser-access/a/b",
            "hardpause://browser-access/a?x=1",
            "hardpause://browser-access/a#x",
            "hardpause://user:pw@browser-access/a",
            "hardpause://check-for-updates/now",
            "https://check-for-updates",
            "hardpause://other",
            "not a url",
        ] {
            assert_eq!(route(rejected), None, "{rejected}");
        }
        assert_eq!(
            serde_json::to_string(&Navigate::CHECK_FOR_UPDATES).unwrap(),
            r#"{"pane":"home","action":"check-for-updates"}"#
        );
        assert_eq!(
            serde_json::to_string(&Navigate::SETTINGS).unwrap(),
            r#"{"pane":"settings"}"#
        );
    }
}
