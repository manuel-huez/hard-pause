//! Administrator modes: install, uninstall and recovery, and the change to a new version.
//!
//! The service and the app run from a copy that only root can change. Its hosts entries and
//! IP rules stay in force while the service restarts.

use std::ffi::CString;
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use hard_pause_desktop::names::{
    control, data_dir, ADMIN_ENDPOINT, AGENT_GUIDANCE_FILE, APP_AGENT, APP_ENDPOINT,
    APP_IDENTIFIER, APP_JOB, CLI_IDENTIFIER, INSTALLED_APP, SERVICE_ENDPOINT, SERVICE_IDENTIFIER,
    SERVICE_JOB, SERVICE_NAME, TOOLS_DIR,
};
use hard_pause_desktop::xpc;
use hard_pause_engine::store::StateStore;
use plist::{Dictionary, Value};

use super::command;
use super::enrollment::{self, Enrollment};
use super::files;
use super::keeper;
use super::protection;
use super::signature::Team;
use crate::storage::{self, DataFiles};
use crate::Failure;

const START_TIMEOUT: Duration = Duration::from_secs(60);
const COPY_TIMEOUT: Duration = Duration::from_secs(120);

fn unavailable(error: impl std::fmt::Display) -> Failure {
    Failure::Unavailable(error.to_string())
}

fn require_root() -> Result<(), Failure> {
    // SAFETY: plain call without arguments.
    if unsafe { libc::geteuid() } == 0 {
        Ok(())
    } else {
        Err(Failure::Unavailable(
            "Run this command as an administrator, with sudo.".to_owned(),
        ))
    }
}

/// Reads both protected states without changing them. An install or an update stops when
/// this version cannot read them, so NO plan, wait or Screen Time code is lost.
pub fn check_state() -> Result<(), Failure> {
    let dir = data_dir();
    // A state that another service writes at this moment can look damaged once.
    let mut result = Ok(());
    for _ in 0..5 {
        result = StateStore::new(super::state_secrets(), DataFiles::new(dir.clone()))
            .load_read_only()
            .and_then(|_| protection::store(&dir).load_read_only().map(drop));
        if result.is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    result.map_err(|error| {
        Failure::Blocked(format!(
            "This version cannot read the saved plans, so nothing was changed: {error}"
        ))
    })
}

fn own_bundle() -> Result<PathBuf, Failure> {
    let exe = std::env::current_exe().map_err(unavailable)?;
    exe.ancestors()
        .nth(3)
        .filter(|bundle| bundle.extension().is_some_and(|it| it == "app"))
        .map(Path::to_owned)
        .ok_or_else(|| unavailable("The service is not in the Hard Pause app."))
}

pub fn program(bundle: &Path, name: &str) -> PathBuf {
    bundle.join("Contents/MacOS").join(name)
}

/// The version in the app's `Info.plist`.
pub fn version_of(bundle: &Path) -> Option<String> {
    Value::from_file(bundle.join("Contents/Info.plist"))
        .ok()?
        .as_dictionary()?
        .get("CFBundleShortVersionString")?
        .as_string()
        .map(str::to_owned)
}

/// A root-only folder beside the installed app that is removed in the end.
pub struct Staging(PathBuf);

impl Staging {
    pub fn new() -> Result<Self, String> {
        let tools = Path::new(TOOLS_DIR);
        for dir in tools.ancestors().take(2).collect::<Vec<_>>().iter().rev() {
            if let Err(error) = fs::create_dir(dir) {
                if error.kind() != std::io::ErrorKind::AlreadyExists {
                    return Err(format!("{}: {error}", dir.display()));
                }
            }
        }
        command::run("/usr/sbin/chown", &["root:wheel", TOOLS_DIR])?;
        command::run("/bin/chmod", &["755", TOOLS_DIR])?;
        let dir = tools.join(format!(".staged-{}", uuid::Uuid::new_v4()));
        files::prepare_dir(&dir).map_err(|error| error.to_string())?;
        Ok(Self(dir))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    pub fn app(&self) -> PathBuf {
        self.0.join("HardPause.app")
    }

    /// Makes the staged app root-owned, then checks that `team` signed all of it.
    pub fn verify(&self, team: &Team) -> Result<(), String> {
        let app = self.app();
        let path = app.to_string_lossy();
        command::run("/usr/sbin/chown", &["-RhP", "root:wheel", &path])?;
        command::run("/bin/chmod", &["-RP", "u=rwX,go=rX", &path])?;
        let service = program(&app, SERVICE_IDENTIFIER);
        if Team::of(&app, APP_IDENTIFIER)? == *team
            && Team::of(&service, SERVICE_IDENTIFIER)? == *team
        {
            Ok(())
        } else {
            Err("another developer signed this app".to_owned())
        }
    }

    /// Exchanges the staged and the installed app. The other one is then in the staging
    /// folder. Call it again to go back.
    pub fn swap(&self) -> Result<(), String> {
        let installed = Path::new(INSTALLED_APP);
        if !installed.exists() {
            return fs::rename(self.app(), installed).map_err(|error| error.to_string());
        }
        let staged = CString::new(self.app().to_string_lossy().as_bytes());
        let target = CString::new(INSTALLED_APP);
        let (Ok(staged), Ok(target)) = (staged, target) else {
            return Err("the app path is invalid".to_owned());
        };
        // SAFETY: valid C strings.
        if unsafe { libc::renamex_np(staged.as_ptr(), target.as_ptr(), libc::RENAME_SWAP) } == 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error().to_string())
        }
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub fn install(uid: u32) -> Result<(), Failure> {
    require_root()?;
    let enrollment = Enrollment::new(uid);
    if uid == 0 || enrollment.name().is_none() {
        return Err(Failure::Usage(format!("{uid} is not a user of this Mac.")));
    }
    let dir = data_dir();
    if dir.exists() {
        let existing = enrollment::find(&dir).map_err(unavailable)?;
        if existing.is_some_and(|existing| existing != enrollment) {
            return Err(Failure::Blocked(
                "Hard Pause already protects another user of this Mac.".to_owned(),
            ));
        }
        check_state()?;
    }
    let team = Team::own().map_err(unavailable)?;
    let staging = Staging::new().map_err(unavailable)?;
    command::run_with(
        "/usr/bin/ditto",
        &[
            &own_bundle()?.to_string_lossy(),
            &staging.app().to_string_lossy(),
        ],
        &[],
        COPY_TIMEOUT,
    )
    .map_err(unavailable)?;
    staging.verify(&team).map_err(unavailable)?;

    files::prepare_dir(&dir).map_err(unavailable)?;
    enrollment::write(&dir, &enrollment).map_err(unavailable)?;
    let earlier_job = fs::read(SERVICE_JOB).ok();
    let had_app = Path::new(INSTALLED_APP).exists();
    staging.swap().map_err(unavailable)?;
    let started = write_jobs().and_then(|()| restart_service());
    if let Err(error) = started {
        // Put the earlier version back, so that protection continues.
        let mut restored = Vec::new();
        if had_app {
            restored.push(staging.swap());
        }
        if let Some(job) = earlier_job {
            restored.push(
                files::replace(Path::new(SERVICE_JOB), &job, 0o644)
                    .map_err(|error| error.to_string()),
            );
            restored.push(restart_job());
        }
        let problems: Vec<String> = restored.into_iter().filter_map(Result::err).collect();
        return Err(Failure::Unavailable(if problems.is_empty() {
            format!("The new version did not start, so the earlier one was put back: {error}")
        } else {
            format!(
                "The new version did not start ({error}) and the earlier one could not be put \
                 back: {}",
                problems.join("; ")
            )
        }));
    }
    if let Err(error) = keeper::restart_app(uid) {
        eprintln!("The app starts at the next login: {error}");
    }
    println!("The Hard Pause service is installed and running.");
    Ok(())
}

fn job(entries: Vec<(&str, Value)>) -> Result<Vec<u8>, String> {
    let entries: Dictionary = entries
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect();
    let mut data = Vec::new();
    Value::Dictionary(entries)
        .to_writer_xml(Cursor::new(&mut data))
        .map_err(|error| error.to_string())?;
    Ok(data)
}

fn strings(values: &[&str]) -> Value {
    Value::Array(values.iter().map(|value| Value::from(*value)).collect())
}

fn write_jobs() -> Result<(), String> {
    let app = Path::new(INSTALLED_APP);
    let endpoints: Dictionary = [SERVICE_ENDPOINT, APP_ENDPOINT, ADMIN_ENDPOINT]
        .iter()
        .map(|name| ((*name).to_owned(), Value::Boolean(true)))
        .collect();
    let service = job(vec![
        ("Label", SERVICE_NAME.into()),
        (
            "ProgramArguments",
            strings(&[&program(app, SERVICE_IDENTIFIER).to_string_lossy(), "run"]),
        ),
        ("MachServices", endpoints.into()),
        ("KeepAlive", true.into()),
        ("RunAtLoad", true.into()),
        ("ProcessType", "Interactive".into()),
        ("ThrottleInterval", 5.into()),
        ("Umask", 0o077.into()),
    ])?;
    let keep_alive: Dictionary = [("SuccessfulExit".to_owned(), Value::Boolean(false))]
        .into_iter()
        .collect();
    let agent = job(vec![
        ("Label", APP_AGENT.into()),
        (
            "ProgramArguments",
            strings(&[&program(app, "HardPause").to_string_lossy(), "--background"]),
        ),
        ("KeepAlive", keep_alive.into()),
        ("RunAtLoad", true.into()),
        ("ProcessType", "Interactive".into()),
        ("LimitLoadToSessionType", "Aqua".into()),
        ("AssociatedBundleIdentifiers", APP_IDENTIFIER.into()),
    ])?;
    let write = |path: &Path, data: &[u8], mode| {
        files::replace(path, data, mode).map_err(|error| format!("{}: {error}", path.display()))
    };
    write(Path::new(SERVICE_JOB), &service, 0o644)?;
    write(Path::new(APP_JOB), &agent, 0o644)?;

    let guidance = fs::read(app.join("Contents/Resources").join(AGENT_GUIDANCE_FILE))
        .map_err(|error| error.to_string())?;
    let tools = Path::new(TOOLS_DIR);
    write(&tools.join(AGENT_GUIDANCE_FILE), &guidance, 0o644)?;
    write(&data_dir().join(AGENT_GUIDANCE_FILE), &guidance, 0o600)?;

    let link = tools.join(CLI_IDENTIFIER);
    storage::delete_file(&link).map_err(|error| error.to_string())?;
    std::os::unix::fs::symlink(program(app, CLI_IDENTIFIER), &link)
        .map_err(|error| format!("{}: {error}", link.display()))
}

fn restart_job() -> Result<(), String> {
    let job = format!("system/{SERVICE_NAME}");
    let _ = command::run("/bin/launchctl", &["bootout", &job]);
    let deadline = Instant::now() + START_TIMEOUT;
    // launchd refuses the new job until the earlier one has ended.
    loop {
        match command::run("/bin/launchctl", &["bootstrap", "system", SERVICE_JOB]) {
            Ok(_) => break,
            Err(error) if Instant::now() >= deadline => return Err(error),
            Err(_) => std::thread::sleep(Duration::from_millis(500)),
        }
    }
    command::run("/bin/launchctl", &["enable", &job]).map(drop)
}

/// Restarts the service and waits until its rules are in force.
fn restart_service() -> Result<(), String> {
    restart_job()?;
    let deadline = Instant::now() + START_TIMEOUT;
    loop {
        match request(control::CHECK_HEALTH, Duration::from_secs(5)) {
            Ok(0) => return Ok(()),
            _ if Instant::now() >= deadline => {
                return Err("the service did not report that protection works".to_owned())
            }
            _ => std::thread::sleep(Duration::from_millis(500)),
        }
    }
}

fn request(code: u32, timeout: Duration) -> Result<u32, String> {
    let reply = xpc::call(ADMIN_ENDPOINT, &code.to_le_bytes(), timeout)
        .map_err(|error| error.to_string())?;
    <[u8; 4]>::try_from(reply.as_slice())
        .map(u32::from_le_bytes)
        .map_err(|_| "The Hard Pause service returned an invalid response.".to_owned())
}

fn send(code: u32) -> Result<(), Failure> {
    require_root()?;
    if !Path::new(SERVICE_JOB).exists() {
        return Err(unavailable("Hard Pause is not installed."));
    }
    crate::explain(request(code, START_TIMEOUT).map_err(unavailable)?)
}

/// Asks the service to remove Hard Pause. It does so ONLY when every block and Screen Time
/// protection are inactive. After that the protection is gone, so stopping the app and the
/// service is best effort: a failure is printed and the uninstall still succeeds.
pub fn uninstall() -> Result<(), Failure> {
    let enrollment = enrollment::read(&data_dir());
    send(control::UNINSTALL)?;
    let agent = enrollment.and_then(|enrollment| {
        let job = format!("gui/{}/{APP_AGENT}", enrollment.uid);
        command::run("/bin/launchctl", &["bootout", &job])
    });
    if let Err(error) = agent {
        eprintln!("The app was not stopped: {error}");
    }
    let job = format!("system/{SERVICE_NAME}");
    if let Err(error) = command::run("/bin/launchctl", &["bootout", &job]) {
        eprintln!("The service was not stopped: {error}");
    }
    println!("Hard Pause protection was removed.");
    Ok(())
}

/// Explicit recovery when the protected state cannot be read.
pub fn recover() -> Result<(), Failure> {
    send(control::RECOVER_UNREADABLE_STATE)?;
    println!(
        "The unreadable state was moved to the backups folder and Hard Pause started with no blocks."
    );
    Ok(())
}

/// Called by the service during uninstall, after the rules and the state are gone.
pub fn delete_own_service() -> Result<(), String> {
    for path in [APP_JOB, SERVICE_JOB] {
        storage::delete_file(Path::new(path)).map_err(|error| error.to_string())?;
    }
    storage::remove_data_dir(Path::new(TOOLS_DIR)).map_err(|error| error.to_string())
}
