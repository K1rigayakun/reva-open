//! Reva overlay host: the validated feature registry, the IPC commands and the slice 1A
//! click-through window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod api_keys;
mod app;
mod commands;
mod domain;
mod error;
mod events;
mod island_tools;
mod platform;
mod policy;
mod registry;
mod services;
mod voice;

use anyhow::Context as _;
use platform::windows::poc;
use std::os::windows::io::{FromRawHandle, OwnedHandle};
use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
use windows::Win32::System::Threading::CreateMutexW;
use windows::core::w;

// All copies in this Windows session share the island and its microphone shortcut.
// Hold the kernel handle until shutdown. No lock file is left behind after a crash.
fn claim_island() -> anyhow::Result<Option<OwnedHandle>> {
    // SAFETY: The name is static and null-terminated. No custom security attributes
    // or initial ownership. Read last error before any other Win32 calls.
    let handle = unsafe { CreateMutexW(None, false, w!("Local\\REVA.Island.Desktop")) }
        .context("failed to reserve the REVA island")?;
    // SAFETY: This thread has just completed CreateMutexW successfully.
    let already_running = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    // SAFETY: CreateMutexW returned a valid, owned handle, released once by Drop.
    let guard = unsafe { OwnedHandle::from_raw_handle(handle.0) };
    Ok((!already_running).then_some(guard))
}

fn main() -> anyhow::Result<()> {
    let Some(_instance) = claim_island()? else {
        return Ok(());
    };
    // Fail closed: a registry that breaks a locked invariant never reaches the dispatcher.
    let registry = registry::Registry::load_embedded()
        .context("the embedded feature registry failed validation")?;
    let navigation: tauri::plugin::TauriPlugin<tauri::Wry> =
        tauri::plugin::Builder::new("reva-nav")
            .on_navigation(poc::on_navigation)
            .build();
    let app = tauri::Builder::default()
        .manage(app::AppCore::new(registry))
        // Before any window exists, so no island document start is missed (D-090).
        .manage(poc::PocState::new())
        .manage(voice::Jobs::default())
        .plugin(navigation)
        .setup(|app| {
            poc::setup(app)?;
            voice::shortcut::start(app.handle())?;
            services::start(app.handle()).context("failed to start the core services")?;
            Ok(())
        })
        .on_window_event(|window, event| {
            poc::on_window_event(window, event);
            voice::on_window_event(window, event);
        })
        .on_page_load(|webview, payload| {
            if webview.label() == "settings"
                && matches!(payload.event(), tauri::webview::PageLoadEvent::Started)
            {
                island_tools::cancel_account();
                island_tools::reader::clear_sources();
            }
            poc::on_page_load(webview, payload);
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_bootstrap_state,
            commands::dispatch_feature,
            commands::resize_interactive_geometry,
            commands::measure_interactive_geometry,
            commands::update_interactive_regions,
            commands::get_settings_snapshot,
            commands::update_setting,
            commands::request_permission,
            commands::get_feature_status,
            commands::open_settings_window,
            voice::voice_action,
            island_tools::island_tool,
            island_tools::reader::read_result,
            island_tools::island_days,
            island_tools::island_tint,
            voice::shortcut::island_microphone,
            voice::display::island_display,
            island_tools::note_window,
            api_keys::api_keys
        ])
        .build(tauri::generate_context!())
        .context("failed to build the tauri application")?;
    app.run(|handle, event| {
        if matches!(event, tauri::RunEvent::Exit) {
            voice::shortcut::shutdown(handle);
            services::shutdown(handle);
            poc::shutdown(handle);
        }
    });
    Ok(())
}
