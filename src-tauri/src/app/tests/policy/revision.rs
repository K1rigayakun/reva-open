//! F-05 R1 deterministic regressions. Manual clock and synthetic resources only.
use super::*;
use crate::services::system_hardware::game_detection::Detector;

const WAIT: Duration = Duration::from_secs(5);

#[test]
fn r1_b1_gap_restarts_stability() -> anyhow::Result<()> {
    let h = Harness::new()?;
    h.core
        .set_consent(PermissionKind::WindowsSystemControl, true);
    h.report(Observation::Clear)?;
    h.advance(Duration::from_secs(100))?;
    h.core.observe(h.core.now(), Observation::Clear);
    ensure!(h.phase() == SafeModePhase::Active);
    Ok(())
}

#[test]
fn r1_b1_old_ordered_reports_cannot_restore() -> anyhow::Result<()> {
    let h = Harness::new()?;
    h.core
        .set_consent(PermissionKind::WindowsSystemControl, true);
    h.advance(Duration::from_secs(100))?;
    for seconds in [2, 4, 6, 8, 10] {
        h.core
            .observe(Duration::from_secs(seconds), Observation::Clear);
        ensure!(h.phase() == SafeModePhase::Active);
    }
    Ok(())
}

#[test]
fn r1_b2_reentrant_flush_waits_for_cleanup() -> anyhow::Result<()> {
    let h = Harness::new()?;
    h.prepare(158)?;
    h.leave_safe_mode()?;
    let core = Arc::clone(&h.core);
    let seen = Arc::clone(&h.seen);
    let early = Arc::new(AtomicUsize::new(0));
    let observed = Arc::clone(&early);
    h.core
        .acquire(&h.token(158)?, move || {
            let _ = core.dispatch(request(1));
            observed.store(
                seen.lock().unwrap_or_else(PoisonError::into_inner).len(),
                Ordering::SeqCst,
            );
            Cleanup::Confirmed
        })?
        .start(|| Ok(()))?;
    h.drain();
    h.core.set_consent(PermissionKind::Camera, false);
    ensure!(
        count(&early) == 0,
        "stop event delivered from inside cleanup"
    );
    ensure!(!h.drain().is_empty());
    Ok(())
}

#[test]
fn r1_b4_shutdown_is_terminal() -> anyhow::Result<()> {
    let h = Harness::new()?;
    let token = h.token(1)?;
    h.core.shutdown();
    ensure!(h.core.acquire(&token, || Cleanup::Confirmed).is_err());
    h.core.shutdown();
    Ok(())
}

#[test]
fn r1_b1_expired_or_future_report_closes_an_open_gate() -> anyhow::Result<()> {
    for future in [false, true] {
        let h = Harness::new()?;
        h.prepare(158)?;
        h.leave_safe_mode()?;
        let (_, cancelled) = h.start(158)?;
        let at = h.core.now() + Duration::from_secs(1);
        if !future {
            h.advance(Duration::from_secs(100))?;
        }
        h.core.observe(at, Observation::Clear);
        ensure!(h.phase() == SafeModePhase::Active && count(&cancelled) == 1);
    }
    Ok(())
}

fn watchdog_stall(block_scan: bool) -> anyhow::Result<()> {
    let h = Harness::new()?;
    h.prepare(158)?;
    h.leave_safe_mode()?;
    let (_, cancelled) = h.start(158)?;
    let (entered, entry) = mpsc::channel();
    let (resume, resume_rx) = mpsc::channel();
    let scanner_core = Arc::clone(&h.core);
    let scanner = thread::spawn(move || {
        scanner_core.detect_with(|| {
            let _ = entered.send(());
            if block_scan {
                let _ = resume_rx.recv_timeout(WAIT);
            }
            Observation::Clear
        });
    });
    entry.recv_timeout(WAIT)?;
    let scanner = if block_scan {
        Some(scanner)
    } else {
        ensure!(scanner.join().is_ok());
        None
    };
    // The production worker receives an injected scheduling signal; time itself is manual.
    let (tick, ticks) = mpsc::channel();
    let (done, completed) = mpsc::channel();
    let core = Arc::clone(&h.core);
    let mut watchdog = Detector::spawn_watchdog(Duration::from_secs(3600), move || {
        if ticks.recv_timeout(WAIT).is_ok() {
            core.expire_detection();
            let _ = done.send(());
        }
    })?;
    h.advance(Duration::from_secs(10))?;
    tick.send(())?;
    completed.recv_timeout(WAIT)?;
    let cancelled_before_scan_returned = count(&cancelled);
    let _ = resume.send(());
    if let Some(scanner) = scanner {
        ensure!(scanner.join().is_ok());
    }
    watchdog.stop();
    ensure!(cancelled_before_scan_returned == 1);
    ensure!(h.phase() == SafeModePhase::Active && h.running().is_empty());
    Ok(())
}

#[test]
fn r1_b1_watchdog_expires_without_requests() -> anyhow::Result<()> {
    watchdog_stall(false)
}

#[test]
fn r1_b1_watchdog_expires_during_blocked_scan() -> anyhow::Result<()> {
    watchdog_stall(true)
}

#[test]
fn r1_b2_blocked_cleanup_holds_events_and_restart() -> anyhow::Result<()> {
    let h = Harness::new()?;
    h.prepare(158)?;
    h.leave_safe_mode()?;
    let (entered, entry) = mpsc::channel();
    let (resume, resumed) = mpsc::channel();
    h.core
        .acquire(&h.token(158)?, move || {
            let _ = entered.send(());
            let _ = resumed.recv_timeout(WAIT);
            Cleanup::Confirmed
        })?
        .start(|| Ok(()))?;
    h.drain();
    let core = Arc::clone(&h.core);
    let revoke =
        thread::spawn(move || core.set_consent(PermissionKind::WindowsSystemControl, false));
    entry.recv_timeout(WAIT)?;
    h.core
        .set_consent(PermissionKind::WindowsSystemControl, true);
    for _ in 0..6 {
        h.report(Observation::Clear)?;
    }
    let closed = h.phase() == SafeModePhase::Active;
    // Force both public dispatch and direct bus flush while cleanup is still held.
    let _ = h.core.dispatch(request(1));
    h.core.events.flush();
    let no_early_event = h.drain().is_empty();
    let no_restart = h.core.acquire(&h.token(1)?, || Cleanup::Confirmed).is_err();
    resume.send(())?;
    ensure!(revoke.join().is_ok());
    ensure!(closed && no_early_event && no_restart);
    let delivered = h.drain();
    ensure!(!delivered.is_empty());
    ensure!(delivered.windows(2).all(|pair| match pair {
        [(a, _), (b, _)] => b.sequence == a.sequence + 1,
        _ => false,
    }));
    h.leave_safe_mode()?;
    h.start(158)?;
    Ok(())
}

#[test]
fn r1_b3_cancel_before_start_never_runs_resource() -> anyhow::Result<()> {
    let h = Harness::new()?;
    h.prepare(158)?;
    h.leave_safe_mode()?;
    let cancelled = Arc::clone(&h.cancelled);
    let permit = h.core.acquire(&h.token(158)?, move || {
        cancelled.fetch_add(1, Ordering::SeqCst);
        Cleanup::Confirmed
    })?;
    h.core.set_consent(PermissionKind::Camera, false);
    let running = AtomicUsize::new(0);
    ensure!(
        permit
            .start(|| {
                running.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })
            .is_err()
    );
    ensure!(count(&running) == 0 && count(&h.cancelled) == 1);
    Ok(())
}

fn cancel_during_start(shutdown: bool) -> anyhow::Result<()> {
    let h = Harness::new()?;
    h.prepare(158)?;
    h.leave_safe_mode()?;
    let token = h.token(158)?;
    h.drain();
    let (entered, entry) = mpsc::channel();
    let (resume, resumed) = mpsc::channel();
    let core = Arc::clone(&h.core);
    let running = Arc::new(AtomicUsize::new(0));
    let (resource, cleanup) = (Arc::clone(&running), Arc::clone(&running));
    let cancelled = Arc::clone(&h.cancelled);
    let startup = thread::spawn(move || -> anyhow::Result<bool> {
        let permit = core.acquire(&token, move || {
            cleanup.store(0, Ordering::SeqCst);
            cancelled.fetch_add(1, Ordering::SeqCst);
            Cleanup::Confirmed
        })?;
        Ok(permit
            .start(|| {
                resource.store(1, Ordering::SeqCst);
                entered.send(()).map_err(|e| e.to_string())?;
                resumed.recv_timeout(WAIT).map_err(|e| e.to_string())?;
                Ok(())
            })
            .is_err())
    });
    entry.recv_timeout(WAIT)?;
    let incomplete = if shutdown {
        !h.core.shutdown()
    } else {
        h.core.set_consent(PermissionKind::Camera, false);
        true
    };
    h.core.set_consent(PermissionKind::Camera, true);
    let held = count(&h.cancelled) == 0
        && h.drain().is_empty()
        && h.core.acquire(&h.token(1)?, || Cleanup::Confirmed).is_err();
    resume.send(())?;
    let rejected = startup
        .join()
        .map_err(|_| anyhow::anyhow!("startup worker panicked"))??;
    ensure!(incomplete && held && rejected);
    ensure!(count(&running) == 0 && count(&h.cancelled) == 1);
    ensure!(h.core.shutdown());
    ensure!(count(&h.cancelled) == 1);
    Ok(())
}

#[test]
fn r1_b3_revoke_during_start_cleans_after_start_returns() -> anyhow::Result<()> {
    cancel_during_start(false)
}

#[test]
fn r1_b4_shutdown_during_start_is_pending_until_cleanup() -> anyhow::Result<()> {
    cancel_during_start(true)
}

#[test]
fn r1_b3_failed_start_and_abandoned_permit_cleanup_once() -> anyhow::Result<()> {
    let h = Harness::new()?;
    let resource = Arc::new(AtomicUsize::new(0));
    for failed in [false, true] {
        let cancelled = Arc::clone(&h.cancelled);
        let cleanup = Arc::clone(&resource);
        let permit = h.core.acquire(&h.token(1)?, move || {
            cleanup.store(0, Ordering::SeqCst);
            cancelled.fetch_add(1, Ordering::SeqCst);
            Cleanup::Confirmed
        })?;
        if failed {
            ensure!(
                permit
                    .start(|| {
                        resource.store(1, Ordering::SeqCst);
                        Err("partial startup failed".to_owned())
                    })
                    .is_err()
            );
        } else {
            drop(permit);
        }
    }
    ensure!(count(&resource) == 0 && count(&h.cancelled) == 2 && h.running().is_empty());
    h.start(1)?;
    Ok(())
}

#[test]
fn r1_b3_startup_can_reenter_revoke_without_deadlock() -> anyhow::Result<()> {
    let h = Harness::new()?;
    h.prepare(158)?;
    h.leave_safe_mode()?;
    let cancelled = Arc::clone(&h.cancelled);
    let permit = h.core.acquire(&h.token(158)?, move || {
        cancelled.fetch_add(1, Ordering::SeqCst);
        Cleanup::Confirmed
    })?;
    let result = permit.start(|| {
        h.core.set_consent(PermissionKind::Camera, false);
        if count(&h.cancelled) != 0 {
            return Err("cleanup overtook startup".to_owned());
        }
        Ok(())
    });
    ensure!(matches!(result, Err(LeaseStartError::Cancelled)));
    ensure!(count(&h.cancelled) == 1 && h.running().is_empty());
    Ok(())
}

#[test]
fn r1_b4_shutdown_reentrant_and_later_inputs_cannot_reopen() -> anyhow::Result<()> {
    let h = Harness::new()?;
    let core = Arc::clone(&h.core);
    let token = h.token(1)?;
    let observed = Arc::new(AtomicUsize::new(0));
    let count_failed = Arc::clone(&observed);
    h.core
        .acquire(&token.clone(), move || {
            if core.acquire(&token, || Cleanup::Confirmed).is_err() && !core.shutdown() {
                count_failed.fetch_add(1, Ordering::SeqCst);
            }
            Cleanup::Confirmed
        })?
        .start(|| Ok(()))?;
    ensure!(h.core.shutdown());
    ensure!(count(&observed) == 1);
    ensure!(
        !h.core
            .set_consent(PermissionKind::WindowsSystemControl, true)
    );
    for _ in 0..6 {
        h.report(Observation::Clear)?;
    }
    ensure!(h.phase() == SafeModePhase::Active);
    ensure!(h.core.acquire(&h.token(1)?, || Cleanup::Confirmed).is_err());
    h.drain();
    ensure!(h.core.shutdown());
    ensure!(h.drain().is_empty());
    Ok(())
}

#[test]
fn r1_b3_b4_concurrent_acquire_and_stop_cannot_leave_a_resource_running() -> anyhow::Result<()> {
    for shutdown in [false, true] {
        for _ in 0..20 {
            let h = Harness::new()?;
            h.prepare(158)?;
            h.leave_safe_mode()?;
            let token = h.token(158)?;
            let barrier = Arc::new(std::sync::Barrier::new(2));
            let start_barrier = Arc::clone(&barrier);
            let running = Arc::new(AtomicUsize::new(0));
            let (resource, cleanup) = (Arc::clone(&running), Arc::clone(&running));
            let core = Arc::clone(&h.core);
            let worker = thread::spawn(move || {
                start_barrier.wait();
                if let Ok(permit) = core.acquire(&token, move || {
                    cleanup.store(0, Ordering::SeqCst);
                    Cleanup::Confirmed
                }) {
                    let _ = permit.start(|| {
                        resource.store(1, Ordering::SeqCst);
                        Ok(())
                    });
                }
            });
            barrier.wait();
            if shutdown {
                h.core.shutdown();
            } else {
                h.core.set_consent(PermissionKind::Camera, false);
            }
            ensure!(worker.join().is_ok());
            ensure!(count(&running) == 0 && h.running().is_empty());
        }
    }
    Ok(())
}

struct ReentrantDrop {
    core: Arc<AppCore>,
    observed: mpsc::Sender<bool>,
}

impl Drop for ReentrantDrop {
    fn drop(&mut self) {
        // A failed try_lock proves the former deadlock without leaving a hung test worker.
        let unlocked = self.core.runtime.try_lock().is_ok();
        if unlocked {
            let _ = self.core.settings_snapshot();
        }
        let _ = self.observed.send(unlocked);
    }
}

#[test]
fn r1_b2_b4_rejected_acquire_drops_captures_outside_runtime_lock() -> anyhow::Result<()> {
    for shutdown in [false, true] {
        let h = Harness::new()?;
        let token = h.token(1)?;
        if shutdown {
            h.core.shutdown();
        } else {
            h.enable(1, false)?;
        }
        let (observed, receive) = mpsc::channel();
        let capture = ReentrantDrop {
            core: Arc::clone(&h.core),
            observed,
        };
        // The callback owns the capture; it is dropped with the rejected callback.
        let cancel = move || {
            let _owned = &capture;
            Cleanup::Confirmed
        };
        ensure!(h.core.acquire(&token, cancel).is_err());
        ensure!(
            receive.recv_timeout(WAIT)?,
            "capture Drop ran under runtime lock"
        );
    }
    Ok(())
}

#[test]
fn r1_b1_clock_samples_are_inside_policy_critical_sections() -> anyhow::Result<()> {
    // A clock observation is a synchronization point: it must not precede lock acquisition.
    let owner = Arc::new(std::sync::OnceLock::<std::sync::Weak<AppCore>>::new());
    let owner_in_clock = Arc::clone(&owner);
    let outside = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&outside);
    let core = Arc::new(AppCore::with_clock(
        Registry::load_embedded()?,
        Box::new(move || {
            if let Some(core) = owner_in_clock.get().and_then(std::sync::Weak::upgrade) {
                if core.runtime.try_lock().is_ok() {
                    counted.fetch_add(1, Ordering::SeqCst);
                }
            }
            Duration::from_secs(100)
        }),
    ));
    ensure!(owner.set(Arc::downgrade(&core)).is_ok());
    core.set_consent(PermissionKind::WindowsSystemControl, true);
    core.update_setting(json!({"kind":"feature-enabled","featureId":1,"enabled":true}))?;
    core.detect_with(|| Observation::Clear);
    let token = {
        let runtime = core.runtime();
        authorize(
            &core.registry,
            &runtime.enabled,
            &runtime.policy,
            request(1),
        )?
    };
    core.acquire(&token, || Cleanup::Confirmed)?
        .start(|| Ok(()))?;
    let _ = core.dispatch(request(1));
    core.set_consent(PermissionKind::WindowsSystemControl, false);
    core.shutdown();
    ensure!(
        count(&outside) == 0,
        "freshness sampled before runtime lock"
    );
    Ok(())
}

#[test]
fn r1_b4_host_waits_for_startup_then_cleanup_completion() -> anyhow::Result<()> {
    let h = Harness::new()?;
    let core = Arc::clone(&h.core);
    let token = h.token(1)?;
    let (started, start_seen) = mpsc::channel();
    let (allow_start, start_gate) = mpsc::channel();
    let (cleaning, cleanup_seen) = mpsc::channel();
    let (allow_cleanup, cleanup_gate) = mpsc::channel();
    let startup = thread::spawn(move || -> anyhow::Result<()> {
        let result = core
            .acquire(&token, move || {
                let _ = cleaning.send(());
                let _ = cleanup_gate.recv_timeout(WAIT);
                Cleanup::Confirmed
            })?
            .start(|| {
                started.send(()).map_err(|e| e.to_string())?;
                start_gate.recv_timeout(WAIT).map_err(|e| e.to_string())?;
                Ok(())
            });
        ensure!(matches!(result, Err(LeaseStartError::Cancelled)));
        Ok(())
    });
    start_seen.recv_timeout(WAIT)?;
    ensure!(!h.core.shutdown());
    let host = Arc::clone(&h.core);
    let (exited, exit_seen) = mpsc::channel();
    let exit = thread::spawn(move || {
        host.shutdown_and_wait();
        let _ = exited.send(());
    });
    ensure!(exit_seen.recv_timeout(Duration::from_millis(100)).is_err());
    allow_start.send(())?;
    cleanup_seen.recv_timeout(WAIT)?;
    // Even a premature notification must not bypass the predicate loop.
    h.core.cleanup_done.notify_all();
    ensure!(exit_seen.recv_timeout(Duration::from_millis(100)).is_err());
    ensure!(h.core.acquire(&h.token(1)?, || Cleanup::Confirmed).is_err());
    allow_cleanup.send(())?;
    exit_seen.recv_timeout(WAIT)?;
    ensure!(exit.join().is_ok());
    startup
        .join()
        .map_err(|_| anyhow::anyhow!("startup worker panicked"))??;
    ensure!(h.core.shutdown() && h.running().is_empty());
    Ok(())
}
