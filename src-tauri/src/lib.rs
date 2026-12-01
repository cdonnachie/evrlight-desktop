//! EvrLight Desktop: the Tauri shell around `evrlight-core`.
//!
//! This crate owns everything privileged: the OS credential store, the
//! database, network connections and signing. The webview gets a fixed list
//! of commands (see `build.rs` and `capabilities/default.json`) and nothing
//! else: no file system, shell, HTTP or dialog access.

mod awake;
mod commands;
mod managed;
mod profile;
mod runtime;
mod secrets;
mod settings;
mod tray;

use std::sync::Arc;

use tauri::Manager;

use crate::commands::AppState;
use crate::managed::Managed;
use crate::secrets::Keychain;
use crate::settings::Paths;

pub fn run() {
    tracing_subscriber::fmt().with_max_level(tracing::Level::INFO).with_writer(std::io::stderr).init();

    // An optional second, completely separate copy of the application on the
    // same computer (see `profile.rs`). Refusing a bad name here matters:
    // falling back to the main profile would open the wrong wallet's data.
    let profile = match profile::current() {
        Ok(profile) => profile,
        Err(e) => {
            eprintln!("EvrLight Desktop did not start: {e}");
            std::process::exit(2);
        }
    };
    let mut context = tauri::generate_context!();
    // The identifier decides the data folders and what counts as "already
    // running", so each profile gets its own of both.
    let identifier = profile::identifier(&context.config().identifier, profile.as_deref());
    context.config_mut().identifier = identifier;
    let keychain_service = profile::keychain_service(profile.as_deref());

    tauri::Builder::default()
        // Two copies driving the same swaps would race each other.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            // Starting it again while it runs in the tray should bring the
            // window back rather than appear to do nothing.
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.show();
                let _ = window.unminimize();
                let _ = window.set_focus();
            }
        }))
        .plugin(tauri_plugin_notification::init())
        // Closing the window would otherwise end every sale in progress.
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                tray::hide_to_tray(window.app_handle());
            }
        })
        .setup(move |app| {
            if let Some(profile) = &profile {
                if let Some(window) = app.get_webview_window("main") {
                    // Keep the configured title (it names the network) and say which copy this is.
                    let title = window.title().unwrap_or_else(|_| "EvrLight Desktop".to_string());
                    let _ = window.set_title(&format!("{title} \u{2014} profile \u{201c}{profile}\u{201d}"));
                }
            }
            let resolver = app.path();
            let paths = Paths {
                settings: resolver.app_config_dir()?.join("settings.json"),
                data_dir: resolver.app_data_dir()?,
            };
            // The built-in Lightning node's files are large and belong to this
            // machine, so they go in the local (non-roaming) data folder.
            let managed = Managed::new(&resolver.app_local_data_dir()?);
            let state = AppState::new(app.handle().clone(), Arc::new(Keychain::new(&keychain_service)), paths, managed);
            app.manage(state);
            app.manage(commands::CurrentProfile(profile.clone()));
            if let Err(e) = tray::install(app.handle()) {
                // Without the tray there is no way back from a hidden
                // window, so this is worth saying out loud.
                tracing::error!("the tray icon could not be created ({e}); closing the window will still not quit");
            }
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let state = handle.state::<AppState>();
                state.start().await;
                state.supervise_managed_node().await;
            });
            let watcher = app.handle().clone();
            tauri::async_runtime::spawn(tray::watch(watcher));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::profile_info,
            commands::open_profile,
            commands::get_status,
            commands::get_settings,
            commands::save_settings,
            commands::refresh_now,
            commands::list_offers,
            commands::quote_offer,
            commands::check_address,
            commands::start_purchase,
            commands::list_purchases,
            commands::get_purchase,
            commands::dismiss_purchase,
            commands::wallet_assets,
            commands::preflight_listing,
            commands::preview_listing_announcement,
            commands::create_listing,
            commands::cancel_listing,
            commands::list_listings,
            commands::list_sales,
            commands::selling_capacity,
            commands::get_sale,
            commands::list_price_suggestions,
            commands::publish_price_suggestion,
            commands::clear_price_suggestion,
            commands::get_identity,
            commands::create_identity,
            commands::import_identity,
            commands::reveal_identity_secret,
            commands::remove_identity,
            commands::get_own_profile,
            commands::publish_profile,
            commands::managed_lnd_status,
            commands::managed_lnd_install,
            commands::managed_lnd_create_wallet,
            commands::managed_lnd_reveal_seed,
            commands::managed_lnd_confirm_seed_backed_up,
            commands::managed_lnd_wallet,
            commands::managed_lnd_transactions,
            commands::managed_lnd_suggest_peers,
            commands::managed_lnd_connect_peer,
            commands::managed_lnd_open_channel,
            commands::managed_lnd_purchase_payment,
            commands::managed_lnd_pay_purchase,
            commands::managed_lnd_check_payout,
            commands::managed_lnd_pay_out,
            commands::reveal_seed,
            commands::confirm_seed_backed_up,
            commands::restore_seed,
            commands::backup_database,
        ])
        .build(context)
        .expect("error while running EvrLight Desktop")
        .run(|app, event| {
            // A Lightning node this application started is not left running
            // after it. (If the application is killed instead, the node is
            // adopted again on the next start.)
            if let tauri::RunEvent::Exit = event {
                let state = app.state::<AppState>();
                tauri::async_runtime::block_on(state.managed.stop());
            }
        });
}
