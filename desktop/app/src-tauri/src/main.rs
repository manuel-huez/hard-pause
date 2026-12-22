//! The Hard Pause Windows app: the window, the tray and the browser checks agent.
//! The command and event contract is in `../ui/README.md`.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod adult;
mod manifest;
mod net;
mod policy;
mod rating;
mod routes;
mod service;
mod tray;
mod updates;
#[cfg(windows)]
mod win;

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use hard_pause_agent::{
    Agent, AgentEvent, AgentHandle, BrowserRules, Lockout, Readiness, UrlPolicy,
};
use hard_pause_engine::model::Snapshot;
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager, RunEvent, WebviewUrl, WebviewWindowBuilder, WindowEvent};
use tauri_plugin_autostart::ManagerExt as _;
use tauri_plugin_deep_link::DeepLinkExt as _;

use crate::adult::AdultDatabase;
use crate::policy::Policy;
use crate::rating::{Rating, RatingStore};
use crate::routes::Navigate;
use crate::service::HostError;
use crate::tray::Tray;

const BACKGROUND: &str = "--background";
const MAIN: &str = "main";
const NOTICE: &str = "notice";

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
    /// A link that arrived before the UI could listen.
    pending_route: Mutex<Option<Navigate>>,
    update: tokio::sync::Mutex<()>,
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

fn local_data(app: &AppHandle) -> PathBuf {
    app.path()
        .local_data_dir()
        .unwrap_or_else(|_| std::env::temp_dir())
        .join("HardPause")
}

fn show_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(MAIN) {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

/// Shows the message about an unreadable browser in the center of the screen, above other
/// windows and without taking focus. Call it off the main thread.
fn show_notice(app: &AppHandle, browser: &str, lockout: Option<Lockout>) {
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("notice", browser)
        .append_pair(
            "lockout",
            match lockout {
                None => "",
                Some(Lockout::Administrator) => "administrator",
                Some(Lockout::Accessibility) => "accessibility",
            },
        )
        .finish();
    if let Some(window) = app.get_webview_window(NOTICE) {
        if let Ok(mut url) = window.url() {
            url.set_query(Some(&query));
            let _ = window.navigate(url);
        }
        return;
    }
    let page = WebviewUrl::App(format!("index.html?{query}").into());
    let _ = WebviewWindowBuilder::new(app, NOTICE, page)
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
}

#[tauri::command]
fn close_notice(app: AppHandle) {
    if let Some(window) = app.get_webview_window(NOTICE) {
        // `close` only hides windows here.
        let _ = window.destroy();
    }
}

fn navigate(app: &AppHandle, route: Navigate) {
    show_window(app);
    let _ = app.emit("navigate", route);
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
            light_taskbar(),
        )
    };
    let mut tray = state.tray.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(tray) = tray.as_mut() {
        tray.show(view);
    }
}

#[cfg(windows)]
fn light_taskbar() -> bool {
    win::light_taskbar()
}

#[cfg(not(windows))]
fn light_taskbar() -> bool {
    false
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

/// Fetches the snapshot. Tells the UI and the agent when what they show changed, or always
/// when `announce` is set (the service pulsed rules-changed).
fn refresh(app: &AppHandle, announce: bool) {
    let reply = service::call(&service::list_request())
        .unwrap_or_else(|error| json!({ "error": { "code": error.code } }));
    let changed = take_reply(app, &reply);
    if changed || announce {
        app.state::<AppState>().trigger_check();
        let _ = app.emit("rules-changed", ());
    }
    update_tray(app);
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
        let visible = handle
            .get_webview_window(MAIN)
            .and_then(|window| window.is_visible().ok())
            .unwrap_or(false);
        std::thread::sleep(Duration::from_secs(if visible { 2 } else { 10 }));
    });

    #[cfg(windows)]
    {
        let handle = app.clone();
        spawn_loop("rules-changed", move || {
            win::watch_rules_changed(|| refresh(&handle, true))
        });
    }

    let handle = app.clone();
    spawn_loop("adult-list", move || {
        let adult = handle.state::<AppState>().adult.clone();
        adult.load();
        let _ = handle.emit("rules-changed", ());
        loop {
            download_adult_list(&handle, false);
            std::thread::sleep(Duration::from_secs(60));
        }
    });

    let handle = app.clone();
    spawn_loop("agent-events", move || {
        for event in events {
            match event {
                AgentEvent::Readiness(readiness) => {
                    if readiness.browser_read_warning.is_none() {
                        close_notice(handle.clone());
                    }
                    let _ = handle.emit("agent-status", agent_json(&handle.state::<AppState>()));
                    update_tray(&handle);
                }
                AgentEvent::BrowserUnreadable { name, lockout } => {
                    show_notice(&handle, &name, lockout);
                }
                AgentEvent::BrowsersClosedForUnreadable(_) => navigate(&handle, Navigate::SETTINGS),
            }
        }
    });
}

/// Downloads the adult website list when one is due. Blocks until it ends.
fn download_adult_list(app: &AppHandle, force: bool) {
    let state = app.state::<AppState>();
    if !state.adult.begin_download(force) {
        return;
    }
    let data = tauri::async_runtime::block_on(net::download_list(
        adult::SOURCE,
        hard_pause_core::domains::MAXIMUM_BYTES,
    ))
    .ok();
    state.adult.finish_download(data);
    state.trigger_check();
    let _ = app.emit("rules-changed", ());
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
            if app.state::<AppState>().policy.browser_rules() != BrowserRules::None {
                if let Some(window) = app.get_webview_window(MAIN) {
                    let _ = window.hide();
                }
            } else {
                app.exit(0);
            }
        }
        _ => {}
    }
}

// Commands. Each runs off the main thread; pipe calls block for up to 5 s.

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
    let request = match service::encode_ui_request(&op, payload) {
        Ok(request) => request,
        Err(reply) => return Ok(reply),
    };
    let reply = blocking(move || service::call(&request)).await??;
    if reply.get("snapshot").is_some() && take_reply(&app, &reply) {
        app.state::<AppState>().trigger_check();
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
    if let Some(url) = readiness.pause_page_url {
        reply["pausePageURL"] = json!(url);
    }
    reply
}

#[tauri::command]
async fn install_service(app: AppHandle) -> Result<(), HostError> {
    #[cfg(windows)]
    {
        use hard_pause_desktop::names::{CLI_EXECUTABLE, SERVICE_EXECUTABLE};
        let exe = std::env::current_exe()
            .map_err(|error| HostError::new("install_failed", error.to_string()))?;
        let folder = exe.parent().map(PathBuf::from).unwrap_or_default();
        blocking(move || {
            win::install_service(
                &folder.join(SERVICE_EXECUTABLE),
                &exe,
                &folder.join(CLI_EXECUTABLE),
            )
        })
        .await??;
        blocking(move || refresh(&app, true)).await?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = app;
        Err(HostError::unavailable(
            "The Hard Pause service runs only on Windows.",
        ))
    }
}

#[tauri::command]
fn autostart_get(app: AppHandle) -> Result<bool, HostError> {
    app.autolaunch()
        .is_enabled()
        .map_err(|error| HostError::new("autostart_failed", error.to_string()))
}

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

#[tauri::command]
fn app_info() -> Value {
    json!({
        "version": hard_pause_desktop::release::VERSION,
        "build": hard_pause_desktop::release::BUILD.parse::<u64>().unwrap_or(0),
        "serviceVersion": hard_pause_engine::ipc::SERVICE_VERSION,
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
    updates::install(app.clone(), local_data(&app).join("updates")).await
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
        download_adult_list(&handle, true);
        // Another download may still run; wait for it so the reply is final.
        while state.adult.is_downloading() {
            std::thread::sleep(Duration::from_millis(250));
        }
        state.adult.status()
    })
    .await
}

fn main() {
    let background = std::env::args().any(|argument| argument == BACKGROUND);
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, argv, _| {
            // Links are forwarded to the deep-link plugin by the "deep-link" feature.
            let link = argv
                .iter()
                .any(|argument| argument.starts_with("hardpause:"));
            if !link && !argv.iter().any(|argument| argument == BACKGROUND) {
                show_window(app);
            }
        }))
        .plugin(tauri_plugin_deep_link::init())
        .plugin(
            tauri_plugin_autostart::Builder::new()
                .args([BACKGROUND])
                .build(),
        )
        .setup(move |app| {
            let handle = app.handle().clone();
            let data = local_data(&handle);
            let adult = Arc::new(AdultDatabase::new(
                data.join("AdultWebsites").join("domains.txt"),
            ));
            let ratings = Arc::new(RatingStore::new(Some(
                data.join("PrivateRatings").join("sites.json"),
            )));
            let policy = Arc::new(Policy::new(
                data.join("enforced-rules.json"),
                adult.clone(),
                ratings.clone(),
            ));
            let fetch_handle = handle.clone();
            policy.set_fetcher(Box::new(move |key, url| {
                let ratings = ratings.clone();
                let handle = fetch_handle.clone();
                tauri::async_runtime::spawn(async move {
                    let result = net::fetch_rating(url).await;
                    ratings.record(key, result, rating::now_seconds());
                    if result == Rating::Positive {
                        handle.state::<AppState>().trigger_check();
                    }
                });
            }));
            app.manage(AppState {
                policy,
                adult,
                agent: Mutex::new(None),
                live: Mutex::new(Live::default()),
                tray: Mutex::new(None),
                pending_route: Mutex::new(None),
                update: tokio::sync::Mutex::new(()),
            });

            let tray = Tray::build(&handle, on_menu, show_window)?;
            *app.state::<AppState>()
                .tray
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Some(tray);

            let links = handle.clone();
            app.deep_link().on_open_url(move |event| {
                open_links(&links, event.urls().into_iter().map(String::from));
            });
            // A link that started the app waits until the page has loaded.
            let first = app
                .deep_link()
                .get_current()
                .ok()
                .flatten()
                .unwrap_or_default()
                .into_iter()
                .find_map(|link| routes::route(link.as_str()));
            *app.state::<AppState>()
                .pending_route
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = first.clone();
            if !background || first.is_some() {
                show_window(&handle);
            }
            start_agent(&handle);
            Ok(())
        })
        .on_page_load(|webview, payload| {
            if payload.event() != tauri::webview::PageLoadEvent::Finished {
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
                    let _ = app.emit("navigate", route);
                });
            }
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                // Closing hides to the tray; browser checks keep running.
                api.prevent_close();
                let _ = window.hide();
            }
        })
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
        ])
        .build(tauri::generate_context!())
        .expect("Hard Pause could not start");
    app.run(|app, event| {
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
    });
}
