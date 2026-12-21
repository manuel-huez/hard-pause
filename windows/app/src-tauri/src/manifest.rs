//! The release `latest.json` (Tauri updater format) and the URLs updates may come from.

use serde::Deserialize;
use std::collections::HashMap;
use url::Url;

pub const MANIFEST_URL: &str =
    "https://github.com/manuel-huez/hard-pause/releases/latest/download/latest.json";
pub const PLATFORM: &str = "windows-x86_64";
pub const MAXIMUM_MANIFEST_BYTES: usize = 256 * 1024;
/// The service accepts installers up to this size.
pub const MAXIMUM_INSTALLER_BYTES: usize = 256 * 1024 * 1024;
const MAXIMUM_SIGNATURE_BYTES: usize = 4 * 1024;
const RELEASES_PATH: &str = "/manuel-huez/hard-pause/releases/";
/// Hosts GitHub sends release downloads to.
const ASSET_HOSTS: [&str; 2] = [
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];

#[derive(Deserialize)]
struct Manifest {
    version: String,
    platforms: HashMap<String, Platform>,
}

#[derive(Deserialize)]
struct Platform {
    signature: String,
    url: String,
}

/// A newer release for this platform.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub version: String,
    pub url: Url,
    /// The installer file name, `HardPause_<version>_x64-setup.exe`. The service accepts
    /// only this name.
    pub file_name: String,
    pub signature: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ManifestError {
    Invalid(&'static str),
}

impl std::fmt::Display for ManifestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self::Invalid(detail) = self;
        write!(f, "The update information is invalid: {detail}.")
    }
}

fn version(value: &str) -> Option<semver::Version> {
    semver::Version::parse(value.trim().trim_start_matches('v')).ok()
}

/// The release in `data` if it is newer than `installed`, `None` if not.
pub fn parse(data: &[u8], installed: &str) -> Result<Option<Release>, ManifestError> {
    if data.len() > MAXIMUM_MANIFEST_BYTES {
        return Err(ManifestError::Invalid("it is too large"));
    }
    let manifest: Manifest =
        serde_json::from_slice(data).map_err(|_| ManifestError::Invalid("it cannot be read"))?;
    let offered = version(&manifest.version).ok_or(ManifestError::Invalid("bad version"))?;
    let installed = version(installed).ok_or(ManifestError::Invalid("unknown app version"))?;
    if offered <= installed {
        return Ok(None);
    }
    let platform = manifest
        .platforms
        .get(PLATFORM)
        .ok_or(ManifestError::Invalid("no Windows installer"))?;
    let signature = platform.signature.trim();
    if signature.is_empty() || signature.len() > MAXIMUM_SIGNATURE_BYTES {
        return Err(ManifestError::Invalid("bad signature"));
    }
    let url = Url::parse(&platform.url).map_err(|_| ManifestError::Invalid("bad URL"))?;
    let file_name = installer_file_name(&url).ok_or(ManifestError::Invalid("bad URL"))?;
    if file_name != format!("HardPause_{offered}_x64-setup.exe") {
        return Err(ManifestError::Invalid(
            "the installer name or version is unexpected",
        ));
    }
    Ok(Some(Release {
        version: offered.to_string(),
        url,
        file_name,
        signature: signature.to_owned(),
    }))
}

/// The file name of a release installer URL on this repository's GitHub releases.
fn installer_file_name(url: &Url) -> Option<String> {
    let path = url.path();
    if url.scheme() != "https"
        || url.host_str() != Some("github.com")
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !path.starts_with(&format!("{RELEASES_PATH}download/"))
    {
        return None;
    }
    path.rsplit('/').next().map(str::to_owned)
}

/// Redirects allowed while downloading the manifest or installer: this repository's release
/// pages on github.com, and GitHub's release asset hosts. All over https, on the default port.
pub fn allowed_redirect(url: &Url) -> bool {
    if url.scheme() != "https"
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return false;
    }
    match url.host_str() {
        Some("github.com") => url.path().starts_with(RELEASES_PATH),
        Some(host) => ASSET_HOSTS.contains(&host),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(version: &str, url: &str) -> Vec<u8> {
        serde_json::json!({
            "version": version,
            "notes": "",
            "pub_date": "2026-12-01T00:00:00Z",
            "platforms": {
                "windows-x86_64": { "signature": "c2ln", "url": url },
                "darwin-aarch64": { "signature": "x", "url": "https://example.com/x" }
            }
        })
        .to_string()
        .into_bytes()
    }

    const URL: &str = "https://github.com/manuel-huez/hard-pause/releases/download/v0.3.0/HardPause_0.3.0_x64-setup.exe";

    #[test]
    fn offers_only_newer_releases() {
        let release = parse(&manifest("v0.3.0", URL), "0.2.41").unwrap().unwrap();
        assert_eq!(release.version, "0.3.0");
        assert_eq!(release.file_name, "HardPause_0.3.0_x64-setup.exe");
        assert_eq!(release.signature, "c2ln");
        assert_eq!(parse(&manifest("0.3.0", URL), "0.3.0"), Ok(None));
        assert_eq!(parse(&manifest("0.2.0", URL), "0.3.0"), Ok(None));
    }

    #[test]
    fn rejects_unexpected_installers() {
        for url in [
            "http://github.com/manuel-huez/hard-pause/releases/download/v0.3.0/HardPause_0.3.0_x64-setup.exe",
            "https://github.com/other/hard-pause/releases/download/v0.3.0/HardPause_0.3.0_x64-setup.exe",
            "https://example.com/manuel-huez/hard-pause/releases/download/v0.3.0/HardPause_0.3.0_x64-setup.exe",
            "https://github.com/manuel-huez/hard-pause/releases/download/v0.3.0/HardPause_0.3.0_x64.msi",
            "https://github.com/manuel-huez/hard-pause/releases/download/v0.3.0/HardPause_0.3.0_x64-setup.exe?x=1",
            "https://github.com/manuel-huez/hard-pause/releases/download/v0.3.0/HardPause_0.4.0_x64-setup.exe",
            "https://github.com/manuel-huez/hard-pause/releases/download/v0.3.0/Hard.Pause_0.3.0_x64-setup.exe",
            "https://github.com/manuel-huez/hard-pause/releases/download/v0.3.0/Other_0.3.0_x64-setup.exe",
            "https://github.com/manuel-huez/hard-pause/releases/download/v0.3.0/HardPause_0.3.0_arm64-setup.exe",
        ] {
            assert!(parse(&manifest("0.3.0", url), "0.2.41").is_err(), "{url}");
        }
        assert!(parse(b"{}", "0.2.41").is_err());
        assert!(parse(&vec![b' '; MAXIMUM_MANIFEST_BYTES + 1], "0.2.41").is_err());
    }

    #[test]
    fn allows_only_release_redirects() {
        for url in [
            "https://github.com/manuel-huez/hard-pause/releases/download/v0.3.0/latest.json",
            "https://objects.githubusercontent.com/github-production-release-asset/1",
            "https://release-assets.githubusercontent.com/github-production-release-asset/1",
        ] {
            assert!(allowed_redirect(&Url::parse(url).unwrap()), "{url}");
        }
        for url in [
            "http://objects.githubusercontent.com/a",
            "https://objects.githubusercontent.com:8443/a",
            "https://github.com/other/repo/releases/download/x",
            "https://evil.example/a",
        ] {
            assert!(!allowed_redirect(&Url::parse(url).unwrap()), "{url}");
        }
    }
}
