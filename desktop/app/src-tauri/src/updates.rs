//! User-initiated updates. The app downloads the signed installer from the GitHub release;
//! the service checks the signature and installs it.

use std::path::{Path, PathBuf};
use std::time::Duration;

use hard_pause_desktop::release;
use hard_pause_desktop::update::{RequestUpdate, UpdateReply, UpdateRequest};
use serde::Serialize;
use tauri::{AppHandle, Emitter};
use url::Url;

use crate::manifest::{self, Release, MAXIMUM_INSTALLER_BYTES, MAXIMUM_MANIFEST_BYTES};
use crate::net;
use crate::service::{self, HostError};

/// The release update key (Tauri updater format). Without it, updates are off.
pub const PUBLIC_KEY: Option<&str> = option_env!("HARD_PAUSE_UPDATE_PUBKEY");
const OVERALL: Duration = Duration::from_secs(300);
/// An update that works closes this app much sooner.
const RESTART: Duration = Duration::from_secs(90);
const TOO_LONG: &str = "This step took too long. Keep Hard Pause open and try again.";

#[derive(Serialize)]
pub struct UpdateCheck {
    pub available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

/// An `update-progress` event payload.
#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
enum Step {
    Prepare,
    Download,
    Install,
    Restart,
}

#[derive(Clone, Serialize)]
struct Progress<'a> {
    step: Step,
    state: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    percent: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<&'a str>,
}

fn emit(app: &AppHandle, step: Step, state: &str, percent: Option<u8>, message: Option<&str>) {
    crate::report(
        "show the update progress",
        app.emit(
            "update-progress",
            Progress {
                step,
                state,
                percent,
                message,
            },
        ),
    );
}

fn enabled() -> Result<(), HostError> {
    match PUBLIC_KEY {
        Some(key) if !key.trim().is_empty() => Ok(()),
        _ => Err(HostError::new(
            "updates_disabled",
            "Updates are not available in this build of Hard Pause.",
        )),
    }
}

async fn latest() -> Result<Option<Release>, HostError> {
    let url = Url::parse(manifest::MANIFEST_URL).expect("the manifest URL is valid");
    let data = net::download_release(
        &url,
        MAXIMUM_MANIFEST_BYTES,
        Duration::from_secs(30),
        |_, _| {},
    )
    .await
    .map_err(|error| HostError::new("update_failed", error.to_string()))?;
    manifest::parse(&data, release::VERSION)
        .map_err(|error| HostError::new("update_failed", error.to_string()))
}

pub async fn check() -> Result<UpdateCheck, HostError> {
    enabled()?;
    let release = latest().await?;
    Ok(UpdateCheck {
        available: release.is_some(),
        version: release.map(|release| release.version),
    })
}

/// Runs the update and reports each step as `update-progress`. A failure is reported as a
/// failed step, not as an error.
pub async fn install(app: AppHandle, folder: PathBuf) -> Result<(), HostError> {
    enabled()?;
    let mut step = Step::Prepare;
    let result = tokio::time::timeout(OVERALL, run(&app, &folder, &mut step)).await;
    let message = match result {
        Ok(Ok(())) => return Ok(()),
        Ok(Err(error)) => error.message,
        Err(_) => TOO_LONG.to_owned(),
    };
    emit(&app, step, "failed", None, Some(&message));
    Ok(())
}

async fn updates_call(request: UpdateRequest) -> Result<UpdateReply, HostError> {
    let bytes = request
        .encode()
        .map_err(|error| HostError::new("update_failed", error.to_string()))?;
    let reply = tauri::async_runtime::spawn_blocking(move || service::call_app(&bytes))
        .await
        .map_err(|error| HostError::unavailable(error.to_string()))??;
    let reply: UpdateReply = serde_json::from_slice(&reply).map_err(|_| {
        HostError::unavailable("The Hard Pause service returned an invalid response.")
    })?;
    match reply.error {
        Some(error) => Err(HostError::new(&error.code, error.message)),
        None => Ok(reply),
    }
}

async fn run(app: &AppHandle, folder: &Path, step: &mut Step) -> Result<(), HostError> {
    emit(app, Step::Prepare, "running", None, None);
    let status = updates_call(UpdateRequest::InstallationStatus)
        .await?
        .status
        .ok_or_else(|| {
            HostError::unavailable("The Hard Pause service did not report its status.")
        })?;
    if !status.updates_enabled {
        return Err(HostError::new(
            "updates_disabled",
            "The installed protection cannot install updates. Download Hard Pause again.",
        ));
    }
    if status.update_in_progress {
        return Err(HostError::new(
            "update_in_progress",
            "An update is already being installed.",
        ));
    }
    let release = latest()
        .await?
        .ok_or_else(|| HostError::new("up_to_date", "Hard Pause is up to date."))?;

    *step = Step::Download;
    emit(app, Step::Download, "downloading", Some(0), None);
    let mut shown = 0u8;
    let data = net::download_release(
        &release.url,
        MAXIMUM_INSTALLER_BYTES,
        OVERALL,
        |received, expected| {
            let Some(expected) = expected.filter(|expected| *expected > 0) else {
                return;
            };
            let percent = (received as u64 * 100 / expected).min(100) as u8;
            if percent != shown {
                shown = percent;
                emit(app, Step::Download, "downloading", Some(percent), None);
            }
        },
    )
    .await
    .map_err(|error| HostError::new("update_failed", error.to_string()))?;
    let installer = save(folder, &release.file_name, &data).map_err(|error| {
        HostError::new(
            "update_failed",
            format!("The update cannot be saved: {error}"),
        )
    })?;

    *step = Step::Install;
    emit(app, Step::Install, "running", None, None);
    updates_call(UpdateRequest::RequestUpdate(RequestUpdate {
        installer_path: plain_path(&installer),
        signature: release.signature,
    }))
    .await?;

    *step = Step::Restart;
    // The installer closes and replaces Hard Pause; the service starts it again.
    emit(app, Step::Restart, "running", None, None);
    tokio::time::sleep(RESTART).await;
    Err(HostError::new(
        "update_failed",
        "The update was not installed. Your plans did not change. Try again.",
    ))
}

/// The path as the service compares it: no `\\?\` prefix and no trailing `\`.
fn plain_path(path: &Path) -> String {
    let text = path.to_string_lossy();
    text.strip_prefix(r"\\?\")
        .unwrap_or(&text)
        .trim_end_matches('\\')
        .to_owned()
}

fn save(folder: &Path, file_name: &str, data: &[u8]) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(folder)?;
    for entry in std::fs::read_dir(folder)?.flatten() {
        if entry.file_type().is_ok_and(|kind| kind.is_file()) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    let path = folder.join(file_name);
    crate::adult::write_atomic(&path, data)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sends_plain_paths() {
        let expected = r"C:\Users\a\AppData\Local\HardPause\updates\HardPause_0.3.0_x64-setup.exe";
        for path in [
            expected.to_owned(),
            format!(r"\\?\{expected}"),
            format!("{expected}\\"),
        ] {
            assert_eq!(plain_path(Path::new(&path)), expected);
        }
    }
}
