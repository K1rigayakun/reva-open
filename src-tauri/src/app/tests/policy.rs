//! Core policy tests (F-05): CORE-001 ordering against state, CORE-002 permission model,
//! SAFE-002 hard-off, SAFE-003 restore, SAFE-004 revocation.
//!
//! Everything runs on a manual clock with simulated detector reports and fake capabilities
//! (a cancel callback that counts). No OS process, sensor or window is touched here.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, PoisonError, mpsc};
use std::thread;

use anyhow::{Context as _, bail, ensure};
use serde_json::{Value, json};

use super::super::*;
use crate::domain::feature::SafeModePolicy;
use crate::policy::safe_mode::{POLL_INTERVAL, STALE_AFTER};
use crate::registry::authorize;

const EVENT_FIXTURE: &str = include_str!("../../../../tests/safe-mode/event-contract.fixture.json");
const IPC_FIXTURE: &str = include_str!("../../../../tests/registry/ipc-contract.fixture.json");
const TRIGGER: &str = "VALORANT-Win64-Shipping.exe";

mod cleanup;
mod lifecycle;
mod revision;

/// An event plus how many capabilities had been cancelled when it was delivered.
type Seen = (Envelope, usize);

struct Harness {
    core: Arc<AppCore>,
    clock: Arc<AtomicU64>,
    cancelled: Arc<AtomicUsize>,
    seen: Arc<Mutex<Vec<Seen>>>,
}

impl Harness {
    fn new() -> anyhow::Result<Self> {
        let clock = Arc::new(AtomicU64::new(0));
        let millis = Arc::clone(&clock);
        let core = Arc::new(AppCore::with_clock(
            Registry::load_embedded()?,
            Box::new(move || Duration::from_millis(millis.load(Ordering::Relaxed))),
        ));
        let cancelled = Arc::new(AtomicUsize::new(0));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (sink, count) = (Arc::clone(&seen), Arc::clone(&cancelled));
        core.subscribe(move |envelope| {
            sink.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push((envelope.clone(), count.load(Ordering::Relaxed)));
        });
        Ok(Self {
            core,
            clock,
            cancelled,
            seen,
        })
    }

    fn advance(&self, by: Duration) -> anyhow::Result<()> {
        self.clock
            .fetch_add(u64::try_from(by.as_millis())?, Ordering::Relaxed);
        Ok(())
    }

    /// One detector pass, one poll interval after the previous one.
    fn report(&self, observation: Observation) -> anyhow::Result<()> {
        self.advance(POLL_INTERVAL)?;
        self.core.observe(self.core.now(), observation);
        Ok(())
    }

    fn safe_mode_active(&self) -> bool {
        self.core.runtime().policy.safe_mode_active
    }

    fn phase(&self) -> SafeModePhase {
        self.core.runtime().safe_mode.phase()
    }

    /// Consent for the engine feature, then clear reports until Safe Mode is inactive.
    fn leave_safe_mode(&self) -> anyhow::Result<()> {
        self.core
            .set_consent(PermissionKind::WindowsSystemControl, true);
        for _ in 0..8 {
            self.report(Observation::Clear)?;
            if !self.safe_mode_active() {
                return Ok(());
            }
        }
        bail!("Safe Mode did not release")
    }

    fn enable(&self, feature_id: u16, enabled: bool) -> anyhow::Result<()> {
        self.core.update_setting(
            json!({ "kind": "feature-enabled", "featureId": feature_id, "enabled": enabled }),
        )?;
        Ok(())
    }

    /// Enables a feature and grants everything it declares.
    fn prepare(&self, feature_id: u16) -> anyhow::Result<()> {
        self.enable(feature_id, true)?;
        for &permission in self.core.permissions_of(feature_id) {
            self.core.set_consent(permission, true);
        }
        Ok(())
    }

    /// What the dispatcher hands a service: the proof that every gate passed just now.
    fn token(&self, feature_id: u16) -> Result<AuthorizedAction, DispatchError> {
        let runtime = self.core.runtime();
        authorize(
            &self.core.registry,
            &runtime.enabled,
            &runtime.policy,
            request(feature_id),
        )
    }

    /// Starts a fake capability whose cancel callback counts into `cancelled` and `own`.
    fn start(&self, feature_id: u16) -> anyhow::Result<(LeaseId, Arc<AtomicUsize>)> {
        let token = self.token(feature_id)?;
        let own = Arc::new(AtomicUsize::new(0));
        let (total, mine) = (Arc::clone(&self.cancelled), Arc::clone(&own));
        let lease = self
            .core
            .acquire(&token, move || {
                total.fetch_add(1, Ordering::Relaxed);
                mine.fetch_add(1, Ordering::Relaxed);
                Cleanup::Confirmed
            })?
            .start(|| Ok(()))?;
        Ok((lease, own))
    }

    fn running(&self) -> Vec<u16> {
        self.core.runtime().leases.feature_ids().collect()
    }

    /// Events delivered since the last call.
    fn drain(&self) -> Vec<Seen> {
        std::mem::take(&mut *self.seen.lock().unwrap_or_else(PoisonError::into_inner))
    }

    fn drain_wire(&self) -> anyhow::Result<Vec<Value>> {
        self.drain()
            .iter()
            .map(|(envelope, _)| wire(envelope))
            .collect()
    }

    fn first_with(&self, permission: PermissionKind) -> anyhow::Result<u16> {
        self.core
            .registry
            .features()
            .iter()
            .find(|feature| feature.permissions.contains(&permission))
            .map(|feature| feature.id)
            .with_context(|| format!("no feature declares {permission:?}"))
    }
}

fn request(feature_id: u16) -> DispatchFeatureRequest {
    DispatchFeatureRequest {
        feature_id: u32::from(feature_id),
        action: "open".to_owned(),
        payload: None,
        request_id: "r".to_owned(),
    }
}

/// `{ name, payload }` as the frontend receives it.
fn wire(envelope: &Envelope) -> anyhow::Result<Value> {
    Ok(json!({ "name": envelope.event.name(), "payload": serde_json::to_value(envelope)? }))
}

fn count(counter: &AtomicUsize) -> usize {
    counter.load(Ordering::Relaxed)
}

/// The eight default-enabled features Safe Mode holds off.
const HELD_OFF_DEFAULTS: [u16; 8] = [4, 32, 68, 168, 223, 230, 235, 236];

#[test]
fn core_002_default_state_matches_the_registry_and_fails_closed() -> anyhow::Result<()> {
    let harness = Harness::new()?;
    let core = &harness.core;
    let snapshot = core.settings_snapshot();
    ensure!(snapshot.granted_permissions.is_empty());
    ensure!(
        snapshot.enabled_feature_ids
            == [
                1, 2, 3, 4, 15, 29, 32, 68, 135, 168, 201, 223, 230, 235, 236
            ]
    );
    ensure!(harness.safe_mode_active());
    ensure!(core.runtime().safe_mode.trigger() == SafeModeTrigger::Startup);
    // The detector is not allowed to look at the process list yet, so a pass never scans.
    let scans = AtomicUsize::new(0);
    let scan = || {
        scans.fetch_add(1, Ordering::Relaxed);
        Observation::Clear
    };
    core.detect_with(scan);
    ensure!(count(&scans) == 0 && harness.safe_mode_active());

    let (mut blocked, mut needs_consent, mut passes) = (Vec::new(), Vec::new(), Vec::new());
    for feature in core.registry.features() {
        let refusal = core
            .dispatch(request(feature.id))
            .err()
            .context("no service exists yet")?;
        match refusal {
            DispatchError::FeatureDisabled(id) => ensure!(!feature.default_enabled, "{id}"),
            DispatchError::SafeModeBlocked { feature_id, .. } => blocked.push(feature_id),
            DispatchError::PermissionRequired { feature_id, .. } => needs_consent.push(feature_id),
            DispatchError::ServiceUnavailable { .. } => passes.push(feature.id),
            other => bail!("feature {}: {other}", feature.id),
        }
        ensure!(feature.default_enabled || !snapshot.enabled_feature_ids.contains(&feature.id));
    }
    ensure!(blocked == HELD_OFF_DEFAULTS, "{blocked:?}");
    // Feature 135, the Safe Mode engine itself, waits for consent like any other feature.
    ensure!(needs_consent == [15, 29, 135], "{needs_consent:?}");
    ensure!(passes == [1, 2, 3, 201], "{passes:?}");

    // The UI is told once why Safe Mode is on and what it holds off; 240 requests later
    // there is still exactly one event.
    let events = harness.drain_wire()?;
    ensure!(
        events
            == [json!({ "name": "safe-mode:changed", "payload": {
                "eventVersion": 1, "sequence": 1, "mode": "active",
                "trigger": "detector-unavailable", "processName": null,
                "disabledFeatureIds": HELD_OFF_DEFAULTS,
            }})],
        "{events:?}"
    );
    ensure!(harness.running().is_empty());

    // With the engine's consent the same pass does scan, once.
    core.set_consent(PermissionKind::WindowsSystemControl, true);
    harness.advance(POLL_INTERVAL)?;
    core.detect_with(scan);
    ensure!(count(&scans) == 1);
    // Switching the engine feature off stops the scans again and closes Safe Mode.
    harness.enable(135, false)?;
    harness.advance(POLL_INTERVAL)?;
    core.detect_with(scan);
    ensure!(count(&scans) == 1 && harness.safe_mode_active());
    Ok(())
}

#[test]
fn core_002_a_stale_authorization_cannot_start_a_capability() -> anyhow::Result<()> {
    let harness = Harness::new()?;
    let core = &harness.core;
    // 158: camera + local model, policy `pause`. 1: no permission, `allow_or_reduced`.
    harness.prepare(158)?;
    harness.leave_safe_mode()?;
    let refused = |token: &AuthorizedAction| core.acquire(token, || Cleanup::Confirmed).err();

    // Authorized, then consent is revoked before the service starts its capture.
    let token = harness.token(158)?;
    core.set_consent(PermissionKind::Camera, false);
    ensure!(matches!(
        refused(&token),
        Some(DispatchError::PermissionRequired {
            permission: PermissionKind::Camera,
            ..
        })
    ));
    core.set_consent(PermissionKind::Camera, true);

    // Authorized, then the feature is switched off.
    let token = harness.token(158)?;
    harness.enable(158, false)?;
    ensure!(refused(&token) == Some(DispatchError::FeatureDisabled(158)));
    harness.enable(158, true)?;

    // Authorized, then the game starts.
    let token = harness.token(158)?;
    let passive = harness.token(1)?;
    harness.report(Observation::Detected(TRIGGER.to_owned()))?;
    ensure!(matches!(
        refused(&token),
        Some(DispatchError::SafeModeBlocked {
            policy: SafeModePolicy::Pause,
            ..
        })
    ));
    // Even a passive feature must be re-authorized: its token does not say "reduced".
    ensure!(!passive.reduced());
    ensure!(matches!(
        refused(&passive),
        Some(DispatchError::SafeModeBlocked { feature_id: 1, .. })
    ));
    let reduced = harness.token(1)?;
    ensure!(reduced.reduced());
    let lease = core
        .acquire(&reduced, || Cleanup::Confirmed)?
        .start(|| Ok(()))?;
    ensure!(harness.running() == [1]);
    core.release(lease, Cleanup::Confirmed);

    // Authorized, then the detector goes quiet: no report, no proof, no start.
    harness.leave_safe_mode()?;
    let token = harness.token(158)?;
    harness.advance(STALE_AFTER + Duration::from_millis(1))?;
    harness.drain();
    ensure!(matches!(
        refused(&token),
        Some(DispatchError::SafeModeBlocked { .. })
    ));
    let events = harness.drain_wire()?;
    ensure!(
        events
            .first()
            .and_then(|event| event.pointer("/payload/trigger"))
            == Some(&json!("detection-stale")),
        "{events:?}"
    );
    // A fresh token works again once Safe Mode has released: nothing is latched.
    harness.leave_safe_mode()?;
    core.acquire(&harness.token(158)?, || Cleanup::Confirmed)?
        .start(|| Ok(()))?;
    ensure!(harness.running() == [158]);
    ensure!(count(&harness.cancelled) == 0);
    Ok(())
}

#[test]
fn core_002_consent_changes_only_through_the_settings_change() -> anyhow::Result<()> {
    let fixture: Value = serde_json::from_str(IPC_FIXTURE)?;
    let at = |pointer: &str| {
        fixture
            .pointer(pointer)
            .cloned()
            .with_context(|| format!("no value at {pointer}"))
    };
    let harness = Harness::new()?;
    let core = &harness.core;

    let granted = core.update_setting(at("/update_setting/consent/request/change")?)?;
    ensure!(serde_json::to_value(&granted)? == at("/update_setting/consent/response")?);
    // Repeating it is a no-op, and so is revoking what was never granted.
    ensure!(core.update_setting(at("/update_setting/consent/request/change")?)? == granted);
    let never =
        json!({ "kind": "permission-consent", "permission": "microphone", "granted": false });
    ensure!(core.update_setting(never)? == granted);
    let mut events = harness.drain_wire()?;
    events.retain(|event| event.get("name") == Some(&json!("permission:status-changed")));
    ensure!(events.len() == 1, "one change, one event: {events:?}");
    ensure!(
        events.first().and_then(|event| event.get("payload"))
            == Some(&json!({
                "eventVersion": 1, "sequence": 1, "permission": "camera", "state": "granted",
                "activeFeatureIds": [], "sourceFeatureId": null,
            }))
    );

    let revoke = json!({ "kind": "permission-consent", "permission": "camera", "granted": false });
    let revoked = core.update_setting(revoke)?;
    ensure!(revoked.granted_permissions.is_empty() && revoked.settings_revision == 2);

    // The island window has no way to give itself consent: `request_permission` only
    // reports, and its capability does not carry `update_setting` (D-040).
    let island: Value = serde_json::from_str(include_str!("../../../capabilities/island.json"))?;
    let settings: Value =
        serde_json::from_str(include_str!("../../../capabilities/settings.json"))?;
    let allows = |capability: &Value, permission: &str| {
        capability
            .pointer("/permissions")
            .and_then(Value::as_array)
            .is_some_and(|list| list.contains(&json!(permission)))
    };
    ensure!(!allows(&island, "allow-update-setting"));
    ensure!(allows(&settings, "allow-update-setting"));
    ensure!(island.pointer("/windows") == Some(&json!(["island"])));
    ensure!(settings.pointer("/windows") == Some(&json!(["settings"])));
    // Both windows can hear the two policy events.
    for capability in [&island, &settings] {
        ensure!(allows(capability, "core:event:allow-listen"));
    }
    Ok(())
}

#[test]
fn safe_mode_policy_hard_off_stops_everything_but_passive_features() -> anyhow::Result<()> {
    let harness = Harness::new()?;
    let core = &harness.core;
    // The whole registry is switched on and consented, so every policy class is exercised.
    for feature in core.registry.features() {
        harness.prepare(feature.id)?;
    }
    harness.leave_safe_mode()?;
    // One running capability per policy: hard_off (cursor jail 113, instant replay 144),
    // pause (camera gesture 158, port tool 69), restricted (equalizer 4), passive (media 1).
    let stopped_by_policy = [113, 144, 158, 69, 4];
    let mut counters = Vec::new();
    for feature_id in stopped_by_policy {
        counters.push(harness.start(feature_id)?.1);
    }
    let (_, passive) = harness.start(1)?;
    ensure!(harness.running() == [113, 144, 158, 69, 4, 1]);
    harness.drain();

    harness.report(Observation::Detected(TRIGGER.to_owned()))?;

    // Every held-off capability was cancelled exactly once; the passive one keeps running.
    for counter in &counters {
        ensure!(count(counter) == 1);
    }
    ensure!(count(&passive) == 0);
    ensure!(harness.running() == [1]);
    ensure!(harness.safe_mode_active());

    let events = harness.drain();
    // The capabilities had stopped before the UI heard about any of it.
    ensure!(
        events
            .iter()
            .all(|(_, cancelled)| *cancelled == stopped_by_policy.len())
    );
    let events: Vec<Value> = events
        .iter()
        .map(|(envelope, _)| wire(envelope))
        .collect::<anyhow::Result<_>>()?;
    let held_off: Vec<u16> = core
        .registry
        .features()
        .iter()
        .filter(|feature| feature.safe_mode_policy != SafeModePolicy::AllowOrReduced)
        .map(|feature| feature.id)
        .collect();
    ensure!(held_off.len() == 233);
    let first = events.first().context("safe-mode:changed is first")?;
    ensure!(first.get("name") == Some(&json!("safe-mode:changed")));
    ensure!(first.pointer("/payload/mode") == Some(&json!("active")));
    ensure!(first.pointer("/payload/trigger") == Some(&json!("process")));
    ensure!(first.pointer("/payload/processName") == Some(&json!(TRIGGER)));
    ensure!(first.pointer("/payload/disabledFeatureIds") == Some(&json!(held_off)));
    // Then every sensor indicator of the stopped features goes off.
    let indicators = events.get(1..).context("indicator events follow")?;
    ensure!(!indicators.is_empty());
    for event in indicators {
        ensure!(event.get("name") == Some(&json!("permission:status-changed")));
        ensure!(event.pointer("/payload/activeFeatureIds") == Some(&json!([])));
        ensure!(event.pointer("/payload/state") == Some(&json!("granted")));
    }
    let off = |permission: &str| {
        indicators
            .iter()
            .any(|event| event.pointer("/payload/permission") == Some(&json!(permission)))
    };
    ensure!(off("camera") && off("screen_capture_or_display_sampling"));

    // The dispatcher is closed for all 233 held-off features and open (reduced) for the
    // seven passive ones. Nothing can be started either.
    for feature in core.registry.features() {
        let refusal = core.dispatch(request(feature.id)).err();
        let passes = matches!(refusal, Some(DispatchError::ServiceUnavailable { .. }));
        let blocked = matches!(refusal, Some(DispatchError::SafeModeBlocked { .. }));
        if feature.safe_mode_policy == SafeModePolicy::AllowOrReduced {
            ensure!(passes, "{}: {refusal:?}", feature.id);
            ensure!(harness.token(feature.id)?.reduced());
        } else {
            ensure!(blocked, "{}: {refusal:?}", feature.id);
            ensure!(harness.token(feature.id).is_err());
        }
    }

    // The same report again changes nothing: no event, no second cancel.
    harness.report(Observation::Detected(TRIGGER.to_owned()))?;
    ensure!(harness.drain().is_empty());
    ensure!(count(&harness.cancelled) == stopped_by_policy.len());
    Ok(())
}

#[test]
fn safe_mode_restore_is_gradual_and_replays_nothing() -> anyhow::Result<()> {
    let harness = Harness::new()?;
    let core = &harness.core;
    for feature_id in [113, 158] {
        harness.prepare(feature_id)?;
    }
    harness.leave_safe_mode()?;
    let (_, cursor) = harness.start(113)?;
    let (_, camera) = harness.start(158)?;
    let (_, media) = harness.start(1)?;
    let before = core.settings_snapshot();

    harness.report(Observation::Detected(TRIGGER.to_owned()))?;
    // Requests made during the game are refused. Nothing is queued for later.
    for feature_id in [113, 158] {
        ensure!(matches!(
            core.dispatch(request(feature_id)),
            Err(DispatchError::SafeModeBlocked { .. })
        ));
    }
    harness.drain();

    // The game closes. Nothing happens until the process list has been clear for the whole
    // stability window.
    harness.report(Observation::Clear)?;
    harness.report(Observation::Clear)?;
    harness.report(Observation::Clear)?;
    ensure!(harness.phase() == SafeModePhase::Active && harness.drain().is_empty());

    // Step one: cleanup. Announced, but the dispatcher stays closed.
    harness.report(Observation::Clear)?;
    ensure!(harness.phase() == SafeModePhase::Restoring && harness.safe_mode_active());
    ensure!(matches!(
        core.dispatch(request(113)),
        Err(DispatchError::SafeModeBlocked { .. })
    ));
    ensure!(harness.token(158).is_err());
    let step: Vec<Value> = harness.drain_wire()?;
    ensure!(step.len() == 1);
    ensure!(
        step.first()
            .and_then(|event| event.pointer("/payload/mode"))
            == Some(&json!("restoring"))
    );

    // Step two, one report later: open.
    harness.report(Observation::Clear)?;
    ensure!(harness.phase() == SafeModePhase::Inactive && !harness.safe_mode_active());
    let step = harness.drain_wire()?;
    ensure!(step.len() == 1);
    let opened = step.first().context("one event")?;
    ensure!(opened.pointer("/payload/mode") == Some(&json!("inactive")));
    ensure!(opened.pointer("/payload/trigger") == Some(&json!("cleared")));
    ensure!(opened.pointer("/payload/disabledFeatureIds") == Some(&json!([])));

    // Settings and consent are exactly what they were: Safe Mode masks, it does not edit.
    ensure!(core.settings_snapshot() == before);
    // What Safe Mode stopped stays stopped until someone asks again: no capability came
    // back by itself, no cancel ran twice, and the passive one never noticed.
    ensure!(harness.running() == [1]);
    ensure!(count(&cursor) == 1 && count(&camera) == 1 && count(&media) == 0);
    // Asking again works, through the same gate as before.
    harness.start(158)?;
    ensure!(harness.running() == [1, 158]);
    harness.drain();

    // Restore is idempotent: further clear reports are silent.
    harness.report(Observation::Clear)?;
    harness.report(Observation::Clear)?;
    ensure!(harness.drain().is_empty());

    // Re-entry during the cleanup step: closed again at once, with the full window to wait.
    harness.report(Observation::Detected(TRIGGER.to_owned()))?;
    for _ in 0..4 {
        harness.report(Observation::Clear)?;
    }
    ensure!(harness.phase() == SafeModePhase::Restoring);
    harness.report(Observation::Detected(TRIGGER.to_owned()))?;
    ensure!(harness.phase() == SafeModePhase::Active);
    harness.report(Observation::Clear)?;
    ensure!(harness.phase() == SafeModePhase::Active);
    ensure!(
        count(&camera) == 1,
        "the second camera start has its own callback"
    );
    ensure!(harness.running() == [1]);
    Ok(())
}

#[test]
fn safe_004_revoking_consent_stops_the_session_and_the_indicator() -> anyhow::Result<()> {
    let harness = Harness::new()?;
    let core = &harness.core;
    harness.prepare(158)?;
    harness.leave_safe_mode()?;
    harness.drain();

    let (_, session) = harness.start(158)?;
    let started = harness.drain_wire()?;
    ensure!(
        started
            == [
                json!({ "name": "permission:status-changed", "payload": {
                    "eventVersion": 1, "sequence": 7, "permission": "camera", "state": "granted",
                    "activeFeatureIds": [158], "sourceFeatureId": 158,
                }}),
                json!({ "name": "permission:status-changed", "payload": {
                    "eventVersion": 1, "sequence": 8, "permission": "local_model_runtime",
                    "state": "granted", "activeFeatureIds": [158], "sourceFeatureId": 158,
                }}),
            ],
        "{started:?}"
    );

    // Revoking something the feature does not use leaves it alone.
    core.set_consent(PermissionKind::Microphone, true);
    core.set_consent(PermissionKind::Microphone, false);
    ensure!(count(&session) == 0 && harness.running() == [158]);
    harness.drain();

    // The user switches the camera off in Settings.
    core.update_setting(
        json!({ "kind": "permission-consent", "permission": "camera", "granted": false }),
    )?;
    ensure!(count(&session) == 1 && harness.running().is_empty());
    let revoked = harness.drain();
    ensure!(
        revoked.iter().all(|(_, cancelled)| *cancelled == 1),
        "the capture had stopped before the indicator event went out"
    );
    let revoked: Vec<Value> = revoked
        .iter()
        .filter_map(|(envelope, _)| serde_json::to_value(envelope).ok())
        .collect();
    let status = |permission: &str| {
        revoked
            .iter()
            .find(|event| event.get("permission") == Some(&json!(permission)))
    };
    let camera = status("camera").context("camera status")?;
    ensure!(camera.get("state") == Some(&json!("pending")));
    ensure!(camera.get("activeFeatureIds") == Some(&json!([])));
    let model = status("local_model_runtime").context("model status")?;
    ensure!(model.get("state") == Some(&json!("granted")));
    ensure!(model.get("activeFeatureIds") == Some(&json!([])));
    ensure!(revoked.len() == 2);

    // No hidden reacquisition: the gate is closed, and granting again restarts nothing.
    ensure!(matches!(
        core.dispatch(request(158)),
        Err(DispatchError::PermissionRequired {
            permission: PermissionKind::Camera,
            ..
        })
    ));
    ensure!(harness.token(158).is_err());
    core.set_consent(PermissionKind::Camera, true);
    ensure!(harness.running().is_empty() && count(&session) == 1);
    let regranted = harness.drain_wire()?;
    ensure!(regranted.len() == 1);
    ensure!(
        regranted
            .first()
            .and_then(|event| event.pointer("/payload/activeFeatureIds"))
            == Some(&json!([]))
    );
    Ok(())
}

#[test]
fn safe_004_every_sensor_kind_stops_on_an_os_revoke() -> anyhow::Result<()> {
    for permission in [
        PermissionKind::Camera,
        PermissionKind::Microphone,
        PermissionKind::ScreenCaptureOrDisplaySampling,
    ] {
        let harness = Harness::new()?;
        let feature_id = harness.first_with(permission)?;
        harness.prepare(feature_id)?;
        harness.leave_safe_mode()?;
        let (lease, session) = harness.start(feature_id)?;
        harness.drain();

        // The path a platform adapter takes when Windows withdraws access.
        ensure!(harness.core.set_consent(permission, false));
        ensure!(count(&session) == 1, "{permission:?}");
        ensure!(harness.running().is_empty());
        let events = harness.drain_wire()?;
        let name = serde_json::to_value(permission)?;
        let own = events
            .iter()
            .find(|event| event.pointer("/payload/permission") == Some(&name))
            .with_context(|| format!("{permission:?} status"))?;
        ensure!(own.pointer("/payload/state") == Some(&json!("pending")));
        ensure!(own.pointer("/payload/activeFeatureIds") == Some(&json!([])));

        // The service noticing afterwards and releasing its lease is harmless.
        harness.core.release(lease, Cleanup::Confirmed);
        ensure!(count(&session) == 1 && harness.drain().is_empty());
    }
    Ok(())
}

#[test]
fn safe_004_switching_off_releasing_and_shutdown_end_sessions() -> anyhow::Result<()> {
    let harness = Harness::new()?;
    let core = &harness.core;
    for feature_id in [158, 144] {
        harness.prepare(feature_id)?;
    }
    harness.leave_safe_mode()?;

    // The user disables the feature: its session stops, the other one does not.
    let (_, camera) = harness.start(158)?;
    let (replay_lease, replay) = harness.start(144)?;
    harness.drain();
    harness.enable(158, false)?;
    ensure!(count(&camera) == 1 && count(&replay) == 0);
    ensure!(harness.running() == [144]);
    let events = harness.drain_wire()?;
    ensure!(events.iter().all(|event| {
        event.pointer("/payload/activeFeatureIds") == Some(&json!([]))
            && event.pointer("/payload/state") == Some(&json!("granted"))
    }));
    ensure!(events.len() == 2, "camera and local model: {events:?}");

    // The service ends its own session: indicator off, callback not called.
    core.release(replay_lease, Cleanup::Confirmed);
    ensure!(count(&replay) == 0 && harness.running().is_empty());
    let events = harness.drain_wire()?;
    ensure!(
        events.iter().any(|event| {
            event.pointer("/payload/permission")
                == Some(&json!("screen_capture_or_display_sampling"))
                && event.pointer("/payload/sourceFeatureId") == Some(&json!(144))
                && event.pointer("/payload/activeFeatureIds") == Some(&json!([]))
        }),
        "{events:?}"
    );

    // Revoking the engine's own consent stops detection, so Safe Mode closes at once,
    // although the last report said the process list was clear.
    let (_, replay) = harness.start(144)?;
    harness.drain();
    core.set_consent(PermissionKind::WindowsSystemControl, false);
    ensure!(harness.safe_mode_active() && count(&replay) == 1);
    let events = harness.drain_wire()?;
    ensure!(events.iter().any(|event| {
        event.pointer("/payload/trigger") == Some(&json!("detector-unavailable"))
    }));
    // A scan that was still running when consent went away must not reopen anything, and
    // neither can any later report: without consent a report counts as "unavailable".
    core.observe(core.now(), Observation::Clear);
    for _ in 0..8 {
        harness.report(Observation::Clear)?;
    }
    ensure!(harness.phase() == SafeModePhase::Active);
    ensure!(harness.drain().is_empty());

    // Shutdown stops whatever is left, passive capabilities included.
    let (_, media) = harness.start(1)?;
    core.shutdown();
    ensure!(count(&media) == 1 && harness.running().is_empty());
    Ok(())
}

const ROUNDS: usize = 200;
const TOGGLED: [PermissionKind; 3] = [
    PermissionKind::Microphone,
    PermissionKind::Network,
    PermissionKind::LocalFilesOrStorage,
];

/// Five threads change policy state at once: three toggle a permission each, one toggles
/// the camera while starting captures under it, one plays a flapping detector. Fails
/// instead of hanging when any of them deadlocks.
fn race(harness: &Harness) -> anyhow::Result<()> {
    let (done, wait) = mpsc::channel();
    let mut workers = Vec::new();
    for permission in TOGGLED {
        let (core, done) = (Arc::clone(&harness.core), done.clone());
        workers.push(thread::spawn(move || {
            for round in 0..ROUNDS {
                core.set_consent(permission, round % 2 == 0);
            }
            let _ = done.send(());
        }));
    }
    let (core, finished) = (Arc::clone(&harness.core), done.clone());
    workers.push(thread::spawn(move || {
        for round in 0..ROUNDS {
            core.set_consent(PermissionKind::Camera, round % 2 == 0);
            let token = {
                let runtime = core.runtime();
                authorize(
                    &core.registry,
                    &runtime.enabled,
                    &runtime.policy,
                    request(158),
                )
            };
            if let Ok(token) = token {
                if let Ok(permit) = core.acquire(&token, || Cleanup::Confirmed) {
                    let _ = permit.start(|| Ok(()));
                }
            }
        }
        let _ = finished.send(());
    }));
    let (core, clock) = (Arc::clone(&harness.core), Arc::clone(&harness.clock));
    workers.push(thread::spawn(move || {
        for round in 0..ROUNDS {
            clock.fetch_add(2_000, Ordering::Relaxed);
            let observation = if round % 8 == 0 {
                Observation::Detected(TRIGGER.to_owned())
            } else {
                Observation::Clear
            };
            core.observe(core.now(), observation);
        }
        let _ = done.send(());
    }));
    for _ in 0..workers.len() {
        wait.recv_timeout(Duration::from_secs(60))
            .context("a worker deadlocked")?;
    }
    for worker in workers {
        ensure!(worker.join().is_ok());
    }
    Ok(())
}

#[test]
fn core_001_events_follow_the_state_order_under_concurrency() -> anyhow::Result<()> {
    let harness = Harness::new()?;
    harness.prepare(158)?;
    harness.leave_safe_mode()?;
    harness.drain();
    // A subscriber that calls back into the core while an event is being delivered.
    let weak = Arc::downgrade(&harness.core);
    harness.core.subscribe(move |_| {
        if let Some(core) = weak.upgrade() {
            let _ = core.settings_snapshot();
            let _ = core.dispatch(request(1));
        }
    });
    race(&harness)?;
    let events = harness.drain();
    // One total order without gaps, although five threads published.
    let first = events.first().map_or(0, |(envelope, _)| envelope.sequence);
    for ((envelope, _), expected) in events.iter().zip(first..) {
        ensure!(envelope.sequence == expected);
    }
    // Per permission, the consent events alternate exactly as the state did, and the last
    // event is the state the core ended in.
    let granted_now = harness.core.settings_snapshot().granted_permissions;
    for permission in TOGGLED {
        let states: Vec<PermissionState> = events
            .iter()
            .filter_map(|(envelope, _)| match &envelope.event {
                AppEvent::PermissionStatusChanged(status) if status.permission == permission => {
                    Some(status.state)
                }
                _ => None,
            })
            .collect();
        ensure!(states.len() == ROUNDS, "{permission:?}: {}", states.len());
        for (round, state) in states.iter().enumerate() {
            let granted = round % 2 == 0;
            ensure!((*state == PermissionState::Granted) == granted);
        }
        ensure!(!granted_now.contains(&permission));
    }
    // Safe Mode events never repeat a state, and the last one is the current state.
    let modes: Vec<&SafeModeChanged> = events
        .iter()
        .filter_map(|(envelope, _)| match &envelope.event {
            AppEvent::SafeModeChanged(change) => Some(change),
            AppEvent::PermissionStatusChanged(_) => None,
        })
        .collect();
    ensure!(modes.windows(2).all(|pair| match pair {
        [earlier, later] => (earlier.mode, earlier.trigger) != (later.mode, later.trigger),
        _ => true,
    }));
    ensure!(modes.last().map(|change| change.mode) == Some(harness.phase()));
    // The camera ended revoked: whatever the interleaving was, no capture is still running.
    ensure!(!granted_now.contains(&PermissionKind::Camera));
    ensure!(harness.running().is_empty());
    Ok(())
}

/// The scenario of the shared wire fixture, read by `tests/safe-mode/event-contract.test.ts`
/// as well. One sample per event shape and per value of every enum on the wire.
#[test]
fn core_001_event_payloads_match_the_shared_fixture() -> anyhow::Result<()> {
    let harness = Harness::new()?;
    let core = &harness.core;
    let _ = core.dispatch(request(1));
    core.set_consent(PermissionKind::WindowsSystemControl, true);
    harness.prepare(158)?;
    for _ in 0..5 {
        harness.report(Observation::Clear)?;
    }
    let (_, session) = harness.start(158)?;
    harness.report(Observation::Detected(TRIGGER.to_owned()))?;
    ensure!(count(&session) == 1);
    for _ in 0..5 {
        harness.report(Observation::Clear)?;
    }
    harness.advance(STALE_AFTER + POLL_INTERVAL)?;
    let _ = core.dispatch(request(1));
    core.set_consent(PermissionKind::Camera, false);

    let events = json!(harness.drain_wire()?);
    let fixture: Value = serde_json::from_str(EVENT_FIXTURE)?;
    ensure!(
        Some(&events) == fixture.get("events"),
        "fixture is out of date; the core now emits:\n{}",
        serde_json::to_string_pretty(&events)?
    );
    Ok(())
}
