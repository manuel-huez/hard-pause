//! The systemd entry point (`run` mode) and the sockets.

use std::sync::Arc;

use hard_pause_desktop::names::{
    control, hosts_path, ADMIN_ENDPOINT, APP_ENDPOINT, APP_PROGRAM, CLI_PROGRAM, SERVICE_ENDPOINT,
    SERVICE_PROGRAM,
};
use hard_pause_desktop::socket::{self, Peers, Response};
use hard_pause_engine::ipc::{Reply, Request};

use super::enrollment::Enrollment;
use super::{keeper, log, updater};
use crate::runtime::Runtime;
use crate::unix::{admin, host};

pub fn run() -> Result<(), String> {
    host::run(hosts_path(), |runtime, enrollment, wake| {
        serve_admin(runtime)?;
        if let Some(enrollment) = enrollment {
            keeper::spawn(runtime.clone(), enrollment.clone(), wake);
            serve_user(runtime, enrollment)?;
        }
        Ok(())
    })
}

fn serve(
    endpoint: &str,
    uid: u32,
    programs: &'static [&'static str],
    handler: impl Fn(&[u8]) -> Response + Send + Sync + 'static,
) -> Result<(), String> {
    let refused = |reason: &str| log(&format!("rejected client: {reason}"));
    socket::serve(endpoint, Peers { uid, programs }, refused, handler)
}

fn serve_admin(runtime: &Arc<Runtime>) -> Result<(), String> {
    let runtime = runtime.clone();
    serve(ADMIN_ENDPOINT, 0, &[SERVICE_PROGRAM], move |request| {
        let result = admin::answer(&runtime, request);
        let removed = request == control::UNINSTALL.to_le_bytes() && result.is_ok();
        Response {
            reply: result.err().unwrap_or(0).to_le_bytes().to_vec(),
            // systemd does not start the unit again: its enrollment is gone.
            then: removed.then(|| Box::new(|| std::process::exit(0)) as Box<dyn FnOnce() + Send>),
        }
    })
}

fn serve_user(runtime: &Arc<Runtime>, enrollment: Enrollment) -> Result<(), String> {
    let main = runtime.clone();
    serve(
        SERVICE_ENDPOINT,
        enrollment.uid,
        &[APP_PROGRAM, CLI_PROGRAM],
        move |request| {
            match Request::decode(request) {
                Ok(request) => main.handle(&request),
                Err(error) => Reply::failure(&error).encode_for_wire(),
            }
            .into()
        },
    )?;
    let app = runtime.clone();
    serve(
        APP_ENDPOINT,
        enrollment.uid,
        &[APP_PROGRAM],
        move |request| updater::handle(&app, &enrollment, request).into(),
    )
}
