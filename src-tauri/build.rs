//! Declares the app command manifest so every command needs an explicit `allow-*` permission
//! in `capabilities/`. Without it Tauri lets any local window call any registered command.

/// Command grants are checked in the host policy tests.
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
    "voice_action",
    "island_tool",
    "read_result",
    "island_days",
    "island_tint",
    "island_microphone",
    "island_display",
    "note_window",
    "api_keys",
];

fn main() {
    let attributes = tauri_build::Attributes::new()
        .app_manifest(tauri_build::AppManifest::new().commands(COMMANDS));
    if let Err(error) = tauri_build::try_build(attributes) {
        println!("{error:#}");
        std::process::exit(1);
    }
}
