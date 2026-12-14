//! Schema for the `poc:ui-event` diagnostics payload (F08-11, D-091).
//!
//! Every key has a declared kind. A key outside the schema, a value of the wrong JSON type, a
//! string outside its allowlist or pattern, or a payload past the size limits rejects the whole
//! event. Free-text fields (`message`, a raw error string) are always replaced by [`REDACTED`],
//! whatever they contain; the shape of a token is never taken as proof that text is safe.

use serde_json::{Map, Value};

/// Stand-in for every free-text value.
pub const REDACTED: &str = "[redacted]";
/// Largest raw payload accepted, bytes. The IPC smoke summary is the largest sender.
const MAX_PAYLOAD_BYTES: usize = 64 * 1024;
const MAX_RESULTS: usize = 64;
const MAX_ARRAY_LEN: usize = 256;
const MAX_DEPTH: usize = 4;

/// `type` values the three harnesses send (`poc-ui`, `layout-harness`, `ipc-smoke`).
const EVENT_TYPES: &[&str] = &[
    "enter",
    "leave",
    "click",
    "pin",
    "reset",
    "regions-sent",
    "stale-probe",
    "layout-applied",
    "layout-error",
    "ipc-smoke",
];
const GEOMETRY_STATES: &[&str] = &["available", "degraded", "unavailable"];
const AVAILABILITIES: &[&str] = &["v1_candidate", "experimental", "planned_v2"];
const IMPLEMENTATION_STATUSES: &[&str] = &[
    "planned",
    "partial",
    "experimental",
    "implemented",
    "blocked",
];
const PERMISSION_STATES: &[&str] = &["granted", "pending"];
/// Repository roots an evidence path may start with.
const EVIDENCE_ROOTS: &[&str] = &["evidence/", "docs/", "tests/"];

/// Why a `poc:ui-event` payload was not logged. The reason is all that is recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rejection {
    /// Larger than the payload limit.
    TooLarge,
    /// Not a JSON object.
    NotAnObject,
    /// A key outside the schema.
    UnknownField,
    /// `type` is missing or not a known event type.
    InvalidType,
    /// A value of the wrong JSON type, or a string outside its allowlist or pattern.
    InvalidValue,
    /// Nesting, array length or step count past the limits.
    InvalidShape,
}

impl Rejection {
    /// Stable code for the `ui_rejected` log record.
    pub const fn code(self) -> &'static str {
        match self {
            Self::TooLarge => "too-large",
            Self::NotAnObject => "not-an-object",
            Self::UnknownField => "unknown-field",
            Self::InvalidType => "invalid-type",
            Self::InvalidValue => "invalid-value",
            Self::InvalidShape => "invalid-shape",
        }
    }
}

/// How one key is checked.
#[derive(Clone, Copy)]
enum Kind {
    /// JSON number, or `null` (JavaScript `undefined`/`Infinity` arrive as missing or `null`).
    Number,
    Integer(i64, i64),
    Positive,
    Nonnegative,
    /// JSON boolean.
    Bool,
    /// String from a fixed list, or `null`.
    OneOf(&'static [&'static str]),
    /// String matching a pattern, or `null`.
    Text(fn(&str) -> bool),
    /// Free text: any string or `null`, always logged as [`REDACTED`].
    Redact,
    /// `status`: kept when it is empty or a tag plus a REVA code, otherwise [`REDACTED`].
    Status,
    /// A nested reply object (or `null`).
    Object,
    /// A layout rectangle with four numeric coordinates, or `null`.
    Rect,
    /// Array of numbers.
    Numbers,
    /// Array of strings matching a pattern.
    Texts(fn(&str) -> bool),
}

/// `<domain>/<slug>`: the stable REVA error-code form, e.g. `regions/stale-revision`.
fn is_code(text: &str) -> bool {
    text.len() <= 64
        && text.split_once('/').is_some_and(|(domain, slug)| {
            !domain.is_empty() && domain.bytes().all(|b| b.is_ascii_lowercase()) && is_slug(slug)
        })
}

/// Lowercase kebab-case, 1..=64: step names, scenario names, request ids.
fn is_slug(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 64
        && !text.starts_with('-')
        && text
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Lowercase `snake_case`, 1..=64: command names and permission kinds.
fn is_snake(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 64
        && text
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// Canonical layout region id, the same rule `RegionStore` enforces.
fn is_region_id(text: &str) -> bool {
    text.len() <= 64
        && text
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && text
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b':')
}

/// `id` is a region id, or on `stale-probe` the probe outcome: a REVA code or `ACCEPTED`.
fn is_ui_id(text: &str) -> bool {
    is_region_id(text) || is_code(text) || text == "ACCEPTED"
}

fn is_digits(text: &str) -> bool {
    (1..=16).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit())
}

fn is_version(text: &str) -> bool {
    (1..=16).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit() || b == b'.')
}

/// `hostInstanceId`: `<pid hex>-<start hex>`.
fn is_host_instance(text: &str) -> bool {
    text.len() <= 40
        && text.split_once('-').is_some_and(|(pid, start)| {
            let hex = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_hexdigit());
            hex(pid) && hex(start)
        })
}

fn is_evidence_path(text: &str) -> bool {
    text.len() <= 200
        && EVIDENCE_ROOTS.iter().any(|root| text.starts_with(root))
        && !text.contains("..")
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-./".contains(&b))
}

const SAFE: i64 = 9_007_199_254_740_991;
const REVISION: Kind = Kind::Integer(0, SAFE);

const FAILURE_CODES: &[&str] = &[
    "layout/client-bounds-mismatch",
    "layout/origin-mismatch",
    "layout/restore-drift",
    "layout/client-drift",
    "layout/constraints-drift",
    "layout/dom-drift",
    "layout/dom-revision-mismatch",
    "layout/dpr-changed",
    "layout/geometry-unavailable",
    "layout/invalid-authority",
    "layout/invalid-bootstrap",
    "layout/invalid-invalidation-scale",
    "layout/invalid-measurement",
    "layout/invalid-reply",
    "layout/measurement-required",
    "layout/missing-ack",
    "layout/missing-bootstrap",
    "layout/missing-geometry",
    "layout/missing-revocation-error",
    "layout/native-authority-required",
    "layout/no-targets",
    "layout/reconcile-required",
    "layout/scale-or-generation-mismatch",
    "layout/settled-in-transaction",
    "layout/stale-authority",
    "layout/stale-geometry",
    "layout/stale-transition",
    "layout/unconfirmed",
    "layout/wire-drift",
    "regions/stale-revision",
    "regions/unsafe-revision",
    "regions/revision-exhausted",
    "regions/invalid-dpi-scale",
    "regions/too-many",
    "regions/invalid-id",
    "regions/duplicate-id",
    "regions/invalid-geometry",
    "regions/stale-geometry",
    "regions/stale-session",
    "regions/stale-document",
    "regions/invalid-document",
    "regions/session-exhausted",
    "ipc/rejected",
    "layout/cleanup-failed",
    "layout/failed",
];

fn ui_kind(key: &str) -> Option<Kind> {
    Some(match key {
        "id" => Kind::Text(is_ui_id),
        "scenario" => Kind::Text(is_slug),
        "status" => Kind::Status,
        "revision" | "wireRevision" | "domRevision" => REVISION,
        "dpr" | "devicePixelRatio" => Kind::Positive,
        "domError" | "wireError" => Kind::Nonnegative,
        "clientX" | "clientY" | "screenX" | "screenY" => Kind::Number,
        _ => return None,
    })
}

fn layout_kind(event: &str, key: &str) -> Option<Kind> {
    const REASONS: &[&str] = &[
        "startup",
        "interaction",
        "dpr",
        "resize",
        "constraints",
        "scenario",
        "hover",
        "leave",
        "wheel",
    ];
    if !matches!(
        event,
        "enter" | "leave" | "click" | "reset" | "layout-applied" | "layout-error"
    ) {
        return None;
    }
    Some(match key {
        "activeGeneration" | "constraintsRevision" => REVISION,
        "appliedGeneration" => Kind::Integer(-1, SAFE),
        "webviewSession" => Kind::Integer(1, SAFE),
        "solverDpiScale" | "solverWindowWidth" | "nativeScaleFactor" => Kind::Positive,
        "changeReason" => Kind::OneOf(REASONS),
        "hostInstanceId" => Kind::Text(is_host_instance),
        "geometryState" => Kind::OneOf(GEOMETRY_STATES),
        "solverWorkArea" | "requestedClientPx" | "clientBeforePx" | "clientAfterPx" => Kind::Rect,
        _ => return None,
    })
}

fn step_kind(key: &str) -> Option<Kind> {
    Some(match key {
        "name" => Kind::Text(is_slug),
        "command" => Kind::Text(is_snake),
        "ok" => Kind::Bool,
        "reply" | "seedCheck" => Kind::Object,
        _ => return None,
    })
}

/// Keys of the command replies, error envelopes and seed checks an ipc-smoke step carries.
fn wire_kind(key: &str) -> Option<Kind> {
    Some(match key {
        "webviewSession" => Kind::Integer(1, SAFE),
        "regionRevision" | "constraintsRevision" | "settingsRevision" => REVISION,
        "nativeScaleFactor" | "preferredWidthLogical" => Kind::Positive,
        "x" | "y" => Kind::Integer(i64::from(i32::MIN), i64::from(i32::MAX)),
        "width" | "height" => Kind::Integer(1, i64::from(u32::MAX)),
        "count" | "id" | "featureId" => Kind::Number,
        "safe" => Kind::Bool,
        "geometryState" => Kind::OneOf(GEOMETRY_STATES),
        "availability" => Kind::OneOf(AVAILABILITIES),
        "implementationStatus" => Kind::OneOf(IMPLEMENTATION_STATUSES),
        "state" => Kind::OneOf(PERMISSION_STATES),
        "appVersion" => Kind::Text(is_version),
        "hostInstanceId" => Kind::Text(is_host_instance),
        "code" => Kind::Text(is_code),
        "permission" => Kind::Text(is_snake),
        "requestId" => Kind::Text(is_slug),
        // seedCheck.text is `String(seed)`; B2 compares it digit for digit, so it is checked
        // as a decimal integer instead of redacted. Any other text is refused.
        "text" => Kind::Text(is_digits),
        "message" => Kind::Redact,
        "clientBoundsPhysical" | "workAreaPhysical" | "first" | "last" => Kind::Object,
        "enabledFeatureIds" => Kind::Numbers,
        "grantedPermissions" => Kind::Texts(is_snake),
        "evidence" => Kind::Texts(is_evidence_path),
        _ => return None,
    })
}

fn status(text: &str) -> bool {
    let probe = |rest: &str| is_code(rest) || rest == "ACCEPTED";
    text.is_empty()
        || text.strip_prefix("ERR ").is_some_and(is_code)
        || text.strip_prefix("STALE-PROBE ").is_some_and(probe)
}

fn check(kind: Kind, value: &Value, depth: usize) -> Result<Value, Rejection> {
    let array = |items: &Vec<Value>, item: &dyn Fn(&Value) -> bool| {
        if items.len() > MAX_ARRAY_LEN {
            return Err(Rejection::InvalidShape);
        }
        if items.iter().all(item) {
            Ok(Value::Array(items.clone()))
        } else {
            Err(Rejection::InvalidValue)
        }
    };
    match (kind, value) {
        (Kind::Number, Value::Number(_) | Value::Null) | (Kind::Bool, Value::Bool(_)) => {
            Ok(value.clone())
        }
        (Kind::Integer(lo, hi), _) if value.as_i64().is_some_and(|n| (lo..=hi).contains(&n)) => {
            Ok(value.clone())
        }
        (Kind::Positive, _) if value.as_f64().is_some_and(|n| n.is_finite() && n > 0.0) => {
            Ok(value.clone())
        }
        (Kind::Nonnegative, _) if value.as_f64().is_some_and(|n| n.is_finite() && n >= 0.0) => {
            Ok(value.clone())
        }
        (Kind::OneOf(allowed), Value::String(text)) if allowed.contains(&text.as_str()) => {
            Ok(value.clone())
        }
        (Kind::Text(valid), Value::String(text)) if valid(text) => Ok(value.clone()),
        // `null` carries no data; booleans and arrays stay strict.
        (
            Kind::Redact
            | Kind::Object
            | Kind::Rect
            | Kind::Text(_)
            | Kind::OneOf(_)
            | Kind::Status
            | Kind::Integer(..)
            | Kind::Positive
            | Kind::Nonnegative,
            Value::Null,
        ) => Ok(Value::Null),
        (Kind::Status, Value::String(text)) if status(text) => Ok(value.clone()),
        (Kind::Redact | Kind::Status, Value::String(_)) => Ok(Value::String(REDACTED.to_owned())),
        (Kind::Object, Value::Object(map)) => object(map, wire_kind, depth + 1),
        (Kind::Rect, Value::Object(map)) => {
            const KEYS: &[&str] = &["x", "y", "width", "height"];
            if map.keys().any(|key| !KEYS.contains(&key.as_str())) {
                return Err(Rejection::UnknownField);
            }
            if map.len() != KEYS.len()
                || !map.iter().all(|(k, v)| match k.as_str() {
                    "x" | "y" => v.as_i64().is_some_and(|n| i32::try_from(n).is_ok()),
                    _ => v
                        .as_u64()
                        .is_some_and(|n| n > 0 && u32::try_from(n).is_ok()),
                })
            {
                return Err(Rejection::InvalidValue);
            }
            Ok(value.clone())
        }
        (Kind::Numbers, Value::Array(items)) => array(items, &Value::is_number),
        (Kind::Texts(valid), Value::Array(items)) => {
            array(items, &|item| item.as_str().is_some_and(valid))
        }
        _ => Err(Rejection::InvalidValue),
    }
}

fn object(
    map: &Map<String, Value>,
    kind_of: fn(&str) -> Option<Kind>,
    depth: usize,
) -> Result<Value, Rejection> {
    if depth > MAX_DEPTH {
        return Err(Rejection::InvalidShape);
    }
    let mut out = Map::new();
    for (key, value) in map {
        let kind = kind_of(key).ok_or(Rejection::UnknownField)?;
        out.insert(key.clone(), check(kind, value, depth)?);
    }
    Ok(Value::Object(out))
}

/// A step's `error`: a Tauri refusal (plain string) or the `{ code, message }` envelope.
fn step_error(value: &Value) -> Result<Value, Rejection> {
    match value {
        Value::String(_) => Ok(Value::String(REDACTED.to_owned())),
        Value::Object(map) => {
            let mut out = Map::new();
            for (key, field) in map {
                let kind = match key.as_str() {
                    "code" => Kind::Text(is_code),
                    "message" => Kind::Redact,
                    _ => return Err(Rejection::UnknownField),
                };
                out.insert(key.clone(), check(kind, field, 1)?);
            }
            Ok(Value::Object(out))
        }
        _ => Err(Rejection::InvalidValue),
    }
}

fn results(value: &Value) -> Result<Value, Rejection> {
    let Value::Array(steps) = value else {
        return Err(Rejection::InvalidValue);
    };
    if steps.len() > MAX_RESULTS {
        return Err(Rejection::InvalidShape);
    }
    let mut out = Vec::with_capacity(steps.len());
    for step in steps {
        let Value::Object(map) = step else {
            return Err(Rejection::InvalidValue);
        };
        let mut kept = Map::new();
        for (key, field) in map {
            let clean = if key == "error" {
                step_error(field)?
            } else {
                check(step_kind(key).ok_or(Rejection::UnknownField)?, field, 1)?
            };
            kept.insert(key.clone(), clean);
        }
        out.push(Value::Object(kept));
    }
    Ok(Value::Array(out))
}

// A bare nonce can also look like a valid id. Scan decoded strings only at log boundaries.
pub(super) fn has_nonce_shape(text: &str) -> bool {
    text.as_bytes()
        .split(|b| !b.is_ascii_hexdigit())
        .any(|run| run.len() >= 32)
}

fn safe_output(value: &Value, host: &str) -> bool {
    match value {
        Value::String(s) => !has_nonce_shape(s),
        Value::Array(items) => items.iter().all(|v| safe_output(v, host)),
        Value::Object(map) => map.iter().all(|(key, v)| {
            !has_nonce_shape(key)
                && (key != "hostInstanceId" || v.is_null() || v.as_str() == Some(host))
                && safe_output(v, host)
        }),
        _ => true,
    }
}

/// Parses and filters one `poc:ui-event` payload. Returns the value that may be logged.
///
/// # Errors
/// Returns a [`Rejection`] when the payload breaks the schema; nothing of it may be logged.
pub fn sanitize(raw: &str, host: &str) -> Result<Value, Rejection> {
    if raw.len() > MAX_PAYLOAD_BYTES {
        return Err(Rejection::TooLarge);
    }
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(raw) else {
        return Err(Rejection::NotAnObject);
    };
    let kind = match map.get("type") {
        Some(Value::String(kind)) if EVENT_TYPES.contains(&kind.as_str()) => kind.as_str(),
        _ => return Err(Rejection::InvalidType),
    };
    let layout = matches!(kind, "layout-applied" | "layout-error")
        || map.keys().any(|k| layout_kind(kind, k).is_some())
        || map
            .get("status")
            .and_then(Value::as_str)
            .is_some_and(|s| s.starts_with("ERR layout/"));
    let mut out = Map::new();
    for (key, value) in &map {
        let clean = match key.as_str() {
            "type" => value.clone(),
            "results" if kind == "ipc-smoke" => results(value)?,
            "status" if layout && value.is_string() => {
                let tag = value.as_str().unwrap_or_default();
                if tag.is_empty()
                    || tag
                        .strip_prefix("ERR ")
                        .is_some_and(|c| FAILURE_CODES.contains(&c))
                {
                    value.clone()
                } else {
                    Value::String(REDACTED.to_owned())
                }
            }
            _ => {
                let field = ui_kind(key).or_else(|| layout_kind(kind, key));
                check(field.ok_or(Rejection::UnknownField)?, value, 0)?
            }
        };
        out.insert(key.clone(), clean);
    }
    let sampled = ["clientBeforePx", "clientAfterPx"]
        .iter()
        .any(|key| out.get(*key).is_some_and(|v| !v.is_null()));
    if sampled
        && !(out.get("webviewSession").is_some_and(Value::is_number)
            && out.get("hostInstanceId").is_some_and(Value::is_string))
    {
        return Err(Rejection::InvalidValue);
    }
    let clean = Value::Object(out);
    if !safe_output(&clean, host) {
        return Err(Rejection::InvalidValue);
    }
    Ok(clean)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn run(payload: &Value) -> Result<Value, Rejection> {
        sanitize(&payload.to_string(), "1a2b-17c0ffee")
    }

    const SECRET: &str = "SyntheticSecret123";

    #[test]
    fn layout_reports_keep_correlation_and_measurements() {
        let rect = json!({"x": -1920, "y": 0, "width": 1100, "height": 80});
        for (event, id, reason, tag) in [
            ("enter", Some("pill-1"), "hover", ""),
            ("leave", Some("pill-1"), "leave", ""),
            ("click", Some("main"), "interaction", ""),
            ("reset", Some("main"), "scenario", ""),
            ("layout-applied", None, "wheel", ""),
            ("layout-applied", None, "dpr", ""),
            ("layout-applied", None, "startup", ""),
            ("layout-error", None, "resize", "ERR layout/dom-drift"),
            (
                "layout-error",
                None,
                "constraints",
                "ERR regions/stale-session",
            ),
        ] {
            let applied = if event == "layout-error" { -1 } else { 4 };
            let payload = json!({
                "type": event, "id": id, "scenario": "everything", "status": tag,
                "revision": 8, "wireRevision": 8, "domRevision": 8,
                "clientX": 3.5, "clientY": 7, "screenX": -1500, "screenY": 10,
                "dpr": 1.25, "domError": 0.01, "wireError": 0,
                "activeGeneration": 4, "appliedGeneration": applied, "changeReason": reason,
                "solverDpiScale": 1.25, "solverWindowWidth": 880, "solverWorkArea": rect,
                "requestedClientPx": rect, "clientBeforePx": rect, "clientAfterPx": rect,
                "hostInstanceId": "1a2b-17c0ffee", "webviewSession": 2, "constraintsRevision": 1,
                "nativeScaleFactor": 1.25, "geometryState": "available",
            });
            assert_eq!(run(&payload), Ok(payload));
        }
    }

    #[test]
    fn layout_failure_before_bootstrap_preserves_nulls() {
        let payload = json!({
            "type": "layout-error", "id": null, "scenario": "island",
            "status": "ERR layout/cleanup-failed", "revision": 0, "wireRevision": null,
            "domRevision": 0, "dpr": 1, "domError": null, "wireError": null,
            "activeGeneration": 1, "appliedGeneration": -1, "changeReason": "startup",
            "solverDpiScale": null, "solverWindowWidth": null, "solverWorkArea": null,
            "requestedClientPx": null, "clientBeforePx": null, "clientAfterPx": null,
            "hostInstanceId": null, "webviewSession": null, "constraintsRevision": null,
            "nativeScaleFactor": null, "geometryState": "unavailable",
        });
        assert_eq!(run(&payload), Ok(payload));
    }

    #[test]
    fn layout_rects_require_exactly_four_numbers() {
        for key in [
            "solverWorkArea",
            "requestedClientPx",
            "clientBeforePx",
            "clientAfterPx",
        ] {
            let extra = json!({"x": 0, "y": 0, "width": 1, "height": 1, "id": 1});
            let event = |rect: &Value| json!({"type": "enter", (key): rect});
            assert_eq!(run(&event(&extra)), Err(Rejection::UnknownField));
            for bad in [
                json!({"x": 0, "width": 1, "height": 1}),
                json!({"x": null, "y": 0, "width": 1, "height": 1}),
                json!({"x": 0, "y": 0, "width": "1", "height": 1}),
                json!([0, 0, 1, 1]),
            ] {
                assert_eq!(run(&event(&bad)), Err(Rejection::InvalidValue));
            }
        }
    }

    #[test]
    fn layout_fields_are_scoped_and_typed() {
        for key in [
            "activeGeneration",
            "appliedGeneration",
            "changeReason",
            "solverDpiScale",
            "solverWindowWidth",
            "solverWorkArea",
            "requestedClientPx",
            "clientBeforePx",
            "clientAfterPx",
            "hostInstanceId",
            "webviewSession",
            "constraintsRevision",
            "nativeScaleFactor",
            "geometryState",
        ] {
            let smoke = json!({"type": "ipc-smoke", (key): null});
            assert_eq!(run(&smoke), Err(Rejection::UnknownField));
            let bad = json!({"type": "click", (key): "bogus"});
            assert_eq!(run(&bad), Err(Rejection::InvalidValue));
        }
        for key in ["documentToken", "geometryProof", "foreign"] {
            let bad = json!({"type": "layout-applied", (key): SECRET});
            assert_eq!(run(&bad), Err(Rejection::UnknownField));
        }
        let nested = json!({"type": "ipc-smoke", "results": [{"reply": {"activeGeneration": 1}}]});
        assert_eq!(run(&nested), Err(Rejection::UnknownField));
    }

    #[test]
    fn layout_errors_redact_free_text() {
        for raw in [SECRET, "ERR pesan bebas", "ERR layout/dom-drift: private"] {
            let event = |tag: &str| json!({"type": "layout-error", "status": tag});
            assert_eq!(run(&event(raw)), Ok(event(REDACTED)));
        }
    }

    #[test]
    fn layout_diagnostics_bound_credentials_and_status() -> anyhow::Result<()> {
        let doc: Value = serde_json::from_str(include_str!(
            "../../../../../tests/registry/ipc-contract.fixture.json"
        ))?;
        for path in [
            "/get_bootstrap_state/request/documentToken",
            "/measure_interactive_geometry/response/geometryProof",
        ] {
            let secret = doc
                .pointer(path)
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow::anyhow!("fixture"))?;
            for key in ["hostInstanceId", "id", "scenario"] {
                let event = json!({"type":"layout-error", (key):secret});
                assert!(matches!(run(&event), Err(Rejection::InvalidValue)));
            }
            for event in [
                json!({"type":"click","id":secret}),
                json!({"type":"ipc-smoke","results":[{"name":secret}]}),
                json!({"type":"ipc-smoke","results":[{"reply":{"evidence":[format!("docs/{secret}.md")]}}]}),
            ] {
                assert!(run(&event).is_err());
            }
            let (_, nonce) = secret
                .rsplit_once('-')
                .ok_or_else(|| anyhow::anyhow!("nonce"))?;
            assert_eq!(nonce.len(), 32);
            for event in [
                json!({"type":"layout-error","id":nonce}),
                json!({"type":"click","scenario":nonce}),
                json!({"type":"click","status":format!("ERR regions/{nonce}")}),
                json!({"type":"ipc-smoke","results":[{"name":nonce}]}),
                json!({"type":"ipc-smoke","results":[{"command":format!("get_{nonce}")}]}),
                json!({"type":"ipc-smoke","results":[{"error":{"code":format!("ipc/{nonce}")}}]}),
                json!({"type":"ipc-smoke","results":[{"reply":{"evidence":[format!("docs/{nonce}.md")]}}]}),
                json!({"type":"ipc-smoke","results":[{"seedCheck":{"first":{"last":{
                    "grantedPermissions":["read",nonce]
                }}}}]}),
            ] {
                assert!(matches!(run(&event), Err(Rejection::InvalidValue)));
            }
        }
        for event in [
            json!({"type":"layout-error","hostInstanceId":"ab-cd"}),
            json!({"type":"ipc-smoke","results":[{"reply":{"hostInstanceId":"ab-cd"}}]}),
        ] {
            assert_eq!(run(&event), Err(Rejection::InvalidValue));
        }
        for code in FAILURE_CODES {
            let event = json!({"type":"layout-error","status":format!("ERR {code}")});
            assert_eq!(run(&event), Ok(event));
        }
        let legacy = |s: &str| json!({"type":"enter","status":s});
        assert_eq!(run(&legacy("ERR layout/private-123")), Ok(legacy(REDACTED)));
        for kind in ["layout-error", "click"] {
            let event = |s: &str| json!({"type":kind,"activeGeneration":0,"status":s});
            assert_eq!(run(&event("ERR layout/private-123")), Ok(event(REDACTED)));
        }
        Ok(())
    }

    #[test]
    fn decoded_hex_runs_respect_id_boundaries() {
        let click = |id: &str| json!({"type":"click","id":id});
        let part = "a".repeat(31);
        for id in ["feature:12", "arc-slot-0", &format!("{part}:{part}")] {
            let event = click(id);
            assert_eq!(run(&event), Ok(event));
        }
        let raw = click(&"a".repeat(32)).to_string().replace('a', r"\u0061");
        assert_eq!(
            sanitize(&raw, "1a2b-17c0ffee"),
            Err(Rejection::InvalidValue)
        );
        let smoke = |path: String| {
            json!({"type":"ipc-smoke","results":[{"reply":{
                "hostInstanceId":"1a2b-17c0ffee","evidence":["docs/a.md",path]
            }}]})
        };
        let good = smoke(format!("docs/x{part}.md"));
        assert_eq!(run(&good), Ok(good));
        let bad = smoke(format!("docs/x{}z.md", "Ab9".repeat(11)));
        assert_eq!(run(&bad), Err(Rejection::InvalidValue));
    }

    #[test]
    fn layout_diagnostics_enforce_native_ranges() {
        let event = json!({
            "type":"layout-error", "status":"ERR layout/invalid-measurement",
            "hostInstanceId":"1a2b-17c0ffee", "webviewSession":1, "constraintsRevision":0,
            "activeGeneration":2, "appliedGeneration":-1, "revision":0, "domRevision":0,
            "wireRevision":null, "clientBeforePx":null, "clientAfterPx":null,
            "solverWindowWidth":880.5, "nativeScaleFactor":1.25, "screenX":-1.5,
            "solverWorkArea":{"x":-1920,"y":-10,"width":1920,"height":1032}
        });
        assert_eq!(run(&event), Ok(event));
        for (key, bad) in [
            ("webviewSession", json!(-1.5)),
            ("webviewSession", json!(0)),
            ("activeGeneration", json!(0.5)),
            ("appliedGeneration", json!(-2)),
            ("constraintsRevision", json!(SAFE + 1)),
            ("domRevision", json!(-1)),
            ("revision", json!(SAFE + 1)),
            ("wireRevision", json!(1.5)),
            ("dpr", json!(0)),
            ("solverDpiScale", json!(-1)),
            ("nativeScaleFactor", json!(0)),
            ("solverWindowWidth", json!(0)),
            ("wireError", json!(-1)),
        ] {
            assert_eq!(
                run(&json!({"type":"layout-error",(key):bad})),
                Err(Rejection::InvalidValue)
            );
        }
        for (x, w, h) in [(0, -1, 1), (0, 1, 0), (SAFE, 1, 1)] {
            let rect = json!({"x":x,"y":0,"width":w,"height":h});
            assert_eq!(
                run(&json!({"type":"layout-applied","solverWorkArea":rect})),
                Err(Rejection::InvalidValue)
            );
        }
        let orphan = json!({"type":"layout-error","webviewSession":null,
            "clientAfterPx":{"x":-1,"y":0,"width":1,"height":1}});
        assert_eq!(run(&orphan), Err(Rejection::InvalidValue));
    }

    #[test]
    fn f08_11_harness_reports_pass_unchanged() -> anyhow::Result<()> {
        let poc = json!({
            "type": "click", "id": "pill-1", "scenario": "3-regions", "revision": 5,
            "clientX": 10.5, "clientY": 4, "screenX": -1500, "screenY": 12, "dpr": 1.25,
            "status": "ERR regions/stale-revision",
        });
        anyhow::ensure!(run(&poc) == Ok(poc.clone()));
        let layout = json!({
            "type": "layout-applied", "id": null, "scenario": "everything", "revision": 3,
            "wireRevision": 3, "domRevision": 3, "dpr": 1.5, "domError": 0.25, "wireError": null,
            "status": "",
        });
        anyhow::ensure!(run(&layout) == Ok(layout.clone()));
        let probe = json!({"type": "stale-probe", "id": "regions/stale-revision", "status": "STALE-PROBE ACCEPTED"});
        anyhow::ensure!(run(&probe) == Ok(probe.clone()));
        let smoke = json!({
            "type": "ipc-smoke", "devicePixelRatio": 1.5,
            "results": [
                {"name": "bootstrap-fresh", "command": "get_bootstrap_state", "ok": true,
                 "reply": {"appVersion": "0.0.1", "hostInstanceId": "1a2b-17c0ffee", "webviewSession": 1,
                           "clientBoundsPhysical": {"x": -1510, "y": 0, "width": 1100, "height": 80},
                           "geometryState": "available"},
                 "seedCheck": {"safe": true, "text": "0"}},
                {"name": "feature-status", "command": "get_feature_status", "ok": true,
                 "reply": {"count": 240, "first": {"id": 1, "availability": "v1_candidate",
                           "implementationStatus": "planned", "evidence": ["docs/a.md"]}}},
                {"name": "regions-stale", "command": "update_interactive_regions", "ok": false,
                 "error": {"code": "regions/stale-revision", "message": "stale revision 1, current revision is 1"}},
                {"name": "update-setting-from-island", "command": "update_setting", "ok": false,
                 "error": "update_setting not allowed by the island capability"},
            ],
        });
        let clean = run(&smoke).map_err(|r| anyhow::anyhow!(r.code()))?;
        anyhow::ensure!(
            clean.pointer("/results/2/error")
                == Some(&json!({"code": "regions/stale-revision", "message": REDACTED}))
        );
        anyhow::ensure!(clean.pointer("/results/3/error") == Some(&json!(REDACTED)));
        anyhow::ensure!(clean.pointer("/results/0") == smoke.pointer("/results/0"));
        Ok(())
    }

    /// R1 P2-3: a one-word secret in a free-text field never survives, in any position.
    #[test]
    fn r1_free_text_is_redacted_unconditionally() -> anyhow::Result<()> {
        let smoke = json!({"type": "ipc-smoke", "results": [
            {"name": "dispatch-allowed", "command": "dispatch_feature", "ok": false,
             "error": {"code": "dispatch/invalid-request", "message": SECRET}},
            {"name": "a", "ok": false, "error": SECRET},
            {"name": "b", "ok": true, "reply": {"message": SECRET}},
        ]});
        let clean = run(&smoke)
            .map_err(|r| anyhow::anyhow!(r.code()))?
            .to_string();
        anyhow::ensure!(!clean.contains(SECRET), "{clean}");
        for status in [
            SECRET,
            "ERR SyntheticSecret123",
            "ERR two words",
            "STALE-PROBE x",
        ] {
            let clean = run(&json!({"type": "click", "status": status}));
            anyhow::ensure!(
                clean == Ok(json!({"type": "click", "status": REDACTED})),
                "{status}"
            );
        }
        Ok(())
    }

    /// R1 P2-3: wrong JSON types, unknown event types and values outside an allowlist reject
    /// the whole event.
    #[test]
    fn r1_field_types_and_allowlists_are_enforced() {
        let rejected = [
            (
                json!({"type": "click", "clientX": SECRET, "revision": SECRET}),
                Rejection::InvalidValue,
            ),
            (
                json!({"type": "click", "clientX": "12"}),
                Rejection::InvalidValue,
            ),
            (
                json!({"type": "click", "revision": true}),
                Rejection::InvalidValue,
            ),
            (
                json!({"type": "click", "domError": SECRET}),
                Rejection::InvalidValue,
            ),
            (
                json!({"type": "click", "id": SECRET}),
                Rejection::InvalidValue,
            ),
            (
                json!({"type": "click", "scenario": "Two Words"}),
                Rejection::InvalidValue,
            ),
            (
                json!({"type": "click", "status": 3}),
                Rejection::InvalidValue,
            ),
            (json!({"type": ""}), Rejection::InvalidType),
            (json!({"type": SECRET}), Rejection::InvalidType),
            (json!({"type": "poc-ui"}), Rejection::InvalidType),
            (
                json!({"type": "ipc-smoke", "results": [{"ok": "yes"}]}),
                Rejection::InvalidValue,
            ),
            (
                json!({"type": "ipc-smoke", "results": [{"name": SECRET}]}),
                Rejection::InvalidValue,
            ),
            (
                json!({"type": "ipc-smoke", "results": [{"error": {"code": SECRET}}]}),
                Rejection::InvalidValue,
            ),
            (
                json!({"type": "ipc-smoke", "results": [{"error": 1}]}),
                Rejection::InvalidValue,
            ),
            (
                json!({"type": "ipc-smoke", "results": [{"reply": {"geometryState": SECRET}}]}),
                Rejection::InvalidValue,
            ),
            (
                json!({"type": "ipc-smoke", "results": [{"reply": {"regionRevision": "7"}}]}),
                Rejection::InvalidValue,
            ),
            (
                json!({"type": "ipc-smoke", "results": [{"reply": {"hostInstanceId": SECRET}}]}),
                Rejection::InvalidValue,
            ),
            (
                json!({"type": "ipc-smoke", "results": [{"seedCheck": {"text": SECRET}}]}),
                Rejection::InvalidValue,
            ),
            (
                json!({"type": "ipc-smoke", "results": [{"reply": {"evidence": [SECRET]}}]}),
                Rejection::InvalidValue,
            ),
            (
                json!({"type": "ipc-smoke", "results": [{"reply": {"enabledFeatureIds": ["1"]}}]}),
                Rejection::InvalidValue,
            ),
        ];
        for (payload, reason) in rejected {
            assert_eq!(run(&payload), Err(reason), "{payload}");
        }
    }

    #[test]
    fn f08_11_unknown_or_oversized_payloads_are_rejected() {
        let rejected = [
            (
                json!({"type": "click", "clipboard": "secret"}),
                Rejection::UnknownField,
            ),
            (
                json!({"type": "click", "status": {"nested": 1}}),
                Rejection::InvalidValue,
            ),
            (
                json!({"type": "click", "results": []}),
                Rejection::UnknownField,
            ),
            (json!({"id": "x"}), Rejection::InvalidType),
            (json!(["type"]), Rejection::NotAnObject),
            (
                json!({"type": "ipc-smoke", "results": [{"name": "a", "reply": {"secret": "x"}}]}),
                Rejection::UnknownField,
            ),
            (
                json!({"type": "ipc-smoke", "results": [{"name": "a", "extra": 1}]}),
                Rejection::UnknownField,
            ),
            (
                json!({"type": "ipc-smoke", "results": [{"error": {"code": "a/b", "extra": 1}}]}),
                Rejection::UnknownField,
            ),
            (
                json!({"type": "ipc-smoke", "results": [{"reply": {"first": {"first": {"first": {"first": {"first": 1}}}}}}]}),
                Rejection::InvalidShape,
            ),
        ];
        for (payload, reason) in rejected {
            assert_eq!(run(&payload), Err(reason), "{payload}");
        }
        assert_eq!(
            sanitize(
                &format!(
                    "{{\"type\":\"click\",\"id\":\"{}\"}}",
                    "a".repeat(MAX_PAYLOAD_BYTES)
                ),
                "1a2b-17c0ffee"
            ),
            Err(Rejection::TooLarge)
        );
    }
}
