//! The launchd entry point (`run` mode) and the XPC endpoints.

use std::path::PathBuf;
use std::sync::Arc;

use hard_pause_desktop::names::{ADMIN_ENDPOINT, APP_ENDPOINT, SERVICE_ENDPOINT};
use hard_pause_desktop::update::UpdateRequest;
use hard_pause_desktop::xpc::{self, Peers, Response};
use hard_pause_engine::ipc::{Reply, Request};
use hard_pause_engine::screen_time::ScreenTimeRequest;
use hard_pause_engine::Error;

use super::enrollment::Enrollment;
use super::signature::Team;
use super::{keeper, updater};
use crate::runtime::Runtime;
use crate::unix::{admin, host};

pub fn run() -> Result<(), String> {
    let team = Team::own()?;
    let hosts = PathBuf::from("/private/etc/hosts");
    host::run(hosts, move |runtime, enrollment, wake| {
        serve_admin(runtime, &team)?;
        if let Some(enrollment) = enrollment {
            keeper::spawn(runtime.clone(), enrollment.uid, wake);
            serve_user(runtime, enrollment, team)?;
        }
        Ok(())
    })
}

fn serve_admin(runtime: &Arc<Runtime>, team: &Team) -> Result<(), String> {
    let runtime = runtime.clone();
    let peers = Peers {
        uid: 0,
        requirement: team.service(),
    };
    xpc::serve(ADMIN_ENDPOINT, peers, move |request| {
        let result = admin::answer(&runtime, request);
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
