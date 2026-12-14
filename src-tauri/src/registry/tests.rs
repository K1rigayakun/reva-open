//! Registry, generated-type and dispatcher tests (RRT-001..003, DSP-001..006).
//!
//! Retired feature names are read from the embedded registry, never spelled out here:
//! `tools/review_ai_output.py` rejects those names anywhere under `src-tauri/src`.

use std::collections::BTreeSet;

use anyhow::{Context as _, ensure};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::validation::{DEFAULT_ENABLED_IDS, RETIRED_NAME_KEYS, name_key};
use super::*;
use crate::domain::feature::{
    FeatureAvailability, FeatureIconKey, FeatureModule, FeatureSurface, HomePillId, PermissionKind,
    ResourceClass, SafeModePolicy,
};

const SCHEMA_JSON: &str = include_str!("../../../features/feature-registry.v1.schema.json");
const STATUS_SCHEMA_JSON: &str = include_str!("../../../features/feature-status.v1.schema.json");

fn parse(json: &str) -> anyhow::Result<Value> {
    serde_json::from_str(json).context("embedded JSON must parse")
}

fn set(doc: &mut Value, pointer: &str, value: Value) -> anyhow::Result<()> {
    *doc.pointer_mut(pointer)
        .with_context(|| format!("no value at {pointer}"))? = value;
    Ok(())
}

fn at<'a>(doc: &'a Value, pointer: &str) -> anyhow::Result<&'a Value> {
    doc.pointer(pointer)
        .with_context(|| format!("no value at {pointer}"))
}

/// Loads a mutated registry next to the canonical status file.
fn load_registry(registry: &Value) -> Result<Registry, RegistryError> {
    Registry::from_json(&registry.to_string(), STATUS_JSON)
}

/// Loads the canonical registry next to a mutated status file.
fn load_status(status: &Value) -> Result<Registry, RegistryError> {
    Registry::from_json(REGISTRY_JSON, &status.to_string())
}

fn is_parse_error(result: &Result<Registry, RegistryError>, expected_file: &str) -> bool {
    matches!(result, Err(RegistryError::Parse { file, .. }) if *file == expected_file)
}

fn request(feature_id: u32, action: &str) -> DispatchFeatureRequest {
    DispatchFeatureRequest {
        feature_id,
        action: action.to_owned(),
        payload: None,
        request_id: "req-1".to_owned(),
    }
}

fn all_enabled(registry: &Registry) -> BTreeSet<u16> {
    registry.features().iter().map(|f| f.id).collect()
}

fn every_permission(registry: &Registry) -> Vec<PermissionKind> {
    let mut all = Vec::new();
    for permission in registry.features().iter().flat_map(|f| &f.permissions) {
        if !all.contains(permission) {
            all.push(*permission);
        }
    }
    all
}

/// Safe Mode off and everything granted: only the registry gates remain.
fn permissive(registry: &Registry) -> PolicySnapshot {
    PolicySnapshot {
        safe_mode_active: false,
        granted: every_permission(registry),
        epoch: 0,
    }
}

// --- RRT-001: runtime registry (REG-001 and REG-005 at runtime) ---

#[test]
fn rrt_001_embedded_registry_holds_the_locked_invariants() -> anyhow::Result<()> {
    let registry = Registry::load_embedded()?;
    ensure!(registry.features().len() == 240);
    ensure!(registry.status().len() == 240);
    ensure!(registry.feature(0).is_none());
    ensure!(registry.feature(241).is_none());
    for id in 1..=240_u16 {
        ensure!(registry.feature(id).map(|f| f.id) == Some(id), "id {id}");
    }
    let defaults: Vec<u16> = registry
        .features()
        .iter()
        .filter(|f| f.default_enabled)
        .map(|f| f.id)
        .collect();
    ensure!(defaults == DEFAULT_ENABLED_IDS);
    ensure!(
        registry
            .features()
            .iter()
            .filter(|f| f.source_flag_s)
            .count()
            == 22
    );

    let document = parse(REGISTRY_JSON)?;
    let retired = at(&document, "/retiredFeatures")?
        .as_array()
        .context("retiredFeatures is an array")?;
    ensure!(retired.len() == 5);
    for name in retired {
        let name = name.as_str().context("retired name is a string")?;
        ensure!(
            registry.features().iter().all(|f| f.name != name),
            "a retired feature is active"
        );
    }
    Ok(())
}

// --- RRT-002: broken registry and status documents are refused ---

#[test]
fn rrt_002_duplicate_or_missing_ids_are_refused() -> anyhow::Result<()> {
    let mut duplicate = parse(REGISTRY_JSON)?;
    set(&mut duplicate, "/features/1/id", json!(1))?;
    ensure!(
        load_registry(&duplicate).err()
            == Some(RegistryError::IdSequence {
                file: "feature-registry",
                position: 1,
                found: 1
            })
    );

    let mut short = parse(REGISTRY_JSON)?;
    short
        .pointer_mut("/features")
        .and_then(Value::as_array_mut)
        .context("features is an array")?
        .pop();
    ensure!(
        load_registry(&short).err()
            == Some(RegistryError::IdSequence {
                file: "feature-registry",
                position: 239,
                found: 0
            })
    );

    let mut status = parse(STATUS_JSON)?;
    set(&mut status, "/features/5/id", json!(240))?;
    ensure!(matches!(
        load_status(&status),
        Err(RegistryError::IdSequence {
            file: "feature-status",
            position: 5,
            ..
        })
    ));
    Ok(())
}

/// The fingerprints in `validation.rs` are the canonical five names, and the canonical file
/// loads. (That the file itself is right is REG-005, `tools/validate_registry.py`.)
#[test]
fn rrt_002_locked_retired_set_is_the_canonical_five() -> anyhow::Result<()> {
    let document = parse(REGISTRY_JSON)?;
    let mut keys: Vec<u64> = string_set(at(&document, "/retiredFeatures")?)?
        .into_iter()
        .map(name_key)
        .collect();
    keys.sort_unstable();
    ensure!(keys == RETIRED_NAME_KEYS);
    ensure!(Registry::load_embedded().is_ok());
    // Respelling does not change a fingerprint; a different name does.
    ensure!(name_key("Quick  NOTES (tear-off)") == name_key("quick notes tear off"));
    ensure!(name_key("quick notes") != name_key("quick note"));
    Ok(())
}

#[test]
fn rrt_002_retired_feature_cannot_return_as_an_active_row() -> anyhow::Result<()> {
    let canonical = parse(REGISTRY_JSON)?;
    let retired = at(&canonical, "/retiredFeatures/0")?.clone();
    let retired_name = retired.as_str().context("retired name is a string")?;

    // Plain reuse of a retired name, and the same name respelled.
    for name in [
        retired_name.to_owned(),
        retired_name.to_uppercase().replace('-', " "),
    ] {
        let mut document = canonical.clone();
        set(&mut document, "/features/9/name", json!(name))?;
        ensure!(
            load_registry(&document).err() == Some(RegistryError::RetiredFeatureActive { id: 10 }),
            "{name}"
        );
    }

    // B1 case A: the candidate swaps the name out of its own `retiredFeatures` (still five
    // entries) and brings the feature back as an active row. The candidate's list is not
    // consulted, so the active row is still caught.
    let mut laundered = canonical.clone();
    set(
        &mut laundered,
        "/retiredFeatures/0",
        json!("Some Other Name"),
    )?;
    set(&mut laundered, "/features/9/name", retired)?;
    ensure!(
        load_registry(&laundered).err() == Some(RegistryError::RetiredFeatureActive { id: 10 })
    );

    // Editing `retiredFeatures` alone is refused too, whatever the count.
    let mut swapped = canonical.clone();
    set(&mut swapped, "/retiredFeatures/0", json!("Some Other Name"))?;
    ensure!(load_registry(&swapped).err() == Some(RegistryError::RetiredSetMismatch));
    let mut duplicated = canonical.clone();
    let second = at(&canonical, "/retiredFeatures/1")?.clone();
    set(&mut duplicated, "/retiredFeatures/0", second)?;
    ensure!(load_registry(&duplicated).err() == Some(RegistryError::RetiredSetMismatch));

    let mut six = canonical;
    six.pointer_mut("/retiredFeatures")
        .and_then(Value::as_array_mut)
        .context("retiredFeatures is an array")?
        .push(json!("extra"));
    ensure!(load_registry(&six).err() == Some(RegistryError::Header("retiredFeatures")));
    Ok(())
}

/// B1 case B: a value that is valid for the schema but breaks a locked product decision.
#[test]
fn rrt_002_locked_safe_mode_policy_cannot_change() -> anyhow::Result<()> {
    let canonical = parse(REGISTRY_JSON)?;
    ensure!(at(&canonical, "/features/177/id")? == &json!(178));
    ensure!(at(&canonical, "/features/177/safeModePolicy")? == &json!("pause"));
    for policy in ["allow_or_reduced", "restricted", "hard_off"] {
        let mut document = canonical.clone();
        set(&mut document, "/features/177/safeModePolicy", json!(policy))?;
        ensure!(
            load_registry(&document).err() == Some(RegistryError::LockedPolicyMismatch { id: 178 }),
            "{policy}"
        );
    }
    // The same edit on a feature without a locked policy is ordinary registry data.
    let mut other = canonical;
    set(
        &mut other,
        "/features/176/safeModePolicy",
        json!("hard_off"),
    )?;
    ensure!(load_registry(&other).is_ok());
    Ok(())
}

#[test]
fn rrt_002_locked_sets_cannot_change() -> anyhow::Result<()> {
    let cases = [
        (
            "/features/0/defaultEnabled",
            json!(false),
            RegistryError::DefaultEnabledMismatch,
        ),
        (
            "/features/4/defaultEnabled",
            json!(true),
            RegistryError::DefaultEnabledMismatch,
        ),
        (
            "/features/0/sourceFlagS",
            json!(true),
            RegistryError::SourceFlagMismatch,
        ),
        (
            "/features/0/categoryId",
            json!(2),
            RegistryError::CategoryCountMismatch,
        ),
        (
            "/defaultEnabledCount",
            json!(16),
            RegistryError::Header("defaultEnabledCount"),
        ),
        (
            "/featureCount",
            json!(241),
            RegistryError::Header("featureCount"),
        ),
    ];
    for (pointer, value, expected) in cases {
        let mut document = parse(REGISTRY_JSON)?;
        set(&mut document, pointer, value)?;
        ensure!(
            load_registry(&document).err() == Some(expected),
            "{pointer}"
        );
    }
    Ok(())
}

#[test]
fn rrt_002_invalid_fields_are_refused() -> anyhow::Result<()> {
    let other_slug = at(&parse(REGISTRY_JSON)?, "/features/0/slug")?.clone();
    let cases = [
        ("/features/2/slug", json!("Not-Kebab"), "slug"),
        ("/features/2/slug", json!("double--dash"), "slug"),
        ("/features/2/name", json!(""), "name"),
        ("/features/2/categoryId", json!(16), "categoryId"),
        ("/features/2/actions", json!([]), "actions"),
        ("/features/2/actions", json!(["open", "open"]), "actions"),
        (
            "/features/2/actions",
            json!(["open", "Delete-All"]),
            "actions",
        ),
        (
            "/features/2/permissions",
            json!(["network", "network"]),
            "permissions",
        ),
    ];
    for (pointer, value, field) in cases {
        let mut document = parse(REGISTRY_JSON)?;
        set(&mut document, pointer, value.clone())?;
        ensure!(
            load_registry(&document).err() == Some(RegistryError::InvalidField { id: 3, field }),
            "{pointer} = {value}"
        );
    }
    let mut document = parse(REGISTRY_JSON)?;
    set(&mut document, "/features/2/slug", other_slug)?;
    ensure!(load_registry(&document).err() == Some(RegistryError::DuplicateSlug { id: 3 }));
    Ok(())
}

/// Pre-mortem risk 1: implementation progress must not leak into the registry, and release
/// scope must not leak into the status file.
#[test]
fn rrt_002_progress_and_release_scope_cannot_swap_files() -> anyhow::Result<()> {
    let mut registry = parse(REGISTRY_JSON)?;
    set(
        &mut registry,
        "/features/0/availability",
        json!("implemented"),
    )?;
    ensure!(is_parse_error(
        &load_registry(&registry),
        "feature-registry"
    ));

    let mut registry = parse(REGISTRY_JSON)?;
    registry
        .pointer_mut("/features/0")
        .and_then(Value::as_object_mut)
        .context("feature is an object")?
        .insert("implementationStatus".to_owned(), json!("implemented"));
    ensure!(is_parse_error(
        &load_registry(&registry),
        "feature-registry"
    ));

    let mut status = parse(STATUS_JSON)?;
    set(
        &mut status,
        "/features/0/implementationStatus",
        json!("v1_candidate"),
    )?;
    ensure!(is_parse_error(&load_status(&status), "feature-status"));

    let mut status = parse(STATUS_JSON)?;
    status
        .pointer_mut("/features/0")
        .and_then(Value::as_object_mut)
        .context("status row is an object")?
        .insert("availability".to_owned(), json!("v1_candidate"));
    ensure!(is_parse_error(&load_status(&status), "feature-status"));

    let mut status = parse(STATUS_JSON)?;
    set(
        &mut status,
        "/features/0/implementationStatus",
        json!("implemented"),
    )?;
    ensure!(
        load_status(&status).err() == Some(RegistryError::ImplementedWithoutEvidence { id: 1 })
    );
    set(
        &mut status,
        "/features/0/evidence",
        json!(["evidence/example.txt"]),
    )?;
    ensure!(load_status(&status).is_ok());
    Ok(())
}

// --- RRT-003: generated Rust types match the schema and round-trip (REG-003 at runtime) ---

/// Every schema enum value must deserialize into `T` and serialize back unchanged.
fn enum_round_trips<T: DeserializeOwned + Serialize>(
    schema: &Value,
    pointer: &str,
) -> anyhow::Result<usize> {
    let values = at(schema, pointer)?
        .as_array()
        .with_context(|| format!("{pointer} is an array"))?;
    for value in values {
        let typed: T = serde_json::from_value(value.clone())
            .with_context(|| format!("{pointer}: {value} is not a variant"))?;
        ensure!(
            &serde_json::to_value(&typed)? == value,
            "{pointer}: {value}"
        );
    }
    Ok(values.len())
}

fn object_keys(value: &Value) -> anyhow::Result<BTreeSet<&str>> {
    Ok(value
        .as_object()
        .context("expected an object")?
        .keys()
        .map(String::as_str)
        .collect())
}

fn string_set(value: &Value) -> anyhow::Result<BTreeSet<&str>> {
    value
        .as_array()
        .context("expected an array")?
        .iter()
        .map(|item| item.as_str().context("expected a string"))
        .collect()
}

#[test]
fn rrt_003_canonical_files_round_trip_losslessly_through_the_rust_types() -> anyhow::Result<()> {
    let original = parse(REGISTRY_JSON)?;
    let typed: crate::domain::feature::FeatureRegistry = serde_json::from_value(original.clone())?;
    ensure!(serde_json::to_value(&typed)? == original);

    let original = parse(STATUS_JSON)?;
    let typed: FeatureStatusFile = serde_json::from_value(original.clone())?;
    ensure!(serde_json::to_value(&typed)? == original);
    Ok(())
}

#[test]
fn rrt_003_generated_rust_types_match_the_schema() -> anyhow::Result<()> {
    let schema = parse(SCHEMA_JSON)?;
    let item = "/properties/features/items/properties";
    let counts = [
        enum_round_trips::<FeatureSurface>(&schema, &format!("{item}/surface/enum"))?,
        enum_round_trips::<FeatureIconKey>(&schema, &format!("{item}/iconKey/enum"))?,
        enum_round_trips::<PermissionKind>(&schema, &format!("{item}/permissions/items/enum"))?,
        enum_round_trips::<HomePillId>(&schema, &format!("{item}/homePillId/enum"))?,
        enum_round_trips::<ResourceClass>(&schema, &format!("{item}/resourceClass/enum"))?,
        enum_round_trips::<SafeModePolicy>(&schema, &format!("{item}/safeModePolicy/enum"))?,
        enum_round_trips::<FeatureAvailability>(&schema, &format!("{item}/availability/enum"))?,
        enum_round_trips::<FeatureModule>(&schema, &format!("{item}/module/enum"))?,
    ];
    ensure!(counts == [10, 24, 9, 12, 3, 4, 3, 13], "{counts:?}");

    // The struct serializes exactly the schema's field sets; `additionalProperties: false`
    // on the schema side is `deny_unknown_fields` on the Rust side.
    let document = parse(REGISTRY_JSON)?;
    let typed: crate::domain::feature::FeatureRegistry = serde_json::from_value(document)?;
    let wire = serde_json::to_value(&typed)?;
    ensure!(object_keys(&wire)? == string_set(at(&schema, "/required")?)?);
    ensure!(object_keys(&wire)? == object_keys(at(&schema, "/properties")?)?);
    let feature = at(&wire, "/features/0")?;
    let required = at(&schema, "/properties/features/items/required")?;
    ensure!(object_keys(feature)? == string_set(required)?);
    ensure!(object_keys(feature)? == object_keys(at(&schema, item)?)?);
    Ok(())
}

#[test]
fn rrt_003_status_dto_matches_schema() -> anyhow::Result<()> {
    let schema = parse(STATUS_SCHEMA_JSON)?;
    let row = "/properties/features/items";
    let statuses = format!("{row}/properties/implementationStatus/enum");
    ensure!(enum_round_trips::<ImplementationStatus>(&schema, &statuses)? == 5);

    let wire = serde_json::to_value(serde_json::from_str::<FeatureStatusFile>(STATUS_JSON)?)?;
    ensure!(object_keys(&wire)? == string_set(at(&schema, "/required")?)?);
    let required = at(&schema, &format!("{row}/required"))?;
    ensure!(object_keys(at(&wire, "/features/0")?)? == string_set(required)?);

    // The vocabularies share exactly one word, `experimental`, so a value alone cannot say
    // which field it belongs to. Only the separate files and types keep them apart.
    let registry_schema = parse(SCHEMA_JSON)?;
    let availability = string_set(at(
        &registry_schema,
        "/properties/features/items/properties/availability/enum",
    )?)?;
    let progress = string_set(at(&schema, &statuses)?)?;
    let shared: Vec<&str> = availability.intersection(&progress).copied().collect();
    ensure!(shared == ["experimental"], "{shared:?}");
    Ok(())
}

// --- DSP-001: the dispatcher allowlist is exactly the registry's ---

#[test]
fn dsp_001_every_registry_action_passes_and_every_other_action_is_refused() -> anyhow::Result<()> {
    let registry = Registry::load_embedded()?;
    let enabled = all_enabled(&registry);
    let policy = permissive(&registry);
    let every_action: BTreeSet<&str> = registry
        .features()
        .iter()
        .flat_map(|f| f.actions.iter().map(String::as_str))
        .collect();
    let mut allowed = 0_usize;
    let mut refused = 0_usize;
    for feature in registry.features() {
        let id = u32::from(feature.id);
        for &action in &every_action {
            let result = authorize(&registry, &enabled, &policy, request(id, action));
            if feature.actions.iter().any(|a| a == action) {
                let authorized = result?;
                ensure!(authorized.feature_id() == feature.id);
                ensure!(authorized.action() == action);
                ensure!(authorized.payload().is_none());
                ensure!(!authorized.reduced());
                // Past the gates there is no service yet: the request still does nothing.
                ensure!(
                    execute(&authorized)
                        == Err(DispatchError::ServiceUnavailable {
                            module: feature.module
                        })
                );
                ensure!(authorized.into_request_id() == "req-1");
                allowed += 1;
            } else {
                ensure!(
                    result
                        == Err(DispatchError::UnknownAction {
                            feature_id: feature.id,
                            action: action.to_owned()
                        }),
                    "feature {id} must refuse {action}"
                );
                refused += 1;
            }
        }
    }
    let listed: usize = registry.features().iter().map(|f| f.actions.len()).sum();
    ensure!(allowed == listed);
    ensure!(refused == 240 * every_action.len() - listed);
    Ok(())
}

// --- DSP-002: unknown id, unknown action, malformed envelope ---

#[test]
fn dsp_002_unknown_ids_actions_and_malformed_envelopes_are_refused() -> anyhow::Result<()> {
    let registry = Registry::load_embedded()?;
    let enabled = all_enabled(&registry);
    let policy = permissive(&registry);
    let dispatch = |request| authorize(&registry, &enabled, &policy, request);

    for id in [0, 241, 65_536, 65_537, u32::MAX] {
        ensure!(dispatch(request(id, "open")) == Err(DispatchError::UnknownFeature(id)));
    }
    ensure!(
        dispatch(request(1, "delete-all"))
            == Err(DispatchError::UnknownAction {
                feature_id: 1,
                action: "delete-all".to_owned()
            })
    );
    let long = "a".repeat(65);
    for action in ["", "Play", "play now", "-play", "play;rm", "pläy", &long] {
        ensure!(
            dispatch(request(1, action)) == Err(DispatchError::InvalidRequest("action")),
            "{action:?}"
        );
    }
    let long = "r".repeat(129);
    for request_id in ["", "line\nbreak", &long] {
        let mut bad = request(1, "open");
        bad.request_id = request_id.to_owned();
        ensure!(
            dispatch(bad) == Err(DispatchError::InvalidRequest("requestId")),
            "{request_id:?}"
        );
    }
    // A missing payload is fine; the envelope field is optional.
    let mut no_payload = request(1, "open");
    no_payload.payload = None;
    ensure!(dispatch(no_payload)?.payload().is_none());
    Ok(())
}

// --- DSP-002b: payload schema per featureId + action (D-096) ---

#[test]
fn dsp_002b_payloads_are_validated_per_action_and_kept_canonical() -> anyhow::Result<()> {
    let registry = Registry::load_embedded()?;
    let mut policy = permissive(&registry);
    policy.epoch = 7;
    let with = |feature_id: u32, action: &str, payload: Option<Value>| {
        let mut request = request(feature_id, action);
        request.payload = payload;
        authorize(&registry, &all_enabled(&registry), &policy, request)
    };
    let invalid = Err(DispatchError::InvalidRequest("payload"));

    // `null` is no payload; the token carries the epoch it was issued under.
    let token = with(1, "open", Some(Value::Null))?;
    ensure!(token.payload().is_none() && token.epoch() == 7);
    // An action without a schema takes no payload at all.
    for payload in [
        json!({ "probe": true }),
        json!({}),
        json!([]),
        json!("x"),
        json!(0),
    ] {
        ensure!(
            with(1, "open", Some(payload.clone())) == invalid,
            "{payload}"
        );
        ensure!(
            with(104, "pin", Some(payload.clone())) == invalid,
            "{payload}"
        );
    }
    // The media transport actions take an optional session id, kept in canonical form.
    let played = with(1, "play", Some(json!({ "sessionId": "spotify" })))?;
    ensure!(played.payload() == Some(&json!({ "sessionId": "spotify" })));
    ensure!(with(1, "play", None)?.payload().is_none());
    let long = "s".repeat(129);
    for payload in [
        json!({ "sessionId": "a", "volume": 3 }),
        json!({ "sessionId": 5 }),
        json!({ "sessionId": "" }),
        json!({ "sessionId": "a
b" }),
        json!({ "sessionId": long }),
        json!({ "session_id": "a" }),
        json!(["a"]),
        json!([]),
        json!("a"),
        json!(true),
    ] {
        ensure!(
            with(1, "play", Some(payload.clone())) == invalid,
            "{payload}"
        );
    }
    ensure!(with(1, "send", Some(json!({ "sessionId": "a" }))) == invalid);
    // T2-04: every media pair refuses a one-element array instead of reading it as a struct.
    for (feature_id, action) in [
        (1, "play"),
        (1, "pause"),
        (1, "next"),
        (1, "previous"),
        (5, "play"),
        (12, "play"),
    ] {
        ensure!(
            with(feature_id, action, Some(json!(["a"]))) == invalid,
            "{feature_id}/{action}"
        );
        ensure!(
            with(feature_id, action, Some(json!({ "sessionId": "a" }))).is_ok(),
            "{feature_id}/{action}"
        );
    }
    // The payload is the last gate: every earlier answer is unchanged by a bad payload.
    let mut disabled = request(1, "open");
    disabled.payload = Some(json!({ "probe": true }));
    let none = BTreeSet::new();
    ensure!(
        authorize(&registry, &none, &policy, disabled) == Err(DispatchError::FeatureDisabled(1))
    );
    Ok(())
}

// --- DSP-003: disabled features ---

#[test]
fn dsp_003_disabled_features_are_refused() -> anyhow::Result<()> {
    let registry = Registry::load_embedded()?;
    let enabled: BTreeSet<u16> = DEFAULT_ENABLED_IDS.into_iter().collect();
    let policy = permissive(&registry);
    for feature in registry.features() {
        let result = authorize(
            &registry,
            &enabled,
            &policy,
            request(u32::from(feature.id), "open"),
        );
        if feature.default_enabled {
            ensure!(result.is_ok(), "feature {}", feature.id);
        } else {
            ensure!(result == Err(DispatchError::FeatureDisabled(feature.id)));
        }
    }
    Ok(())
}

// --- DSP-004: Safe Mode policy comes from the registry ---

#[test]
fn dsp_004_safe_mode_lets_only_allow_or_reduced_features_through() -> anyhow::Result<()> {
    let registry = Registry::load_embedded()?;
    let enabled = all_enabled(&registry);
    let policy = PolicySnapshot {
        safe_mode_active: true,
        granted: every_permission(&registry),
        epoch: 0,
    };
    let mut reduced = 0_usize;
    for feature in registry.features() {
        let result = authorize(
            &registry,
            &enabled,
            &policy,
            request(u32::from(feature.id), "open"),
        );
        if feature.safe_mode_policy == SafeModePolicy::AllowOrReduced {
            ensure!(result?.reduced(), "feature {} must be reduced", feature.id);
            reduced += 1;
        } else {
            ensure!(
                result
                    == Err(DispatchError::SafeModeBlocked {
                        feature_id: feature.id,
                        policy: feature.safe_mode_policy
                    })
            );
        }
    }
    ensure!(reduced == 7);
    Ok(())
}

// --- DSP-005: permissions declared in the registry must be granted ---

#[test]
fn dsp_005_ungranted_permissions_are_refused() -> anyhow::Result<()> {
    let registry = Registry::load_embedded()?;
    let enabled = all_enabled(&registry);
    let none_granted = PolicySnapshot {
        safe_mode_active: false,
        granted: Vec::new(),
        epoch: 0,
    };
    for feature in registry.features() {
        let result = authorize(
            &registry,
            &enabled,
            &none_granted,
            request(u32::from(feature.id), "open"),
        );
        match feature.permissions.first() {
            None => ensure!(result.is_ok(), "feature {}", feature.id),
            Some(&permission) => ensure!(
                result
                    == Err(DispatchError::PermissionRequired {
                        feature_id: feature.id,
                        permission
                    })
            ),
        }
    }

    // Every declared permission is needed, not just the first.
    let two = registry
        .features()
        .iter()
        .find(|f| f.permissions.len() == 2)
        .context("a feature with two permissions")?;
    let [first, second] = two.permissions.as_slice() else {
        anyhow::bail!("expected two permissions");
    };
    let partly = PolicySnapshot {
        safe_mode_active: false,
        granted: vec![*first],
        epoch: 0,
    };
    ensure!(
        authorize(
            &registry,
            &enabled,
            &partly,
            request(u32::from(two.id), "open")
        ) == Err(DispatchError::PermissionRequired {
            feature_id: two.id,
            permission: *second
        })
    );
    Ok(())
}

// --- DSP-006: defaults fail closed, and gates run in a fixed order ---

#[test]
fn dsp_006_default_policy_fails_closed() -> anyhow::Result<()> {
    let registry = Registry::load_embedded()?;
    let enabled = all_enabled(&registry);
    let policy = PolicySnapshot::default();
    ensure!(policy.safe_mode_active && policy.granted.is_empty());
    for feature in registry.features() {
        for action in &feature.actions {
            let result = authorize(
                &registry,
                &enabled,
                &policy,
                request(u32::from(feature.id), action),
            );
            if let Ok(authorized) = result {
                ensure!(authorized.reduced());
                ensure!(feature.safe_mode_policy == SafeModePolicy::AllowOrReduced);
                ensure!(feature.permissions.is_empty());
            }
        }
    }
    Ok(())
}

#[test]
fn dsp_006_gates_run_in_order() -> anyhow::Result<()> {
    let registry = Registry::load_embedded()?;
    let nothing_enabled = BTreeSet::new();
    let policy = PolicySnapshot::default();
    let dispatch = |request| authorize(&registry, &nothing_enabled, &policy, request);

    // Feature 4 is default-on, `restricted`, and needs an audio permission.
    let mut bad_envelope = request(999, "Nope");
    bad_envelope.request_id = String::new();
    ensure!(dispatch(bad_envelope) == Err(DispatchError::InvalidRequest("requestId")));
    ensure!(dispatch(request(999, "Nope")) == Err(DispatchError::InvalidRequest("action")));
    ensure!(dispatch(request(999, "nope")) == Err(DispatchError::UnknownFeature(999)));
    ensure!(matches!(
        dispatch(request(4, "nope")),
        Err(DispatchError::UnknownAction { .. })
    ));
    ensure!(dispatch(request(4, "open")) == Err(DispatchError::FeatureDisabled(4)));

    let enabled = all_enabled(&registry);
    ensure!(matches!(
        authorize(&registry, &enabled, &policy, request(4, "open")),
        Err(DispatchError::SafeModeBlocked { .. })
    ));
    let safe_mode_off = PolicySnapshot {
        safe_mode_active: false,
        granted: Vec::new(),
        epoch: 0,
    };
    ensure!(matches!(
        authorize(&registry, &enabled, &safe_mode_off, request(4, "open")),
        Err(DispatchError::PermissionRequired { .. })
    ));
    Ok(())
}
