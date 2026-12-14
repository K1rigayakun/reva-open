//! SAFE-001 (name matching) and SAFE-003 (state machine) unit tests. No OS, no clock.

use std::time::Duration;

use anyhow::ensure;

use super::*;

const fn secs(seconds: u64) -> Duration {
    Duration::from_secs(seconds)
}

fn detected() -> Observation {
    Observation::Detected("VALORANT-Win64-Shipping.exe".to_owned())
}

/// Clear reports every poll from `from` until the machine is `Inactive`; returns that time.
fn release(machine: &mut SafeModeMachine, from: Duration) -> Duration {
    let mut at = from;
    machine.observe(at, at, Observation::Clear);
    while machine.phase() != SafeModePhase::Inactive {
        at += POLL_INTERVAL;
        machine.observe(at, at, Observation::Clear);
    }
    at
}

#[test]
fn safe_mode_name_only_detection_compares_whole_executable_names() -> anyhow::Result<()> {
    let running = |names: &[&str]| detect(names, DEFAULT_TRIGGERS);
    ensure!(running(&["explorer.exe", "VALORANT-Win64-Shipping.exe"]) == detected());
    // Windows file names are case-insensitive; the configured spelling is what is reported.
    ensure!(running(&["valorant-win64-shipping.EXE"]) == detected());

    // The launcher, the Riot client and the anti-cheat names are not the game (doc 02, 06).
    ensure!(
        running(&[
            "RiotClientServices.exe",
            "VALORANT.exe",
            "vgc.exe",
            "vgk.sys"
        ]) == Observation::Clear
    );
    // Whole name only: no prefix, suffix, substring or path matching.
    for near_miss in [
        "VALORANT-Win64-Shipping.exe.bak",
        "notVALORANT-Win64-Shipping.exe",
        "VALORANT-Win64-Shipping",
        r"C:\Games\VALORANT-Win64-Shipping.exe",
        " VALORANT-Win64-Shipping.exe",
        "",
    ] {
        ensure!(running(&[near_miss]) == Observation::Clear, "{near_miss}");
    }
    ensure!(running(&[]) == Observation::Clear);
    // Nothing configured, nothing detected. The first configured trigger that runs wins.
    ensure!(detect(&["a.exe"], &[] as &[&str]) == Observation::Clear);
    ensure!(
        detect(&["b.exe", "a.exe"], &["A.exe", "B.exe"])
            == Observation::Detected("A.exe".to_owned())
    );
    Ok(())
}

#[test]
fn safe_mode_restore_starts_closed_and_opens_only_on_stable_fresh_reports() -> anyhow::Result<()> {
    let mut machine = SafeModeMachine::new();
    ensure!(machine.phase() == SafeModePhase::Active);
    ensure!(machine.trigger() == SafeModeTrigger::Startup);

    // Clear reports do nothing until they span RELEASE_STABLE.
    ensure!(!machine.observe(secs(10), secs(10), Observation::Clear));
    ensure!(!machine.observe(secs(12), secs(12), Observation::Clear));
    ensure!(!machine.observe(secs(14), secs(14), Observation::Clear));
    ensure!(machine.phase() == SafeModePhase::Active);
    // Stable: one cleanup step, still closed.
    ensure!(machine.observe(secs(16), secs(16), Observation::Clear));
    ensure!(machine.phase() == SafeModePhase::Restoring);
    ensure!(machine.trigger() == SafeModeTrigger::Cleared);
    // The step after that opens. Never both in one report.
    ensure!(machine.observe(secs(18), secs(18), Observation::Clear));
    ensure!(machine.phase() == SafeModePhase::Inactive);
    // Restore is idempotent: more clear reports change nothing.
    ensure!(!machine.observe(secs(20), secs(20), Observation::Clear));
    ensure!(!machine.observe(secs(22), secs(22), Observation::Clear));
    ensure!(machine.phase() == SafeModePhase::Inactive);
    Ok(())
}

#[test]
fn safe_mode_restore_enter_is_immediate_and_idempotent() -> anyhow::Result<()> {
    let mut machine = SafeModeMachine::new();
    let open_at = release(&mut machine, secs(1));

    ensure!(machine.observe(open_at + secs(2), open_at + secs(2), detected()));
    ensure!(machine.phase() == SafeModePhase::Active);
    ensure!(machine.trigger() == SafeModeTrigger::Process);
    ensure!(machine.process() == Some("VALORANT-Win64-Shipping.exe"));
    // The same report again is not a change.
    ensure!(!machine.observe(open_at + secs(4), open_at + secs(4), detected()));
    // A different reason for the same phase is.
    ensure!(machine.observe(
        open_at + secs(6),
        open_at + secs(6),
        Observation::Unavailable
    ));
    ensure!(machine.trigger() == SafeModeTrigger::DetectorUnavailable);
    ensure!(machine.process().is_none());
    Ok(())
}

#[test]
fn safe_mode_restore_reentry_restarts_the_stability_window() -> anyhow::Result<()> {
    let mut machine = SafeModeMachine::new();
    // The game flickers back before the window is over: the window starts again.
    machine.observe(secs(10), secs(10), Observation::Clear);
    machine.observe(secs(14), secs(14), Observation::Clear);
    ensure!(machine.observe(secs(15), secs(15), detected()));
    machine.observe(secs(16), secs(16), Observation::Clear);
    ensure!(!machine.observe(secs(20), secs(20), Observation::Clear));
    ensure!(machine.phase() == SafeModePhase::Active);
    ensure!(machine.observe(secs(22), secs(22), Observation::Clear));
    ensure!(machine.phase() == SafeModePhase::Restoring);

    // Re-entry during the cleanup step closes at once and needs a full window again.
    ensure!(machine.observe(secs(23), secs(23), detected()));
    ensure!(machine.phase() == SafeModePhase::Active);
    ensure!(!machine.observe(secs(24), secs(24), Observation::Clear));
    ensure!(!machine.observe(secs(29), secs(29), Observation::Clear));
    ensure!(machine.observe(secs(30), secs(30), Observation::Clear));
    ensure!(machine.phase() == SafeModePhase::Restoring);
    ensure!(machine.observe(secs(32), secs(32), Observation::Clear));
    ensure!(machine.phase() == SafeModePhase::Inactive);
    Ok(())
}

#[test]
fn safe_mode_restore_drops_stale_and_duplicate_reports() -> anyhow::Result<()> {
    let mut machine = SafeModeMachine::new();
    ensure!(machine.observe(secs(50), secs(50), detected()));
    // A clear report taken before the detection arrives late: it must not start a release.
    for late in [secs(10), secs(49), secs(50)] {
        ensure!(!machine.observe(late, late, Observation::Clear));
    }
    ensure!(!machine.observe(
        secs(50) + RELEASE_STABLE,
        secs(50) + RELEASE_STABLE,
        Observation::Clear
    ));
    ensure!(
        machine.phase() == SafeModePhase::Active,
        "the window starts at the first fresh clear report, not at a stale one"
    );

    let open_at = release(&mut machine, secs(60));
    // A stale detection is dropped as well: the newer clear report already superseded it.
    ensure!(!machine.observe(
        open_at.saturating_sub(secs(1)),
        open_at.saturating_sub(secs(1)),
        detected()
    ));
    ensure!(machine.phase() == SafeModePhase::Inactive);
    Ok(())
}

#[test]
fn safe_mode_restore_closes_again_when_the_detector_goes_quiet() -> anyhow::Result<()> {
    let mut machine = SafeModeMachine::new();
    // Closed already: a quiet detector changes nothing, and nothing opens without reports.
    ensure!(!machine.expire(secs(1_000)));
    ensure!(machine.trigger() == SafeModeTrigger::Startup);

    let open_at = release(&mut machine, secs(1_000));
    ensure!(!machine.expire(open_at + STALE_AFTER));
    ensure!(machine.expire(open_at + STALE_AFTER + Duration::from_millis(1)));
    ensure!(machine.phase() == SafeModePhase::Active);
    ensure!(machine.trigger() == SafeModeTrigger::DetectionStale);
    // Expiring twice is one change.
    ensure!(!machine.expire(open_at + secs(100)));

    // The cleanup step expires the same way.
    let mut machine = SafeModeMachine::new();
    machine.observe(secs(0), secs(0), Observation::Clear);
    machine.observe(RELEASE_STABLE, RELEASE_STABLE, Observation::Clear);
    ensure!(machine.phase() == SafeModePhase::Restoring);
    ensure!(machine.expire(RELEASE_STABLE + STALE_AFTER + secs(1)));
    ensure!(machine.phase() == SafeModePhase::Active);
    Ok(())
}

#[test]
fn safe_mode_restore_block_closes_whatever_was_reported() -> anyhow::Result<()> {
    let mut machine = SafeModeMachine::new();
    let open_at = release(&mut machine, secs(1));
    // Blocking at the very timestamp of the last report still closes.
    ensure!(machine.block(open_at, SafeModeTrigger::DetectorUnavailable));
    ensure!(machine.phase() == SafeModePhase::Active);
    // A scan that was already running when the block happened is dropped.
    ensure!(!machine.observe(open_at, open_at, Observation::Clear));
    ensure!(!machine.block(open_at + secs(1), SafeModeTrigger::DetectorUnavailable));
    // After the block, the full window applies again.
    ensure!(!machine.observe(open_at + secs(2), open_at + secs(2), Observation::Clear));
    ensure!(machine.observe(
        open_at + secs(2) + RELEASE_STABLE,
        open_at + secs(2) + RELEASE_STABLE,
        Observation::Clear
    ));
    ensure!(machine.phase() == SafeModePhase::Restoring);
    Ok(())
}
