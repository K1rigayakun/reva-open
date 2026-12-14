//! M1: adaptive cursor watcher that toggles window-wide click-through.
//!
//! Polls `GetCursorPos` (no hooks) and calls `set_ignore_cursor_events` only when the cursor
//! enters or leaves the margin-expanded interactive regions. All intervals and distances are
//! `[ASUMSI]` from `docs/POC_WINDOW_PLAN.md` until the Windows run calibrates them.

use super::NativeGeometry;
use crate::app::PhysicalRect;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex, Weak};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{Value, json};
use tauri::{Emitter as _, WebviewWindow};

use super::log::PocLog;
use super::regions::{RegionSnapshot, RegionStore};
use super::win32::{Cursor, ExStyle, ProbeStatus, WindowHandle, format_hwnd, thread_cpu_time};

/// Cursor within this distance (logical px) of a region polls at [`NEAR_INTERVAL`].
pub const NEAR_PX: f64 = 48.0;
/// Cursor within this distance polls at [`MID_INTERVAL`]; beyond it the cursor is far.
pub const MID_PX: f64 = 160.0;
/// Extra distance before dropping to a slower zone, so a cursor on a boundary does not flip-flop.
pub const HYSTERESIS_PX: f64 = 12.0;
/// Poll interval inside or near a region while the cursor is moving.
pub const NEAR_INTERVAL: Duration = Duration::from_millis(8);
/// Poll interval at medium distance, while far but moving, and while still inside/near a region.
pub const MID_INTERVAL: Duration = Duration::from_millis(24);
/// Poll interval when far and still, or when there are no regions.
pub const IDLE_INTERVAL: Duration = Duration::from_millis(120);
/// The cursor must be still this long before polling slows down.
pub const STILL_AFTER: Duration = Duration::from_millis(500);

const STATS_PERIOD: Duration = Duration::from_secs(5);
const SELF_TEST_SETTLE: Duration = Duration::from_millis(250);
/// Client-area pixel (physical px) that no harness scenario draws on.
const TRANSPARENT_PROBE: (i32, i32) = (3, 3);

/// Where the cursor is relative to the nearest interactive region.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Zone {
    /// Inside a margin-expanded region: the window receives cursor events.
    Inside,
    /// Within [`NEAR_PX`].
    Near,
    /// Within [`MID_PX`].
    Mid,
    /// Further away, no regions, or cursor unreadable.
    Far,
}

/// Next zone for a distance to the nearest region (`None` = no regions or unreadable cursor).
/// Entering a faster zone is immediate; leaving it needs [`HYSTERESIS_PX`] extra distance.
pub fn next_zone(previous: Zone, distance: Option<f64>) -> Zone {
    let Some(distance) = distance else {
        return Zone::Far;
    };
    if distance <= 0.0 {
        return Zone::Inside;
    }
    let near_limit = match previous {
        Zone::Inside | Zone::Near => NEAR_PX + HYSTERESIS_PX,
        Zone::Mid | Zone::Far => NEAR_PX,
    };
    let mid_limit = match previous {
        Zone::Far => MID_PX,
        Zone::Inside | Zone::Near | Zone::Mid => MID_PX + HYSTERESIS_PX,
    };
    if distance <= near_limit {
        Zone::Near
    } else if distance <= mid_limit {
        Zone::Mid
    } else {
        Zone::Far
    }
}

/// Poll interval for a zone given how long the cursor has not moved.
///
/// A still cursor cannot enter or leave a region, so every zone slows down after
/// [`STILL_AFTER`]; the first poll that sees movement restores the fast interval.
pub fn poll_interval(zone: Zone, still_for: Duration) -> Duration {
    let still = still_for >= STILL_AFTER;
    match zone {
        Zone::Far if still => IDLE_INTERVAL,
        Zone::Inside | Zone::Near if !still => NEAR_INTERVAL,
        Zone::Inside | Zone::Near | Zone::Mid | Zone::Far => MID_INTERVAL,
    }
}

// A running setter or passive recovery pins the HWND across timeout.
static ACTIVE: Mutex<Vec<isize>> = Mutex::new(Vec::new());

#[derive(Debug)]
pub(super) struct Lease(isize);

impl Lease {
    pub(super) const fn raw(&self) -> isize {
        self.0
    }

    pub(super) fn acquire(hwnd: isize) -> std::io::Result<Arc<Self>> {
        let mut active = ACTIVE
            .lock()
            .map_err(|_| std::io::Error::other("watcher lock"))?;
        if active.contains(&hwnd) {
            return Err(std::io::ErrorKind::WouldBlock.into());
        }
        active.push(hwnd);
        drop(active);
        Ok(Arc::new(Self(hwnd)))
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        if let Ok(mut active) = ACTIVE.lock() {
            active.retain(|&hwnd| hwnd != self.0);
        }
    }
}

#[derive(Debug)]
pub(super) struct WatcherStatus {
    pub(super) drift_seen: AtomicBool,
    active: AtomicBool,
    busy: Arc<AtomicBool>,
    mutation_seq: Arc<AtomicU64>,
    stop_deadline: OnceLock<Instant>,
    worker: OnceLock<thread::Thread>,
    #[cfg(test)]
    cutoff_gate: OnceLock<(bool, std::sync::Barrier)>,
}

impl WatcherStatus {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            drift_seen: AtomicBool::new(false),
            active: AtomicBool::new(true),
            busy: Arc::new(AtomicBool::new(false)),
            mutation_seq: Arc::new(AtomicU64::new(0)),
            stop_deadline: OnceLock::new(),
            worker: OnceLock::new(),
            #[cfg(test)]
            cutoff_gate: OnceLock::new(),
        })
    }

    pub(super) fn is_active(&self) -> bool {
        self.active.load(Ordering::SeqCst)
    }

    pub(super) fn deactivate(&self) {
        self.active.store(false, Ordering::SeqCst);
    }

    fn advance(&self) {
        // Saturation leaves the sequence permanently odd.
        #[allow(
            deprecated,
            reason = "try_update is unavailable on the declared Rust 1.85 minimum"
        )]
        let _ = self
            .mutation_seq
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_add(1));
    }

    fn mutate<T>(&self, write: impl FnOnce() -> T) -> T {
        self.advance();
        let result = write();
        self.advance();
        result
    }

    pub(super) fn stable(&self) -> Option<u64> {
        let seq = self.mutation_seq.load(Ordering::SeqCst);
        (seq & 1 == 0
            && !self.busy.load(Ordering::SeqCst)
            && self.is_active()
            && !self.drift_seen.load(Ordering::SeqCst)
            && self.mutation_seq.load(Ordering::SeqCst) == seq)
            .then_some(seq)
    }

    fn wake(&self) {
        if let Some(worker) = self.worker.get() {
            worker.unpark();
        }
    }

    // Lead: KNOWN_UNSYNCHRONIZED_READ_BOUNDARY. D-095 orders all four reads at
    // the first SeqCst cutoff load. No lock spans native_geometry on the owner.
    // Conflicting attempts issued in the syscall-to-load gap fail closed.
    // An attempt issued after that load is outside this observation.
    fn owner_geometry(
        &self,
        store: &RegionStore,
        snapshot: &RegionSnapshot,
        read: impl FnOnce() -> Option<NativeGeometry>,
    ) -> bool {
        if !self.is_active() || snapshot.watcher_epoch == 0 {
            return false;
        }
        let live = read();
        let cutoff = store
            .issued_attempt
            .load(Ordering::SeqCst)
            .max(snapshot.committed_attempt);
        #[cfg(test)]
        self.pause_cutoff(false);
        let (epoch, view) = store.owner_view(live);
        if !self.is_active() || epoch != snapshot.watcher_epoch {
            return false;
        }
        let Some(view) = view else {
            store.mark_drift_up_to(cutoff);
            self.drift_seen.store(true, Ordering::SeqCst);
            self.wake();
            return false;
        };
        let pub_conflict = view.published.conflicts(cutoff);
        let pend_conflict = view.pending.conflicts(cutoff);
        if pub_conflict || pend_conflict {
            let published = if pub_conflict {
                view.published.attempt
            } else {
                0
            };
            let pending = if pend_conflict {
                view.pending.attempt
            } else {
                0
            };
            let mark = published.max(pending);
            store.mark_drift_up_to(mark);
            self.drift_seen.store(true, Ordering::SeqCst);
            self.wake();
            return false;
        }
        snapshot.agrees(live) && store.current_attempt(snapshot.committed_attempt)
    }

    #[cfg(test)]
    fn pause_cutoff(&self, before: bool) {
        if let Some((phase, gate)) = self.cutoff_gate.get() {
            if *phase == before {
                gate.wait();
                gate.wait();
            }
        }
    }

    // Include attempts issued while the native read was in progress.
    fn drift(
        &self,
        store: &RegionStore,
        snapshot: &Arc<RegionSnapshot>,
        read: impl FnOnce() -> Option<NativeGeometry>,
    ) -> Option<NativeGeometry> {
        let live = read();
        #[cfg(test)]
        self.pause_cutoff(true);
        let cutoff = store.issued_attempt.load(Ordering::SeqCst);
        #[cfg(test)]
        self.pause_cutoff(false);
        if self.is_active()
            && ((snapshot.client_bounds.is_some() && !snapshot.agrees(live))
                || (cutoff != 0 && store.has_authority_work()))
            && store.record_observed_drift(cutoff, live)
        {
            self.wake();
        }
        live
    }

    fn degrade(&self, pending: &AtomicBool, ensure: impl FnOnce(bool)) {
        self.deactivate();
        pending.store(true, Ordering::SeqCst);
        ensure(true);
    }
}

/// Explicit stop and Drop share the same bounded cancellation path.
pub struct Watcher {
    stop: Arc<AtomicBool>,
    contained: Arc<AtomicBool>,
    status: Arc<WatcherStatus>,
    cleanup: Box<dyn Fn(bool, Instant) + Send + Sync>,
    thread: Option<(JoinHandle<Mode>, Arc<Lease>)>,
}

impl std::fmt::Debug for Watcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Watcher")
            .field("thread", &self.thread)
            .finish_non_exhaustive()
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        if self.thread.is_some() {
            self.stop();
        }
    }
}

impl Watcher {
    /// Starts the watcher for `window`.
    ///
    /// # Errors
    /// Returns an error on thread creation failure. The caller already owns the HWND.
    pub(super) fn spawn(
        window: WebviewWindow,
        handle: WindowHandle,
        store: Arc<RegionStore>,
        log: Arc<PocLog>,
        focused: Arc<AtomicBool>,
        lease: Arc<Lease>,
    ) -> std::io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let contained = Arc::new(AtomicBool::new(false));
        let status = WatcherStatus::new();
        store.watch(&lease, Arc::clone(&status))?;
        let context = Arc::new(Context {
            lease: Arc::downgrade(&lease),
            status: Arc::clone(&status),
            dispatches: Arc::new(AtomicUsize::new(0)),
            shutdown_pending: AtomicBool::new(false),
            degraded_pending: AtomicBool::new(false),
            contained: Arc::clone(&contained),
            window,
            handle,
            store,
            log,
            focused,
            stop: Arc::clone(&stop),
        });
        let worker = Arc::clone(&context);
        let healthy = Arc::new(AtomicBool::new(false));
        let completed = Arc::clone(&healthy);
        let thread = thread::Builder::new()
            .name("reva-cursor-watcher".to_owned())
            .spawn(move || {
                let _ = worker.status.worker.set(thread::current());
                let _guard = ObservationGuard(&worker);
                let mode = worker.run();
                completed.store(mode == Mode::Tracking, Ordering::Release);
                mode
            })
            .inspect_err(|_| context.store.unwatch(&context.lease))?;
        Ok(Self {
            stop,
            contained,
            status,
            cleanup: Box::new(move |finished, start| {
                context.shutdown(!finished || !healthy.load(Ordering::Acquire), start);
            }),
            thread: Some((thread, lease)),
        })
    }

    /// Makes the watcher re-evaluate now instead of after its current interval.
    pub fn wake(&self) {
        if let Some((thread, _)) = &self.thread {
            thread.thread().unpark();
        }
    }

    pub(super) fn stop(&mut self) {
        let outcome = self.stop_with_outcome();
        if outcome != ShutdownOutcome::Contained {
            eprintln!("watcher shutdown {outcome:?}");
        }
    }

    pub(super) fn stop_with_outcome(&mut self) -> ShutdownOutcome {
        let Some((worker, lease)) = self.thread.take() else {
            return shutdown_result(true, self.contained.load(Ordering::Acquire));
        };
        let start = Instant::now();
        let _ = self.status.stop_deadline.set(start + RECOVERY_LIMIT);
        self.status.deactivate();
        self.stop.store(true, Ordering::SeqCst);
        worker.thread().unpark();
        while !worker.is_finished() && start.elapsed() < STOP_JOIN_TIMEOUT {
            thread::sleep(Duration::from_millis(1));
        }
        let finished = worker.is_finished();
        drop(worker);
        (self.cleanup)(finished, start);
        drop(lease);
        shutdown_result(finished, self.contained.load(Ordering::Acquire))
    }
}

struct ObservationGuard<'a>(&'a Context);

impl Drop for ObservationGuard<'_> {
    fn drop(&mut self) {
        self.0.status.deactivate();
        self.0.store.unwatch(&self.0.lease);
    }
}

struct Context {
    window: WebviewWindow,
    handle: WindowHandle,
    store: Arc<RegionStore>,
    log: Arc<PocLog>,
    focused: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    lease: Weak<Lease>,
    status: Arc<WatcherStatus>,
    dispatches: Arc<AtomicUsize>,
    shutdown_pending: AtomicBool,
    degraded_pending: AtomicBool,
    contained: Arc<AtomicBool>,
}

const STOP_JOIN_TIMEOUT: Duration = Duration::from_secs(1);
const OWNER_TIMEOUT: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ShutdownOutcome {
    Contained,
    TimedOut,
    Unconfirmed,
}

const fn shutdown_result(joined: bool, contained: bool) -> ShutdownOutcome {
    if !joined {
        ShutdownOutcome::TimedOut
    } else if contained {
        ShutdownOutcome::Contained
    } else {
        ShutdownOutcome::Unconfirmed
    }
}

const MAX_IN_FLIGHT_DISPATCHES: usize = 4;

struct Permit(Arc<AtomicUsize>);

impl Permit {
    fn take(count: &Arc<AtomicUsize>) -> Option<Self> {
        #[allow(
            deprecated,
            reason = "try_update is unavailable on the declared Rust 1.85 minimum"
        )]
        let reserved = count.fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
            (n < MAX_IN_FLIGHT_DISPATCHES).then_some(n + 1)
        });
        reserved.ok()?;
        Some(Self(Arc::clone(count)))
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Release);
    }
}

struct Flight {
    status: Arc<WatcherStatus>,
    retire: Box<dyn Fn() + Send + Sync>,
    restoring: AtomicBool,
}

impl Flight {
    fn take(
        status: &Arc<WatcherStatus>,
        retire: impl Fn() + Send + Sync + 'static,
    ) -> Option<Arc<Self>> {
        status
            .busy
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .ok()?;
        status.advance();
        Some(Arc::new(Self {
            status: Arc::clone(status),
            retire: Box::new(retire),
            restoring: AtomicBool::new(false),
        }))
    }

    fn ensure_passive(
        degraded: bool,
        contained: &AtomicBool,
        pending: &AtomicBool,
        pin: impl FnOnce() -> Option<Arc<Self>>,
        start: impl FnOnce(Arc<Self>, bool),
    ) {
        if contained.load(Ordering::Acquire) {
            return;
        }
        let Some(flight) = pin() else { return };
        // Only the winning Flight consumes the handoff.
        pending.store(false, Ordering::SeqCst);
        start(flight, degraded);
    }

    fn recover(&self, ticket: &AtomicBool, deadline: Instant, write: impl FnOnce()) {
        // The supervisor can time out after claim, including during a reentrant owner call.
        if self.restoring.swap(true, Ordering::SeqCst) {
            return;
        }
        if restore_ticket(ticket, deadline, &self.status.stop_deadline) {
            write();
        }
        self.restoring.store(false, Ordering::SeqCst);
    }
}

impl Drop for Flight {
    fn drop(&mut self) {
        self.status.advance();
        self.status.busy.store(false, Ordering::SeqCst);
        (self.retire)();
    }
}

fn retire_flight(pending: &AtomicBool, degraded: &AtomicBool, rescue: impl FnOnce()) {
    if pending.load(Ordering::SeqCst) || degraded.load(Ordering::SeqCst) {
        rescue();
    }
}

fn within(deadline: Instant, stop: &OnceLock<Instant>, now: Instant) -> bool {
    now < deadline && stop.get().is_none_or(|&end| now < end)
}

// A queued callback can outlive its supervisor.
fn restore_ticket(ticket: &AtomicBool, deadline: Instant, stop: &OnceLock<Instant>) -> bool {
    ticket.swap(false, Ordering::AcqRel) && within(deadline, stop, Instant::now())
}

fn claim(ticket: &AtomicBool, stop: &AtomicBool, eligible: impl FnOnce() -> bool) -> bool {
    ticket.swap(false, Ordering::AcqRel)
        && !stop.load(Ordering::Acquire)
        && eligible()
        && !stop.load(Ordering::Acquire)
}

fn owner_reply<T>(
    rx: &Receiver<T>,
    ticket: &AtomicBool,
    stop: &AtomicBool,
    after_wait: impl FnOnce(),
) -> Option<T> {
    let mut first = Some(after_wait);
    let start = Instant::now();
    while !stop.load(Ordering::Acquire) {
        match rx.recv_timeout(NEAR_INTERVAL) {
            Ok(result) => return Some(result),
            Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {
                if let Some(hook) = first.take() {
                    hook();
                }
                if start.elapsed() >= OWNER_TIMEOUT {
                    break;
                }
            }
        }
    }
    ticket.store(false, Ordering::Release);
    None
}

/// Samples a point probe and formats the full hit-test diagnostic payload.
fn build_probe_json(
    handle: WindowHandle,
    screen: Option<(i32, i32)>,
    client: Option<(i32, i32)>,
    ignoring: bool,
    focused: bool,
    since_set_ignore_ms: Option<f64>,
    in_region_at_probe: Option<bool>,
) -> (Value, Option<ProbeStatus>) {
    let probe = screen.map(|point| handle.owns_point(point));
    let ex_style = probe.map_or_else(|| handle.try_ex_style(), |p| p.ex_style);
    let before = probe.and_then(|p| p.ex_style_before);
    let status = probe.map(|p| p.classify(ignoring));
    let reva_hwnd = handle.raw();
    let payload = json!({
        "ignoring": ignoring,
        "ownsPoint": probe.map(|p| p.owns_point),
        "screen": screen,
        "client": client,
        "revaHwnd": reva_hwnd,
        "revaHwndHex": format_hwnd(reva_hwnd),
        "windowFromPointHwnd": probe.map(|p| p.window_from_point_hwnd),
        "windowFromPointHwndHex": probe.map(|p| format_hwnd(p.window_from_point_hwnd)),
        "rootHwnd": probe.map(|p| p.root_hwnd),
        "rootHwndHex": probe.map(|p| format_hwnd(p.root_hwnd)),
        "exStyle": ex_style.map(ExStyle::raw),
        "exStyleHex": ex_style.map(ExStyle::to_hex),
        "exStyleBefore": before.map(ExStyle::raw),
        "exStyleBeforeHex": before.map(ExStyle::to_hex),
        "wsExTransparent": ex_style.map(ExStyle::is_transparent),
        "wsExLayered": ex_style.map(ExStyle::is_layered),
        "wsExTopmost": ex_style.map(ExStyle::is_topmost),
        "focused": focused,
        "sinceSetIgnoreMs": since_set_ignore_ms,
        "inRegionAtProbe": in_region_at_probe,
        "status": status,
        "probeStable": probe.map(|p| p.is_style_settled(ignoring)),
        "probeUnsettled": status.map(ProbeStatus::is_unsettled),
        "hitTestMismatch": status.map(ProbeStatus::is_hit_test_mismatch),
    });
    (payload, status)
}

fn shutdown_cleanup(
    pending: &AtomicBool,
    busy: &AtomicBool,
    owner: bool,
    start: Instant,
    attempt: impl FnOnce(),
) {
    pending.store(true, Ordering::SeqCst);
    attempt();
    while !owner && busy.load(Ordering::Acquire) && start.elapsed() < STOP_JOIN_TIMEOUT {
        thread::sleep(Duration::from_millis(1));
    }
}

impl Context {
    fn hide(&self, deadline: Instant) -> bool {
        if matches!(self.window.is_visible(), Ok(false)) {
            return true;
        }
        if !within(deadline, &self.status.stop_deadline, Instant::now()) {
            return false;
        }
        let _ = self.status.mutate(|| self.window.hide());
        let hidden = matches!(self.window.is_visible(), Ok(false));
        if hidden {
            self.log.write("hidden", &json!({}));
        } else {
            self.failure("hide");
        }
        hidden
    }

    fn restore(&self, degraded: bool, deadline: Instant) -> bool {
        shutdown_style(
            degraded,
            || {
                if !within(deadline, &self.status.stop_deadline, Instant::now()) {
                    return false;
                }
                let ok = self
                    .status
                    .mutate(|| self.window.set_ignore_cursor_events(true))
                    .is_ok();
                if !ok {
                    self.failure("restore");
                }
                ok
            },
            || self.handle.try_ex_style(),
            || self.hide(deadline),
        )
    }

    fn finish(&self, degraded: bool, deadline: Instant) {
        if !self.contained.load(Ordering::Acquire) {
            let ok = self.restore(degraded, deadline);
            self.contained.store(ok, Ordering::Release);
            self.log
                .write("recovery", &json!({"contained": ok, "degraded": degraded}));
        }
    }

    fn shutdown(self: &Arc<Self>, degraded: bool, start: Instant) {
        shutdown_cleanup(
            &self.shutdown_pending,
            &self.status.busy,
            self.handle.on_owner_thread(),
            start,
            || self.ensure_passive(degraded),
        );
    }

    fn pin(self: &Arc<Self>) -> Option<Arc<Flight>> {
        let lease = self.lease.upgrade()?;
        let ctx = Arc::clone(self);
        Flight::take(&self.status, move || {
            let _pin = &lease;
            retire_flight(&ctx.shutdown_pending, &ctx.degraded_pending, || {
                ctx.ensure_passive(true);
            });
        })
    }

    fn ensure_passive(self: &Arc<Self>, degraded: bool) {
        Flight::ensure_passive(
            degraded,
            &self.contained,
            &self.degraded_pending,
            || self.pin(),
            |flight, d| self.start_recovery(flight, d),
        );
    }

    fn start_recovery(self: &Arc<Self>, flight: Arc<Flight>, degraded: bool) {
        let terminal = self.stopped();
        if terminal && !self.shutdown_pending.swap(false, Ordering::SeqCst) {
            return;
        }
        let deadline = self
            .status
            .stop_deadline
            .get()
            .copied()
            .unwrap_or_else(|| Instant::now() + RECOVERY_LIMIT);
        if self.contained.load(Ordering::Acquire) || Instant::now() >= deadline {
            return;
        }
        let ctx = Arc::clone(self);
        if thread::Builder::new()
            .spawn(move || {
                let failure = supervise(
                    deadline,
                    |errors, left| {
                        if ctx.contained.load(Ordering::Acquire) {
                            return Dispatch::Contained;
                        }
                        if !terminal && ctx.stopped() {
                            return Dispatch::Cancelled;
                        }
                        if ctx.handle.is_gone() {
                            ctx.contained.store(true, Ordering::Release);
                            return Dispatch::Contained;
                        }
                        let until = deadline.min(Instant::now() + OWNER_TIMEOUT);
                        let ticket = Arc::new(AtomicBool::new(true));
                        let rx =
                            ctx.dispatch_restore(&flight, Arc::clone(&ticket), degraded, until);
                        let wait = left.min(until.saturating_duration_since(Instant::now()));
                        wait_dispatch(errors, rx.as_ref(), wait, &ticket, &ctx.contained)
                    },
                    thread::park_timeout,
                );
                if let Some(op) = failure {
                    ctx.failure(op);
                }
                drop(flight);
            })
            .is_err()
        {
            self.failure("shutdown_spawn");
        }
    }

    fn dispatch_restore(
        self: &Arc<Self>,
        flight: &Arc<Flight>,
        ticket: Arc<AtomicBool>,
        degraded: bool,
        deadline: Instant,
    ) -> Option<Receiver<()>> {
        if flight.restoring.load(Ordering::SeqCst) {
            return None;
        }
        let dispatch = Permit::take(&self.dispatches)?;
        let (tx, rx) = mpsc::channel();
        let queued = Arc::new(dispatch);
        let running = Arc::clone(&queued);
        let token = Arc::downgrade(flight);
        let owner = Arc::downgrade(self);
        let window = self.window.clone();
        // A stalled dispatcher may retain its slot but never the cleanup lease.
        if thread::Builder::new()
            .spawn(move || {
                let sent = window.run_on_main_thread(move || {
                    let _held = queued;
                    let Some(owner) = owner.upgrade() else {
                        return;
                    };
                    if owner.handle.on_owner_thread() {
                        let Some(task) = token.upgrade() else { return };
                        task.recover(&ticket, deadline, || owner.finish(degraded, deadline));
                        drop(task);
                        let _ = tx.send(());
                    }
                });
                drop(running);
                if sent.is_err() {
                    eprintln!("watcher recovery dispatch failed");
                }
            })
            .is_err()
        {
            self.failure("dispatch_spawn");
        }
        Some(rx)
    }
}

const MAX_DISPATCH_ERRORS: u8 = 5;
const RECOVERY_LIMIT: Duration = Duration::from_secs(5);

fn remaining(deadline: Instant, now: Instant) -> Option<Duration> {
    deadline
        .checked_duration_since(now)
        .filter(|d| !d.is_zero())
}

#[derive(Debug, PartialEq, Eq)]
enum Dispatch {
    NoPermit,
    Cancelled,
    Contained,
    Retry(u8),
    Final,
}

fn supervise(
    deadline: Instant,
    mut attempt: impl FnMut(u8, Duration) -> Dispatch,
    mut park: impl FnMut(Duration),
) -> Option<&'static str> {
    let mut errors = 0;
    while let Some(left) = remaining(deadline, Instant::now()) {
        match attempt(errors, left) {
            Dispatch::NoPermit => {}
            Dispatch::Contained | Dispatch::Cancelled => return None,
            Dispatch::Final => return Some("shutdown_unconfirmed"),
            Dispatch::Retry(n) => errors = n,
        }
        park(IDLE_INTERVAL.min(deadline.saturating_duration_since(Instant::now())));
    }
    Some("shutdown_deadline")
}

fn wait_dispatch(
    errors: u8,
    rx: Option<&Receiver<()>>,
    wait: Duration,
    ticket: &AtomicBool,
    done: &AtomicBool,
) -> Dispatch {
    let reply = rx.map(|channel| channel.recv_timeout(wait));
    ticket.store(false, Ordering::SeqCst);
    reply.map_or(Dispatch::NoPermit, |result| {
        dispatch_step(errors, result, done.load(Ordering::Acquire))
    })
}

const fn dispatch_step(errors: u8, reply: Result<(), RecvTimeoutError>, done: bool) -> Dispatch {
    if done {
        return Dispatch::Contained;
    }
    match reply {
        Ok(()) | Err(RecvTimeoutError::Disconnected) if errors < MAX_DISPATCH_ERRORS - 1 => {
            Dispatch::Retry(errors + 1)
        }
        Err(RecvTimeoutError::Timeout) => Dispatch::Retry(errors),
        Ok(()) | Err(RecvTimeoutError::Disconnected) => Dispatch::Final,
    }
}

/// Tracks 1-tick hit-test probes and multi-tick settling when a 1-tick probe is not yet matched.
struct ProbeTracker {
    last_toggle: Option<Instant>,
    pending_immediate: bool,
    settling: Option<SettlingState>,
}

struct SettlingState {
    toggled_at: Instant,
    initial_status: Option<ProbeStatus>,
    ticks_checked: u32,
}

impl ProbeTracker {
    const fn new(last_toggle: Option<Instant>) -> Self {
        Self {
            last_toggle,
            pending_immediate: last_toggle.is_some(),
            settling: None,
        }
    }

    fn terminal(&mut self, reason: &'static str, now: Instant) -> Option<Value> {
        let settle = self.settling.take();
        if !std::mem::take(&mut self.pending_immediate) && settle.is_none() {
            return None;
        }
        let at = self.last_toggle.take()?;
        Some(json!({
            "outcome": "cancelled",
            "reason": reason,
            "ticksChecked": settle.as_ref().map_or(0, |s| s.ticks_checked),
            "initialStatus": settle.and_then(|s| s.initial_status),
            "sinceSetIgnoreMs": now.duration_since(at).as_secs_f64() * 1000.0,
        }))
    }

    fn finish_terminal(&mut self, reason: &'static str, now: Instant, log: &PocLog) {
        if let Some(payload) = self.terminal(reason, now) {
            log.write("probe_settle", &payload);
        }
    }

    fn on_tick(
        &mut self,
        ctx: &Context,
        now: Instant,
        ignoring: bool,
        cursor: Option<Cursor>,
        in_region: Option<bool>,
    ) {
        if self.pending_immediate {
            self.pending_immediate = false;
            let since_ms = self
                .last_toggle
                .map(|t| now.duration_since(t).as_secs_f64() * 1000.0);
            let (payload, status) = build_probe_json(
                ctx.handle,
                cursor.map(|c| c.screen),
                cursor.map(|c| c.client),
                ignoring,
                ctx.is_focused(),
                since_ms,
                in_region,
            );
            ctx.log.write("probe", &payload);
            if let Some(toggled_at) = self
                .last_toggle
                .filter(|_| status != Some(ProbeStatus::Matched))
            {
                self.settling = Some(SettlingState {
                    toggled_at,
                    initial_status: status,
                    ticks_checked: 1,
                });
            }
        } else if let Some(mut settle) = self.settling.take() {
            settle.ticks_checked += 1;
            let elapsed = now.duration_since(settle.toggled_at);
            let (payload, status) = build_probe_json(
                ctx.handle,
                cursor.map(|c| c.screen),
                cursor.map(|c| c.client),
                ignoring,
                ctx.is_focused(),
                Some(elapsed.as_secs_f64() * 1000.0),
                in_region,
            );
            if status == Some(ProbeStatus::Matched) {
                ctx.log.write(
                    "probe_settle",
                    &json!({
                        "outcome": "settled",
                        "ticksChecked": settle.ticks_checked,
                        "initialStatus": settle.initial_status,
                        "probe": payload,
                    }),
                );
            } else if elapsed >= SELF_TEST_SETTLE {
                ctx.log.write(
                    "probe_settle",
                    &json!({
                        "outcome": "persistent_mismatch",
                        "ticksChecked": settle.ticks_checked,
                        "initialStatus": settle.initial_status,
                        "probe": payload,
                    }),
                );
            } else {
                self.settling = Some(settle);
            }
        }
    }

    fn on_toggle(
        &mut self,
        ctx: &Context,
        previous_ignoring: bool,
        toggled_at: Instant,
        cursor: Option<Cursor>,
        in_region: Option<bool>,
    ) {
        if let Some(settle) = self.settling.take() {
            let elapsed = toggled_at.duration_since(settle.toggled_at);
            let (payload, _) = build_probe_json(
                ctx.handle,
                cursor.map(|c| c.screen),
                cursor.map(|c| c.client),
                previous_ignoring,
                ctx.is_focused(),
                Some(elapsed.as_secs_f64() * 1000.0),
                in_region,
            );
            ctx.log.write(
                "probe_settle",
                &json!({
                    "outcome": "superseded_by_toggle",
                    "ticksChecked": settle.ticks_checked,
                    "initialStatus": settle.initial_status,
                    "probe": payload,
                }),
            );
        }
        self.last_toggle = Some(toggled_at);
        self.pending_immediate = true;
    }
}

/// Tick counters for one [`STATS_PERIOD`], including the watcher thread's own CPU time.
struct Stats {
    since: Instant,
    cpu_since: Option<Duration>,
    last_tick: Instant,
    inside: u32,
    near: u32,
    mid: u32,
    far: u32,
    max_gap: Duration,
}

impl Stats {
    const fn new(now: Instant, cpu: Option<Duration>) -> Self {
        Self {
            since: now,
            cpu_since: cpu,
            last_tick: now,
            inside: 0,
            near: 0,
            mid: 0,
            far: 0,
            max_gap: Duration::ZERO,
        }
    }

    fn tick(&mut self, now: Instant) {
        self.max_gap = self.max_gap.max(now.duration_since(self.last_tick));
        self.last_tick = now;
    }

    /// Counts the tick and writes a `stats` record once per period.
    fn record(&mut self, log: &PocLog, now: Instant, zone: Zone, ignoring: Option<bool>) {
        match zone {
            Zone::Inside => self.inside += 1,
            Zone::Near => self.near += 1,
            Zone::Mid => self.mid += 1,
            Zone::Far => self.far += 1,
        }
        let period = now.duration_since(self.since);
        if period < STATS_PERIOD {
            return;
        }
        let cpu_now = thread_cpu_time();
        let cpu = cpu_now
            .zip(self.cpu_since)
            .map(|(a, b)| a.saturating_sub(b));
        log.write(
            "stats",
            &json!({
                "periodMs": period.as_secs_f64() * 1000.0,
                "ticks": {"inside": self.inside, "near": self.near, "mid": self.mid, "far": self.far},
                "maxGapMs": self.max_gap.as_secs_f64() * 1000.0,
                "watcherCpuMs": cpu.map(|d| d.as_secs_f64() * 1000.0),
                "watcherCpuPercent": cpu.map(|d| 100.0 * d.as_secs_f64() / period.as_secs_f64()),
                "zone": zone,
                "ignoring": ignoring,
            }),
        );
        *self = Self::new(now, cpu_now);
    }
}

// Always supersede any prior interactive request, even on a stale passive read.
fn shutdown_style(
    degraded: bool,
    restore: impl FnOnce() -> bool,
    read: impl FnOnce() -> Option<ExStyle>,
    hide: impl FnOnce() -> bool,
) -> bool {
    let accepted = restore();
    let passive = confirm_click_through(Some(true), read).is_some();
    if degraded || !accepted || !passive {
        return hide();
    }
    true
}

/// Setup enabled click-through. Even diagnostics require a live eligible region.
fn initial_ignore(
    diagnostic: bool,
    probe: impl FnOnce() -> Result<Instant, Refusal>,
) -> Result<(Option<bool>, Option<Instant>), Refusal> {
    if !diagnostic {
        return Ok((Some(true), None));
    }
    match probe() {
        Ok(at) => Ok((Some(true), Some(at))),
        Err(Refusal::Stale) => Ok((None, None)),
        Err(Refusal::Failed) => Err(Refusal::Failed),
    }
}

fn probes<T>(first: Result<T, Refusal>, second: Result<T, Refusal>) -> Result<(T, T), Refusal> {
    match (first, second) {
        (Ok(a), Ok(b)) => Ok((a, b)),
        (Err(Refusal::Failed), _) | (_, Err(Refusal::Failed)) => Err(Refusal::Failed),
        _ => Err(Refusal::Stale),
    }
}

fn run_probes<T>(
    mut probe: impl FnMut(bool) -> Result<T, Refusal>,
    stopped: impl FnOnce() -> bool,
    degrade: impl FnOnce(),
) -> Result<(T, T), Refusal> {
    let first = probe(false);
    if matches!(first, Err(Refusal::Failed)) {
        degrade();
        return Err(Refusal::Failed);
    }
    if stopped() {
        return first.and(Err(Refusal::Stale));
    }
    let second = probe(true);
    if matches!(second, Err(Refusal::Failed)) {
        degrade();
        return Err(Refusal::Failed);
    }
    probes(first, second)
}

/// A queued window operation may return success before Windows changes its style.
/// Recheck click-through on the next tick before accepting any input.
fn confirm_click_through(
    requested: Option<bool>,
    style: impl FnOnce() -> Option<ExStyle>,
) -> Option<bool> {
    requested.filter(|&value| style().is_some_and(|s| s.matches_ignoring(value)))
}

const RETRY_DELAY: Duration = Duration::from_millis(100);
const MAX_RETRIES: u8 = 3;

#[derive(Debug, PartialEq, Eq)]
enum Mode {
    Tracking,
    DegradedPassive,
}

#[derive(Debug, PartialEq, Eq)]
enum Refusal {
    Stale,
    Failed,
}

struct Ignore {
    desired: bool,
    last_dispatched: Option<bool>,
    observed: Option<bool>,
    retries: u8,
    due: Instant,
    mode: Mode,
}

impl Ignore {
    const fn new(last_dispatched: Option<bool>, now: Instant) -> Self {
        Self {
            desired: true,
            last_dispatched,
            observed: None,
            retries: 0,
            due: now,
            mode: Mode::Tracking,
        }
    }

    fn retry(&mut self, completed: Instant) {
        if self.retries >= MAX_RETRIES {
            self.mode = Mode::DegradedPassive;
        } else {
            self.retries += 1;
            self.due = completed + RETRY_DELAY;
        }
    }

    fn pause(&self, interval: Duration, now: Instant) -> Duration {
        interval.min(self.due.saturating_duration_since(now))
    }

    fn confirm(&mut self, read: impl FnOnce() -> Option<ExStyle>, now: impl Fn() -> Instant) {
        self.observed = confirm_click_through(self.last_dispatched, read);
        if self.observed.is_none() {
            self.retry(now());
        } else {
            self.retries = 0;
            self.due = now() + IDLE_INTERVAL;
        }
    }

    fn tick(
        &mut self,
        zone: Zone,
        read: impl FnOnce() -> Option<ExStyle>,
        apply: impl FnOnce(bool) -> Result<Instant, Refusal>,
        now: impl Fn() -> Instant,
    ) -> Option<(bool, Instant)> {
        if self.mode == Mode::DegradedPassive {
            return None;
        }
        let passive = zone != Zone::Inside;
        if !self.desired && passive {
            // Leaving preempts an unconfirmed interactive request.
            self.retries = 0;
        } else if now() < self.due && (self.observed.is_none() || passive == self.desired) {
            return None;
        } else if self.last_dispatched == Some(self.desired) {
            // Tao may suppress identical writes. Retry observation after acceptance.
            self.confirm(read, &now);
            if self.observed.is_none() || passive == self.desired {
                return None;
            }
        }

        self.desired = passive || self.observed.is_none();
        self.observed = None;
        match apply(self.desired) {
            Ok(at) => {
                self.last_dispatched = Some(self.desired);
                self.retries = 0;
                self.due = at + NEAR_INTERVAL;
                return Some((self.desired, at));
            }
            Err(Refusal::Stale) => {
                // Reconfirm passive after refusal or a compensating write.
                self.desired = true;
                self.due = now() + NEAR_INTERVAL;
            }
            Err(Refusal::Failed) if self.desired => self.retry(now()),
            Err(Refusal::Failed) => self.mode = Mode::DegradedPassive,
        }
        None
    }
}

fn evaluated(
    snapshot: &RegionSnapshot,
    live: Option<NativeGeometry>,
    passive: bool,
    observed: Option<bool>,
    style: Option<ExStyle>,
) -> Option<bool> {
    if !snapshot.agrees(live)
        || observed != Some(passive)
        || (snapshot.regions.is_empty() && !passive)
    {
        return None;
    }
    let matches = if passive {
        style.is_some_and(|s| s.matches_ignoring(true) && s.is_layered())
    } else {
        style.is_some_and(|s| s.matches_ignoring(false))
    };
    matches.then_some(passive)
}

fn current_hit(
    snapshot: &RegionSnapshot,
    point: Option<(i32, i32)>,
    bounds: Option<PhysicalRect>,
    dpi: u32,
) -> Option<(f64, &str)> {
    let (x, y) = point?;
    let rect = bounds?;
    let (width, height) = (
        i32::try_from(rect.width).ok()?,
        i32::try_from(rect.height).ok()?,
    );
    if dpi == 0
        || snapshot.client_bounds != bounds
        || snapshot.native_dpi != dpi
        || !snapshot.dpi_scale.is_finite()
        || (snapshot.dpi_scale - f64::from(dpi) / 96.0).abs() > 1e-6
        || !(0..width).contains(&x)
        || !(0..height).contains(&y)
        || !snapshot.fits_within(width, height)
    {
        return None;
    }
    snapshot.nearest(x, y)
}

// The hit keeps its original id. Only the zone log receives this projection.
fn zone_region(hit: Option<(f64, &str)>) -> Option<&str> {
    use super::ui_event::{REDACTED, has_nonce_shape};
    hit.map(|(_, id)| if has_nonce_shape(id) { REDACTED } else { id })
}

type SnapshotKey = (u64, u64, u64, u64, u64, u64, u64);

const fn snapshot_key(snapshot: &RegionSnapshot) -> SnapshotKey {
    (
        snapshot.watcher_epoch,
        snapshot.webview_session,
        snapshot.committed_attempt,
        snapshot.revision,
        snapshot.authority_generation,
        snapshot.geometry_generation,
        snapshot.dpi_scale.to_bits(),
    )
}

fn current_key(snapshot: &RegionSnapshot, key: SnapshotKey) -> bool {
    snapshot_key(snapshot) == key && !snapshot.regions.is_empty()
}

fn guarded_write(
    ignoring: bool,
    mut set: impl FnMut(bool) -> Result<(), Refusal>,
    valid: impl FnOnce() -> bool,
) -> Result<Instant, Refusal> {
    set(ignoring)?;
    if !ignoring && !valid() {
        set(true)?;
        return Err(Refusal::Stale);
    }
    Ok(Instant::now())
}

fn settle(
    duration: Duration,
    valid: impl Fn() -> bool,
    elapsed: impl Fn() -> Duration,
    mut park: impl FnMut(Duration),
) -> bool {
    while valid() {
        let left = duration.saturating_sub(elapsed());
        if left.is_zero() {
            return true;
        }
        park(left.min(NEAR_INTERVAL));
    }
    false
}

struct InteractiveGuard {
    deadline: Instant,
    snapshot: Arc<RegionSnapshot>,
    key: SnapshotKey,
}

impl InteractiveGuard {
    fn new(snapshot: &Arc<RegionSnapshot>) -> Self {
        Self {
            snapshot: Arc::clone(snapshot),
            deadline: Instant::now() + OWNER_TIMEOUT,
            key: snapshot_key(snapshot),
        }
    }

    fn eligible(
        &self,
        snapshot: &RegionSnapshot,
        point: Option<(i32, i32)>,
        live: NativeGeometry,
        now: Instant,
    ) -> bool {
        now <= self.deadline
            && current_key(snapshot, self.key)
            && snapshot.agrees(Some(live))
            && current_hit(snapshot, point, Some(live.bounds), live.dpi)
                .is_some_and(|(d, _)| d <= 0.0)
    }
}

struct Tracking {
    state: Ignore,
    zone: Zone,
    seen: Option<SnapshotKey>,
    probes: ProbeTracker,
    last_screen: Option<(i32, i32)>,
    last_move: Instant,
    stats: Option<Stats>,
}

impl Tracking {
    fn step_active_tick(
        &mut self,
        store: &RegionStore,
        status: &WatcherStatus,
        pending: &AtomicBool,
        read_style: impl FnOnce() -> Option<ExStyle>,
        sample: impl FnOnce(&mut Self) -> Duration,
        ensure: impl FnOnce(bool),
    ) -> Duration {
        let interval = if self.stats.is_none()
            && !status.drift_seen.load(Ordering::SeqCst)
            && !store.has_authority_work()
            && !store.has_confirmed()
            && !store.has_lost_session()
            && self.state.mode == Mode::Tracking
            && self.state.observed != Some(false)
            && self.state.desired
            && self.state.last_dispatched == Some(true)
        {
            if Instant::now() >= self.state.due {
                self.state.confirm(read_style, Instant::now);
            }
            IDLE_INTERVAL
        } else {
            sample(self)
        };
        if self.state.mode == Mode::DegradedPassive {
            status.degrade(pending, ensure);
        }
        interval
    }
}

fn wait_contained(stop: &AtomicBool, mut park: impl FnMut()) {
    while !stop.load(Ordering::Acquire) {
        park();
    }
}

fn contain(
    stop: &AtomicBool,
    contained: &AtomicBool,
    mut attempt: impl FnMut(),
    mut backoff: impl FnMut(),
) -> bool {
    while !stop.load(Ordering::Acquire) {
        if contained.load(Ordering::Acquire) {
            return true;
        }
        attempt();
        if !stop.load(Ordering::Acquire) {
            backoff();
        }
    }
    false
}

impl Context {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    fn is_focused(&self) -> bool {
        self.focused.load(Ordering::Relaxed)
    }

    fn failure(&self, op: &str) {
        eprintln!("cursor watcher failed ({op})");
        self.log.write(
            "error",
            &json!({"op": op, "message": super::ui_event::REDACTED}),
        );
    }

    fn submit<T: Send + 'static>(
        self: &Arc<Self>,
        ticket: Arc<AtomicBool>,
        action: impl FnOnce(&Self, &AtomicBool) -> T + Send + 'static,
    ) -> Receiver<T> {
        let (tx, rx) = mpsc::channel();
        let Some(permit) = Permit::take(&self.dispatches) else {
            return rx;
        };
        let ctx = Arc::clone(self);
        // A blocked dispatcher must never block the joined worker or stop.
        drop(tauri::async_runtime::spawn_blocking(move || {
            let running = Arc::new(permit);
            let queued = Arc::clone(&running);
            let window = ctx.window.clone();
            let _ = window.run_on_main_thread(move || {
                let _held = queued;
                if ctx.handle.on_owner_thread() {
                    if ctx.stopped() {
                        return;
                    }
                    let Some(flight) = ctx.pin() else {
                        return;
                    };
                    if ctx.contained.load(Ordering::Acquire) {
                        return;
                    }
                    let result = action(&ctx, &ticket);
                    drop(flight);
                    let _ = tx.send(result);
                }
            });
            drop(running);
        }));
        rx
    }

    fn on_owner<T: Send + 'static>(
        self: &Arc<Self>,
        action: impl FnOnce(&Self, &AtomicBool) -> T + Send + 'static,
    ) -> Option<T> {
        if self.stopped() {
            return None;
        }
        let ticket = Arc::new(AtomicBool::new(true));
        let rx = self.submit(Arc::clone(&ticket), action);
        owner_reply(&rx, &ticket, &self.stop, || {})
    }

    fn eligible(&self, guard: &InteractiveGuard) -> bool {
        let snapshot = &guard.snapshot;
        let mut live = None;
        if !self.status.owner_geometry(&self.store, snapshot, || {
            live = super::native_geometry(self.handle);
            live
        }) {
            return false;
        }
        let point = self.handle.cursor().map(|c| c.client);
        live.is_some_and(|g| guard.eligible(snapshot, point, g, Instant::now()))
            && self.status.is_active()
            && self.store.current_attempt(snapshot.committed_attempt)
            && Instant::now() <= guard.deadline
    }

    fn set_ignoring(
        self: &Arc<Self>,
        ignoring: bool,
        snapshot: &Arc<RegionSnapshot>,
    ) -> Result<Instant, Refusal> {
        // Fence old confirmations before dispatch without waiting for the store.
        // Adding two preserves the parity of an overlapping Flight.
        #[allow(
            deprecated,
            reason = "try_update is unavailable on the declared Rust 1.85 minimum"
        )]
        let _ = self
            .status
            .mutation_seq
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| {
                Some(n.saturating_add(2))
            });
        let deadline = Instant::now() + OWNER_TIMEOUT;
        let guard = (!ignoring).then(|| InteractiveGuard::new(snapshot));
        let result = self.on_owner(move |ctx, ticket| {
            if !claim(ticket, &ctx.stop, || {
                guard.as_ref().is_none_or(|g| ctx.eligible(g))
            }) {
                return Err(Refusal::Stale);
            }
            guarded_write(
                ignoring,
                |value| {
                    if !within(deadline, &ctx.status.stop_deadline, Instant::now())
                        || (!value && ctx.stopped())
                    {
                        return Err(Refusal::Failed);
                    }
                    ctx.status
                        .mutate(|| ctx.window.set_ignore_cursor_events(value))
                        .map_err(|_| Refusal::Failed)
                },
                || !ctx.stopped() && guard.as_ref().is_some_and(|g| ctx.eligible(g)),
            )
        });
        let outcome = result.unwrap_or(Err(Refusal::Failed));
        if matches!(outcome, Err(Refusal::Failed)) && !self.stopped() {
            self.failure("set_ignore_cursor_events");
        }
        outcome
    }

    fn wait_running(&self, duration: Duration, guard: Option<&InteractiveGuard>) -> bool {
        let start = Instant::now();
        settle(
            duration,
            || !self.stopped() && guard.is_none_or(|g| self.eligible(g)),
            || start.elapsed(),
            thread::park_timeout,
        )
    }

    fn diagnostic_probe(
        self: &Arc<Self>,
        center: Option<(i32, i32)>,
        center_client: Option<(i32, i32)>,
        corner: Option<(i32, i32)>,
    ) -> impl Fn(bool) -> Result<(Value, Value, Instant), Refusal> + '_ {
        let settle_remainder = SELF_TEST_SETTLE.saturating_sub(NEAR_INTERVAL);
        move |ignoring: bool| {
            let snapshot = self.store.load();
            let guard = InteractiveGuard::new(&snapshot);
            let at = self.set_ignoring(ignoring, &snapshot)?;
            let sample = |screen, point| {
                let live = self.store.load();
                let geometry = self
                    .status
                    .drift(&self.store, &live, || super::native_geometry(self.handle));
                let inside = geometry.filter(|g| live.agrees(Some(*g))).and_then(|g| {
                    current_hit(&live, point, Some(g.bounds), g.dpi).map(|hit| hit.0 <= 0.0)
                });
                build_probe_json(
                    self.handle,
                    screen,
                    point,
                    ignoring,
                    self.is_focused(),
                    Some(at.elapsed().as_secs_f64() * 1000.0),
                    inside,
                )
                .0
            };
            let immediate_center = sample(center, center_client);
            if !self.wait_running(NEAR_INTERVAL, Some(&guard)) {
                return Err(Refusal::Stale);
            }
            let one_tick_center = sample(center, center_client);
            if !self.wait_running(settle_remainder, Some(&guard)) {
                return Err(Refusal::Stale);
            }
            let center_diag = sample(center, center_client);
            let corner_diag = sample(corner, Some(TRANSPARENT_PROBE));
            let owns = json!({
                "center": center_diag.get("ownsPoint").cloned().unwrap_or(Value::Null),
                "transparentCorner": corner_diag.get("ownsPoint").cloned().unwrap_or(Value::Null),
            });
            let diag = json!({
                "immediateCenter": immediate_center,
                "oneNearTickCenter": one_tick_center,
                "center": center_diag,
                "transparentCorner": corner_diag,
            });
            Ok((owns, diag, at))
        }
    }

    /// Records what system hit-testing reports in both states at the window centre (where the
    /// harness draws the island) and at a corner pixel that is always transparent. If the
    /// transparent pixel is ours while interactive, click-through is window-wide, not per-pixel.
    /// Diagnostic only: `WindowFromPoint` behaviour for click-through windows is UNVERIFIED in docs.
    fn self_test(self: &Arc<Self>) -> Result<Instant, Refusal> {
        if !self.wait_running(SELF_TEST_SETTLE, None)
            || confirm_click_through(Some(true), || self.handle.try_ex_style()).is_none()
        {
            return Err(Refusal::Stale);
        }
        let size = self.handle.client_size();
        let center_client = size.map(|(w, h)| (w / 2, h / 2));
        let center = center_client.and_then(|c| self.handle.to_screen(c));
        let corner = self.handle.to_screen(TRANSPARENT_PROBE);
        let probe = self.diagnostic_probe(center, center_client, corner);
        let ((interactive, interactive_diag, _), (ignoring, ignoring_diag, last_toggle)) =
            run_probes(
                probe,
                || self.stopped(),
                || {
                    self.status
                        .degrade(&self.degraded_pending, |d| self.ensure_passive(d));
                },
            )?;
        self.log.write(
            "selftest",
            &json!({
                "center": center,
                "transparentCorner": corner,
                "ownsPointWhenInteractive": interactive,
                "ownsPointWhenIgnoring": ignoring,
                "diagnosticsWhenInteractive": interactive_diag,
                "diagnosticsWhenIgnoring": ignoring_diag,
                "nativeDpi": self.handle.dpi(),
                "clientSize": size,
            }),
        );
        Ok(last_toggle)
    }

    /// Records a newly seen snapshot and whether it fits the current client area (POC-008).
    fn log_regions(&self, snapshot: &RegionSnapshot, client_size: Option<(i32, i32)>, dpi: u32) {
        self.log.write(
            "regions",
            &json!({
                "revision": snapshot.revision,
                "authorityGeneration": snapshot.authority_generation,
                "geometryGeneration": snapshot.geometry_generation,
                "dpiScale": snapshot.dpi_scale,
                "nativeScale": (dpi != 0).then(|| f64::from(dpi) / 96.0),
                "count": snapshot.regions.len(),
                "clientSize": client_size,
                "inBounds": client_size.map(|(w, h)| snapshot.fits_within(w, h)),
            }),
        );
    }

    fn run(self: &Arc<Self>) -> Mode {
        let Ok((initial, initial_toggle)) =
            initial_ignore(self.log.is_enabled() && !self.stopped(), || {
                self.self_test()
            })
        else {
            let mut state = Ignore::new(None, Instant::now());
            state.mode = Mode::DegradedPassive;
            self.step_degraded_containment(&state);
            return Mode::DegradedPassive;
        };
        let now = Instant::now();
        let mut tracking = Tracking {
            state: Ignore::new(initial, now),
            zone: Zone::Far,
            seen: None,
            probes: ProbeTracker::new(initial_toggle),
            last_screen: None,
            last_move: now,
            stats: self
                .log
                .is_enabled()
                .then(|| Stats::new(now, thread_cpu_time())),
        };
        while !self.stopped() {
            let interval = tracking.step_active_tick(
                &self.store,
                &self.status,
                &self.degraded_pending,
                || self.handle.try_ex_style(),
                |t| self.sample_tick(t),
                |d| self.ensure_passive(d),
            );
            if tracking.state.mode == Mode::DegradedPassive {
                tracking
                    .probes
                    .finish_terminal("degraded_passive", Instant::now(), &self.log);
                self.step_degraded_containment(&tracking.state);
                return Mode::DegradedPassive;
            }
            if !self.stopped() {
                Self::sleep_until_next(&tracking.state, interval);
            }
        }
        tracking
            .probes
            .finish_terminal("stop", Instant::now(), &self.log);
        tracking.state.mode
    }

    fn step_degraded_containment(self: &Arc<Self>, state: &Ignore) {
        self.status.degrade(&self.degraded_pending, |d| {
            if !self.contained.load(Ordering::Acquire) {
                self.ensure_passive(d);
            }
        });
        self.store.try_unwatch(&self.lease);
        self.log.write(
            "degraded_passive",
            &json!({
                "desired": state.desired, "lastDispatched": state.last_dispatched,
                "retries": state.retries
            }),
        );
        let contained = contain(
            &self.stop,
            &self.contained,
            || self.ensure_passive(true),
            || thread::park_timeout(IDLE_INTERVAL),
        );
        if contained && self.contained.load(Ordering::Acquire) {
            self.log.write("degraded_contained", &json!({}));
            wait_contained(&self.stop, || thread::park_timeout(IDLE_INTERVAL));
        }
    }

    fn record_observation(
        &self,
        snapshot: &Arc<RegionSnapshot>,
        live: Option<NativeGeometry>,
        zone: Zone,
        state: &Ignore,
        cursor: Option<Cursor>,
        seq: Option<u64>,
    ) {
        let value = if state.mode == Mode::Tracking
            && (snapshot.regions.is_empty() || cursor.is_some())
            && seq.is_some()
            && !self.stopped()
        {
            evaluated(
                snapshot,
                live,
                zone != Zone::Inside,
                state.observed,
                self.handle.try_ex_style(),
            )
        } else {
            None
        };
        self.store.observe(snapshot, &self.lease, seq.zip(value));
    }

    fn sample_tick(self: &Arc<Self>, t: &mut Tracking) -> Duration {
        let now = Instant::now();
        if let Some(stats) = &mut t.stats {
            stats.tick(now);
        }
        if self.status.drift_seen.load(Ordering::SeqCst) {
            self.store.drain_drift();
        }
        let seq = self.status.stable();
        let snapshot = self.store.load();
        let key = snapshot_key(&snapshot);
        let changed = t.seen.replace(key) != Some(key);
        if changed {
            t.zone = Zone::Far;
            t.last_move = now;
        }
        let logging = t.stats.is_some();
        let empty = snapshot.regions.is_empty();
        let probing = logging && (t.probes.pending_immediate || t.probes.settling.is_some());
        let cursor = (!empty || probing).then(|| self.handle.cursor()).flatten();
        let live = self.status.drift(&self.store, &snapshot, || {
            super::native_geometry(self.handle)
        });
        if let Some(session) = self.store.take_lost_session() {
            // Only a notification. The caller must obtain a complete new bootstrap.
            if self
                .window
                .emit_to("island", "layout:constraints-changed", session)
                .is_err()
            {
                self.failure("layout_notification");
            }
        }
        let (bounds, dpi) = live
            .filter(|g| snapshot.agrees(Some(*g)))
            .map_or((None, 0), |g| (Some(g.bounds), g.dpi));
        let screen = cursor.map(|c| c.screen);
        if screen != t.last_screen {
            t.last_screen = screen;
            t.last_move = now;
        }
        let nearest = current_hit(&snapshot, cursor.map(|c| c.client), bounds, dpi);
        let in_region = nearest.map(|(distance, _)| distance <= 0.0);
        let previous = t.state.last_dispatched;
        if let Some(value) = previous.filter(|_| probing) {
            t.probes.on_tick(self, now, value, cursor, in_region);
        }
        if logging && changed {
            self.log_regions(&snapshot, self.handle.client_size(), dpi);
        }
        let next = next_zone(t.zone, nearest.map(|hit| hit.0));
        let event = t.state.tick(
            next,
            || self.handle.try_ex_style(),
            |value| self.set_ignoring(value, &snapshot),
            Instant::now,
        );
        if t.state.mode == Mode::DegradedPassive {
            return IDLE_INTERVAL;
        }
        self.record_observation(&snapshot, live, next, &t.state, cursor, seq);
        if let Some((target, at)) = event.filter(|_| logging) {
            t.probes
                .on_toggle(self, previous.unwrap_or(target), at, cursor, in_region);
        }
        let ignoring = t.state.observed;
        if logging && next != t.zone {
            self.log.write(
                "zone",
                &json!({
                    "from": t.zone, "to": next, "ignoring": ignoring,
                    "region": zone_region(nearest), "distance": nearest.map(|hit| hit.0),
                    "screen": screen, "client": cursor.map(|c| c.client),
                    "revision": snapshot.revision,
                }),
            );
        }
        t.zone = next;
        if let Some(stats) = &mut t.stats {
            stats.record(&self.log, now, next, ignoring);
        }
        if ignoring.is_none() || (logging && t.probes.settling.is_some()) {
            MID_INTERVAL
        } else if empty {
            IDLE_INTERVAL
        } else {
            poll_interval(next, now.duration_since(t.last_move))
        }
    }

    fn sleep_until_next(state: &Ignore, interval: Duration) {
        let pause = state.pause(interval, Instant::now());
        if pause.is_zero() {
            return;
        }
        if pause <= NEAR_INTERVAL {
            // Avoid coarse park rounding for the short poll.
            thread::sleep(pause);
        } else {
            thread::park_timeout(pause);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normal_start_never_runs_the_interactive_probe() {
        let mut calls = 0;
        let state = initial_ignore(false, || {
            calls += 1;
            Err(Refusal::Failed)
        });
        assert_eq!(state, Ok((Some(true), None)));
        assert_eq!(calls, 0);
    }

    #[test]
    fn interrupted_probe_recovers_even_with_empty_regions() -> anyhow::Result<()> {
        let start = Instant::now();
        let Ok((initial, _)) = initial_ignore(true, || Err(Refusal::Stale)) else {
            anyhow::bail!("stale probe");
        };
        let mut state = Ignore::new(initial, start);
        let read = || Some(ExStyle::new(0x0008_0020));
        let _ = state.tick(Zone::Far, read, |_| Err(Refusal::Failed), || start);
        let due = state.due;
        assert_eq!(due, start + RETRY_DELAY);
        let event = state.tick(Zone::Inside, read, |_| Ok(due), || due);
        assert_eq!(event, Some((true, due)));
        assert!(ProbeTracker::new(event.map(|(_, at)| at)).pending_immediate);
        let next = due + NEAR_INTERVAL;
        let event = state.tick(Zone::Inside, read, |_| Ok(next), || next);
        assert_eq!(event, Some((false, next)));
        Ok(())
    }

    #[test]
    fn persistent_failure_degrades_without_forcing_interaction() {
        let start = Instant::now();
        for accepted in [false, true] {
            let mut state = Ignore::new(None, start);
            let mut targets = Vec::new();
            for i in 0..100 {
                let now = start + RETRY_DELAY * i;
                let _ = state.tick(
                    Zone::Inside,
                    || Some(ExStyle::new(0x20)),
                    |value| {
                        targets.push(value);
                        accepted.then_some(now).ok_or(Refusal::Failed)
                    },
                    || now,
                );
            }
            assert_eq!(targets.len(), if accepted { 1 } else { 4 });
            assert!(targets.iter().all(|&value| value));
            assert_eq!(state.mode, Mode::DegradedPassive);
        }
    }

    #[test]
    fn cancellation_fences_queued_work() {
        let stop = AtomicBool::new(false);
        let ticket = AtomicBool::new(true);
        let (tx, rx) = mpsc::channel::<()>();
        let reply = owner_reply(&rx, &ticket, &stop, || stop.store(true, Ordering::Release));
        assert_eq!(reply, None);
        assert!(!ticket.load(Ordering::Acquire));
        assert!(!claim(&ticket, &stop, || true));
        drop(tx);
    }

    #[test]
    fn one_flight_and_no_revival_after_teardown() -> std::io::Result<()> {
        let busy = WatcherStatus::new();
        let flight = Flight::take(&busy, || {}).ok_or_else(|| std::io::Error::other("flight"))?;
        let lease = Lease::acquire(-42)?;
        let queued = (Arc::downgrade(&flight), Arc::downgrade(&lease));
        assert!(Flight::take(&busy, || {}).is_none());
        assert!(Lease::acquire(-42).is_err());
        drop((flight, lease));
        assert!(queued.0.upgrade().is_none() && queued.1.upgrade().is_none());
        assert!(Flight::take(&busy, || {}).is_some());
        drop(Lease::acquire(-42)?);
        Ok(())
    }

    #[test]
    fn drop_cancels_joins_and_requests_containment() -> std::io::Result<()> {
        let stop = Arc::new(AtomicBool::new(false));
        let contained = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let result = Arc::clone(&contained);
        let lease = Lease::acquire(-44)?;
        let worker = thread::Builder::new().spawn(move || {
            while !flag.load(Ordering::Acquire) {
                thread::park();
            }
            Mode::Tracking
        })?;
        drop(Watcher {
            stop: Arc::clone(&stop),
            contained: Arc::clone(&contained),
            status: WatcherStatus::new(),
            cleanup: Box::new(move |finished, _| {
                result.store(finished, Ordering::Release);
            }),
            thread: Some((worker, lease)),
        });
        assert!(stop.load(Ordering::Acquire));
        assert!(contained.load(Ordering::Acquire));
        drop(Lease::acquire(-44)?);
        Ok(())
    }

    #[test]
    fn stop_does_not_wait_for_store_cleanup() -> anyhow::Result<()> {
        let store = Arc::new(RegionStore::new());
        let status = WatcherStatus::new();
        let lease = Lease::acquire(-81)?;
        store.watch(&lease, Arc::clone(&status))?;
        let s = store
            .begin_session(store.begin_document(Some([1; 16]))?)?
            .webview_session;
        let a = geometry(rect((80, 32)), 96);
        let proof = store.measure(s, || Some(sample(a.work_area)), || {})?.1;
        let snap = store.publish(s, 7, 1.0, sample_snapshot().regions, Some(&proof))?;
        let target = Arc::clone(&store);
        let id = Arc::downgrade(&lease);
        let (start, wait) = mpsc::channel();
        let (held, ready) = mpsc::channel();
        let (done, released) = mpsc::channel();
        let worker = thread::Builder::new().spawn(move || {
            if wait.recv().is_ok() {
                let writer = target.hold_writer();
                let _ = held.send(());
                thread::sleep(Duration::from_secs(6));
                drop(writer);
            }
            target.unwatch(&id);
            let _ = done.send(());
            Mode::Tracking
        })?;
        let pending = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&pending);
        let owner = Arc::clone(&status);
        let pin = Arc::clone(&lease);
        let contained = Arc::new(AtomicBool::new(false));
        let result = Arc::clone(&contained);
        let flight = Flight::take(&status, move || {
            let _keep = &pin;
            retire_flight(&flag, &AtomicBool::new(false), || {
                let Some(task) = Flight::take(&owner, || {}) else {
                    return;
                };
                let Some(&end) = owner.stop_deadline.get() else {
                    return;
                };
                flag.store(false, Ordering::SeqCst);
                let _ = supervise(
                    end,
                    |_, _| {
                        task.recover(&AtomicBool::new(true), end, || {
                            result.store(true, Ordering::SeqCst);
                        });
                        Dispatch::Contained
                    },
                    thread::park_timeout,
                );
            });
        })
        .ok_or_else(|| anyhow::anyhow!("flight"))?;
        let cleanup = Arc::clone(&status);
        let mut watcher = Watcher {
            stop: Arc::new(AtomicBool::new(false)),
            status: Arc::clone(&status),
            contained: Arc::clone(&contained),
            thread: Some((worker, lease)),
            cleanup: Box::new(move |_, at| {
                shutdown_cleanup(&pending, &cleanup.busy, false, at, || {
                    assert!(Flight::take(&cleanup, || {}).is_none());
                });
            }),
        };
        let mut writes = Vec::new();
        let at = Instant::now();
        let result = guarded_write(
            false,
            |value| {
                writes.push(value);
                if !value {
                    assert!(start.send(()).is_ok() && ready.recv_timeout(OWNER_TIMEOUT).is_ok());
                }
                Ok(())
            },
            || status.owner_geometry(&store, &snap, || Some(geometry(rect((160, 32)), 96))),
        );
        assert!(matches!(result, Err(Refusal::Stale)) && at.elapsed() < OWNER_TIMEOUT);
        assert_eq!(writes, [false, true]);
        assert_eq!(watcher.stop_with_outcome(), ShutdownOutcome::TimedOut);
        drop(flight);
        assert!(contained.load(Ordering::SeqCst) && at.elapsed() < RECOVERY_LIMIT);
        released.recv_timeout(Duration::from_secs(7))?;
        Ok(())
    }

    #[test]
    fn terminal_timeout_cancels_only_the_stalled_ticket() -> anyhow::Result<()> {
        let status = WatcherStatus::new();
        status.deactivate();
        let end = Instant::now() + RECOVERY_LIMIT;
        assert!(status.stop_deadline.set(end).is_ok());
        let flight = Flight::take(&status, || {}).ok_or_else(|| anyhow::anyhow!("flight"))?;
        let done = AtomicBool::new(false);
        let stale = AtomicBool::new(true);
        let (held, rx) = mpsc::channel();
        let mut attempts = 0;
        let writes = std::cell::Cell::new(0);
        let failure = supervise(
            end,
            |errors, _| {
                attempts += 1;
                if attempts == 1 {
                    return wait_dispatch(errors, Some(&rx), Duration::ZERO, &stale, &done);
                }
                let next = AtomicBool::new(true);
                let (tx, ack) = mpsc::channel();
                flight.recover(&stale, end, || writes.set(99));
                flight.recover(&next, end, || {
                    flight.recover(&AtomicBool::new(true), end, || writes.set(99));
                    writes.set(writes.get() + 1);
                    done.store(true, Ordering::Release);
                    assert!(tx.send(()).is_ok());
                });
                wait_dispatch(errors, Some(&ack), Duration::ZERO, &next, &done)
            },
            |_| {},
        );
        assert_eq!((failure, attempts), (None, 2));
        assert_eq!(writes.get(), 1);
        drop(held);
        Ok(())
    }

    #[test]
    fn four_permits_can_free_after_error_budget() {
        let count = Arc::new(AtomicUsize::new(0));
        let mut full: Vec<_> = (0..4).filter_map(|_| Permit::take(&count)).collect();
        let done = AtomicBool::new(false);
        let pauses = std::cell::Cell::new(0_u8);
        let failure = supervise(
            Instant::now() + RECOVERY_LIMIT,
            |errors, _| {
                assert_eq!(errors, 0);
                if pauses.get() == MAX_DISPATCH_ERRORS {
                    drop(full.pop());
                }
                let ticket = AtomicBool::new(true);
                let Some(_slot) = Permit::take(&count) else {
                    return wait_dispatch(errors, None, Duration::ZERO, &ticket, &done);
                };
                dispatch_step(errors, Ok(()), true)
            },
            |_| pauses.set(pauses.get() + 1),
        );
        assert_eq!((failure, pauses.get()), (None, MAX_DISPATCH_ERRORS));
    }

    #[test]
    fn dispatch_counts_ack_without_containment_as_failure() {
        let lost = Err(RecvTimeoutError::Disconnected);
        for n in 0..MAX_DISPATCH_ERRORS - 1 {
            assert_eq!(dispatch_step(n, lost, false), Dispatch::Retry(n + 1));
        }
        let final_try = MAX_DISPATCH_ERRORS - 1;
        assert_eq!(dispatch_step(final_try, lost, false), Dispatch::Final);
        assert_eq!(dispatch_step(final_try, Ok(()), false), Dispatch::Final);
        assert_eq!(dispatch_step(final_try, Ok(()), true), Dispatch::Contained);
        assert_eq!(dispatch_step(final_try, lost, true), Dispatch::Contained);
        assert_eq!(
            dispatch_step(0, Err(RecvTimeoutError::Timeout), false),
            Dispatch::Retry(0)
        );
    }

    #[test]
    fn late_setter_transfers_cleanup_without_a_receiver() -> anyhow::Result<()> {
        let busy = WatcherStatus::new();
        let stop = AtomicBool::new(false);
        let ticket = AtomicBool::new(true);
        let lease = Lease::acquire(-46)?;
        let pin = Arc::downgrade(&lease);
        let flight = Flight::take(&busy, || {}).ok_or_else(|| anyhow::anyhow!("setter"))?;
        let (tx, rx) = mpsc::channel();
        assert!(claim(&ticket, &stop, || true));
        let result = guarded_write(
            false,
            |passive| {
                if passive {
                    return Err(Refusal::Failed);
                }
                stop.store(true, Ordering::SeqCst);
                assert!(Flight::take(&busy, || {}).is_none());
                assert!(Lease::acquire(-46).is_err());
                Ok(())
            },
            || !stop.load(Ordering::Acquire),
        );
        assert_eq!(result, Err(Refusal::Failed));
        drop(rx);
        let mut cleanup = None;
        drop(flight);
        retire_flight(&stop, &AtomicBool::new(false), || {
            cleanup = Flight::take(&busy, || {}).zip(pin.upgrade());
        });
        drop(lease);
        assert!(tx.send(result).is_err());
        assert!(cleanup.is_some());
        assert!(Lease::acquire(-46).is_err());
        drop(cleanup);
        drop(Lease::acquire(-46)?);
        Ok(())
    }

    #[test]
    fn failed_acks_and_dispatch_loss_leave_supervision_live() {
        let start = Instant::now();
        assert_eq!(
            remaining(start + RECOVERY_LIMIT, start),
            Some(RECOVERY_LIMIT)
        );
        assert_eq!(remaining(start, start), None);
        let stop = AtomicBool::new(false);
        let safe = AtomicBool::new(false);
        let mut rounds = 0;
        let mut waits = 0;
        assert!(contain(
            &stop,
            &safe,
            || {
                rounds += 1;
                match rounds {
                    1 | 2 => {
                        let ack = if rounds == 1 {
                            Ok(())
                        } else {
                            Err(RecvTimeoutError::Disconnected)
                        };
                        for n in 0..MAX_DISPATCH_ERRORS {
                            let expected = if n + 1 == MAX_DISPATCH_ERRORS {
                                Dispatch::Final
                            } else {
                                Dispatch::Retry(n + 1)
                            };
                            assert_eq!(dispatch_step(n, ack, false), expected);
                        }
                    }
                    3 => safe.store(true, Ordering::Release),
                    _ => stop.store(true, Ordering::Release),
                }
            },
            || waits += 1
        ));
        assert_eq!((rounds, waits), (3, 3));
    }

    #[test]
    fn failed_compensation_survives_both_passive_results() {
        for second in [
            Ok(Instant::now()),
            Err(Refusal::Failed),
            Err(Refusal::Stale),
        ] {
            let first = guarded_write(
                false,
                |passive| {
                    if passive {
                        Err(Refusal::Failed)
                    } else {
                        Ok(())
                    }
                },
                || false,
            );
            let state = initial_ignore(true, || probes(first, second).map(|(_, at)| at));
            assert_eq!(state, Err(Refusal::Failed));
        }
    }

    #[test]
    fn revoked_or_live_drift_during_setter_rolls_back() {
        for change in 0..8 {
            let snapshot = std::cell::RefCell::new(sample_snapshot());
            let guard = InteractiveGuard::new(&Arc::new(snapshot.borrow().clone()));
            let live = std::cell::Cell::new(((1, 2), (80, 32), 96));
            let valid = || {
                let (p, size, dpi) = live.get();
                guard.eligible(
                    &snapshot.borrow(),
                    Some(p),
                    geometry(rect(size), dpi),
                    guard.deadline,
                )
            };
            assert!(valid());
            let mut writes = Vec::new();
            let result = guarded_write(
                false,
                |value| {
                    writes.push(value);
                    if !value {
                        match change {
                            0 => snapshot.borrow_mut().authority_generation += 1,
                            1 => snapshot.borrow_mut().geometry_generation += 1,
                            2 => snapshot.borrow_mut().revision += 1,
                            3 => snapshot.borrow_mut().regions.clear(),
                            4 => live.set(((79, 2), (80, 32), 96)),
                            5 => live.set(((1, 2), (50, 32), 96)),
                            6 => snapshot.borrow_mut().watcher_epoch += 1,
                            _ => live.set(((1, 2), (80, 32), 144)),
                        }
                    }
                    Ok(())
                },
                valid,
            );
            assert!(matches!(result, Err(Refusal::Stale)));
            assert_eq!(writes, [false, true]);
        }
    }

    #[test]
    fn settle_aborts_on_first_invalid_wake() {
        let valid = std::cell::Cell::new(true);
        assert!(!settle(
            SELF_TEST_SETTLE,
            || valid.get(),
            || Duration::ZERO,
            |pause| {
                assert_eq!(pause, NEAR_INTERVAL);
                valid.set(false);
            }
        ));
        let now = Instant::now();
        let mut tracker = ProbeTracker::new(Some(now));
        assert!(tracker.terminal("stop", now).is_some());
        assert!(tracker.terminal("stop", now).is_none());
    }

    #[test]
    fn shutdown_requires_confirmation_or_hide() {
        for raw in [0, 0x20, 0x0008_0000, 0x0008_0020] {
            let read = || Some(ExStyle::new(raw));
            assert_eq!(
                shutdown_style(false, || true, read, || false),
                raw == 0x0008_0020
            );
            assert!(!shutdown_style(true, || true, read, || false));
            assert!(shutdown_style(true, || false, read, || true));
        }
        assert_eq!(shutdown_result(false, false), ShutdownOutcome::TimedOut);
        assert_eq!(shutdown_result(true, false), ShutdownOutcome::Unconfirmed);
    }

    #[test]
    fn steady_state_skips_reads_and_caps_early_wake() {
        let start = Instant::now();
        let mut state = Ignore::new(Some(true), start);
        let mut reads = 0;
        let ms = Duration::from_millis(1);
        assert!(IDLE_INTERVAL > ms);
        let early = IDLE_INTERVAL.saturating_sub(ms);
        for delay in [Duration::ZERO, early, IDLE_INTERVAL] {
            let now = start + delay;
            let _ = state.tick(
                Zone::Far,
                || {
                    reads += 1;
                    Some(ExStyle::new(0x0008_0020))
                },
                |_| Err(Refusal::Failed),
                || now,
            );
            if delay == early {
                assert_eq!(state.pause(IDLE_INTERVAL, now), ms);
            }
        }
        assert_eq!(reads, 2);
    }

    const fn rect((width, height): (u32, u32)) -> PhysicalRect {
        PhysicalRect {
            x: 0,
            y: 0,
            width,
            height,
        }
    }

    fn geometry(bounds: PhysicalRect, dpi: u32) -> NativeGeometry {
        NativeGeometry {
            bounds,
            work_area: Some(rect((80, 32))),
            dpi,
        }
    }

    fn sample_snapshot() -> RegionSnapshot {
        RegionSnapshot {
            watcher_epoch: 1,
            webview_session: 1,
            committed_attempt: 1,
            client_bounds: Some(rect((80, 32))),
            work_area: Some(rect((80, 32))),
            native_dpi: 96,
            revision: 1,
            authority_generation: 2,
            geometry_generation: 3,
            dpi_scale: 1.0,
            regions: vec![super::super::regions::Region {
                id: "sample".into(),
                x: 0.0,
                y: 0.0,
                w: 60.0,
                h: 20.0,
                margin: 4.0,
            }],
        }
    }

    #[test]
    fn zone_redaction_preserves_hit_identity() -> anyhow::Result<()> {
        let mut snapshot = sample_snapshot();
        let id = format!("feature:{}", "a".repeat(32));
        let region = snapshot
            .regions
            .first_mut()
            .ok_or_else(|| anyhow::anyhow!("region"))?;
        region.id.clone_from(&id);
        let hit = current_hit(&snapshot, Some((1, 2)), snapshot.client_bounds, 96);
        assert_eq!(zone_region(hit), Some(super::super::ui_event::REDACTED));
        assert_eq!(hit, Some((0.0, id.as_str())));
        assert_eq!(zone_region(Some((0.0, "feature:12"))), Some("feature:12"));
        assert_eq!(zone_region(None), None);
        Ok(())
    }

    #[test]
    fn missing_cursor_empty_document_and_invalid_geometry_are_not_hits() {
        let mut snapshot = sample_snapshot();
        let point = Some((1, 2));
        let client = Some(rect((80, 32)));
        let hit = |p, size| current_hit(&snapshot, p, size, 96);
        assert_eq!(hit(point, client), Some((0.0, "sample")));
        assert_eq!(hit(None, client), None);
        assert_eq!(hit(point, None), None);
        assert_eq!(hit(point, Some(rect((50, 32)))), None);
        assert_eq!(hit(Some((-1, 2)), client), None);
        assert_eq!(current_hit(&snapshot, point, client, 192), None);
        assert_eq!(current_hit(&snapshot, point, client, 0), None);
        snapshot.regions.clear();
        assert_eq!(current_hit(&snapshot, point, client, 96), None);
    }

    #[test]
    fn failed_recovery_hands_shutdown_to_last_pin() -> anyhow::Result<()> {
        let busy = WatcherStatus::new();
        let pending = Arc::new(AtomicBool::new(false));
        let rescued = Arc::new(AtomicUsize::new(0));
        let flag = Arc::clone(&pending);
        let count = Arc::clone(&rescued);
        let lease = Lease::acquire(-77)?;
        let task = Flight::take(&busy, move || {
            let _pin = &lease;
            retire_flight(&flag, &AtomicBool::new(false), || {
                assert!(Lease::acquire(-77).is_err());
                count.fetch_add(1, Ordering::SeqCst);
            });
        })
        .ok_or_else(|| anyhow::anyhow!("flight"))?;
        let callback = Arc::clone(&task);
        pending.store(true, Ordering::SeqCst);
        assert!(Flight::take(&busy, || {}).is_none());
        drop(task);
        assert_eq!(rescued.load(Ordering::Acquire), 0);
        drop(callback);
        assert_eq!(rescued.load(Ordering::Acquire), 1);
        drop(Lease::acquire(-77)?);
        Ok(())
    }

    #[test]
    fn blocked_dispatch_is_bounded_and_late_hide_is_refused() {
        let count = Arc::new(AtomicUsize::new(0));
        let mut held = Vec::new();
        for _ in 0..4 {
            held.extend(Permit::take(&count));
        }
        assert_eq!(held.len(), 4);
        assert!(Permit::take(&count).is_none());
        drop(held.pop());
        assert!(Permit::take(&count).is_some());
        let ticket = AtomicBool::new(true);
        ticket.store(false, Ordering::Release);
        let stop = OnceLock::new();
        let now = Instant::now();
        let end = now + RECOVERY_LIMIT;
        assert!(!restore_ticket(&ticket, end, &stop));
        assert!(stop.set(end).is_ok());
        assert!(stop.set(end + RECOVERY_LIMIT).is_err());
        assert!(within(
            end,
            &stop,
            now + RECOVERY_LIMIT.saturating_sub(Duration::from_millis(1))
        ));
        assert!(!within(end + RECOVERY_LIMIT, &stop, end + OWNER_TIMEOUT));
    }

    #[test]
    fn contained_wakes_stay_passive_until_stop() {
        let stop = AtomicBool::new(false);
        let mut wakes = 0;
        wait_contained(&stop, || {
            wakes += 1;
            stop.store(wakes == 2, Ordering::Release);
        });
        assert_eq!(wakes, 2);
    }

    #[test]
    fn larger_or_shifted_client_is_not_eligible() {
        let snapshot = Arc::new(sample_snapshot());
        let guard = InteractiveGuard::new(&snapshot);
        let p = Some((15, 5));
        for bounds in [
            rect((160, 32)),
            PhysicalRect {
                x: 1,
                ..rect((80, 32))
            },
        ] {
            assert!(current_hit(&snapshot, p, Some(bounds), 96).is_none());
            assert!(!guard.eligible(&snapshot, p, geometry(bounds, 96), guard.deadline));
        }
    }

    fn sample(area: Option<PhysicalRect>) -> super::super::regions::Sample {
        super::super::regions::Sample {
            bounds: rect((80, 32)),
            work_area: area,
            dpi: 96,
            nonce: 1,
            handle: None,
            style: None,
        }
    }

    fn watched(id: isize) -> anyhow::Result<(RegionStore, Arc<WatcherStatus>, Arc<Lease>, u64)> {
        let store = RegionStore::new();
        let status = WatcherStatus::new();
        let lease = Lease::acquire(id)?;
        store.watch(&lease, Arc::clone(&status))?;
        let s = store
            .begin_session(store.begin_document(Some([1; 16]))?)?
            .webview_session;
        Ok((store, status, lease, s))
    }

    fn measured(
        store: &RegionStore,
        s: u64,
        id: isize,
        g: NativeGeometry,
    ) -> anyhow::Result<String> {
        Ok(store
            .measure(
                s,
                || {
                    let mut v = sample(g.work_area);
                    v.handle = Some(WindowHandle::fixture(id));
                    Some(v)
                },
                || {},
            )?
            .1)
    }

    fn superseded(recheck: bool) -> anyhow::Result<()> {
        let id = if recheck { -111 } else { -112 };
        for case in 0..3 {
            let (store, _status, _lease, s) = watched(id)?;
            let other = Lease::acquire(id - 10)?;
            let a = geometry(rect((80, 32)), 96);
            let p = measured(&store, s, id, a)?;
            store.publish(s, 7, 1., sample_snapshot().regions, Some(&p))?;
            let old = if recheck {
                measured(&store, s, id, a)?
            } else {
                p
            };
            let gate = std::sync::Barrier::new(2);
            let read = || {
                gate.wait();
                gate.wait();
                if case == 1 {
                    a
                } else {
                    NativeGeometry {
                        work_area: Some(rect((160, 32))),
                        ..a
                    }
                }
            };
            let fresh = thread::scope(|scope| {
                let _ = scope.spawn(|| {
                    if recheck {
                        assert!(!store.revalidate(Some(&old), false, |_| Some(read())));
                    } else {
                        let woke = std::cell::Cell::new(false);
                        let out = store.measure(
                            s,
                            || Some(sample(read().work_area)),
                            || {
                                drop(store.hold_writer());
                                woke.set(true);
                            },
                        );
                        assert!(matches!(out, Err(super::super::RegionError::StaleGeometry)));
                        assert_eq!(woke.get(), case == 0);
                    }
                });
                gate.wait();
                let result = if case == 2 {
                    store
                        .watch(&other, WatcherStatus::new())
                        .map_err(anyhow::Error::from)
                        .and_then(|()| measured(&store, s, other.raw(), a))
                } else {
                    measured(&store, s, id, a)
                };
                gate.wait();
                result
            })?;
            assert_eq!(store.has_measured(), case != 0);
            let _ = store.revalidate(Some(&fresh), false, |_| Some(a));
            let result = store.publish(s, 8, 1., sample_snapshot().regions, Some(&fresh));
            assert_eq!(result.is_ok(), case != 0);
        }
        Ok(())
    }

    #[test]
    fn superseded_measure() -> anyhow::Result<()> {
        superseded(false)
    }

    #[test]
    fn superseded_revalidate() -> anyhow::Result<()> {
        superseded(true)
    }

    fn replacement(id: isize, conflict: bool) -> anyhow::Result<()> {
        let (store, status, _lease, s) = watched(id)?;
        let a = geometry(rect((80, 32)), 96);
        let b = NativeGeometry {
            work_area: Some(rect((160, 32))),
            ..a
        };
        let publish = |r, p: &str| store.publish(s, r, 1., sample_snapshot().regions, Some(p));
        let old = publish(7, &measured(&store, s, id, a)?)?;
        let p = measured(&store, s, id, b)?;
        let check = |g| {
            let _writer = store.hold_writer();
            let _visible = store.hold_snapshot();
            assert!(!status.owner_geometry(&store, &old, || Some(g)));
        };
        check(if conflict { a } else { b });
        assert_eq!(status.drift_seen.load(Ordering::SeqCst), conflict);
        if conflict {
            assert!(publish(8, &p).is_err());
        } else {
            let new = publish(8, &p)?;
            check(b);
            assert!(store.current_attempt(new.committed_attempt));
            assert!(!status.drift_seen.load(Ordering::SeqCst));
        }
        Ok(())
    }

    #[test]
    fn old_guard_agrees_but_replacement_conflicts() -> anyhow::Result<()> {
        replacement(-113, true)
    }

    #[test]
    fn old_guard_mismatch_preserves_matching_replacement() -> anyhow::Result<()> {
        replacement(-114, false)
    }

    #[test]
    fn watch_during_owner_read_isolates_new_epoch() -> anyhow::Result<()> {
        let (store, status, _lease, s) = watched(-115)?;
        let other = Lease::acquire(-116)?;
        let next = WatcherStatus::new();
        let a = geometry(rect((80, 32)), 96);
        let p = measured(&store, s, -115, a)?;
        let old = store.publish(s, 7, 1., sample_snapshot().regions, Some(&p))?;
        let mut fresh = None;
        assert!(!status.owner_geometry(&store, &old, || {
            assert!(store.watch(&other, Arc::clone(&next)).is_ok());
            fresh = measured(&store, s, -116, a).ok();
            None
        }));
        assert!(!status.owner_geometry(&store, &old, || Some(a)));
        assert!(!next.owner_geometry(&store, &old, || None));
        assert!(
            !status.drift_seen.load(Ordering::SeqCst) && !next.drift_seen.load(Ordering::SeqCst)
        );
        store.publish(s, 8, 1., sample_snapshot().regions, fresh.as_deref())?;
        Ok(())
    }

    #[test]
    fn owner_fences_in_flight_measurement() -> anyhow::Result<()> {
        let (store, status, _lease, s) = watched(-117)?;
        let a = geometry(rect((80, 32)), 96);
        let p = measured(&store, s, -117, a)?;
        let old = store.publish(s, 7, 1., sample_snapshot().regions, Some(&p))?;
        store.geometry_changed();
        let result = store.measure(
            s,
            || {
                assert!(!status.owner_geometry(&store, &old, || Some(a)));
                assert!(status.drift_seen.load(Ordering::SeqCst));
                Some(sample(a.work_area))
            },
            || {},
        );
        assert!(result.is_err() && !store.has_measured());
        Ok(())
    }

    #[test]
    fn current_guard_fences_in_flight_conflict() -> anyhow::Result<()> {
        let (store, status, _lease, s) = watched(-131)?;
        let a = geometry(rect((80, 32)), 96);
        let p = measured(&store, s, -131, a)?;
        let old = store.publish(s, 7, 1., sample_snapshot().regions, Some(&p))?;
        assert_eq!(old.committed_attempt, 1);
        let gate = std::sync::Barrier::new(2);
        let result = store.measure(
            s,
            || {
                let b = sample(Some(rect((160, 32))));
                thread::scope(|scope| {
                    let _ = scope.spawn(|| {
                        gate.wait();
                        let _writer = store.hold_writer();
                        let _visible = store.hold_snapshot();
                        assert_eq!(store.issued_attempt.load(Ordering::SeqCst), 2);
                        assert!(store.current_attempt(old.committed_attempt));
                        assert!(!status.owner_geometry(&store, &old, || Some(a)));
                        assert!(status.drift_seen.load(Ordering::SeqCst));
                    });
                    gate.wait();
                });
                Some(b)
            },
            || {},
        );
        assert!(matches!(
            result,
            Err(super::super::RegionError::StaleGeometry)
        ));
        assert!(!store.has_measured());
        assert!(!store.current_attempt(old.committed_attempt));
        Ok(())
    }

    #[test]
    fn stale_guard_fences_live_but_preserves_later_attempt() -> anyhow::Result<()> {
        for recorded in [false, true] {
            let (store, status, _lease, s) = watched(-132)?;
            let a = geometry(rect((80, 32)), 96);
            let b = NativeGeometry {
                work_area: Some(rect((160, 32))),
                ..a
            };
            let publish = |r, p: &str| store.publish(s, r, 1., sample_snapshot().regions, Some(p));
            let old = publish(7, &measured(&store, s, -132, a)?)?;
            let rev8 = publish(8, &measured(&store, s, -132, a)?)?;
            assert_eq!((old.committed_attempt, rev8.committed_attempt), (1, 2));
            assert!(!store.current_attempt(old.committed_attempt));
            let (_, gate) = status
                .cutoff_gate
                .get_or_init(|| (false, std::sync::Barrier::new(2)));
            let proof3 = thread::scope(|scope| {
                let mut owner =
                    Some(scope.spawn(|| status.owner_geometry(&store, &old, || Some(b))));
                gate.wait();
                let cutoff = store.issued_attempt.load(Ordering::SeqCst);
                let mut resume = || {
                    let Some(task) = owner.take() else { return };
                    let issued = store.issued_attempt.load(Ordering::SeqCst);
                    let live = store.current_attempt(rev8.committed_attempt);
                    let ready = store.has_measured();
                    gate.wait();
                    assert!(matches!(task.join(), Ok(false)));
                    assert_eq!((cutoff, issued), (2, 3));
                    assert!(live);
                    assert_eq!(ready, recorded);
                    assert!(status.drift_seen.load(Ordering::SeqCst));
                    assert!(!store.current_attempt(rev8.committed_attempt));
                };
                let result = store.measure(
                    s,
                    || {
                        if !recorded {
                            resume();
                        }
                        Some(sample(a.work_area))
                    },
                    || {},
                );
                resume();
                result
            })?
            .1;
            let next = publish(9, &proof3)?;
            assert_eq!(next.committed_attempt, 3);
            assert!(store.current_attempt(next.committed_attempt));
        }
        Ok(())
    }

    #[test]
    fn cutoff_load_orders_both_sides_of_read_return() -> anyhow::Result<()> {
        for before in [true, false] {
            let (store, status, _lease, s) = watched(-118)?;
            let a = geometry(rect((80, 32)), 96);
            let p = measured(&store, s, -118, a)?;
            let old = store.publish(s, 7, 1., sample_snapshot().regions, Some(&p))?;
            let (_, gate) = status
                .cutoff_gate
                .get_or_init(|| (before, std::sync::Barrier::new(2)));
            let fresh = thread::scope(|scope| {
                let _ = scope.spawn(|| {
                    status.drift(&store, &old, || {
                        Some(NativeGeometry {
                            work_area: None,
                            ..a
                        })
                    })
                });
                gate.wait();
                let result = measured(&store, s, -118, a);
                gate.wait();
                result
            })?;
            assert!(!store.current_attempt(old.committed_attempt));
            let result = store.publish(s, 8, 1., sample_snapshot().regions, Some(&fresh));
            assert_eq!(result.is_ok(), !before);
        }
        Ok(())
    }

    #[test]
    fn empty_publication_enforces_work_area_at_commit_cas() -> anyhow::Result<()> {
        use super::super::RegionError;

        let a = geometry(rect((80, 32)), 96);
        let b = NativeGeometry {
            work_area: Some(rect((160, 32))),
            ..a
        };
        for (work_area, live, conflict) in [
            (b.work_area, Some(a), true),
            (b.work_area, Some(b), false),
            (None, Some(a), false),
            (None, None, true),
        ] {
            let (store, status, _lease, s) = watched(-133)?;
            let first = measured(&store, s, -133, a)?;
            let old = store.publish(s, 7, 1., sample_snapshot().regions, Some(&first))?;
            assert_eq!((old.revision, old.committed_attempt), (7, 1));
            assert!(store.current_attempt(1));
            let proof = measured(&store, s, -133, a)?;
            let target = NativeGeometry { work_area, ..a };
            assert!(store.revalidate(Some(&proof), true, |_| Some(target)));
            assert_eq!(store.issued_attempt.load(Ordering::SeqCst), 2);
            assert!(!store.current_attempt(1) && !store.current_attempt(2));
            let slots = || {
                let (_, view) = store.owner_view(live);
                view.map(|v| (v.published.attempt, v.pending.attempt))
            };
            assert_eq!(slots(), Some((0, 2)));
            let before_cas = status.owner_geometry(&store, &old, || Some(a));
            assert!(!before_cas && !status.drift_seen.load(Ordering::SeqCst));
            assert!(store.has_measured() && store.has_authority_work());

            let gate = Arc::new(std::sync::Barrier::new(2));
            store.pause_commit(Arc::clone(&gate));
            let result = thread::scope(|scope| {
                let task = scope.spawn(|| store.publish(s, 8, 1., vec![], Some(&proof)));
                gate.wait();
                let installed = store.current_attempt(2);
                let ready = store.has_measured() && store.has_authority_work();
                let at_cas = slots();
                let accepted = status.owner_geometry(&store, &old, || live);
                let drift = status.drift_seen.load(Ordering::SeqCst);
                let current = store.current_attempt(2);
                gate.wait();
                let joined = task.join();
                assert_eq!(at_cas, Some((2, 0)));
                assert!(installed && ready && !accepted);
                assert_eq!((drift, current), (conflict, !conflict));
                joined
            })
            .map_err(|_| anyhow::anyhow!("empty commit"))?;
            assert!(!store.has_measured());
            if conflict {
                assert!(matches!(result, Err(RegionError::StaleGeometry)));
                assert_eq!(store.load().revision, 7);
                assert_eq!(slots(), Some((0, 0)));
                assert!(!store.current_attempt(2));
            } else {
                let next = result?;
                assert_eq!(slots(), Some((2, 0)));
                assert_eq!((next.revision, next.committed_attempt), (8, 2));
                assert_eq!(next.work_area, work_area);
                assert!(Arc::ptr_eq(&store.load(), &next) && store.current_attempt(2));
                if work_area.is_some() {
                    assert!(!status.owner_geometry(&store, &old, || Some(a)));
                    assert!(status.drift_seen.load(Ordering::SeqCst));
                    assert!(!store.current_attempt(2));
                }
            }
        }
        Ok(())
    }

    #[test]
    fn empty_drift_tick_and_passive_receipt() -> anyhow::Result<()> {
        for work_area in [Some(rect((160, 32))), None] {
            let (store, status, lease, session) = watched(-119)?;
            let original = geometry(rect((80, 32)), 96);
            let changed = NativeGeometry {
                work_area,
                ..original
            };
            let p = measured(&store, session, -119, original)?;
            let old = store.publish(session, 7, 1., sample_snapshot().regions, Some(&p))?;
            let proof = measured(&store, session, -119, original)?;
            let p = Some(proof.as_str());
            assert!(store.revalidate(p, true, |_| Some(changed)));
            assert!(!store.current_attempt(old.committed_attempt));
            let _ = status.drift(&store, &old, || Some(changed));
            assert!(!status.owner_geometry(&store, &old, || Some(original)));
            assert!(!status.drift_seen.load(Ordering::SeqCst));
            for unrelated in [None, Some("wrong")] {
                assert!(store.publish(session, 8, 0., vec![], unrelated).is_err());
                assert!(store.publish(session, 8, 1., vec![], unrelated).is_err());
                assert!(store.has_measured());
            }
            assert!(
                store
                    .publish(session, 8, 1., sample_snapshot().regions, p)
                    .is_err()
            );
            let empty = store.publish(session, 8, 1., vec![], p)?;
            assert_eq!(empty.work_area, work_area);
            let live = status.drift(&store, &empty, || Some(changed));
            let style = Some(ExStyle::new(0x0008_0020));
            let value = evaluated(&empty, live, true, Some(true), style);
            store.observe(&empty, &Arc::downgrade(&lease), status.stable().zip(value));
            let receipt = store
                .measure(
                    session,
                    || {
                        let mut v = sample(work_area);
                        v.style = style;
                        Some(v)
                    },
                    || {},
                )?
                .2;
            assert!(receipt.is_some_and(|r| r.empty
                && r.passive
                && r.revision == 8
                && r.committed_attempt == empty.committed_attempt));
            let next = measured(&store, session, -119, original)?;
            let q = Some(next.as_str());
            assert!(store.revalidate(q, true, |_| Some(changed)));
            assert!(store.publish(session, 9, 0., vec![], q).is_err());
            assert!(!store.has_measured() && store.publish(session, 9, 1., vec![], q).is_err());
        }
        Ok(())
    }

    #[test]
    fn diagnostic_second_probe_and_failure_order() {
        for stale in [false, true] {
            for fail in [false, true] {
                let mut calls = Vec::new();
                let mut degraded = false;
                let result = run_probes(
                    |passive| {
                        calls.push(passive);
                        if !passive && stale {
                            return Err(Refusal::Stale);
                        }
                        if passive && fail {
                            return Err(Refusal::Failed);
                        }
                        Ok(())
                    },
                    || false,
                    || degraded = true,
                );
                assert_eq!(calls, [false, true]);
                assert_eq!(degraded, fail);
                assert_eq!(result.is_ok(), !stale && !fail);
            }
        }
    }

    #[test]
    fn stop_between_probes_preserves_first_failure_only() {
        for mut first in [Ok(()), Err(Refusal::Stale), Err(Refusal::Failed)] {
            let failed = first == Err(Refusal::Failed);
            let stop = std::cell::Cell::new(false);
            let mut calls = Vec::new();
            let mut checked = false;
            let mut degraded = false;
            let result = run_probes(
                |passive| {
                    calls.push(passive);
                    stop.set(true);
                    std::mem::replace(&mut first, Err(Refusal::Failed))
                },
                || {
                    checked = true;
                    stop.get()
                },
                || degraded = true,
            );
            assert_eq!(calls, [false]);
            assert_eq!(checked, !failed);
            assert_eq!(
                result,
                Err(if failed {
                    Refusal::Failed
                } else {
                    Refusal::Stale
                })
            );
            assert_eq!(degraded, failed);
            let mut hidden = false;
            assert!(shutdown_style(
                degraded,
                || true,
                || Some(ExStyle::new(0x0008_0020)),
                || {
                    hidden = true;
                    true
                }
            ));
            assert_eq!(hidden, failed);
        }
    }

    #[test]
    fn diagnostic_failure_contains_while_writer_held() -> anyhow::Result<()> {
        for stopping in [false, true] {
            let (store, status, lease, s) = watched(-120)?;
            let a = geometry(rect((80, 32)), 96);
            let proof = measured(&store, s, -120, a)?;
            let snap = store.publish(s, 7, 1., sample_snapshot().regions, Some(&proof))?;
            let store = Arc::new(store);
            let target = Arc::clone(&store);
            let held = store.hold_writer();
            let gate = Arc::new(std::sync::Barrier::new(2));
            let sync = Arc::clone(&gate);
            let stop = Arc::new(AtomicBool::new(false));
            let cancelled = Arc::clone(&stop);
            let contained = Arc::new(AtomicBool::new(false));
            let flag = Arc::clone(&contained);
            let owner = Arc::clone(&status);
            let pending = Arc::new(AtomicBool::new(false));
            let terminal = Arc::new(AtomicBool::new(false));
            let shutdown = Arc::clone(&terminal);
            let recovery = Arc::clone(&status);
            let degraded = Arc::clone(&pending);
            let ensure = move |d| {
                if !cancelled.load(Ordering::SeqCst) || terminal.load(Ordering::SeqCst) {
                    Flight::ensure_passive(
                        d,
                        &flag,
                        &degraded,
                        || Flight::take(&recovery, || {}),
                        |_, d| {
                            flag.store(
                                shutdown_style(d, || true, || None, || true),
                                Ordering::Release,
                            );
                        },
                    );
                }
            };
            let rescue = ensure.clone();
            let stopped = Arc::clone(&stop);
            let (tx, rx) = mpsc::channel();
            let worker = thread::Builder::new().spawn(move || {
                let mut writes = Vec::new();
                let mut triggered = false;
                let result = run_probes(
                    |passive| {
                        assert!(!passive);
                        let _flight = Flight::take(&owner, || {}).ok_or(Refusal::Failed)?;
                        guarded_write(
                            passive,
                            |value| {
                                writes.push(value);
                                if !value {
                                    return Ok(());
                                }
                                sync.wait();
                                while stopping && !stopped.load(Ordering::SeqCst) {
                                    thread::park();
                                }
                                Err(Refusal::Failed)
                            },
                            || owner.owner_geometry(&target, &snap, || None),
                        )
                    },
                    || stopped.load(Ordering::SeqCst),
                    || {
                        triggered = true;
                        owner.degrade(&pending, ensure);
                    },
                );
                assert!(triggered);
                let _ = tx.send((result, writes, owner.is_active()));
                Mode::DegradedPassive
            })?;
            gate.wait();
            if stopping {
                let cleanup = Arc::clone(&status);
                let mut watcher = Watcher {
                    stop,
                    status,
                    contained: Arc::clone(&contained),
                    thread: Some((worker, lease)),
                    cleanup: Box::new(move |_, at| {
                        shutdown_cleanup(&shutdown, &cleanup.busy, true, at, || rescue(true));
                    }),
                };
                watcher.stop();
            } else {
                worker.join().map_err(|_| anyhow::anyhow!("diagnostic"))?;
            }
            let (result, writes, active) = rx.recv()?;
            assert_eq!(result, Err(Refusal::Failed));
            assert_eq!(writes, [false, true]);
            assert!(!active && contained.load(Ordering::Acquire));
            drop(held);
        }
        Ok(())
    }

    #[test]
    fn proof_issued_during_worker_read_and_conflicting_samples() -> anyhow::Result<()> {
        let (store, status, _lease, s) = watched(-101)?;
        let a = geometry(rect((80, 32)), 96);
        let b = geometry(rect((160, 32)), 96);
        let measure = || store.measure(s, || Some(sample(a.work_area)), || {});
        let publish = |p: &str| store.publish(s, 7, 1.0, sample_snapshot().regions, Some(p));
        let gate = std::sync::Barrier::new(2);
        let proof = thread::scope(|scope| {
            let _ = scope.spawn(|| {
                let _ = status.drift(&store, &store.load(), || {
                    gate.wait();
                    gate.wait();
                    Some(b)
                });
            });
            gate.wait();
            let result = measure();
            gate.wait();
            result
        })?
        .1;
        let tick = |g| status.drift(&store, &store.load(), || Some(g));
        let _ = tick(a);
        assert!(publish(&proof).is_err());
        let conflict = store.measure(
            s,
            || {
                let _ = tick(b);
                let _ = tick(a);
                Some(sample(a.work_area))
            },
            || {},
        );
        assert!(matches!(
            conflict,
            Err(super::super::RegionError::StaleGeometry)
        ));
        let fresh = store
            .measure(
                s,
                || {
                    let _ = tick(a);
                    Some(sample(a.work_area))
                },
                || {},
            )?
            .1;
        publish(&fresh)?;
        Ok(())
    }

    #[test]
    fn old_guard_fences_pre_drift_proof_on_both_sides_of_commit() -> anyhow::Result<()> {
        for order in 0..3 {
            let (store, status, _lease, s) = watched(-102)?;
            let a = geometry(rect((80, 32)), 96);
            let b = Some(geometry(rect((160, 32)), 96));
            let measure = || store.measure(s, || Some(sample(a.work_area)), || {});
            let publish = |r, p: &str| store.publish(s, r, 1.0, sample_snapshot().regions, Some(p));
            let old = publish(7, &measure()?.1)?;
            let proof = measure()?.1;
            let cutoff = store.issued_attempt.load(Ordering::SeqCst);
            let gate = Arc::new(std::sync::Barrier::new(2));
            if order == 0 {
                store.pause_commit(Arc::clone(&gate));
                let result = thread::scope(|scope| {
                    let task = scope.spawn(|| publish(8, &proof));
                    gate.wait();
                    let _ = status.owner_geometry(&store, &old, || b);
                    gate.wait();
                    task.join()
                })
                .map_err(|_| anyhow::anyhow!("commit"))?;
                assert!(matches!(
                    result,
                    Err(super::super::RegionError::StaleGeometry)
                ));
                assert_eq!(store.load().revision, 7);
            } else {
                let next = thread::scope(|scope| {
                    let _ = scope.spawn(|| {
                        let observed = b;
                        gate.wait();
                        gate.wait();
                        if order == 1 {
                            assert!(!status.owner_geometry(&store, &old, || observed));
                        } else {
                            assert!(store.record_observed_drift(cutoff, observed));
                        }
                    });
                    gate.wait();
                    let result = publish(8, &proof);
                    gate.wait();
                    result
                })?;
                assert!(!store.current_attempt(next.committed_attempt));
            }
            store.drain_drift();
            assert_eq!(store.load().regions.len(), 0);
            let newer = measure()?.1;
            store.mark_drift_up_to(cutoff);
            let fresh = publish(9, &newer)?;
            assert!(!store.record_observed_drift(cutoff, b));
            assert!(store.current_attempt(fresh.committed_attempt));
        }
        Ok(())
    }

    #[test]
    fn late_cutoff_preserves_new_measurement_and_proof() -> anyhow::Result<()> {
        let (store, status, _lease, s) = watched(-103)?;
        let area = Some(rect((80, 32)));
        let b = Some(geometry(rect((160, 32)), 96));
        let publish = |r, p: &str| store.publish(s, r, 1.0, sample_snapshot().regions, Some(p));
        let read = || Some(sample(area));
        let old = publish(7, &store.measure(s, read, || {})?.1)?;
        let p = store
            .measure(
                s,
                || {
                    assert!(store.record_observed_drift(old.committed_attempt, b));
                    read()
                },
                || {},
            )?
            .1;
        let next = publish(8, &p)?;
        let newer = store.measure(s, read, || {})?.1;
        store.mark_drift_up_to(next.committed_attempt);
        status.drift_seen.store(true, Ordering::SeqCst);
        store.drain_drift();
        assert!(!store.current_attempt(next.committed_attempt));
        publish(9, &newer)?;
        Ok(())
    }

    #[test]
    fn rejected_empty_after_area_change_cannot_reactivate() -> anyhow::Result<()> {
        use super::super::RegionError;
        let a = geometry(rect((80, 32)), 96);
        for work_area in [None, Some(rect((160, 32)))] {
            for case in 0..4 {
                let (store, _status, _lease, s) = watched(-104)?;
                let read = || {
                    store.measure(
                        s,
                        || {
                            let mut v = sample(a.work_area);
                            v.handle = Some(WindowHandle::fixture(-104));
                            Some(v)
                        },
                        || {},
                    )
                };
                let publish =
                    |r, p: &str| store.publish(s, r, 1.0, sample_snapshot().regions, Some(p));
                publish(7, &read()?.1)?;
                let proof = read()?.1;
                let p = Some(proof.as_str());
                assert!(store.revalidate(p, true, |_| Some(NativeGeometry { work_area, ..a })));
                let revoke = |session, rev, scale| store.publish(session, rev, scale, vec![], p);
                match case {
                    0 => assert!(matches!(
                        revoke(s, 7, 1.),
                        Err(RegionError::StaleRevision { .. })
                    )),
                    1 => assert!(matches!(
                        revoke(s + 1, 8, 1.),
                        Err(RegionError::StaleSession { .. })
                    )),
                    2 => assert!(matches!(
                        revoke(s, 8, 0.),
                        Err(RegionError::InvalidDpiScale(_))
                    )),
                    _ => assert_eq!(revoke(s, 8, 1.)?.revision, 8),
                }
                assert!(!store.has_measured() && store.load().regions.is_empty());
                let _ = store.revalidate(p, false, |_| Some(a));
                assert!(publish(9, &proof).is_err());
                publish(9, &read()?.1)?;
            }
        }
        Ok(())
    }

    fn idle_tracking() -> Tracking {
        let now = Instant::now();
        let mut state = Ignore::new(Some(true), now);
        state.observed = Some(true);
        Tracking {
            state,
            stats: None,
            zone: Zone::Far,
            seen: None,
            probes: ProbeTracker::new(None),
            last_screen: None,
            last_move: now,
        }
    }

    #[test]
    fn idle_tick_delivers_pending_loss_once_without_diagnostics() -> anyhow::Result<()> {
        let (store, status, _lease, session) = watched(-135)?;
        let proof = store
            .measure(session, || Some(sample(Some(rect((80, 32))))), || {})?
            .1;
        store.publish(session, 7, 1., sample_snapshot().regions, Some(&proof))?;
        store.geometry_changed();
        assert!(!store.has_authority_work() && !store.has_confirmed());
        assert!(!status.drift_seen.load(Ordering::SeqCst));
        let mut tracking = idle_tracking();
        let mut delivered = Vec::new();
        for _ in 0..2 {
            let _ = tracking.step_active_tick(
                &store,
                &status,
                &AtomicBool::new(false),
                || Some(ExStyle::new(0x0008_0020)),
                |_| {
                    delivered.push(store.take_lost_session());
                    Duration::ZERO
                },
                |_| {},
            );
        }
        assert_eq!(delivered, [Some(session)]);
        Ok(())
    }

    #[test]
    fn idle_tick_and_observe_finish_while_writer_held() -> anyhow::Result<()> {
        let store = Arc::new(RegionStore::new());
        let snap = store.load();
        let worker = Arc::clone(&store);
        let writer = store.hold_writer();
        let visible = store.hold_snapshot();
        let (tx, rx) = mpsc::channel();
        let task = thread::spawn(move || {
            let mut t = idle_tracking();
            let mut sampled = false;
            let mut checks = 0;
            t.state.observed = None;
            for _ in 0..2 {
                t.state.due = Instant::now();
                let interval = t.step_active_tick(
                    &worker,
                    &WatcherStatus::new(),
                    &AtomicBool::new(false),
                    || {
                        checks += 1;
                        Some(ExStyle::new(0x0008_0020))
                    },
                    |_| {
                        sampled = true;
                        Duration::ZERO
                    },
                    |_| {},
                );
                assert_eq!(interval, IDLE_INTERVAL);
                assert_eq!(t.state.observed, Some(true));
                worker.observe(&snap, &Weak::new(), None);
            }
            let _ = tx.send((sampled, checks));
        });
        let result = rx.recv_timeout(OWNER_TIMEOUT);
        drop(visible);
        drop(writer);
        task.join().map_err(|_| anyhow::anyhow!("idle"))?;
        assert_eq!(result?, (false, 2));
        Ok(())
    }

    #[test]
    fn failed_compensation_contains_before_writer_release_without_stop() -> anyhow::Result<()> {
        let (store, status, lease, s) = watched(-105)?;
        let store = Arc::new(store);
        let proof = store
            .measure(s, || Some(sample(Some(rect((80, 32))))), || {})?
            .1;
        let snap = store.publish(s, 7, 1., sample_snapshot().regions, Some(&proof))?;
        let target = Arc::clone(&store);
        let id = Arc::downgrade(&lease);
        store.observe(&snap, &id, None);
        let (tx, rx) = mpsc::channel();
        let writer = thread::spawn(move || {
            let held = target.hold_writer();
            let _ = tx.send(());
            thread::sleep(Duration::from_millis(6020));
            drop(held);
        });
        rx.recv_timeout(OWNER_TIMEOUT)?;
        let pending = AtomicBool::new(false);
        let contained = AtomicBool::new(false);
        let mut t = idle_tracking();
        let now = Instant::now();
        let mut style_changes = Vec::new();
        let _ = t.step_active_tick(
            &store,
            &status,
            &pending,
            || None,
            |tracking| {
                let _ = tracking.state.tick(
                    Zone::Inside,
                    || Some(ExStyle::new(0x0008_0020)),
                    |v| {
                        let _flight = Flight::take(&status, || {}).ok_or(Refusal::Failed)?;
                        guarded_write(
                            v,
                            |value| {
                                style_changes.push(value);
                                if value { Err(Refusal::Failed) } else { Ok(()) }
                            },
                            || {
                                status.owner_geometry(&store, &snap, || {
                                    Some(geometry(rect((160, 32)), 96))
                                })
                            },
                        )
                    },
                    Instant::now,
                );
                IDLE_INTERVAL
            },
            |d| {
                assert!(d && !status.is_active() && now.elapsed() < OWNER_TIMEOUT);
                Flight::ensure_passive(
                    d,
                    &contained,
                    &pending,
                    || Flight::take(&status, || {}),
                    |f, d| {
                        let end = now + RECOVERY_LIMIT;
                        let result = supervise(
                            end,
                            |_, _| {
                                f.recover(&AtomicBool::new(true), end, || {
                                    let ok = shutdown_style(d, || true, || None, || true);
                                    contained.store(ok, Ordering::Release);
                                });
                                Dispatch::Contained
                            },
                            thread::park_timeout,
                        );
                        assert!(result.is_none());
                    },
                );
            },
        );
        store.try_unwatch(&id);
        assert_eq!(style_changes, [false, true]);
        assert_eq!(t.state.mode, Mode::DegradedPassive);
        assert!(contained.load(Ordering::Acquire) && !writer.is_finished());
        assert!(now.elapsed() < RECOVERY_LIMIT && status.stop_deadline.get().is_none());
        writer.join().map_err(|_| anyhow::anyhow!("writer"))?;
        Ok(())
    }

    #[test]
    fn degraded_handoff_waits_for_busy_flight_without_stop() -> anyhow::Result<()> {
        let status = WatcherStatus::new();
        let pending = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&pending);
        let done = Arc::new(AtomicBool::new(false));
        let sent = Arc::clone(&done);
        let flight = Flight::take(&status, move || {
            retire_flight(&AtomicBool::new(false), &flag, || {
                sent.store(true, Ordering::Release);
            });
        })
        .ok_or_else(|| anyhow::anyhow!("busy"))?;
        status.degrade(&pending, |d| {
            Flight::ensure_passive(
                d,
                &done,
                &pending,
                || Flight::take(&status, || {}),
                |_, _| done.store(true, Ordering::Release),
            );
        });
        assert!(!done.load(Ordering::Acquire));
        drop(flight);
        assert!(done.load(Ordering::Acquire));
        Ok(())
    }

    #[test]
    fn empty_and_unpublished_proofs_cannot_survive_aba() -> anyhow::Result<()> {
        let status = WatcherStatus::new();
        let lease = Lease::acquire(-91)?;
        for committed in [false, true] {
            let store = RegionStore::new();
            store.watch(&lease, Arc::clone(&status))?;
            let s = store
                .begin_session(store.begin_document(Some([1; 16]))?)?
                .webview_session;
            let a = geometry(rect((80, 32)), 96);
            let read = || store.measure(s, || Some(sample(a.work_area)), || {});
            let tick = |g| status.drift(&store, &store.load(), || Some(g));
            let initial = store.load();
            let _ = tick(a);
            assert!(Arc::ptr_eq(&initial, &store.load()));
            if committed {
                store.publish(s, 7, 1.0, vec![], Some(&read()?.1))?;
            }
            let old = store.load();
            let proof = read()?.1;
            assert!(store.has_measured());
            let _ = tick(geometry(rect((160, 32)), 96));
            let _ = tick(a);
            assert!(!store.has_measured());
            assert_eq!(
                store.load().geometry_generation,
                old.geometry_generation + 1
            );
            let publish = |p: &str| store.publish(s, 8, 1.0, sample_snapshot().regions, Some(p));
            assert!(publish(&proof).is_err());
            let fresh = publish(&read()?.1)?;
            assert!(!store.invalidate_if_current(&old));
            assert!(Arc::ptr_eq(&fresh, &store.load()));
        }
        Ok(())
    }

    #[test]
    fn lease_and_work_area_bind_proofs_but_empty_can_revoke() -> anyhow::Result<()> {
        let store = RegionStore::new();
        let status = WatcherStatus::new();
        let lease = Lease::acquire(-92)?;
        store.watch(&lease, Arc::clone(&status))?;
        let s = store
            .begin_session(store.begin_document(Some([1; 16]))?)?
            .webview_session;
        let a = geometry(rect((80, 32)), 96);
        let b = NativeGeometry {
            work_area: Some(rect((160, 32))),
            ..a
        };
        let read = |id, area| {
            store.measure(
                s,
                || {
                    let mut v = sample(area);
                    v.handle = Some(WindowHandle::fixture(id));
                    Some(v)
                },
                || {},
            )
        };
        assert!(matches!(
            read(-93, a.work_area),
            Err(super::super::RegionError::StaleGeometry)
        ));
        assert!(!store.has_measured());
        let proof = read(-92, a.work_area)?.1;
        assert!(!store.revalidate(Some(&proof), false, |_| Some(b)));
        let publish = |p: &str| store.publish(s, 7, 1.0, sample_snapshot().regions, Some(p));
        assert!(publish(&proof).is_err());
        let active = publish(&read(-92, a.work_area)?.1)?;
        let proof = read(-92, a.work_area)?.1;
        let guard = InteractiveGuard::new(&active);
        assert!(!guard.eligible(&active, Some((1, 2)), b, guard.deadline));
        assert_eq!(
            evaluated(&active, Some(b), false, Some(false), Some(ExStyle::new(0))),
            None
        );
        let _ = status.drift(&store, &active, || Some(b));
        let _ = status.drift(&store, &store.load(), || Some(a));
        assert!(
            store
                .publish(s, 8, 1.0, sample_snapshot().regions, Some(&proof))
                .is_err()
        );
        let proof = read(-92, None)?.1;
        assert!(
            store
                .publish(s, 8, 1.0, sample_snapshot().regions, Some(&proof))
                .is_err()
        );
        assert!(store.revalidate(Some(&proof), true, |_| Some(b)));
        let empty = store.publish(s, 8, 1.0, vec![], Some(&proof))?;
        let none = NativeGeometry {
            work_area: None,
            ..a
        };
        let style = Some(ExStyle::new(0x0008_0020));
        assert_eq!(evaluated(&empty, Some(none), true, Some(true), style), None);
        assert_eq!(
            evaluated(&empty, Some(b), true, Some(true), style),
            Some(true)
        );
        let proof = read(-92, a.work_area)?.1;
        drop(lease);
        assert!(store.publish(s, 9, 1.0, vec![], Some(&proof)).is_err());
        Ok(())
    }

    #[test]
    fn owner_drift_fences_aba_until_drained() -> anyhow::Result<()> {
        let store = RegionStore::new();
        let status = WatcherStatus::new();
        let lease = Lease::acquire(-94)?;
        store.watch(&lease, Arc::clone(&status))?;
        let s = store
            .begin_session(store.begin_document(Some([1; 16]))?)?
            .webview_session;
        let a = geometry(rect((80, 32)), 96);
        let read = || store.measure(s, || Some(sample(a.work_area)), || {});
        for r in 1..=3 {
            let publish = |n, p: &str| store.publish(s, n, 1.0, sample_snapshot().regions, Some(p));
            let snap = publish(r, &read()?.1)?;
            let proof = read()?.1;
            assert!(status.owner_geometry(&store, &snap, || Some(a)));
            let b = NativeGeometry {
                work_area: None,
                ..a
            };
            assert!(!status.owner_geometry(&store, &snap, || Some(b)));
            assert!(!status.owner_geometry(&store, &snap, || Some(a)));
            match r {
                1 => store.drain_drift(),
                2 => assert!(read().is_err()),
                _ => assert!(publish(r + 1, &proof).is_err()),
            }
            assert!(!status.drift_seen.load(Ordering::SeqCst) && !store.has_measured());
            assert!(publish(r + 1, &proof).is_err());
        }
        Ok(())
    }

    #[test]
    fn observed_aba_revokes_guard_and_unused_proof() -> anyhow::Result<()> {
        let store = RegionStore::new();
        let status = WatcherStatus::new();
        let lease = Lease::acquire(-82)?;
        store.watch(&lease, Arc::clone(&status))?;
        let token = store.begin_document(Some([1; 16]))?;
        let s = store.begin_session(token)?.webview_session;
        let bounds = rect((80, 32));
        let read = || {
            store.measure(
                s,
                || {
                    Some(super::super::regions::Sample {
                        bounds,
                        work_area: Some(bounds),
                        dpi: 96,
                        nonce: 1,
                        handle: None,
                        style: None,
                    })
                },
                || {},
            )
        };
        let publish = |r, p: &str| store.publish(s, r, 1.0, sample_snapshot().regions, Some(p));
        let old = publish(7, &read()?.1)?;
        let guard = InteractiveGuard::new(&old);
        let proof = read()?.1;
        let _ = status.drift(&store, &old, || Some(geometry(rect((160, 32)), 96)));
        assert!(!guard.eligible(
            &store.load(),
            Some((1, 2)),
            geometry(bounds, 96),
            guard.deadline
        ));
        assert!(publish(8, &proof).is_err());
        let fresh = publish(8, &read()?.1)?;
        assert!(fresh.geometry_generation > old.geometry_generation);
        assert!(!store.invalidate_if_current(&old));
        assert!(Arc::ptr_eq(&fresh, &store.load()));
        Ok(())
    }

    fn receipt_sample(style: Option<ExStyle>, nonce: u128) -> super::super::regions::Sample {
        let bounds = rect((80, 32));
        super::super::regions::Sample {
            bounds,
            work_area: Some(bounds),
            dpi: 96,
            nonce,
            handle: None,
            style,
        }
    }

    fn passive_hit(snapshot: &RegionSnapshot, raw: isize) -> Option<bool> {
        evaluated(
            snapshot,
            Some(geometry(rect((80, 32)), 96)),
            true,
            Some(true),
            Some(ExStyle::new(raw)),
        )
    }

    #[test]
    fn receipt_requires_observed_style_and_current_owner() -> anyhow::Result<()> {
        use super::super::regions::EffectiveReceipt;
        let store = RegionStore::new();
        let token = store.begin_document(Some([1; 16]))?;
        let session = store.begin_session(token)?.webview_session;
        let lease = Lease::acquire(-78)?;
        let id = Arc::downgrade(&lease);
        let status = WatcherStatus::new();
        store.watch(&lease, Arc::clone(&status))?;
        let style = std::cell::Cell::new(Some(ExStyle::new(0x0008_0020)));
        let bounds = rect((80, 32));
        let read = || store.measure(session, || Some(receipt_sample(style.get(), 1)), || {});
        let (_, proof, _) = read()?;
        let empty = store.publish(session, 12, 1.0, Vec::new(), Some(&proof))?;
        assert_eq!(read()?.2, None);
        let observe =
            |raw| store.observe(&empty, &id, status.stable().zip(passive_hit(&empty, raw)));
        for raw in [0, 0x20, 0x0008_0000] {
            observe(raw);
            assert_eq!(read()?.2, None);
        }
        observe(0x0008_0020);
        assert!(read()?.2.is_some());
        style.set(Some(ExStyle::new(0x20)));
        assert_eq!(read()?.2, None);
        style.set(Some(ExStyle::new(0x0008_0020)));
        status.busy.store(true, Ordering::SeqCst);
        assert_eq!(read()?.2, None);
        status.busy.store(false, Ordering::SeqCst);
        let expired = status.stable().zip(Some(true));
        drop(Flight::take(&status, || {}));
        assert_eq!(read()?.2, None);
        store.observe(&empty, &id, expired);
        assert_eq!(read()?.2, None);
        observe(0x0008_0020);
        let race = store.measure(
            session,
            || {
                drop(Flight::take(&status, || {}));
                observe(0x0008_0020);
                Some(receipt_sample(style.get(), 2))
            },
            || {},
        )?;
        assert_eq!(race.2, None);
        let (_, next, receipt) = read()?;
        assert_eq!(
            receipt,
            Some(EffectiveReceipt {
                webview_session: session,
                geometry_generation: empty.geometry_generation,
                revision: 12,
                committed_attempt: 1,
                empty: true,
                passive: true,
            })
        );
        let active = store.publish(session, 13, 1.0, sample_snapshot().regions, Some(&next))?;
        observe(0x0008_0020);
        assert_eq!(read()?.2, None);
        let hit = evaluated(
            &active,
            Some(geometry(bounds, 96)),
            false,
            Some(false),
            Some(ExStyle::new(0)),
        );
        style.set(Some(ExStyle::new(0)));
        store.observe(&active, &id, status.stable().zip(hit));
        assert!(
            read()?
                .2
                .is_some_and(|r| !r.empty && !r.passive && r.revision == 13)
        );
        store.unwatch(&id);
        let other = Lease::acquire(-79)?;
        let fresh = WatcherStatus::new();
        store.watch(&other, Arc::clone(&fresh))?;
        let owner = Arc::downgrade(&other);
        assert!(
            store.load().regions.is_empty() && store.load().watcher_epoch > active.watcher_epoch
        );
        store.observe(&active, &id, Some((0, false)));
        store.observe(&active, &owner, fresh.stable().zip(hit));
        assert_eq!(read()?.2, None);
        let new = store.publish(
            session,
            14,
            1.0,
            sample_snapshot().regions,
            Some(&read()?.1),
        )?;
        store.observe(&new, &owner, fresh.stable().zip(hit));
        assert!(read()?.2.is_some_and(|r| r.revision == 14));
        Ok(())
    }

    #[test]
    fn inside_only_when_distance_is_zero() {
        assert_eq!(next_zone(Zone::Far, Some(0.0)), Zone::Inside);
        assert_eq!(next_zone(Zone::Inside, Some(0.1)), Zone::Near);
        assert_eq!(next_zone(Zone::Inside, None), Zone::Far);
    }

    #[test]
    fn approaching_switches_zone_at_the_plain_threshold() {
        assert_eq!(next_zone(Zone::Far, Some(MID_PX + 1.0)), Zone::Far);
        assert_eq!(next_zone(Zone::Far, Some(MID_PX)), Zone::Mid);
        assert_eq!(next_zone(Zone::Mid, Some(NEAR_PX + 1.0)), Zone::Mid);
        assert_eq!(next_zone(Zone::Mid, Some(NEAR_PX)), Zone::Near);
        // a fast cursor may skip zones entirely
        assert_eq!(next_zone(Zone::Far, Some(1.0)), Zone::Near);
    }

    #[test]
    fn leaving_needs_the_hysteresis_distance() {
        assert_eq!(
            next_zone(Zone::Near, Some(NEAR_PX + HYSTERESIS_PX)),
            Zone::Near
        );
        assert_eq!(
            next_zone(Zone::Near, Some(NEAR_PX + HYSTERESIS_PX + 0.5)),
            Zone::Mid
        );
        assert_eq!(
            next_zone(Zone::Mid, Some(MID_PX + HYSTERESIS_PX)),
            Zone::Mid
        );
        assert_eq!(
            next_zone(Zone::Mid, Some(MID_PX + HYSTERESIS_PX + 0.5)),
            Zone::Far
        );
    }

    #[test]
    fn cursor_resting_on_a_boundary_does_not_flip_flop() {
        let mut zone = Zone::Far;
        let mut changes = 0;
        for step in 0..100 {
            let distance = NEAR_PX + if step % 2 == 0 { -1.0 } else { 1.0 };
            let next = next_zone(zone, Some(distance));
            if next != zone {
                changes += 1;
                zone = next;
            }
        }
        assert_eq!(changes, 1);
        assert_eq!(zone, Zone::Near);
    }

    #[test]
    fn interval_slows_down_only_when_the_cursor_is_still() {
        let moving = Duration::from_millis(100);
        assert_eq!(poll_interval(Zone::Inside, moving), NEAR_INTERVAL);
        assert_eq!(poll_interval(Zone::Near, moving), NEAR_INTERVAL);
        assert_eq!(poll_interval(Zone::Mid, moving), MID_INTERVAL);
        assert_eq!(poll_interval(Zone::Far, moving), MID_INTERVAL);
        assert_eq!(poll_interval(Zone::Inside, STILL_AFTER), MID_INTERVAL);
        assert_eq!(poll_interval(Zone::Near, STILL_AFTER), MID_INTERVAL);
        assert_eq!(poll_interval(Zone::Mid, STILL_AFTER), MID_INTERVAL);
        assert_eq!(poll_interval(Zone::Far, STILL_AFTER), IDLE_INTERVAL);
    }
}
