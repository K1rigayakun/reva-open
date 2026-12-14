//! The one way an adapter comes alive: under a core lease (F-06 on top of F-05).
//!
//! [`open`] runs the compatibility gate and the registry checks, then reserves a lease with
//! `AppCore::acquire` and creates the OS resource inside `LeasePermit::start`. The adapter
//! type fixes the capability, and [`declaration`] fixes which features may hold it and the
//! consent it needs; the caller chooses neither. Only this module tree can open a session.
//!
//! Every way a session ends shares one completion state: the lease's cancel callback (Safe
//! Mode, a consent revoke, switching the feature off, shutdown), [`Session::close`] and
//! dropping the session. Whoever comes first releases the resource; the others wait until
//! that release has finished, so none of them returns while it is still running. After that
//! every call answers [`PlatformError::Stopped`].
//!
//! The core hears how the release ended, on every one of those ways (D-071): the cancel
//! callback returns it, and `close` hands it to `AppCore::release`. A release that is not
//! confirmed keeps the resource, with what it still has to undo, so the core can ask the
//! callback again until the undo is read back or the core gives it up.
//!
//! A mutating call is confirmed (D-097, R1 T2-03): [`Session::confirmed`] consumes the call's
//! ticket in the core, then takes the session lock and `StopSignal::admit()` like any call,
//! and then, still under the session lock, asks the core for a `CoreAdmissionPermit`, which
//! checks the epoch, the runtime gates and the lifecycle again under the core lock. The
//! adapter runs with the permit held and the core lock released. A policy or lifecycle change
//! before the permit refuses the call with nothing sent; one after it finds the call in
//! flight, and the cleanup undoes it (D-077).
//!
//! Lock order: session lock, then core lock, only for that admission. Nothing under the core
//! lock takes a session lock: cancel callbacks run with the core lock released, and the
//! admission runs no refresh and no callback.
//!
//! A policy stop has two phases (D-077). Phase 1 raises the lease's [`StopSignal`] under the
//! core lock, for every lease of the batch at once, without touching the session lock. From
//! then on [`Session::with`] refuses new calls. Its admission is a read-modify-write on the
//! signal under the session lock, ordered against the stop in the signal's modification
//! order. A call admitted before the stop is in flight: phase 2, the cancel callback, waits
//! for that lock in `Shared::finish` and then releases the resource, undoing that call too.
#![cfg_attr(
    not(test),
    expect(dead_code, reason = "first callers are the slice 2-08 services")
)]

use std::fmt;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, ThreadId};

use super::PlatformError;
use super::compat::{self, Capability};
use crate::app::{AppCore, LeaseStartError};
use crate::domain::feature::{FeatureModule, PermissionKind, SafeModePolicy};
use crate::policy::action_confirmation::{ConfirmationError, Operation, Ticket};
use crate::policy::leases::{Cleanup, LeaseId, StopSignal};
use crate::registry::{AuthorizedAction, DispatchError};

/// Refusal: the capability has no adapter that a feature could hold.
const NO_ADAPTER: &str = "no adapter of this capability is declared";
/// Refusal: an `allow_or_reduced` feature or a `reduced` action.
const PASSIVE: &str = "a passive feature cannot hold a platform adapter";
/// Refusal: the capability belongs to the service of another module.
const OTHER_MODULE: &str = "the capability belongs to another service module";
/// Refusal: the feature lacks the consent the capability needs.
const UNDECLARED_PERMISSION: &str =
    "the feature does not declare the permission this capability needs";

/// The registry rule of each capability that has an adapter: the module whose features may
/// hold it, and the consent it needs whatever the feature (D-057). `None` for a capability
/// without an adapter.
const fn declaration(capability: Capability) -> Option<(FeatureModule, Option<PermissionKind>)> {
    match capability {
        Capability::WindowControl => Some((
            FeatureModule::WindowAndInputService,
            Some(PermissionKind::WindowsSystemControl),
        )),
        // O-13: the registry has no clipboard consent, and feature 122 declares none.
        Capability::ClipboardWatch => Some((FeatureModule::PermissionPrivacyService, None)),
        Capability::SecretVault => Some((
            FeatureModule::PermissionPrivacyService,
            Some(PermissionKind::LocalFilesOrStorage),
        )),
        Capability::OverlayHitTest
        | Capability::VoiceShortcut
        | Capability::ProcessInventory
        | Capability::ComApartment
        | Capability::MediaSessions
        | Capability::NotificationListener
        | Capability::ScreenCapture
        | Capability::OleDragDrop => None,
    }
}

/// How the cleanup of an adapter ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Completion {
    /// Every change the adapter made was read back as undone, or needed no undo.
    Confirmed,
    /// An undo failed, or a change or undo posted to a window had not shown on it within the
    /// wait bound. The adapter takes no more calls, but the OS state may still differ. The
    /// core lists the lease as unsettled and asks the release again (D-071).
    Unconfirmed,
}

/// A resource that lives in a session. Implemented in this module tree only, one type per
/// capability.
pub(super) trait Adapter: Send + Sized + 'static {
    /// The capability this type implements; [`open`] takes the registry rule from it.
    const CAPABILITY: Capability;

    /// Undoes what the adapter changed. The resource is dropped once this is confirmed.
    /// While it is not, the resource is kept and this is called again, so it must keep what
    /// is still to undo. The default has nothing to undo.
    fn release(&mut self) -> Completion {
        Completion::Confirmed
    }
}

/// Where the resource of a session is.
enum State<R> {
    /// Alive; adapter calls use it.
    Running(R),
    /// Being released by this thread. Every other ender waits for the release to end.
    Releasing(ThreadId),
    /// Stopped, but its release was not confirmed: kept so the release can be tried again.
    Unsettled(R),
    /// Released, or never started, and how that cleanup ended. `Unconfirmed` here means the
    /// release unwound and the resource is lost: nothing can try again.
    Done(Completion),
}

/// The completion state the session and the lease's cancel callback share.
struct Shared<R> {
    state: Mutex<State<R>>,
    /// Signalled when a release finishes.
    released: Condvar,
    release: fn(&mut R) -> Completion,
    /// Enders waiting for another thread's release; lets tests see a waiter without timing.
    #[cfg(test)]
    waiters: std::sync::atomic::AtomicUsize,
}

impl<R> Shared<R> {
    fn state(&self) -> MutexGuard<'_, State<R>> {
        // Every transition leaves a whole state behind, so a poisoned lock is usable.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Ends the resource, whoever asks first, and returns only after that release has
    /// finished, with how it ended in the core's terms. A release that was not confirmed is
    /// tried again when `retry` is set (the cancel callback and `close`); otherwise it is
    /// only reported as pending. Neither the lock nor any core lock is held while it runs.
    fn finish(&self, retry: bool) -> Cleanup {
        let me = thread::current().id();
        let mut state = self.state();
        let resource = loop {
            match std::mem::replace(&mut *state, State::Releasing(me)) {
                State::Running(resource) => break resource,
                State::Unsettled(resource) if retry => break resource,
                State::Unsettled(resource) => {
                    *state = State::Unsettled(resource);
                    return Cleanup::Pending;
                }
                State::Done(completion) => {
                    *state = State::Done(completion);
                    return match completion {
                        Completion::Confirmed => Cleanup::Confirmed,
                        Completion::Unconfirmed => Cleanup::Failed,
                    };
                }
                State::Releasing(owner) => {
                    *state = State::Releasing(owner);
                    // Reached from inside this very release, which only adapter code calling
                    // the core could do (the adapter contract forbids it): waiting would
                    // never end, and the release is not confirmed yet. The core asks again.
                    if owner == me {
                        return Cleanup::Pending;
                    }
                    #[cfg(test)]
                    self.waiters
                        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    state = self
                        .released
                        .wait(state)
                        .unwrap_or_else(PoisonError::into_inner);
                    #[cfg(test)]
                    self.waiters
                        .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                }
            }
        };
        drop(state);
        let mut finished = Finished {
            shared: self,
            resource: Some(resource),
            completion: None,
        };
        if let Some(resource) = finished.resource.as_mut() {
            finished.completion = Some((self.release)(resource));
        }
        match finished.completion {
            Some(Completion::Confirmed) => Cleanup::Confirmed,
            Some(Completion::Unconfirmed) => Cleanup::Pending,
            None => Cleanup::Failed,
        }
    }
}

/// Publishes the end of a release, also when the release unwinds.
struct Finished<'a, R> {
    shared: &'a Shared<R>,
    resource: Option<R>,
    /// What the release returned; `None` while it runs and when it unwound.
    completion: Option<Completion>,
}

impl<R> Drop for Finished<'_, R> {
    fn drop(&mut self) {
        let next = match (self.completion, self.resource.take()) {
            // Kept with what it still has to undo, for the next try.
            (Some(Completion::Unconfirmed), Some(resource)) => State::Unsettled(resource),
            (Some(Completion::Confirmed), resource) => {
                // Dropped before the end is published, so no ender returns while it runs.
                drop(resource);
                State::Done(Completion::Confirmed)
            }
            (_, resource) => {
                drop(resource);
                State::Done(Completion::Unconfirmed)
            }
        };
        *self.shared.state() = next;
        self.shared.released.notify_all();
    }
}

/// A running adapter. Its resource is released exactly once: in the lease's cancel callback,
/// in [`Session::close`], or when the session is dropped.
#[must_use = "an adapter session holds a lease; end it with `close`"]
pub struct Session<R> {
    shared: Arc<Shared<R>>,
    lease: LeaseId,
    /// The feature the session was opened for; only its tickets admit mutating calls.
    feature_id: u16,
    /// Raised by the core when policy begins to stop the lease (phase 1, D-077).
    stop: StopSignal,
}

impl<R> fmt::Debug for Session<R> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = match *self.shared.state() {
            State::Running(_) if self.stop.is_set() => "stopped, cleanup not started",
            State::Running(_) => "running",
            State::Releasing(_) => "releasing",
            State::Unsettled(_) => "stopped, cleanup unconfirmed",
            State::Done(Completion::Confirmed) => "stopped",
            State::Done(Completion::Unconfirmed) => "stopped, cleanup failed",
        };
        formatter
            .debug_struct("Session")
            .field("lease", &self.lease)
            .field("feature_id", &self.feature_id)
            .field("state", &state)
            .finish()
    }
}

/// Opens an adapter of type `R` for an authorized action.
///
/// Order: compatibility gate, registry checks, core lease (`reauthorize` plus lifecycle),
/// then `start` inside the lease. The capability is `R`'s, and the feature must belong to
/// the capability's module and declare its permission. `start` must not call the core.
///
/// # Errors
/// Returns the gate that refused, or the error of `start` after its partial work was dropped.
pub(super) fn open<R: Adapter>(
    core: &AppCore,
    action: &AuthorizedAction,
    start: impl FnOnce() -> Result<R, PlatformError>,
) -> Result<Session<R>, PlatformError> {
    open_as(core, action, R::CAPABILITY, R::release, start)
}

/// [`open`] with the capability spelled out, so the tests can reach capabilities that have
/// no adapter type.
fn open_as<R: Send + 'static>(
    core: &AppCore,
    action: &AuthorizedAction,
    capability: Capability,
    release: fn(&mut R) -> Completion,
    start: impl FnOnce() -> Result<R, PlatformError>,
) -> Result<Session<R>, PlatformError> {
    compat::require(capability)?;
    let feature_id = action.feature_id();
    let feature = core
        .feature_of(action)
        .ok_or_else(|| DispatchError::UnknownFeature(u32::from(feature_id)))?;
    let refuse = |reason| PlatformError::NotPermitted {
        feature_id,
        capability,
        reason,
    };
    let Some((module, permission)) = declaration(capability) else {
        return Err(refuse(NO_ADAPTER));
    };
    // The core stops leases on Safe Mode only for features that are not `allow_or_reduced`.
    // A passive feature could therefore carry an adapter into Safe Mode, so it gets none.
    if action.reduced() || feature.safe_mode_policy == SafeModePolicy::AllowOrReduced {
        return Err(refuse(PASSIVE));
    }
    if feature.module != module {
        return Err(refuse(OTHER_MODULE));
    }
    if permission.is_some_and(|needed| !feature.permissions.contains(&needed)) {
        return Err(refuse(UNDECLARED_PERMISSION));
    }

    let shared = Arc::new(Shared {
        state: Mutex::new(State::Done(Completion::Confirmed)),
        released: Condvar::new(),
        release,
        #[cfg(test)]
        waiters: std::sync::atomic::AtomicUsize::new(0),
    });
    let revoked = Arc::clone(&shared); // the cancel callback's own handle to the state
    // What the release reports is what the core hears: nothing is confirmed on its behalf.
    let permit = core.acquire(action, move || revoked.finish(true))?;
    let stop = permit.stop_signal();
    let mut failure = None;
    let started = permit.start(|| match start() {
        Ok(resource) => {
            *shared.state() = State::Running(resource);
            Ok(())
        }
        Err(error) => {
            let message = error.to_string();
            failure = Some(error);
            Err(message)
        }
    });
    match started {
        Ok(lease) => Ok(Session {
            shared,
            lease,
            feature_id,
            stop,
        }),
        Err(LeaseStartError::Cancelled) => Err(PlatformError::Stopped),
        Err(LeaseStartError::Startup(_)) => Err(failure.unwrap_or(PlatformError::Stopped)),
    }
}

impl<R> Session<R> {
    /// Runs one adapter call while the session is alive. A cleanup cannot begin in the
    /// middle of `call`; it waits, then undoes it. `call` is adapter code only and never
    /// calls the core, because a stop waits for the same lock.
    ///
    /// Once policy has begun to stop the lease (D-077), every new call is refused without
    /// touching the resource. Only the admission under the session lock decides: a call it
    /// admits is in flight, and the cleanup waits for it. The status read before the lock is
    /// an early refusal only; a call that saw `false` there still has to be admitted.
    pub(super) fn with<T>(
        &self,
        call: impl FnOnce(&mut R) -> Result<T, PlatformError>,
    ) -> Result<T, PlatformError> {
        if self.stop.is_set() {
            return Err(PlatformError::Stopped);
        }
        let mut state = self.shared.state();
        if !self.stop.admit() {
            return Err(PlatformError::Stopped);
        }
        match &mut *state {
            State::Running(resource) => call(resource),
            State::Releasing(_) | State::Unsettled(_) | State::Done(_) => {
                Err(PlatformError::Stopped)
            }
        }
    }

    /// Runs one mutating adapter call that the user confirmed (D-097, T2-03). `operation` is
    /// the canonical operation the adapter rebuilt from the arguments of this very call. The
    /// ticket must belong to the session's own feature. It is consumed in the core; the call
    /// is then admitted through [`Self::with`], and inside that admission the core admits it
    /// once more (`AppCore::admit_confirmed`) before `call` runs. No core lock is held while
    /// `call` runs, and a spent ticket stays spent whatever `call` returns.
    ///
    /// # Errors
    /// [`PlatformError::Unconfirmed`] when the ticket does not admit this operation, then as
    /// [`Self::with`].
    pub(super) fn confirmed<T>(
        &self,
        ticket: Ticket<'_>,
        operation: &Operation,
        call: impl FnOnce(&mut R) -> Result<T, PlatformError>,
    ) -> Result<T, PlatformError> {
        if ticket.action.feature_id() != self.feature_id {
            return Err(ConfirmationError::Mismatch.into());
        }
        let stamp = ticket
            .core
            .consume_confirmation(ticket.action, ticket.id, operation)?;
        self.with(|resource| {
            let _admitted = ticket
                .core
                .admit_confirmed(ticket.action, stamp, operation)?;
            call(resource)
        })
    }

    /// Status observation: whether policy or the owner has stopped the adapter. True from the
    /// moment policy begins the stop (D-077), before its cleanup starts; [`Self::completion`]
    /// tells when the cleanup has ended. It admits nothing: calls go through [`Self::with`].
    pub fn is_stopped(&self) -> bool {
        self.stop.is_set() || !matches!(*self.shared.state(), State::Running(_))
    }

    /// How the latest cleanup attempt ended, once one has ended. `Unconfirmed` can still
    /// become `Confirmed` when the core, or `close`, tries the release again.
    pub fn completion(&self) -> Option<Completion> {
        match *self.shared.state() {
            State::Done(completion) => Some(completion),
            State::Unsettled(_) => Some(Completion::Unconfirmed),
            State::Running(_) | State::Releasing(_) => None,
        }
    }

    /// Ends the session from the owner's side: the cleanup runs first (or is tried again
    /// when an earlier attempt was not confirmed), then the core is told how it ended. Only
    /// a confirmed cleanup ends the lease and switches the indicator off; an unconfirmed one
    /// stays listed in the core, which keeps asking the release (D-071). Returns how this
    /// attempt ended.
    pub fn close(self, core: &AppCore) -> Completion {
        let outcome = self.shared.finish(true);
        core.release(self.lease, outcome);
        if outcome == Cleanup::Confirmed {
            Completion::Confirmed
        } else {
            Completion::Unconfirmed
        }
    }
}

impl<R> Drop for Session<R> {
    /// Cleanup without `close`: it runs here as well, but the core is not told, so the
    /// lease stays listed as running until policy reaps it and learns the outcome then
    /// (O-17). `close` is the correct path. An unconfirmed release is not tried again here.
    fn drop(&mut self) {
        self.shared.finish(false);
    }
}

// Shared by the adapter and service tests: the bench that drives a real core.
#[cfg(test)]
pub mod tests;
