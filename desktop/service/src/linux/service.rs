//! The systemd entry point (`run` mode) and the sockets.

use std::sync::Arc;

use hard_pause_desktop::names::{
    ADMIN_ENDPOINT, APP_ENDPOINT, APP_PROGRAM, CLI_PROGRAM, SERVICE_ENDPOINT, SERVICE_PROGRAM,
};
use hard_pause_desktop::socket::{self, Peers};
use hard_pause_engine::ipc::{Reply, Request};

use super::enrollment::Enrollment;
use super::{keeper, updater};
use crate::runtime::Runtime;
use crate::unix::{admin, host};

pub fn run() -> Result<(), String> {
    host::run(|runtime, enrollment, wake| {
        serve_admin(runtime)?;
        if let Some(enrollment) = enrollment {
            keeper::spawn(runtime.clone(), enrollment.clone(), wake);
            serve_user(runtime, enrollment)?;
        }
        Ok(())
    })
}

fn serve_admin(runtime: &Arc<Runtime>) -> Result<(), String> {
    let runtime = runtime.clone();
    let peers = Peers {
        uid: 0,
        programs: &[SERVICE_PROGRAM],
    };
    socket::serve(ADMIN_ENDPOINT, peers, move |request| {
        let result = admin::answer(&runtime, request);
        result.err().unwrap_or(0).to_le_bytes().to_vec()
    })
}

fn serve_user(runtime: &Arc<Runtime>, enrollment: Enrollment) -> Result<(), String> {
    let peers = |programs| Peers {
        uid: enrollment.uid,
        programs,
    };
    let (main, app) = (runtime.clone(), runtime.clone());
    socket::serve(
        SERVICE_ENDPOINT,
        peers(&[APP_PROGRAM, CLI_PROGRAM]),
        move |request| match Request::decode(request) {
            Ok(request) => main.handle(&request),
            Err(error) => Reply::failure(&error).encode_for_wire(),
        },
    )?;
    socket::serve(APP_ENDPOINT, peers(&[APP_PROGRAM]), move |request| {
        updater::handle(&app, &enrollment, request)
    })
}
