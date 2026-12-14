//! O-18 / D-071: the cleanup outcome contract of the core. A cancel callback that returns
//! has not proven a stop; only `Cleanup::Confirmed` ends a lease.
//!
//! Manual clock, simulated detector reports and fake capabilities whose callback reports
//! what the test scripts. Threads are ordered with channels, never with sleeps.

use std::collections::VecDeque;

use super::*;
use crate::policy::leases::ABANDON_AFTER;

pub(super) const WAIT: Duration = Duration::from_secs(5);
/// AI Posture Coach: `hard_off`, declares `camera` and `local_model_runtime`.
pub(super) const CAMERA_FEATURE: u16 = 158;
/// A second feature Safe Mode holds off, with other permissions.
pub(super) const OTHER_FEATURE: u16 = 144;
/// A passive feature: enabled by default and allowed, reduced, in Safe Mode.
const PASSIVE_FEATURE: u16 = 1;

/// Counts when the core drops the callback that owns it.
pub(super) struct Dropped(pub(super) Arc<AtomicUsize>);

impl Drop for Dropped {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

/// A fake capability. Its cancel callback reports the scripted outcomes in order and
/// repeats the last one.
struct Fake {
    lease: LeaseId,
    script: Arc<Mutex<VecDeque<Cleanup>>>,
    /// How often the core called the callback.
    asked: Arc<AtomicUsize>,
    /// Whether the core has dropped the callback: it can never be asked again.
    dropped: Arc<AtomicUsize>,
}

impl Fake {
    fn start(h: &Harness, feature_id: u16, script: &[Cleanup]) -> anyhow::Result<Self> {
        let script = Arc::new(Mutex::new(script.iter().copied().collect::<VecDeque<_>>()));
        let asked = Arc::new(AtomicUsize::new(0));
        let dropped = Arc::new(AtomicUsize::new(0));
        let (outcomes, calls, guard) = (
            Arc::clone(&script),
            Arc::clone(&asked),
            Dropped(Arc::clone(&dropped)),
        );
        let lease = h
            .core
            .acquire(&h.token(feature_id)?, move || {
                let _owned = &guard;
                calls.fetch_add(1, Ordering::SeqCst);
                let mut outcomes = outcomes.lock().unwrap_or_else(PoisonError::into_inner);
                let next = if outcomes.len() > 1 {
                    outcomes.pop_front()
                } else {
                    outcomes.front().copied()
                };
                next.unwrap_or(Cleanup::Failed)
            })?
            .start(|| Ok(()))?;
        Ok(Self {
            lease,
            script,
            asked,
            dropped,
        })
    }

    /// From now on the callback reports `outcome`.
    fn say(&self, outcome: Cleanup) {
        *self.script.lock().unwrap_or_else(PoisonError::into_inner) = VecDeque::from([outcome]);
    }
}

/// A harness where the camera feature and a second feature pass every gate.
pub(super) fn ready() -> anyhow::Result<Harness> {
    let h = Harness::new()?;
    h.prepare(CAMERA_FEATURE)?;
    h.prepare(OTHER_FEATURE)?;
    h.leave_safe_mode()?;
    h.drain();
    Ok(h)
}

/// `activeFeatureIds` of every delivered indicator event of `permission`, in order.
pub(super) fn indicator(seen: &[Seen], permission: PermissionKind) -> Vec<Vec<u16>> {
    seen.iter()
        .filter_map(|(envelope, _)| match &envelope.event {
            AppEvent::PermissionStatusChanged(change) if change.permission == permission => {
                // owned copy for the comparison
                Some(change.active_feature_ids.clone())
            }
            _ => None,
        })
        .collect()
}

/// One tick of each production worker: the watchdog, then the cleanup retry worker, which
/// asks every pending cleanup again (D-071, D-076).
pub(super) fn tick(h: &Harness) {
    h.core.expire_detection();
    h.core.retry_cleanup();
}

fn refused_as_unavailable<T>(result: &Result<T, DispatchError>) -> bool {
    matches!(result, Err(DispatchError::ServiceUnavailable { .. }))
}

/// Whether a new capability of `feature_id` is refused by the lifecycle gate.
pub(super) fn gate_closed(h: &Harness, feature_id: u16) -> anyhow::Result<bool> {
    let token = h.token(feature_id)?;
    Ok(refused_as_unavailable(
        &h.core.acquire(&token, || Cleanup::Confirmed),
    ))
}

/// Brief items 1, 2 and 13: `Confirmed` is the only outcome that completes a shutdown. A
/// pending, failed or abandoned cleanup leaves the feature listed as active and shutdown
/// incomplete, however often shutdown is called.
#[test]
fn o18_only_a_confirmed_cleanup_completes_a_shutdown() -> anyhow::Result<()> {
    for says in [
        Cleanup::Confirmed,
        Cleanup::Pending,
        Cleanup::Failed,
        Cleanup::Abandoned,
    ] {
        let h = ready()?;
        let fake = Fake::start(&h, CAMERA_FEATURE, &[says])?;
        let complete = h.core.shutdown();
        let listed = h.core.unsettled();
        if says == Cleanup::Confirmed {
            ensure!(complete && listed.is_empty() && h.running().is_empty());
        } else {
            ensure!(!complete, "{says:?}: shutdown said complete");
            ensure!(listed == [(CAMERA_FEATURE, says)], "{says:?}: {listed:?}");
            ensure!(h.running() == [CAMERA_FEATURE], "{says:?}: not listed");
        }
        ensure!(count(&fake.asked) == 1);
        // Idempotent and still honest; shutdown itself never asks again.
        ensure!(h.core.shutdown() == complete && count(&fake.asked) == 1);
    }
    Ok(())
}

/// Brief items 3, 8 and 9: while a cleanup is pending the lifecycle gate stays closed for
/// every feature, the indicator events of the stop keep the feature listed, and clear
/// detector reports cannot move Safe Mode toward release. Item 4: once a later tick confirms
/// it, the feature is announced inactive, the gate opens and Safe Mode can restore.
#[test]
fn o18_a_pending_cleanup_holds_the_gate_the_indicator_and_safe_mode() -> anyhow::Result<()> {
    let h = ready()?;
    let fake = Fake::start(&h, CAMERA_FEATURE, &[Cleanup::Pending])?;
    h.drain();

    // Safe Mode begins; the capability's stop cannot be confirmed.
    h.report(Observation::Detected(TRIGGER.to_owned()))?;
    ensure!(h.phase() == SafeModePhase::Active && count(&fake.asked) == 1);
    ensure!(h.core.unsettled() == [(CAMERA_FEATURE, Cleanup::Pending)]);
    let stop = h.drain();
    ensure!(
        stop.iter()
            .any(|(envelope, _)| matches!(envelope.event, AppEvent::SafeModeChanged(_))),
        "the Safe Mode event is not held back by a pending cleanup"
    );
    let camera = indicator(&stop, PermissionKind::Camera);
    ensure!(
        camera == [vec![CAMERA_FEATURE]],
        "the stop was announced as done: {camera:?}"
    );

    // The trigger is gone, but the old resource is not confirmed stopped.
    for _ in 0..8 {
        h.report(Observation::Clear)?;
    }
    ensure!(h.phase() == SafeModePhase::Active);
    ensure!(gate_closed(&h, PASSIVE_FEATURE)?);
    ensure!(refused_as_unavailable(
        &h.core.dispatch(request(PASSIVE_FEATURE))
    ));
    ensure!(indicator(&h.drain(), PermissionKind::Camera).is_empty());

    // A later tick asks again, and now the stop is read back.
    fake.say(Cleanup::Confirmed);
    tick(&h);
    ensure!(h.core.unsettled().is_empty() && h.running().is_empty());
    ensure!(count(&fake.asked) == 2 && count(&fake.dropped) == 1);
    let settled = h.drain();
    ensure!(indicator(&settled, PermissionKind::Camera) == [Vec::<u16>::new()]);
    ensure!(indicator(&settled, PermissionKind::LocalModelRuntime) == [Vec::<u16>::new()]);

    h.leave_safe_mode()?;
    ensure!(!gate_closed(&h, PASSIVE_FEATURE)?);
    Ok(())
}

/// Brief items 5 and 6: a confirmation settles a lease once. More ticks, and late or
/// repeated reports about that lease, call nothing, publish nothing and cannot reach a newer
/// lease of the same feature.
#[test]
fn o18_a_late_or_repeated_report_settles_nothing_twice_and_no_newer_lease() -> anyhow::Result<()> {
    const EVERY: [Cleanup; 4] = [
        Cleanup::Confirmed,
        Cleanup::Pending,
        Cleanup::Failed,
        Cleanup::Abandoned,
    ];
    let h = ready()?;
    let old = Fake::start(&h, CAMERA_FEATURE, &[Cleanup::Pending])?;
    // Switched off and on again: consent and Safe Mode stay as they are.
    h.enable(CAMERA_FEATURE, false)?;
    h.enable(CAMERA_FEATURE, true)?;
    ensure!(h.core.unsettled() == [(CAMERA_FEATURE, Cleanup::Pending)]);
    ensure!(gate_closed(&h, CAMERA_FEATURE)? && gate_closed(&h, OTHER_FEATURE)?);
    h.drain();

    old.say(Cleanup::Confirmed);
    tick(&h);
    ensure!(indicator(&h.drain(), PermissionKind::Camera) == [Vec::<u16>::new()]);

    tick(&h);
    for outcome in EVERY {
        h.core.release(old.lease, outcome);
    }
    ensure!(count(&old.asked) == 2 && count(&old.dropped) == 1);
    ensure!(h.drain().is_empty() && h.core.unsettled().is_empty());

    let new = Fake::start(&h, CAMERA_FEATURE, &[Cleanup::Confirmed])?;
    h.drain();
    for outcome in EVERY {
        h.core.release(old.lease, outcome);
    }
    ensure!(h.running() == [CAMERA_FEATURE] && h.core.unsettled().is_empty());
    ensure!(count(&new.asked) == 0 && h.drain().is_empty());
    h.core.release(new.lease, Cleanup::Confirmed);
    ensure!(h.running().is_empty() && h.core.shutdown());
    Ok(())
}

/// Brief item 13 and the timeout rule: a cleanup that stays pending is asked again on each
/// tick, and past the deadline it is abandoned, which is not confirmed. Abandoned is
/// terminal for the core: it stops asking, keeps the feature listed and blocked, and lets
/// other features run. A pending report cannot revive it; only the owner's own confirmation
/// clears it. Detector reports stay fresh the whole time, so the pending cleanup does not
/// close Safe Mode by itself.
#[test]
fn o18_a_cleanup_that_never_confirms_is_abandoned_not_confirmed() -> anyhow::Result<()> {
    let h = ready()?;
    let fake = Fake::start(&h, CAMERA_FEATURE, &[Cleanup::Pending])?;
    h.enable(CAMERA_FEATURE, false)?;
    h.enable(CAMERA_FEATURE, true)?;
    let stopped_at = h.core.now();

    for _ in 0..3 {
        h.report(Observation::Clear)?;
        tick(&h);
    }
    ensure!(h.core.unsettled() == [(CAMERA_FEATURE, Cleanup::Pending)]);
    ensure!(count(&fake.asked) == 4 && count(&fake.dropped) == 0);

    while h.core.now().saturating_sub(stopped_at) < ABANDON_AFTER {
        h.report(Observation::Clear)?;
    }
    ensure!(
        h.phase() == SafeModePhase::Inactive,
        "a pending cleanup made the detector look stale"
    );
    tick(&h);
    ensure!(h.core.unsettled() == [(CAMERA_FEATURE, Cleanup::Abandoned)]);
    ensure!(
        count(&fake.asked) == 5,
        "asked one last time, then given up"
    );
    ensure!(count(&fake.dropped) == 1);
    let camera = indicator(&h.drain(), PermissionKind::Camera);
    ensure!(
        camera.iter().all(|active| active == &[CAMERA_FEATURE]),
        "abandoned was announced as stopped: {camera:?}"
    );

    tick(&h);
    ensure!(count(&fake.asked) == 5 && h.running() == [CAMERA_FEATURE]);
    ensure!(gate_closed(&h, CAMERA_FEATURE)? && !gate_closed(&h, OTHER_FEATURE)?);
    ensure!(refused_as_unavailable(
        &h.core.dispatch(request(CAMERA_FEATURE))
    ));

    h.core.release(fake.lease, Cleanup::Pending);
    ensure!(h.core.unsettled() == [(CAMERA_FEATURE, Cleanup::Abandoned)]);
    h.core.release(fake.lease, Cleanup::Confirmed);
    ensure!(h.core.unsettled().is_empty() && h.running().is_empty());
    ensure!(!gate_closed(&h, CAMERA_FEATURE)? && h.core.shutdown());
    Ok(())
}

/// Brief item 13: a failed cleanup is terminal at once, whoever reports it. It is never
/// asked again, never announced as stopped, and shutdown stays incomplete.
#[test]
fn o18_a_failed_cleanup_is_terminal_and_never_confirmed() -> anyhow::Result<()> {
    for by_owner in [false, true] {
        let h = ready()?;
        let fake = Fake::start(&h, CAMERA_FEATURE, &[Cleanup::Failed])?;
        h.drain();
        if by_owner {
            h.core.release(fake.lease, Cleanup::Failed);
        } else {
            h.core.set_consent(PermissionKind::Camera, false);
        }
        let asked = usize::from(!by_owner);
        ensure!(h.core.unsettled() == [(CAMERA_FEATURE, Cleanup::Failed)]);
        ensure!(count(&fake.asked) == asked && count(&fake.dropped) == 1);
        tick(&h);
        ensure!(count(&fake.asked) == asked, "owner {by_owner}: asked again");
        let camera = indicator(&h.drain(), PermissionKind::Camera);
        ensure!(
            !camera.is_empty() && camera.iter().all(|active| active == &[CAMERA_FEATURE]),
            "owner {by_owner}: {camera:?}"
        );
        ensure!(!gate_closed(&h, OTHER_FEATURE)?);
        ensure!(!h.core.shutdown() && h.running() == [CAMERA_FEATURE]);
    }
    Ok(())
}

/// Brief item 12: the owner's report and the cancel callback of a policy stop feed one
/// rule. A pending cleanup looks the same to the core either way, and settles the same way.
#[test]
fn o18_an_owner_report_and_a_policy_stop_settle_the_same_way() -> anyhow::Result<()> {
    let mut views = Vec::new();
    for by_owner in [false, true] {
        let h = ready()?;
        let fake = Fake::start(&h, CAMERA_FEATURE, &[Cleanup::Pending])?;
        h.drain();
        if by_owner {
            h.core.release(fake.lease, Cleanup::Pending);
        } else {
            h.enable(CAMERA_FEATURE, false)?;
            h.enable(CAMERA_FEATURE, true)?;
        }
        let pending = (
            h.core.unsettled(),
            h.running(),
            gate_closed(&h, CAMERA_FEATURE)?,
            gate_closed(&h, OTHER_FEATURE)?,
            indicator(&h.drain(), PermissionKind::Camera),
        );
        fake.say(Cleanup::Confirmed);
        tick(&h);
        // Read before the gate probes below, which publish events of their own.
        let announced = indicator(&h.drain(), PermissionKind::Camera);
        let settled = (
            h.core.unsettled(),
            h.running(),
            gate_closed(&h, CAMERA_FEATURE)?,
            gate_closed(&h, OTHER_FEATURE)?,
            announced,
        );
        ensure!(count(&fake.dropped) == 1);
        // The owner had stopped the resource itself; policy asked the callback to.
        ensure!(count(&fake.asked) == if by_owner { 1 } else { 2 });
        ensure!(h.core.shutdown());
        views.push((pending, settled));
    }
    let expected = (
        (
            vec![(CAMERA_FEATURE, Cleanup::Pending)],
            vec![CAMERA_FEATURE],
            true,
            true,
            vec![vec![CAMERA_FEATURE]],
        ),
        (
            Vec::new(),
            Vec::new(),
            false,
            false,
            vec![Vec::<u16>::new()],
        ),
    );
    ensure!(
        views == [expected.clone(), expected],
        "policy, then owner: {views:?}"
    );
    Ok(())
}

/// A capability whose first stop is pending and whose later asks wait for the test.
pub(super) struct Gated {
    pub(super) lease: LeaseId,
    pub(super) asked: Arc<AtomicUsize>,
    /// Signalled when an ask after the first has begun.
    pub(super) in_retry: mpsc::Receiver<()>,
    /// What that ask reports.
    pub(super) answer: mpsc::Sender<Cleanup>,
    /// Whether the core has dropped the callback.
    pub(super) dropped: Arc<AtomicUsize>,
}

pub(super) fn start_gated(h: &Harness) -> anyhow::Result<Gated> {
    let asked = Arc::new(AtomicUsize::new(0));
    let dropped = Arc::new(AtomicUsize::new(0));
    let (calls, guard) = (Arc::clone(&asked), Dropped(Arc::clone(&dropped)));
    let (entered, in_retry) = mpsc::channel();
    let (answer, answers) = mpsc::channel();
    let lease = h
        .core
        .acquire(&h.token(CAMERA_FEATURE)?, move || {
            let _owned = &guard;
            if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                return Cleanup::Pending;
            }
            let _ = entered.send(());
            answers.recv_timeout(WAIT).unwrap_or(Cleanup::Pending)
        })?
        .start(|| Ok(()))?;
    Ok(Gated {
        lease,
        asked,
        in_retry,
        answer,
        dropped,
    })
}

/// Brief item 7: while a retry runs on the retry worker, another tick, a repeated
/// revoke, a second revoke, an owner report and a shutdown all return without waiting for
/// it and without asking the callback a second time. Whoever confirms first settles the
/// lease, and it is announced inactive exactly once.
#[test]
fn o18_a_revoke_and_a_shutdown_during_a_retry_neither_wait_nor_settle_twice() -> anyhow::Result<()>
{
    for owner_first in [false, true] {
        let h = ready()?;
        let gated = start_gated(&h)?;
        h.core.set_consent(PermissionKind::Camera, false);
        ensure!(h.core.unsettled() == [(CAMERA_FEATURE, Cleanup::Pending)]);
        h.drain();

        let core = Arc::clone(&h.core);
        let retry = thread::spawn(move || core.retry_cleanup());
        gated.in_retry.recv_timeout(WAIT)?;

        tick(&h);
        ensure!(!h.core.set_consent(PermissionKind::Camera, false));
        ensure!(h.core.set_consent(PermissionKind::LocalModelRuntime, false));
        h.core.release(gated.lease, Cleanup::Pending);
        ensure!(count(&gated.asked) == 2, "the callback ran twice at once");
        ensure!(h.core.unsettled() == [(CAMERA_FEATURE, Cleanup::Pending)]);
        ensure!(!h.core.shutdown(), "shutdown ignored the retry in flight");

        if owner_first {
            h.core.release(gated.lease, Cleanup::Confirmed);
            ensure!(h.core.unsettled().is_empty());
        }
        gated.answer.send(Cleanup::Confirmed)?;
        ensure!(retry.join().is_ok());
        ensure!(h.core.unsettled().is_empty() && h.running().is_empty());
        ensure!(count(&gated.asked) == 2);
        // Late inputs cannot undo the shutdown or reopen anything.
        ensure!(h.core.shutdown());
        ensure!(!h.core.set_consent(PermissionKind::Camera, true));
        ensure!(gate_closed(&h, PASSIVE_FEATURE)?);

        let camera = indicator(&h.drain(), PermissionKind::Camera);
        let inactive = camera.iter().filter(|active| active.is_empty()).count();
        ensure!(
            inactive == 1 && camera.last().is_some_and(Vec::is_empty),
            "owner first {owner_first}: {camera:?}"
        );
    }
    Ok(())
}

/// A retry callback that calls back into the core (another tick, a shutdown) neither
/// deadlocks nor gets asked again from inside itself.
#[test]
fn o18_a_retry_that_reenters_the_core_neither_deadlocks_nor_runs_twice() -> anyhow::Result<()> {
    let h = ready()?;
    let core = Arc::clone(&h.core);
    let asked = Arc::new(AtomicUsize::new(0));
    let nested_said_complete = Arc::new(AtomicUsize::new(usize::MAX));
    let (calls, said) = (Arc::clone(&asked), Arc::clone(&nested_said_complete));
    h.core
        .acquire(&h.token(CAMERA_FEATURE)?, move || {
            if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                return Cleanup::Pending;
            }
            core.expire_detection();
            core.retry_cleanup();
            said.store(usize::from(core.shutdown()), Ordering::SeqCst);
            Cleanup::Confirmed
        })?
        .start(|| Ok(()))?;
    h.core.set_consent(PermissionKind::Camera, false);

    let (done, returned) = mpsc::channel();
    let core = Arc::clone(&h.core);
    let retry = thread::spawn(move || {
        core.retry_cleanup();
        let _ = done.send(());
    });
    returned.recv_timeout(WAIT)?;
    ensure!(retry.join().is_ok());
    ensure!(count(&asked) == 2);
    // The nested shutdown ran while its own retry was still unconfirmed.
    ensure!(count(&nested_said_complete) == 0);
    ensure!(h.core.unsettled().is_empty() && h.core.shutdown());
    Ok(())
}

/// Brief items 10 and 11: Host Exit asks a pending cleanup one last time and returns what it
/// could not confirm. It never waits for a cleanup that stays pending, and it never reports
/// an abandoned or failed one as done.
#[test]
fn o18_host_exit_asks_once_more_then_reports_what_it_abandons() -> anyhow::Result<()> {
    let cases = [
        (Cleanup::Pending, vec![(CAMERA_FEATURE, Cleanup::Abandoned)]),
        (Cleanup::Failed, vec![(CAMERA_FEATURE, Cleanup::Failed)]),
        (Cleanup::Confirmed, Vec::new()),
    ];
    for (last, expected) in cases {
        let h = ready()?;
        let fake = Fake::start(&h, CAMERA_FEATURE, &[Cleanup::Pending, last])?;
        let (done, exited) = mpsc::channel();
        let host = Arc::clone(&h.core);
        let exit = thread::spawn(move || {
            let _ = done.send(host.shutdown_and_wait());
        });
        let left = exited.recv_timeout(WAIT)?;
        ensure!(exit.join().is_ok());
        ensure!(left == expected, "{last:?}: {left:?}");
        ensure!(count(&fake.asked) == 2 && count(&fake.dropped) == 1);
        ensure!(h.core.shutdown() == expected.is_empty());
        ensure!(h.core.unsettled() == expected);
        let camera = indicator(&h.drain(), PermissionKind::Camera);
        ensure!(
            camera.last().is_some_and(Vec::is_empty) == expected.is_empty(),
            "{last:?}: {camera:?}"
        );
    }
    Ok(())
}

/// Brief item 11: Host Exit while a retry is in flight on the retry worker. Exit waits
/// for that callback to return, asks one last time, and then gives the cleanup up instead of
/// waiting for it to confirm.
#[test]
fn o18_host_exit_waits_for_a_retry_in_flight_but_not_for_a_pending_cleanup() -> anyhow::Result<()> {
    let h = ready()?;
    let gated = start_gated(&h)?;
    h.core.set_consent(PermissionKind::Camera, false);
    let core = Arc::clone(&h.core);
    let retry = thread::spawn(move || core.retry_cleanup());
    gated.in_retry.recv_timeout(WAIT)?;

    let (done, exited) = mpsc::channel();
    let host = Arc::clone(&h.core);
    let exit = thread::spawn(move || {
        let _ = done.send(host.shutdown_and_wait());
    });
    ensure!(
        exited.recv_timeout(Duration::from_millis(100)).is_err(),
        "exit returned while a callback was running"
    );
    // The retry worker's ask stays pending; exit then asks its one last time.
    gated.answer.send(Cleanup::Pending)?;
    ensure!(retry.join().is_ok());
    gated.in_retry.recv_timeout(WAIT)?;
    gated.answer.send(Cleanup::Pending)?;
    let left = exited.recv_timeout(WAIT)?;
    ensure!(exit.join().is_ok());
    ensure!(left == [(CAMERA_FEATURE, Cleanup::Abandoned)]);
    ensure!(count(&gated.asked) == 3 && !h.core.shutdown());
    Ok(())
}
