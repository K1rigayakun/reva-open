//! Contract tests of the IPC command logic (IPC-001).
//!
//! The wire samples live in `tests/registry/ipc-contract.fixture.json`, which the TypeScript
//! client test reads too. These tests call [`AppCore`] directly: they prove payload, reply and
//! error shapes, not the Tauri transport or the capability ACL.

use anyhow::{Context as _, ensure};
use serde_json::{Value, json};

use super::*;
use crate::commands::WindowError;
use crate::error::IpcError;
use crate::platform::windows::poc::{MAX_SAFE_REVISION, Region, RegionError, RegionStore};
use crate::registry::DispatchError;

mod native;
mod policy;

const FIXTURE_JSON: &str = include_str!("../../../tests/registry/ipc-contract.fixture.json");

fn fixture() -> anyhow::Result<Value> {
    serde_json::from_str(FIXTURE_JSON).context("fixture must parse")
}

fn at<'a>(doc: &'a Value, pointer: &str) -> anyhow::Result<&'a Value> {
    doc.pointer(pointer)
        .with_context(|| format!("no value at {pointer}"))
}

fn list<'a>(doc: &'a Value, pointer: &str) -> anyhow::Result<&'a Vec<Value>> {
    at(doc, pointer)?
        .as_array()
        .with_context(|| format!("{pointer} is an array"))
}

fn core() -> anyhow::Result<AppCore> {
    Ok(AppCore::new(Registry::load_embedded()?))
}

/// Takes the core out of Safe Mode the way production does: consent for the engine feature,
/// then clear detector reports until the release is stable and the cleanup step has run.
fn leave_safe_mode(core: &AppCore, clock: &std::sync::atomic::AtomicU64) -> anyhow::Result<()> {
    core.set_consent(PermissionKind::WindowsSystemControl, true);
    for seconds in [2, 4, 6, 8, 10] {
        clock.store(seconds, std::sync::atomic::Ordering::SeqCst);
        core.observe(core.now(), Observation::Clear);
    }
    ensure!(!core.runtime().policy.safe_mode_active);
    Ok(())
}

fn rect(value: &Value) -> anyhow::Result<PhysicalRect> {
    let field = |name: &str| {
        value
            .get(name)
            .and_then(Value::as_i64)
            .context("rect field")
    };
    Ok(PhysicalRect {
        x: i32::try_from(field("x")?)?,
        y: i32::try_from(field("y")?)?,
        width: u32::try_from(field("width")?)?,
        height: u32::try_from(field("height")?)?,
    })
}

/// Compares a reply with a fixture sample, ignoring the two per-process fields.
fn same_bootstrap(actual: &BootstrapState, expected: &Value) -> anyhow::Result<bool> {
    let mut actual = serde_json::to_value(actual)?;
    let mut expected = expected.clone();
    for document in [&mut actual, &mut expected] {
        let fields = document.as_object_mut().context("bootstrap is an object")?;
        for dynamic in ["appVersion", "hostInstanceId"] {
            ensure!(
                fields
                    .remove(dynamic)
                    .is_some_and(|value| value.is_string()),
                "{dynamic} must be a string"
            );
        }
    }
    Ok(actual == expected)
}

#[test]
fn ipc_001_bootstrap_reports_native_revisions_and_geometry() -> anyhow::Result<()> {
    let fixture = fixture()?;
    let expected = at(&fixture, "/get_bootstrap_state/response")?;
    let geometry = HostGeometry {
        client_bounds: Some(rect(at(expected, "/clientBoundsPhysical")?)?),
        work_area: Some(rect(at(expected, "/workAreaPhysical")?)?),
        scale_factor: at(expected, "/nativeScaleFactor")?.as_f64(),
    };
    let core = core()?;
    let first = core.bootstrap(1, 7, geometry);
    ensure!(same_bootstrap(&first, expected)?);
    ensure!(first.app_version == env!("CARGO_PKG_VERSION"));
    ensure!(!first.host_instance_id.is_empty());

    // A webview reload: same host, unchanged constraints, region revision passed through.
    let reload = core.bootstrap(2, 9, geometry);
    ensure!(reload.host_instance_id == first.host_instance_id);
    ensure!(reload.constraints_revision == first.constraints_revision);
    ensure!(reload.region_revision == 9 && reload.webview_session == 2);

    // The two revisions are independent: constraints change, the region revision does not.
    let failed = core.bootstrap(3, 7, HostGeometry::default());
    ensure!(same_bootstrap(
        &failed,
        at(&fixture, "/get_bootstrap_state/unavailableResponse")?
    )?);

    let partial = core.bootstrap(
        4,
        7,
        HostGeometry {
            scale_factor: Some(1.5),
            ..HostGeometry::default()
        },
    );
    ensure!(partial.geometry_state == GeometryState::Degraded);
    ensure!(partial.constraints_revision == 3);
    ensure!(partial.client_bounds_physical.is_none());
    Ok(())
}

/// B2: whatever was proposed, the seed bootstrap hands to JavaScript is a safe integer.
#[test]
fn ipc_001_bootstrap_seed_is_always_a_js_safe_integer() -> anyhow::Result<()> {
    let core = core()?;
    let store = RegionStore::new();
    let document = store.begin_document(Some([7; 16]))?;
    let seed = |store: &RegionStore| -> anyhow::Result<u64> {
        let seed = store.begin_session(document)?;
        Ok(core
            .bootstrap(seed.webview_session, seed.revision, HostGeometry::default())
            .region_revision)
    };
    ensure!(seed(&store)? == 0);
    let session = store.begin_session(document)?.webview_session;

    // An unsafe proposal is refused, so the seed stays where it was.
    ensure!(store.apply(session, 41, 1.0, Vec::new()).is_ok());
    ensure!(
        store
            .apply(session, MAX_SAFE_REVISION + 1, 1.0, Vec::new())
            .is_err()
    );
    ensure!(store.apply(session, u64::MAX, 1.0, Vec::new()).is_err());
    ensure!(seed(&store)? == 41);
    // That bootstrap issued the document a new session and fenced the one above.
    let session = store.begin_session(document)?.webview_session;

    // At the limit the seed is still exact on the wire, and the next proposal is refused
    // with the exhaustion code instead of being accepted or silently reset.
    ensure!(
        store
            .apply(session, MAX_SAFE_REVISION, 1.0, Vec::new())
            .is_ok()
    );
    let reply = serde_json::to_value(core.bootstrap(
        session,
        store.load().revision,
        HostGeometry::default(),
    ))?;
    ensure!(at(&reply, "/regionRevision")? == &json!(9_007_199_254_740_991_u64));
    let exhausted = store
        .apply(session, MAX_SAFE_REVISION + 1, 1.0, Vec::new())
        .err()
        .context("the counter is exhausted")?;
    ensure!(exhausted.code() == "regions/revision-exhausted");
    ensure!(seed(&store)? == MAX_SAFE_REVISION);
    Ok(())
}

#[test]
fn ipc_001_dispatch_cases_return_their_stable_codes() -> anyhow::Result<()> {
    let fixture = fixture()?;
    let cases = list(&fixture, "/dispatch_feature/cases")?;
    ensure!(cases.len() == 8);
    for case in cases {
        let request = at(case, "/request")?;
        let clock = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let time = std::sync::Arc::clone(&clock);
        let core = AppCore::with_clock(
            Registry::load_embedded()?,
            Box::new(move || Duration::from_secs(time.load(std::sync::atomic::Ordering::SeqCst))),
        );
        if case.get("safeModeActive") == Some(&json!(false)) {
            leave_safe_mode(&core, &clock)?;
        }
        let error = core
            .dispatch(serde_json::from_value(request.clone())?)
            .err()
            .with_context(|| format!("{request} must be refused"))?;
        let wire = serde_json::to_value(IpcError::from(error))?;
        ensure!(at(&wire, "/code")? == at(case, "/code")?, "{request}");
        ensure!(at(&wire, "/message")?.is_string());
    }
    // The DTO is strict wherever it is deserialized whole, as in this fixture path. The IPC
    // path never does that: Tauri extracts the four declared arguments by key and drops every
    // other key, so this line says nothing about the command. That path is tested in
    // `commands::tests::ipc_004_extra_top_level_fields_are_dropped_and_skip_no_gate`.
    let extra = json!({ "featureId": 1, "action": "open", "requestId": "r", "bypass": true });
    ensure!(serde_json::from_value::<DispatchFeatureRequest>(extra).is_err());
    Ok(())
}

#[test]
fn ipc_001_settings_snapshot_and_update() -> anyhow::Result<()> {
    let fixture = fixture()?;
    let core = core()?;
    ensure!(
        &serde_json::to_value(core.settings_snapshot())?
            == at(&fixture, "/get_settings_snapshot/response")?
    );

    for case in list(&fixture, "/update_setting/errors")? {
        let change = at(case, "/request/change")?;
        let error = core
            .update_setting(change.clone())
            .err()
            .with_context(|| format!("{change} must be refused"))?;
        ensure!(json!(error.code()) == *at(case, "/code")?, "{change}");
    }
    // Refused changes left nothing behind.
    ensure!(core.settings_snapshot().settings_revision == 0);

    let change = at(&fixture, "/update_setting/request/change")?;
    let updated = core.update_setting(change.clone())?;
    ensure!(&serde_json::to_value(&updated)? == at(&fixture, "/update_setting/response")?);
    // Repeating a change is a no-op: the revision counts accepted changes only.
    ensure!(core.update_setting(change.clone())? == updated);

    // Enabling a feature is what makes it dispatchable; disabling closes it again.
    let open = || DispatchFeatureRequest {
        feature_id: 5,
        action: "open".to_owned(),
        payload: None,
        request_id: "r".to_owned(),
    };
    ensure!(core.dispatch(open()).err() != Some(DispatchError::FeatureDisabled(5)));
    let off = json!({ "kind": "feature-enabled", "featureId": 5, "enabled": false });
    ensure!(core.update_setting(off)?.settings_revision == 2);
    ensure!(core.dispatch(open()).err() == Some(DispatchError::FeatureDisabled(5)));
    Ok(())
}

#[test]
fn ipc_001_request_permission_validates_and_never_grants_by_itself() -> anyhow::Result<()> {
    let fixture = fixture()?;
    let core = core()?;
    let ask = |request: &Value| -> anyhow::Result<_> {
        let feature_id = u32::try_from(at(request, "/featureId")?.as_u64().context("featureId")?)?;
        let permission = at(request, "/permission")?.as_str().context("permission")?;
        Ok(core.request_permission(feature_id, permission))
    };

    for case in list(&fixture, "/request_permission/errors")? {
        let request = at(case, "/request")?;
        let error = ask(request)?
            .err()
            .with_context(|| format!("{request} must be refused"))?;
        ensure!(json!(error.code()) == *at(case, "/code")?, "{request}");
    }

    let request = at(&fixture, "/request_permission/request")?;
    let status = ask(request)??;
    ensure!(&serde_json::to_value(status)? == at(&fixture, "/request_permission/response")?);
    // Asking twice still grants nothing, and the dispatcher stays closed.
    ensure!(ask(request)??.state == PermissionState::Pending);

    ensure!(core.set_consent(status.permission, true));
    ensure!(ask(request)??.state == PermissionState::Granted);
    Ok(())
}

#[test]
fn ipc_001_feature_status_joins_release_scope_and_progress() -> anyhow::Result<()> {
    let fixture = fixture()?;
    let rows = serde_json::to_value(core()?.feature_status())?;
    let rows = rows.as_array().context("status is an array")?;
    ensure!(json!(rows.len()) == *at(&fixture, "/get_feature_status/count")?);
    ensure!(rows.first() == Some(at(&fixture, "/get_feature_status/first")?));
    for (index, row) in rows.iter().enumerate() {
        ensure!(row.get("id") == Some(&json!(index + 1)));
    }
    Ok(())
}

fn grants(doc: &Value, expected: &[&str]) -> anyhow::Result<()> {
    use std::collections::BTreeSet;
    let entries = list(doc, "/permissions")?;
    let actual = entries
        .iter()
        .map(|v| v.as_str().context("grant must be a string"))
        .collect::<anyhow::Result<BTreeSet<_>>>()?;
    ensure!(entries.len() == expected.len() && actual.len() == entries.len());
    ensure!(actual == expected.iter().copied().collect::<BTreeSet<_>>());
    Ok(())
}

#[test]
fn ipc_001_measure_is_island_only() -> anyhow::Result<()> {
    use std::collections::BTreeSet;
    let island: Value = serde_json::from_str(include_str!("../../capabilities/island.json"))?;
    let settings: Value = serde_json::from_str(include_str!("../../capabilities/settings.json"))?;
    let grant = json!("allow-measure-interactive-geometry");
    let permissions = list(&island, "/permissions")?;
    ensure!(at(&island, "/windows")? == &json!(["island"]));
    ensure!(permissions.contains(&grant));
    ensure!(!list(&settings, "/permissions")?.contains(&grant));
    ensure!(at(&settings, "/windows")? == &json!(["settings"]));
    let manifest = include_str!("../../build.rs");
    let (_, commands) = manifest
        .split_once("const COMMANDS: &[&str] = &[")
        .context("COMMANDS")?;
    let (commands, _) = commands.split_once("];").context("end")?;
    let names = commands
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|line| {
            line.strip_prefix('"')
                .and_then(|s| s.strip_suffix("\","))
                .context("command")
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    ensure!(names.iter().copied().collect::<BTreeSet<_>>().len() == 19);
    ensure!(
        names
            == [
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
            ]
    );
    grants(
        &island,
        &[
            "core:event:allow-listen",
            "core:event:allow-unlisten",
            "allow-get-bootstrap-state",
            "allow-dispatch-feature",
            "allow-measure-interactive-geometry",
            "allow-update-interactive-regions",
            "allow-get-settings-snapshot",
            "allow-request-permission",
            "allow-get-feature-status",
            "allow-open-settings-window",
            "allow-island-days",
            "allow-island-tint",
            "allow-island-microphone",
            "allow-island-display",
        ],
    )?;
    grants(
        &settings,
        &[
            "core:event:allow-listen",
            "core:event:allow-unlisten",
            "allow-get-settings-snapshot",
            "allow-update-setting",
            "allow-request-permission",
            "allow-voice-action",
            "allow-island-tool",
            "allow-island-tint",
            "allow-note-window",
            "allow-api-keys",
            "allow-get-feature-status",
        ],
    )?;
    Ok(())
}

#[test]
fn reader_only_receives_its_result_and_display_controls() -> anyhow::Result<()> {
    let reader: Value = serde_json::from_str(include_str!("../../capabilities/reader.json"))?;
    ensure!(at(&reader, "/windows")? == &json!(["reader-*"]));
    grants(
        &reader,
        &[
            "core:event:allow-listen",
            "core:event:allow-unlisten",
            "core:window:allow-is-fullscreen",
            "core:window:allow-set-fullscreen",
            "allow-read-result",
            "allow-island-tint",
        ],
    )?;
    Ok(())
}

#[test]
fn paper_has_only_note_commands_and_event_subscriptions() -> anyhow::Result<()> {
    let paper: Value = serde_json::from_str(include_str!("../../capabilities/paper.json"))?;
    ensure!(at(&paper, "/windows")? == &json!(["paper-*"]));
    let entries = list(&paper, "/permissions")?;
    let expected = [
        "core:event:allow-listen",
        "core:event:allow-unlisten",
        "allow-island-tool",
        "allow-note-window",
    ];
    ensure!(entries.len() == expected.len());
    for grant in expected {
        ensure!(entries.contains(&json!(grant)), "missing grant {grant}");
    }
    Ok(())
}

#[test]
fn ipc_001_native_reading_matches_the_wire() -> anyhow::Result<()> {
    let doc = fixture()?;
    let sample = at(&doc, "/measure_interactive_geometry")?;
    let reply = at(sample, "/response")?;
    let write = at(&doc, "/update_interactive_regions/request")?;
    let seed = at(&doc, "/get_bootstrap_state/response")?;
    let session = at(sample, "/request/webviewSession")?
        .as_u64()
        .context("session")?;
    ensure!(at(write, "/webviewSession")? == &json!(session));
    let geometry = HostGeometry {
        client_bounds: Some(rect(at(seed, "/clientBoundsPhysical")?)?),
        work_area: Some(rect(at(seed, "/workAreaPhysical")?)?),
        scale_factor: at(seed, "/nativeScaleFactor")?.as_f64(),
    };
    let proof = at(write, "/geometryProof")?.as_str().context("proof")?;
    let host = at(seed, "/hostInstanceId")?.as_str().context("host")?;
    let read = |s, p: &str, r| crate::commands::reading(host, s, geometry, p.to_owned(), r);
    ensure!(serde_json::to_value(read(session, proof, None)?)? == *reply);
    ensure!(read(0, &proof.replacen("1-", "0-", 1), None).is_err());
    for bad in ["02", "+2", "18446744073709551616"] {
        ensure!(read(session, &proof.replace("-2-", &format!("-{bad}-")), None).is_err());
    }
    let ack = crate::platform::windows::poc::EffectiveReceipt {
        webview_session: session,
        geometry_generation: 2,
        revision: 8,
        committed_attempt: 3,
        empty: false,
        passive: false,
    };
    let confirmed = at(sample, "/confirmedResponse")?;
    let fresh = at(confirmed, "/geometryProof")?.as_str().context("fresh")?;
    ensure!(serde_json::to_value(read(session, fresh, Some(ack))?)? == *confirmed);
    let empty = crate::platform::windows::poc::EffectiveReceipt {
        empty: true,
        passive: true,
        ..ack
    };
    let absent = HostGeometry {
        work_area: None,
        ..geometry
    };
    let revoked = serde_json::to_value(crate::commands::reading(
        host,
        session,
        absent,
        fresh.to_owned(),
        Some(empty),
    )?)?;
    ensure!(at(&revoked, "/workAreaPhysical")?.is_null());
    ensure!(at(&revoked, "/effective/empty")? == &json!(true));
    ensure!(at(&revoked, "/effective/passive")? == &json!(true));
    for (s, g) in [(session + 1, 2), (session, 3)] {
        let mut other = ack;
        other.webview_session = s;
        other.geometry_generation = g;
        let dto = serde_json::to_value(read(session, fresh, Some(other))?)?;
        ensure!(at(&dto, "/effective")?.is_null());
    }
    ensure!(at(&doc, "/update_interactive_regions/response")?.is_null());
    Ok(())
}

#[test]
fn ipc_001_region_request_and_every_error_code_match_the_fixture() -> anyhow::Result<()> {
    let fixture = fixture()?;
    let request = at(&fixture, "/update_interactive_regions/request")?;
    let regions: Vec<Region> = serde_json::from_value(at(request, "/regions")?.clone())?;
    ensure!(regions.len() == 1);
    ensure!(at(request, "/revision")?.is_u64() && at(request, "/dpiScale")?.is_f64());
    ensure!(at(request, "/webviewSession")?.is_u64());
    ensure!(
        json!(RegionError::StaleSession { got: 1, current: 2 }.code())
            == *at(&fixture, "/update_interactive_regions/staleSessionCode")?
    );

    let stale = RegionError::StaleRevision { got: 7, current: 8 };
    ensure!(json!(stale.code()) == *at(&fixture, "/update_interactive_regions/staleCode")?);
    ensure!(
        json!(WindowError::SettingsUnavailable.code())
            == *at(&fixture, "/open_settings_window/unavailableCode")?
    );

    // One value per error variant; a new variant must be added here and to the fixture.
    let codes = [
        DispatchError::InvalidRequest("action").code(),
        DispatchError::UnknownFeature(0).code(),
        DispatchError::UnknownAction {
            feature_id: 1,
            action: String::new(),
        }
        .code(),
        DispatchError::FeatureDisabled(1).code(),
        DispatchError::SafeModeBlocked {
            feature_id: 1,
            policy: crate::domain::feature::SafeModePolicy::Pause,
        }
        .code(),
        DispatchError::PermissionRequired {
            feature_id: 1,
            permission: PermissionKind::Camera,
        }
        .code(),
        DispatchError::ServiceUnavailable {
            module: crate::domain::feature::FeatureModule::MotionEngine,
        }
        .code(),
        SettingsError::InvalidChange(String::new()).code(),
        SettingsError::UnknownFeature(0).code(),
        PermissionError::UnknownFeature(0).code(),
        PermissionError::UnknownKind.code(),
        PermissionError::NotDeclared {
            feature_id: 1,
            permission: PermissionKind::Camera,
        }
        .code(),
        WindowError::SettingsUnavailable.code(),
        WindowError::SettingsShowFailed.code(),
        stale.code(),
        RegionError::UnsafeRevision { got: 1 << 53 }.code(),
        RegionError::RevisionExhausted {
            current: MAX_SAFE_REVISION,
        }
        .code(),
        RegionError::InvalidDpiScale(0.0).code(),
        RegionError::TooManyRegions(65).code(),
        RegionError::InvalidId { index: 0 }.code(),
        RegionError::DuplicateId(String::new()).code(),
        RegionError::InvalidGeometry { id: String::new() }.code(),
        RegionError::StaleGeometry.code(),
        RegionError::StaleSession { got: 1, current: 2 }.code(),
        RegionError::StaleDocument.code(),
        RegionError::InvalidDocument.code(),
        RegionError::SessionExhausted.code(),
    ];
    ensure!(json!(codes) == *at(&fixture, "/errorCodes")?);
    Ok(())
}
