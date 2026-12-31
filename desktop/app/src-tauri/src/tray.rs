//! The tray icon and menu (the menu bar item on Mac).

use hard_pause_agent::Readiness;
use hard_pause_engine::model::Snapshot;
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Wry};

use crate::policy;

pub const OPEN: &str = "open";
pub const STATUS: &str = "status";
pub const UPDATES: &str = "updates";
pub const QUIT: &str = "quit";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Inactive,
    Active,
    Warning,
}

/// What the tray shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct View {
    pub status: String,
    pub plans: String,
    pub icon: Icon,
    /// Black icons for a light taskbar, white icons for a dark one. A Mac colors the black
    /// ones itself.
    pub light_taskbar: bool,
    pub tooltip: String,
}

/// `live` is the snapshot from the last `list` call, or `None` when it failed.
pub fn view(
    live: Option<&Snapshot>,
    readiness: &Readiness,
    browser_rules: bool,
    light_taskbar: bool,
) -> View {
    let warning = if browser_rules && readiness.access == Some(false) {
        Some("Browser checks need access. Open Hard Pause.".to_owned())
    } else {
        readiness.browser_read_warning.clone().or_else(|| {
            (browser_rules && !(readiness.running && readiness.pause_page_url.is_some()))
                .then(|| "Browser checks are not running. Open Hard Pause.".to_owned())
        })
    };
    let active = live.map(policy::active_count);
    let healthy = live.is_some_and(|snapshot| {
        snapshot.protection.is_enforcing && snapshot.protection.issues.is_empty()
    });
    View {
        status: warning.clone().unwrap_or_else(|| {
            if healthy {
                "Protection is on"
            } else {
                "Protection has a problem"
            }
            .to_owned()
        }),
        plans: match active {
            None => "Plans not available".to_owned(),
            Some(0) => "No active plans".to_owned(),
            Some(1) => "1 active plan".to_owned(),
            Some(count) => format!("{count} active plans"),
        },
        icon: match (&warning, active) {
            (Some(_), _) => Icon::Warning,
            (None, Some(1..)) => Icon::Active,
            _ => Icon::Inactive,
        },
        light_taskbar,
        tooltip: warning.unwrap_or_else(|| match active {
            Some(1..) => "Hard Pause: plan active".to_owned(),
            _ => "Hard Pause: no active plans".to_owned(),
        }),
    }
}

fn image(icon: Icon, light_taskbar: bool) -> Image<'static> {
    let bytes: &[u8] = match (icon, light_taskbar) {
        (Icon::Inactive, false) => include_bytes!("../icons/tray-inactive-white.png"),
        (Icon::Active, false) => include_bytes!("../icons/tray-active-white.png"),
        (Icon::Warning, false) => include_bytes!("../icons/tray-warning-white.png"),
        (Icon::Inactive, true) => include_bytes!("../icons/tray-inactive-black.png"),
        (Icon::Active, true) => include_bytes!("../icons/tray-active-black.png"),
        (Icon::Warning, true) => include_bytes!("../icons/tray-warning-black.png"),
    };
    Image::from_bytes(bytes).expect("the bundled tray icons are valid PNG files")
}

/// The tray and the menu items that change.
pub struct Tray {
    icon: TrayIcon,
    status: MenuItem<Wry>,
    plans: MenuItem<Wry>,
    shown: Option<View>,
}

impl Tray {
    pub fn build(
        app: &AppHandle,
        on_menu: impl Fn(&AppHandle, &str) + Send + Sync + 'static,
        on_click: impl Fn(&AppHandle) + Send + Sync + 'static,
    ) -> tauri::Result<Self> {
        let status = MenuItem::with_id(app, STATUS, "Checking protection…", true, None::<&str>)?;
        let plans = MenuItem::with_id(app, "plans", "Plans not available", false, None::<&str>)?;
        let version = format!("Version {}", hard_pause_desktop::release::description());
        let menu = Menu::with_items(
            app,
            &[
                &status,
                &plans,
                &PredefinedMenuItem::separator(app)?,
                &MenuItem::with_id(app, OPEN, "Open Hard Pause", true, None::<&str>)?,
                &MenuItem::with_id(app, UPDATES, "Check for Updates…", true, None::<&str>)?,
                &PredefinedMenuItem::separator(app)?,
                &MenuItem::with_id(app, "version", version, false, None::<&str>)?,
                &MenuItem::with_id(app, QUIT, "Quit Hard Pause", true, None::<&str>)?,
            ],
        )?;
        let icon = TrayIconBuilder::with_id("main")
            .icon_templated(image(Icon::Inactive, true))
            .tooltip("Hard Pause")
            .menu(&menu)
            .show_menu_on_left_click(cfg!(target_os = "macos"))
            .on_menu_event(move |app, event| on_menu(app, event.id().as_ref()))
            .on_tray_icon_event(move |tray, event| {
                if let TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } = event
                {
                    // On Mac a click opens the menu.
                    if cfg!(windows) {
                        on_click(tray.app_handle());
                    }
                }
            })
            .build(app)?;
        Ok(Self {
            icon,
            status,
            plans,
            shown: None,
        })
    }

    /// Does every step, also after a failed one. Returns the first failure.
    pub fn show(&mut self, view: View) -> tauri::Result<()> {
        if self.shown.as_ref() == Some(&view) {
            return Ok(());
        }
        let icon = Some(image(view.icon, view.light_taskbar));
        let steps = [
            self.status.set_text(&view.status),
            self.plans.set_text(&view.plans),
            self.icon.set_icon_templated(icon),
            self.icon.set_tooltip(Some(&view.tooltip)),
        ];
        self.shown = Some(view);
        steps.into_iter().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn readiness(running: bool, warning: Option<&str>) -> Readiness {
        Readiness {
            observed_at: 0,
            access: None,
            running,
            pause_page_ready: running,
            pause_page_url: running.then(|| "http://127.0.0.1:1/BlockedPage/index.html".to_owned()),
            browser_statuses: Default::default(),
            browser_read_warning: warning.map(str::to_owned),
            browsers_closed_for_unreadable: Vec::new(),
        }
    }

    #[test]
    fn shows_warnings_first() {
        let view = view(
            None,
            &readiness(true, Some("Cannot check pages in Edge.")),
            true,
            false,
        );
        assert_eq!(view.status, "Cannot check pages in Edge.");
        assert_eq!(view.icon, Icon::Warning);
        assert_eq!(view.plans, "Plans not available");
        let locked = Readiness {
            access: Some(false),
            ..readiness(true, None)
        };
        let locked = super::view(None, &locked, true, false);
        assert_eq!(
            locked.status,
            "Browser checks need access. Open Hard Pause."
        );
        assert_eq!(locked.icon, Icon::Warning);
        let stopped = super::view(None, &readiness(false, None), true, false);
        assert_eq!(
            stopped.status,
            "Browser checks are not running. Open Hard Pause."
        );
        let idle = super::view(None, &readiness(false, None), false, false);
        assert_eq!(idle.status, "Protection has a problem");
        assert_eq!(idle.icon, Icon::Inactive);
        assert_eq!(idle.tooltip, "Hard Pause: no active plans");
    }
}
