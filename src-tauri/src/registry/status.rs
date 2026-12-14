//! DTOs of `features/feature-status.v1.json`, the only home of implementation progress.
//!
//! Hand-written against `features/feature-status.v1.schema.json` because `tools/gen_types.py`
//! covers the registry schema only; `tests::status_dto_matches_schema` pins the two together.

use serde::{Deserialize, Serialize};

/// Implementation progress of one feature. Never stored in the registry `availability` field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImplementationStatus {
    /// Not built yet.
    Planned,
    /// Part of the real flow exists.
    Partial,
    /// Usable for testing with known limits.
    Experimental,
    /// End-to-end flow with evidence.
    Implemented,
    /// Cannot proceed; the evidence explains why.
    Blocked,
}

/// One row of the status file.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FeatureStatus {
    /// Feature id, 1..=240.
    pub id: u16,
    /// Implementation progress.
    pub implementation_status: ImplementationStatus,
    /// Checkable evidence (paths, tests, runs).
    pub evidence: Vec<String>,
}

/// The whole status file.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FeatureStatusFile {
    /// Schema constant `"1.0"`.
    pub status_version: String,
    /// Schema constant `240`.
    pub feature_count: u16,
    /// One row per feature, ordered by id.
    pub features: Vec<FeatureStatus>,
}
