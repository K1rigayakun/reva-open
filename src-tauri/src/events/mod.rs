//! Events sent from Rust to the frontend (doc 05 section 8).
//!
//! Every payload carries `eventVersion` and a `sequence` that orders it against every other
//! event of this host instance. Wire samples shared with TypeScript live in
//! `tests/safe-mode/event-contract.fixture.json`.

mod bus;

pub use bus::EventBus;

use serde::Serialize;

use crate::app::PermissionState;
use crate::domain::feature::PermissionKind;
use crate::policy::safe_mode::{SafeModePhase, SafeModeTrigger};

/// Version of every payload below. Bump it when a field changes meaning or is removed.
pub const EVENT_VERSION: u8 = 1;

/// Payload of `safe-mode:changed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SafeModeChanged {
    /// Current phase. Only `inactive` opens the dispatcher.
    pub mode: SafeModePhase,
    /// Why Safe Mode is in this phase.
    pub trigger: SafeModeTrigger,
    /// The configured trigger name that is running, when `trigger` is `process`.
    pub process_name: Option<String>,
    /// Enabled features Safe Mode is holding off, ascending.
    pub disabled_feature_ids: Vec<u16>,
}

/// Payload of `permission:status-changed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionStatusChanged {
    /// The permission this is about.
    pub permission: PermissionKind,
    /// Consent state.
    pub state: PermissionState,
    /// Features using the permission right now, ascending. Non-empty means the privacy
    /// indicator is on.
    pub active_feature_ids: Vec<u16>,
    /// The feature whose start or stop caused this, if it was a single one.
    pub source_feature_id: Option<u16>,
}

/// One event, before the bus stamps it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum AppEvent {
    /// `safe-mode:changed`.
    SafeModeChanged(SafeModeChanged),
    /// `permission:status-changed`.
    PermissionStatusChanged(PermissionStatusChanged),
}

impl AppEvent {
    /// Wire name of the event (doc 05 section 8).
    pub const fn name(&self) -> &'static str {
        match self {
            Self::SafeModeChanged(_) => "safe-mode:changed",
            Self::PermissionStatusChanged(_) => "permission:status-changed",
        }
    }
}

/// A stamped event; serializes to the wire payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Envelope {
    /// Always [`EVENT_VERSION`].
    pub event_version: u8,
    /// Position in the host-wide event order; starts at 1 and has no gaps.
    pub sequence: u64,
    /// The event itself.
    #[serde(flatten)]
    pub event: AppEvent,
}

#[cfg(test)]
mod tests;
