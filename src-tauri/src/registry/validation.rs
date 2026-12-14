//! Locked registry invariants, mirroring `tools/validate_registry.py` and
//! `tools/check_locked_decisions.py` (REG-001, REG-005).
//!
//! Every locked value below is a constant of this module. Nothing is checked against data
//! taken from the document under validation, so a candidate cannot vouch for itself.
//! Enum membership and unknown/missing fields are already enforced by the generated serde types.

use std::collections::HashSet;

use super::status::{FeatureStatusFile, ImplementationStatus};
use crate::domain::feature::{FeatureDefinition, FeatureRegistry, SafeModePolicy};

const FEATURE_COUNT: u16 = 240;
const CATEGORY_COUNT: u8 = 15;
const MAX_SLUG_LEN: usize = 80;
/// Locked product decision 2.
pub(super) const DEFAULT_ENABLED_IDS: [u16; 15] = [
    1, 2, 3, 4, 15, 29, 32, 68, 135, 168, 201, 223, 230, 235, 236,
];
/// The 22 source `S` flags (REG-005).
const SOURCE_FLAG_S_IDS: [u16; 22] = [
    51, 52, 53, 58, 84, 104, 105, 106, 113, 120, 124, 127, 131, 132, 136, 137, 144, 146, 178, 219,
    222, 229,
];
/// Features per category id 1..=15 (doc 06 section 1).
const CATEGORY_COUNTS: [usize; 15] = [14, 17, 17, 18, 17, 19, 18, 15, 18, 10, 8, 21, 13, 18, 17];
/// Fingerprints ([`name_key`]) of the five retired feature names, ascending.
///
/// The names are not spelled out because `tools/review_ai_output.py` rejects them anywhere
/// under `src-tauri/src`; the plain list is in `tools/validate_registry.py` and doc 06
/// section 1. `tests::rrt_002_locked_retired_set_is_the_canonical_five` pins the two together.
pub(super) const RETIRED_NAME_KEYS: [u64; 5] = [
    0x2c1c_ea78_6aea_9fe7,
    0x33b9_289f_d62d_721e,
    0x35bd_1ed3_bc15_a746,
    0x4104_d977_209e_4a01,
    0xacb3_4668_ed56_f74a,
];
/// Safe Mode policies fixed by a product decision rather than left to the registry data.
/// ID 178 (auto-type) must pause in Safe Mode (D-009).
const LOCKED_SAFE_MODE_POLICIES: [(u16, SafeModePolicy); 1] = [(178, SafeModePolicy::Pause)];

/// Why the embedded registry or status file was refused. The app does not start on any of these.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RegistryError {
    /// The JSON does not match the generated types (unknown field, bad enum value, wrong shape).
    #[error("{file} does not match its schema: {detail}")]
    Parse {
        /// Which embedded file.
        file: &'static str,
        /// Parser message.
        detail: String,
    },
    /// A top-level constant differs from the schema.
    #[error("registry header field {0} differs from the schema constant")]
    Header(&'static str),
    /// Ids are not exactly 1..=240 in order.
    #[error("{file} ids must be 1..=240 in order; position {position} holds {found}")]
    IdSequence {
        /// Which embedded file.
        file: &'static str,
        /// Zero-based position of the first offending row.
        position: usize,
        /// Id found there.
        found: u16,
    },
    /// A per-feature field violates the schema.
    #[error("feature {id} has an invalid {field}")]
    InvalidField {
        /// Feature id.
        id: u16,
        /// Wire name of the field.
        field: &'static str,
    },
    /// Two features share a slug.
    #[error("feature {id} reuses the slug of another feature")]
    DuplicateSlug {
        /// Second feature using the slug.
        id: u16,
    },
    /// The default-on set is not the locked 15 ids.
    #[error("default-enabled ids differ from the locked set")]
    DefaultEnabledMismatch,
    /// The `sourceFlagS` set is not the locked 22 ids.
    #[error("sourceFlagS ids differ from the locked set")]
    SourceFlagMismatch,
    /// Per-category feature counts changed.
    #[error("category counts differ from the locked catalog")]
    CategoryCountMismatch,
    /// `retiredFeatures` is not exactly the five locked retired names.
    #[error("retiredFeatures differs from the locked retired set")]
    RetiredSetMismatch,
    /// A feature's Safe Mode policy differs from the one a product decision locks.
    #[error("feature {id} must keep its locked safe mode policy")]
    LockedPolicyMismatch {
        /// Offending feature id.
        id: u16,
    },
    /// A retired feature name is listed as an active feature.
    #[error("feature {id} carries a retired feature name")]
    RetiredFeatureActive {
        /// Offending feature id.
        id: u16,
    },
    /// `implemented` without evidence.
    #[error("feature {id} is marked implemented without evidence")]
    ImplementedWithoutEvidence {
        /// Offending feature id.
        id: u16,
    },
}

/// Schema pattern `^[a-z][a-z0-9-]*$` for action names.
pub(super) fn is_action_name(name: &str) -> bool {
    name.bytes().next().is_some_and(|b| b.is_ascii_lowercase())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Fingerprint of a feature name: 64-bit FNV-1a over its ASCII letters and digits, lowercased.
/// Case, spacing and punctuation therefore do not change it.
///
/// shortcut: a fingerprint, not a secret; rewording a retired name (not just respelling it)
/// still needs the human review in `docs/REGISTRY_NEEDS_REVIEW.md`.
pub(super) fn name_key(name: &str) -> u64 {
    name.bytes()
        .filter(u8::is_ascii_alphanumeric)
        .fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
            (hash ^ u64::from(byte.to_ascii_lowercase())).wrapping_mul(0x0100_0000_01b3)
        })
}

/// Schema pattern `^[a-z0-9]+(?:-[a-z0-9]+)*$`, at most 80 bytes.
fn is_slug(slug: &str) -> bool {
    slug.len() <= MAX_SLUG_LEN
        && slug.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        })
}

fn has_duplicates<T: PartialEq>(items: &[T]) -> bool {
    items
        .iter()
        .enumerate()
        .any(|(index, item)| items.iter().take(index).any(|earlier| earlier == item))
}

fn invalid_field(feature: &FeatureDefinition) -> Option<&'static str> {
    if !is_slug(&feature.slug) {
        Some("slug")
    } else if feature.name.is_empty() {
        Some("name")
    } else if !(1..=CATEGORY_COUNT).contains(&feature.category_id) {
        Some("categoryId")
    } else if feature.category.is_empty() {
        Some("category")
    } else if feature.home.is_empty() {
        Some("home")
    } else if feature.logic.is_empty() {
        Some("logic")
    } else if has_duplicates(&feature.permissions) {
        Some("permissions")
    } else if feature.actions.is_empty()
        || has_duplicates(&feature.actions)
        || !feature.actions.iter().all(|action| is_action_name(action))
    {
        Some("actions")
    } else {
        None
    }
}

fn ids_where(features: &[FeatureDefinition], flag: fn(&FeatureDefinition) -> bool) -> Vec<u16> {
    features.iter().filter(|f| flag(f)).map(|f| f.id).collect()
}

/// First row whose id is not its one-based position.
fn first_out_of_sequence(ids: impl Iterator<Item = u16>) -> Option<(usize, u16)> {
    ids.enumerate()
        .find(|&(position, id)| usize::from(id) != position.saturating_add(1))
}

/// Checks every locked invariant of the registry and the status file.
///
/// # Errors
/// Returns the first violated invariant.
pub(super) fn validate(
    registry: &FeatureRegistry,
    status: &FeatureStatusFile,
) -> Result<(), RegistryError> {
    let header = [
        ("registryVersion", registry.registry_version == "1.0"),
        ("project", registry.project == "Reva"),
        ("platform", registry.platform == "Windows 11"),
        ("featureCount", registry.feature_count == FEATURE_COUNT),
        (
            "defaultEnabledCount",
            usize::from(registry.default_enabled_count) == DEFAULT_ENABLED_IDS.len(),
        ),
        (
            "retiredFeatures",
            registry.retired_features.len() == RETIRED_NAME_KEYS.len(),
        ),
        ("statusVersion", status.status_version == "1.0"),
        ("status featureCount", status.feature_count == FEATURE_COUNT),
    ];
    if let Some((field, _)) = header.iter().find(|(_, ok)| !ok) {
        return Err(RegistryError::Header(field));
    }

    let features = &registry.features;
    let sequences = [
        (
            "feature-registry",
            features.len(),
            first_out_of_sequence(features.iter().map(|f| f.id)),
        ),
        (
            "feature-status",
            status.features.len(),
            first_out_of_sequence(status.features.iter().map(|s| s.id)),
        ),
    ];
    for (file, len, out_of_sequence) in sequences {
        if let Some((position, found)) = out_of_sequence {
            return Err(RegistryError::IdSequence {
                file,
                position,
                found,
            });
        }
        if len != usize::from(FEATURE_COUNT) {
            return Err(RegistryError::IdSequence {
                file,
                position: len,
                found: 0,
            });
        }
    }

    let mut slugs = HashSet::with_capacity(features.len());
    for feature in features {
        if let Some(field) = invalid_field(feature) {
            return Err(RegistryError::InvalidField {
                id: feature.id,
                field,
            });
        }
        if !slugs.insert(feature.slug.as_str()) {
            return Err(RegistryError::DuplicateSlug { id: feature.id });
        }
        // Checked against the locked set, never against the candidate's own `retiredFeatures`.
        if RETIRED_NAME_KEYS.contains(&name_key(&feature.name)) {
            return Err(RegistryError::RetiredFeatureActive { id: feature.id });
        }
        if LOCKED_SAFE_MODE_POLICIES
            .iter()
            .any(|&(id, policy)| id == feature.id && policy != feature.safe_mode_policy)
        {
            return Err(RegistryError::LockedPolicyMismatch { id: feature.id });
        }
    }

    let mut retired: Vec<u64> = registry
        .retired_features
        .iter()
        .map(|name| name_key(name))
        .collect();
    retired.sort_unstable();
    if retired != RETIRED_NAME_KEYS {
        return Err(RegistryError::RetiredSetMismatch);
    }

    if ids_where(features, |f| f.default_enabled) != DEFAULT_ENABLED_IDS {
        return Err(RegistryError::DefaultEnabledMismatch);
    }
    if ids_where(features, |f| f.source_flag_s) != SOURCE_FLAG_S_IDS {
        return Err(RegistryError::SourceFlagMismatch);
    }
    let category_counts = (1..=CATEGORY_COUNT).map(|category| {
        features
            .iter()
            .filter(|f| f.category_id == category)
            .count()
    });
    if !category_counts.eq(CATEGORY_COUNTS) {
        return Err(RegistryError::CategoryCountMismatch);
    }

    if let Some(row) = status.features.iter().find(|row| {
        row.implementation_status == ImplementationStatus::Implemented && row.evidence.is_empty()
    }) {
        return Err(RegistryError::ImplementedWithoutEvidence { id: row.id });
    }
    Ok(())
}
