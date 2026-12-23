//! The release this binary belongs to. Release builds set `HARD_PAUSE_RELEASE_VERSION`
//! and `HARD_PAUSE_RELEASE_BUILD`; local builds use the crate version.

pub const VERSION: &str = match option_env!("HARD_PAUSE_RELEASE_VERSION") {
    Some(version) => version,
    None => env!("CARGO_PKG_VERSION"),
};

pub const BUILD: &str = match option_env!("HARD_PAUSE_RELEASE_BUILD") {
    Some(build) => build,
    None => "?",
};

/// `<version> (<build>)`, like the Mac `ReleaseVersion.description`.
pub fn description() -> String {
    format!("{VERSION} ({BUILD})")
}
