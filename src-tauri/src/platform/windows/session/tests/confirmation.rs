//! O-12 / F08-02 race and replay tests 1 to 8 (D-093..D-097), on the real core with a fake
//! adapter whose only effect is a counter. Nothing here touches the OS. Threads meet at
//! barriers or hand off over channels, never with sleeps. Tests 9 and 10 (package digest,
//! capability) are in `services/plugin_runtime/tests.rs`.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, mpsc};
use std::thread;

use anyhow::ensure;
use serde_json::json;

use super::super::{Adapter, Completion, Session, open, open_as};
use super::{Bench, WAIT, WINDOW_FEATURE};
use crate::app::after_consume;
use crate::domain::feature::PermissionKind;
use crate::platform::windows::PlatformError;
use crate::platform::windows::compat::Capability;
use crate::policy::action_confirmation::{
    ConfirmationError, ConfirmationId, Operation, Ticket, UserApproval,
};
use crate::policy::leases::Cleanup;
use crate::registry::{AuthorizedAction, DispatchError};

/// A fake mutating adapter: its one effect is a count.
struct Effects {
    count: Arc<AtomicUsize>,
}

impl Adapter for Effects {
    const CAPABILITY: Capability = Capability::WindowControl;
}

fn effect() -> anyhow::Result<Operation> {
    Ok(Operation::new(
        "test.effect",
        "fake window hwnd=0x10 pid=7 class=Notepad".to_owned(),
        "count one effect".to_owned(),
    )?)
}

fn opened(bench: &Bench) -> anyhow::Result<(Session<Effects>, Arc<AtomicUsize>)> {
    let count = Arc::new(AtomicUsize::new(0));
    let handle = Arc::clone(&count); // the adapter's own handle to the counter
    let session = open(&bench.core, &bench.token(WINDOW_FEATURE)?, || {
        Ok(Effects { count: handle })
    })?;
    Ok((session, count))
}

/// A named change a test applies to the core.
type Named = (&'static str, fn(&Bench));

/// The confirmed call of the fake adapter: one count per admitted call.
fn bump(
    session: &Session<Effects>,
    ticket: Ticket<'_>,
    operation: &Operation,
) -> Result<(), PlatformError> {
    session.confirmed(ticket, operation, |effects| {
        effects.count.fetch_add(1, Ordering::SeqCst);
        Ok(())
    })
}

fn ticket<'a>(bench: &'a Bench, token: &'a AuthorizedAction, id: ConfirmationId) -> Ticket<'a> {
    Ticket {
        core: &bench.core,
        action: token,
        id,
    }
}

fn count(counter: &AtomicUsize) -> usize {
    counter.load(Ordering::SeqCst)
}

const STALE: Result<(), PlatformError> =
    Err(PlatformError::Unconfirmed(ConfirmationError::StalePolicy));

/// Test 1: Two callers consume the same ticket at once: exactly one runs.
#[test]
fn o12_01_two_concurrent_consumers_of_one_ticket_run_exactly_once() -> anyhow::Result<()> {
    for _ in 0..32 {
        let bench = Bench::ready(WINDOW_FEATURE)?;
        let (session, effects) = opened(&bench)?;
        let token = bench.token(WINDOW_FEATURE)?;
        let id = bench.confirm(&token, effect()?)?;
        let operation = effect()?;
        let start = Barrier::new(2);
        let results: Vec<Result<(), PlatformError>> = thread::scope(|scope| {
            let racers: Vec<_> = (0..2)
                .map(|_| {
                    scope.spawn(|| {
                        start.wait();
                        bump(&session, ticket(&bench, &token, id), &operation)
                    })
                })
                .collect();
            racers
                .into_iter()
                .map(|racer| racer.join().unwrap_or(Err(PlatformError::Stopped)))
                .collect()
        });
        let won = results.iter().filter(|result| result.is_ok()).count();
        let unknown = Err(PlatformError::Unconfirmed(ConfirmationError::Unknown));
        ensure!(won == 1 && results.contains(&unknown), "{results:?}");
        ensure!(count(&effects) == 1);
        ensure!(session.close(&bench.core) == Completion::Confirmed);
    }
    Ok(())
}

/// Test 2: The policy changes right before consumption, on another thread: refused, also when
/// the change leaves this feature's lease running. A revoke that lands between consumption
/// and admission is refused by the stop signal instead (D-077).
#[test]
fn o12_02_a_policy_change_just_before_consumption_refuses_it() -> anyhow::Result<()> {
    let changes: [Named; 3] = [
        ("unrelated consent granted", |bench| {
            bench.core.set_consent(PermissionKind::Camera, true);
        }),
        ("another feature enabled", |bench| {
            let _ = bench.enable(105, true);
        }),
        ("own consent revoked", |bench| {
            bench
                .core
                .set_consent(PermissionKind::WindowsSystemControl, false);
        }),
    ];
    for (name, change) in changes {
        let bench = Bench::ready(WINDOW_FEATURE)?;
        let (session, effects) = opened(&bench)?;
        let token = bench.token(WINDOW_FEATURE)?;
        let id = bench.confirm(&token, effect()?)?;
        let (done_tx, done) = mpsc::channel();
        thread::scope(|scope| {
            scope.spawn(|| {
                change(&bench);
                let _ = done_tx.send(());
            });
        });
        done.recv_timeout(WAIT)?;
        let result = bump(&session, ticket(&bench, &token, id), &effect()?);
        ensure!(result == STALE, "{name}: {result:?}");
        ensure!(count(&effects) == 0, "{name}");
    }

    // Consumption first, then the revoke, then the admission: the stop signal refuses.
    let bench = Bench::ready(WINDOW_FEATURE)?;
    let (session, effects) = opened(&bench)?;
    let token = bench.token(WINDOW_FEATURE)?;
    let operation = effect()?;
    let id = bench.confirm(&token, operation.clone())?;
    let stamp = bench.core.consume_confirmation(&token, id, &operation)?;
    bench
        .core
        .set_consent(PermissionKind::WindowsSystemControl, false);
    let admitted = session.with(|effects| {
        let _permit = bench.core.admit_confirmed(&token, stamp, &operation)?;
        effects.count.fetch_add(1, Ordering::SeqCst);
        Ok(())
    });
    ensure!(admitted == Err(PlatformError::Stopped) && count(&effects) == 0);
    Ok(())
}

/// Test 3: Disable and re-enable after the ticket was issued: the old ticket stays dead, on the
/// old session and on a new one.
#[test]
fn o12_03_disable_and_reenable_does_not_revive_a_ticket() -> anyhow::Result<()> {
    let bench = Bench::ready(WINDOW_FEATURE)?;
    let (old, old_effects) = opened(&bench)?;
    let token = bench.token(WINDOW_FEATURE)?;
    let id = bench.confirm(&token, effect()?)?;
    let second = bench.confirm(&token, effect()?)?;
    bench.enable(WINDOW_FEATURE, false)?;
    bench.enable(WINDOW_FEATURE, true)?;
    let (new, new_effects) = opened(&bench)?;
    let fresh = bench.token(WINDOW_FEATURE)?;
    // Old token or fresh token, old session or new: the ticket was issued in an older epoch.
    ensure!(bump(&new, ticket(&bench, &token, id), &effect()?) == STALE);
    ensure!(bump(&new, ticket(&bench, &fresh, second), &effect()?) == STALE);
    ensure!(old.is_stopped() && count(&old_effects) == 0 && count(&new_effects) == 0);
    // A request made with the old token is refused too.
    let again = bench.core.request_confirmation(&token, effect()?);
    ensure!(again.err() == Some(ConfirmationError::StalePolicy));
    // Only a new preview, approved anew, admits the call.
    let id = bench.confirm(&fresh, effect()?)?;
    bump(&new, ticket(&bench, &fresh, id), &effect()?)?;
    ensure!(count(&new_effects) == 1);
    Ok(())
}

/// Test 4: Consent revoked and granted again after the ticket was issued: the ticket stays dead.
#[test]
fn o12_04_revoke_and_regrant_does_not_revive_a_ticket() -> anyhow::Result<()> {
    let bench = Bench::ready(WINDOW_FEATURE)?;
    let token = bench.token(WINDOW_FEATURE)?;
    let id = bench.confirm(&token, effect()?)?;
    let pending = bench.core.request_confirmation(&token, effect()?)?.id();
    let consent = PermissionKind::WindowsSystemControl;
    let (revoked_tx, revoked) = mpsc::channel();
    thread::scope(|scope| {
        scope.spawn(|| {
            bench.core.set_consent(consent, false);
            bench.core.set_consent(consent, true);
            let _ = revoked_tx.send(());
        });
    });
    revoked.recv_timeout(WAIT)?;
    // The engine shares this consent, so the revoke also began Safe Mode; release it.
    bench.leave_safe_mode()?;
    let (session, effects) = opened(&bench)?;
    ensure!(bump(&session, ticket(&bench, &token, id), &effect()?) == STALE);
    let late = bench
        .core
        .approve_confirmation(pending, UserApproval::for_tests());
    ensure!(late == Err(ConfirmationError::StalePolicy));
    ensure!(count(&effects) == 0);
    Ok(())
}

/// Test 5: Safe Mode moves while a request is still pending: neither the approval nor the
/// consumption goes through, even after Safe Mode is released again.
#[test]
fn o12_05_safe_mode_while_a_request_is_pending_kills_it() -> anyhow::Result<()> {
    let bench = Bench::ready(WINDOW_FEATURE)?;
    let token = bench.token(WINDOW_FEATURE)?;
    let pending = bench.core.request_confirmation(&token, effect()?)?.id();
    let approved = bench.confirm(&token, effect()?)?;
    let entered = Arc::new(Barrier::new(2));
    thread::scope(|scope| -> anyhow::Result<()> {
        let watchdog = scope.spawn(|| {
            let result = bench.enter_safe_mode();
            entered.wait();
            result
        });
        entered.wait();
        watchdog.join().map_err(|_| anyhow::anyhow!("panicked"))??;
        // During Safe Mode: approval refused, and a request is refused by the gate.
        let during = bench
            .core
            .approve_confirmation(pending, UserApproval::for_tests());
        ensure!(during == Err(ConfirmationError::StalePolicy), "{during:?}");
        ensure!(matches!(
            bench.core.request_confirmation(&token, effect()?),
            Err(ConfirmationError::StalePolicy)
        ));
        Ok(())
    })?;
    bench.leave_safe_mode()?;
    let (session, effects) = opened(&bench)?;
    ensure!(bump(&session, ticket(&bench, &token, approved), &effect()?) == STALE);
    ensure!(count(&effects) == 0);
    Ok(())
}

/// A fake adapter whose release is not confirmed until `settle` is set.
struct Flaky {
    settle: Arc<AtomicBool>,
}

fn release_flaky(flaky: &mut Flaky) -> Completion {
    if flaky.settle.load(Ordering::SeqCst) {
        Completion::Confirmed
    } else {
        Completion::Unconfirmed
    }
}

/// Test 6: A cleanup left `Pending`, then shutdown, come before admission: refused both times, and
/// the end of the pending cleanup does not make an earlier ticket valid again.
#[test]
fn o12_06_pending_cleanup_and_shutdown_refuse_admission() -> anyhow::Result<()> {
    let bench = Bench::ready(WINDOW_FEATURE)?;
    let (session, effects) = opened(&bench)?;
    let token = bench.token(WINDOW_FEATURE)?;
    let during = bench.confirm(&token, effect()?)?;
    let after = bench.confirm(&token, effect()?)?;

    let settle = Arc::new(AtomicBool::new(false));
    let handle = Arc::clone(&settle); // the adapter's own handle to the flag
    let flaky = open_as(
        &bench.core,
        &bench.token(WINDOW_FEATURE)?,
        Capability::WindowControl,
        release_flaky,
        || Ok(Flaky { settle: handle }),
    )?;
    ensure!(flaky.close(&bench.core) == Completion::Unconfirmed);
    ensure!(bench.core.unsettled() == [(WINDOW_FEATURE, Cleanup::Pending)]);
    let held = bump(&session, ticket(&bench, &token, during), &effect()?);
    ensure!(
        matches!(
            held,
            Err(PlatformError::Unconfirmed(ConfirmationError::Denied(
                DispatchError::ServiceUnavailable { .. }
            )))
        ),
        "{held:?}"
    );
    settle.store(true, Ordering::SeqCst);
    bench.core.retry_cleanup();
    ensure!(bench.core.unsettled().is_empty());
    ensure!(bump(&session, ticket(&bench, &token, after), &effect()?) == STALE);

    // Shutdown with a fresh, approved ticket in hand.
    let fresh = bench.token(WINDOW_FEATURE)?;
    let id = bench.confirm(&fresh, effect()?)?;
    let (down_tx, down) = mpsc::channel();
    thread::scope(|scope| {
        scope.spawn(|| {
            let _ = down_tx.send(bench.core.shutdown());
        });
    });
    ensure!(down.recv_timeout(WAIT)?);
    let refused = bump(&session, ticket(&bench, &fresh, id), &effect()?);
    ensure!(refused.is_err(), "{refused:?}");
    ensure!(count(&effects) == 0);
    Ok(())
}

/// Test 7: The payload, the target, the effect, the action or the feature differs from the
/// preview: refused, and the ticket is spent.
#[test]
fn o12_07_a_changed_payload_or_target_after_the_preview_is_refused() -> anyhow::Result<()> {
    let bench = Bench::ready(WINDOW_FEATURE)?;
    let (session, effects) = opened(&bench)?;
    let token = bench.token(WINDOW_FEATURE)?;
    let changed = [
        Operation::new(
            "test.effect",
            "fake window hwnd=0x10 pid=8 class=Notepad".to_owned(),
            "count one effect".to_owned(),
        )?,
        Operation::new(
            "test.effect",
            "fake window hwnd=0x10 pid=7 class=Notepad".to_owned(),
            "count two effects".to_owned(),
        )?,
    ];
    let mismatch = Err(PlatformError::Unconfirmed(ConfirmationError::Mismatch));
    for operation in changed {
        let id = bench.confirm(&token, effect()?)?;
        ensure!(bump(&session, ticket(&bench, &token, id), &operation) == mismatch);
        let replay = bump(&session, ticket(&bench, &token, id), &effect()?);
        ensure!(replay == Err(PlatformError::Unconfirmed(ConfirmationError::Unknown)));
    }

    // Another action of the same feature with the `open` ticket: spent on the mismatch.
    let id = bench.confirm(&token, effect()?)?;
    let pin = bench.token_with(WINDOW_FEATURE, "pin", None)?;
    ensure!(bump(&session, ticket(&bench, &pin, id), &effect()?) == mismatch);
    ensure!(count(&effects) == 0);
    // Another feature's token never reaches the ticket: this session is the window feature's.
    bench.enable(105, true)?;
    let (own, other) = (bench.token(WINDOW_FEATURE)?, bench.token(105)?);
    let id = bench.confirm(&own, effect()?)?;
    ensure!(bump(&session, ticket(&bench, &other, id), &effect()?) == mismatch);
    // The foreign caller did not spend it; its own token runs it once.
    bump(&session, ticket(&bench, &own, id), &effect()?)?;
    ensure!(count(&effects) == 1);

    // A payload that changed after the preview (media session ids).
    let media = Bench::ready(1)?;
    let session_token = |id: &str| media.token_with(1, "play", Some(json!({ "sessionId": id })));
    let (spotify, browser) = (session_token("spotify")?, session_token("browser")?);
    let id = media.confirm(&spotify, effect()?)?;
    let swapped = media.core.consume_confirmation(&browser, id, &effect()?);
    ensure!(swapped.err() == Some(ConfirmationError::Mismatch));
    Ok(())
}

/// Test 8: A ticket replayed after its operation succeeded, or after the adapter failed, is
/// refused: a spent ticket never becomes reusable.
#[test]
fn o12_08_a_ticket_replayed_after_success_or_failure_is_refused() -> anyhow::Result<()> {
    let bench = Bench::ready(WINDOW_FEATURE)?;
    let (session, effects) = opened(&bench)?;
    let token = bench.token(WINDOW_FEATURE)?;
    let unknown = Err(PlatformError::Unconfirmed(ConfirmationError::Unknown));

    let id = bench.confirm(&token, effect()?)?;
    bump(&session, ticket(&bench, &token, id), &effect()?)?;
    ensure!(bump(&session, ticket(&bench, &token, id), &effect()?) == unknown);
    ensure!(count(&effects) == 1);

    let id = bench.confirm(&token, effect()?)?;
    let failed: Result<(), PlatformError> =
        session.confirmed(ticket(&bench, &token, id), &effect()?, |_| {
            Err(PlatformError::Os {
                api: "Fake",
                code: 5,
            })
        });
    ensure!(failed.is_err());
    ensure!(bump(&session, ticket(&bench, &token, id), &effect()?) == unknown);
    ensure!(count(&effects) == 1);

    // From several threads after success: still nothing.
    let id = bench.confirm(&token, effect()?)?;
    bump(&session, ticket(&bench, &token, id), &effect()?)?;
    let start = Barrier::new(4);
    let replays = thread::scope(|scope| {
        let handles: Vec<_> = (0..4)
            .map(|_| {
                scope.spawn(|| {
                    start.wait();
                    bump(&session, ticket(&bench, &token, id), &effect().ok()?).ok()
                })
            })
            .collect();
        handles
            .into_iter()
            .filter_map(|handle| handle.join().ok().flatten())
            .count()
    });
    ensure!(replays == 0 && count(&effects) == 2);
    ensure!(session.close(&bench.core) == Completion::Confirmed);
    Ok(())
}

// --- R1 T2-03: consumption and admission, on the public path ---

/// What a case applies in the gap.
type Change = fn(&Bench) -> anyhow::Result<()>;
/// What a case expects of the call.
type Expect = fn(&Result<(), PlatformError>) -> bool;

/// Runs one confirmed call whose thread stops between the consumption of its ticket and its
/// admission, applies `change` there, then lets it go on. Returns its result, the effect
/// count and the admissions still counted afterwards.
fn across_the_gap(change: Change) -> anyhow::Result<(Result<(), PlatformError>, usize, usize)> {
    let bench = Bench::ready(WINDOW_FEATURE)?;
    let (session, effects) = opened(&bench)?;
    let token = bench.token(WINDOW_FEATURE)?;
    let operation = effect()?;
    let id = bench.confirm(&token, operation.clone())?;
    let (entered_tx, entered) = mpsc::channel();
    let (resume_tx, resume) = mpsc::channel::<()>();
    let result = thread::scope(|scope| -> anyhow::Result<_> {
        let call = scope.spawn(|| {
            after_consume::install(move || {
                let _ = entered_tx.send(());
                let _ = resume.recv_timeout(WAIT);
            });
            bump(&session, ticket(&bench, &token, id), &operation)
        });
        // The ticket is spent and the core lock released; nothing is admitted yet.
        entered.recv_timeout(WAIT)?;
        let changed = change(&bench);
        resume_tx.send(())?;
        changed?;
        call.join()
            .map_err(|_| anyhow::anyhow!("the call panicked"))
    })?;
    Ok((result, count(&effects), bench.core.admitted()))
}

/// Opens a second session of the window feature whose release stays unconfirmed, and closes
/// it: the core lists a `Pending` cleanup and the lifecycle gate is closed.
fn leave_a_pending_cleanup(bench: &Bench) -> anyhow::Result<()> {
    let flaky = open_as(
        &bench.core,
        &bench.token(WINDOW_FEATURE)?,
        Capability::WindowControl,
        release_flaky,
        || {
            Ok(Flaky {
                settle: Arc::new(AtomicBool::new(false)),
            })
        },
    )?;
    ensure!(flaky.close(&bench.core) == Completion::Unconfirmed);
    ensure!(bench.core.unsettled() == [(WINDOW_FEATURE, Cleanup::Pending)]);
    Ok(())
}

fn is_stale(result: &Result<(), PlatformError>) -> bool {
    *result == Err(PlatformError::Unconfirmed(ConfirmationError::StalePolicy))
}

fn is_stopped(result: &Result<(), PlatformError>) -> bool {
    *result == Err(PlatformError::Stopped)
}

fn is_gated(result: &Result<(), PlatformError>) -> bool {
    matches!(
        result,
        Err(PlatformError::Unconfirmed(ConfirmationError::Denied(
            DispatchError::ServiceUnavailable { .. }
        )))
    )
}

#[test]
fn r1_t2_03_a_change_between_consumption_and_admission_refuses_the_call() -> anyhow::Result<()> {
    // Control: nothing changes in the gap, so the call runs once.
    let (result, effects, admitted) = across_the_gap(|_| Ok(()))?;
    ensure!(
        result.is_ok() && effects == 1 && admitted == 0,
        "{result:?}"
    );

    let cases: [(&str, Change, Expect); 7] = [
        ("cleanup pending", leave_a_pending_cleanup, is_gated),
        (
            "shutdown",
            |bench| {
                bench.core.shutdown();
                Ok(())
            },
            is_stopped,
        ),
        (
            "consent revoked",
            |bench| {
                bench
                    .core
                    .set_consent(PermissionKind::WindowsSystemControl, false);
                Ok(())
            },
            is_stopped,
        ),
        (
            "feature disabled",
            |bench| bench.enable(WINDOW_FEATURE, false),
            is_stopped,
        ),
        ("safe mode", Bench::enter_safe_mode, is_stopped),
        (
            "unrelated consent granted",
            |bench| {
                bench.core.set_consent(PermissionKind::Camera, true);
                Ok(())
            },
            is_stale,
        ),
        (
            "another feature enabled",
            |bench| bench.enable(105, true),
            is_stale,
        ),
    ];
    for (name, change, expected) in cases {
        let (result, effects, admitted) = across_the_gap(change)?;
        ensure!(expected(&result), "{name}: {result:?}");
        ensure!(effects == 0 && admitted == 0, "{name}: {effects} effects");
    }
    Ok(())
}

/// A permit taken before the gate closes is an operation in flight: a stop that comes then
/// waits for the call, which completes, and the cleanup follows it (D-077).
#[test]
fn r1_t2_03_a_stop_after_the_permit_finds_the_call_in_flight() -> anyhow::Result<()> {
    let bench = Bench::ready(WINDOW_FEATURE)?;
    let (session, effects) = opened(&bench)?;
    let token = bench.token(WINDOW_FEATURE)?;
    let operation = effect()?;
    let id = bench.confirm(&token, operation.clone())?;
    let (inside_tx, inside) = mpsc::channel();
    let (resume_tx, resume) = mpsc::channel::<()>();
    let (on, by, with) = (&session, &bench, &token);
    let doing = &operation;
    thread::scope(|scope| -> anyhow::Result<()> {
        let call = scope.spawn(move || {
            on.confirmed(ticket(by, with, id), doing, move |effects| {
                let _ = inside_tx.send(());
                let _ = resume.recv_timeout(WAIT);
                effects.count.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })
        });
        inside.recv_timeout(WAIT)?;
        ensure!(bench.core.admitted() == 1);
        let revoke = scope.spawn(|| {
            bench
                .core
                .set_consent(PermissionKind::WindowsSystemControl, false)
        });
        resume_tx.send(())?;
        let result = call
            .join()
            .map_err(|_| anyhow::anyhow!("the call panicked"))?;
        ensure!(result.is_ok(), "{result:?}");
        ensure!(revoke.join().map_err(|_| anyhow::anyhow!("panicked"))?);
        Ok(())
    })?;
    ensure!(count(&effects) == 1 && session.is_stopped());
    ensure!(session.completion() == Some(Completion::Confirmed));
    ensure!(bench.core.admitted() == 0);
    Ok(())
}

/// Shutdown is not complete while a permit lives, admits nothing new, and its waiter returns
/// once the permit is gone.
#[test]
fn r1_t2_03_a_live_permit_holds_shutdown_and_nothing_new_is_admitted() -> anyhow::Result<()> {
    let bench = Bench::ready(WINDOW_FEATURE)?;
    let token = bench.token(WINDOW_FEATURE)?;
    let operation = effect()?;
    let first = bench.confirm(&token, operation.clone())?;
    let second = bench.confirm(&token, operation.clone())?;
    let admitted_stamp = bench.core.consume_confirmation(&token, first, &operation)?;
    let late_stamp = bench
        .core
        .consume_confirmation(&token, second, &operation)?;
    let permit = bench
        .core
        .admit_confirmed(&token, admitted_stamp, &operation)?;
    ensure!(bench.core.admitted() == 1);
    ensure!(
        !bench.core.shutdown(),
        "shutdown counted complete with a live permit"
    );
    let late = bench.core.admit_confirmed(&token, late_stamp, &operation);
    ensure!(late.err() == Some(ConfirmationError::StalePolicy));
    thread::scope(|scope| -> anyhow::Result<()> {
        let waiter = scope.spawn(|| bench.core.shutdown_and_wait());
        drop(permit);
        let left = waiter
            .join()
            .map_err(|_| anyhow::anyhow!("the waiter panicked"))?;
        ensure!(left.is_empty(), "{left:?}");
        Ok(())
    })?;
    ensure!(bench.core.admitted() == 0 && bench.core.shutdown());
    Ok(())
}

/// The stamp names one operation; an admission for another one is refused.
#[test]
fn r1_t2_03_a_stamp_admits_only_its_own_operation() -> anyhow::Result<()> {
    let bench = Bench::ready(WINDOW_FEATURE)?;
    let token = bench.token(WINDOW_FEATURE)?;
    let operation = effect()?;
    let id = bench.confirm(&token, operation.clone())?;
    let stamp = bench.core.consume_confirmation(&token, id, &operation)?;
    let other = Operation::new(
        "test.effect",
        "fake window hwnd=0x20 pid=7 class=Notepad".to_owned(),
        "count one effect".to_owned(),
    )?;
    let refused = bench.core.admit_confirmed(&token, stamp, &other);
    ensure!(refused.err() == Some(ConfirmationError::Mismatch));
    ensure!(bench.core.admitted() == 0);
    Ok(())
}
