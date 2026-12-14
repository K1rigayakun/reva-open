//! CORE-001 over Tauri's event system. The runtime is Tauri's mock runtime: this proves the
//! wire name and payload a Rust listener receives, not delivery into a real `WebView2`.

use std::sync::{Arc, Mutex, PoisonError};

use anyhow::{Context as _, ensure};
use serde_json::{Value, json};
use tauri::test::{mock_builder, mock_context, noop_assets};
use tauri::{Listener as _, Manager as _};

use super::forward_events;
use crate::app::AppCore;
use crate::domain::feature::PermissionKind;
use crate::registry::{DispatchFeatureRequest, Registry};

#[test]
fn core_001_events_reach_tauri_listeners_under_their_wire_names() -> anyhow::Result<()> {
    let app = mock_builder()
        .manage(AppCore::new(Registry::load_embedded()?))
        .build(mock_context(noop_assets()))
        .context("mock app must build")?;
    forward_events(app.handle());

    let heard = Arc::new(Mutex::new(Vec::new()));
    for name in ["safe-mode:changed", "permission:status-changed"] {
        let sink = Arc::clone(&heard);
        app.listen_any(name, move |event| {
            sink.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push((name, event.payload().to_owned()));
        });
    }

    let core = app.state::<AppCore>();
    core.set_consent(PermissionKind::Camera, true);
    core.set_consent(PermissionKind::Camera, false);
    let _ = core.dispatch(DispatchFeatureRequest {
        feature_id: 1,
        action: "open".to_owned(),
        payload: None,
        request_id: "r".to_owned(),
    });

    let heard = heard.lock().unwrap_or_else(PoisonError::into_inner).clone();
    let heard: Vec<(&str, Value)> = heard
        .iter()
        .map(|(name, payload)| Ok((*name, serde_json::from_str(payload)?)))
        .collect::<anyhow::Result<_>>()?;
    let expected = [
        (
            "permission:status-changed",
            json!({ "eventVersion": 1, "sequence": 1, "permission": "camera", "state": "granted",
                    "activeFeatureIds": [], "sourceFeatureId": null }),
        ),
        (
            "safe-mode:changed",
            json!({ "eventVersion": 1, "sequence": 2, "mode": "active",
                    "trigger": "detector-unavailable", "processName": null,
                    "disabledFeatureIds": [4, 32, 68, 168, 223, 230, 235, 236] }),
        ),
        (
            "permission:status-changed",
            json!({ "eventVersion": 1, "sequence": 3, "permission": "camera", "state": "pending",
                    "activeFeatureIds": [], "sourceFeatureId": null }),
        ),
    ];
    ensure!(heard == expected, "{heard:?}");
    Ok(())
}
