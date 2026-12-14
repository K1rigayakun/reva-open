//! PLT-001: the compatibility table is the truth about this build.
//!
//! Static checks against `Cargo.toml`, `Cargo.lock` and `docs/API_VERIFICATION.md`, plus the
//! gate itself. No OS call.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use anyhow::{Context as _, ensure};

use super::{BINDING_CRATE, BINDING_VERSION, BINDINGS, Capability, Evidence, gate, require};
use crate::platform::windows::PlatformError;

const ALL: [Capability; 11] = [
    Capability::VoiceShortcut,
    Capability::OverlayHitTest,
    Capability::ProcessInventory,
    Capability::WindowControl,
    Capability::ClipboardWatch,
    Capability::SecretVault,
    Capability::ComApartment,
    Capability::MediaSessions,
    Capability::NotificationListener,
    Capability::ScreenCapture,
    Capability::OleDragDrop,
];

fn manifest_dir() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

/// The cargo features `Cargo.toml` enables on the binding crate.
fn enabled_features() -> anyhow::Result<BTreeSet<String>> {
    let manifest = fs::read_to_string(manifest_dir().join("Cargo.toml"))?;
    let line = manifest
        .lines()
        .find(|line| line.starts_with(&format!("{BINDING_CRATE} = ")))
        .context("the binding crate is a dependency")?;
    let (_, features) = line
        .split_once("features = [")
        .context("the dependency lists its features on one line")?;
    Ok(features
        .split('"')
        .skip(1)
        .step_by(2)
        .map(str::to_owned)
        .collect())
}

#[test]
fn plt_001_the_table_equals_the_manifest_and_the_lockfile() -> anyhow::Result<()> {
    // One row per capability.
    ensure!(BINDINGS.len() == ALL.len());
    for capability in ALL {
        let rows = BINDINGS
            .iter()
            .filter(|row| row.capability == capability)
            .count();
        ensure!(rows == 1, "{capability:?} has {rows} rows");
    }
    for row in BINDINGS {
        ensure!(
            !row.apis.is_empty() && !row.features.is_empty(),
            "{:?}",
            row.capability
        );
    }

    // Exactly the features of the compiled rows are enabled: nothing unrecorded, nothing
    // recorded but missing.
    let enabled = enabled_features()?;
    let compiled: BTreeSet<String> = BINDINGS
        .iter()
        .filter(|row| row.evidence >= Evidence::Compiled)
        .flat_map(|row| row.features.iter().map(|&feature| feature.to_owned()))
        .collect();
    ensure!(
        enabled == compiled,
        "Cargo.toml {enabled:?} != table {compiled:?}"
    );
    // A row below `Compiled` really is not compiled in.
    for row in BINDINGS
        .iter()
        .filter(|row| row.evidence < Evidence::Compiled)
    {
        ensure!(
            row.features
                .iter()
                .any(|&feature| !enabled.contains(feature)),
            "{:?} claims to be absent but all its features are enabled",
            row.capability
        );
    }

    // The version every row was checked against is the resolved one.
    let lock = fs::read_to_string(manifest_dir().join("Cargo.lock"))?;
    let lock = lock.replace("\r\n", "\n");
    ensure!(
        lock.contains(&format!(
            "name = \"{BINDING_CRATE}\"\nversion = \"{BINDING_VERSION}\"\n"
        )),
        "Cargo.lock does not resolve {BINDING_CRATE} {BINDING_VERSION}"
    );
    let resolved = lock
        .matches(&format!("name = \"{BINDING_CRATE}\"\n"))
        .count();
    ensure!(
        resolved == 1,
        "{resolved} versions of {BINDING_CRATE} resolved"
    );
    Ok(())
}

#[test]
fn plt_001_only_a_compiled_binding_passes_the_gate() -> anyhow::Result<()> {
    for (evidence, passes) in [
        (Evidence::NotVerified, false),
        (Evidence::SourceReference, false),
        (Evidence::Compiled, true),
        (Evidence::HostRun, true),
    ] {
        ensure!(gate(Capability::WindowControl, evidence).is_ok() == passes);
    }
    for row in BINDINGS {
        let result = require(row.capability);
        if row.evidence >= Evidence::Compiled {
            ensure!(result.is_ok(), "{:?}", row.capability);
        } else {
            // Degrades to the fallback state; no panic, no OS call.
            ensure!(
                matches!(result, Err(PlatformError::Unsupported { capability, .. }) if capability == row.capability),
                "{:?}: {result:?}",
                row.capability
            );
        }
    }
    // The four planned families are exactly the rows that are not usable yet.
    let unusable: Vec<Capability> = ALL
        .into_iter()
        .filter(|&capability| require(capability).is_err())
        .collect();
    ensure!(
        unusable
            == [
                Capability::MediaSessions,
                Capability::NotificationListener,
                Capability::ScreenCapture,
                Capability::OleDragDrop,
            ],
        "{unusable:?}"
    );
    Ok(())
}

#[test]
fn plt_001_the_verification_document_tells_verified_from_unverified() -> anyhow::Result<()> {
    let document = fs::read_to_string(manifest_dir().join("../docs/API_VERIFICATION.md"))?;
    for row in BINDINGS {
        let marker = format!("`{:?}`", row.capability);
        let lines: Vec<&str> = document
            .lines()
            .filter(|line| line.starts_with('|') && line.contains(&marker))
            .collect();
        let [line] = lines.as_slice() else {
            anyhow::bail!("{marker} has {} table rows", lines.len());
        };
        ensure!(line.contains(BINDING_VERSION), "{marker}: version");
        ensure!(
            line.contains("UNVERIFIED") == (row.evidence < Evidence::Compiled),
            "{marker}: UNVERIFIED label does not match {:?}",
            row.evidence
        );
        ensure!(
            line.contains("host run") == (row.evidence == Evidence::HostRun),
            "{marker}: host run label does not match {:?}",
            row.evidence
        );
        for feature in row.features {
            ensure!(line.contains(feature), "{marker}: feature {feature}");
        }
    }
    Ok(())
}
