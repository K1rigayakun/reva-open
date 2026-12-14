//! The single gate in front of every feature action (doc 05 section 7.1).
//!
//! [`authorize`] is the only constructor of [`AuthorizedAction`], and services accept nothing
//! else, so no code path reaches a service without the allowlist, enabled, Safe Mode and
//! permission checks.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::Registry;
use super::validation::is_action_name;
use crate::domain::feature::{FeatureDefinition, FeatureModule, PermissionKind, SafeModePolicy};
use crate::error::ErrorCode;

/// Longest accepted `requestId` in bytes `[ASUMSI]`.
const MAX_REQUEST_ID_LEN: usize = 128;
/// Longest accepted action name in bytes `[ASUMSI]`; the longest registry action is 12.
const MAX_ACTION_LEN: usize = 64;
/// Longest accepted media `sessionId` in bytes `[ASUMSI]`.
const MAX_SESSION_ID_LEN: usize = 128;

/// Wire envelope of `dispatch_feature` (doc 05 section 7.1).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DispatchFeatureRequest {
    /// Registry id. Wider than `u16` so an out-of-range id is reported as unknown, not as a
    /// transport error.
    pub feature_id: u32,
    /// Action name; must be on the feature's registry allowlist.
    pub action: String,
    /// Validated per `featureId + action` by [`authorize`] and kept in canonical form.
    #[serde(default)]
    pub payload: Option<Value>,
    /// Caller-chosen correlation id, echoed in the response.
    pub request_id: String,
}

/// Wire envelope of a successful `dispatch_feature` (doc 05 section 7.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandResponse<T> {
    /// The request's `requestId`.
    pub request_id: String,
    /// Service result.
    pub data: T,
}

/// Runtime policy inputs of the gate. The Safe Mode engine and the consent store publish
/// them (slice 2-01); the dispatcher only reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicySnapshot {
    /// Whether Safe Mode is in force.
    pub safe_mode_active: bool,
    /// Permissions the user has granted.
    pub granted: Vec<PermissionKind>,
    /// Monotonic `policy_epoch` of the core. It moves on every policy or lifecycle change that
    /// can take authority away (D-094); a token carries the epoch it was issued under.
    pub epoch: u64,
}

impl Default for PolicySnapshot {
    /// Fails closed: Safe Mode counts as active and nothing is granted until reported otherwise.
    fn default() -> Self {
        Self {
            safe_mode_active: true,
            granted: Vec::new(),
            epoch: 0,
        }
    }
}

/// Why `dispatch_feature` refused a request. Nothing ran.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DispatchError {
    /// Malformed envelope.
    #[error("invalid dispatch request: {0}")]
    InvalidRequest(&'static str),
    /// No feature has this id. Retired features have no id and are never dispatchable.
    #[error("feature {0} is not in the registry")]
    UnknownFeature(u32),
    /// The action is not on the feature's registry allowlist.
    #[error("action {action} is not allowed for feature {feature_id}")]
    UnknownAction {
        /// Target feature.
        feature_id: u16,
        /// Rejected action name (already checked against the action pattern).
        action: String,
    },
    /// The user has not enabled the feature.
    #[error("feature {0} is disabled")]
    FeatureDisabled(u16),
    /// Safe Mode is active and the feature's registry policy does not allow it to run.
    #[error("feature {feature_id} is unavailable in safe mode (policy {policy:?})")]
    SafeModeBlocked {
        /// Target feature.
        feature_id: u16,
        /// The feature's registry policy.
        policy: SafeModePolicy,
    },
    /// A permission the feature declares has not been granted.
    #[error("feature {feature_id} requires permission {permission:?}")]
    PermissionRequired {
        /// Target feature.
        feature_id: u16,
        /// First missing permission.
        permission: PermissionKind,
    },
    /// The request passed every gate but no service handles this module yet.
    #[error("no service is available for module {module:?}")]
    ServiceUnavailable {
        /// The feature's shared module.
        module: FeatureModule,
    },
}

impl ErrorCode for DispatchError {
    fn code(&self) -> &'static str {
        match self {
            Self::InvalidRequest(_) => "dispatch/invalid-request",
            Self::UnknownFeature(_) => "dispatch/unknown-feature",
            Self::UnknownAction { .. } => "dispatch/unknown-action",
            Self::FeatureDisabled(_) => "dispatch/feature-disabled",
            Self::SafeModeBlocked { .. } => "dispatch/safe-mode-blocked",
            Self::PermissionRequired { .. } => "dispatch/permission-required",
            Self::ServiceUnavailable { .. } => "dispatch/service-unavailable",
        }
    }
}

/// A feature action that passed every gate. Fields are private and [`authorize`] is the only
/// constructor, so holding one is proof the checks ran.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorizedAction {
    feature_id: u16,
    module: FeatureModule,
    action: String,
    payload: Option<Value>,
    reduced: bool,
    request_id: String,
    epoch: u64,
}

// Read by the owning services from slice 2-01 on; until then only the tests look inside.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "first production readers are the 2-01 services")
)]
impl AuthorizedAction {
    /// Registry id of the target feature.
    pub const fn feature_id(&self) -> u16 {
        self.feature_id
    }

    /// Allowlisted action name.
    pub fn action(&self) -> &str {
        &self.action
    }

    /// Canonical payload: validated against the schema of `featureId + action` (D-096).
    pub const fn payload(&self) -> Option<&Value> {
        self.payload.as_ref()
    }

    /// The core `policy_epoch` this token was issued under. A confirmation is refused once
    /// the core's epoch has moved past it.
    pub const fn epoch(&self) -> u64 {
        self.epoch
    }

    /// `true` while Safe Mode is active: the service must stay passive/minimal.
    pub const fn reduced(&self) -> bool {
        self.reduced
    }

    /// The caller's correlation id, for the response envelope.
    pub fn into_request_id(self) -> String {
        self.request_id
    }
}

/// Safe Mode table of doc 06 section 2.3. `None` blocks; `Some(reduced)` lets the action through.
///
/// `[ASUMSI]` most conservative reading: while Safe Mode is active only `allow_or_reduced`
/// features run. `restricted` ("passive metadata only") is blocked as well, because the
/// registry does not yet say which actions are passive.
const fn safe_mode_gate(policy: SafeModePolicy, safe_mode_active: bool) -> Option<bool> {
    match (safe_mode_active, policy) {
        (false, _) => Some(false),
        (true, SafeModePolicy::AllowOrReduced) => Some(true),
        (true, SafeModePolicy::Pause | SafeModePolicy::HardOff | SafeModePolicy::Restricted) => {
            None
        }
    }
}

/// The gates that depend on runtime state, in order: enabled, Safe Mode, permissions.
/// `Ok(reduced)` when all pass.
fn runtime_gates(
    feature: &FeatureDefinition,
    enabled: &BTreeSet<u16>,
    policy: &PolicySnapshot,
) -> Result<bool, DispatchError> {
    let feature_id = feature.id;
    if !enabled.contains(&feature_id) {
        return Err(DispatchError::FeatureDisabled(feature_id));
    }
    let reduced = safe_mode_gate(feature.safe_mode_policy, policy.safe_mode_active).ok_or(
        DispatchError::SafeModeBlocked {
            feature_id,
            policy: feature.safe_mode_policy,
        },
    )?;
    if let Some(&permission) = feature
        .permissions
        .iter()
        .find(|permission| !policy.granted.contains(permission))
    {
        return Err(DispatchError::PermissionRequired {
            feature_id,
            permission,
        });
    }
    Ok(reduced)
}

/// Runs the runtime gates again for an action authorized earlier. A service calls this
/// (through `AppCore::acquire`) right before it starts anything long-lived, because consent,
/// Safe Mode or the enabled set may have changed since [`authorize`] ran.
///
/// # Errors
/// Returns the first gate that no longer passes. An action authorized outside Safe Mode is
/// refused once Safe Mode is active, even for an `allow_or_reduced` feature: it was not
/// authorized to run reduced.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "first production callers are the service slices")
)]
pub fn reauthorize(
    registry: &Registry,
    enabled: &BTreeSet<u16>,
    policy: &PolicySnapshot,
    action: &AuthorizedAction,
) -> Result<(), DispatchError> {
    let feature = registry
        .feature(action.feature_id)
        .ok_or_else(|| DispatchError::UnknownFeature(u32::from(action.feature_id)))?;
    if runtime_gates(feature, enabled, policy)? && !action.reduced {
        return Err(DispatchError::SafeModeBlocked {
            feature_id: feature.id,
            policy: feature.safe_mode_policy,
        });
    }
    Ok(())
}

/// Payload of the media transport actions: which media session.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct MediaSessionPayload {
    session_id: String,
}

/// Validates `payload` against the schema of `featureId + action` and returns its canonical
/// form (D-096). `null` and absence are the same: no payload. An action without a schema
/// takes no payload; anything else, an unknown field or a wrong type is refused.
///
/// shortcut: only the media transport actions have a payload schema; each service slice adds
/// the typed schema of its actions here before `execute` routes them.
fn canonical_payload(
    feature: &FeatureDefinition,
    action: &str,
    payload: Option<Value>,
) -> Result<Option<Value>, DispatchError> {
    let invalid = DispatchError::InvalidRequest("payload");
    let Some(payload) = payload.filter(|value| !value.is_null()) else {
        return Ok(None);
    };
    match (feature.module, action) {
        (FeatureModule::AudioMediaService, "play" | "pause" | "next" | "previous") => {
            // A struct also deserializes from a sequence; only an object is a payload (T2-04).
            if !payload.is_object() {
                return Err(invalid);
            }
            let MediaSessionPayload { session_id } =
                serde_json::from_value(payload).map_err(|_| invalid.clone())?;
            if session_id.is_empty()
                || session_id.len() > MAX_SESSION_ID_LEN
                || session_id.chars().any(char::is_control)
            {
                return Err(invalid);
            }
            Ok(Some(json!({ "sessionId": session_id })))
        }
        _ => Err(invalid),
    }
}

/// Runs every gate in order: envelope, feature id, action allowlist, enabled, Safe Mode,
/// permissions, payload schema. The payload comes last so every earlier answer is unchanged.
///
/// # Errors
/// Returns the first failed gate; the request is dropped.
pub fn authorize(
    registry: &Registry,
    enabled: &BTreeSet<u16>,
    policy: &PolicySnapshot,
    request: DispatchFeatureRequest,
) -> Result<AuthorizedAction, DispatchError> {
    let request_id = &request.request_id;
    if request_id.is_empty()
        || request_id.len() > MAX_REQUEST_ID_LEN
        || request_id.chars().any(char::is_control)
    {
        return Err(DispatchError::InvalidRequest("requestId"));
    }
    if request.action.len() > MAX_ACTION_LEN || !is_action_name(&request.action) {
        return Err(DispatchError::InvalidRequest("action"));
    }
    let feature = u16::try_from(request.feature_id)
        .ok()
        .and_then(|id| registry.feature(id))
        .ok_or(DispatchError::UnknownFeature(request.feature_id))?;
    let feature_id = feature.id;
    if !feature.actions.contains(&request.action) {
        return Err(DispatchError::UnknownAction {
            feature_id,
            action: request.action,
        });
    }
    let reduced = runtime_gates(feature, enabled, policy)?;
    let payload = canonical_payload(feature, &request.action, request.payload)?;
    Ok(AuthorizedAction {
        feature_id,
        module: feature.module,
        action: request.action,
        payload,
        reduced,
        request_id: request.request_id,
        epoch: policy.epoch,
    })
}

/// Hands an authorized action to the service that owns its module.
///
/// shortcut: no services exist yet, so every action ends here; a router slice replaces the
/// body with a `match action.module` router. Mutating operations then go through the
/// confirmation tickets of `policy::action_confirmation`, consumed by the adapter (D-097).
///
/// # Errors
/// Always [`DispatchError::ServiceUnavailable`] until a service is wired in.
pub const fn execute(action: &AuthorizedAction) -> Result<Value, DispatchError> {
    Err(DispatchError::ServiceUnavailable {
        module: action.module,
    })
}
