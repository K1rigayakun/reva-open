//! The plugin manifest and the closed list of capabilities (F-07).
//!
//! A manifest is untrusted input: it is bounded, parsed strictly, and names every capability
//! the plugin may ever be granted. A name that is not on the host's list fails the whole
//! manifest. The registry, the feature status, core settings, the secret store, processes,
//! windows and the clipboard cannot be asked for, because no such capability exists.

use std::collections::BTreeSet;

use serde::Deserialize;

use crate::domain::feature::PermissionKind;

/// Largest manifest the host parses, in bytes `[ASUMSI]`.
pub const MAX_MANIFEST_BYTES: usize = 16 * 1024;
/// The one manifest version this host reads.
const MANIFEST_VERSION: u32 = 1;
/// Longest plugin id and display name, in bytes `[ASUMSI]`.
const MAX_LABEL_BYTES: usize = 64;
/// Longest capability name that is echoed in an error, in bytes.
const MAX_CAPABILITY_BYTES: usize = 32;

/// Everything a plugin can be granted. Closed: a host operation belongs to exactly one of
/// these, and nothing outside this list can be granted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Capability {
    /// Read the plugin's own stored values.
    StorageRead,
    /// Write the plugin's own stored values.
    StorageWrite,
    /// Reach the network. Known, but the registry row of the plugin feature must declare
    /// `network` before it can be granted.
    Network,
}

impl Capability {
    const ALL: [Self; 3] = [Self::StorageRead, Self::StorageWrite, Self::Network];

    /// Its name in a manifest.
    pub const fn name(self) -> &'static str {
        match self {
            Self::StorageRead => "storage_read",
            Self::StorageWrite => "storage_write",
            Self::Network => "network",
        }
    }

    /// The consent the plugin feature must declare in the registry before this capability can
    /// be granted. A plugin never reaches further than its feature's registry row.
    pub const fn needs(self) -> PermissionKind {
        match self {
            Self::StorageRead | Self::StorageWrite => PermissionKind::LocalFilesOrStorage,
            Self::Network => PermissionKind::Network,
        }
    }
}

/// The runtime a plugin is written for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EngineKind {
    /// A Lua script.
    Lua,
    /// A WebAssembly module.
    Wasm,
}

/// Why a manifest was refused. Nothing was loaded or run.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ManifestError {
    /// Longer than [`MAX_MANIFEST_BYTES`]; not parsed.
    #[error("manifest is larger than {MAX_MANIFEST_BYTES} bytes")]
    TooLarge,
    /// Not JSON, a missing or unknown field, or a field of the wrong type.
    #[error("manifest is not valid: {0}")]
    Malformed(String),
    /// A manifest version this host does not read.
    #[error("manifest version {0} is not supported")]
    Version(u32),
    /// A field whose value is outside the contract.
    #[error("manifest field {0} is not valid")]
    Field(&'static str),
    /// A capability that is not on the host's list.
    #[error("capability {0} is not known")]
    UnknownCapability(String),
    /// A capability named more than once.
    #[error("capability {0:?} is listed twice")]
    DuplicateCapability(Capability),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Raw {
    manifest_version: u32,
    id: String,
    name: String,
    engine: EngineKind,
    capabilities: Vec<String>,
}

/// A validated manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    id: String,
    name: String,
    engine: EngineKind,
    capabilities: BTreeSet<Capability>,
}

impl Manifest {
    /// Parses and validates a manifest. Pure: reads nothing but `json`.
    ///
    /// # Errors
    /// Returns the first rule the manifest breaks.
    pub fn parse(json: &str) -> Result<Self, ManifestError> {
        if json.len() > MAX_MANIFEST_BYTES {
            return Err(ManifestError::TooLarge);
        }
        let raw: Raw = serde_json::from_str(json)
            .map_err(|error| ManifestError::Malformed(error.to_string()))?;
        if raw.manifest_version != MANIFEST_VERSION {
            return Err(ManifestError::Version(raw.manifest_version));
        }
        let id_char = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
        if !label(&raw.id, |c| id_char(c) || matches!(c, '.' | '-' | '_'))
            || !raw.id.starts_with(id_char)
        {
            return Err(ManifestError::Field("id"));
        }
        if !label(&raw.name, |c| !c.is_control()) || raw.name.trim().is_empty() {
            return Err(ManifestError::Field("name"));
        }
        let mut capabilities = BTreeSet::new();
        for name in raw.capabilities {
            // Checked before it is echoed: an error message never carries arbitrary text.
            if !label(&name, |c| c.is_ascii_lowercase() || c == '_')
                || name.len() > MAX_CAPABILITY_BYTES
            {
                return Err(ManifestError::Field("capabilities"));
            }
            let capability = Capability::ALL
                .into_iter()
                .find(|capability| capability.name() == name)
                .ok_or(ManifestError::UnknownCapability(name))?;
            if !capabilities.insert(capability) {
                return Err(ManifestError::DuplicateCapability(capability));
            }
        }
        Ok(Self {
            id: raw.id,
            name: raw.name,
            engine: raw.engine,
            capabilities,
        })
    }

    /// Stable id of the plugin.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Name shown to the user.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The runtime the plugin needs.
    pub const fn engine(&self) -> EngineKind {
        self.engine
    }

    /// The capabilities the plugin asks for: the ceiling of what it can be granted.
    pub const fn capabilities(&self) -> &BTreeSet<Capability> {
        &self.capabilities
    }
}

/// Non-empty, at most [`MAX_LABEL_BYTES`], and made of allowed characters only.
fn label(value: &str, allowed: impl Fn(char) -> bool) -> bool {
    !value.is_empty() && value.len() <= MAX_LABEL_BYTES && value.chars().all(allowed)
}
