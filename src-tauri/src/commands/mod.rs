//! Desktop commands. Each needs an explicit capability grant.
//!
//! Commands are thin: they collect native inputs and call [`AppCore`], which holds the logic.

use serde_json::Value;
use tauri::{AppHandle, Emitter as _, Manager as _, Runtime, State};

use crate::app::{
    AppCore, BootstrapState, FeatureStatusView, HostGeometry, PermissionStatus, PhysicalRect,
    SettingsSnapshot,
};
use crate::error::{ErrorCode, IpcError};
use crate::platform::windows::poc::{EffectiveReceipt, PocState, Region, RegionError};
use crate::registry::{CommandResponse, DispatchFeatureRequest};

const ISLAND_LABEL: &str = "island";
const SETTINGS_LABEL: &str = "settings";

/// Why `open_settings_window` failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum WindowError {
    /// No window with the Settings label exists (slice 1F declares it).
    #[error("the settings window is not available")]
    SettingsUnavailable,
    /// The OS refused to show or focus the window.
    #[error("the settings window could not be shown")]
    SettingsShowFailed,
}

impl ErrorCode for WindowError {
    fn code(&self) -> &'static str {
        match self {
            Self::SettingsUnavailable => "window/settings-unavailable",
            Self::SettingsShowFailed => "window/settings-show-failed",
        }
    }
}

/// Reads the island geometry through Tauri: client bounds, the work area of the monitor the
/// window is on, and its scale factor. Read-only; a failed query stays `None`.
fn read_host_geometry<R: Runtime>(window: &tauri::WebviewWindow<R>) -> HostGeometry {
    let client_bounds = window
        .inner_position()
        .ok()
        .zip(window.inner_size().ok())
        .map(|(position, size)| PhysicalRect {
            x: position.x,
            y: position.y,
            width: size.width,
            height: size.height,
        });
    HostGeometry {
        client_bounds,
        work_area: monitor_area(window),
        scale_factor: window.scale_factor().ok(),
    }
}

fn monitor_area<R: Runtime>(window: &tauri::WebviewWindow<R>) -> Option<PhysicalRect> {
    window.current_monitor().ok().flatten().map(|monitor| {
        let area = monitor.work_area();
        PhysicalRect {
            x: area.position.x,
            y: area.position.y,
            width: area.size.width,
            height: area.size.height,
        }
    })
}

/// Bootstrap for the island host: native revisions, geometry and app version (D-033).
/// Wire payload: `{ documentToken }`, the token the host handed to the calling document when it
/// started loading (`window.__REVA_DOCUMENT_TOKEN__`).
///
/// Only the token of the latest island document is accepted; each accepted bootstrap issues a
/// session, and region writes of every other session are refused with `regions/stale-session`
/// (O-5, D-090).
///
/// # Errors
/// `regions/invalid-document` (malformed token), `regions/stale-document` (any token but the
/// current document's) or `regions/session-exhausted`; no session was issued or revoked by a
/// refusal other than exhaustion.
#[tauri::command]
#[expect(
    clippy::needless_pass_by_value,
    reason = "tauri injects State by value"
)]
pub fn get_bootstrap_state<R: Runtime>(
    window: tauri::WebviewWindow<R>,
    core: State<'_, AppCore>,
    poc: State<'_, PocState>,
    document_token: String,
) -> Result<BootstrapState, RegionError> {
    require_island(&window)?;
    let seed = poc.begin_session(&document_token)?;
    Ok(core.bootstrap(
        seed.webview_session,
        seed.revision,
        read_host_geometry(&window),
    ))
}

/// Runs a feature action that passes the allowlist, enabled, Safe Mode and permission gates.
/// Wire payload: `{ featureId, action, payload?, requestId }`.
///
/// Tauri reads exactly these four keys. Any other top-level key is dropped by the transport
/// and never reaches the dispatcher; `payload` is the only free-form input.
///
/// # Errors
/// Returns `{ code, message }` with a `dispatch/*` code; nothing ran.
#[tauri::command]
#[expect(
    clippy::needless_pass_by_value,
    reason = "tauri injects State by value"
)]
pub fn dispatch_feature(
    core: State<'_, AppCore>,
    feature_id: u32,
    action: String,
    payload: Option<Value>,
    request_id: String,
) -> Result<CommandResponse<Value>, IpcError> {
    let request = DispatchFeatureRequest {
        feature_id,
        action,
        payload,
        request_id,
    };
    Ok(core.dispatch(request)?)
}

fn require_island<R: Runtime>(window: &tauri::WebviewWindow<R>) -> Result<(), RegionError> {
    if window.label() != ISLAND_LABEL {
        return Err(RegionError::StaleGeometry);
    }
    Ok(())
}

// Scoped to the enclosing host, session and geometry generation.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct EffectiveReceiptDto {
    revision: u64,
    committed_attempt: String,
    empty: bool,
    passive: bool,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GeometryReading {
    host_instance_id: String,
    webview_session: u64,
    geometry_generation: String,
    measurement_attempt: String,
    geometry_proof: String,
    client_bounds_physical: PhysicalRect,
    native_scale_factor: f64,
    work_area_physical: Option<PhysicalRect>,
    effective: Option<EffectiveReceiptDto>,
}

pub fn reading(
    host: &str,
    session: u64,
    geometry: HostGeometry,
    proof: String,
    receipt: Option<EffectiveReceipt>,
) -> Result<GeometryReading, RegionError> {
    if session == 0 || session > 9_007_199_254_740_991 {
        return Err(RegionError::StaleGeometry);
    }
    let mut parts = proof.split('-');
    let mut number = || {
        let raw = parts.next()?;
        raw.parse::<u64>().ok().filter(|n| n.to_string() == raw)
    };
    if number() != Some(session) {
        return Err(RegionError::StaleGeometry);
    }
    let generation = number().ok_or(RegionError::StaleGeometry)?;
    let attempt = number().ok_or(RegionError::StaleGeometry)?;
    let nonce = parts.next().ok_or(RegionError::StaleGeometry)?;
    if parts.next().is_some()
        || attempt == 0
        || nonce.len() != 32
        || u128::from_str_radix(nonce, 16).map_or(true, |n| n == 0)
    {
        return Err(RegionError::StaleGeometry);
    }
    Ok(GeometryReading {
        host_instance_id: host.to_owned(),
        webview_session: session,
        geometry_generation: generation.to_string(),
        measurement_attempt: attempt.to_string(),
        geometry_proof: proof,
        client_bounds_physical: geometry.client_bounds.ok_or(RegionError::StaleGeometry)?,
        native_scale_factor: geometry.scale_factor.ok_or(RegionError::StaleGeometry)?,
        work_area_physical: geometry.work_area,
        effective: receipt
            .filter(|r| r.webview_session == session && r.geometry_generation == generation)
            .map(|r| EffectiveReceiptDto {
                revision: r.revision,
                committed_attempt: r.committed_attempt.to_string(),
                empty: r.empty,
                passive: r.passive,
            }),
    })
}

/// # Errors
/// Refuses foreign callers and measurements without current native authority.
#[tauri::command]
#[expect(
    clippy::needless_pass_by_value,
    reason = "Tauri injects window and state"
)]
pub fn measure_interactive_geometry<R: Runtime>(
    window: tauri::WebviewWindow<R>,
    core: State<'_, AppCore>,
    poc: State<'_, PocState>,
    webview_session: u64,
) -> Result<GeometryReading, RegionError> {
    require_island(&window)?;
    if !(1..=9_007_199_254_740_991).contains(&webview_session) {
        return Err(RegionError::StaleGeometry);
    }
    let (geometry, proof, receipt) = poc.measure_island_with_effective(&window, webview_session)?;
    reading(core.host_id(), webview_session, geometry, proof, receipt)
}

/// # Errors
/// Only the island with a fresh passive proof can change its own height.
#[tauri::command]
#[expect(clippy::needless_pass_by_value, reason = "Tauri IPC arguments")]
pub fn resize_interactive_geometry<R: Runtime>(
    window: tauri::WebviewWindow<R>,
    state: State<'_, PocState>,
    webview_session: u64,
    geometry_proof: String,
    height: u32,
) -> Result<(), RegionError> {
    require_island(&window)?;
    if !(1..=9_007_199_254_740_991).contains(&webview_session)
        || geometry_proof.is_empty()
        || geometry_proof.len() > 128
    {
        return Err(RegionError::StaleGeometry);
    }
    state.resize_island(&window, webview_session, &geometry_proof, height)
}

/// Commits one measured snapshot. Unit acknowledges the store swap only.
///
/// # Errors
/// Returns a [`RegionError`] (`{ code, message }`) when the payload is invalid, stale, or from
/// a fenced webview session.
#[tauri::command]
#[expect(
    clippy::needless_pass_by_value,
    reason = "tauri injects State by value into command handlers"
)]
pub fn update_interactive_regions<R: Runtime>(
    window: tauri::WebviewWindow<R>,
    state: State<'_, PocState>,
    webview_session: u64,
    revision: u64,
    dpi_scale: f64,
    regions: Vec<Region>,
    geometry_proof: Option<String>,
) -> Result<(), RegionError> {
    require_island(&window)?;
    if !(1..=9_007_199_254_740_991).contains(&webview_session) {
        return Err(RegionError::StaleGeometry);
    }
    state.apply_regions(
        webview_session,
        revision,
        dpi_scale,
        regions,
        geometry_proof.as_deref(),
    )
}

/// Current settings, without secrets.
#[tauri::command]
#[expect(
    clippy::needless_pass_by_value,
    reason = "tauri injects State by value"
)]
pub fn get_settings_snapshot(core: State<'_, AppCore>) -> SettingsSnapshot {
    core.settings_snapshot()
}

/// Applies one validated setting change. Wire payload: `{ change }`.
///
/// # Errors
/// Returns `{ code, message }` with a `settings/*` code; nothing changed.
#[tauri::command]
#[expect(
    clippy::needless_pass_by_value,
    reason = "tauri injects State by value"
)]
pub fn update_setting<R: Runtime>(
    app: AppHandle<R>,
    core: State<'_, AppCore>,
    change: Value,
) -> Result<SettingsSnapshot, IpcError> {
    let clear_files = matches!(
        serde_json::from_value::<crate::app::SettingChange>(change.clone()),
        Ok(crate::app::SettingChange::FeatureEnabled {
            feature_id: 32,
            enabled: false
        })
    ) || (change.get("permission").and_then(Value::as_str)
        == Some("local_files_or_storage")
        && change.get("granted").and_then(Value::as_bool) == Some(false));
    let changed_agenda = matches!(
        change.get("featureId").and_then(Value::as_u64),
        Some(211 | 236)
    );
    let snapshot = core.update_setting(change)?;
    if changed_agenda {
        let _ = app.emit_to(ISLAND_LABEL, "agenda:changed", ());
    }
    if clear_files {
        crate::island_tools::reader::clear_sources();
        let _ = app.emit_to(SETTINGS_LABEL, "reader:revoked", ());
    }
    Ok(snapshot)
}

/// Asks for consent to one permission a feature declares. Wire payload: `{ featureId, permission }`.
///
/// # Errors
/// Returns `{ code, message }` with a `permission/*` code.
#[tauri::command]
#[expect(
    clippy::needless_pass_by_value,
    reason = "tauri injects State by value"
)]
pub fn request_permission(
    core: State<'_, AppCore>,
    feature_id: u32,
    permission: String,
) -> Result<PermissionStatus, IpcError> {
    Ok(core.request_permission(feature_id, &permission)?)
}

/// Release scope and implementation progress of all 240 features.
#[tauri::command]
#[expect(
    clippy::needless_pass_by_value,
    reason = "tauri injects State by value"
)]
pub fn get_feature_status(core: State<'_, AppCore>) -> Vec<FeatureStatusView> {
    core.feature_status()
}

/// Fixed destinations. A navigation request cannot submit a prompt or grant consent.
#[derive(Clone, Copy, Debug, Default, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Surface {
    #[default]
    Ask,
    Today,
    Orders,
    Renewals,
    Recap,
    Tool,
    Notes,
    Voice,
    Settings,
    Park,
    Resume,
}

impl Surface {
    const fn path(self) -> Option<&'static str> {
        Some(match self {
            Self::Ask => "index.html#ask",
            Self::Today => "index.html#today",
            Self::Orders => "index.html#orders",
            Self::Renewals => "index.html#renewals",
            Self::Recap => "index.html#recap",
            Self::Tool => "index.html#tool",
            Self::Notes => "index.html#notes",
            Self::Voice => "index.html#voice",
            Self::Settings => "index.html#settings",
            Self::Park | Self::Resume => return None,
        })
    }
}

// The focusable part of the island stays on its own permission boundary.
// Use physical coordinates throughout, including negative monitor origins.
pub fn anchor_panel(app: &AppHandle, panel: &tauri::WebviewWindow) -> Result<(), WindowError> {
    let failed = |_| WindowError::SettingsShowFailed;
    let bar = app
        .get_webview_window(ISLAND_LABEL)
        .ok_or(WindowError::SettingsUnavailable)?;
    let area = monitor_area(&bar).ok_or(WindowError::SettingsUnavailable)?;
    let scale = bar.scale_factor().map_err(failed)?;
    let origin = bar.outer_position().map_err(failed)?;
    let ideal = tauri::LogicalSize::new(740.0, 446.0).to_physical::<u32>(scale);
    let gap = tauri::LogicalSize::new(16.0, 92.0).to_physical::<u32>(scale);
    let y = origin.y.max(area.y).saturating_add_unsigned(gap.height);
    let available = area
        .y
        .saturating_add_unsigned(area.height)
        .saturating_sub(y);
    let width = ideal.width.min(area.width.saturating_sub(gap.width));
    let height = ideal.height.min(
        u32::try_from(available)
            .unwrap_or(0)
            .saturating_sub(gap.width),
    );
    if width == 0 || height == 0 {
        return Err(WindowError::SettingsUnavailable);
    }
    let x = area.x.saturating_add_unsigned((area.width - width) / 2);
    panel
        .set_position(tauri::PhysicalPosition::new(x, y))
        .map_err(failed)?;
    panel
        .set_size(tauri::PhysicalSize::new(width, height))
        .map_err(failed)
}

/// Show a surface attached to the active island.
///
/// # Errors
/// Returns `{ code, message }` with a `window/*` code.
#[tauri::command]
pub async fn open_settings_window(app: AppHandle, page: Option<Surface>) -> Result<(), IpcError> {
    let page = page.unwrap_or_default();
    let window = if let Some(existing) = app.get_webview_window(SETTINGS_LABEL) {
        if matches!(page, Surface::Park) {
            existing
                .emit_to(SETTINGS_LABEL, "assistant:park", ())
                .map_err(|_| WindowError::SettingsShowFailed)?;
            return Ok(());
        }
        existing
            .emit_to(SETTINGS_LABEL, "assistant:page", page)
            .map_err(|_| WindowError::SettingsShowFailed)?;
        existing
    } else {
        let Some(path) = page.path() else {
            return Ok(());
        };
        tauri::WebviewWindowBuilder::new(&app, SETTINGS_LABEL, tauri::WebviewUrl::App(path.into()))
            .title("REVA · Asisten")
            .inner_size(740.0, 446.0)
            .visible(false)
            .decorations(false)
            .shadow(false)
            .transparent(true)
            .always_on_top(true)
            .skip_taskbar(true)
            .resizable(false)
            .on_navigation(|url| {
                matches!(url.scheme(), "http" | "https")
                    && url.host_str() == Some("tauri.localhost")
                    && matches!(url.path(), "/" | "/index.html")
            })
            .build()
            .map_err(|_| WindowError::SettingsUnavailable)?
    };
    anchor_panel(&app, &window)?;
    let _ = window.unminimize();
    window
        .show()
        .and_then(|()| window.set_focus())
        .map_err(|_| WindowError::SettingsShowFailed)?;
    let _ = app.emit_to(ISLAND_LABEL, "assistant:open", page);
    Ok(())
}

#[cfg(test)]
mod tests;
