//! Declares the app command manifest so every command needs an explicit `allow-*` permission
//! in `capabilities/`. Without it Tauri lets any local window call any registered command.

/// Ten commands for the isolated REVA-R4-B02 candidate.
const COMMANDS: &[&str] = &[
    "get_bootstrap_state",
    "dispatch_feature",
    "resize_interactive_geometry",
    "measure_interactive_geometry",
    "update_interactive_regions",
    "get_settings_snapshot",
    "update_setting",
    "request_permission",
    "get_feature_status",
    "open_settings_window",
];

fn main() {
    let attributes = tauri_build::Attributes::new()
        .app_manifest(tauri_build::AppManifest::new().commands(COMMANDS));
    if let Err(error) = tauri_build::try_build(attributes) {
        println!("{error:#}");
        std::process::exit(1);
    }
}
