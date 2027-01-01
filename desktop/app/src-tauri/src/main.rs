//! The Hard Pause app: the window, the tray and the browser checks agent.
//! The command and event contract is in `../ui/README.md`.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod adult;
#[cfg(target_os = "macos")]
mod backup;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod mac;
mod manifest;
mod net;
mod policy;
mod rating;
mod routes;
#[cfg(target_os = "macos")]
mod screen_time;
mod service;
mod tray;
#[cfg(unix)]
mod unix;
mod updates;
#[cfg(windows)]
mod win;

#[cfg(target_os = "linux")]
use linux as system;
#[cfg(target_os = "macos")]
use mac as system;
#[cfg(windows)]
use win as system;

use std::io::Write as _;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
#[cfg(target_os = "macos")]
use std::time::Instant;

use hard_pause_agent::{
    Agent, AgentEvent, AgentHandle, BrowserRules, Lockout, Readiness, UrlPolicy,
};
use hard_pause_engine::model::Snapshot;
use serde_json::{json, Value};
#[cfg(target_os = "macos")]
use tauri::WindowEvent;
use tauri::{AppHandle, Emitter, Manager, RunEvent, WebviewUrl, WebviewWindowBuilder};
#[cfg(not(target_os = "macos"))]
use tauri_plugin_autostart::ManagerExt as _;
use tauri_plugin_deep_link::DeepLinkExt as _;

use crate::adult::{AdultDatabase, Download};
use crate::policy::Policy;
use crate::rating::{Rating, RatingStore};
use crate::routes::Navigate;
use crate::service::HostError;
use crate::tray::Tray;

const BACKGROUND: &str = "--background";
const MAIN: &str = "main";
const NOTICE: &str = "notice";
#[cfg(target_os = "macos")]
const REMINDER: &str = "reminder";
#[cfg(target_os = "macos")]
const ACCESS: &str = "access";
/// Time to allow Hard Pause in System Settings before the message comes back.
#[cfg(target_os = "macos")]
const ACCESS_REMINDER: Duration = Duration::from_secs(60);

/// False in a downloaded copy on Mac, which only installs the protected copy or hands over
/// to it.
fn is_protected() -> bool {
    #[cfg(target_os = "macos")]
    return mac::is_installed_copy();
    #[cfg(not(target_os = "macos"))]
    return true;
}

/// What the service last said, for the tray and for change detection.
#[derive(Default)]
struct Live {
    /// The snapshot of the last successful `list`; `None` after a failed call.
    snapshot: Option<Snapshot>,
    shape: String,
}

struct AppState {
    policy: Arc<Policy>,
    adult: Arc<AdultDatabase>,
    agent: Mutex<Option<AgentHandle>>,
    live: Mutex<Live>,
    tray: Mutex<Option<Tray>>,
    /// Where the window goes when its page has loaded.
    pending_route: Mutex<Option<Navigate>>,
    update: tokio::sync::Mutex<()>,
    updates: PathBuf,
    #[cfg(target_os = "macos")]
    screen_time: screen_time::Host,
    /// When the user last opened System Settings from the message about access.
    #[cfg(target_os = "macos")]
    access_asked: Mutex<Option<Instant>>,
}

impl AppState {
    fn readiness(&self) -> Readiness {
        let agent = self.agent.lock().unwrap_or_else(PoisonError::into_inner);
        match agent.as_ref() {
            Some(agent) => agent.readiness(),
            None => Readiness {
                observed_at: 0,
                access: None,
                running: false,
                pause_page_ready: false,
                pause_page_url: None,
                browser_statuses: Default::default(),
                browser_read_warning: None,
                browsers_closed_for_unreadable: Vec::new(),
            },
        }
    }

    fn trigger_check(&self) {
        if let Some(agent) = self
            .agent
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
        {
            agent.trigger_check();
        }
    }
}

/// Writes the failure of a step that nothing waits for to the standard error stream.
fn report<E: std::fmt::Display>(step: &str, result: Result<(), E>) {
    if let Err(error) = result {
        // A standard error stream that is closed must not stop the app.
        let _ = writeln!(std::io::stderr(), "Hard Pause could not {step}: {error}");
    }
}

fn show_window(app: &AppHandle) {
    // The Dock shows the app only while its window is open.
    #[cfg(target_os = "macos")]
    report(
        "show the app in the Dock",
        app.set_activation_policy(tauri::ActivationPolicy::Regular),
    );
    if let Some(window) = app.get_webview_window(MAIN) {
        report("restore the window", window.unminimize());
        report("show the window", window.show());
        report("bring the window to the front", window.set_focus());
        return;
    }
    let app = app.clone();
    // On Windows, a window made on the main thread blocks forever.
    std::thread::spawn(move || {
        let opened = WebviewWindowBuilder::from_config(&app, &app.config().app.windows[0])
            .and_then(|builder| builder.build())
            .and_then(|window| window.set_focus());
        report("open the window", opened);
    });
}

/// Closes the window with its page, so that only the tray and the browser checks run.
fn close_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(MAIN) {
        report("close the window", window.destroy());
    }
}

fn show_notice(app: &AppHandle, browser: &str, lockout: Option<Lockout>) {
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("notice", browser)
        .append_pair(
            "lockout",
            match lockout {
                Some(Lockout::Administrator) => "administrator",
                Some(Lockout::Unexposed) => "unexposed",
                // Missing access has its own message.
                None | Some(Lockout::Accessibility) => "",
            },
        )
        .finish();
    show_message(app, NOTICE, &query);
}

/// Shows a message in the center of the screen, above other windows and without taking
/// focus. Call it off the main thread.
fn show_message(app: &AppHandle, label: &str, query: &str) {
    if let Some(window) = app.get_webview_window(label) {
        let changed = window.url().and_then(|mut url| {
            if url.query() == Some(query) {
                return Ok(());
            }
            url.set_query(Some(query));
            window.navigate(url)
        });
        report("change the message", changed);
        return;
    }
    let page = WebviewUrl::App(format!("index.html?{query}").into());
    let shown = WebviewWindowBuilder::new(app, label, page)
        .title("Hard Pause")
        .inner_size(520.0, 380.0)
        .center()
        .resizable(false)
        .decorations(false)
        .always_on_top(true)
        .visible_on_all_workspaces(true)
        .skip_taskbar(true)
        .focused(false)
        .build();
    report("show the message", shown.map(drop));
}

fn close_message(app: &AppHandle, label: &str) {
    if let Some(window) = app.get_webview_window(label) {
        report("close the message", window.destroy());
    }
}

#[tauri::command]
fn close_notice(app: AppHandle) {
    close_message(&app, NOTICE);
}

fn navigate(app: &AppHandle, route: Navigate) {
    if app.get_webview_window(MAIN).is_some() {
        report("open the page in the window", app.emit("navigate", route));
    } else {
        *app.state::<AppState>()
            .pending_route
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(route);
    }
    show_window(app);
}

fn open_links(app: &AppHandle, links: impl IntoIterator<Item = String>) {
    for route in links.into_iter().filter_map(|link| routes::route(&link)) {
        navigate(app, route);
    }
}

fn update_tray(app: &AppHandle) {
    let state = app.state::<AppState>();
    let readiness = state.readiness();
    let view = {
        let live = state.live.lock().unwrap_or_else(PoisonError::into_inner);
        tray::view(
            live.snapshot.as_ref(),
            &readiness,
            state.policy.browser_rules() == BrowserRules::Apply,
            system::light_taskbar(),
        )
    };
    let mut tray = state.tray.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(tray) = tray.as_mut() {
        report("update the tray", tray.show(view));
    }
}

/// Uses a service reply: a snapshot updates the cached rules. Returns true if the rules
/// changed and the agent should check again.
fn take_reply(app: &AppHandle, reply: &Value) -> bool {
    let state = app.state::<AppState>();
    let snapshot = state.policy.take_reply(reply);
    let shape = policy::shape(reply);
    let mut live = state.live.lock().unwrap_or_else(PoisonError::into_inner);
    live.snapshot = snapshot;
    let changed = live.shape != shape;
    live.shape = shape;
    changed
}

fn announce_rules(app: &AppHandle) {
    report(
        "tell the window that the rules changed",
        app.emit("rules-changed", ()),
    );
}

/// Fetches the snapshot. Tells the UI and the agent when what they show changed, or always
/// when `announce` is set (the service pulsed rules-changed).
fn refresh(app: &AppHandle, announce: bool) {
    let reply = service::call(&service::list_request())
        .unwrap_or_else(|error| json!({ "error": { "code": error.code } }));
    let changed = take_reply(app, &reply);
    if changed || announce {
        app.state::<AppState>().trigger_check();
        announce_rules(app);
    }
    #[cfg(target_os = "macos")]
    {
        refresh_access(app);
        refresh_screen_time(app);
    }
    update_tray(app);
}

/// Shows the message about Accessibility while website rules need it. It comes back until
/// the user allows access.
#[cfg(target_os = "macos")]
fn refresh_access(app: &AppHandle) {
    let state = app.state::<AppState>();
    if hard_pause_agent::screen_time::is_allowed()
        || state.policy.browser_rules() != BrowserRules::Apply
    {
        close_message(app, ACCESS);
        return;
    }
    let asked = *state
        .access_asked
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if asked.is_none_or(|at| at.elapsed() >= ACCESS_REMINDER) {
        show_message(app, ACCESS, "reminder=access");
    }
}

#[cfg(target_os = "macos")]
fn refresh_screen_time(app: &AppHandle) {
    let state = app.state::<AppState>();
    let status = screen_time_status_now(&state);
    match state.screen_time.reminder(&status) {
        Some(screen_time::Reminder::Removed) => {
            show_message(app, REMINDER, "reminder=screen-time");
        }
        Some(screen_time::Reminder::Unchecked) => {
            show_message(app, REMINDER, "reminder=screen-time-unchecked");
        }
        None => close_message(app, REMINDER),
    }
    if let Ok(status) = status {
        report(
            "tell the window about Screen Time",
            app.emit("screen-time", status),
        );
    }
}

#[cfg(target_os = "macos")]
fn screen_time_status_now(state: &AppState) -> Result<screen_time::Status, HostError> {
    let plans = state
        .live
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .snapshot
        .clone()
        .ok_or_else(|| HostError::unavailable("The plans are not available."))?;
    state.screen_time.status(&plans)
}

fn spawn_loop(name: &str, body: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(body)
        .expect("a thread can start");
}

fn start_background(app: &AppHandle, events: Receiver<AgentEvent>) {
    let handle = app.clone();
    spawn_loop("service-poll", move || loop {
        refresh(&handle, false);
        let open = handle.get_webview_window(MAIN).is_some();
        std::thread::sleep(Duration::from_secs(if open { 2 } else { 10 }));
    });

    let handle = app.clone();
    spawn_loop("rules-changed", move || {
        system::watch_rules_changed(|| refresh(&handle, true))
    });

    let handle = app.clone();
    spawn_loop("adult-list", move || {
        let adult = handle.state::<AppState>().adult.clone();
        adult.load();
        announce_rules(&handle);
        loop {
            download_adult_list(&handle, Download::WhenDue);
            std::thread::sleep(Duration::from_secs(60));
        }
    });

    let handle = app.clone();
    spawn_loop("agent-events", move || {
        for event in events {
            match event {
                AgentEvent::Readiness(readiness) => {
                    if readiness.browser_read_warning.is_none() {
                        close_message(&handle, NOTICE);
                    }
                    report(
                        "tell the window about the browser checks",
                        handle.emit("agent-status", agent_json(&handle.state::<AppState>())),
                    );
                    update_tray(&handle);
                }
                #[cfg(target_os = "macos")]
                AgentEvent::BrowserUnreadable {
                    lockout: Some(Lockout::Accessibility),
                    ..
                } => refresh_access(&handle),
                AgentEvent::BrowserUnreadable { name, lockout } => {
                    show_notice(&handle, &name, lockout);
                }
                AgentEvent::BrowsersClosedForUnreadable(_) => navigate(&handle, Navigate::SETTINGS),
            }
        }
    });
}

/// Downloads the adult website list, unless a download runs or `download` says to wait.
/// Blocks until it ends.
fn download_adult_list(app: &AppHandle, download: Download) {
    let state = app.state::<AppState>();
    if !state.adult.begin_download(download) {
        return;
    }
    let data = tauri::async_runtime::block_on(net::download_list(
        adult::SOURCE,
        hard_pause_core::domains::MAXIMUM_BYTES,
    ))
    .ok();
    state.adult.finish_download(data);
    state.trigger_check();
    announce_rules(app);
}

fn start_agent(app: &AppHandle) {
    let state = app.state::<AppState>();
    let (sender, receiver) = mpsc::channel();
    let policy: Arc<dyn UrlPolicy> = state.policy.clone();
    *state.agent.lock().unwrap_or_else(PoisonError::into_inner) =
        Some(Agent::start(policy, sender));
    start_background(app, receiver);
}

fn on_menu(app: &AppHandle, id: &str) {
    match id {
        tray::OPEN | tray::STATUS => show_window(app),
        tray::UPDATES => navigate(app, Navigate::CHECK_FOR_UPDATES),
        tray::QUIT => {
            // Browser checks must keep running while blocks have browser rules, or while
            // the rules are unknown.
            if is_protected()
                && app.state::<AppState>().policy.browser_rules() != BrowserRules::None
            {
                close_window(app);
            } else {
                app.exit(0);
            }
        }
        _ => {}
    }
}

// Commands. Each runs off the main thread; service calls block for up to 5 s.

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, HostError> {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|error| HostError::new("host_error", error.to_string()))
}

#[tauri::command]
async fn service_call(
    app: AppHandle,
    op: String,
    payload: Option<Value>,
) -> Result<Value, HostError> {
    #[cfg(target_os = "macos")]
    let ended = (op == "requestEnd")
        .then(|| payload.as_ref()?.get("id")?.as_str()?.parse().ok())
        .flatten();
    let request = match service::encode_ui_request(&op, payload) {
        Ok(request) => request,
        Err(reply) => return Ok(reply),
    };
    let reply = blocking(move || service::call(&request)).await??;
    if reply.get("snapshot").is_some() && take_reply(&app, &reply) {
        app.state::<AppState>().trigger_check();
    }
    #[cfg(target_os = "macos")]
    if let (Some(id), Some(snapshot)) = (ended, reply.get("snapshot").cloned()) {
        let started = blocking(move || {
            let host = &app.state::<AppState>().screen_time;
            host.plan_end_requested(id, snapshot)
        })
        .await;
        // The service accepted the end of the plan, so the UI gets its reply.
        report(
            "start the wait for the Screen Time code",
            started.and_then(|started| started),
        );
    }
    Ok(reply)
}

#[tauri::command]
fn agent_status(state: tauri::State<'_, AppState>) -> Value {
    agent_json(&state)
}

/// The `agent_status` reply and the `agent-status` event payload.
fn agent_json(state: &AppState) -> Value {
    let readiness = state.readiness();
    let readable = readiness.browser_read_warning.is_none();
    let browsers: Vec<Value> = readiness
        .browser_statuses
        .iter()
        .map(|(id, status)| {
            json!({
                "id": id,
                "name": "Web browsers",
                "running": readiness.running,
                "readable": readable,
                "status": status,
            })
        })
        .collect();
    let mut reply = json!({ "running": readiness.running, "browsers": browsers });
    if let Some(warning) = readiness.browser_read_warning {
        reply["browserReadWarning"] = json!(warning);
    }
    if let Some(access) = readiness.access {
        reply["access"] = json!(access);
    }
    if let Some(url) = readiness.pause_page_url {
        reply["pausePageURL"] = json!(url);
    }
    reply
}

/// On Mac this copy then ends, and the protected copy shows its window.
#[tauri::command]
async fn install_service(app: AppHandle) -> Result<(), HostError> {
    blocking(system::install_service).await??;
    #[cfg(target_os = "macos")]
    if !is_protected() {
        return blocking(move || {
            mac::hand_over(&[]).map_err(|error| {
                HostError::new(
                    "host_error",
                    format!("Protection is installed, but Hard Pause did not open: {error}"),
                )
            })?;
            app.exit(0);
            Ok(())
        })
        .await?;
    }
    blocking(move || refresh(&app, true)).await
}

#[cfg(not(target_os = "macos"))]
#[tauri::command]
fn autostart_get(app: AppHandle) -> Result<bool, HostError> {
    app.autolaunch()
        .is_enabled()
        .map_err(|error| HostError::new("autostart_failed", error.to_string()))
}

#[cfg(not(target_os = "macos"))]
#[tauri::command]
fn autostart_set(app: AppHandle, enabled: bool) -> Result<bool, HostError> {
    let autostart = app.autolaunch();
    let result = if enabled {
        autostart.enable()
    } else {
        autostart.disable()
    };
    result
        .and_then(|()| autostart.is_enabled())
        .map_err(|error| HostError::new("autostart_failed", error.to_string()))
}

/// On Mac the protection starts the app at each login.
#[cfg(target_os = "macos")]
#[tauri::command]
fn autostart_get() -> bool {
    true
}

#[cfg(target_os = "macos")]
#[tauri::command]
fn autostart_set() -> bool {
    true
}

#[cfg(target_os = "macos")]
#[tauri::command]
fn open_access_settings() {
    hard_pause_agent::screen_time::open_access_settings();
}

#[cfg(target_os = "macos")]
#[tauri::command]
async fn screen_time_status(app: AppHandle) -> Result<screen_time::Status, HostError> {
    blocking(move || screen_time_status_now(&app.state::<AppState>())).await?
}

/// Runs one Screen Time operation. It works in System Settings for up to some minutes.
#[cfg(target_os = "macos")]
#[tauri::command]
async fn screen_time_run(
    app: AppHandle,
    operation: screen_time::Operation,
) -> Result<screen_time::Outcome, HostError> {
    close_message(&app, REMINDER);
    let handle = app.clone();
    let result = blocking(move || {
        let result = handle.state::<AppState>().screen_time.run(operation);
        refresh(&handle, true);
        result
    })
    .await?;
    show_window(&app);
    result
}

#[cfg(target_os = "macos")]
#[tauri::command]
fn screen_time_show_report(state: tauri::State<'_, AppState>) -> Result<(), HostError> {
    let Some(report) = state.screen_time.report() else {
        return Ok(());
    };
    mac::show_in_finder(&report).map_err(|error| {
        HostError::new(
            "host_error",
            format!("Finder did not show the report: {error}"),
        )
    })
}

#[cfg(target_os = "macos")]
#[tauri::command]
fn access_answer(app: AppHandle) {
    *app.state::<AppState>()
        .access_asked
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = Some(Instant::now());
    close_message(&app, ACCESS);
    open_access_settings();
}

#[cfg(target_os = "macos")]
#[tauri::command]
fn screen_time_answer(app: AppHandle, restore: bool) {
    if restore {
        navigate(&app, Navigate::RESTORE_SCREEN_TIME);
    } else {
        app.state::<AppState>().screen_time.snooze();
    }
    close_message(&app, REMINDER);
}

#[tauri::command]
fn app_info() -> Value {
    json!({
        "version": hard_pause_desktop::release::VERSION,
        "build": hard_pause_desktop::release::BUILD.parse::<u64>().unwrap_or(0),
        "serviceVersion": hard_pause_engine::ipc::SERVICE_VERSION,
        "platform": match std::env::consts::OS {
            "macos" => "mac",
            system => system,
        },
    })
}

#[tauri::command]
async fn update_check() -> Result<updates::UpdateCheck, HostError> {
    updates::check().await
}

#[tauri::command]
async fn update_install(app: AppHandle) -> Result<(), HostError> {
    let state = app.state::<AppState>();
    let Ok(_running) = state.update.try_lock() else {
        return Err(HostError::new(
            "update_in_progress",
            "An update is already running.",
        ));
    };
    #[cfg(target_os = "macos")]
    if state.screen_time.is_running() {
        return Err(HostError::new(
            "update_in_progress",
            "Wait until the Screen Time change finishes, then update.",
        ));
    }
    updates::install(app.clone(), state.updates.clone()).await
}

#[tauri::command]
fn adult_db_status(state: tauri::State<'_, AppState>) -> adult::Status {
    state.adult.status()
}

#[tauri::command]
async fn adult_db_refresh(app: AppHandle) -> Result<adult::Status, HostError> {
    let handle = app.clone();
    blocking(move || {
        let state = handle.state::<AppState>();
        state.adult.load();
        download_adult_list(&handle, Download::Now);
        // Another download may still run; wait for it so the reply is final.
        while state.adult.is_downloading() {
            std::thread::sleep(Duration::from_millis(250));
        }
        state.adult.status()
    })
    .await
}

/// A downloaded copy opens the protected copy when that is current, and else its own window
/// to install or update it.
#[cfg(target_os = "macos")]
fn start_downloaded_copy(app: &AppHandle) {
    if !mac::installed_is_current() {
        show_window(app);
        return;
    }
    let handle = app.clone();
    app.deep_link().on_open_url(move |event| {
        let links: Vec<String> = event.urls().into_iter().map(String::from).collect();
        hand_over(&handle, &links);
    });
    let handle = app.clone();
    std::thread::spawn(move || {
        // A link that started this copy arrives just after the start.
        std::thread::sleep(Duration::from_secs(1));
        hand_over(&handle, &[]);
    });
}

#[cfg(target_os = "macos")]
fn hand_over(app: &AppHandle, links: &[String]) {
    match mac::hand_over(links) {
        Ok(()) => app.exit(0),
        Err(error) => {
            report("open the protected copy", Err(error));
            show_window(app);
        }
    }
}

/// A second start passes its arguments to the app that runs.
fn on_second_start(app: &AppHandle, argv: Vec<String>, _folder: String) {
    let links: Vec<String> = argv
        .iter()
        .filter(|argument| argument.starts_with("hardpause:"))
        .cloned()
        .collect();
    if !links.is_empty() {
        // On Windows and Linux the "deep-link" feature forwards them.
        #[cfg(target_os = "macos")]
        open_links(app, links);
    } else if !argv.iter().any(|argument| argument == BACKGROUND) {
        show_window(app);
    }
}

/// What the commands share. The rules, the adult website list and the ratings are files in
/// the local data folder. When the system does not give that folder, the temporary folder is
/// used and the failure is reported, so the app and the installer copy still start.
fn new_state(app: &AppHandle) -> AppState {
    #[cfg(not(target_os = "linux"))]
    let folder = app.path().local_data_dir();
    // The service reads updates ONLY from here, also when `XDG_DATA_HOME` is another folder.
    #[cfg(target_os = "linux")]
    let folder = app.path().home_dir().map(|home| home.join(".local/share"));
    let data = folder
        .unwrap_or_else(|error| {
            report("find the local data folder", Err(error));
            std::env::temp_dir()
        })
        .join("HardPause");
    let adult = Arc::new(AdultDatabase::new(
        data.join("AdultWebsites").join("domains.txt"),
    ));
    let ratings = Arc::new(RatingStore::new(Some(
        data.join("PrivateRatings").join("sites.json"),
    )));
    let handle = app.clone();
    let store = ratings.clone();
    let fetcher = Box::new(move |key, url| {
        let ratings = store.clone();
        let handle = handle.clone();
        tauri::async_runtime::spawn(async move {
            let result = net::fetch_rating(url).await;
            ratings.record(key, result, rating::now_seconds());
            if result == Rating::Positive {
                handle.state::<AppState>().trigger_check();
            }
        });
    });
    AppState {
        policy: Arc::new(Policy::new(
            data.join("enforced-rules.json"),
            adult.clone(),
            ratings,
            fetcher,
        )),
        adult,
        agent: Mutex::new(None),
        live: Mutex::new(Live::default()),
        tray: Mutex::new(None),
        pending_route: Mutex::new(None),
        update: tokio::sync::Mutex::new(()),
        updates: data.join("updates"),
        #[cfg(target_os = "macos")]
        screen_time: screen_time::Host::default(),
        #[cfg(target_os = "macos")]
        access_asked: Mutex::new(None),
    }
}

fn start_protected_copy(app: &AppHandle, background: bool) -> tauri::Result<()> {
    let tray = Tray::build(app, on_menu, show_window)?;
    *app.state::<AppState>()
        .tray
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = Some(tray);

    let links = app.clone();
    app.deep_link().on_open_url(move |event| {
        open_links(&links, event.urls().into_iter().map(String::from));
    });
    let first = app
        .deep_link()
        .get_current()
        .ok()
        .flatten()
        .unwrap_or_default()
        .into_iter()
        .find_map(|link| routes::route(link.as_str()));
    if let Some(route) = first {
        navigate(app, route);
    } else if !background {
        show_window(app);
    }
    start_agent(app);
    Ok(())
}

fn on_page_load(webview: &tauri::Webview, payload: &tauri::webview::PageLoadPayload<'_>) {
    if webview.label() != MAIN || payload.event() != tauri::webview::PageLoadEvent::Finished {
        return;
    }
    let app = webview.app_handle().clone();
    let route = app
        .state::<AppState>()
        .pending_route
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take();
    if let Some(route) = route {
        // Give the UI a moment to subscribe to events.
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(1));
            report("open the page in the window", app.emit("navigate", route));
        });
    }
}

fn on_run_event(app: &AppHandle, event: RunEvent) {
    #[cfg(target_os = "macos")]
    if let RunEvent::Reopen { .. } = event {
        show_window(app);
    }
    // The last window closed; the tray and the browser checks keep running.
    if let RunEvent::ExitRequested {
        code: None, api, ..
    } = &event
    {
        if is_protected() {
            api.prevent_exit();
        }
    }
    if let RunEvent::Exit = event {
        if let Some(agent) = app
            .state::<AppState>()
            .agent
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            agent.stop();
        }
    }
}

fn main() {
    let background = std::env::args().any(|argument| argument == BACKGROUND);
    let mut builder = tauri::Builder::default();
    if is_protected() {
        #[cfg(target_os = "macos")]
        if !background {
            mac::start_job();
        }
        builder = builder.plugin(tauri_plugin_single_instance::init(on_second_start));
    }
    #[cfg(not(target_os = "macos"))]
    {
        builder = builder.plugin(
            tauri_plugin_autostart::Builder::new()
                .args([BACKGROUND])
                .build(),
        );
    }
    #[cfg(target_os = "macos")]
    {
        builder = builder
            .menu(mac::app_menu)
            .on_window_event(|window, event| {
                if window.label() == MAIN && matches!(event, WindowEvent::Destroyed) {
                    report(
                        "take the app out of the Dock",
                        window
                            .app_handle()
                            .set_activation_policy(tauri::ActivationPolicy::Accessory),
                    );
                }
            });
    }
    let app = builder
        .plugin(tauri_plugin_deep_link::init())
        .setup(move |app| {
            let handle = app.handle();
            app.manage(new_state(handle));
            #[cfg(target_os = "macos")]
            if !is_protected() {
                start_downloaded_copy(handle);
                return Ok(());
            }
            Ok(start_protected_copy(handle, background)?)
        })
        .on_page_load(on_page_load)
        .invoke_handler(tauri::generate_handler![
            service_call,
            agent_status,
            install_service,
            autostart_get,
            autostart_set,
            app_info,
            update_check,
            update_install,
            adult_db_status,
            adult_db_refresh,
            close_notice,
            #[cfg(target_os = "macos")]
            open_access_settings,
            #[cfg(target_os = "macos")]
            screen_time_status,
            #[cfg(target_os = "macos")]
            screen_time_run,
            #[cfg(target_os = "macos")]
            screen_time_show_report,
            #[cfg(target_os = "macos")]
            screen_time_answer,
            #[cfg(target_os = "macos")]
            access_answer,
        ])
        .build(tauri::generate_context!())
        .expect("Hard Pause could not start");
    app.run(on_run_event);
}
