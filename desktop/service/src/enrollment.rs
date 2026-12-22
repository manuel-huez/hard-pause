//! `%ProgramData%\HardPause\enrollment-v1.json`: the user and programs the service accepts.

use serde::{Deserialize, Serialize};

pub const SCHEMA_VERSION: i64 = 1;
pub const MAXIMUM_CLIENTS: usize = 8;
pub const MAXIMUM_BYTES: usize = 128 * 1024;
const MAXIMUM_PATH_CHARACTERS: usize = 32_767;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ApprovedClient {
    pub path: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Enrollment {
    pub schema_version: i64,
    #[serde(rename = "enrolledSID")]
    pub enrolled_sid: String,
    /// The first client is the app. The update pipe accepts only the app.
    pub approved_clients: Vec<ApprovedClient>,
}

impl Enrollment {
    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        if bytes.is_empty() || bytes.len() > MAXIMUM_BYTES {
            return Err("the enrollment file has an invalid size".to_owned());
        }
        let enrollment: Self = serde_json::from_slice(bytes)
            .map_err(|error| format!("the enrollment file is invalid: {error}"))?;
        enrollment.validate()?;
        Ok(enrollment)
    }

    pub fn encode(&self) -> Vec<u8> {
        hard_pause_engine::json::encode_sorted(self).expect("the enrollment always encodes")
    }

    /// A new enrollment for `sid`, or the existing user with new clients. Changing the
    /// enrolled user is not possible here.
    pub fn merge(
        existing: Option<&Self>,
        sid: Option<&str>,
        approved_clients: Vec<ApprovedClient>,
    ) -> Result<Self, String> {
        let enrolled_sid = match (existing, sid) {
            (Some(existing), Some(sid)) if !existing.enrolled_sid.eq_ignore_ascii_case(sid) => {
                return Err("Hard Pause is already enrolled for another user.".to_owned())
            }
            (Some(existing), _) => existing.enrolled_sid.clone(),
            (None, Some(sid)) => sid.to_ascii_uppercase(),
            (None, None) => return Err("The first install needs --enroll-sid.".to_owned()),
        };
        let enrollment = Self {
            schema_version: SCHEMA_VERSION,
            enrolled_sid,
            approved_clients,
        };
        enrollment.validate()?;
        Ok(enrollment)
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != SCHEMA_VERSION {
            return Err("the enrollment schema is not supported".to_owned());
        }
        if !is_user_sid(&self.enrolled_sid) {
            return Err("the enrolled user SID is invalid".to_owned());
        }
        if self.approved_clients.is_empty() || self.approved_clients.len() > MAXIMUM_CLIENTS {
            return Err(format!(
                "the enrollment needs 1 to {MAXIMUM_CLIENTS} approved clients"
            ));
        }
        for (index, client) in self.approved_clients.iter().enumerate() {
            if !is_executable_path(&client.path) {
                return Err("an approved client path is invalid".to_owned());
            }
            if self.approved_clients[..index]
                .iter()
                .any(|other| same_path(&other.path, &client.path))
            {
                return Err("an approved client is listed twice".to_owned());
            }
        }
        Ok(())
    }

    /// The index of the approved client at `path`. Index 0 is the app.
    pub fn client_index(&self, path: &str) -> Option<usize> {
        self.approved_clients
            .iter()
            .position(|client| same_path(&client.path, path))
    }
}

/// A local or Microsoft Entra user SID: `S-1-5-21-a-b-c-rid` or `S-1-12-1-a-b-c-d`.
pub fn is_user_sid(value: &str) -> bool {
    let parts: Vec<&str> = value.split('-').collect();
    let numeric = |parts: &[&str]| {
        parts.iter().all(|part| {
            !part.is_empty()
                && part.len() <= 10
                && part.bytes().all(|byte| byte.is_ascii_digit())
                && part.parse::<u32>().is_ok()
        })
    };
    match parts.as_slice() {
        ["S" | "s", "1", "5", "21", rest @ ..] => rest.len() == 4 && numeric(rest),
        ["S" | "s", "1", "12", "1", rest @ ..] => rest.len() == 4 && numeric(rest),
        _ => false,
    }
}

/// Windows paths compare without case.
pub fn same_path(left: &str, right: &str) -> bool {
    left.to_lowercase() == right.to_lowercase()
}

/// True if `path` is a file directly or indirectly inside `dir`.
pub fn is_inside(dir: &str, path: &str) -> bool {
    let dir = dir.trim_end_matches('\\').to_lowercase();
    path.to_lowercase()
        .strip_prefix(&dir)
        .is_some_and(|rest| rest.starts_with('\\') && rest.len() > 1)
}

/// An absolute `X:\...\name.exe` path without `.` or `..` parts.
fn is_executable_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    path.chars().count() <= MAXIMUM_PATH_CHARACTERS
        && bytes.len() > 7
        && bytes[0].is_ascii_alphabetic()
        && &bytes[1..3] == b":\\"
        && !path.contains('/')
        && !path.contains('\0')
        && path.to_lowercase().ends_with(".exe")
        && path[3..]
            .split('\\')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

#[cfg(test)]
mod tests {
    use super::*;

    const APP: &str = r"C:\Program Files\Hard Pause\hard-pause-app.exe";
    const CLI: &str = r"C:\Program Files\Hard Pause\hard-pause.exe";

    fn client(path: &str) -> ApprovedClient {
        ApprovedClient {
            path: path.to_owned(),
        }
    }

    #[test]
    fn validates_user_sids() {
        assert!(is_user_sid("S-1-5-21-3623811015-3361044348-30300820-1013"));
        assert!(is_user_sid("S-1-12-1-1-2-3-4"));
        assert!(!is_user_sid("S-1-5-18"));
        assert!(!is_user_sid("S-1-5-32-544"));
        assert!(!is_user_sid("S-1-5-21-1-2-3"));
        assert!(!is_user_sid("S-1-5-21-1-2-3-4294967296"));
        assert!(!is_user_sid("S-1-5-21-1-2-3-+4"));
    }

    #[test]
    fn merges_and_round_trips() {
        let first = Enrollment::merge(
            None,
            Some("s-1-5-21-1-2-3-1001"),
            vec![client(APP), client(CLI)],
        )
        .unwrap();
        assert_eq!(first.enrolled_sid, "S-1-5-21-1-2-3-1001");
        assert_eq!(Enrollment::decode(&first.encode()).unwrap(), first);
        assert_eq!(first.client_index(&APP.to_uppercase()), Some(0));
        assert_eq!(first.client_index(r"C:\Other\hard-pause.exe"), None);

        let update = Enrollment::merge(Some(&first), None, vec![client(APP)]).unwrap();
        assert_eq!(update.enrolled_sid, first.enrolled_sid);
        assert!(
            Enrollment::merge(Some(&first), Some("S-1-5-21-1-2-3-1002"), vec![client(APP)])
                .is_err()
        );
        assert!(Enrollment::merge(None, None, vec![client(APP)]).is_err());
    }

    #[test]
    fn rejects_invalid_files() {
        assert!(Enrollment::decode(b"").is_err());
        assert!(Enrollment::decode(br#"{"schemaVersion":1}"#).is_err());
        let with = |clients: Vec<ApprovedClient>| {
            Enrollment::merge(None, Some("S-1-5-21-1-2-3-4"), clients)
        };
        assert!(with(vec![]).is_err());
        assert!(with(vec![client(APP), client(&APP.to_uppercase())]).is_err());
        assert!(with(vec![client(r"C:\a\..\b.exe")]).is_err());
        assert!(with(vec![client(r"relative\app.exe")]).is_err());
        assert!(with(vec![client(r"C:\app.dll")]).is_err());
        assert!(with((0..9).map(|n| client(&format!(r"C:\a\{n}.exe"))).collect()).is_err());
        let extra = br#"{"schemaVersion":1,"enrolledSID":"S-1-5-21-1-2-3-4","approvedClients":[{"path":"C:\\a\\b.exe"}],"x":1}"#;
        assert!(Enrollment::decode(extra).is_err());
    }

    #[test]
    fn checks_folders() {
        assert!(is_inside(r"C:\Program Files\Hard Pause", APP));
        assert!(is_inside(r"c:\program files\hard pause\", APP));
        assert!(!is_inside(r"C:\Program Files\Hard", APP));
        assert!(!is_inside(
            r"C:\Program Files\Hard Pause",
            r"C:\Program Files\Hard Pause\"
        ));
    }
}
