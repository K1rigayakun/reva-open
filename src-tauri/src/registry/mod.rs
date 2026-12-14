//! Runtime view of the canonical feature registry and the implementation-status file.
//!
//! Both JSON files are embedded at build time and validated once at startup. There is no
//! second feature list anywhere in the backend.

mod dispatch;
mod loader;
mod status;
mod validation;

pub use dispatch::{
    AuthorizedAction, CommandResponse, DispatchError, DispatchFeatureRequest, PolicySnapshot,
    authorize, execute, reauthorize,
};
pub use status::{FeatureStatus, ImplementationStatus};
pub use validation::RegistryError;

use crate::domain::feature::FeatureDefinition;
#[cfg(test)]
use loader::{REGISTRY_JSON, STATUS_JSON};
#[cfg(test)]
use status::FeatureStatusFile;

/// The validated registry: 240 features addressable by id, plus their implementation status.
#[derive(Debug)]
pub struct Registry {
    features: Vec<FeatureDefinition>,
    status: Vec<FeatureStatus>,
}

impl Registry {
    /// Loads the files embedded from `features/`.
    ///
    /// # Errors
    /// Returns a [`RegistryError`] when a file breaks its schema or a locked invariant.
    pub fn load_embedded() -> Result<Self, RegistryError> {
        Self::from_json(loader::REGISTRY_JSON, loader::STATUS_JSON)
    }

    /// Parses and validates a registry and a status document.
    ///
    /// # Errors
    /// Returns a [`RegistryError`] when a document breaks its schema or a locked invariant.
    pub fn from_json(registry: &str, status: &str) -> Result<Self, RegistryError> {
        let (registry, status) = loader::parse(registry, status)?;
        validation::validate(&registry, &status)?;
        Ok(Self {
            features: registry.features,
            status: status.features,
        })
    }

    /// The feature with this id, if any.
    pub fn feature(&self, id: u16) -> Option<&FeatureDefinition> {
        // Validation guarantees `features[i].id == i + 1`.
        self.features.get(usize::from(id.checked_sub(1)?))
    }

    /// All features, ordered by id.
    pub fn features(&self) -> &[FeatureDefinition] {
        &self.features
    }

    /// Implementation status rows, ordered by id (same order as [`Self::features`]).
    pub fn status(&self) -> &[FeatureStatus] {
        &self.status
    }
}

#[cfg(test)]
mod tests;
