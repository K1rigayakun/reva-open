//! F-06 Revision 2: the cleanup lifecycle of the core under the three T2 reproductions.
//!
//! - P2-1 (D-074): an answer computed before a newer report never overwrites or removes the
//!   newer terminal state.
//! - P2-2 (D-075): dropping a callback the core lets go of is part of the cleanup, so the
//!   host waiter and the indicator wait for it, and it runs outside the runtime lock.
//! - P2-3 (D-076): the watchdog tick never asks a pending cleanup, so a retry that waits on
//!   the OS cannot hold back freshness and Safe Mode.
//! - Revision 3 (D-077): a batch stop signals every lease in it before its first cleanup.
//!
//! Manual clock, synthetic capabilities, threads ordered with channels. The only timed wait
//! is the 100 ms "has not returned" check of a blocked waiter, as in the O-18 tests.

use std::sync::OnceLock;
use std::sync::atomic::AtomicBool;
use std::thread::JoinHandle;

use super::cleanup::{
    CAMERA_FEATURE, OTHER_FEATURE, WAIT, gate_closed, indicator, ready, start_gated,
};
use super::*;
use crate::policy::leases::{ABANDON_AFTER, StopSignal};
use crate::services::system_hardware::game_detection::Detector;

/// How long a blocked waiter is given to show that it has not returned.
const NOT_YET: Duration = Duration::from_millis(100);

/// Version of the listed record of `lease` (D-074).
fn version(h: &Harness, lease: LeaseId) -> Option<u64> {
    h.core
        .runtime()
        .leases
        .unsettled()
        .find(|entry| entry.id() == lease)
        .map(|entry| entry.version)
}

/// A callback that decides `decided`, tells the test, and returns it only when the test lets
/// it: an answer whose delivery is held back. Its first call reports `first`.
fn held_answer(
    h: &Harness,
    first: Option<Cleanup>,
    decided: Cleanup,
) -> anyhow::Result<(LeaseId, mpsc::Receiver<()>, mpsc::Sender<()>)> {
    let (told, decided_rx) = mpsc::channel();
    let (deliver, delivered) = mpsc::channel::<()>();
    let calls = AtomicUsize::new(0);
    let lease = h
        .core
        .acquire(&h.token(CAMERA_FEATURE)?, move || {
            if let Some(first) = first
                && calls.fetch_add(1, Ordering::SeqCst) == 0
            {
                return first;
            }
            let _ = told.send(());
            let _ = delivered.recv_timeout(WAIT);
            decided
        })?
        .start(|| Ok(()))?;
    Ok((lease, decided_rx, deliver))
}

/// P2-1, Astra's sequence: the cleanup is pending; a retry decides `Confirmed` but its
/// delivery is held; the owner reports `Failed`; then the old retry is delivered. The newer
/// terminal state stays: the feature stays listed and blocked, and shutdown stays
/// incomplete. Only the owner's own confirmation ends it (D-072).
#[test]
fn r2_p2_1_an_old_retry_answer_cannot_clear_a_newer_terminal_state() -> anyhow::Result<()> {
    let h = ready()?;
    let (lease, decided, deliver) = held_answer(&h, Some(Cleanup::Pending), Cleanup::Confirmed)?;
    // Switched off and on again: consent stays, so only the lifecycle gate can refuse.
    h.enable(CAMERA_FEATURE, false)?;
    h.enable(CAMERA_FEATURE, true)?;
    ensure!(h.core.unsettled() == [(CAMERA_FEATURE, Cleanup::Pending)]);
    let pending = version(&h, lease);

    let core = Arc::clone(&h.core);
    let retry = thread::spawn(move || core.retry_cleanup());
    decided.recv_timeout(WAIT)?;
    // A pending report changes nothing, so it does not fence the answer.
    h.core.release(lease, Cleanup::Pending);
    ensure!(version(&h, lease) == pending);
    h.core.release(lease, Cleanup::Failed);
    let before = h.core.unsettled();
    let failed = version(&h, lease);
    ensure!(
        failed.is_some() && failed != pending,
        "the terminal report kept the version"
    );
    deliver.send(())?;
    ensure!(retry.join().is_ok());
    let after = h.core.unsettled();
    ensure!(
        before == [(CAMERA_FEATURE, Cleanup::Failed)] && after == before,
        "before={before:?} after_old_retry={after:?}"
    );
    ensure!(version(&h, lease) == failed);
    ensure!(h.running() == [CAMERA_FEATURE] && gate_closed(&h, CAMERA_FEATURE)?);
    ensure!(!gate_closed(&h, OTHER_FEATURE)? && !h.core.shutdown());

    h.core.release(lease, Cleanup::Confirmed);
    ensure!(h.core.unsettled().is_empty() && h.running().is_empty() && h.core.shutdown());
    Ok(())
}

/// P2-1 for the first stop: the owner reports while the policy stop's callback still runs.
/// A terminal report stands over the callback's later `Confirmed`; a pending report changes
/// nothing; the owner's confirmation ends the lease whatever the callback says.
#[test]
fn r2_p2_1_an_owner_report_during_the_stop_stands_over_its_answer() -> anyhow::Result<()> {
    let cases = [
        (
            Cleanup::Failed,
            Cleanup::Confirmed,
            vec![(CAMERA_FEATURE, Cleanup::Failed)],
        ),
        (
            Cleanup::Abandoned,
            Cleanup::Confirmed,
            vec![(CAMERA_FEATURE, Cleanup::Abandoned)],
        ),
        (Cleanup::Pending, Cleanup::Confirmed, Vec::new()),
        (Cleanup::Confirmed, Cleanup::Pending, Vec::new()),
    ];
    for (owner, answer, expected) in cases {
        let h = ready()?;
        let (lease, decided, deliver) = held_answer(&h, None, answer)?;
        h.drain();
        let core = Arc::clone(&h.core);
        let revoke = thread::spawn(move || core.set_consent(PermissionKind::Camera, false));
        decided.recv_timeout(WAIT)?;
        h.core.release(lease, owner);
        ensure!(
            h.core.unsettled().is_empty(),
            "{owner:?}: listed before the stop answered"
        );
        deliver.send(())?;
        ensure!(revoke.join().is_ok());
        ensure!(
            h.core.unsettled() == expected,
            "{owner:?}: {:?}",
            h.core.unsettled()
        );
        let camera = indicator(&h.drain(), PermissionKind::Camera);
        let active: &[u16] = if expected.is_empty() {
            &[]
        } else {
            &[CAMERA_FEATURE]
        };
        ensure!(
            camera.last().is_some_and(|last| last == active),
            "{owner:?}: {camera:?}"
        );
        ensure!(h.core.shutdown() == expected.is_empty(), "{owner:?}");
    }
    Ok(())
}

/// Stands for a slow resource destructor owned by a cancel callback. Its drop first takes the
/// runtime lock (it never returns if its own thread already held it), may call back into the
/// core, tells the test it began, and waits for the test before it finishes.
struct Held {
    core: Arc<AppCore>,
    began: mpsc::Sender<Option<bool>>,
    go: mpsc::Receiver<()>,
    finished: Arc<AtomicBool>,
    /// When set, the destructor reenters the core about this lease.
    reenter: Option<Arc<OnceLock<LeaseId>>>,
}

impl Drop for Held {
    fn drop(&mut self) {
        let _ = self.core.unsettled();
        let said = self.reenter.as_ref().map(|lease| {
            self.core.expire_detection();
            self.core.retry_cleanup();
            if let Some(&lease) = lease.get() {
                self.core.release(lease, Cleanup::Pending);
            }
            self.core.shutdown()
        });
        let _ = self.began.send(said);
        let _ = self.go.recv_timeout(WAIT);
        self.finished.store(true, Ordering::SeqCst);
    }
}

/// The test's side of a [`Held`] destructor.
struct Destructor {
    /// The destructor began; `Some(shutdown said complete)` when it reentered the core.
    began: mpsc::Receiver<Option<bool>>,
    go: mpsc::Sender<()>,
    finished: Arc<AtomicBool>,
}

/// Starts a camera capability whose callback owns a [`Held`] resource. Its first call
/// reports `says[0]`, every later one `says[1]`.
fn start_holding(
    h: &Harness,
    says: [Cleanup; 2],
    reenters: bool,
) -> anyhow::Result<(LeaseId, Destructor)> {
    let (began_tx, began) = mpsc::channel();
    let (go, go_rx) = mpsc::channel();
    let finished = Arc::new(AtomicBool::new(false));
    let cell = Arc::new(OnceLock::new());
    let resource = Held {
        core: Arc::clone(&h.core),
        began: began_tx,
        go: go_rx,
        finished: Arc::clone(&finished),
        reenter: reenters.then(|| Arc::clone(&cell)),
    };
    let calls = AtomicUsize::new(0);
    let lease = h
        .core
        .acquire(&h.token(CAMERA_FEATURE)?, move || {
            let _owned = &resource;
            let first = calls.fetch_add(1, Ordering::SeqCst) == 0;
            if first { says[0] } else { says[1] }
        })?
        .start(|| Ok(()))?;
    let _ = cell.set(lease);
    Ok((
        lease,
        Destructor {
            began,
            go,
            finished,
        },
    ))
}

/// What Host Exit returned, with whether the destructor had finished by then, and its thread.
type Exit = (mpsc::Receiver<(Vec<(u16, Cleanup)>, bool)>, JoinHandle<()>);

/// Host Exit on its own thread. It sends what it returned, and whether the destructor had
/// finished by then.
fn host_exit(h: &Harness, destructor: &Destructor) -> Exit {
    let (done, exited) = mpsc::channel();
    let (core, finished) = (Arc::clone(&h.core), Arc::clone(&destructor.finished));
    let exit = thread::spawn(move || {
        let left = core.shutdown_and_wait();
        let _ = done.send((left, finished.load(Ordering::SeqCst)));
    });
    (exited, exit)
}

fn counted(h: &Harness) -> usize {
    h.core.runtime().cleanup_pending
}

/// Indicator events of the camera that any thread could deliver right now.
fn camera_announced(h: &Harness) -> Vec<Vec<u16>> {
    h.core.events.flush();
    indicator(&h.drain(), PermissionKind::Camera)
}

/// P2-2, Astra's sequence: the owner stopped the capability itself, could not confirm it and
/// keeps nothing, so the callback owns the resource. The deadline gives the cleanup up as
/// abandoned and the core drops the callback, which runs the resource destructor. Host Exit
/// does not return until that destructor has finished, and the destructor runs outside the
/// runtime lock.
#[test]
fn r2_p2_2_host_exit_waits_for_the_destructor_of_an_abandoned_cleanup() -> anyhow::Result<()> {
    let h = ready()?;
    let (lease, destructor) = start_holding(&h, [Cleanup::Pending; 2], false)?;
    h.core.release(lease, Cleanup::Pending);
    ensure!(h.core.unsettled() == [(CAMERA_FEATURE, Cleanup::Pending)]);
    h.advance(ABANDON_AFTER)?;

    let core = Arc::clone(&h.core);
    let retry = thread::spawn(move || core.retry_cleanup());
    ensure!(destructor.began.recv_timeout(WAIT)?.is_none());
    ensure!(h.core.unsettled() == [(CAMERA_FEATURE, Cleanup::Abandoned)]);
    ensure!(counted(&h) == 1, "the destructor is not counted as cleanup");
    let (exited, exit) = host_exit(&h, &destructor);
    ensure!(
        exited.recv_timeout(NOT_YET).is_err(),
        "host exit returned while the destructor ran"
    );
    destructor.go.send(())?;
    let (left, finished_first) = exited.recv_timeout(WAIT)?;
    ensure!(retry.join().is_ok() && exit.join().is_ok());
    ensure!(
        finished_first,
        "host exit returned before the destructor finished"
    );
    ensure!(left == [(CAMERA_FEATURE, Cleanup::Abandoned)]);
    ensure!(counted(&h) == 0);
    Ok(())
}

/// P2-2: the owner closes while the host exits. The owner's confirmation drops the callback,
/// and with it the resource; Host Exit waits for that destructor, and the indicator event
/// that says inactive leaves only after it.
#[test]
fn r2_p2_2_host_exit_waits_for_an_owner_release_in_progress() -> anyhow::Result<()> {
    let h = ready()?;
    let (lease, destructor) = start_holding(&h, [Cleanup::Confirmed; 2], false)?;
    h.drain();
    let core = Arc::clone(&h.core);
    let owner = thread::spawn(move || core.release(lease, Cleanup::Confirmed));
    ensure!(destructor.began.recv_timeout(WAIT)?.is_none());
    ensure!(
        counted(&h) == 1,
        "the owner's drop is not counted as cleanup"
    );
    let (exited, exit) = host_exit(&h, &destructor);
    ensure!(
        exited.recv_timeout(NOT_YET).is_err(),
        "host exit returned while the destructor ran"
    );
    ensure!(
        camera_announced(&h).is_empty(),
        "announced inactive before the destructor finished"
    );
    destructor.go.send(())?;
    let (left, finished_first) = exited.recv_timeout(WAIT)?;
    ensure!(owner.join().is_ok() && exit.join().is_ok());
    ensure!(finished_first && left.is_empty());
    ensure!(camera_announced(&h).last() == Some(&Vec::new()));
    Ok(())
}

/// P2-2: a policy stop whose callback confirms. Dropping that callback is the last step of
/// the stop: the host waiter and the stop's indicator event both wait for it.
#[test]
fn r2_p2_2_a_policy_stop_counts_the_drop_of_its_callback() -> anyhow::Result<()> {
    let h = ready()?;
    let (_lease, destructor) = start_holding(&h, [Cleanup::Confirmed; 2], false)?;
    h.drain();
    let core = Arc::clone(&h.core);
    let revoke = thread::spawn(move || core.set_consent(PermissionKind::Camera, false));
    ensure!(destructor.began.recv_timeout(WAIT)?.is_none());
    ensure!(
        counted(&h) == 1,
        "the policy stop's drop is not counted as cleanup"
    );
    let (exited, exit) = host_exit(&h, &destructor);
    ensure!(
        exited.recv_timeout(NOT_YET).is_err(),
        "host exit returned while the destructor ran"
    );
    ensure!(
        camera_announced(&h).is_empty(),
        "announced inactive before the destructor finished"
    );
    destructor.go.send(())?;
    let (left, finished_first) = exited.recv_timeout(WAIT)?;
    ensure!(revoke.join().is_ok() && exit.join().is_ok());
    ensure!(finished_first && left.is_empty());
    ensure!(camera_announced(&h).last() == Some(&Vec::new()));
    Ok(())
}

/// P2-2: a retry that confirms. The cleanup is settled at once, but the event that says
/// inactive leaves, and Host Exit returns, only after the callback it lets go of is dropped.
#[test]
fn r2_p2_2_a_confirmed_retry_announces_inactive_only_after_its_drop() -> anyhow::Result<()> {
    let h = ready()?;
    let (_lease, destructor) = start_holding(&h, [Cleanup::Pending, Cleanup::Confirmed], false)?;
    h.enable(CAMERA_FEATURE, false)?;
    h.enable(CAMERA_FEATURE, true)?;
    ensure!(h.core.unsettled() == [(CAMERA_FEATURE, Cleanup::Pending)]);
    h.drain();
    let core = Arc::clone(&h.core);
    let retry = thread::spawn(move || core.retry_cleanup());
    ensure!(destructor.began.recv_timeout(WAIT)?.is_none());
    ensure!(h.core.unsettled().is_empty() && counted(&h) == 1);
    ensure!(
        camera_announced(&h).is_empty(),
        "announced inactive before the destructor finished"
    );
    let (exited, exit) = host_exit(&h, &destructor);
    ensure!(
        exited.recv_timeout(NOT_YET).is_err(),
        "host exit returned while the destructor ran"
    );
    destructor.go.send(())?;
    let (left, finished_first) = exited.recv_timeout(WAIT)?;
    ensure!(retry.join().is_ok() && exit.join().is_ok());
    ensure!(finished_first && left.is_empty());
    ensure!(camera_announced(&h).last() == Some(&Vec::new()));
    Ok(())
}

/// P2-2: a destructor that calls back into the core (a tick, a retry run, an owner report,
/// a shutdown) neither deadlocks nor is counted done early: the shutdown it runs says
/// incomplete, and the abandoned state stays.
#[test]
fn r2_p2_2_a_destructor_that_reenters_the_core_neither_deadlocks_nor_completes_early()
-> anyhow::Result<()> {
    let h = ready()?;
    let (lease, destructor) = start_holding(&h, [Cleanup::Pending; 2], true)?;
    h.core.release(lease, Cleanup::Pending);
    h.advance(ABANDON_AFTER)?;
    let core = Arc::clone(&h.core);
    let retry = thread::spawn(move || core.retry_cleanup());
    let said = destructor.began.recv_timeout(WAIT)?;
    ensure!(
        said == Some(false),
        "a shutdown inside the destructor said complete: {said:?}"
    );
    destructor.go.send(())?;
    ensure!(retry.join().is_ok());
    ensure!(h.core.unsettled() == [(CAMERA_FEATURE, Cleanup::Abandoned)]);
    ensure!(counted(&h) == 0 && destructor.finished.load(Ordering::SeqCst));
    ensure!(h.core.shutdown_and_wait() == [(CAMERA_FEATURE, Cleanup::Abandoned)]);
    Ok(())
}

/// The production workers of `services::start`, each on its own thread: the watchdog runs
/// `expire_detection`, the retry worker runs `retry_cleanup`. Ticks are injected; time is
/// manual.
struct Workers {
    watchdog: Detector,
    retries: Detector,
    watch: Option<mpsc::Sender<()>>,
    watch_ended: mpsc::Receiver<()>,
    retry: Option<mpsc::Sender<()>>,
    retry_ended: mpsc::Receiver<()>,
}

impl Workers {
    fn spawn(h: &Harness) -> anyhow::Result<Self> {
        let (watch, watch_ticks) = mpsc::channel::<()>();
        let (watch_done, watch_ended) = mpsc::channel();
        let core = Arc::clone(&h.core);
        let watchdog = Detector::spawn_watchdog(Duration::ZERO, move || {
            if watch_ticks.recv_timeout(WAIT).is_ok() {
                core.expire_detection();
                let _ = watch_done.send(());
            }
        })?;
        let (retry, retry_ticks) = mpsc::channel::<()>();
        let (retry_done, retry_ended) = mpsc::channel();
        let core = Arc::clone(&h.core);
        let retries = Detector::spawn_retry(Duration::ZERO, move || {
            if retry_ticks.recv_timeout(WAIT).is_ok() {
                core.retry_cleanup();
                let _ = retry_done.send(());
            }
        })?;
        Ok(Self {
            watchdog,
            retries,
            watch: Some(watch),
            watch_ended,
            retry: Some(retry),
            retry_ended,
        })
    }

    /// One watchdog tick, and its end.
    fn watch(&self) -> anyhow::Result<()> {
        self.watch.as_ref().context("running")?.send(())?;
        self.watch_ended.recv_timeout(WAIT)?;
        Ok(())
    }

    /// Joins both workers; their handles to the core go with them.
    fn stop(mut self) {
        self.watch.take();
        self.retry.take();
        self.watchdog.stop();
        self.retries.stop();
    }
}

/// P2-3, Astra's sequence: Safe Mode inactive, one cleanup pending, the retry worker held
/// inside its retry, the detector quiet past freshness and the next poll. The watchdog still
/// ticks: Safe Mode closes and the other feature's stop runs. The held lease is not asked a
/// second time by anyone, and nothing is left behind once the retry ends.
#[test]
fn r2_p2_3_a_held_retry_never_holds_back_the_watchdog() -> anyhow::Result<()> {
    let h = ready()?;
    let gated = start_gated(&h)?;
    let (_other, other_stopped) = h.start(OTHER_FEATURE)?;
    h.core.set_consent(PermissionKind::Camera, false);
    ensure!(h.core.unsettled() == [(CAMERA_FEATURE, Cleanup::Pending)]);
    ensure!(h.phase() == SafeModePhase::Inactive);
    let workers = Workers::spawn(&h)?;

    workers.watch()?;
    ensure!(
        count(&gated.asked) == 1,
        "the watchdog asked a pending cleanup itself"
    );
    workers.retry.as_ref().context("running")?.send(())?;
    gated.in_retry.recv_timeout(WAIT)?;

    h.advance(STALE_AFTER + POLL_INTERVAL)?;
    workers.watch()?;
    ensure!(
        h.phase() == SafeModePhase::Active,
        "freshness was not evaluated while a retry ran"
    );
    ensure!(count(&other_stopped) == 1, "the other stop did not run");
    h.core.retry_cleanup();
    ensure!(
        count(&gated.asked) == 2,
        "the same lease was asked twice at once"
    );

    gated.answer.send(Cleanup::Confirmed)?;
    workers.retry_ended.recv_timeout(WAIT)?;
    workers.stop();
    ensure!(h.core.unsettled().is_empty() && h.running().is_empty());
    ensure!(counted(&h) == 0 && count(&gated.dropped) == 1);
    ensure!(
        Arc::strong_count(&h.core) == 1,
        "a worker still holds the core"
    );
    Ok(())
}

/// P2-3: the retry scheduler asks each pending cleanup at most once per run, oldest first,
/// and only one asker at a time per lease. A run that finds nothing to ask asks nothing.
#[test]
fn r2_p2_3_each_run_asks_each_pending_cleanup_once() -> anyhow::Result<()> {
    let h = ready()?;
    let first = start_gated(&h)?;
    let asked = Arc::new(AtomicUsize::new(0));
    let calls = Arc::clone(&asked);
    h.core
        .acquire(&h.token(OTHER_FEATURE)?, move || {
            calls.fetch_add(1, Ordering::SeqCst);
            Cleanup::Pending
        })?
        .start(|| Ok(()))?;
    h.core.set_consent(PermissionKind::Camera, false);
    h.enable(OTHER_FEATURE, false)?;
    ensure!(
        h.core.unsettled()
            == [
                (CAMERA_FEATURE, Cleanup::Pending),
                (OTHER_FEATURE, Cleanup::Pending)
            ]
    );
    let core = Arc::clone(&h.core);
    let run = thread::spawn(move || core.retry_cleanup());
    first.in_retry.recv_timeout(WAIT)?;
    for _ in 0..3 {
        h.core.retry_cleanup();
    }
    ensure!(count(&first.asked) == 2, "asked again while held");
    ensure!(count(&asked) == 1 + 3, "one ask per run");
    first.answer.send(Cleanup::Pending)?;
    ensure!(run.join().is_ok());
    ensure!(count(&first.asked) == 2 && count(&asked) == 1 + 4);
    Ok(())
}

/// One way policy stops every capability of the camera feature at once.
type BatchStop = fn(&Harness) -> anyhow::Result<()>;

/// R3 (D-077): every way policy stops a batch raises the stop signal of every lease in it
/// under the core lock, before the first cleanup callback of the batch runs. Seen from inside
/// that first callback, the later lease of the batch is already signalled. A permit that is
/// dropped is signalled too.
#[test]
fn r3_a_batch_stop_signals_every_lease_before_its_first_cleanup() -> anyhow::Result<()> {
    let stops: [(&str, BatchStop); 5] = [
        ("safe mode", |h| {
            h.report(Observation::Detected(TRIGGER.to_owned()))
        }),
        ("watchdog", |h| {
            h.advance(STALE_AFTER + POLL_INTERVAL)?;
            h.core.expire_detection();
            Ok(())
        }),
        ("consent revoked", |h| {
            h.core.set_consent(PermissionKind::Camera, false);
            Ok(())
        }),
        ("disabled", |h| h.enable(CAMERA_FEATURE, false)),
        ("shutdown", |h| {
            h.core.shutdown();
            Ok(())
        }),
    ];
    for (name, stop) in stops {
        let h = ready()?;
        let later = Arc::new(OnceLock::<StopSignal>::new());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (signal, record) = (Arc::clone(&later), Arc::clone(&seen));
        let first = h.core.acquire(&h.token(CAMERA_FEATURE)?, move || {
            record
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(signal.get().map(StopSignal::is_set));
            Cleanup::Confirmed
        })?;
        let first_signal = first.stop_signal();
        first.start(|| Ok(()))?;
        let second = h
            .core
            .acquire(&h.token(CAMERA_FEATURE)?, || Cleanup::Confirmed)?;
        ensure!(later.set(second.stop_signal()).is_ok());
        second.start(|| Ok(()))?;
        ensure!(!first_signal.is_set(), "{name}");

        stop(&h)?;
        let seen = seen.lock().unwrap_or_else(PoisonError::into_inner).clone();
        ensure!(seen == [Some(true)], "{name}: {seen:?}");
        ensure!(first_signal.is_set(), "{name}");
    }

    let h = ready()?;
    let permit = h
        .core
        .acquire(&h.token(CAMERA_FEATURE)?, || Cleanup::Confirmed)?;
    let signal = permit.stop_signal();
    drop(permit);
    ensure!(signal.is_set());
    Ok(())
}
