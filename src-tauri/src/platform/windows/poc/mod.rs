//! Slice 1A click-through POC (method M1 of `docs/POC_WINDOW_PLAN.md`).
//!
//! Wires the region store and the cursor watcher into the Tauri app. The evidence log and the
//! `poc:ui-event` listener exist only in an explicit diagnostics run (`REVA_POC_LOG_DIR`, F08-11).

pub mod contact;
mod log;
mod placement;
mod regions;
mod ui_event;
mod watcher;
mod win32;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use anyhow::Context as _;
use serde_json::json;
use tauri::webview::{PageLoadEvent, PageLoadPayload};
use tauri::{
    App, AppHandle, Emitter as _, Listener as _, Manager as _, Runtime, Webview, Window,
    WindowEvent,
};

use crate::app::{HostGeometry, PhysicalRect};
use log::PocLog;
pub use regions::EffectiveReceipt;
#[cfg(test)]
pub use regions::MAX_SAFE_REVISION;
pub use regions::{DocumentToken, Receipt, Region, RegionError, RegionSeed, RegionStore};
use watcher::Watcher;
use win32::{WindowHandle, format_hwnd};

const WINDOW_LABEL: &str = "island";
/// Global the token script writes into the document, and the event it raises after (D-090).
/// The frontend reads them in `src/lib/services/tauri-client.ts` (`awaitDocumentToken`).
const TOKEN_GLOBAL: &str = "__REVA_DOCUMENT_TOKEN__";
const TOKEN_EVENT: &str = "reva:document-token";
/// Frontend-to-Rust diagnostics channel used only by the POC harness.
const UI_EVENT: &str = "poc:ui-event";
/// Informational build id passed in by `tools/run_poc.ps1`.
const BUILD_HASH_ENV: &str = "REVA_POC_BUILD_HASH";

/// App state shared with the region commands and the page-load hook.
#[derive(Debug)]
pub struct PocState {
    store: Arc<RegionStore>,
    log: Arc<PocLog>,
    focused: Arc<AtomicBool>,
    /// Set by [`setup`]; `None` before it and in tests without a native window.
    watcher: Mutex<Option<Watcher>>,
}

impl PocState {
    /// State managed on the builder, before any window exists: the island's first document
    /// start (`ContentLoading`) can then never arrive before the token store does (D-090).
    /// [`setup`] adds the watcher. The diagnostics log opens only when `REVA_POC_LOG_DIR` is set.
    pub fn new() -> Self {
        Self {
            store: Arc::new(RegionStore::new()),
            log: Arc::new(PocLog::from_env()),
            focused: Arc::new(AtomicBool::new(false)),
            watcher: Mutex::new(None),
        }
    }

    /// State without a window or watcher, for command-path tests on the mock runtime.
    #[cfg(test)]
    pub fn detached() -> Self {
        Self {
            store: Arc::new(RegionStore::new()),
            log: Arc::new(PocLog::open_in(None)),
            focused: Arc::new(AtomicBool::new(false)),
            watcher: Mutex::new(None),
        }
    }

    /// Readback for command-path tests: active revision and region ids, without a bootstrap.
    #[cfg(test)]
    pub fn readback(&self) -> (u64, Vec<String>) {
        let now = self.store.load();
        let ids = now.regions.iter().map(|region| region.id.clone()).collect();
        (now.revision, ids)
    }

    fn wake_watcher(&self) {
        if let Some(watcher) = self
            .watcher
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
        {
            watcher.wake();
        }
    }

    /// Only the validated first load or a matching admitted transition can mint a token.
    /// Stale starts leave any newer decision intact.
    fn begin_document(&self, url: &tauri::Url) -> Option<(DocumentToken, String)> {
        let nonce = win32::random_bytes();
        match self.store.started(url, trusted(url), nonce) {
            Ok(token) => {
                self.log
                    .write("document_token", &json!({"generation": token.generation()}));
                Some((token, token_script(token)))
            }
            Err(error) => {
                let code = if nonce.is_none() {
                    "document/no-random-source"
                } else {
                    error.code()
                };
                self.log.write("document_rejected", &json!({"code": code}));
                None
            }
        }
    }

    /// The token script for `token` returned `result` (the JSON `ExecuteScript` result) from
    /// the context it ran in. Anything but a fresh install revokes (see
    /// [`RegionStore::delivered`]).
    pub fn delivered(&self, token: DocumentToken, result: &str) {
        record_delivery(self, token, result);
    }

    /// Bootstrap of the document that sent `document_token` (D-033). The store never holds a
    /// revision above `MAX_SAFE_REVISION`, so the seed is always exact in JavaScript.
    ///
    /// # Errors
    /// `regions/invalid-document`, `regions/stale-document` or `regions/session-exhausted`;
    /// see [`RegionStore::begin_session`].
    pub fn begin_session(&self, document_token: &str) -> Result<RegionSeed, RegionError> {
        let token = DocumentToken::parse(document_token);
        let generation = token.as_ref().ok().map(|token| token.generation());
        let result = token.and_then(|token| self.store.begin_session(token));
        if result.is_ok() || matches!(&result, Err(RegionError::SessionExhausted)) {
            self.wake_watcher();
        }
        // Only the generation is logged, never the nonce.
        match &result {
            Ok(seed) => self.log.write(
                "bootstrap",
                &json!({"generation": generation, "webviewSession": seed.webview_session}),
            ),
            Err(error) => self.log.write(
                "bootstrap_rejected",
                &json!({"code": error.code(), "generation": generation}),
            ),
        }
        result
    }

    /// Samples geometry and reads the watcher's confirmation at the proof commit.
    ///
    /// # Errors
    /// Rejects a foreign window, unstable measurements and stale authority.
    pub fn measure_island_with_effective<R: Runtime>(
        &self,
        window: &tauri::WebviewWindow<R>,
        session: u64,
    ) -> Result<(HostGeometry, String, Option<EffectiveReceipt>), RegionError> {
        if window.label() != WINDOW_LABEL {
            return Err(RegionError::StaleGeometry);
        }
        self.store.measure(
            session,
            || {
                let handle = WindowHandle::new(window.hwnd().ok()?);
                let NativeGeometry {
                    bounds,
                    work_area,
                    dpi,
                } = native_geometry(handle)?;
                Some(regions::Sample {
                    bounds,
                    work_area,
                    dpi,
                    handle: Some(handle),
                    style: handle.try_ex_style(),
                    nonce: u128::from_le_bytes(win32::random_bytes()?),
                })
            },
            || self.wake_watcher(),
        )
    }

    #[cfg(test)]
    pub(crate) fn measure_regions(
        &self,
        session: u64,
        read: impl FnOnce() -> Option<HostGeometry>,
    ) -> Result<(HostGeometry, String, Option<EffectiveReceipt>), RegionError> {
        self.store.measure(
            session,
            || {
                let geometry = read()?;
                let scale = geometry.scale_factor?;
                Some(regions::Sample {
                    bounds: geometry.client_bounds?,
                    work_area: geometry.work_area,
                    dpi: (48..=768_u32).find(|&n| (f64::from(n) / 96.0 - scale).abs() <= 1e-6)?,
                    style: None,
                    nonce: 1,
                    handle: None,
                })
            },
            || self.wake_watcher(),
        )
    }

    /// Resize only our own passive island, on the owning thread. The proof
    /// is consumed before the final native check, including on failure.
    ///
    /// # Errors
    /// Rejects old or non-passive measurements and independent geometry changes.
    pub fn resize_island<R: Runtime>(
        &self,
        window: &tauri::WebviewWindow<R>,
        session: u64,
        proof: &str,
        height: u32,
    ) -> Result<(), RegionError> {
        let handle = WindowHandle::new(window.hwnd().map_err(|_| RegionError::StaleGeometry)?);
        if window.label() != WINDOW_LABEL || !handle.on_owner_thread() {
            return Err(RegionError::StaleGeometry);
        }
        let expected = self.store.reserve_height(session, proof, handle, height)?;
        let live = native_geometry(handle);
        if !handle
            .try_ex_style()
            .is_some_and(|s| s.is_layered() && s.matches_ignoring(true))
            || !resize_matches(expected, live)
        {
            return Err(RegionError::StaleGeometry);
        }
        window
            .set_size(tauri::PhysicalSize::new(expected.bounds.width, height))
            .map_err(|_| RegionError::StaleGeometry)
    }

    /// Atomically replaces the interactive regions and re-evaluates the cursor right away.
    ///
    /// # Errors
    /// Returns a [`RegionError`] when the payload is invalid, stale, or from a fenced session;
    /// nothing is applied.
    pub fn apply_regions(
        &self,
        webview_session: u64,
        revision: u64,
        dpi_scale: f64,
        regions: Vec<Region>,
        geometry_proof: Option<&str>,
    ) -> Result<(), RegionError> {
        let empty = regions.is_empty();
        if !self
            .store
            .revalidate(geometry_proof, empty, native_geometry)
        {
            self.wake_watcher();
            return Err(RegionError::StaleGeometry);
        }
        match self.store.publish(
            webview_session,
            revision,
            dpi_scale,
            regions,
            geometry_proof,
        ) {
            Ok(_) => {
                self.wake_watcher();
                Ok(())
            }
            Err(error) => {
                if empty
                    || matches!(
                        error,
                        RegionError::SessionExhausted | RegionError::StaleGeometry
                    )
                {
                    self.wake_watcher();
                }
                self.log.write(
                    "regions_rejected",
                    &json!({"webviewSession": webview_session, "revision": revision, "code": error.code()}),
                );
                Err(error)
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct NativeGeometry {
    bounds: PhysicalRect,
    work_area: Option<PhysicalRect>,
    dpi: u32,
}

fn resize_matches(expected: NativeGeometry, live: Option<NativeGeometry>) -> bool {
    expected.work_area.is_some() && live == Some(expected)
}

fn native_geometry(handle: WindowHandle) -> Option<NativeGeometry> {
    let sample = || {
        let (x, y) = handle.to_screen((0, 0))?;
        let (w, h) = handle.client_size()?;
        let bounds = PhysicalRect {
            x,
            y,
            width: u32::try_from(w).ok()?,
            height: u32::try_from(h).ok()?,
        };
        Some(NativeGeometry {
            bounds,
            work_area: handle.work_area(),
            dpi: handle.dpi(),
        })
    };
    let first = sample()?;
    let second = sample()?;
    if first.dpi == 0 || first.dpi != second.dpi || first.bounds != second.bounds {
        return None;
    }
    // A changing work area is unavailable for activation. Empty revocation still works.
    let work_area = first
        .work_area
        .filter(|area| Some(*area) == second.work_area);
    Some(NativeGeometry { work_area, ..first })
}

/// Positions the overlay and starts the watcher. Diagnostics (log file and UI-event listener)
/// start only when `REVA_POC_LOG_DIR` is set. Called from the Tauri `setup` hook; the builder
/// must already manage [`PocState::new`].
///
/// # Errors
/// Fails when the island window or the state is missing or a window/OS call fails.
pub fn setup(app: &App) -> anyhow::Result<()> {
    let state = app
        .try_state::<PocState>()
        .context("PocState must be managed on the builder")?;
    let window = app
        .get_webview_window(WINDOW_LABEL)
        .context("island window is missing from tauri.conf.json")?;
    let handle = WindowHandle::new(window.hwnd().context("failed to get the window handle")?);
    let lease = watcher::Lease::acquire(handle.raw())?;
    // Click-through until the frontend reports its first regions.
    window
        .set_ignore_cursor_events(true)
        .context("failed to enable click-through")?;

    placement::place(&window).context("D-031 startup placement failed")?;

    let initial_ex_style = handle.ex_style();
    state
        .focused
        .store(window.is_focused().unwrap_or(false), Ordering::Relaxed);
    let log = Arc::clone(&state.log);
    log.write(
        "start",
        &json!({
            "version": env!("CARGO_PKG_VERSION"),
            "buildHash": std::env::var(BUILD_HASH_ENV).ok().as_deref().map(build_hash),
            "debugBuild": cfg!(debug_assertions),
            "pid": std::process::id(),
            "revaHwnd": handle.raw(),
            "revaHwndHex": format_hwnd(handle.raw()),
            "initialExStyle": initial_ex_style.raw(),
            "initialExStyleHex": initial_ex_style.to_hex(),
            "initialWsExTransparent": initial_ex_style.is_transparent(),
            "nativeDpi": handle.dpi(),
            "tauriScaleFactor": window.scale_factor().ok(),
            "clientSize": handle.client_size(),
            "method": "M1",
        }),
    );

    start_watcher(app, &state, window, handle, log, lease)
}

fn start_watcher(
    app: &App,
    state: &PocState,
    window: tauri::WebviewWindow,
    handle: WindowHandle,
    log: Arc<PocLog>,
    lease: Arc<watcher::Lease>,
) -> anyhow::Result<()> {
    if log.is_enabled() {
        let ui_log = Arc::clone(&log);
        let host = app
            .try_state::<crate::app::AppCore>()
            .context("missing diagnostics host")?
            .host_id()
            .to_owned();
        app.listen(UI_EVENT, move |event| {
            match ui_event::sanitize(event.payload(), &host) {
                Ok(js) => {
                    let cursor = handle.cursor();
                    ui_log.write(
                        "ui",
                        &json!({
                            "js": js,
                            "nativeScreen": cursor.map(|c| c.screen),
                            "nativeClient": cursor.map(|c| c.client),
                            "nativeScale": f64::from(handle.dpi()) / 96.0,
                        }),
                    );
                }
                // Only the reason is kept; the payload itself is never written.
                Err(reason) => ui_log.write("ui_rejected", &json!({"reason": reason.code()})),
            }
        });
    }

    let watcher = Watcher::spawn(
        window,
        handle,
        Arc::clone(&state.store),
        log,
        Arc::clone(&state.focused),
        lease,
    )
    .context("failed to start the cursor watcher")?;
    let mut slot = state.watcher.lock().unwrap_or_else(PoisonError::into_inner);
    let previous = slot.replace(watcher);
    drop(slot);
    state.wake_watcher();
    drop(previous);
    Ok(())
}

/// The script that hands `token` to the JavaScript context it runs in (D-090, R3). It installs
/// the token only into a context that holds none, as a sealed (non-writable, non-configurable)
/// global for the life of that document, raises the event, and returns what it found:
/// `"installed"`, or `"held:<generation>"` when the context already held a token. That result
/// comes from the receiving context itself, whatever its URL. Nothing is stored in
/// `localStorage`, `sessionStorage` or the URL.
pub fn token_script(token: DocumentToken) -> String {
    format!(
        "(()=>{{const w=window,k=\"{TOKEN_GLOBAL}\";\
         if(Object.prototype.hasOwnProperty.call(w,k)){{const h=String(w[k]);return \"held:\"+h.slice(0,h.indexOf(\"-\"))}}\
         Object.defineProperty(w,k,{{value:\"{}\",writable:false,configurable:false,enumerable:false}});\
         w.dispatchEvent(new Event(\"{TOKEN_EVENT}\"));return \"installed\"}})()",
        token.to_wire()
    )
}

/// Reads the token script's `ExecuteScript` result: a JSON string `"installed"` or
/// `"held:<generation>"`. Anything else (null after a failed run, an error) is `Failed`.
fn receipt(result: &str) -> Receipt {
    match serde_json::from_str::<String>(result).ok().as_deref() {
        Some("installed") => Receipt::Installed,
        Some(text) => text
            .strip_prefix("held:")
            .and_then(|generation| generation.parse().ok())
            .map_or(Receipt::Failed, Receipt::Held),
        None => Receipt::Failed,
    }
}

fn record_delivery(state: &PocState, token: DocumentToken, result: &str) {
    let receipt = receipt(result);
    if state.store.delivered(token, receipt) {
        state.wake_watcher();
    }
    let (outcome, held) = match receipt {
        Receipt::Installed => ("installed", None),
        Receipt::Held(generation) => ("held", Some(generation)),
        Receipt::Failed => ("failed", None),
    };
    state.log.write(
        "document_delivery",
        &json!({"generation": token.generation(), "receipt": outcome, "heldGeneration": held}),
    );
}

/// `REVA_POC_BUILD_HASH` is operator input: only a hex commit id is logged.
fn build_hash(value: &str) -> &str {
    let hex =
        !value.is_empty() && value.len() <= 64 && value.bytes().all(|b| b.is_ascii_hexdigit());
    if hex { value } else { ui_event::REDACTED }
}

fn allowed_origin(url: &tauri::Url, development: bool) -> bool {
    if url.scheme() != "http" || !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    match (url.host_str(), url.port()) {
        (Some("tauri.localhost"), None) => true,
        (Some("localhost"), Some(1420)) => development,
        _ => false,
    }
}

// Public correlation namespace, independent of document nonces.
static INSTANCE_TAG: std::sync::LazyLock<Option<String>> = std::sync::LazyLock::new(|| {
    win32::random_bytes().map(|bytes| format!("{:032x}", u128::from_le_bytes(bytes)))
});

fn trusted(url: &tauri::Url) -> bool {
    allowed_origin(url, cfg!(debug_assertions))
}

pub fn route_navigation<R: Runtime>(
    webview: &Webview<R>,
    url: &tauri::Url,
    retry: impl FnOnce(tauri::Url),
) -> bool {
    if webview.label() != WINDOW_LABEL {
        return true;
    }
    let Some(state) = webview.try_state::<PocState>() else {
        return false;
    };
    let decision = state.store.decide(url, trusted(url));
    state.wake_watcher();
    match decision {
        regions::Navigation::Block => false,
        regions::Navigation::Allow => true,
        regions::Navigation::Retry(target) => {
            retry(target);
            false
        }
    }
}

pub fn on_navigation<R: Runtime>(webview: &Webview<R>, url: &tauri::Url) -> bool {
    route_navigation(webview, url, |target| {
        // Avoid calling Navigate recursively inside NavigationStarting.
        let view = webview.clone();
        let _task = tauri::async_runtime::spawn_blocking(move || {
            let Some(state) = view.try_state::<PocState>() else {
                return;
            };
            if !state.store.retry_current(&target) {
                return;
            }
            if view.navigate(target.clone()).is_ok() {
                return;
            }
            state.store.finished(&target);
        });
    })
}

#[test]
fn island_origins() -> anyhow::Result<()> {
    let dev = "http://localhost:1420/".parse()?;
    assert!(allowed_origin(&dev, true));
    assert!(!allowed_origin(&dev, false));
    assert_eq!(trusted(&dev), cfg!(debug_assertions));
    assert!(allowed_origin(&"http://tauri.localhost/".parse()?, false));
    for bad in [
        "https://localhost:1420/",
        "http://localhost:1421/",
        "http://user:pass@localhost:1420/",
        "http://127.0.0.1:1420/",
        "http://localhost.invalid:1420/",
        "https://tauri.localhost/",
        "http://user@tauri.localhost/",
        "http://tauri.localhost:1420/",
    ] {
        let url = bad.parse()?;
        assert!(!allowed_origin(&url, true));
        assert!(!allowed_origin(&url, false));
    }
    Ok(())
}

/// Validate the actual callback URL for both cold startup and later transitions.
pub fn on_page_load<R: Runtime>(webview: &Webview<R>, payload: &PageLoadPayload<'_>) {
    let _script = document_event(webview, payload.event(), payload.url());
}

/// `PageLoadEvent::Started` is `WebView2` `ContentLoading` in wry 0.55. The token is minted here
/// and handed over with `eval_with_callback` (`ICoreWebView2::ExecuteScript`, asynchronous).
/// Which document the script runs in is not proven by the call site (wry drops the
/// `NavigationId`); instead the script's own result reports what the receiving context held,
/// and [`RegionStore::delivered`] revokes on anything but a fresh install (D-090, R3). Returns
/// the token and script. Split from [`on_page_load`] because tests cannot build a
/// `PageLoadPayload`.
pub fn document_event<R: Runtime>(
    webview: &Webview<R>,
    event: PageLoadEvent,
    url: &tauri::Url,
) -> Option<(DocumentToken, String)> {
    if webview.label() != WINDOW_LABEL {
        return None;
    }
    let state = webview.try_state::<PocState>()?;
    if event == PageLoadEvent::Finished {
        state.store.finished(url);
        return None;
    }
    if event != PageLoadEvent::Started {
        return None;
    }
    state.log.write("document", &json!({"event": "started"}));
    let (token, script) = state.begin_document(url)?;
    let app = webview.app_handle().clone();
    let evaluated = webview.eval_with_callback(script.as_str(), move |result| {
        if let Some(state) = app.try_state::<PocState>() {
            state.delivered(token, &result);
        }
    });
    if evaluated.is_err() {
        // The script was never submitted, so no context can hold the token: fail closed.
        state.delivered(token, "null");
    }
    Some((token, script))
}

/// Logs focus, size and DPI changes of the overlay (evidence for POC-004/005/008).
pub fn on_window_event(window: &Window, event: &WindowEvent) {
    if window.label() != WINDOW_LABEL {
        return;
    }
    let Some(state) = window.try_state::<PocState>() else {
        return;
    };
    let data = match event {
        WindowEvent::Focused(focused) => {
            state.focused.store(*focused, Ordering::Relaxed);
            state.wake_watcher();
            json!({"event": "focused", "focused": focused})
        }
        WindowEvent::Resized(size) => {
            state.store.geometry_changed();
            state.wake_watcher();
            json!({"event": "resized", "width": size.width, "height": size.height})
        }
        WindowEvent::Moved(position) => {
            state.store.geometry_changed();
            state.wake_watcher();
            // A previously displaced window can become usable again on a move alone.
            let _ = window.emit_to(WINDOW_LABEL, "layout:constraints-changed", 0_u64);
            json!({"event": "moved", "x": position.x, "y": position.y})
        }
        WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
            state.store.geometry_changed();
            state.wake_watcher();
            json!({"event": "scale-factor-changed", "scaleFactor": scale_factor})
        }
        _ => return,
    };
    state.log.write("window", &data);
}

/// Stops the watcher thread. Called on `RunEvent::Exit`.
pub fn shutdown(app: &AppHandle) {
    let Some(state) = app.try_state::<PocState>() else {
        return;
    };
    let mut slot = state.watcher.lock().unwrap_or_else(PoisonError::into_inner);
    let watcher = slot.take();
    drop(slot);
    if let Some(mut watcher) = watcher {
        // A destroyed HWND needs no style restoration. Record the worker's
        // terminal outcome here, independently of any earlier recovery.
        let result = watcher.stop_with_outcome();
        let outcome = match result {
            watcher::ShutdownOutcome::Contained => "contained",
            watcher::ShutdownOutcome::TimedOut => "timed_out",
            watcher::ShutdownOutcome::Unconfirmed => "unconfirmed",
        };
        if result != watcher::ShutdownOutcome::Contained {
            eprintln!("watcher shutdown {result:?}");
        }
        state.log.write("stop", &json!({ "outcome": outcome }));
    }
}

#[cfg(test)]
mod height_tests {
    use super::{NativeGeometry, PhysicalRect, resize_matches};

    #[test]
    fn height_change_after_passive_receipt_prevents_resize() {
        let rect = PhysicalRect {
            x: -880,
            y: 0,
            width: 880,
            height: 100,
        };
        let expected = NativeGeometry {
            bounds: rect,
            dpi: 120,
            work_area: Some(PhysicalRect {
                height: 900,
                ..rect
            }),
        };
        let mut newer = expected;
        newer.bounds.height = 140;
        assert!(!resize_matches(expected, Some(newer)));
        assert!(!resize_matches(expected, None));
        assert!(resize_matches(expected, Some(expected)));
        newer = expected;
        newer.dpi = 96;
        assert!(!resize_matches(expected, Some(newer)));
        newer = expected;
        newer.work_area = None;
        assert!(!resize_matches(expected, Some(newer)));
    }
}
