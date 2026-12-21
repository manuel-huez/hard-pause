//! Administrator modes: install, stop for update, uninstall and recovery. The service
//! object's ACL lets Administrators query and start the service, but not stop, change or
//! delete it. Uninstall and recovery are requests on the admin pipe.

use std::ffi::OsString;
use std::time::{Duration, Instant};

use hard_pause_windows::names::{
    control, data_dir, install_dir, ADMIN_PIPE_NAME, ENROLLMENT_FILE, SERVICE_DESCRIPTION,
    SERVICE_DISPLAY_NAME, SERVICE_NAME,
};
use hard_pause_windows::pipe;
use hard_pause_windows::security::SecurityDescriptor;
use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_SERVICE_DOES_NOT_EXIST};
use windows::Win32::Security::DACL_SECURITY_INFORMATION;
use windows::Win32::System::Services::{SetServiceObjectSecurity, SC_HANDLE};
use windows_service::service::{
    Service, ServiceAccess, ServiceAction, ServiceActionType, ServiceErrorControl,
    ServiceFailureActions, ServiceFailureResetPeriod, ServiceInfo, ServiceStartType, ServiceState,
    ServiceType,
};
use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};

use super::files;
use crate::args::{enrollment_arguments, EnrollmentArgs};
use crate::enrollment::{self, is_inside, is_user_sid, same_path, Enrollment};
use crate::Failure;

/// SYSTEM: everything. Administrators: query, start, interrogate, read and the
/// user-defined controls. Signed-in users and services: query only.
const SERVICE_SDDL: &str = "D:(A;;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;SY)(A;;CCLCSWRPLORC;;;BA)(A;;CCLCSWLORC;;;IU)(A;;CCLCSWLORC;;;SU)";
const WAIT: Duration = Duration::from_secs(60);
/// Restart delay after a failure.
const RESTART_DELAY: Duration = Duration::from_secs(5);
/// Restart delay after `stop-for-update`: long enough for the installer to replace the
/// files and start the service itself. If the installer fails, the SCM starts the old
/// service after this delay.
const UPDATE_RESTART_DELAY: Duration = Duration::from_secs(60);

fn manager(access: ServiceManagerAccess) -> Result<ServiceManager, Failure> {
    ServiceManager::local_computer(None::<&str>, access).map_err(|error| {
        Failure::Unavailable(format!("The service manager is unavailable: {error}"))
    })
}

fn os_error(error: &windows_service::Error) -> Option<i32> {
    match error {
        windows_service::Error::Winapi(error) => error.raw_os_error(),
        _ => None,
    }
}

fn is_missing(error: &windows_service::Error) -> bool {
    os_error(error) == Some(ERROR_SERVICE_DOES_NOT_EXIST.0 as i32)
}

fn wait_for(service: &Service, state: ServiceState) -> Result<(), Failure> {
    let deadline = Instant::now() + WAIT;
    loop {
        match service.query_status() {
            Ok(status) if status.current_state == state => return Ok(()),
            Err(error) if is_missing(&error) => return Ok(()),
            _ if Instant::now() >= deadline => {
                return Err(Failure::Unavailable(
                    "The Hard Pause service did not respond in time.".to_owned(),
                ))
            }
            _ => std::thread::sleep(Duration::from_millis(250)),
        }
    }
}

pub fn install(arguments: &EnrollmentArgs) -> Result<(), Failure> {
    let exe = std::env::current_exe().map_err(|error| Failure::Unavailable(error.to_string()))?;
    let folder = install_dir().map_err(|error| Failure::Unavailable(error.to_string()))?;
    if !files::only_administrators_can_change(&folder)
        || !files::only_administrators_can_change(&exe)
    {
        return Err(Failure::Unavailable(format!(
            "The service must be in a folder that only administrators can change, such as \
             Program Files. {} is not.",
            folder.display()
        )));
    }
    let folder = folder.to_string_lossy();
    if let Some(sid) = &arguments.enroll_sid {
        if !is_user_sid(sid) {
            return Err(Failure::Usage(format!("{sid} is not a user SID.")));
        }
    }
    for client in &arguments.clients {
        if !is_inside(&folder, client) || !std::path::Path::new(client).is_file() {
            return Err(Failure::Usage(format!(
                "{client} is not a program in the install folder {folder}."
            )));
        }
    }
    let info = ServiceInfo {
        name: OsString::from(SERVICE_NAME),
        display_name: OsString::from(SERVICE_DISPLAY_NAME),
        service_type: ServiceType::OWN_PROCESS,
        start_type: ServiceStartType::AutoStart,
        error_control: ServiceErrorControl::Normal,
        executable_path: exe,
        launch_arguments: vec![OsString::from("run")],
        dependencies: Vec::new(),
        account_name: None,
        account_password: None,
    };
    let access = ServiceAccess::QUERY_STATUS
        | ServiceAccess::START
        | ServiceAccess::CHANGE_CONFIG
        | ServiceAccess::READ_CONTROL
        | ServiceAccess::WRITE_DAC;
    let manager = manager(ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE)?;
    let service = match manager.open_service(SERVICE_NAME, access) {
        Ok(service) => {
            service.change_config(&info).map_err(configure_failed)?;
            service
        }
        Err(error) if is_missing(&error) => manager
            .create_service(&info, access)
            .map_err(configure_failed)?,
        Err(error) => return Err(configure_failed(error)),
    };
    service
        .set_description(SERVICE_DESCRIPTION)
        .map_err(configure_failed)?;
    set_restart_actions(&service, RESTART_DELAY).map_err(configure_failed)?;
    let descriptor = SecurityDescriptor::from_sddl(SERVICE_SDDL)
        .map_err(|error| Failure::Unavailable(error.to_string()))?;
    // SAFETY: the service handle is open with WRITE_DAC; the descriptor outlives the call.
    unsafe {
        SetServiceObjectSecurity(
            SC_HANDLE(service.raw_handle() as *mut _),
            DACL_SECURITY_INFORMATION,
            descriptor.as_raw(),
        )
    }
    .map_err(|error| Failure::Unavailable(format!("The service ACL cannot be set: {error}")))?;
    let running = service
        .query_status()
        .is_ok_and(|status| status.current_state != ServiceState::Stopped);
    if !running {
        service
            .start(&enrollment_arguments(arguments))
            .map_err(|error| Failure::Unavailable(format!("The service cannot start: {error}")))?;
    }
    wait_for(&service, ServiceState::Running)?;
    require_enrollment(arguments)?;
    println!("The Hard Pause service is installed and running.");
    Ok(())
}

/// The service enrolls while it starts, before it reports that it runs. Fails unless
/// the saved enrollment has the requested user and exactly the requested programs.
fn require_enrollment(arguments: &EnrollmentArgs) -> Result<(), Failure> {
    let saved = files::read_protected(&data_dir().join(ENROLLMENT_FILE), enrollment::MAXIMUM_BYTES)
        .ok()
        .flatten()
        .and_then(|data| Enrollment::decode(&data).ok());
    let enrolled = saved.is_some_and(|saved| {
        arguments
            .enroll_sid
            .as_deref()
            .is_none_or(|sid| saved.enrolled_sid.eq_ignore_ascii_case(sid))
            && saved.approved_clients.len() == arguments.clients.len()
            && saved
                .approved_clients
                .iter()
                .zip(&arguments.clients)
                .all(|(saved, requested)| same_path(&saved.path, requested))
    });
    if enrolled {
        Ok(())
    } else {
        Err(Failure::Unavailable(
            "The Hard Pause service runs, but it did not accept this user or these programs. \
             The user cannot change after the first install, and every program must be in \
             the install folder."
                .to_owned(),
        ))
    }
}

/// Restart after every failure, including a stop with a nonzero exit code.
fn set_restart_actions(service: &Service, delay: Duration) -> windows_service::Result<()> {
    let restart = ServiceAction {
        action_type: ServiceActionType::Restart,
        delay,
    };
    service.update_failure_actions(ServiceFailureActions {
        reset_period: ServiceFailureResetPeriod::After(Duration::from_secs(24 * 60 * 60)),
        reboot_msg: None,
        command: None,
        actions: Some(vec![restart.clone(), restart.clone(), restart]),
    })?;
    service.set_failure_actions_on_non_crash_failures(true)
}

/// Called by the service when it starts.
pub fn reset_restart_actions() -> Result<(), String> {
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)
        .map_err(|error| error.to_string())?;
    let service = manager
        // Restart actions need START access as well.
        .open_service(
            SERVICE_NAME,
            ServiceAccess::CHANGE_CONFIG | ServiceAccess::START,
        )
        .map_err(|error| error.to_string())?;
    set_restart_actions(&service, RESTART_DELAY).map_err(|error| error.to_string())
}

fn configure_failed(error: windows_service::Error) -> Failure {
    if os_error(&error) == Some(ERROR_ACCESS_DENIED.0 as i32) {
        Failure::Unavailable(
            "Hard Pause is already installed. Update it from the Hard Pause app.".to_owned(),
        )
    } else {
        Failure::Unavailable(format!("The service cannot be configured: {error}"))
    }
}

/// Run by the installer as SYSTEM before it replaces the binaries. Rules stay in force.
/// The service exits with a failure code, so the SCM starts it again after
/// [`UPDATE_RESTART_DELAY`] if the installer does not.
pub fn stop_for_update() -> Result<(), Failure> {
    let manager = manager(ServiceManagerAccess::CONNECT)?;
    let service = match manager.open_service(
        SERVICE_NAME,
        ServiceAccess::QUERY_STATUS
            | ServiceAccess::STOP
            | ServiceAccess::CHANGE_CONFIG
            | ServiceAccess::START,
    ) {
        Ok(service) => service,
        Err(error) if is_missing(&error) => return Ok(()),
        Err(error) => return Err(configure_failed(error)),
    };
    if service
        .query_status()
        .is_ok_and(|status| status.current_state != ServiceState::Stopped)
    {
        set_restart_actions(&service, UPDATE_RESTART_DELAY).map_err(configure_failed)?;
        if let Err(error) = service.stop() {
            let _ = set_restart_actions(&service, RESTART_DELAY);
            return Err(Failure::Unavailable(format!(
                "The service cannot stop: {error}"
            )));
        }
    }
    wait_for(&service, ServiceState::Stopped)
}

/// Opens the running service; starts it first if it is stopped.
fn running_service() -> Result<Option<Service>, Failure> {
    let manager = manager(ServiceManagerAccess::CONNECT)?;
    let access = ServiceAccess::QUERY_STATUS | ServiceAccess::START;
    let service = match manager.open_service(SERVICE_NAME, access) {
        Ok(service) => service,
        Err(error) if is_missing(&error) => return Ok(None),
        Err(error) => {
            return Err(Failure::Unavailable(format!(
                "The Hard Pause service cannot be opened: {error}"
            )))
        }
    };
    let stopped = service
        .query_status()
        .is_ok_and(|status| status.current_state == ServiceState::Stopped);
    if stopped {
        service
            .start::<&str>(&[])
            .map_err(|error| Failure::Unavailable(format!("The service cannot start: {error}")))?;
    }
    wait_for(&service, ServiceState::Running)?;
    Ok(Some(service))
}

/// Sends one request on the admin pipe and maps the service's result code.
fn send(code: u32) -> Result<(), Failure> {
    let reply = pipe::call(ADMIN_PIPE_NAME, &code.to_le_bytes(), WAIT)
        .map_err(|error| Failure::Unavailable(error.to_string()))?;
    let Ok(result) = <[u8; 4]>::try_from(reply.as_slice()).map(u32::from_le_bytes) else {
        return Err(Failure::Unavailable(
            "The Hard Pause service returned an invalid response.".to_owned(),
        ));
    };
    match result {
        0 => Ok(()),
        result => Err(match Some(result) {
            Some(control::BLOCKED_BY_ACTIVE_PROTECTION) => Failure::Blocked(
                "Protection is still active. Run `hard-pause can-uninstall` as the enrolled user for details."
                    .to_owned(),
            ),
            Some(control::STATE_UNREADABLE) => Failure::Unavailable(
                "The protected state cannot be read. Uninstall is not possible; see `recover --corrupt-state`."
                    .to_owned(),
            ),
            Some(control::STATE_READABLE) => Failure::Blocked(
                "The protected state is readable, so recovery is not needed. Use the normal full unlock."
                    .to_owned(),
            ),
            Some(control::STATE_ACCESS_FAILED) => Failure::Unavailable(
                "The protected state could not be read because a file or registry value is \
                 locked or has unexpected permissions. It is not proven damaged, so recovery \
                 is refused. Fix the access problem or restart Windows; the service loads the \
                 state again every 5 seconds."
                    .to_owned(),
            ),
            Some(control::CLEANUP_FAILED) => Failure::Unavailable(
                "Hard Pause could not remove its rules. Nothing was deleted; try again.".to_owned(),
            ),
            _ => Failure::Unavailable(format!("The Hard Pause service refused: {result:#x}")),
        }),
    }
}

/// Asks the service to remove itself. It does so only when every block and browser
/// protection are inactive.
pub fn uninstall() -> Result<(), Failure> {
    let Some(service) = running_service()? else {
        println!("Hard Pause is not installed.");
        return Ok(());
    };
    send(control::UNINSTALL)?;
    wait_for(&service, ServiceState::Stopped)?;
    println!("Hard Pause protection was removed.");
    Ok(())
}

/// Explicit recovery when the protected state cannot be read.
pub fn recover() -> Result<(), Failure> {
    if running_service()?.is_none() {
        return Err(Failure::Unavailable(
            "Hard Pause is not installed.".to_owned(),
        ));
    }
    send(control::RECOVER_UNREADABLE_STATE)?;
    println!(
        "The unreadable state was moved to the backups folder and Hard Pause started with no blocks."
    );
    Ok(())
}

/// Called by the service during uninstall: marks itself for deletion after it stops.
pub fn delete_own_service() -> Result<(), String> {
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)
        .map_err(|error| error.to_string())?;
    manager
        .open_service(SERVICE_NAME, ServiceAccess::DELETE)
        .and_then(|service| service.delete())
        .map_err(|error| error.to_string())
}
