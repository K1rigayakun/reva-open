//! SAFE-001: the detector thread with a simulated process inventory.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use anyhow::{Context as _, ensure};

use super::*;

const WAIT: Duration = Duration::from_secs(30);

#[test]
fn safe_mode_name_only_detector_scans_only_when_the_pass_lets_it() -> anyhow::Result<()> {
    let reads = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&reads);
    let mut inventory = [
        Some(vec!["explorer.exe".to_owned()]),
        Some(vec!["explorer.exe".to_owned(), "PROBE.EXE".to_owned()]),
        None,
    ]
    .into_iter();
    let (reports, received) = mpsc::channel();
    let mut passes = 0_u32;
    let mut detector = Detector::spawn(
        move || {
            counted.fetch_add(1, Ordering::Relaxed);
            inventory.next().flatten()
        },
        vec!["probe.exe".to_owned()],
        Duration::from_millis(1),
        move |scan| {
            passes += 1;
            // The first two passes stand for "detection is not allowed": the core does not
            // call the scan, so the process list is never read.
            let report = (passes > 2).then(scan);
            let _ = reports.send(report);
        },
    )?;

    let mut seen = Vec::new();
    while seen.len() < 5 {
        seen.push(
            received
                .recv_timeout(WAIT)
                .context("the detector stalled")?,
        );
    }
    detector.stop();
    // Stopping twice is harmless, and the thread is gone: no report after the join.
    detector.stop();
    while received.try_recv().is_ok() {}
    ensure!(received.recv_timeout(Duration::from_millis(50)).is_err());

    ensure!(
        seen == [
            None,
            None,
            Some(Observation::Clear),
            Some(Observation::Detected("probe.exe".to_owned())),
            // An unreadable process list is never reported as clear.
            Some(Observation::Unavailable),
        ],
        "{seen:?}"
    );
    ensure!(reads.load(Ordering::Relaxed) >= 3);
    Ok(())
}
