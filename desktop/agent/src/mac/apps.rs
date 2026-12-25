//! Installed and running browsers.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use objc2_app_kit::{NSRunningApplication, NSWorkspace};
use objc2_foundation::{NSBundle, NSString, NSURL};

use crate::checker::Front;

use super::process;

const CACHE_FOR: Duration = Duration::from_secs(30);

/// Covered even if Launch Services no longer lists them as able to open web links.
const KNOWN_BROWSERS: &[&str] = &[
    "com.apple.Safari",
    "com.apple.SafariTechnologyPreview",
    "com.google.Chrome",
    "com.google.Chrome.canary",
    "org.chromium.Chromium",
    "com.microsoft.edgemac",
    "com.brave.Browser",
    "company.thebrowser.Browser",
    "com.vivaldi.Vivaldi",
    "com.operasoftware.Opera",
    "org.mozilla.firefox",
    "org.mozilla.firefoxdeveloperedition",
    "org.mozilla.nightly",
    "com.kagi.kagimacOS",
    "app.zen-browser.zen",
    "com.duckduckgo.macos.browser",
];

static BROWSERS: Mutex<Option<(HashSet<String>, Instant)>> = Mutex::new(None);

/// AI apps such as T3 Code and Codex also open web links, but they are no browsers.
const DEVELOPER_TOOLS: &str = "public.app-category.developer-tools";

/// True for every known browser and every installed app that can open web links, except
/// developer tools and Hard Pause.
fn is_browser(identifier: &str) -> bool {
    if identifier.starts_with("org.hardpause.") {
        return false;
    }
    let mut cache = BROWSERS.lock().unwrap_or_else(PoisonError::into_inner);
    if cache
        .as_ref()
        .is_none_or(|(_, at)| at.elapsed() >= CACHE_FOR)
    {
        *cache = Some((discover(), Instant::now()));
    }
    cache
        .as_ref()
        .is_some_and(|(set, _)| set.contains(identifier))
}

fn discover() -> HashSet<String> {
    let handlers = NSURL::URLWithString(&NSString::from_str("https://example.com")).map(|probe| {
        NSWorkspace::sharedWorkspace()
            .URLsForApplicationsToOpenURL(&probe)
            .iter()
            .filter_map(|url| {
                let bundle = NSBundle::bundleWithURL(&url)?;
                let category = bundle
                    .objectForInfoDictionaryKey(&NSString::from_str("LSApplicationCategoryType"))
                    .and_then(|value| value.downcast::<NSString>().ok());
                if category.is_some_and(|category| category.to_string() == DEVELOPER_TOOLS) {
                    return None;
                }
                Some(bundle.bundleIdentifier()?.to_string())
            })
            .collect::<Vec<_>>()
    });
    handlers
        .unwrap_or_default()
        .into_iter()
        .chain(KNOWN_BROWSERS.iter().map(|id| (*id).to_string()))
        .collect()
}

pub(crate) fn front() -> Option<objc2::rc::Retained<NSRunningApplication>> {
    NSWorkspace::sharedWorkspace().frontmostApplication()
}

/// The app as a browser, if it is one.
pub(crate) fn browser(app: &NSRunningApplication) -> Option<Front> {
    if !is_browser(&app.bundleIdentifier()?.to_string()) {
        return None;
    }
    Some(Front {
        window: 0,
        process: process::identity(app.processIdentifier())?,
        name: app
            .localizedName()
            .map_or_else(|| "this browser".into(), |name| name.to_string()),
    })
}

pub(crate) fn running() -> Vec<Front> {
    NSWorkspace::sharedWorkspace()
        .runningApplications()
        .iter()
        .filter_map(|app| browser(&app))
        .collect()
}

pub(crate) fn bundle_path(pid: i32) -> Option<PathBuf> {
    let app = NSRunningApplication::runningApplicationWithProcessIdentifier(pid)?;
    Some(app.bundleURL()?.path()?.to_string().into())
}
