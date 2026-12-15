//! Shared system services (doc 02 section 2.2) and their wiring into the Tauri app.
//!
//! Services own OS resources. They accept only a `registry::AuthorizedAction` and register
//! everything long-lived with `AppCore::acquire`, so policy can stop it.

pub mod plugin_runtime;
pub mod system_hardware;

use std::sync::{Mutex, PoisonError};

use tauri::{AppHandle, Emitter as _, Manager as _, Runtime};

use crate::app::AppCore;
use crate::platform::windows::process;
use crate::policy::safe_mode::{DEFAULT_TRIGGERS, POLL_INTERVAL};
use system_hardware::game_detection::Detector;

/// Worker threads of the running app: the detector, the expiry watchdog and the cleanup
/// retry worker (D-076). One of each, joined at shutdown.
#[derive(Debug)]
struct Services {
    detector: Mutex<Detector>,
    watchdog: Mutex<Detector>,
    retries: Mutex<Detector>,
}

/// Forwards every core event to the windows under its wire name (doc 05 section 8). Events
/// reach the frontend in `sequence` order because the bus delivers one at a time.
pub fn forward_events<R: Runtime>(app: &AppHandle<R>) {
    let handle = app.clone(); // the subscriber's own handle to the app
    app.state::<AppCore>().subscribe(move |envelope| {
        if envelope.event.name() == "safe-mode:changed" {
            crate::island_tools::reader::clear_sources();
        }
        if let Err(error) = handle.emit(envelope.event.name(), envelope) {
            eprintln!("failed to emit {}: {error}", envelope.event.name());
        }
    });
}

/// Starts event forwarding and the game detector. Called from the Tauri `setup` hook.
///
/// # Errors
/// Returns the OS error when the detector thread cannot be spawned. The app must not run
/// without it: Safe Mode would never get a report.
pub fn start<R: Runtime>(app: &AppHandle<R>) -> std::io::Result<()> {
    forward_events(app);
    let expiry_handle = app.clone();
    let mut watchdog = Detector::spawn_watchdog(POLL_INTERVAL, move || {
        expiry_handle.state::<AppCore>().expire_detection();
    })?;
    let retry_handle = app.clone(); // the retry worker's own handle to the app
    let mut retries = match Detector::spawn_retry(POLL_INTERVAL, move || {
        retry_handle.state::<AppCore>().retry_cleanup();
    }) {
        Ok(retries) => retries,
        Err(error) => {
            watchdog.stop();
            return Err(error);
        }
    };
    let handle = app.clone(); // the detector thread's own handle to the app
    let detector = Detector::spawn(
        process::executable_names,
        DEFAULT_TRIGGERS
            .iter()
            .map(|&name| name.to_owned())
            .collect(),
        POLL_INTERVAL,
        move |scan| handle.state::<AppCore>().detect_with(scan),
    );
    let detector = match detector {
        Ok(detector) => detector,
        Err(error) => {
            watchdog.stop();
            retries.stop();
            return Err(error);
        }
    };
    app.manage(Services {
        detector: Mutex::new(detector),
        watchdog: Mutex::new(watchdog),
        retries: Mutex::new(retries),
    });
    Ok(())
}

/// Closes the core before joining workers, so a stalled scan cannot delay revocation. A
/// cleanup the core could not confirm is reported, never counted as done (D-071).
pub fn shutdown<R: Runtime>(app: &AppHandle<R>) {
    if let Some(core) = app.try_state::<AppCore>() {
        for (feature_id, cleanup) in core.shutdown_and_wait() {
            eprintln!("exit with unconfirmed cleanup: feature {feature_id} is {cleanup:?}");
        }
    }
    if let Some(services) = app.try_state::<Services>() {
        services
            .watchdog
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .stop();
        services
            .retries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .stop();
        services
            .detector
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .stop();
    }
}

#[cfg(test)]
mod tests;
