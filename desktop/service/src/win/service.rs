//! The SCM entry point (`run` mode).

use std::ffi::OsString;
use std::path::Path;
use std::sync::mpsc;
use std::sync::Arc;
use std::time::Duration;

use hard_pause_desktop::names::{data_dir, hosts_path, install_dir, ENROLLMENT_FILE, SERVICE_NAME};
use windows_service::service::{
    ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus, ServiceType,
};
use windows_service::service_control_handler::{self, ServiceControlHandlerResult};
use windows_service::{define_windows_service, service_dispatcher};

use super::files;
use super::server::{self, ClientCheck};
use super::signal::WriterFence;
use super::{admin, authenticode, keeper, log};
use crate::args::{self, EnrollmentArgs};
use crate::enrollment::{is_inside, ApprovedClient, Enrollment};
use crate::runtime::Runtime;
use crate::wake::Wake;

const TICK: Duration = Duration::from_secs(1);
/// The exit code after a stop request. It counts as a failure, so the SCM failure
/// actions start the service again unless an installer registers and starts it first.
const STOPPED_ON_REQUEST: u32 = 2;

#[derive(Clone, Copy)]
enum StopReason {
    /// A stop control, such as `stop-for-update`.
    Requested,
    /// System shutdown, or the service removed itself.
    Final,
}

define_windows_service!(ffi_service_main, service_main);

pub fn run() -> Result<(), String> {
    service_dispatcher::start(SERVICE_NAME, ffi_service_main).map_err(|error| error.to_string())
}

fn service_main(arguments: Vec<OsString>) {
    if let Err(error) = run_service(arguments) {
        log(&format!("service stopped: {error}"));
    }
}

fn status(
    state: ServiceState,
    accepted: ServiceControlAccept,
    exit: ServiceExitCode,
) -> ServiceStatus {
    ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: state,
        controls_accepted: accepted,
        exit_code: exit,
        checkpoint: 0,
        wait_hint: Duration::from_secs(30),
        process_id: None,
    }
}

/// Runs the service until Windows stops it. The StartPending and StopPending reports are
/// progress hints: when Windows refuses one, it is logged and the service goes on, because
/// the Running and Stopped reports that follow are the ones that count.
fn run_service(arguments: Vec<OsString>) -> Result<(), String> {
    let (stop, stopped) = mpsc::channel::<StopReason>();
    let wake = Arc::new(Wake::default());
    let handler = {
        let (wake, stop) = (wake.clone(), stop.clone());
        move |event| match event {
            ServiceControl::Stop => {
                let _ = stop.send(StopReason::Requested);
                ServiceControlHandlerResult::NoError
            }
            ServiceControl::Shutdown => {
                let _ = stop.send(StopReason::Final);
                ServiceControlHandlerResult::NoError
            }
            ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
            ServiceControl::SessionChange(_) => {
                wake.notify();
                ServiceControlHandlerResult::NoError
            }
            _ => ServiceControlHandlerResult::NotImplemented,
        }
    };
    let status_handle = service_control_handler::register(SERVICE_NAME, handler)
        .map_err(|error| error.to_string())?;
    let none = ServiceControlAccept::empty();
    let pending = status(ServiceState::StartPending, none, ServiceExitCode::Win32(0));
    if let Err(error) = status_handle.set_service_status(pending) {
        log(&format!("start not reported: {error}"));
    }
    let started = start(&arguments, wake, stop.clone());
    let started = match started {
        Ok(started) => started,
        Err(error) => {
            log(&format!("start failed: {error}"));
            // A service-specific exit code counts as a failure, so the SCM restarts it.
            let _ = status_handle.set_service_status(status(
                ServiceState::Stopped,
                none,
                ServiceExitCode::ServiceSpecific(1),
            ));
            return Err(error);
        }
    };
    let (_runtime, _fence) = started;
    status_handle
        .set_service_status(status(
            ServiceState::Running,
            ServiceControlAccept::STOP
                | ServiceControlAccept::SHUTDOWN
                | ServiceControlAccept::SESSION_CHANGE,
            ServiceExitCode::Win32(0),
        ))
        .map_err(|error| error.to_string())?;
    let reason = stopped.recv().unwrap_or(StopReason::Requested);
    let pending = status(ServiceState::StopPending, none, ServiceExitCode::Win32(0));
    if let Err(error) = status_handle.set_service_status(pending) {
        log(&format!("stop not reported: {error}"));
    }
    let exit = match reason {
        StopReason::Requested => ServiceExitCode::ServiceSpecific(STOPPED_ON_REQUEST),
        StopReason::Final => ServiceExitCode::Win32(0),
    };
    status_handle
        .set_service_status(status(ServiceState::Stopped, none, exit))
        .map_err(|error| error.to_string())
}

/// Starts protection. Blocking must start even when a side step fails, so these are logged
/// and skipped: the restart delay keeps its longer value, and enrollment arguments that are
/// invalid or cannot be saved leave the earlier enrollment in place. With an invalid service
/// signature the service still enforces the rules, but accepts no client.
fn start(
    arguments: &[OsString],
    wake: Arc<Wake>,
    stop: mpsc::Sender<StopReason>,
) -> Result<(Arc<Runtime>, WriterFence), String> {
    let fence = WriterFence::acquire()?;
    // `stop-for-update` lengthens the restart delay for one restart; set it back.
    if let Err(error) = admin::reset_restart_actions() {
        log(&format!("restart actions unchanged: {error}"));
    }
    let dir = data_dir();
    super::prepare_storage(&dir).map_err(|error| error.to_string())?;
    // Arguments after the service name come from `install`.
    let arguments: Vec<String> = arguments
        .iter()
        .skip(1)
        .map(|value| value.to_string_lossy().into_owned())
        .collect();
    let installed = !arguments.is_empty();
    if installed {
        let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
        match args::parse_enrollment(&arguments) {
            Ok(enrollment) => {
                if let Err(error) = enroll(&dir.join(ENROLLMENT_FILE), &enrollment) {
                    log(&format!("enrollment unchanged: {error}"));
                }
            }
            Err(_) => log("enrollment unchanged: invalid start arguments"),
        }
    }
    let enrollment = read_enrollment(&dir.join(ENROLLMENT_FILE));
    if let Err(error) = &enrollment {
        log(&format!("no client can connect: {error}"));
    }
    let enrollment = enrollment.ok();
    let runtime =
        Runtime::start(dir, hosts_path(), wake.clone()).map_err(|error| error.to_string())?;

    let repair = runtime.clone();
    super::hosts::watch(hosts_path(), move || repair.repair_hosts());
    // Started without an enrollment as well, so recovery stays possible.
    server::serve_admin(runtime.clone(), move || {
        let _ = stop.send(StopReason::Final);
    })?;
    let ticker = runtime.clone();
    std::thread::spawn(move || loop {
        std::thread::sleep(TICK);
        ticker.tick();
    });

    if let Some(enrollment) = enrollment {
        let exe = std::env::current_exe().map_err(|error| error.to_string())?;
        match authenticode::signer_subject(&exe) {
            Ok(signer) => {
                keeper::spawn(
                    runtime.clone(),
                    enrollment.approved_clients[0].path.clone(),
                    enrollment.enrolled_sid.clone(),
                    wake,
                    installed,
                );
                server::serve(
                    runtime.clone(),
                    Arc::new(ClientCheck::new(enrollment, signer)),
                );
            }
            Err(error) => log(&format!(
                "the service signature is invalid; no client can connect: {error}"
            )),
        }
    }
    Ok((runtime, fence))
}

fn read_enrollment(path: &Path) -> Result<Enrollment, String> {
    let data = files::read_protected(path, crate::enrollment::MAXIMUM_BYTES)
        .map_err(|error| error.to_string())?
        .ok_or("the enrollment file is missing")?;
    Enrollment::decode(&data)
}

/// Writes the enrollment from the install arguments. Clients must be programs in the
/// install folder. The enrolled user cannot change.
fn enroll(path: &Path, arguments: &EnrollmentArgs) -> Result<(), String> {
    let install = install_dir().map_err(|error| error.to_string())?;
    let install = install.to_string_lossy().into_owned();
    let mut clients = Vec::new();
    for client in &arguments.clients {
        if !is_inside(&install, client) || !std::path::Path::new(client).is_file() {
            return Err(format!("{client} is not a program in the install folder"));
        }
        clients.push(ApprovedClient {
            path: client.clone(),
        });
    }
    let existing = read_enrollment(path).ok();
    let enrollment =
        Enrollment::merge(existing.as_ref(), arguments.enroll_sid.as_deref(), clients)?;
    files::write_atomic(path, &enrollment.encode()).map_err(|error| error.to_string())
}
