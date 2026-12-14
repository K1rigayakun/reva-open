//! Embeds the two canonical JSON files and parses them into the schema types.

use super::status::FeatureStatusFile;
use super::validation::RegistryError;
use crate::domain::feature::FeatureRegistry;

/// `features/feature-registry.v1.json`, embedded at build time.
pub(super) const REGISTRY_JSON: &str = include_str!("../../../features/feature-registry.v1.json");
/// `features/feature-status.v1.json`, embedded at build time.
pub(super) const STATUS_JSON: &str = include_str!("../../../features/feature-status.v1.json");

/// Parses both documents. Unknown fields and unknown enum values are refused here.
///
/// # Errors
/// Returns [`RegistryError::Parse`] naming the document that does not match its schema.
pub(super) fn parse(
    registry: &str,
    status: &str,
) -> Result<(FeatureRegistry, FeatureStatusFile), RegistryError> {
    let registry = serde_json::from_str(registry).map_err(|error| RegistryError::Parse {
        file: "feature-registry",
        detail: error.to_string(),
    })?;
    let status = serde_json::from_str(status).map_err(|error| RegistryError::Parse {
        file: "feature-status",
        detail: error.to_string(),
    })?;
    Ok((registry, status))
}
