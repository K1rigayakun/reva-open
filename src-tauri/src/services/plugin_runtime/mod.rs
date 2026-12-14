//! `PluginRuntimeService` (feature 233): the host side of the plugin sandbox (F-07).
//!
//! No Lua or WebAssembly engine is part of this build (`docs/API_VERIFICATION.md`), so
//! [`open`], the production entry, refuses every start. What runs here is the trust boundary
//! an engine binding will sit behind: the manifest, the launch gate, the capability broker,
//! the meter and the lease lifecycle.
//!
//! Order of gates, the first failure stops the request:
//!
//! 1. Registry rule: the action belongs to a feature of this module that declares
//!    `local_files_or_storage` and is paused by Safe Mode. The token itself comes from
//!    `registry::authorize` only; this service takes no feature id.
//! 2. Launch gate (PLUG-001): a verified signature, then the user's approval. The approval is
//!    a confirmation ticket bound to the exact manifest bytes (D-097).
//! 3. Engine gate: a verified engine of the kind the manifest names.
//! 4. Core lease: `AppCore::acquire`, then startup inside `LeasePermit::start`.
//!
//! A started instance holds no capability. Each one is granted to that running instance, one
//! at a time, and every stop takes all of them away: grants do not outlive the session. Every
//! grant consumes a confirmation ticket bound to that instance, capability and scope.
#![cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the dispatcher router and the engine bindings are downstream tasks"
    )
)]

mod manifest;
mod sandbox;

use std::collections::BTreeSet;
use std::sync::Arc;

use crate::app::{AppCore, LeaseStartError};
use crate::domain::feature::{FeatureDefinition, FeatureModule, PermissionKind, SafeModePolicy};
use crate::policy::action_confirmation::{ConfirmationError, Operation, Ticket};
use crate::policy::leases::{Cleanup, LeaseId, StopSignal};
use crate::registry::{AuthorizedAction, DispatchError};
use manifest::{Capability, EngineKind, Manifest, ManifestError};
use sandbox::{Ended, Exit, Limits, Phase, Sandbox, Shared, Status};

/// Refusal: the action's feature is not a plugin runtime feature.
const OTHER_MODULE: &str = "the feature does not belong to the plugin runtime service";
/// Refusal: Safe Mode would not stop the feature's leases, or the action is reduced.
const NOT_PAUSED: &str = "the feature is not paused by safe mode";
/// Refusal: the registry row lacks the consent this needs.
const UNDECLARED_PERMISSION: &str = "the feature does not declare the permission this needs";

/// Why the plugin runtime refused or ended something.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PluginError {
    /// The manifest broke a rule; nothing was loaded.
    #[error(transparent)]
    Manifest(#[from] ManifestError),
    /// A core gate refused: disabled, Safe Mode, missing consent, cleanup pending, shutdown.
    #[error("not authorized: {0}")]
    Denied(#[from] DispatchError),
    /// No valid confirmation ticket for exactly this approval or grant: spent, stale (the
    /// policy changed since the token or the ticket), expired, unapproved, or for another
    /// package, instance or capability (D-093). Nothing was changed.
    #[error("not confirmed: {0}")]
    Unconfirmed(#[from] ConfirmationError),
    /// The feature's registry row does not allow this.
    #[error("feature {feature_id} may not do this: {reason}")]
    NotPermitted {
        /// The feature that asked.
        feature_id: u16,
        /// Fixed text, safe to log.
        reason: &'static str,
    },
    /// The package has no verified signature.
    #[error("the plugin package has no verified signature")]
    Unsigned,
    /// The user has not approved running the plugin.
    #[error("the user has not approved the plugin")]
    Unapproved,
    /// No verified engine of this kind is part of the build.
    #[error("no {0:?} engine is available in this build")]
    EngineUnavailable(EngineKind),
    /// The manifest does not ask for the capability, so it cannot be granted.
    #[error("the manifest does not ask for {0:?}")]
    NotRequested(Capability),
    /// Startup failed; its partial work was dropped.
    #[error("the plugin could not start: {0}")]
    Startup(String),
    /// Another slice of the same instance is running.
    #[error("the plugin is running another slice")]
    Busy,
    /// Policy or the owner stopped the instance. A new start must pass the dispatcher again.
    #[error("the plugin has been stopped")]
    Stopped,
    /// The slice ended its instance: a limit was exceeded or the engine failed.
    #[error("the plugin was ended: {0:?}")]
    Ended(Exit),
}

/// The registry contract of the plugin feature (233), read from the registry row of the
/// action's feature and never from an id in code.
fn rule<'a>(
    core: &'a AppCore,
    action: &AuthorizedAction,
) -> Result<&'a FeatureDefinition, PluginError> {
    let feature_id = action.feature_id();
    let feature = core
        .feature_of(action)
        .ok_or_else(|| DispatchError::UnknownFeature(u32::from(feature_id)))?;
    let refuse = |reason| PluginError::NotPermitted { feature_id, reason };
    if feature.module != FeatureModule::PluginRuntimeService {
        return Err(refuse(OTHER_MODULE));
    }
    // The core stops a feature's leases on Safe Mode only when its policy says so.
    if action.reduced() || feature.safe_mode_policy != SafeModePolicy::Pause {
        return Err(refuse(NOT_PAUSED));
    }
    if !feature
        .permissions
        .contains(&PermissionKind::LocalFilesOrStorage)
    {
        return Err(refuse(UNDECLARED_PERMISSION));
    }
    Ok(feature)
}

/// A plugin as the host knows it before anything runs: a validated manifest and the two
/// facts the launch gate needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package {
    manifest: Manifest,
    /// The exact manifest bytes: what an approval is bound to.
    source: String,
    /// Nothing in this build can set it: there is no signature verifier yet, so no package
    /// passes the launch gate outside the tests.
    verified: bool,
    approved: bool,
}

impl Package {
    /// Validates a manifest. Nothing is loaded or run; the package is unsigned and
    /// unapproved.
    ///
    /// # Errors
    /// Returns the rule the manifest breaks.
    pub fn parse(manifest: &str) -> Result<Self, PluginError> {
        Ok(Self {
            manifest: Manifest::parse(manifest)?,
            source: manifest.to_owned(), // the package's own copy of what it was parsed from
            verified: false,
            approved: false,
        })
    }

    /// The confirmed operation of [`Self::approve`]: the plugin's identity and what it asks
    /// for, with the exact manifest bytes sealed in, so any other package is a mismatch.
    ///
    /// # Errors
    /// [`PluginError::Unconfirmed`] when the manifest cannot be named canonically.
    pub fn approval_operation(&self) -> Result<Operation, PluginError> {
        let capabilities: Vec<&str> = self
            .manifest
            .capabilities()
            .iter()
            .map(|capability| capability.name())
            .collect();
        let effect = format!(
            "allow running plugin {:?} ({:?} engine), which may ask for {capabilities:?}",
            self.manifest.name(),
            self.manifest.engine()
        );
        Ok(Operation::new(
            "plugin.approve",
            format!("plugin id={}", self.manifest.id()),
            effect,
        )?
        .sealed(self.source.as_bytes()))
    }

    /// Records that the user confirmed running this plugin: consumes a ticket for exactly
    /// [`Self::approval_operation`], after the registry rule. The core revalidates the token's
    /// epoch, the runtime gates and the lifecycle in the same step.
    ///
    /// # Errors
    /// Returns the registry rule the action breaks, or [`PluginError::Unconfirmed`].
    pub fn approve(&mut self, ticket: Ticket<'_>) -> Result<(), PluginError> {
        rule(ticket.core, ticket.action)?;
        let operation = self.approval_operation()?;
        let stamp = ticket
            .core
            .consume_confirmation(ticket.action, ticket.id, &operation)?;
        let _admitted = ticket
            .core
            .admit_confirmed(ticket.action, stamp, &operation)?;
        self.approved = true;
        Ok(())
    }
}

/// PLUG-001: nothing executes until the registry rule, the signature and the user's
/// confirmation all pass.
fn launch_gate(
    core: &AppCore,
    action: &AuthorizedAction,
    package: &Package,
) -> Result<(), PluginError> {
    rule(core, action)?;
    if !package.verified {
        return Err(PluginError::Unsigned);
    }
    if !package.approved {
        return Err(PluginError::Unapproved);
    }
    Ok(())
}

/// Starts a plugin for an authorized action.
///
/// # Errors
/// Returns the gate that refused. Until an engine is verified and compiled in, a package
/// that passes the launch gate ends at [`PluginError::EngineUnavailable`], without a lease.
pub fn open(
    core: &AppCore,
    action: &AuthorizedAction,
    package: &Package,
) -> Result<Instance, PluginError> {
    launch_gate(core, action, package)?;
    Err(PluginError::EngineUnavailable(package.manifest.engine()))
}

/// [`open`] with the engine supplied: what an engine binding will call, and what the tests
/// call with fixture engines. `boot` creates the engine and its backend; it must not run
/// plugin code and must not call the core.
fn open_with(
    core: &AppCore,
    action: &AuthorizedAction,
    package: &Package,
    limits: Limits,
    boot: impl FnOnce() -> Result<Sandbox, String>,
) -> Result<Instance, PluginError> {
    launch_gate(core, action, package)?;
    let shared = Shared::new(limits);
    let revoked = Arc::clone(&shared); // the cancel callback's own handle to the state
    // What the cleanup reports is what the core hears: nothing is confirmed on its behalf.
    let permit = core.acquire(action, move || revoked.finish(Exit::Policy))?;
    let stop = permit.stop_signal();
    let started = permit.start(|| {
        shared.load(boot()?);
        Ok(())
    });
    match started {
        Ok(lease) => Ok(Instance {
            shared,
            lease,
            stop,
            // the instance's own copy of the ceiling; the package may be dropped
            requested: package.manifest.capabilities().clone(),
        }),
        Err(LeaseStartError::Cancelled) => Err(PluginError::Stopped),
        Err(LeaseStartError::Startup(reason)) => Err(PluginError::Startup(reason)),
    }
}

/// A running plugin. It ends exactly once: in the lease's cancel callback, in
/// [`Instance::close`], in a slice that exceeds a limit or fails, or when it is dropped.
#[must_use = "a plugin instance holds a lease; end it with `close`"]
#[derive(Debug)]
pub struct Instance {
    shared: Arc<Shared>,
    lease: LeaseId,
    /// Raised by the core when policy begins to stop the lease (phase 1, D-077).
    stop: StopSignal,
    /// What the manifest asks for.
    requested: BTreeSet<Capability>,
}

impl Instance {
    /// Runs one execution slice of the plugin, on the caller's thread, with a fresh budget.
    ///
    /// # Errors
    /// Returns [`PluginError::Stopped`] or [`PluginError::Busy`] when the slice was not
    /// admitted, and [`PluginError::Ended`] when it ended the instance. The core then already
    /// knows how the cleanup went.
    pub fn run(&self, core: &AppCore, entry: &str) -> Result<(), PluginError> {
        match self.shared.run(&self.stop, &|| core.now(), entry) {
            Ok(()) => Ok(()),
            Err(Ended::Stopped) => Err(PluginError::Stopped),
            Err(Ended::Busy) => Err(PluginError::Busy),
            Err(Ended::Exit(exit, cleanup)) => {
                core.release(self.lease, cleanup);
                Err(PluginError::Ended(exit))
            }
        }
    }

    /// The confirmed operation of [`Self::grant`]: this instance, this capability and its
    /// consent scope.
    ///
    /// # Errors
    /// [`PluginError::Unconfirmed`] when it cannot be named canonically.
    pub fn grant_operation(&self, capability: Capability) -> Result<Operation, PluginError> {
        Ok(Operation::new(
            "plugin.grant",
            format!("plugin instance lease={:?}", self.lease),
            format!(
                "grant {} under {:?} consent until this instance stops",
                capability.name(),
                capability.needs()
            ),
        )?)
    }

    /// Grants one capability to this running instance. The grant ends with the instance. It
    /// consumes a ticket for exactly [`Self::grant_operation`] of that capability.
    ///
    /// # Errors
    /// Returns the registry rule the action breaks, [`PluginError::NotRequested`] for a
    /// capability the manifest does not name, [`PluginError::NotPermitted`] when the feature
    /// does not declare the consent the capability needs, [`PluginError::Unconfirmed`], or
    /// [`PluginError::Stopped`].
    pub fn grant(&self, ticket: Ticket<'_>, capability: Capability) -> Result<(), PluginError> {
        let feature = rule(ticket.core, ticket.action)?;
        if !self.requested.contains(&capability) {
            return Err(PluginError::NotRequested(capability));
        }
        if !feature.permissions.contains(&capability.needs()) {
            return Err(PluginError::NotPermitted {
                feature_id: feature.id,
                reason: UNDECLARED_PERMISSION,
            });
        }
        // Early refusal, an observation only: a stopped instance does not spend the ticket.
        // The admission that decides is `Shared::grant`, under the instance lock (D-083).
        if self.stop.is_set() || self.shared.status().phase != Phase::Running {
            return Err(PluginError::Stopped);
        }
        let operation = self.grant_operation(capability)?;
        let stamp = ticket
            .core
            .consume_confirmation(ticket.action, ticket.id, &operation)?;
        // The instance lock lives in `sandbox.rs`, which names no core (D-083, `sbx_005`). So
        // the core admits first, with no instance lock held, and `Shared::grant` then admits
        // under the instance lock with the permit held: a stop before the permit refuses here,
        // a stop after it is seen by that admission or takes the grant away in its cleanup.
        if self.stop.is_set() || self.shared.status().phase != Phase::Running {
            return Err(PluginError::Stopped);
        }
        let _admitted = ticket
            .core
            .admit_confirmed(ticket.action, stamp, &operation)?;
        if self.shared.grant(&self.stop, capability) {
            Ok(())
        } else {
            Err(PluginError::Stopped)
        }
    }

    /// Withdraws one capability while the plugin runs; `true` when it was in force. Needs no
    /// token: a revoke is never refused.
    pub fn revoke(&self, capability: Capability) -> bool {
        self.shared.revoke(capability)
    }

    /// What is active right now. The capabilities listed here are the ones in force; the
    /// privacy indicator of a plugin reads them, not the manifest.
    pub fn status(&self) -> Status {
        self.shared.status()
    }

    /// Ends the instance from the owner's side and tells the core how the cleanup went. Only
    /// `Cleanup::Confirmed` ends the lease; any other outcome stays listed in the core, which
    /// asks the cleanup again (D-071). A policy stop or Host Exit that comes in while this runs
    /// the destructors waits in its cancel callback until they returned (D-088).
    pub fn close(self, core: &AppCore) -> Cleanup {
        let outcome = self.shared.finish(Exit::Closed);
        core.release(self.lease, outcome);
        outcome
    }
}

impl Drop for Instance {
    /// Cleanup without `close`: it runs here as well, but the core is not told, so the lease
    /// stays listed until policy reaps it (F-06 O-17). `close` is the correct path.
    fn drop(&mut self) {
        self.shared.finish(Exit::Closed);
    }
}

#[cfg(test)]
mod tests;
