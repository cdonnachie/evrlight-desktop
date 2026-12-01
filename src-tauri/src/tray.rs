//! Staying available: the tray icon, what closing the window does, and
//! telling the person when a swap needs them.
//!
//! A sale cannot be finished by an application that is not running, and the
//! window being closed used to mean exactly that. Now closing hides the
//! window and the application keeps working, with the tray icon as the way
//! back and the only way to quit.
//!
//! The honest limits, which the words shown to the person repeat: this keeps
//! the application running, and asks the computer not to idle into sleep
//! while a swap is in flight (`awake.rs`). It does nothing about a deliberate
//! sleep, a shutdown, a crash or the network going away. A seller who wants
//! to be reliably available needs a machine that stays on.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager};
use tauri_plugin_notification::NotificationExt;

use crate::commands::AppState;

/// What one pass over the database found.
pub struct Watch {
    /// Unfinished purchases and sales.
    pub in_flight: usize,
    /// Everything the engines have flagged, as (swap id, message).
    pub attention: Vec<(String, String)>,
}

const TRAY_ID: &str = "evrlight";
const SHOW: &str = "evrlight-show";
const QUIT: &str = "evrlight-quit";
const STATUS: &str = "evrlight-status";

/// Build the tray icon. Without it, hiding the window would leave no way
/// back, so a failure here is reported and the window stays in charge.
pub fn install(app: &AppHandle) -> tauri::Result<()> {
    let status = MenuItem::with_id(app, STATUS, "Starting\u{2026}", false, None::<&str>)?;
    // Kept so the watcher can rewrite it: a tray's menu is not the
    // application's menu, so there is no asking for it back by id later.
    app.manage(TrayStatusItem(status.clone()));
    let menu = Menu::with_items(
        app,
        &[
            &status,
            &PredefinedMenuItem::separator(app)?,
            &MenuItem::with_id(app, SHOW, "Open EvrLight", true, None::<&str>)?,
            &MenuItem::with_id(app, QUIT, "Quit EvrLight", true, None::<&str>)?,
        ],
    )?;
    let mut tray = TrayIconBuilder::with_id(TRAY_ID)
        .menu(&menu)
        // The menu is the way to quit, so a left click should not open it.
        .show_menu_on_left_click(false)
        .tooltip("EvrLight Desktop")
        .on_menu_event(|app, event| match event.id.as_ref() {
            SHOW => show(app),
            QUIT => {
                // Deliberate: the person has seen the count of unfinished
                // swaps in the menu item above this one.
                tracing::info!("quitting from the tray");
                app.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                show(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app)?;
    Ok(())
}

/// The tray's first menu item, held so its text can be kept current.
struct TrayStatusItem(MenuItem<tauri::Wry>);

fn show(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

/// Hide the window instead of quitting, and say so the first time.
pub fn hide_to_tray(app: &AppHandle) {
    static TOLD: AtomicBool = AtomicBool::new(false);
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.hide();
    }
    if !TOLD.swap(true, Ordering::Relaxed) {
        notify(
            app,
            "EvrLight is still running",
            "Sales carry on with the window closed. Quit from the tray icon to stop. This does not keep working if the \
             computer sleeps, shuts down or loses its connection.",
        );
    }
}

/// Best effort. A notification that cannot be shown (no permission, or a
/// development build without an installed identity on Windows) must not stop
/// anything: the tray tooltip and the dashboard carry the same information.
fn notify(app: &AppHandle, title: &str, body: &str) {
    if let Err(e) = app.notification().builder().title(title).body(body).show() {
        tracing::debug!("notification not shown: {e}");
    }
}

/// Watch the swaps for as long as the application runs: keep the tray's
/// summary current, ask the computer to stay awake while anything is in
/// flight, and say when something needs a person.
pub async fn watch(app: AppHandle) {
    let awake = crate::awake::Awake::start();
    // Seeded on the first pass without notifying: what was already waiting
    // when the application started belongs on the dashboard, not in a
    // notification for something that may be hours old.
    let mut told: HashSet<(String, String)> = HashSet::new();
    let mut first = true;
    loop {
        match app.state::<AppState>().watch().await {
            Some(watch) => {
                awake.hold(watch.in_flight > 0);
                set_text(&app, &summary(&watch));
                for item in &watch.attention {
                    if told.insert(item.clone()) && !first {
                        notify(&app, "A swap needs you", &item.1);
                    }
                }
                // Anything no longer flagged can be flagged again later.
                told.retain(|item| watch.attention.contains(item));
                first = false;
            }
            // The swaps cannot be read: the application is still starting, or
            // its settings do not add up. Saying so beats leaving the tray
            // claiming something that is no longer true.
            None => set_text(&app, if first { "Starting\u{2026}" } else { "Not ready \u{2014} open the window" }),
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

fn set_text(app: &AppHandle, text: &str) {
    if let Some(tray) = app.tray_by_id(TRAY_ID) {
        let _ = tray.set_tooltip(Some(format!("EvrLight Desktop \u{2014} {text}")));
    }
    // The first menu item says the same thing, for the many systems where a
    // tray tooltip is awkward to see.
    if let Some(item) = app.try_state::<TrayStatusItem>() {
        let _ = item.0.set_text(&text);
    }
}

/// The one line the tray shows. Attention comes first: it is the only thing
/// here that needs a person rather than time.
pub fn summary(watch: &Watch) -> String {
    let attention = watch.attention.len();
    let flight = match watch.in_flight {
        0 => "nothing in flight".to_string(),
        1 => "1 swap in flight".to_string(),
        n => format!("{n} swaps in flight"),
    };
    match attention {
        0 => flight,
        1 => format!("1 swap needs you, {flight}"),
        n => format!("{n} swaps need you, {flight}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn watch(in_flight: usize, attention: usize) -> Watch {
        Watch {
            in_flight,
            attention: (0..attention).map(|n| (n.to_string(), format!("look at {n}"))).collect(),
        }
    }

    #[test]
    fn the_tray_line_counts_both_and_puts_the_urgent_thing_first() {
        assert_eq!(summary(&watch(0, 0)), "nothing in flight");
        assert_eq!(summary(&watch(1, 0)), "1 swap in flight");
        assert_eq!(summary(&watch(3, 0)), "3 swaps in flight");
        assert_eq!(summary(&watch(2, 1)), "1 swap needs you, 2 swaps in flight");
        assert_eq!(summary(&watch(0, 2)), "2 swaps need you, nothing in flight");
    }
}
