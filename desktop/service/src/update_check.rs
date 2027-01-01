//! Checks an update installer before the service runs it: its file name, a minisign
//! (Ed25519) signature from the release key that names the same file, and a newer version.

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use hard_pause_engine::Error;
use minisign_verify::{PublicKey, Signature};

/// The release update key, in the Tauri updater format, set when the service is built.
pub const PUBLIC_KEY: Option<&str> = option_env!("HARD_PAUSE_UPDATE_PUBKEY");
pub const MAXIMUM_INSTALLER_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(pub u64, pub u64, pub u64);

impl Version {
    /// `1.2.3`, optionally followed by `-` or `+` and a suffix that is ignored.
    pub fn parse(value: &str) -> Option<Self> {
        let core = value.split(['-', '+']).next()?;
        let mut parts = core.split('.').map(|part| {
            (!part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
                .then(|| part.parse::<u64>().ok())
                .flatten()
        });
        let version = Self(parts.next()??, parts.next()??, parts.next()??);
        parts.next().is_none().then_some(version)
    }
}

const INSTALLER_PREFIX: &str = "HardPause_";
#[cfg(not(test))]
use hard_pause_desktop::update::INSTALLER_SUFFIX;
/// The signed test file has this name.
#[cfg(test)]
const INSTALLER_SUFFIX: &str = "_x64-setup.exe";

/// The version in a release installer name, `HardPause_<version>_x64-setup.exe`,
/// `HardPause_<version>_macos.zip` or `HardPause_<version>_amd64.deb`.
pub fn installer_version(file_name: &str) -> Option<Version> {
    let version = file_name
        .strip_prefix(INSTALLER_PREFIX)?
        .strip_suffix(INSTALLER_SUFFIX)?;
    let allowed = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'+');
    if !version.bytes().all(allowed) {
        return None;
    }
    Version::parse(version)
}

/// Verifies `installer`, saved as `file_name`, against `signature` (base64 of the minisign
/// signature file, as in the release `latest.json`). The signed file name must be
/// `file_name`, and its version must be newer than `installed`.
pub fn verify_installer(
    public_key: &str,
    signature: &str,
    file_name: &str,
    installer: &[u8],
    installed: &str,
) -> Result<Version, Error> {
    let public_key = decode_text(public_key)
        .and_then(|text| PublicKey::decode(&text).ok())
        .or_else(|| PublicKey::from_base64(public_key.trim()).ok())
        .ok_or_else(|| rejected("the update key is invalid"))?;
    let signature = decode_text(signature)
        .and_then(|text| Signature::decode(&text).ok())
        .ok_or_else(|| rejected("the update signature is invalid"))?;
    public_key
        .verify(installer, &signature, true)
        .map_err(|_| rejected("the update signature does not match"))?;
    if signed_file(signature.trusted_comment()) != Some(file_name) {
        return Err(rejected("the update signature names another file"));
    }
    let offered = installer_version(file_name)
        .ok_or_else(|| rejected("the update file name has no version"))?;
    let installed =
        Version::parse(installed).ok_or_else(|| rejected("the installed version is unknown"))?;
    if offered <= installed {
        return Err(rejected(
            "the update is not newer than the installed version",
        ));
    }
    Ok(offered)
}

/// The signed file name, such as `HardPause_0.3.0_x64-setup.exe` from
/// `timestamp:1\tfile:HardPause_0.3.0_x64-setup.exe`.
fn signed_file(trusted_comment: &str) -> Option<&str> {
    trusted_comment
        .split('\t')
        .find_map(|field| field.strip_prefix("file:"))
}

fn decode_text(value: &str) -> Option<String> {
    let value = value.trim();
    if value.starts_with("untrusted comment:") {
        return Some(value.to_owned());
    }
    String::from_utf8(STANDARD.decode(value).ok()?).ok()
}

fn rejected(detail: &str) -> Error {
    Error::Invalid(format!("The update was rejected: {detail}."))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Test key and signature made for these tests; the trusted comment names
    // `HardPause_0.3.0_x64-setup.exe` and the signed bytes are `installer bytes`.
    const KEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IDA4MDcwNjA1MDQwMzAyMDEKUldRQkFnTUVCUVlIQ0FPaEI3L3p6aEMrSFhEZEdPZEx3SmxuNU5Zd202VU5YeDNjaG1RU1ZURzQK";
    const SIGNATURE: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVRQkFnTUVCUVlIQ05vMU9RTFpsRUVqb1NZSUgwQWoxaWJ6dytEUXFkdDd3SGVRbTI0MjdyTkxWeHRhODVWNGwyRGpwbnRZRUFiNFM4ZW1pRWgwdVpzUWdFeTBGMnNGSVFVPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzAwMDAwMDAwCWZpbGU6SGFyZFBhdXNlXzAuMy4wX3g2NC1zZXR1cC5leGUKNittYmh6a0RhZjBmemYrTjluMjk3UkROMVBIbS92UVVWbVdCd05MdnZiTlJEUzUvV2piREdnSENUemx6TnlKTjlDUWZvWi9SZ2xiQXliKzFnZTlRQ0E9PQo=";
    const RAW_KEY: &str = "RWQBAgMEBQYHCAOhB7/zzhC+HXDdGOdLwJln5NYwm6UNXx3chmQSVTG4";
    const FILE: &str = "HardPause_0.3.0_x64-setup.exe";

    #[test]
    fn accepts_a_newer_signed_installer() {
        assert_eq!(
            verify_installer(KEY, SIGNATURE, FILE, b"installer bytes", "0.2.41"),
            Ok(Version(0, 3, 0))
        );
        assert_eq!(
            verify_installer(RAW_KEY, SIGNATURE, FILE, b"installer bytes", "0.2.99-dev"),
            Ok(Version(0, 3, 0))
        );
    }

    #[test]
    fn rejects_changed_old_or_unsigned_installers() {
        let code = |result: Result<Version, Error>| result.unwrap_err().to_string();
        assert!(code(verify_installer(
            KEY,
            SIGNATURE,
            FILE,
            b"installer bytez",
            "0.2.41"
        ))
        .contains("does not match"));
        assert!(code(verify_installer(
            KEY,
            SIGNATURE,
            FILE,
            b"installer bytes",
            "0.3.0"
        ))
        .contains("not newer"));
        assert!(code(verify_installer(
            KEY,
            SIGNATURE,
            "HardPause_0.4.0_x64-setup.exe",
            b"installer bytes",
            "0.2.41"
        ))
        .contains("another file"));
        assert!(code(verify_installer(
            KEY,
            "bm9wZQ==",
            FILE,
            b"installer bytes",
            "0.2.41"
        ))
        .contains("signature is invalid"));
        assert!(code(verify_installer(
            "nope",
            SIGNATURE,
            FILE,
            b"installer bytes",
            "0.2.41"
        ))
        .contains("key is invalid"));
    }

    #[test]
    fn parses_versions() {
        assert_eq!(Version::parse("1.2.3"), Some(Version(1, 2, 3)));
        assert_eq!(Version::parse("1.2.3-beta.1"), Some(Version(1, 2, 3)));
        assert_eq!(Version::parse("1.2"), None);
        assert_eq!(Version::parse("1.2.3.4"), None);
        assert_eq!(Version::parse("x64-setup.exe"), None);
        assert_eq!(
            signed_file("timestamp:1\tfile:HardPause_10.0.1_x64-setup.exe"),
            Some("HardPause_10.0.1_x64-setup.exe")
        );
        assert_eq!(signed_file("timestamp:1"), None);
        assert_eq!(
            installer_version("HardPause_10.0.1-beta.2_x64-setup.exe"),
            Some(Version(10, 0, 1))
        );
        assert_eq!(installer_version("HardPause_1.2_x64-setup.exe"), None);
        assert_eq!(installer_version("Other_1.2.3_x64-setup.exe"), None);
        assert_eq!(installer_version("HardPause_1.2.3_x64-setup.exe.bak"), None);
        assert_eq!(installer_version("HardPause_1.2.3\\x_x64-setup.exe"), None);
    }
}
