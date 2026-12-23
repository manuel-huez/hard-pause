//! The launchd entry point (`run` mode) and the XPC endpoints.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use hard_pause_desktop::names::{
    control, data_dir, hosts_path, ADMIN_ENDPOINT, APP_ENDPOINT, SERVICE_ENDPOINT,
};
use hard_pause_desktop::update::UpdateRequest;
use hard_pause_desktop::xpc::{self, Peers, Response};
use hard_pause_engine::ipc::{Reply, Request};
use hard_pause_engine::screen_time::ScreenTimeRequest;
use hard_pause_engine::Error;

use super::enrollment::{self, Enrollment};
use super::files::FileWatch;
use super::signal::WriterLock;
use super::signature::Team;
use super::{keeper, log, prepare_storage, updater};
use crate::runtime::Runtime;
use crate::wake::Wake;

const TICK: Duration = Duration::from_secs(1);

pub fn run() -> Result<(), String> {
    let dir = data_dir();
    prepare_storage(&dir).map_err(|error| error.to_string())?;
    let _lock = WriterLock::acquire(&dir)?;
    let team = Team::own()?;
    let enrollment = enrollment::read(&dir);
    if let Err(error) = &enrollment {
        log(&format!("no client can connect: {error}"));
    }
    let wake = Arc::new(Wake::default());
    let runtime =
        Runtime::start(dir, hosts_path(), wake.clone()).map_err(|error| error.to_string())?;
    // Served without an enrollment as well, so recovery stays possible.
    serve_admin(&runtime, &team)?;
    if let Ok(enrollment) = enrollment {
        keeper::spawn(runtime.clone(), enrollment.uid, wake);
        serve_user(&runtime, enrollment, team)?;
    }
    let mut hosts = FileWatch::new(Path::new("/private/etc/hosts").to_owned());
    loop {
        if hosts.changed() {
            runtime.repair_hosts();
        }
        runtime.tick();
        std::thread::sleep(TICK);
    }
}

fn serve_admin(runtime: &Arc<Runtime>, team: &Team) -> Result<(), String> {
    let runtime = runtime.clone();
    let peers = Peers {
        uid: 0,
        requirement: team.service(),
    };
    xpc::serve(ADMIN_ENDPOINT, peers, move |request| {
        let result = match <[u8; 4]>::try_from(request).map(u32::from_le_bytes) {
            Ok(control::CHECK_HEALTH) if runtime.is_healthy() => Ok(()),
            Ok(control::CHECK_HEALTH) => Err(control::STATE_UNREADABLE),
            Ok(control::UNINSTALL) => runtime.uninstall(),
            Ok(control::RECOVER_UNREADABLE_STATE) => runtime.recover(),
            _ => Err(control::INVALID_REQUEST),
        };
        result.err().unwrap_or(0).to_le_bytes().to_vec().into()
    })
}

fn serve_user(runtime: &Arc<Runtime>, enrollment: Enrollment, team: Team) -> Result<(), String> {
    let peers = |requirement| Peers {
        uid: enrollment.uid,
        requirement,
    };
    let main = runtime.clone();
    xpc::serve(SERVICE_ENDPOINT, peers(team.app_or_cli()), move |request| {
        match Request::decode(request) {
            // The Screen Time code is ONLY for the app.
            Ok(Request::ScreenTime(request)) if !matches!(request, ScreenTimeRequest::Status) => {
                Reply::failure(&Error::InvalidRequest(
                    "Only the Hard Pause app can use this request.".to_owned(),
                ))
                .encode_for_wire()
            }
            Ok(request) => main.handle(&request),
            Err(error) => Reply::failure(&error).encode_for_wire(),
        }
        .into()
    })?;
    let app = runtime.clone();
    xpc::serve(
        APP_ENDPOINT,
        peers(team.app()),
        move |request| -> Response {
            if let Ok(request) = UpdateRequest::decode(request) {
                return updater::handle(&app, &enrollment, &team, request);
            }
            match Request::decode(request) {
                Ok(request) => app.handle(&request),
                Err(error) => Reply::failure(&error).encode_for_wire(),
            }
            .into()
        },
    )
}
