//! Runtime state behind the IPC commands. No OS or Tauri calls, so every command contract is
//! testable with `cargo test`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::de::value::{Error as ValueError, StrDeserializer};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::domain::feature::{
    FeatureAvailability, FeatureDefinition, PermissionKind, SafeModePolicy,
};
use crate::error::ErrorCode;
use crate::events::{AppEvent, Envelope, EventBus, PermissionStatusChanged, SafeModeChanged};
use crate::policy::action_confirmation::{
    ConfirmationError, ConfirmationId, ConfirmationRequest, ConfirmationTable, Operation,
    UserApproval,
};
use crate::policy::leases::{
    ABANDON_AFTER, Cleanup, Lease, LeaseId, LeaseTable, StopSignal, Unsettled,
};
use crate::policy::safe_mode::{Observation, SafeModeMachine, SafeModePhase, SafeModeTrigger};
use crate::registry::{
    AuthorizedAction, CommandResponse, DispatchError, DispatchFeatureRequest, ImplementationStatus,
    PolicySnapshot, Registry, authorize, execute, reauthorize,
};

/// Preferred production width in logical px (D-030, `[ASUMSI]` until H-9).
const PREFERRED_WIDTH_LOGICAL: u32 = 880;
/// Registry id of the Safe Mode engine. Detection runs only while this feature is enabled
/// and every permission it declares is granted (doc 06 section 3.1).
const SAFE_MODE_ENGINE_ID: u16 = 135;

/// A rectangle in physical px, virtual-screen coordinates (may be negative, D-032).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct PhysicalRect {
    /// Left edge.
    pub x: i32,
    /// Top edge.
    pub y: i32,
    /// Width.
    pub width: u32,
    /// Height.
    pub height: u32,
}

/// One native read of the island geometry. `None` means that query failed; stale values are
/// never substituted (D-032).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct HostGeometry {
    /// Client area of the island window.
    pub client_bounds: Option<PhysicalRect>,
    /// Work area of the monitor that holds the island.
    pub work_area: Option<PhysicalRect>,
    /// Native scale factor of that monitor.
    pub scale_factor: Option<f64>,
}

/// Whether the geometry in a bootstrap reply can be used (D-032).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GeometryState {
    /// Every native query succeeded.
    Available,
    /// Some native queries failed; the failed fields are `null`.
    Degraded,
    /// Every native query failed.
    Unavailable,
}

/// Reply of `get_bootstrap_state` (doc 05 section 11.4, D-033).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BootstrapState {
    /// Application version.
    pub app_version: &'static str,
    /// Identity of this host process; a new value means a new native `RegionStore`.
    pub host_instance_id: String,
    /// Webview session this bootstrap started. Region writes must carry it; writes of any
    /// earlier session are refused with `regions/stale-session` (D-033 fencing, O-5).
    pub webview_session: u64,
    /// Active revision of the native `RegionStore`; seed for the next region proposal.
    pub region_revision: u64,
    /// Revision of the host constraints below. Independent of `region_revision` (D-032).
    pub constraints_revision: u64,
    /// Client bounds of the island.
    pub client_bounds_physical: Option<PhysicalRect>,
    /// Work area of the island's monitor.
    pub work_area_physical: Option<PhysicalRect>,
    /// Native scale factor. Region transforms keep using the `WebView2` render scale (D-021).
    pub native_scale_factor: Option<f64>,
    /// Preferred production width (D-030).
    pub preferred_width_logical: u32,
    /// Whether the geometry above can be used.
    pub geometry_state: GeometryState,
}

/// Reply of `get_settings_snapshot` and `update_setting`. Holds no secrets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsSnapshot {
    /// Counts accepted changes since startup.
    pub settings_revision: u64,
    /// Features the user has switched on, ascending.
    pub enabled_feature_ids: Vec<u16>,
    /// Permissions the user has consented to, in grant order.
    pub granted_permissions: Vec<PermissionKind>,
}

/// Payload of `update_setting`: one validated change.
#[derive(Debug, Clone, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum SettingChange {
    /// Switch one feature on or off.
    FeatureEnabled {
        /// Registry id.
        feature_id: u32,
        /// New state.
        enabled: bool,
    },
    /// Give or withdraw the user's consent to one permission kind.
    PermissionConsent {
        /// The permission.
        permission: PermissionKind,
        /// `false` revokes and stops everything that uses the permission.
        granted: bool,
    },
}

/// Why `update_setting` refused a change. Nothing was changed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SettingsError {
    /// The change is not one of the known kinds or has the wrong shape.
    #[error("setting change is not valid: {0}")]
    InvalidChange(String),
    /// No feature has this id.
    #[error("feature {0} is not in the registry")]
    UnknownFeature(u32),
}

impl ErrorCode for SettingsError {
    fn code(&self) -> &'static str {
        match self {
            Self::InvalidChange(_) => "settings/invalid-change",
            Self::UnknownFeature(_) => "settings/unknown-feature",
        }
    }
}

/// Consent state of one permission.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionState {
    /// The user has granted it.
    Granted,
    /// Not granted. Features that need it stay blocked.
    Pending,
}

/// Reply of `request_permission`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionStatus {
    /// Feature the request was made for.
    pub feature_id: u16,
    /// Requested permission.
    pub permission: PermissionKind,
    /// Current consent state.
    pub state: PermissionState,
}

/// Why `request_permission` refused a request.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PermissionError {
    /// No feature has this id.
    #[error("feature {0} is not in the registry")]
    UnknownFeature(u32),
    /// Not one of the schema's permission kinds.
    #[error("unknown permission kind")]
    UnknownKind,
    /// The feature does not declare this permission in the registry.
    #[error("feature {feature_id} does not declare permission {permission:?}")]
    NotDeclared {
        /// Target feature.
        feature_id: u16,
        /// Requested permission.
        permission: PermissionKind,
    },
}

impl ErrorCode for PermissionError {
    fn code(&self) -> &'static str {
        match self {
            Self::UnknownFeature(_) => "permission/unknown-feature",
            Self::UnknownKind => "permission/unknown-kind",
            Self::NotDeclared { .. } => "permission/not-declared",
        }
    }
}

/// One row of `get_feature_status`: release scope and implementation progress side by side,
/// each from its own file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FeatureStatusView {
    /// Registry id.
    pub id: u16,
    /// Release scope, from the registry.
    pub availability: FeatureAvailability,
    /// Implementation progress, from the status file.
    pub implementation_status: ImplementationStatus,
    /// Evidence, from the status file.
    pub evidence: Vec<String>,
}

#[derive(Debug)]
struct Runtime {
    revocations: BTreeMap<u32, u64>,
    settings_revision: u64,
    enabled: BTreeSet<u16>,
    /// What the dispatcher gate reads. `safe_mode_active` follows `safe_mode`; `granted` is
    /// the consent store.
    policy: PolicySnapshot,
    safe_mode: SafeModeMachine,
    leases: LeaseTable,
    /// Cleanup steps owed or running right now: stops, deferred startup cleanups, retries,
    /// and the drop of every callback the core lets go of, which can be the last step of a
    /// release (D-075). A cleanup that reported `Pending` is not counted here; it is listed
    /// in `leases` as unsettled.
    cleanup_pending: usize,
    /// Confirmed operations admitted and still running: live `CoreAdmissionPermit`s (T2-03).
    /// Shutdown does not count as complete, and its waiter does not return, while any is.
    admitted: usize,
    shutting_down: bool,
    constraints_revision: u64,
    geometry: Option<HostGeometry>,
    /// Pending confirmation requests and approved tickets (D-093).
    confirmations: ConfirmationTable,
}

/// Monotonic time since the core started.
type Clock = Box<dyn Fn() -> Duration + Send + Sync>;

/// Moves `policy_epoch` (D-094). Called under the core lock by every change that can take
/// authority away: Safe Mode, consent, feature enablement, shutdown, and the end of every
/// cleanup step, which held the lifecycle gate while it ran. Tickets and tokens of an earlier
/// epoch are refused from then on. Saturates at `u64::MAX`, where every confirmation fails.
const fn bump_epoch(runtime: &mut Runtime) {
    runtime.policy.epoch = runtime.policy.epoch.saturating_add(1);
}

/// `true` for a feature Safe Mode holds off (doc 06 section 2.3, D-037).
fn held_off_in_safe_mode(feature: &FeatureDefinition) -> bool {
    feature.safe_mode_policy != SafeModePolicy::AllowOrReduced
}

/// Everything the commands need: the validated registry plus the mutable runtime state.
///
/// Lock order is runtime, then event bus. Cancel callbacks and event subscribers run with
/// neither lock held, so they may call back into the core.
pub struct AppCore {
    registry: Registry,
    host_instance_id: String,
    runtime: Mutex<Runtime>,
    cleanup_done: Condvar,
    events: EventBus,
    clock: Clock,
}

/// Reservation only. Resource creation must happen inside [`Self::start`].
#[derive(Debug)]
#[must_use]
pub struct LeasePermit<'a> {
    core: &'a AppCore,
    action: AuthorizedAction,
    id: Option<LeaseId>,
    signal: StopSignal,
}

/// Proof that a confirmation ticket was consumed for one operation, under the epoch it names
/// (T2-03). Only [`AppCore::consume_confirmation`] makes one, and only
/// [`AppCore::admit_confirmed`] spends it. It admits nothing by itself.
#[derive(Debug)]
#[must_use = "a consumed ticket admits nothing until `admit_confirmed`"]
pub struct ConfirmedStamp {
    epoch: u64,
    feature_id: u16,
    /// The operation the ticket was consumed for; the admission must name the same one.
    operation: Operation,
}

/// A confirmed operation admitted by the core (T2-03). Taken under the core lock by
/// [`AppCore::admit_confirmed`] after the caller's own admission, held while the adapter or
/// service runs, with the core lock released. While any permit lives, shutdown is not
/// complete and its waiter keeps waiting. Dropping it ends the admission.
#[derive(Debug)]
#[must_use = "the admission ends when the permit is dropped"]
pub struct CoreAdmissionPermit<'a> {
    core: &'a AppCore,
}

impl Drop for CoreAdmissionPermit<'_> {
    fn drop(&mut self) {
        let mut runtime = self.core.runtime();
        runtime.admitted = runtime.admitted.saturating_sub(1);
        if runtime.admitted == 0 {
            self.core.cleanup_done.notify_all();
        }
    }
}

/// Internal service startup failure; this does not add an IPC error contract.
#[derive(Debug, thiserror::Error)]
pub enum LeaseStartError {
    /// Policy cancelled the reservation or startup.
    #[error("lease cancelled")]
    Cancelled,
    /// Startup failed after possibly creating partial resources.
    #[error("resource startup failed: {0}")]
    Startup(String),
}

impl LeasePermit<'_> {
    /// Starts under the lease protocol, outside locks. Cancellation during startup defers
    /// cleanup until this callback returns. On error, partial resources are cleaned too.
    /// The returned id identifies an already-started resource; it is never permission to start.
    ///
    /// # Errors
    /// Returns cancellation or the startup error, after cleanup.
    pub fn start(
        mut self,
        start: impl FnOnce() -> Result<(), String>,
    ) -> Result<LeaseId, LeaseStartError> {
        let id = self.id.take().ok_or(LeaseStartError::Cancelled)?;
        self.core.start_lease(id, &self.action, start)
    }

    /// Raised under the core lock the moment policy begins to stop this lease, before the
    /// first cleanup callback of that stop runs (D-077). A holder refuses new calls once it is
    /// raised; the cleanup itself still runs in the cancel callback.
    pub fn stop_signal(&self) -> StopSignal {
        self.signal.clone() // the holder's handle; the table keeps its own
    }
}

impl Drop for LeasePermit<'_> {
    fn drop(&mut self) {
        if let Some(id) = self.id.take() {
            self.core.cancel_lease(id);
        }
    }
}

impl fmt::Debug for AppCore {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AppCore")
            .field("host_instance_id", &self.host_instance_id)
            .field("runtime", &self.runtime)
            .field("events", &self.events)
            .finish_non_exhaustive()
    }
}

impl AppCore {
    /// Starts with the registry's default-enabled features and the fail-closed policy: Safe
    /// Mode active and nothing granted.
    ///
    /// shortcut: settings and consent live in memory and reset on restart; the storage slice
    /// persists them.
    pub fn new(registry: Registry) -> Self {
        let started = Instant::now();
        Self::with_clock(registry, Box::new(move || started.elapsed()))
    }

    /// [`Self::new`] with the clock supplied by the caller.
    pub fn with_clock(registry: Registry, clock: Clock) -> Self {
        let enabled = registry
            .features()
            .iter()
            .filter(|feature| feature.default_enabled)
            .map(|feature| feature.id)
            .collect();
        let started = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        Self {
            registry,
            // Process id plus start time: a restart always yields a new id (D-033).
            host_instance_id: format!("{:x}-{started:x}", std::process::id()),
            runtime: Mutex::new(Runtime {
                revocations: BTreeMap::new(),
                settings_revision: 0,
                enabled,
                policy: PolicySnapshot::default(),
                safe_mode: SafeModeMachine::new(),
                leases: LeaseTable::default(),
                cleanup_pending: 0,
                admitted: 0,
                shutting_down: false,
                constraints_revision: 0,
                geometry: None,
                confirmations: ConfirmationTable::default(),
            }),
            events: EventBus::default(),
            cleanup_done: Condvar::new(),
            clock,
        }
    }

    fn runtime(&self) -> MutexGuard<'_, Runtime> {
        // Every critical section leaves the state whole, so a poisoned lock is still usable.
        self.runtime.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Monotonic time since the core started; the timestamp of detector reports.
    pub fn now(&self) -> Duration {
        (self.clock)()
    }

    /// Adds an event subscriber (doc 05 section 8). Events arrive in `sequence` order.
    /// Subscribers run synchronously and must return promptly without blocking or panicking.
    pub fn subscribe(&self, sink: impl Fn(&Envelope) + Send + Sync + 'static) {
        self.events.subscribe(sink);
    }

    fn permissions_of(&self, feature_id: u16) -> &[PermissionKind] {
        self.registry
            .feature(feature_id)
            .map_or(&[], |feature| feature.permissions.as_slice())
    }

    /// Registry row of an authorized action's feature. The platform adapter gate reads the
    /// feature's declared permissions and Safe Mode policy from it (F-06).
    pub fn feature_of(&self, action: &AuthorizedAction) -> Option<&FeatureDefinition> {
        self.registry.feature(action.feature_id())
    }

    /// Whether the detector may read the process list: the engine feature is enabled and its
    /// declared permissions are granted.
    fn detection_allowed(&self, runtime: &Runtime) -> bool {
        !runtime.shutting_down
            && runtime.enabled.contains(&SAFE_MODE_ENGINE_ID)
            && self
                .registry
                .feature(SAFE_MODE_ENGINE_ID)
                .is_some_and(|engine| {
                    engine
                        .permissions
                        .iter()
                        .all(|permission| runtime.policy.granted.contains(permission))
                })
    }

    fn queue_permission_status(
        &self,
        runtime: &Runtime,
        permission: PermissionKind,
        source_feature_id: Option<u16>,
    ) {
        let mut active_feature_ids: Vec<u16> = runtime
            .leases
            .feature_ids()
            .filter(|&id| self.permissions_of(id).contains(&permission))
            .collect();
        active_feature_ids.sort_unstable();
        active_feature_ids.dedup();
        let state = if runtime.policy.granted.contains(&permission) {
            PermissionState::Granted
        } else {
            PermissionState::Pending
        };
        self.events
            .enqueue(AppEvent::PermissionStatusChanged(PermissionStatusChanged {
                permission,
                state,
                active_feature_ids,
                source_feature_id,
            }));
    }

    fn queue_safe_mode(&self, runtime: &Runtime) {
        let disabled_feature_ids = if runtime.policy.safe_mode_active {
            runtime
                .enabled
                .iter()
                .copied()
                // An id the registry does not know cannot be shown to be allowed.
                .filter(|&id| self.registry.feature(id).is_none_or(held_off_in_safe_mode))
                .collect()
        } else {
            Vec::new()
        };
        self.events
            .enqueue(AppEvent::SafeModeChanged(SafeModeChanged {
                mode: runtime.safe_mode.phase(),
                trigger: runtime.safe_mode.trigger(),
                // owned copy for the wire payload
                process_name: runtime.safe_mode.process().map(str::to_owned),
                disabled_feature_ids,
            }));
    }

    /// Takes every lease whose feature matches out of the table and queues the indicator
    /// update of each permission those features declare, plus `also`. The caller hands the
    /// leases to [`Self::finish`] after releasing the lock.
    fn stop_leases(
        &self,
        runtime: &mut Runtime,
        also: Option<PermissionKind>,
        matches: impl Fn(&FeatureDefinition) -> bool,
    ) -> Vec<Lease> {
        let (stopped, features) = runtime.leases.stop_where(|lease| {
            self.registry
                .feature(lease.feature_id())
                .is_none_or(&matches)
        });
        runtime.cleanup_pending += features.len();
        self.events.hold_cleanup(features.len());
        let mut permissions: Vec<PermissionKind> = also.into_iter().collect();
        for feature_id in features {
            for &permission in self.permissions_of(feature_id) {
                if !permissions.contains(&permission) {
                    permissions.push(permission);
                }
            }
        }
        for permission in permissions {
            self.queue_permission_status(runtime, permission, None);
        }
        stopped
    }

    /// Follows a change of the Safe Mode machine: moves the dispatcher gate first, then takes
    /// the leases Safe Mode stops and queues the event.
    fn apply_safe_mode(&self, runtime: &mut Runtime) -> Vec<Lease> {
        runtime.policy.safe_mode_active = runtime.safe_mode.phase() != SafeModePhase::Inactive;
        if runtime.policy.safe_mode_active {
            for feature in self.registry.features() {
                let n = runtime
                    .revocations
                    .entry(u32::from(feature.id))
                    .or_default();
                *n = n.saturating_add(1);
            }
        }
        bump_epoch(runtime);
        // Keep the Safe Mode event first, but protect it before another thread can flush.
        self.events.hold_cleanup(1);
        self.queue_safe_mode(runtime);
        let stopped = if runtime.policy.safe_mode_active {
            self.stop_leases(runtime, None, held_off_in_safe_mode)
        } else {
            Vec::new()
        };
        self.events.complete_cleanup();
        stopped
    }

    /// Brings Safe Mode up to date for `now`: closes it when detection is not allowed or the
    /// detector went quiet. Returns whether Safe Mode changed; stopped leases go to `stopped`.
    fn refresh(&self, runtime: &mut Runtime, now: Duration, stopped: &mut Vec<Lease>) -> bool {
        let changed = if self.detection_allowed(runtime) {
            runtime.safe_mode.expire(now)
        } else {
            runtime
                .safe_mode
                .block(now, SafeModeTrigger::DetectorUnavailable)
        };
        if changed {
            stopped.extend(self.apply_safe_mode(runtime));
        }
        changed
    }

    /// Runs the cancel callbacks of stopped leases, then delivers the queued events, so the
    /// UI hears about a stop only after its cleanup ran. A callback that returns has not
    /// proven the stop: only `Cleanup::Confirmed` ends the lease. Any other report keeps it
    /// listed as unsettled, and its feature stays active in the events (D-071). Call with the
    /// runtime lock released.
    ///
    /// Phase 2 of a batch stop (D-077): every lease here had its stop signal raised by
    /// `stop_where` in phase 1, so a slow cleanup of one lease never leaves a later lease of
    /// the batch accepting calls. Each callback still waits for its session's call in flight
    /// and undoes it.
    fn finish(&self, stopped: Vec<Lease>) {
        for lease in stopped {
            let feature_id = lease.feature_id();
            let (outcome, lease) = lease.cancel();
            let mut runtime = self.runtime();
            let now = self.now();
            let settled = runtime.leases.end_stop(lease, outcome, now);
            if settled.listed {
                // The events queued when this lease was stopped say its feature is inactive.
                // This cleanup still holds them back, so they are corrected before they leave.
                self.events
                    .keep_active(feature_id, self.permissions_of(feature_id));
            }
            drop(runtime);
            // Dropped after unlock, because a callback's captures may reenter the core, and
            // before the stop counts as done, because the drop can be the last step of the
            // release: a resource destructor (D-075).
            drop(settled.spent);
            let mut runtime = self.runtime();
            self.events.complete_cleanup();
            self.end_cleanup(&mut runtime);
        }
        self.events.flush();
    }

    /// Ends one counted cleanup step and wakes the host waiter after the last one.
    fn end_cleanup(&self, runtime: &mut Runtime) {
        runtime.cleanup_pending -= 1;
        bump_epoch(runtime);
        if runtime.cleanup_pending == 0 {
            self.cleanup_done.notify_all();
        }
    }

    /// Asks every pending cleanup again, oldest first and once each, with no lock held. On
    /// an ask that finds the cleanup pending for `ABANDON_AFTER` or longer, or on
    /// `last_chance`, a pending answer becomes abandoned. A callback is taken out while it is
    /// asked, so it never runs twice at once and other askers skip it; its answer applies only
    /// if the lease's record has not changed meanwhile (D-074). The step counts until the
    /// callbacks it lets go of are dropped (D-075).
    fn settle_pending(&self, last_chance: bool) {
        let ids: Vec<LeaseId> = self
            .runtime()
            .leases
            .unsettled()
            .map(Unsettled::id)
            .collect();
        for id in ids {
            let mut runtime = self.runtime();
            let now = self.now();
            let Some((mut callback, ticket, since)) = runtime.leases.ask(id) else {
                continue;
            };
            let overdue = last_chance || now.saturating_sub(since) >= ABANDON_AFTER;
            runtime.cleanup_pending += 1;
            drop(runtime);
            let outcome = match callback() {
                Cleanup::Pending if overdue => Cleanup::Abandoned,
                outcome => outcome,
            };
            let mut runtime = self.runtime();
            let settled = runtime.leases.answer(id, ticket, outcome, callback);
            if let Some(feature_id) = settled.confirmed {
                // The inactive event leaves only after the callback is dropped.
                self.events.hold_cleanup(1);
                for &permission in self.permissions_of(feature_id) {
                    self.queue_permission_status(&runtime, permission, Some(feature_id));
                }
            }
            drop(runtime);
            drop(settled.spent);
            let mut runtime = self.runtime();
            if settled.confirmed.is_some() {
                self.events.complete_cleanup();
            }
            self.end_cleanup(&mut runtime);
        }
        self.events.flush();
    }

    /// The stopped capabilities whose cleanup is not confirmed: feature id and whether that
    /// cleanup is pending, failed or abandoned. Each may still be active.
    pub fn unsettled(&self) -> Vec<(u16, Cleanup)> {
        self.runtime()
            .leases
            .unsettled()
            .map(|entry| (entry.feature_id(), entry.state))
            .collect()
    }

    /// Independent watchdog tick; never scans or depends on a new feature request. It moves
    /// Safe Mode on detector freshness and runs the cleanups of the stops that move causes.
    /// It never asks a pending cleanup again: that is [`Self::retry_cleanup`], on another
    /// worker, so a slow retry cannot delay this tick (D-076).
    pub fn expire_detection(&self) {
        let mut runtime = self.runtime();
        let mut stopped = Vec::new();
        self.refresh(&mut runtime, self.now(), &mut stopped);
        drop(runtime);
        self.finish(stopped);
    }

    /// One run of the cleanup retry worker (D-076): asks each pending cleanup once, oldest
    /// first, and gives up the ones pending for `ABANDON_AFTER` or longer as abandoned. May
    /// block for as long as the callbacks it asks; never call it from the watchdog tick.
    pub fn retry_cleanup(&self) {
        self.settle_pending(false);
    }

    /// One detector pass. `scan` reads the process names and is only called while detection
    /// is allowed; otherwise the pass reports `Unavailable` and Safe Mode stays closed.
    pub fn detect_with(&self, scan: impl FnOnce() -> Observation) {
        let runtime = self.runtime();
        let at = self.now();
        let allowed = self.detection_allowed(&runtime);
        drop(runtime);
        let observation = if allowed {
            scan()
        } else {
            Observation::Unavailable
        };
        self.observe(at, observation);
    }

    /// Applies a detector report taken at `at` (a [`Self::now`] value read before the scan).
    pub fn observe(&self, at: Duration, observation: Observation) {
        let mut runtime = self.runtime();
        let now = self.now();
        let mut stopped = Vec::new();
        self.refresh(&mut runtime, now, &mut stopped);
        // Consent may have gone while the scan ran; its result must not open anything.
        let observation = if self.detection_allowed(&runtime) {
            observation
        } else {
            Observation::Unavailable
        };
        // Clear evidence cannot progress restoration while an old resource is still stopping
        // or its cleanup is pending. With Safe Mode inactive there is nothing to restore, and
        // the report still has to count as fresh: a pending cleanup can outlast `STALE_AFTER`.
        let held = observation == Observation::Clear
            && runtime.safe_mode.phase() != SafeModePhase::Inactive
            && (runtime.cleanup_pending != 0 || Self::cleanup_is_pending(&runtime));
        if !held && runtime.safe_mode.observe(at, now, observation) {
            stopped.extend(self.apply_safe_mode(&mut runtime));
        }
        drop(runtime);
        self.finish(stopped);
    }

    /// Gives or withdraws consent to one permission. A revoke closes the dispatcher gate for
    /// the permission first, then stops every capability of a feature that declares it.
    /// Returns whether the consent state changed.
    ///
    /// The Settings window reaches this through `update_setting`; a platform adapter calls it
    /// when the OS revokes access.
    pub fn set_consent(&self, permission: PermissionKind, granted: bool) -> bool {
        let mut runtime = self.runtime();
        let now = self.now();
        if runtime.shutting_down {
            return false;
        }
        if runtime.policy.granted.contains(&permission) == granted {
            return false;
        }
        let mut stopped = if granted {
            runtime.policy.granted.push(permission);
            self.queue_permission_status(&runtime, permission, None);
            Vec::new()
        } else {
            for feature in self
                .registry
                .features()
                .iter()
                .filter(|f| f.permissions.contains(&permission))
            {
                let n = runtime
                    .revocations
                    .entry(u32::from(feature.id))
                    .or_default();
                *n = n.saturating_add(1);
            }
            runtime.policy.granted.retain(|kind| *kind != permission);
            self.stop_leases(&mut runtime, Some(permission), |feature| {
                feature.permissions.contains(&permission)
            })
        };
        runtime.settings_revision = runtime.settings_revision.saturating_add(1);
        bump_epoch(&mut runtime);
        self.refresh(&mut runtime, now, &mut stopped);
        drop(runtime);
        self.finish(stopped);
        true
    }

    /// Reserves a capability for an authorized action. Runs the runtime gates again
    /// in the same critical section that records the lease, so nothing starts after consent
    /// was revoked, the feature was switched off or Safe Mode began. `cancel` must stop the
    /// task, release its handles and listeners synchronously, and report whether that is
    /// confirmed. It is called again only after it reported `Cleanup::Pending`, to try
    /// again and report again (D-071).
    /// A successful reservation is not permission to create resources outside `permit.start`.
    ///
    /// # Errors
    /// Returns the gate that no longer passes; the capability must not start.
    pub fn acquire(
        &self,
        action: &AuthorizedAction,
        cancel: impl FnMut() -> Cleanup + Send + 'static,
    ) -> Result<LeasePermit<'_>, DispatchError> {
        let mut runtime = self.runtime();
        let now = self.now();
        let mut stopped = Vec::new();
        self.refresh(&mut runtime, now, &mut stopped);
        let authorized = reauthorize(&self.registry, &runtime.enabled, &runtime.policy, action)
            .and_then(|()| self.lifecycle_ready(&runtime, action));
        // Keep rejected captures alive until after unlock: their Drop may reenter the core.
        let result = match authorized {
            Ok(()) => {
                let feature_id = action.feature_id();
                let (id, signal) = runtime.leases.insert(feature_id, Box::new(cancel));
                Ok(LeasePermit {
                    core: self,
                    action: action.clone(),
                    id: Some(id),
                    signal,
                })
            }
            Err(error) => Err(error),
        };
        drop(runtime);
        self.finish(stopped);
        result
    }

    /// Whether a stopped capability is still waiting for its cleanup to be confirmed.
    fn cleanup_is_pending(runtime: &Runtime) -> bool {
        runtime
            .leases
            .unsettled()
            .any(|entry| entry.state == Cleanup::Pending)
    }

    /// Nothing starts during shutdown, while any cleanup runs or is pending, or for a feature
    /// whose own earlier cleanup failed or was abandoned: its resource may still be active.
    fn lifecycle_ready(
        &self,
        runtime: &Runtime,
        action: &AuthorizedAction,
    ) -> Result<(), DispatchError> {
        let unsettled = runtime.leases.unsettled().any(|entry| {
            entry.state == Cleanup::Pending || entry.feature_id() == action.feature_id()
        });
        if runtime.shutting_down || runtime.cleanup_pending != 0 || unsettled {
            let feature = self
                .registry
                .feature(action.feature_id())
                .ok_or_else(|| DispatchError::UnknownFeature(u32::from(action.feature_id())))?;
            return Err(DispatchError::ServiceUnavailable {
                module: feature.module,
            });
        }
        Ok(())
    }

    fn cancel_lease(&self, id: LeaseId) {
        let mut runtime = self.runtime();
        let (stopped, features) = runtime.leases.stop_where(|lease| lease.id() == id);
        runtime.cleanup_pending += features.len();
        self.events.hold_cleanup(features.len());
        for feature_id in features {
            for &permission in self.permissions_of(feature_id) {
                self.queue_permission_status(&runtime, permission, Some(feature_id));
            }
        }
        drop(runtime);
        self.finish(stopped);
    }

    fn start_lease(
        &self,
        id: LeaseId,
        action: &AuthorizedAction,
        start: impl FnOnce() -> Result<(), String>,
    ) -> Result<LeaseId, LeaseStartError> {
        let mut runtime = self.runtime();
        let mut stopped = Vec::new();
        self.refresh(&mut runtime, self.now(), &mut stopped);
        let allowed = reauthorize(&self.registry, &runtime.enabled, &runtime.policy, action)
            .is_ok()
            && self.lifecycle_ready(&runtime, action).is_ok();
        let begins = allowed
            && runtime.leases.get_mut(id).is_some_and(|lease| {
                if lease.stopping {
                    return false;
                }
                lease.starting = true;
                true
            });
        drop(runtime);
        if !begins {
            self.finish(stopped);
            self.cancel_lease(id);
            return Err(LeaseStartError::Cancelled);
        }
        // This transition linearizes start against cancel. No core/bus lock enters user code.
        let result = start();
        let mut runtime = self.runtime();
        let mut stopped = Vec::new();
        self.refresh(&mut runtime, self.now(), &mut stopped);
        let cancelled = runtime.leases.get_mut(id).is_none_or(|lease| {
            lease.starting = false;
            lease.stopping || result.is_err()
        });
        if cancelled {
            let (cancelled, features) = runtime.leases.stop_where(|lease| lease.id() == id);
            runtime.cleanup_pending += features.len();
            self.events.hold_cleanup(features.len());
            stopped.extend(cancelled);
        } else if let Some(lease) = runtime.leases.get_mut(id) {
            lease.running = true;
            for &permission in self.permissions_of(action.feature_id()) {
                self.queue_permission_status(&runtime, permission, Some(action.feature_id()));
            }
        }
        drop(runtime);
        self.finish(stopped);
        result.map_err(LeaseStartError::Startup)?;
        if cancelled {
            return Err(LeaseStartError::Cancelled);
        }
        Ok(id)
    }

    /// The owner's report about a lease it stopped itself, with how its cleanup ended
    /// (D-071). `Confirmed` ends the lease, without calling the cancel callback. Any other
    /// outcome keeps it listed as unsettled, exactly as after a policy stop, and a pending
    /// one is then asked again through the callback. The same call settles a lease policy
    /// stopped first: a later `Confirmed` ends it, also from a terminal state (D-072). A
    /// report during the policy stop's own callback is recorded, and wins over that
    /// callback's answer (D-074). A report about a lease that is neither running nor
    /// stopped-and-unconfirmed is late or repeated and changes nothing. Dropping the
    /// callback the core lets go of here counts as cleanup, so the host waiter waits for it
    /// (D-075).
    pub fn release(&self, id: LeaseId, outcome: Cleanup) {
        let mut runtime = self.runtime();
        let now = self.now();
        let (changed, spent) = if let Some(lease) = runtime.leases.remove(id) {
            let feature_id = lease.feature_id();
            if outcome == Cleanup::Confirmed {
                (Some(feature_id), Some(lease.into_cancel()))
            } else {
                (Some(feature_id), runtime.leases.park(lease, outcome, now))
            }
        } else {
            let settled = runtime.leases.report(id, outcome);
            (settled.confirmed, settled.spent)
        };
        let finalizing = spent.is_some();
        if finalizing {
            runtime.cleanup_pending += 1;
            if changed.is_some() {
                // The event that follows leaves only after the callback is dropped.
                self.events.hold_cleanup(1);
            }
        }
        if let Some(feature_id) = changed {
            for &permission in self.permissions_of(feature_id) {
                self.queue_permission_status(&runtime, permission, Some(feature_id));
            }
        }
        drop(runtime);
        drop(spent);
        if finalizing {
            let mut runtime = self.runtime();
            if changed.is_some() {
                self.events.complete_cleanup();
            }
            self.end_cleanup(&mut runtime);
        }
        self.events.flush();
    }

    /// Terminal and idempotent. Returns true only once every cleanup is confirmed: no
    /// callback is owed or running, and no stopped capability is unsettled (pending, failed
    /// or abandoned). A concurrent/reentrant call never waits for an in-flight startup or
    /// cleanup callback; it returns false, and the callback owner completes cleanup on return.
    pub fn shutdown(&self) -> bool {
        let mut runtime = self.runtime();
        runtime.shutting_down = true;
        bump_epoch(&mut runtime);
        runtime.confirmations.clear();
        let mut stopped = self.stop_leases(&mut runtime, None, |_| true);
        self.refresh(&mut runtime, self.now(), &mut stopped);
        drop(runtime);
        self.finish(stopped);
        let runtime = self.runtime();
        runtime.cleanup_pending == 0
            && runtime.admitted == 0
            && runtime.leases.unsettled().next().is_none()
    }

    /// Host Exit boundary only: waits for all startup and cleanup steps to finish, the drop
    /// of every callback the core lets go of included (D-075), asks every pending cleanup one
    /// last time and gives up the rest as abandoned, because nobody can ask again after Exit.
    /// Returns what is still unsettled; empty means every cleanup is confirmed. The wait is
    /// bounded by the callbacks and destructors, never by a cleanup that stays pending.
    /// Never call from startup/cancel/subscriber callbacks or from a destructor they own.
    /// Cleanup must not synchronously depend on the host event-loop thread once Exit begins.
    pub fn shutdown_and_wait(&self) -> Vec<(u16, Cleanup)> {
        self.shutdown();
        let mut asked = false;
        loop {
            let mut runtime = self.runtime();
            // A confirmed operation admitted before the shutdown is in flight (T2-03): its
            // permit counts like a cleanup step until it is dropped.
            while runtime.cleanup_pending != 0 || runtime.admitted != 0 {
                runtime = self
                    .cleanup_done
                    .wait(runtime)
                    .unwrap_or_else(PoisonError::into_inner);
            }
            if !Self::cleanup_is_pending(&runtime) {
                drop(runtime);
                return self.unsettled();
            }
            if asked {
                // Still pending after its last ask: listed again by a report that came in
                // meanwhile. Given up without another ask.
                let spent = runtime.leases.abandon_pending();
                runtime.cleanup_pending += 1;
                drop(runtime);
                drop(spent);
                let mut runtime = self.runtime();
                self.end_cleanup(&mut runtime);
            } else {
                drop(runtime);
                self.settle_pending(true);
                asked = true;
            }
        }
    }

    /// The checks every confirmation step repeats under the core lock: the token was issued
    /// under the current epoch, the runtime gates still pass, and the lifecycle would let
    /// something start (no shutdown, no cleanup running or pending).
    fn confirmation_gate(
        &self,
        runtime: &Runtime,
        action: &AuthorizedAction,
    ) -> Result<(), ConfirmationError> {
        if action.epoch() != runtime.policy.epoch || runtime.policy.epoch == u64::MAX {
            return Err(ConfirmationError::StalePolicy);
        }
        reauthorize(&self.registry, &runtime.enabled, &runtime.policy, action)?;
        self.lifecycle_ready(runtime, action)?;
        Ok(())
    }

    /// Step 1 of an explicit confirmation (D-093): records `operation` as a pending request
    /// bound to the token's feature, action and canonical payload, the current epoch and a
    /// monotonic expiry. Returns the immutable preview to show the user.
    ///
    /// # Errors
    /// The gate that refuses, [`ConfirmationError::StalePolicy`] for a token of an earlier
    /// epoch, or [`ConfirmationError::Full`].
    pub fn request_confirmation(
        &self,
        action: &AuthorizedAction,
        operation: Operation,
    ) -> Result<ConfirmationRequest, ConfirmationError> {
        let mut runtime = self.runtime();
        let now = self.now();
        let mut stopped = Vec::new();
        self.refresh(&mut runtime, now, &mut stopped);
        let result = match self.confirmation_gate(&runtime, action) {
            Ok(()) => {
                let epoch = runtime.policy.epoch;
                runtime.confirmations.request(action, operation, epoch, now)
            }
            Err(error) => Err(error),
        };
        drop(runtime);
        self.finish(stopped);
        result
    }

    /// Step 2: the person approved request `id`. Nothing but the id is accepted, so neither
    /// the target nor the payload can change here. The approval proof only comes from the
    /// trusted host prompt, never from IPC (D-095).
    ///
    /// # Errors
    /// [`ConfirmationError::Unknown`], [`ConfirmationError::StalePolicy`] or
    /// [`ConfirmationError::Expired`].
    pub fn approve_confirmation(
        &self,
        id: ConfirmationId,
        _approval: UserApproval,
    ) -> Result<(), ConfirmationError> {
        let mut runtime = self.runtime();
        let now = self.now();
        let mut stopped = Vec::new();
        self.refresh(&mut runtime, now, &mut stopped);
        let epoch = runtime.policy.epoch;
        let result = runtime.confirmations.approve(id, epoch, now);
        drop(runtime);
        self.finish(stopped);
        result
    }

    /// Step 4: consumes ticket `id` for `operation`, the one the caller is about to run,
    /// rebuilt from its actual arguments. In one critical section under the core lock the
    /// ticket is taken out first, so it is spent whatever follows, then its epoch, expiry,
    /// approval and binding, the token's epoch, the runtime gates and the lifecycle are
    /// checked. No adapter code runs here. The result is a [`ConfirmedStamp`], which admits
    /// nothing yet: the caller passes its own admission (session or instance) and then
    /// [`Self::admit_confirmed`], where the policy and the lifecycle are checked again under
    /// the core lock (T2-03).
    ///
    /// # Errors
    /// The first check that fails. The ticket is spent either way.
    pub(crate) fn consume_confirmation(
        &self,
        action: &AuthorizedAction,
        id: ConfirmationId,
        operation: &Operation,
    ) -> Result<ConfirmedStamp, ConfirmationError> {
        let mut runtime = self.runtime();
        let now = self.now();
        let mut stopped = Vec::new();
        self.refresh(&mut runtime, now, &mut stopped);
        let epoch = runtime.policy.epoch;
        let result = runtime
            .confirmations
            .take(id, action, operation, epoch, now)
            .and_then(|()| self.confirmation_gate(&runtime, action))
            .map(|()| ConfirmedStamp {
                epoch,
                feature_id: action.feature_id(),
                operation: operation.clone(), // the stamp's own copy, compared at admission
            });
        drop(runtime);
        self.finish(stopped);
        #[cfg(test)]
        if result.is_ok() {
            after_consume::run();
        }
        result
    }

    /// Admits a confirmed operation (T2-03). Called after the caller's own admission (the
    /// session lock and `StopSignal::admit`, or the instance's stop check), with the stamp
    /// of the ticket it consumed. Under the core lock, with no callback run: the token and
    /// stamp belong together and name `operation`, the epoch has not moved since the consumption, a Safe Mode
    /// refresh would change nothing, nothing is shutting down, the runtime gates pass and the
    /// lifecycle lets something start. Then the operation counts as admitted until the
    /// returned permit is dropped. The core lock is released before the adapter runs.
    ///
    /// Every policy mutation moves the epoch, and every lifecycle change that closes the gate
    /// does so, under this same lock: a change ordered before this call refuses it, a change
    /// ordered after it finds the operation in flight (D-077).
    ///
    /// Lock order: the caller may hold its session lock; nothing under the core lock takes a
    /// session or instance lock, and no refresh runs here, because a refresh can run cancel
    /// callbacks that take session locks.
    ///
    /// # Errors
    /// [`ConfirmationError::StalePolicy`] for a moved epoch, a stamp of another token, a due
    /// Safe Mode change, or shutdown; [`ConfirmationError::Denied`] for a gate that refuses.
    pub(crate) fn admit_confirmed(
        &self,
        action: &AuthorizedAction,
        stamp: ConfirmedStamp,
        operation: &Operation,
    ) -> Result<CoreAdmissionPermit<'_>, ConfirmationError> {
        let mut runtime = self.runtime();
        let now = self.now();
        // A refresh would act on a copy only: one that would move Safe Mode refuses, and the
        // watchdog applies it.
        let mut probe = runtime.safe_mode.clone();
        let due = if self.detection_allowed(&runtime) {
            probe.expire(now)
        } else {
            probe.block(now, SafeModeTrigger::DetectorUnavailable)
        };
        let ConfirmedStamp {
            epoch,
            feature_id,
            operation: consumed,
        } = stamp;
        if consumed != *operation {
            return Err(ConfirmationError::Mismatch);
        }
        if due
            || runtime.shutting_down
            || epoch != runtime.policy.epoch
            || action.epoch() != epoch
            || action.feature_id() != feature_id
        {
            return Err(ConfirmationError::StalePolicy);
        }
        let ready = reauthorize(&self.registry, &runtime.enabled, &runtime.policy, action)
            .and_then(|()| self.lifecycle_ready(&runtime, action));
        if ready.is_ok() {
            runtime.admitted = runtime.admitted.saturating_add(1);
        }
        drop(runtime);
        ready?;
        Ok(CoreAdmissionPermit { core: self })
    }

    /// Confirmed operations admitted and still running, for the tests.
    #[cfg(test)]
    pub(crate) fn admitted(&self) -> usize {
        self.runtime().admitted
    }

    /// A result cannot cross a revocation. Normal lease cleanup also bumps
    /// `policy_epoch`, so that counter cannot identify a retained document.
    pub(crate) fn revocations(&self, feature_id: u32) -> u64 {
        self.runtime()
            .revocations
            .get(&feature_id)
            .copied()
            .unwrap_or_default()
    }

    /// The current `policy_epoch`, for the test benches that mint tokens themselves.
    #[cfg(test)]
    pub(crate) fn policy_epoch(&self) -> u64 {
        self.runtime().policy.epoch
    }

    pub(crate) fn host_id(&self) -> &str {
        &self.host_instance_id
    }

    /// `get_bootstrap_state`. `webview_session` and `region_revision` come from the native
    /// `RegionStore` seed; a changed `geometry` read bumps `constraintsRevision`.
    ///
    /// shortcut: the revision only advances when bootstrap is called; the D-031 host service
    /// takes over this counter when it starts emitting `layout:constraints-changed`.
    pub fn bootstrap(
        &self,
        webview_session: u64,
        region_revision: u64,
        geometry: HostGeometry,
    ) -> BootstrapState {
        let mut runtime = self.runtime();
        if runtime.geometry != Some(geometry) {
            runtime.geometry = Some(geometry);
            runtime.constraints_revision = runtime.constraints_revision.saturating_add(1);
        }
        let constraints_revision = runtime.constraints_revision;
        drop(runtime);
        let HostGeometry {
            client_bounds,
            work_area,
            scale_factor,
        } = geometry;
        let reads = [
            client_bounds.is_some(),
            work_area.is_some(),
            scale_factor.is_some(),
        ];
        let geometry_state = if reads.iter().all(|&ok| ok) {
            GeometryState::Available
        } else if reads.iter().any(|&ok| ok) {
            GeometryState::Degraded
        } else {
            GeometryState::Unavailable
        };
        BootstrapState {
            app_version: env!("CARGO_PKG_VERSION"),
            host_instance_id: self.host_instance_id.clone(), // owned copy for the wire reply
            webview_session,
            region_revision,
            constraints_revision,
            client_bounds_physical: client_bounds,
            work_area_physical: work_area,
            native_scale_factor: scale_factor,
            preferred_width_logical: PREFERRED_WIDTH_LOGICAL,
            geometry_state,
        }
    }

    /// Reuse the full dispatch gate for resources owned by a native service.
    pub(crate) fn authorize_feature(
        &self,
        request: DispatchFeatureRequest,
    ) -> Result<AuthorizedAction, DispatchError> {
        let mut runtime = self.runtime();
        let now = self.now();
        let mut stopped = Vec::new();
        self.refresh(&mut runtime, now, &mut stopped);
        let authorized = authorize(&self.registry, &runtime.enabled, &runtime.policy, request)
            .and_then(|action| self.lifecycle_ready(&runtime, &action).map(|()| action));
        drop(runtime);
        self.finish(stopped);
        authorized
    }

    /// Runs the registry and policy gates before dispatching to a service.
    pub fn dispatch(
        &self,
        request: DispatchFeatureRequest,
    ) -> Result<CommandResponse<Value>, DispatchError> {
        let action = self.authorize_feature(request)?;
        let data = execute(&action)?;
        Ok(CommandResponse {
            request_id: action.into_request_id(),
            data,
        })
    }

    /// `get_settings_snapshot`.
    pub fn settings_snapshot(&self) -> SettingsSnapshot {
        let runtime = self.runtime();
        SettingsSnapshot {
            settings_revision: runtime.settings_revision,
            enabled_feature_ids: runtime.enabled.iter().copied().collect(),
            // owned copy for the wire reply
            granted_permissions: runtime.policy.granted.clone(),
        }
    }

    /// `update_setting`. `change` is parsed here so a malformed payload gets a stable code.
    ///
    /// # Errors
    /// Returns a [`SettingsError`]; nothing is changed.
    pub fn update_setting(&self, change: Value) -> Result<SettingsSnapshot, SettingsError> {
        let change: SettingChange = serde_json::from_value(change)
            .map_err(|error| SettingsError::InvalidChange(error.to_string()))?;
        match change {
            SettingChange::FeatureEnabled {
                feature_id,
                enabled,
            } => {
                let id = u16::try_from(feature_id)
                    .ok()
                    .filter(|&id| self.registry.feature(id).is_some())
                    .ok_or(SettingsError::UnknownFeature(feature_id))?;
                let mut runtime = self.runtime();
                let now = self.now();
                let changed = if enabled {
                    runtime.enabled.insert(id)
                } else {
                    runtime.enabled.remove(&id)
                };
                let mut stopped = Vec::new();
                if changed {
                    runtime.settings_revision = runtime.settings_revision.saturating_add(1);
                    bump_epoch(&mut runtime);
                    if !enabled {
                        let n = runtime.revocations.entry(feature_id).or_default();
                        *n = n.saturating_add(1);
                        stopped = self.stop_leases(&mut runtime, None, |feature| feature.id == id);
                    }
                    // Switching the engine feature changes whether detection may run; any
                    // other switch changes which features Safe Mode is holding off.
                    if !self.refresh(&mut runtime, now, &mut stopped)
                        && runtime.policy.safe_mode_active
                    {
                        self.queue_safe_mode(&runtime);
                    }
                }
                drop(runtime);
                self.finish(stopped);
            }
            SettingChange::PermissionConsent {
                permission,
                granted,
            } => {
                self.set_consent(permission, granted);
            }
        }
        Ok(self.settings_snapshot())
    }

    /// `request_permission`. Validates the request and reports the consent state. It never
    /// grants: consent is given in Settings through `update_setting` (`permission-consent`).
    ///
    /// # Errors
    /// Returns a [`PermissionError`] for an unknown feature or kind, or a permission the
    /// feature does not declare.
    pub fn request_permission(
        &self,
        feature_id: u32,
        permission: &str,
    ) -> Result<PermissionStatus, PermissionError> {
        let feature = u16::try_from(feature_id)
            .ok()
            .and_then(|id| self.registry.feature(id))
            .ok_or(PermissionError::UnknownFeature(feature_id))?;
        let permission =
            PermissionKind::deserialize(StrDeserializer::<ValueError>::new(permission))
                .map_err(|_| PermissionError::UnknownKind)?;
        if !feature.permissions.contains(&permission) {
            return Err(PermissionError::NotDeclared {
                feature_id: feature.id,
                permission,
            });
        }
        let state = if self.runtime().policy.granted.contains(&permission) {
            PermissionState::Granted
        } else {
            PermissionState::Pending
        };
        Ok(PermissionStatus {
            feature_id: feature.id,
            permission,
            state,
        })
    }

    /// `get_feature_status`: all 240 rows.
    pub fn feature_status(&self) -> Vec<FeatureStatusView> {
        self.registry
            .features()
            .iter()
            .zip(self.registry.status())
            .map(|(feature, status)| FeatureStatusView {
                id: feature.id,
                availability: feature.availability,
                implementation_status: status.implementation_status,
                // owned copy for the wire reply
                evidence: status.evidence.clone(),
            })
            .collect()
    }
}

/// Test barrier between a ticket's consumption and its admission (T2-03 regressions). A hook
/// installed on a thread runs once, right after that thread's next successful consumption has
/// released the core lock and run `finish`, before the caller admits anything.
#[cfg(test)]
pub mod after_consume {
    use std::cell::RefCell;

    type Hook = Box<dyn FnOnce()>;

    thread_local! {
        static HOOK: RefCell<Option<Hook>> = RefCell::new(None);
    }

    /// Runs `hook` once, at this thread's next successful consumption.
    pub fn install(hook: impl FnOnce() + 'static) {
        HOOK.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
    }

    pub(super) fn run() {
        if let Some(hook) = HOOK.with(|slot| slot.borrow_mut().take()) {
            hook();
        }
    }
}

#[cfg(test)]
mod tests;
