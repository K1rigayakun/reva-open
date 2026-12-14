//! SAFE-002 and SAFE-003 against the real Windows process list. Ignored by default: the
//! test starts a child process and takes about 15 seconds of real time. Run it through
//! `tools/run_safe_mode_native.ps1` (see `tests/windows-integration/SAFE_MODE_RUNBOOK.md`).
//!
//! The probe is this test binary copied under another name. It is not a game and is not
//! named like one; the trigger list of this test contains only the probe's name.

use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::Instant;

use anyhow::{Context as _, bail, ensure};
use serde_json::json;

use super::super::*;
use crate::platform::windows::process;
use crate::policy::safe_mode::RELEASE_STABLE;
use crate::services::system_hardware::game_detection::Detector;

const CHILD_ENV: &str = "REVA_SAFE_PROBE_CHILD";
const CHILD_TEST: &str = "app::tests::native::safe_native_probe_child";
/// Faster than production's two seconds, so the latency numbers show the detector's own cost.
const PROBE_INTERVAL: Duration = Duration::from_millis(250);
/// Hard-off feature used as the running capability (cursor jail, `windows_system_control`).
const HARD_OFF_FEATURE: u16 = 113;

/// The probe process: sleeps when spawned by the test below, does nothing otherwise.
#[test]
#[ignore = "helper process of safe_native_probe_process_drives_safe_mode"]
fn safe_native_probe_child() {
    if std::env::var_os(CHILD_ENV).is_some() {
        thread::sleep(Duration::from_secs(120));
    }
}

fn wait_for(what: &str, limit: Duration, done: impl Fn() -> bool) -> anyhow::Result<Duration> {
    let started = Instant::now();
    while !done() {
        if started.elapsed() > limit {
            bail!("timed out after {limit:?} waiting for {what}");
        }
        thread::sleep(Duration::from_millis(20));
    }
    Ok(started.elapsed())
}

fn blocked(core: &AppCore) -> bool {
    core.runtime().policy.safe_mode_active
}

#[test]
#[ignore = "native; run through tools/run_safe_mode_native.ps1"]
fn safe_native_probe_process_drives_safe_mode() -> anyhow::Result<()> {
    let core = Arc::new(AppCore::new(Registry::load_embedded()?));
    core.set_consent(PermissionKind::WindowsSystemControl, true);
    core.update_setting(
        json!({ "kind": "feature-enabled", "featureId": HARD_OFF_FEATURE, "enabled": true }),
    )?;

    let own = std::env::current_exe()?;
    let probe_name = format!("reva-safe-probe-{}.exe", std::process::id());
    // Next to the test binary, so the copy resolves the same DLLs.
    let probe_path = own.with_file_name(&probe_name);
    std::fs::copy(&own, &probe_path).context("failed to copy the probe executable")?;

    let reporter = Arc::clone(&core); // the detector thread's handle to the core
    let mut detector = Detector::spawn(
        process::executable_names,
        vec![probe_name.clone()], // the detector owns its trigger list
        PROBE_INTERVAL,
        move |scan| reporter.detect_with(scan),
    )?;
    let mut child = None;
    let outcome = (|| {
        // 1. No probe running: Safe Mode releases after the stability window.
        let released = wait_for("the first release", Duration::from_secs(30), || {
            !blocked(&core)
        })?;
        ensure!(released >= RELEASE_STABLE);

        // 2. A hard-off capability is running.
        let cancelled = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&cancelled);
        let token = {
            let runtime = core.runtime();
            authorize(
                &core.registry,
                &runtime.enabled,
                &runtime.policy,
                DispatchFeatureRequest {
                    feature_id: u32::from(HARD_OFF_FEATURE),
                    action: "open".to_owned(),
                    payload: None,
                    request_id: "native".to_owned(),
                },
            )?
        };
        core.acquire(&token, move || {
            counter.fetch_add(1, Ordering::Relaxed);
            Cleanup::Confirmed
        })?
        .start(|| Ok(()))?;

        // 3. The probe starts: detected by name, capability cancelled, dispatcher closed.
        let spawned = Instant::now();
        child = Some(
            Command::new(&probe_path)
                .args(["--ignored", "--exact", CHILD_TEST])
                .env(CHILD_ENV, "1")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .context("failed to start the probe process")?,
        );
        wait_for("Safe Mode to enter", Duration::from_secs(20), || {
            cancelled.load(Ordering::Relaxed) == 1
        })?;
        let entered = spawned.elapsed();
        let (machine, running) = {
            let runtime = core.runtime();
            // owned copies, so the checks below run without the lock
            (
                runtime.safe_mode.clone(),
                runtime.leases.feature_ids().count(),
            )
        };
        ensure!(machine.phase() == SafeModePhase::Active);
        ensure!(machine.trigger() == SafeModeTrigger::Process);
        ensure!(machine.process() == Some(probe_name.as_str()));
        ensure!(running == 0);
        ensure!(core.acquire(&token, || Cleanup::Confirmed).is_err());

        // 4. The probe exits: stable window, cleanup step, open. Nothing restarts.
        if let Some(mut probe) = child.take() {
            probe.kill().context("failed to stop the probe process")?;
            probe.wait()?;
        }
        let killed = Instant::now();
        wait_for("Safe Mode to release", Duration::from_secs(30), || {
            !blocked(&core)
        })?;
        let restored = killed.elapsed();
        ensure!(restored >= RELEASE_STABLE);
        ensure!(cancelled.load(Ordering::Relaxed) == 1);
        ensure!(core.runtime().leases.feature_ids().next().is_none());

        println!(
            "SAFE-NATIVE {}",
            json!({
                "test": "probe",
                "pollMillis": PROBE_INTERVAL.as_millis(),
                "firstReleaseMillis": released.as_millis(),
                "enterMillis": entered.as_millis(),
                "restoreMillis": restored.as_millis(),
            })
        );
        Ok(())
    })();

    detector.stop();
    if let Some(mut probe) = child {
        let _ = probe.kill();
        let _ = probe.wait();
    }
    let _ = std::fs::remove_file(&probe_path);
    outcome
}
