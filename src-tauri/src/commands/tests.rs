//! Command-path tests (IPC-004). Requests enter through `Webview::on_message`, the generated
//! `#[tauri::command]` wrappers and Tauri's per-argument extraction, exactly as in production.
//!
//! What this does not cover: the runtime is Tauri's mock runtime, and its mock context carries
//! no capability ACL, so window permissions and the OS transport are proven only by the native
//! smoke run (IPC-003). The region commands run here against a `PocState` without a native
//! window or watcher (`PocState::detached`); the cursor watcher is not exercised.

use anyhow::{Context as _, ensure};
use serde_json::{Value, json};
use tauri::ipc::{CallbackFn, InvokeBody};
use tauri::test::{
    INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder, mock_context, noop_assets,
};
use tauri::webview::{InvokeRequest, PageLoadEvent};
use tauri::{App, Manager as _, WebviewWindow, WebviewWindowBuilder};

use crate::app::AppCore;
use crate::platform::windows::poc::{
    DocumentToken, PocState, document_event, on_navigation, route_navigation, token_script,
};
use crate::registry::Registry;

const FIXTURE_JSON: &str = include_str!("../../../tests/registry/ipc-contract.fixture.json");

fn app() -> anyhow::Result<(App<MockRuntime>, WebviewWindow<MockRuntime>)> {
    let app = mock_builder()
        .manage(AppCore::new(Registry::load_embedded()?))
        .invoke_handler(tauri::generate_handler![
            super::dispatch_feature,
            super::get_settings_snapshot,
            super::update_setting,
            super::request_permission,
            super::get_feature_status
        ])
        .build(mock_context(noop_assets()))
        .context("mock app must build")?;
    let window = WebviewWindowBuilder::new(&app, "island", tauri::WebviewUrl::default())
        .build()
        .context("mock window must build")?;
    Ok((app, window))
}

/// One IPC call. `Ok` is the command's reply, `Err` whatever the caller's `catch` receives.
fn invoke(
    window: &WebviewWindow<MockRuntime>,
    command: &str,
    args: Value,
) -> anyhow::Result<Result<Value, Value>> {
    let request = InvokeRequest {
        cmd: command.to_owned(),
        callback: CallbackFn(0),
        error: CallbackFn(1),
        url: "http://tauri.localhost".parse()?,
        body: InvokeBody::Json(args),
        headers: tauri::http::HeaderMap::default(),
        invoke_key: INVOKE_KEY.to_owned(),
    };
    Ok(match get_ipc_response(window, request) {
        Ok(body) => Ok(body.deserialize::<Value>()?),
        Err(error) => Err(error),
    })
}

fn code(result: &Result<Value, Value>) -> Option<&str> {
    result.as_ref().err()?.get("code")?.as_str()
}

/// Tauri's own refusals are plain strings, never the `{ code, message }` envelope.
fn refused_by_tauri(result: &Result<Value, Value>, mentions: &str) -> bool {
    matches!(result, Err(Value::String(message)) if message.contains(mentions))
}

fn with_extras(args: &Value) -> anyhow::Result<Value> {
    let mut args = args.clone();
    let fields = args.as_object_mut().context("args is an object")?;
    for (key, value) in [
        ("bypass", json!(true)),
        ("enabled", json!(true)),
        ("safeModeActive", json!(false)),
        ("granted", json!(["system_audio_or_audio_device", "camera"])),
        (
            "policy",
            json!({ "safeModeActive": false, "granted": ["camera"] }),
        ),
        ("request_id", json!("snake-case-spelling")),
    ] {
        fields.insert(key.to_owned(), value);
    }
    Ok(args)
}

/// N1: Tauri reads each declared argument by key and never looks at the rest of the object.
/// Extra top-level fields are therefore dropped, not refused, and they cannot reach
/// `registry::authorize`: every gate answers exactly as it does without them.
#[test]
fn ipc_004_extra_top_level_fields_are_dropped_and_skip_no_gate() -> anyhow::Result<()> {
    let (_app, window) = app()?;
    let cases = [
        (
            json!({ "featureId": 1, "action": "play", "requestId": "r" }),
            "dispatch/service-unavailable",
        ),
        (
            json!({ "featureId": 999, "action": "open", "requestId": "r" }),
            "dispatch/unknown-feature",
        ),
        (
            json!({ "featureId": 1, "action": "delete-all", "requestId": "r" }),
            "dispatch/unknown-action",
        ),
        (
            json!({ "featureId": 5, "action": "open", "requestId": "r" }),
            "dispatch/feature-disabled",
        ),
        (
            json!({ "featureId": 32, "action": "open", "requestId": "r" }),
            "dispatch/safe-mode-blocked",
        ),
        (
            json!({ "featureId": 1, "action": "play", "requestId": "" }),
            "dispatch/invalid-request",
        ),
    ];
    for (args, expected) in cases {
        let plain = invoke(&window, "dispatch_feature", args.clone())?;
        ensure!(code(&plain) == Some(expected), "{args}: {plain:?}");
        let extra = invoke(&window, "dispatch_feature", with_extras(&args)?)?;
        ensure!(
            extra == plain,
            "extras changed the outcome of {args}: {extra:?}"
        );
    }
    // The extras did not flip any state behind the gates either.
    let snapshot = invoke(&window, "get_settings_snapshot", json!({}))?;
    let fixture: Value = serde_json::from_str(FIXTURE_JSON)?;
    ensure!(snapshot.ok().as_ref() == fixture.pointer("/get_settings_snapshot/response"));
    Ok(())
}

/// A missing, misspelled or mistyped declared argument never reaches the handler.
#[test]
fn ipc_004_missing_or_mistyped_arguments_are_refused_by_tauri() -> anyhow::Result<()> {
    let (_app, window) = app()?;
    let cases = [
        (json!({ "featureId": 1, "action": "open" }), "requestId"),
        (json!({ "action": "open", "requestId": "r" }), "featureId"),
        (
            json!({ "feature_id": 1, "action": "open", "requestId": "r" }),
            "featureId",
        ),
        (
            json!({ "featureId": "one", "action": "open", "requestId": "r" }),
            "featureId",
        ),
        (
            json!({ "featureId": -1, "action": "open", "requestId": "r" }),
            "featureId",
        ),
        (
            json!({ "featureId": 1.5, "action": "open", "requestId": "r" }),
            "featureId",
        ),
        (
            json!({ "featureId": 1, "action": 7, "requestId": "r" }),
            "action",
        ),
    ];
    for (args, argument) in cases {
        let result = invoke(&window, "dispatch_feature", args.clone())?;
        ensure!(refused_by_tauri(&result, argument), "{args}: {result:?}");
    }
    // `payload` is the one optional argument: absent and null both mean "no payload".
    for args in [
        json!({ "featureId": 1, "action": "open", "requestId": "r" }),
        json!({ "featureId": 1, "action": "open", "requestId": "r", "payload": null }),
    ] {
        let result = invoke(&window, "dispatch_feature", args)?;
        ensure!(
            code(&result) == Some("dispatch/service-unavailable"),
            "{result:?}"
        );
    }
    let unregistered = invoke(&window, "set_island_bounds", json!({}))?;
    ensure!(
        refused_by_tauri(&unregistered, "not found"),
        "{unregistered:?}"
    );
    Ok(())
}

/// The other commands answer the shared fixture when called with their documented argument names.
#[test]
fn ipc_004_other_commands_match_the_fixture_over_ipc() -> anyhow::Result<()> {
    let (_app, window) = app()?;
    let fixture: Value = serde_json::from_str(FIXTURE_JSON)?;
    let at = |pointer: &str| {
        fixture
            .pointer(pointer)
            .cloned()
            .with_context(|| format!("no value at {pointer}"))
    };

    let status = invoke(&window, "get_feature_status", json!({}))?;
    let rows = status.ok().context("get_feature_status must succeed")?;
    ensure!(rows.as_array().map(Vec::len) == Some(240));
    ensure!(rows.get(0) == Some(&at("/get_feature_status/first")?));

    let asked = invoke(
        &window,
        "request_permission",
        at("/request_permission/request")?,
    )?;
    ensure!(
        asked == Ok(at("/request_permission/response")?),
        "{asked:?}"
    );
    for case in at("/request_permission/errors")?
        .as_array()
        .context("errors is an array")?
    {
        let request = case.get("request").cloned().context("request")?;
        let result = invoke(&window, "request_permission", request)?;
        ensure!(
            code(&result) == case.get("code").and_then(Value::as_str),
            "{result:?}"
        );
    }

    for case in at("/update_setting/errors")?
        .as_array()
        .context("errors is an array")?
    {
        let request = case.get("request").cloned().context("request")?;
        let result = invoke(&window, "update_setting", request)?;
        ensure!(
            code(&result) == case.get("code").and_then(Value::as_str),
            "{result:?}"
        );
    }
    let misnamed = invoke(
        &window,
        "update_setting",
        json!({ "setting": at("/update_setting/request/change")? }),
    )?;
    ensure!(refused_by_tauri(&misnamed, "change"), "{misnamed:?}");
    let updated = invoke(&window, "update_setting", at("/update_setting/request")?)?;
    ensure!(
        updated == Ok(at("/update_setting/response")?),
        "{updated:?}"
    );
    Ok(())
}

/// F-05: consent is a settings change. It travels the same command path as every other
/// change, and `request_permission` reports it without ever granting by itself.
#[test]
fn ipc_004_consent_is_given_and_revoked_through_update_setting() -> anyhow::Result<()> {
    let (_app, window) = app()?;
    let fixture: Value = serde_json::from_str(FIXTURE_JSON)?;
    let at = |pointer: &str| {
        fixture
            .pointer(pointer)
            .cloned()
            .with_context(|| format!("no value at {pointer}"))
    };
    let ask = json!({ "featureId": 158, "permission": "camera" });
    let state = |window: &WebviewWindow<MockRuntime>| -> anyhow::Result<Option<Value>> {
        let reply = invoke(window, "request_permission", ask.clone())?;
        Ok(reply.ok().and_then(|status| status.get("state").cloned()))
    };

    // Asking never grants.
    ensure!(state(&window)? == Some(json!("pending")));
    ensure!(state(&window)? == Some(json!("pending")));

    let granted = invoke(
        &window,
        "update_setting",
        at("/update_setting/consent/request")?,
    )?;
    ensure!(
        granted == Ok(at("/update_setting/consent/response")?),
        "{granted:?}"
    );
    ensure!(state(&window)? == Some(json!("granted")));
    let snapshot = invoke(&window, "get_settings_snapshot", json!({}))?;
    ensure!(snapshot == granted);

    let revoke = json!({ "change": { "kind": "permission-consent", "permission": "camera", "granted": false } });
    let revoked = invoke(&window, "update_setting", revoke)?
        .ok()
        .context("revoke must succeed")?;
    ensure!(revoked.get("grantedPermissions") == Some(&json!([])));
    ensure!(state(&window)? == Some(json!("pending")));
    // Consent given to one kind never leaks into the dispatcher for another feature.
    let blocked = invoke(
        &window,
        "dispatch_feature",
        json!({ "featureId": 15, "action": "open", "requestId": "r" }),
    )?;
    ensure!(
        code(&blocked) == Some("dispatch/permission-required"),
        "{blocked:?}"
    );
    Ok(())
}

/// F08-01 / D-023 and D-031: the production island window can neither take focus by default
/// nor resize itself or emit events; only the POC harness configs grant those, to the island,
/// in a capability of their own.
#[test]
fn f08_01_island_is_non_focusable_and_its_capability_is_minimal() -> anyhow::Result<()> {
    let config: Value = serde_json::from_str(include_str!("../../tauri.conf.json"))?;
    let island = config
        .pointer("/app/windows")
        .and_then(Value::as_array)
        .and_then(|windows| {
            windows
                .iter()
                .find(|w| w.get("label") == Some(&json!("island")))
        })
        .context("tauri.conf.json declares the island window")?;
    ensure!(island.get("focus") == Some(&json!(false)));
    ensure!(island.get("focusable") == Some(&json!(false)));
    // Production enables every file in capabilities/, so none of them may carry the harness grants.
    ensure!(config.pointer("/app/security/capabilities").is_none());

    let harness_only = ["core:event:allow-emit", "core:window:allow-set-size"];
    let capability: Value = serde_json::from_str(include_str!("../../capabilities/island.json"))?;
    let permissions = capability
        .pointer("/permissions")
        .and_then(Value::as_array)
        .context("island capability lists permissions")?;
    for permission in permissions {
        let name = permission.as_str().context("permission is a string")?;
        ensure!(
            !harness_only.contains(&name),
            "{name} is in the production island capability"
        );
        ensure!(
            !name.starts_with("core:window:allow-set-")
                && !name.starts_with("core:event:allow-emit"),
            "{name} lets the island resize or emit"
        );
    }

    for (file, harness) in [
        (
            "tauri.poc.conf.json",
            include_str!("../../tauri.poc.conf.json"),
        ),
        (
            "tauri.ipc-smoke.conf.json",
            include_str!("../../tauri.ipc-smoke.conf.json"),
        ),
        (
            "tauri.layout.conf.json",
            include_str!("../../tauri.layout.conf.json"),
        ),
    ] {
        let harness: Value = serde_json::from_str(harness)?;
        let capabilities = harness
            .pointer("/app/security/capabilities")
            .and_then(Value::as_array)
            .with_context(|| format!("{file} lists its capabilities"))?;
        let inline: Vec<&Value> = capabilities.iter().filter(|c| c.is_object()).collect();
        ensure!(inline.len() == 1, "{file}: one inline harness capability");
        let grants = inline.first().and_then(|c| c.get("permissions"));
        let bounded = "allow-resize-interactive-geometry";
        let is_layout = file == "tauri.layout.conf.json";
        let prohibited = if is_layout { harness_only[1] } else { bounded };
        ensure!(
            !grants
                .and_then(Value::as_array)
                .is_some_and(|list| list.contains(&json!(prohibited))),
            "{file} should not allow {prohibited}"
        );
        let required = if is_layout {
            [harness_only[0], bounded]
        } else {
            harness_only
        };
        for permission in required {
            ensure!(
                grants
                    .and_then(Value::as_array)
                    .is_some_and(|list| list.contains(&json!(permission))),
                "{file} must grant {permission} in its own capability"
            );
        }
        ensure!(inline.first().and_then(|c| c.get("windows")) == Some(&json!(["island"])));
        for window in harness
            .pointer("/app/windows")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            ensure!(
                window.get("focusable") == Some(&json!(false)),
                "{file}: window stays non-focusable"
            );
        }
    }
    Ok(())
}

/// The island with both region commands behind the generated IPC wrappers, a `PocState` and a
/// Settings window. The mock runtime raises no page-load events; tests raise them through
/// `document_event`, the function the app's `on_page_load` hook calls, where `WebView2` would.
fn island() -> anyhow::Result<(
    App<MockRuntime>,
    WebviewWindow<MockRuntime>,
    WebviewWindow<MockRuntime>,
)> {
    let app = mock_builder()
        .manage(AppCore::new(Registry::load_embedded()?))
        .manage(PocState::detached())
        .plugin(
            tauri::plugin::Builder::<MockRuntime>::new("reva-nav")
                .on_navigation(on_navigation)
                .build(),
        )
        .invoke_handler(tauri::generate_handler![
            super::get_bootstrap_state,
            super::update_interactive_regions
        ])
        .build(mock_context(noop_assets()))
        .context("mock app must build")?;
    let island = WebviewWindowBuilder::new(&app, "island", tauri::WebviewUrl::default())
        .build()
        .context("mock island must build")?;
    let settings = WebviewWindowBuilder::new(&app, "settings", tauri::WebviewUrl::default())
        .build()
        .context("mock settings window must build")?;
    Ok((app, island, settings))
}

/// The token a document received: the one string literal in the script the host evaluated.
fn token_in(script: &str) -> anyhow::Result<String> {
    const VALUE: &str = "value:\"";
    let start = script.find(VALUE).context("script installs a value")? + VALUE.len();
    let rest = script.get(start..).context("value text")?;
    let token = rest
        .get(..rest.find('"').context("closing quote")?)
        .context("token")?;
    ensure!(
        DocumentToken::parse(token).is_ok(),
        "well-formed token {token}"
    );
    ensure!(script.contains("w.dispatchEvent(new Event(\"reva:document-token\"))"));
    ensure!(script.contains("writable:false,configurable:false"));
    ensure!(script.contains("return \"held:\"") && script.contains("return \"installed\""));
    ensure!(
        !script.contains("localStorage")
            && !script.contains("sessionStorage")
            && !script.contains("location")
    );
    Ok(token.to_owned())
}

// Model the native retry by feeding its exact URL back through the plugin.
fn decide(island: &WebviewWindow<MockRuntime>, url: &tauri::Url) -> anyhow::Result<tauri::Url> {
    let mut retry = None;
    let allowed = route_navigation(island.as_ref(), url, |target| retry = Some(target));
    if allowed {
        ensure!(retry.is_none());
        return Ok(url.clone());
    }
    let target = retry.context("expected a correlated retry")?;
    ensure!(on_navigation(island.as_ref(), &target));
    Ok(target)
}

/// `ContentLoading` of a new island document; `Ok(token)` is what the host handed to it.
fn start(island: &WebviewWindow<MockRuntime>) -> anyhow::Result<String> {
    let url = decide(island, &"http://tauri.localhost/".parse()?)?;
    let (token, script) = document_event(island.as_ref(), PageLoadEvent::Started, &url)
        .context("the new document received a token script")?;
    let wire = token_in(&script)?;
    ensure!(wire == token.to_wire());
    Ok(wire)
}

fn bootstrap(
    island: &WebviewWindow<MockRuntime>,
    token: &str,
) -> anyhow::Result<Result<Value, Value>> {
    invoke(
        island,
        "get_bootstrap_state",
        json!({ "documentToken": token }),
    )
}

fn session_of(reply: &Result<Value, Value>) -> Option<u64> {
    reply.as_ref().ok()?.get("webviewSession")?.as_u64()
}

fn write(
    island: &WebviewWindow<MockRuntime>,
    session: u64,
    revision: u64,
    id: &str,
) -> anyhow::Result<Result<Value, Value>> {
    let state = island.try_state::<PocState>().context("state")?;
    let proof = match state.measure_regions(session, || Some(mock_geometry())) {
        Ok((_, proof, _)) => Some(proof),
        // Send stale requests through the wrapper too, to test error precedence.
        Err(crate::platform::windows::poc::RegionError::StaleSession { .. }) => None,
        Err(error) => return Err(error.into()),
    };
    write_with_proof(island, session, revision, id, proof.as_deref())
}

const fn mock_geometry() -> crate::app::HostGeometry {
    let rect = crate::app::PhysicalRect {
        x: 0,
        y: 0,
        width: 160,
        height: 32,
    };
    crate::app::HostGeometry {
        client_bounds: Some(rect),
        work_area: Some(rect),
        scale_factor: Some(1.0),
    }
}

fn write_with_proof(
    island: &WebviewWindow<MockRuntime>,
    session: u64,
    revision: u64,
    id: &str,
    proof: Option<&str>,
) -> anyhow::Result<Result<Value, Value>> {
    invoke(
        island,
        "update_interactive_regions",
        json!({
            "webviewSession": session, "revision": revision, "dpiScale": 1.0,
            "geometryProof": proof,
            "regions": [{ "id": id, "x": 0, "y": 0, "w": 10, "h": 10, "margin": 0 }],
        }),
    )
}

#[test]
fn ipc_requires_the_proof_taken_before_layout() -> anyhow::Result<()> {
    let (app, window, _) = island()?;
    let token = start(&window)?;
    let session = session_of(&bootstrap(&window, &token)?).context("session")?;
    let state = app.try_state::<PocState>().context("state")?;
    let (_, old, _) = state.measure_regions(session, || Some(mock_geometry()))?;
    let (_, live, _) = state.measure_regions(session, || Some(mock_geometry()))?;
    for proof in [None, Some(old.as_str())] {
        let reply = write_with_proof(&window, session, 8, "old", proof)?;
        ensure!(code(&reply) == Some("regions/stale-geometry"));
        ensure!(readback(&app)? == (0, Vec::new()));
    }
    ensure!(write_with_proof(&window, session, 8, "live", Some(&live))?.is_ok());
    ensure!(readback(&app)? == (8, ids(&["live"])));
    let mut geometry = mock_geometry();
    geometry.work_area = None;
    let (host, proof, active) = state.measure_regions(session, || Some(geometry))?;
    ensure!(host.work_area.is_none() && active.is_none());
    state.apply_regions(session, 9, 1.0, Vec::new(), Some(&proof))?;
    let (_, _, empty) = state.measure_regions(session, || Some(mock_geometry()))?;
    ensure!(empty.is_none());
    Ok(())
}

/// Readback straight from the store, so it issues no session and changes nothing.
fn readback(app: &App<MockRuntime>) -> anyhow::Result<(u64, Vec<String>)> {
    Ok(app
        .try_state::<PocState>()
        .context("PocState is managed")?
        .readback())
}

fn ids(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

/// R2 lifecycle over IPC: only `Started` of the island mints a token; `Finished` and another
/// window's navigation do not. Each document gets a different token, the previous one is dead
/// at once, and missing or malformed tokens are refused before any state changes.
#[test]
fn r2_tokens_follow_the_island_document_lifecycle_over_ipc() -> anyhow::Result<()> {
    let (app, island, settings) = island()?;
    let forged = format!("1-{}", "1".repeat(32));
    ensure!(code(&bootstrap(&island, &forged)?) == Some("regions/stale-document"));

    let old_token = start(&island)?;
    let old = session_of(&bootstrap(&island, &old_token)?).context("old session")?;
    ensure!(write(&island, old, 1, "old-document")?.is_ok());
    // Neither a finished load nor another window's navigation starts a new island document.
    let url = "http://tauri.localhost/".parse()?;
    ensure!(document_event(island.as_ref(), PageLoadEvent::Finished, &url).is_none());
    ensure!(document_event(settings.as_ref(), PageLoadEvent::Started, &url).is_none());
    ensure!(write(&island, old, 2, "old-document")?.is_ok());

    let new_token = start(&island)?;
    ensure!(readback(&app)? == (2, Vec::new()));
    ensure!(new_token != old_token);
    ensure!(code(&write(&island, old, 3, "old-document")?) == Some("regions/stale-session"));
    let fresh = bootstrap(&island, &new_token)?;
    ensure!(fresh.as_ref().ok().and_then(|s| s.get("regionRevision")) == Some(&json!(2)));
    let new = session_of(&fresh).context("new session")?;
    ensure!(write(&island, new, 3, "new-document")?.is_ok());
    ensure!(code(&bootstrap(&island, &old_token)?) == Some("regions/stale-document"));
    ensure!(write(&island, new, 4, "new-document")?.is_ok());
    ensure!(readback(&app)? == (4, ids(&["new-document"])));

    for malformed in [
        "SyntheticSecret123",
        "0f8e2c1a-3b4d-4e5f-8a9b-0c1d2e3f4a5b",
        "0f8e2c1a3b4d4e5f8a9b0c1d2e3f4a5b",
        &format!("{new_token}0"),
        &format!("0{new_token}"),
    ] {
        ensure!(code(&bootstrap(&island, malformed)?) == Some("regions/invalid-document"));
    }
    ensure!(refused_by_tauri(
        &invoke(&island, "get_bootstrap_state", json!({}))?,
        "documentToken"
    ));
    ensure!(refused_by_tauri(
        &invoke(
            &island,
            "get_bootstrap_state",
            json!({ "documentId": new_token })
        )?,
        "documentToken"
    ));
    // None of the refusals above revoked the current session.
    ensure!(write(&island, new, 5, "new-document")?.is_ok());
    ensure!(readback(&app)? == (5, ids(&["new-document"])));
    Ok(())
}

/// R2 probes 1, 2 and 10 over IPC: OLD's token is refused once NEW started, OLD's session
/// writes nothing, NEW bootstraps, writes and reads back.
#[test]
fn r2_ipc_probe_1_2_old_token_refused_new_document_writes() -> anyhow::Result<()> {
    let (app, island, _settings) = island()?;
    let a = start(&island)?;
    let old = session_of(&bootstrap(&island, &a)?).context("old session")?;
    ensure!(write(&island, old, 1, "old-document")?.is_ok());

    let b = start(&island)?;
    ensure!(code(&bootstrap(&island, &a)?) == Some("regions/stale-document"));
    ensure!(code(&write(&island, old, 2, "old-document")?) == Some("regions/stale-session"));
    ensure!(readback(&app)? == (1, Vec::new()));

    let new = session_of(&bootstrap(&island, &b)?).context("new session")?;
    ensure!(new == old + 1, "the refusal issued no session");
    ensure!(write(&island, new, 2, "new-document")?.is_ok());
    ensure!(readback(&app)? == (2, ids(&["new-document"])));
    ensure!(code(&bootstrap(&island, &a)?) == Some("regions/stale-document"));
    ensure!(code(&write(&island, old, 3, "old-document")?) == Some("regions/stale-session"));
    ensure!(readback(&app)? == (2, ids(&["new-document"])));
    Ok(())
}

/// R2 probes 3 and 10 over IPC (R1-T2-01): OLD's first bootstrap arrives after NEW started.
/// No session is issued to it, NEW's slot stays open, and no session number writes.
#[test]
fn r2_ipc_probe_3_first_old_bootstrap_after_new_started_is_refused() -> anyhow::Result<()> {
    let (app, island, _settings) = island()?;
    let a = start(&island)?; // OLD never bootstraps before the navigation
    let b = start(&island)?;
    ensure!(code(&bootstrap(&island, &a)?) == Some("regions/stale-document"));
    let zero = write(&island, 0, 1, "old-document")?;
    ensure!(code(&zero) == Some("regions/stale-geometry"));
    for session in [1, 2] {
        ensure!(
            code(&write(&island, session, 1, "old-document")?) == Some("regions/stale-session")
        );
    }
    ensure!(readback(&app)? == (0, Vec::new()));
    let new = session_of(&bootstrap(&island, &b)?).context("NEW is not locked out")?;
    ensure!(new == 1, "OLD's refused request consumed no session");
    ensure!(write(&island, new, 1, "new-document")?.is_ok());
    ensure!(code(&bootstrap(&island, &a)?) == Some("regions/stale-document"));
    ensure!(write(&island, new, 2, "new-document")?.is_ok());
    ensure!(readback(&app)? == (2, ids(&["new-document"])));
    Ok(())
}

/// R2 probes 4 and 10 over IPC (R1-T2-02): 66 island documents, every second one never
/// bootstraps. No earlier token, and no session an earlier document held, writes again.
#[test]
fn r2_ipc_probe_4_no_token_regains_authority_after_sixty_six_documents() -> anyhow::Result<()> {
    const DOCUMENTS: u64 = 66;
    let (app, island, _settings) = island()?;
    let mut tokens = Vec::new();
    let mut held = Vec::new();
    for n in 1..=DOCUMENTS {
        let token = start(&island)?;
        ensure!(!tokens.contains(&token), "document {n} got a fresh token");
        if n % 2 == 1 {
            let session = session_of(&bootstrap(&island, &token)?).context("session")?;
            ensure!(write(&island, session, n, &format!("doc-{n}"))?.is_ok());
            held.push(session);
        }
        tokens.push(token);
    }
    let (current, earlier) = tokens.split_last().context("documents started")?;
    for token in earlier {
        ensure!(code(&bootstrap(&island, token)?) == Some("regions/stale-document"));
    }
    for session in &held {
        ensure!(
            code(&write(&island, *session, DOCUMENTS + 1, "old-document")?)
                == Some("regions/stale-session")
        );
    }
    ensure!(readback(&app)? == (65, Vec::new()));
    let session = session_of(&bootstrap(&island, current)?).context("current document")?;
    ensure!(
        held.last().map(|last| last + 1) == Some(session),
        "no refusal issued a session"
    );
    ensure!(write(&island, session, DOCUMENTS, "doc-66")?.is_ok());
    ensure!(readback(&app)? == (66, ids(&["doc-66"])));
    Ok(())
}

/// Astra's two T2 R1 IPC probes (`mandatory-ipc-probes.rs`), adapted to R2 with the minimum
/// change: the document start now hands out the token the old document holds (`start` before
/// the navigation it raced), and the wire key is `documentToken`. The assertion is unchanged:
/// the stale document's write must fail; readback shows nothing it sent.
fn astra_ipc_stale_owner_probe(retire_seventeen: bool) -> anyhow::Result<()> {
    let (app, island, _settings) = island()?;
    let first = start(&island)?; // the old document's own start
    if retire_seventeen {
        let session = session_of(&bootstrap(&island, &first)?).context("session issued")?;
        ensure!(write(&island, session, 1, "doc-1")?.is_ok());
        for _ in 2..=17 {
            let token = start(&island)?;
            session_of(&bootstrap(&island, &token)?).context("session issued")?;
        }
    }
    let _new = start(&island)?;
    let old = bootstrap(&island, &first)?;
    let result = match session_of(&old) {
        Some(session) => write(&island, session, 100, "old-document")?,
        None => write(&island, 1, 100, "old-document")?,
    };
    let readback = readback(&app)?;
    println!(
        "retire_seventeen={retire_seventeen} bootstrap={:?} write={result:?} readback={readback:?}",
        code(&old)
    );
    ensure!(
        result.is_err(),
        "stale document received write authority over generated IPC wrappers"
    );
    ensure!(readback == (u64::from(retire_seventeen), Vec::new()));
    Ok(())
}

#[test]
fn t2_r1_ipc_unclaimed_old_bootstrap_must_not_write() -> anyhow::Result<()> {
    astra_ipc_stale_owner_probe(false)
}

#[test]
fn t2_r1_ipc_evicted_old_bootstrap_must_not_write() -> anyhow::Result<()> {
    astra_ipc_stale_owner_probe(true)
}

/// Model of the `WebView2` main-frame event order (Microsoft Learn, "Navigation events for
/// `WebView2` apps"): `NavigationStarting` (again, with the same `NavigationId`, for each
/// redirect) -> `ContentLoading` once the new document commits -> `NavigationCompleted`. A
/// navigation cancelled or superseded before commit raises `NavigationCompleted` with
/// `IsSuccess = false` and never `ContentLoading`. wry 0.55 forwards `ContentLoading` as
/// `Started` and `NavigationCompleted` as `Finished`, without the `NavigationId`. The model
/// calls the plugin decision before commit and hands each evaluated script to the
/// document the `ContentLoading` created (`ExecuteScript` after the commit runs in the new
/// document). It checks the host's state machine under that order; it does not prove the order,
/// the `ExecuteScript` target or the loss of old callbacks on real `WebView2`.
struct WebView2Model<'a> {
    island: &'a WebviewWindow<MockRuntime>,
    targets: std::collections::BTreeMap<u64, tauri::Url>,
    /// Tokens each document received, in creation order.
    documents: Vec<Vec<String>>,
}

impl<'a> WebView2Model<'a> {
    const fn new(island: &'a WebviewWindow<MockRuntime>) -> Self {
        Self {
            island,
            targets: std::collections::BTreeMap::new(),
            documents: Vec::new(),
        }
    }

    fn navigation_starting(&mut self, id: u64) -> anyhow::Result<()> {
        let url = format!("http://tauri.localhost/{id}").parse()?;
        let _previous = self.targets.insert(id, decide(self.island, &url)?);
        Ok(())
    }

    fn target(&self, id: u64) -> anyhow::Result<&tauri::Url> {
        self.targets.get(&id).context("navigation decision")
    }

    /// The navigation commits a new document; returns its index.
    fn content_loading(&mut self, id: u64) -> anyhow::Result<usize> {
        let url = self.target(id)?;
        let (_, script) = document_event(self.island.as_ref(), PageLoadEvent::Started, url)
            .context("a token script for the new document")?;
        self.documents.push(vec![token_in(&script)?]);
        Ok(self.documents.len() - 1)
    }

    /// `NavigationCompleted`, successful or not: `Finished`, which mints nothing.
    fn navigation_completed(&self, id: u64) -> anyhow::Result<()> {
        let url = self.target(id)?;
        ensure!(document_event(self.island.as_ref(), PageLoadEvent::Finished, url).is_none());
        Ok(())
    }

    fn token(&self, document: usize) -> anyhow::Result<&str> {
        let tokens = self.documents.get(document).context("document exists")?;
        ensure!(
            tokens.len() == 1,
            "document {document} received exactly one token"
        );
        tokens.first().map(String::as_str).context("one token")
    }
}

/// R2 probes 5, 6 and 7: overlapping navigations, a redirect and a cancelled navigation, with
/// write/readback after each (probe 10).
#[test]
fn r2_probe_5_6_7_overlap_redirect_and_cancel_in_the_webview2_model() -> anyhow::Result<()> {
    let (app, island, _settings) = island()?;
    let mut webview = WebView2Model::new(&island);
    webview.navigation_starting(1)?;
    let first = webview.content_loading(1)?;
    webview.navigation_completed(1)?;
    let first_session =
        session_of(&bootstrap(&island, webview.token(first)?)?).context("first document")?;
    ensure!(write(&island, first_session, 1, "first")?.is_ok());

    // 5a. A starts, B starts and supersedes A before A commits: A never gets a document or a
    // token, B gets its own, and the document that was current is fenced.
    webview.navigation_starting(2)?;
    webview.navigation_starting(3)?;
    webview.navigation_completed(2)?; // A: IsSuccess = false
    ensure!(readback(&app)? == (1, Vec::new()));
    ensure!(code(&write(&island, first_session, 2, "first")?) == Some("regions/stale-session"));
    ensure!(webview.content_loading(2).is_err());
    let b = webview.content_loading(3)?;
    webview.navigation_completed(3)?;
    ensure!(webview.documents.len() == 2, "A created no document");
    ensure!(webview.token(b)? != webview.token(first)?);
    ensure!(code(&bootstrap(&island, webview.token(first)?)?) == Some("regions/stale-document"));
    ensure!(code(&write(&island, first_session, 3, "first")?) == Some("regions/stale-session"));
    let b_session = session_of(&bootstrap(&island, webview.token(b)?)?).context("B")?;
    ensure!(write(&island, b_session, 3, "doc-b")?.is_ok());
    ensure!(readback(&app)? == (3, ids(&["doc-b"])));

    // 5b. C commits, then D commits before C bootstrapped: each document holds only its own
    // token; C's is dead once D started, and D's was never handed to C.
    webview.navigation_starting(4)?;
    let c = webview.content_loading(4)?;
    webview.navigation_starting(5)?;
    let d = webview.content_loading(5)?;
    webview.navigation_completed(5)?;
    let (c_token, d_token) = (webview.token(c)?.to_owned(), webview.token(d)?.to_owned());
    ensure!(c_token != d_token);
    let owners = webview.documents.iter().filter(|t| t.contains(&d_token));
    ensure!(owners.count() == 1);
    ensure!(code(&bootstrap(&island, &c_token)?) == Some("regions/stale-document"));
    ensure!(code(&write(&island, b_session, 4, "doc-c")?) == Some("regions/stale-session"));
    let d_session = session_of(&bootstrap(&island, &d_token)?).context("D")?;
    ensure!(write(&island, d_session, 4, "doc-d")?.is_ok());
    webview.navigation_completed(4)?; // Late C cannot revoke D.
    ensure!(readback(&app)? == (4, ids(&["doc-d"])));

    // 6. One navigation with two redirects: three NavigationStarting, one commit, one token.
    for _redirect in 0..3 {
        webview.navigation_starting(6)?;
    }
    let e = webview.content_loading(6)?;
    webview.navigation_completed(6)?;
    ensure!(
        webview.documents.len() == 5,
        "the redirects created one document"
    );
    ensure!(code(&bootstrap(&island, &d_token)?) == Some("regions/stale-document"));
    let e_session = session_of(&bootstrap(&island, webview.token(e)?)?).context("E")?;
    ensure!(write(&island, e_session, 5, "doc-e")?.is_ok());

    // A same-document route without a native transition leaves E live.
    ensure!(write(&island, e_session, 6, "doc-e")?.is_ok());
    let again = session_of(&bootstrap(&island, webview.token(e)?)?).context("E again")?;
    ensure!(readback(&app)? == (6, Vec::new()));
    ensure!(write(&island, again, 7, "doc-e")?.is_ok());
    ensure!(code(&write(&island, e_session, 8, "doc-e")?) == Some("regions/stale-session"));
    ensure!(readback(&app)? == (7, ids(&["doc-e"])));
    webview.navigation_starting(7)?;
    ensure!(readback(&app)? == (7, Vec::new()));
    webview.navigation_completed(7)?;
    ensure!(webview.content_loading(7).is_err());
    ensure!(webview.documents.len() == 5);
    ensure!(code(&bootstrap(&island, webview.token(e)?)?) == Some("regions/stale-document"));
    ensure!(code(&write(&island, again, 8, "doc-e")?) == Some("regions/stale-session"));
    ensure!(readback(&app)? == (7, Vec::new()));
    Ok(())
}

#[test]
fn independent_cancellations_do_not_exhaust_the_next_navigation() -> anyhow::Result<()> {
    let (app, island, _settings) = island()?;
    let mut webview = WebView2Model::new(&island);
    webview.navigation_starting(1)?;
    let first = webview.content_loading(1)?;
    webview.navigation_completed(1)?;
    let old = session_of(&bootstrap(&island, webview.token(first)?)?).context("first document")?;
    ensure!(write(&island, old, 1, "first")?.is_ok());
    for id in 2..=4 {
        webview.navigation_starting(id)?;
        webview.navigation_completed(id)?;
        ensure!(webview.content_loading(id).is_err());
        ensure!(readback(&app)? == (1, Vec::new()));
        ensure!(code(&write(&island, old, 2, "first")?) == Some("regions/stale-session"));
    }
    webview.navigation_starting(5)?;
    webview.navigation_completed(4)?;
    let next = webview.content_loading(5)?;
    webview.navigation_completed(5)?;
    let fresh = session_of(&bootstrap(&island, webview.token(next)?)?).context("fresh document")?;
    ensure!(fresh > old);
    ensure!(write(&island, fresh, 2, "fresh")?.is_ok());
    ensure!(readback(&app)? == (2, ids(&["fresh"])));
    Ok(())
}

#[test]
fn cancelled_start_and_delayed_same_url_cannot_claim_b() -> anyhow::Result<()> {
    let (app, island, _) = island()?;
    let view: &tauri::Webview<MockRuntime> = island.as_ref();
    let url = "http://tauri.localhost/layout?x=1#top".parse()?;
    let old = start(&island)?;
    let session = session_of(&bootstrap(&island, &old)?).context("old")?;
    ensure!(write(&island, session, 1, "old")?.is_ok());
    let a = decide(&island, &url)?;
    ensure!(document_event(view, PageLoadEvent::Finished, &a).is_none());
    ensure!(document_event(view, PageLoadEvent::Started, &a).is_none());
    ensure!(readback(&app)? == (1, Vec::new()));
    let b = decide(&island, &url)?;
    ensure!(a != b);
    ensure!(b.fragment() == Some("top"));
    ensure!(b.query().is_some_and(|q| q.ends_with("&x=1")));
    ensure!(document_event(view, PageLoadEvent::Started, &a).is_none());
    ensure!(document_event(view, PageLoadEvent::Finished, &a).is_none());
    let mut wrong = b.clone();
    wrong.set_path("/other");
    ensure!(document_event(view, PageLoadEvent::Started, &wrong).is_none());
    ensure!(code(&bootstrap(&island, &old)?) == Some("regions/stale-document"));
    let (token, _) = document_event(view, PageLoadEvent::Started, &b).context("B")?;
    ensure!(token.generation() == 2);
    let state = app.try_state::<PocState>().context("state")?;
    state.delivered(token, "\"installed\"");
    let fresh = session_of(&bootstrap(&island, &token.to_wire())?).context("fresh")?;
    ensure!(write(&island, fresh, 2, "live")?.is_ok());
    ensure!(document_event(view, PageLoadEvent::Started, &b).is_none());
    ensure!(readback(&app)? == (2, ids(&["live"])));
    Ok(())
}

#[test]
fn history_retags_without_overwriting_app_fields() -> anyhow::Result<()> {
    for query in [
        "__reva_nav=app&x=1",
        "x=1&__reva_nav=app",
        "x=1",
        "__reva_nav=0123456789ABCDEF0123456789ABCDEF-cart&&x=a%2Bb",
    ] {
        let (_app, window, _) = island()?;
        let _cold = start(&window)?;
        let commit = |url: &tauri::Url| -> anyhow::Result<tauri::Url> {
            let target = decide(&window, url)?;
            ensure!(target != *url);
            ensure!(target.fragment() == Some("frag"));
            let fields = target.query().context("query")?;
            let (_, rest) = fields.split_once('&').context("app fields")?;
            ensure!(rest == query);
            ensure!(fields.matches("__reva_nav=").count() == 1);
            document_event(window.as_ref(), PageLoadEvent::Started, &target).context("start")?;
            Ok(target)
        };
        let url = format!("http://tauri.localhost/layout?{query}#frag").parse()?;
        let two = commit(&url)?;
        let three = commit(&two)?;
        let back = commit(&two)?;
        let forward = commit(&three)?;
        ensure!(back != three && forward != back);
    }
    Ok(())
}

#[test]
fn history_rejects_changed_destination_and_pruned_forward() -> anyhow::Result<()> {
    let (_app, window, _) = island()?;
    let _cold = start(&window)?;
    let commit = |url: &tauri::Url| -> anyhow::Result<tauri::Url> {
        let target = decide(&window, url)?;
        document_event(window.as_ref(), PageLoadEvent::Started, &target).context("start")?;
        Ok(target)
    };
    let blocked = |url: &tauri::Url| {
        let mut retry = false;
        !route_navigation(window.as_ref(), url, |_| retry = true) && !retry
    };
    let mut a = commit(&"http://tauri.localhost/a?k=%2B".parse()?)?;
    let b = commit(&"http://tauri.localhost/b".parse()?)?;
    let mut forged = a.clone();
    forged.set_path("/never");
    ensure!(blocked(&forged));
    let mut forged = a.clone();
    let query = a.query().context("marker")?.replace("%2B", "%2b");
    forged.set_query(Some(&query));
    ensure!(blocked(&forged));
    a.set_fragment(Some("part"));
    let back = commit(&a)?;
    ensure!(back.fragment() == Some("part"));
    let forward = commit(&b)?;
    commit(&back)?;
    commit(&"http://tauri.localhost/c".parse()?)?;
    ensure!(blocked(&b) && blocked(&forward));
    Ok(())
}

#[test]
fn cold_start_uses_the_callback_origin_once() -> anyhow::Result<()> {
    let (app, window, settings) = island()?;
    let url =
        "http://tauri.localhost/tests/windows-integration/layout-harness/index.html".parse()?;
    let view: &tauri::Webview<MockRuntime> = window.as_ref();
    let (token, _) = document_event(view, PageLoadEvent::Started, &url).context("cold")?;
    let session = session_of(&bootstrap(&window, &token.to_wire())?).context("session")?;
    ensure!(write(&window, session, 1, "live")?.is_ok());
    let foreign = "http://tauri.localhost.invalid/".parse()?;
    ensure!(!on_navigation(view, &foreign));
    ensure!(on_navigation(settings.as_ref(), &foreign));
    ensure!(document_event(view, PageLoadEvent::Started, &url).is_none());
    ensure!(readback(&app)? == (1, ids(&["live"])));
    Ok(())
}

#[test]
fn unauthorized_cold_start_or_denial_closes_the_initial_slot() -> anyhow::Result<()> {
    for decision in [false, true] {
        let (app, window, _) = island()?;
        let view: &tauri::Webview<MockRuntime> = window.as_ref();
        let bad = "http://user@tauri.localhost/".parse()?;
        if decision {
            ensure!(!on_navigation(view, &bad));
        } else {
            ensure!(document_event(view, PageLoadEvent::Started, &bad).is_none());
        }
        let url = "http://tauri.localhost/".parse()?;
        ensure!(document_event(view, PageLoadEvent::Started, &url).is_none());
        ensure!(readback(&app)? == (0, Vec::new()));
        let token = start(&window)?;
        ensure!(DocumentToken::parse(&token)?.generation() == 1);
        ensure!(session_of(&bootstrap(&window, &token)?).is_some());
    }
    Ok(())
}

/// R3: the host's token script is exactly the shared fixture sample, which the TypeScript suite
/// runs in a fake window (`ipc-contract.test.ts`): installed once, sealed, `held:<g>` after.
#[test]
fn r3_token_script_matches_the_shared_fixture() -> anyhow::Result<()> {
    let fixture: Value = serde_json::from_str(FIXTURE_JSON)?;
    let sample = fixture
        .pointer("/get_bootstrap_state/tokenScript")
        .context("fixture has the token script sample")?;
    let token = sample
        .get("token")
        .and_then(Value::as_str)
        .context("sample token")?;
    let token = DocumentToken::parse(token)?;
    ensure!(Some(token_script(token).as_str()) == sample.get("script").and_then(Value::as_str));
    ensure!(token_in(&token_script(token))? == token.to_wire());
    Ok(())
}

/// R3 over IPC: the receipt the receiving context returns (`ExecuteScript` result, a JSON string)
/// decides whether the token stays usable. Only `"installed"` keeps it; unreadable results and
/// `held` revoke; a late `held` naming the active generation revokes the active token and its
/// session; a late receipt of an older token that does not involve it changes nothing.
#[test]
fn r3_ipc_receipts_from_the_receiving_context_fail_closed() -> anyhow::Result<()> {
    let (app, island, _settings) = island()?;
    let state = app.try_state::<PocState>().context("PocState is managed")?;
    let a = start(&island)?;
    let a_token = DocumentToken::parse(&a)?;
    state.delivered(a_token, "\"installed\"");
    let a_session = session_of(&bootstrap(&island, &a)?).context("installed token")?;
    ensure!(write(&island, a_session, 1, "doc-a")?.is_ok());

    for result in [
        "null",
        "\"\"",
        "\"held:\"",
        "\"held:x\"",
        "{\"held\":1}",
        "garbage",
        "\"held:1\"",
    ] {
        let token = start(&island)?;
        state.delivered(DocumentToken::parse(&token)?, result);
        ensure!(
            code(&bootstrap(&island, &token)?) == Some("regions/stale-document"),
            "{result}"
        );
    }
    ensure!(code(&write(&island, a_session, 2, "doc-a")?) == Some("regions/stale-session"));

    let c = start(&island)?;
    let c_token = DocumentToken::parse(&c)?;
    let c_session = session_of(&bootstrap(&island, &c)?).context("C")?;
    ensure!(write(&island, c_session, 2, "doc-c")?.is_ok());
    state.delivered(a_token, &format!("\"held:{}\"", c_token.generation()));
    ensure!(readback(&app)? == (2, Vec::new()));
    ensure!(code(&bootstrap(&island, &c)?) == Some("regions/stale-document"));
    ensure!(code(&write(&island, c_session, 3, "doc-c")?) == Some("regions/stale-session"));

    let d = start(&island)?;
    let d_session = session_of(&bootstrap(&island, &d)?).context("D")?;
    state.delivered(a_token, "\"installed\"");
    state.delivered(c_token, "null");
    ensure!(write(&island, d_session, 3, "doc-d")?.is_ok());
    ensure!(readback(&app)? == (3, ids(&["doc-d"])));
    Ok(())
}

/// R3 A -> B -> A over IPC is covered in `RegionStore`; here the old document's token keeps
/// failing over the wire after any number of later documents, generation and nonce together.
#[test]
fn r3_ipc_old_wire_token_with_a_later_generation_is_refused() -> anyhow::Result<()> {
    let (_app, island, _settings) = island()?;
    let a = start(&island)?;
    let b = start(&island)?;
    let a_token = DocumentToken::parse(&a)?;
    let b_token = DocumentToken::parse(&b)?;
    let nonce_of = |wire: &str| wire.split_once('-').map(|(_, nonce)| nonce.to_owned());
    let swapped = format!(
        "{}-{}",
        a_token.generation(),
        nonce_of(&b).context("nonce")?
    );
    let bumped = format!(
        "{}-{}",
        b_token.generation(),
        nonce_of(&a).context("nonce")?
    );
    for forged in [&a, &swapped, &bumped] {
        ensure!(code(&bootstrap(&island, forged)?) == Some("regions/stale-document"));
    }
    ensure!(session_of(&bootstrap(&island, &b)?) == Some(1));
    Ok(())
}
