//! Code signatures. The service trusts ONLY programs that its own developer team signed.

use std::path::Path;
use std::str::FromStr as _;

use core_foundation::base::{CFType, TCFType as _};
use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
use core_foundation::string::{CFString, CFStringRef};
use core_foundation::url::CFURL;
use hard_pause_desktop::names::{APP_IDENTIFIER, CLI_IDENTIFIER, SERVICE_IDENTIFIER};
use security_framework::os::macos::code_signing::{Flags, SecRequirement, SecStaticCode};

#[link(name = "Security", kind = "framework")]
extern "C" {
    static kSecCodeInfoTeamIdentifier: CFStringRef;
    fn SecCodeCopySigningInformation(
        code: *const std::ffi::c_void,
        flags: u32,
        information: *mut CFDictionaryRef,
    ) -> i32;
}
/// `kSecCSSigningInformation`.
const SIGNING_INFORMATION: u32 = 1 << 1;

/// The certificate hash of end-to-end test builds, which have no Apple certificate. Release
/// builds NEVER set it.
const TEST_SIGNER: Option<&str> = option_env!("HARD_PAUSE_TEST_SIGNER");

/// The developer team that signed a program or app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Team(String);

impl Team {
    /// The team of this program. An unsigned program has none.
    pub fn own() -> Result<Self, String> {
        let exe = std::env::current_exe().map_err(|error| error.to_string())?;
        Self::of(&exe, SERVICE_IDENTIFIER)
    }

    /// Verifies the program at `path` completely, with every nested file, and returns its
    /// team.
    pub fn of(path: &Path, identifier: &str) -> Result<Self, String> {
        let code = static_code(path)?;
        let team = match TEST_SIGNER {
            Some(_) => "test".to_owned(),
            None => team_identifier(&code).ok_or("the program has no developer team")?,
        };
        let team = Self(team);
        verify(&code, &team.requirement(&[identifier]))?;
        Ok(team)
    }

    fn requirement(&self, identifiers: &[&str]) -> String {
        let identifiers: Vec<String> = identifiers
            .iter()
            .map(|identifier| format!("identifier \"{identifier}\""))
            .collect();
        let signer = match TEST_SIGNER {
            Some(hash) => format!("certificate leaf = H\"{hash}\""),
            None => format!(
                "anchor apple generic and certificate leaf[subject.OU] = \"{}\"",
                self.0
            ),
        };
        format!("{signer} and ({})", identifiers.join(" or "))
    }

    pub fn app(&self) -> String {
        self.requirement(&[APP_IDENTIFIER])
    }

    pub fn app_or_cli(&self) -> String {
        self.requirement(&[APP_IDENTIFIER, CLI_IDENTIFIER])
    }

    pub fn service(&self) -> String {
        self.requirement(&[SERVICE_IDENTIFIER])
    }
}

fn static_code(path: &Path) -> Result<SecStaticCode, String> {
    CFURL::from_path(path, path.is_dir())
        .ok_or_else(|| "the program path is invalid".to_owned())
        .and_then(|url| {
            SecStaticCode::from_path(&url, Flags::NONE).map_err(|error| error.to_string())
        })
}

fn verify(code: &SecStaticCode, requirement: &str) -> Result<(), String> {
    let requirement = SecRequirement::from_str(requirement).map_err(|error| error.to_string())?;
    code.check_validity(
        Flags::STRICT_VALIDATE | Flags::CHECK_NESTED_CODE | Flags::CHECK_ALL_ARCHITECTURES,
        &requirement,
    )
    .map_err(|error| format!("the code signature is not valid: {error}"))
}

fn team_identifier(code: &SecStaticCode) -> Option<String> {
    let mut information: CFDictionaryRef = std::ptr::null();
    // SAFETY: a live code object and a valid out pointer; the dictionary is owned below.
    let information: CFDictionary<CFString, CFType> = unsafe {
        let status = SecCodeCopySigningInformation(
            code.as_CFTypeRef(),
            SIGNING_INFORMATION,
            &mut information,
        );
        if status != 0 || information.is_null() {
            return None;
        }
        CFDictionary::wrap_under_create_rule(information)
    };
    // SAFETY: a constant string of the Security framework.
    let key = unsafe { CFString::wrap_under_get_rule(kSecCodeInfoTeamIdentifier) };
    let team = information.find(&key)?.downcast::<CFString>()?.to_string();
    // The team becomes part of a requirement, so it must be a plain word.
    (!team.is_empty() && team.bytes().all(|byte| byte.is_ascii_alphanumeric())).then_some(team)
}
