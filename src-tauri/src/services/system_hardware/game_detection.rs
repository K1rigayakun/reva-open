//! Passive game detection for the Safe Mode engine (feature 135).
//!
//! A timer thread reads executable names and hands the result to the core. It compares names
//! and does nothing else: no process handles, no memory access, no hooks.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::policy::safe_mode::{Observation, detect};

/// Running detector thread. Dropping it without [`Detector::stop`] leaves the thread running.
#[derive(Debug)]
pub struct Detector {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Detector {
    /// Starts the detector. Every `interval` it calls `pass` with a scan closure; `pass`
    /// decides whether the scan may run (`AppCore::detect_with`). The scan calls `names` and
    /// compares the result with `triggers`; a failed read is `Observation::Unavailable`.
    ///
    /// # Errors
    /// Returns the OS error when the thread cannot be spawned.
    pub fn spawn(
        mut names: impl FnMut() -> Option<Vec<String>> + Send + 'static,
        triggers: Vec<String>,
        interval: Duration,
        mut pass: impl FnMut(&mut dyn FnMut() -> Observation) + Send + 'static,
    ) -> std::io::Result<Self> {
        Self::spawn_tick("reva-game-detector", interval, move || {
            pass(&mut || {
                names().map_or(Observation::Unavailable, |names| detect(&names, &triggers))
            });
        })
    }

    /// Independent expiry worker. It never waits for the process scanner.
    ///
    /// # Errors
    /// Returns the OS error when the worker cannot be spawned.
    pub fn spawn_watchdog(
        interval: Duration,
        tick: impl FnMut() + Send + 'static,
    ) -> std::io::Result<Self> {
        Self::spawn_tick("reva-policy-expiry", interval, tick)
    }

    /// The one worker that asks pending cleanups again (D-076). It runs apart from the expiry
    /// worker, so a cleanup that waits on the OS never delays a freshness check.
    ///
    /// # Errors
    /// Returns the OS error when the worker cannot be spawned.
    pub fn spawn_retry(
        interval: Duration,
        tick: impl FnMut() + Send + 'static,
    ) -> std::io::Result<Self> {
        Self::spawn_tick("reva-cleanup-retry", interval, tick)
    }

    fn spawn_tick(
        name: &str,
        interval: Duration,
        mut tick: impl FnMut() + Send + 'static,
    ) -> std::io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop); // the thread's handle to the stop flag
        let thread = thread::Builder::new()
            .name(name.to_owned())
            .spawn(move || {
                while !stopped.load(Ordering::Relaxed) {
                    tick();
                    thread::park_timeout(interval);
                }
            })?;
        Ok(Self {
            stop,
            thread: Some(thread),
        })
    }

    /// Stops and joins the thread. The core then sees no fresh report and closes Safe Mode.
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            thread.thread().unpark();
            if thread.join().is_err() {
                eprintln!("game detector thread panicked");
            }
        }
    }
}

#[cfg(test)]
mod tests;
