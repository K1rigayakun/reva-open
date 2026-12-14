//! PLT-002: an adapter only runs under a core lease, and policy ends it completely.
//!
//! The core is the real `AppCore` on a manual clock with simulated detector reports. Tokens
//! come from `registry::authorize`, the only constructor. Resources are synthetic: a value
//! whose `Drop` counts, or whose release waits at a gate the test opens. Nothing here
//! touches the OS. Concurrency is ordered with channels, gates and the session's waiter
//! count, never with sleeps.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context as _, bail, ensure};
use serde_json::json;

use super::{
    Adapter, Completion, NO_ADAPTER, OTHER_MODULE, PASSIVE, Session, Shared, UNDECLARED_PERMISSION,
    open, open_as,
};
use crate::app::AppCore;
use crate::domain::feature::PermissionKind;
use crate::events::{AppEvent, Envelope};
use crate::platform::windows::PlatformError;
use crate::platform::windows::compat::Capability;
use crate::policy::action_confirmation::{ConfirmationId, Operation, Ticket, UserApproval};
use crate::policy::leases::{ABANDON_AFTER, Cleanup};
use crate::policy::safe_mode::{DEFAULT_TRIGGERS, Observation, POLL_INTERVAL, SafeModePhase};
use crate::registry::{
    AuthorizedAction, DispatchError, DispatchFeatureRequest, PolicySnapshot, Registry, authorize,
};

const WAIT: Duration = Duration::from_secs(5);
/// Always-on-Top Pin: window service, `hard_off`, declares `windows_system_control`.
pub const WINDOW_FEATURE: u16 = 104;
/// Clipboard Poisoning Guard: privacy service, `pause`, declares nothing.
pub const CLIPBOARD_FEATURE: u16 = 122;
/// API Key and Password Auto-Vault: privacy service, `pause`, declares `network` and
/// `local_files_or_storage`.
pub const VAULT_FEATURE: u16 = 121;
/// The Safe Mode engine: `allow_or_reduced`, declares `windows_system_control`.
const PASSIVE_FEATURE: u16 = 135;
/// Windows HUD Replacer: window service, declares nothing.
const BARE_WINDOW_FEATURE: u16 = 107;
/// Floating Reference Pin: window service, declares only `local_files_or_storage`.
const STORAGE_WINDOW_FEATURE: u16 = 90;
/// Secure Note Scratchpad: privacy service, declares `local_files_or_storage`.
const NOTES_FEATURE: u16 = 133;

/// A real core driven only through its public API, as a service would see it.
pub struct Bench {
    pub core: Arc<AppCore>,
    registry: Registry,
    clock: Arc<AtomicU64>,
    events: Arc<Mutex<Vec<Envelope>>>,
}

impl Bench {
    pub fn new() -> anyhow::Result<Self> {
        let clock = Arc::new(AtomicU64::new(0));
        let millis = Arc::clone(&clock);
        let core = Arc::new(AppCore::with_clock(
            Registry::load_embedded()?,
            Box::new(move || Duration::from_millis(millis.load(Ordering::Relaxed))),
        ));
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&events);
        core.subscribe(move |envelope| {
            sink.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(envelope.clone());
        });
        Ok(Self {
            core,
            registry: Registry::load_embedded()?,
            clock,
            events,
        })
    }

    /// A bench where `feature_id` passes every gate: enabled, consent for what it declares,
    /// and Safe Mode released.
    pub fn ready(feature_id: u16) -> anyhow::Result<Self> {
        let bench = Self::new()?;
        bench.enable(feature_id, true)?;
        for permission in bench.permissions(feature_id)? {
            bench.core.set_consent(permission, true);
        }
        bench.leave_safe_mode()?;
        Ok(bench)
    }

    pub fn permissions(&self, feature_id: u16) -> anyhow::Result<Vec<PermissionKind>> {
        Ok(self
            .registry
            .feature(feature_id)
            .context("feature is in the registry")?
            .permissions
            .clone())
    }

    pub fn enable(&self, feature_id: u16, enabled: bool) -> anyhow::Result<()> {
        self.core.update_setting(
            json!({ "kind": "feature-enabled", "featureId": feature_id, "enabled": enabled }),
        )?;
        Ok(())
    }

    fn report(&self, observation: Observation) -> anyhow::Result<()> {
        self.clock
            .fetch_add(u64::try_from(POLL_INTERVAL.as_millis())?, Ordering::Relaxed);
        self.core.observe(self.core.now(), observation);
        Ok(())
    }

    /// Phase of the last `safe-mode:changed` event; `Active` before the first one.
    fn phase(&self) -> SafeModePhase {
        self.events()
            .iter()
            .rev()
            .find_map(|envelope| match &envelope.event {
                AppEvent::SafeModeChanged(change) => Some(change.mode),
                AppEvent::PermissionStatusChanged(_) => None,
            })
            .unwrap_or(SafeModePhase::Active)
    }

    /// Consent for the engine feature, then clear reports until Safe Mode is inactive.
    pub fn leave_safe_mode(&self) -> anyhow::Result<()> {
        self.core
            .set_consent(PermissionKind::WindowsSystemControl, true);
        for _ in 0..8 {
            self.report(Observation::Clear)?;
            if self.phase() == SafeModePhase::Inactive {
                return Ok(());
            }
        }
        bail!("Safe Mode did not release")
    }

    /// A detector report that names a trigger process: Safe Mode becomes active at once.
    pub fn enter_safe_mode(&self) -> anyhow::Result<()> {
        let trigger = DEFAULT_TRIGGERS
            .first()
            .context("a trigger is configured")?;
        self.report(Observation::Detected((*trigger).to_owned()))?;
        ensure!(self.phase() == SafeModePhase::Active);
        Ok(())
    }

    /// What the dispatcher hands a service right now: the result of every gate, taken from
    /// the core's published state.
    pub fn token(&self, feature_id: u16) -> Result<AuthorizedAction, DispatchError> {
        self.token_with(feature_id, "open", None)
    }

    /// [`Self::token`] for another action and payload.
    pub fn token_with(
        &self,
        feature_id: u16,
        action: &str,
        payload: Option<serde_json::Value>,
    ) -> Result<AuthorizedAction, DispatchError> {
        let snapshot = self.core.settings_snapshot();
        let enabled: BTreeSet<u16> = snapshot.enabled_feature_ids.into_iter().collect();
        let policy = PolicySnapshot {
            safe_mode_active: self.phase() != SafeModePhase::Inactive,
            granted: snapshot.granted_permissions,
            epoch: self.core.policy_epoch(),
        };
        authorize(
            &self.registry,
            &enabled,
            &policy,
            DispatchFeatureRequest {
                feature_id: u32::from(feature_id),
                action: action.to_owned(),
                payload,
                request_id: "f06".to_owned(),
            },
        )
    }

    /// Requests and approves `operation` for `token`, as the trusted host prompt would.
    pub fn confirm(
        &self,
        token: &AuthorizedAction,
        operation: Operation,
    ) -> anyhow::Result<ConfirmationId> {
        let request = self.core.request_confirmation(token, operation)?;
        self.core
            .approve_confirmation(request.id(), UserApproval::for_tests())?;
        Ok(request.id())
    }

    /// Runs `call` with a fresh token of `feature_id` and an approved ticket for `operation`.
    /// A preview that is already refused is the call's answer: the call would rebuild the
    /// same operation and refuse the same way.
    pub fn confirmed<T, E>(
        &self,
        feature_id: u16,
        operation: Result<Operation, E>,
        call: impl FnOnce(Ticket<'_>) -> Result<T, E>,
    ) -> anyhow::Result<Result<T, E>> {
        let operation = match operation {
            Ok(operation) => operation,
            Err(error) => return Ok(Err(error)),
        };
        let token = self.token(feature_id)?;
        let id = self.confirm(&token, operation)?;
        Ok(call(Ticket {
            core: &self.core,
            action: &token,
            id,
        }))
    }

    pub fn events(&self) -> Vec<Envelope> {
        self.events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// One tick of each production worker: the watchdog, then the cleanup retry worker, which
    /// asks every pending cleanup again (D-071, D-076).
    pub fn tick(&self) {
        self.core.expire_detection();
        self.core.retry_cleanup();
    }

    /// Moves the manual clock forward without a detector report.
    pub fn advance(&self, by: Duration) -> anyhow::Result<()> {
        self.clock
            .fetch_add(u64::try_from(by.as_millis())?, Ordering::Relaxed);
        Ok(())
    }

    /// `activeFeatureIds` of the last indicator event of `permission`.
    pub fn last_active(&self, permission: PermissionKind) -> Option<Vec<u16>> {
        self.events()
            .iter()
            .rev()
            .find_map(|envelope| match &envelope.event {
                AppEvent::PermissionStatusChanged(change) if change.permission == permission => {
                    // owned copy for the comparison
                    Some(change.active_feature_ids.clone())
                }
                _ => None,
            })
    }

    /// Whether the lifecycle gate of the core refuses a new adapter of `feature_id`.
    pub fn gate_closed(&self, feature_id: u16) -> anyhow::Result<bool> {
        let token = self.token(feature_id)?;
        Ok(matches!(
            self.core.acquire(&token, || Cleanup::Confirmed),
            Err(DispatchError::ServiceUnavailable { .. })
        ))
    }
}

/// A synthetic window-control resource: counts when it is released.
struct Resource {
    released: Arc<AtomicUsize>,
}

impl Drop for Resource {
    fn drop(&mut self) {
        self.released.fetch_add(1, Ordering::SeqCst);
    }
}

impl Adapter for Resource {
    const CAPABILITY: Capability = Capability::WindowControl;
}

/// One state change a test applies to the core.
type Change = fn(&Bench) -> anyhow::Result<()>;

fn count(counter: &AtomicUsize) -> usize {
    counter.load(Ordering::SeqCst)
}

/// Opens `capability` with a synthetic resource, the way an adapter of that capability would.
fn open_counted(
    bench: &Bench,
    token: &AuthorizedAction,
    capability: Capability,
) -> (
    Result<Session<Resource>, PlatformError>,
    Arc<AtomicUsize>,
    usize,
) {
    let released = Arc::new(AtomicUsize::new(0));
    let mut started = 0;
    let result = open_as(&bench.core, token, capability, Resource::release, || {
        started += 1;
        Ok(Resource {
            released: Arc::clone(&released),
        })
    });
    (result, released, started)
}

fn open_window(bench: &Bench) -> anyhow::Result<(Session<Resource>, Arc<AtomicUsize>)> {
    let token = bench.token(WINDOW_FEATURE)?;
    let (session, released, started) = open_counted(bench, &token, Capability::WindowControl);
    ensure!(started == 1 && count(&released) == 0);
    Ok((session?, released))
}

fn refused_for(result: &Result<Session<Resource>, PlatformError>) -> Option<(u16, &'static str)> {
    match result {
        Err(PlatformError::NotPermitted {
            feature_id, reason, ..
        }) => Some((*feature_id, reason)),
        _ => None,
    }
}

#[test]
fn plt_002_open_runs_every_gate_before_anything_starts() -> anyhow::Result<()> {
    // A token that was valid when issued, then each core gate closes before the open.
    let closers: [(&str, Change); 4] = [
        ("disabled", |bench| bench.enable(WINDOW_FEATURE, false)),
        ("safe mode", Bench::enter_safe_mode),
        ("consent revoked", |bench| {
            bench
                .core
                .set_consent(PermissionKind::WindowsSystemControl, false);
            Ok(())
        }),
        ("shutdown", |bench| {
            bench.core.shutdown();
            Ok(())
        }),
    ];
    for (name, close) in closers {
        let bench = Bench::ready(WINDOW_FEATURE)?;
        let token = bench.token(WINDOW_FEATURE)?;
        close(&bench)?;
        let (result, released, started) = open_counted(&bench, &token, Capability::WindowControl);
        ensure!(
            matches!(result, Err(PlatformError::Denied(_))) && started == 0,
            "{name}: {result:?}, started {started}"
        );
        ensure!(count(&released) == 0, "{name}");
    }

    // The compatibility gate: a binding that is not compiled in never reaches the core.
    let bench = Bench::ready(WINDOW_FEATURE)?;
    let token = bench.token(WINDOW_FEATURE)?;
    for capability in [
        Capability::MediaSessions,
        Capability::NotificationListener,
        Capability::ScreenCapture,
        Capability::OleDragDrop,
    ] {
        let (result, _, started) = open_counted(&bench, &token, capability);
        ensure!(
            matches!(result, Err(PlatformError::Unsupported { .. })) && started == 0,
            "{capability:?}: {result:?}"
        );
    }

    // A passive (`allow_or_reduced`) feature gets no adapter, inside or outside Safe Mode:
    // the core would not stop its lease when Safe Mode begins.
    let bench = Bench::ready(PASSIVE_FEATURE)?;
    for in_safe_mode in [false, true] {
        if in_safe_mode {
            bench.enter_safe_mode()?;
        }
        let token = bench.token(PASSIVE_FEATURE)?;
        ensure!(token.reduced() == in_safe_mode);
        let (result, _, started) = open_counted(&bench, &token, Capability::WindowControl);
        ensure!(
            refused_for(&result) == Some((PASSIVE_FEATURE, PASSIVE)) && started == 0,
            "safe mode {in_safe_mode}: {result:?}"
        );
    }
    Ok(())
}

/// R1 B1: the capability, not the caller, decides which features may hold it and which
/// consent it needs. Astra's reproduction (a valid token of feature 122 opening window
/// control with no permission) is the first row; the caller cannot pass a permission at all.
#[test]
fn plt_002_the_capability_table_decides_who_may_open_what() -> anyhow::Result<()> {
    let rows: [(u16, Capability, Option<&str>); 14] = [
        // Capability of another service: the token is valid, the pairing is not.
        (
            CLIPBOARD_FEATURE,
            Capability::WindowControl,
            Some(OTHER_MODULE),
        ),
        (VAULT_FEATURE, Capability::WindowControl, Some(OTHER_MODULE)),
        (
            WINDOW_FEATURE,
            Capability::ClipboardWatch,
            Some(OTHER_MODULE),
        ),
        (WINDOW_FEATURE, Capability::SecretVault, Some(OTHER_MODULE)),
        // Right service, consent the capability needs not declared.
        (
            BARE_WINDOW_FEATURE,
            Capability::WindowControl,
            Some(UNDECLARED_PERMISSION),
        ),
        (
            STORAGE_WINDOW_FEATURE,
            Capability::WindowControl,
            Some(UNDECLARED_PERMISSION),
        ),
        (
            CLIPBOARD_FEATURE,
            Capability::SecretVault,
            Some(UNDECLARED_PERMISSION),
        ),
        // Compiled capabilities that have no adapter a feature could hold.
        (WINDOW_FEATURE, Capability::OverlayHitTest, Some(NO_ADAPTER)),
        (
            WINDOW_FEATURE,
            Capability::ProcessInventory,
            Some(NO_ADAPTER),
        ),
        (WINDOW_FEATURE, Capability::ComApartment, Some(NO_ADAPTER)),
        // The pairings the table allows.
        (WINDOW_FEATURE, Capability::WindowControl, None),
        (CLIPBOARD_FEATURE, Capability::ClipboardWatch, None),
        (VAULT_FEATURE, Capability::SecretVault, None),
        (NOTES_FEATURE, Capability::SecretVault, None),
    ];
    for (feature_id, capability, refusal) in rows {
        let bench = Bench::ready(feature_id)?;
        // Every consent there is, so only the table can refuse.
        for permission in [
            PermissionKind::WindowsSystemControl,
            PermissionKind::LocalFilesOrStorage,
        ] {
            bench.core.set_consent(permission, true);
        }
        let token = bench.token(feature_id)?;
        let (result, released, started) = open_counted(&bench, &token, capability);
        let row = format!("{feature_id} {capability:?}");
        if let Some(reason) = refusal {
            ensure!(
                refused_for(&result) == Some((feature_id, reason)),
                "{row}: {result:?}"
            );
            ensure!(started == 0 && count(&released) == 0, "{row}");
        } else {
            ensure!(started == 1, "{row}: {result:?}");
            ensure!(result?.close(&bench.core) == Completion::Confirmed);
            ensure!(count(&released) == 1, "{row}");
        }
    }
    Ok(())
}

/// Source text without `//` comments.
fn code(path: &Path) -> anyhow::Result<String> {
    Ok(fs::read_to_string(path)?
        .lines()
        .map(|line| line.split("//").next().unwrap_or_default())
        .collect::<Vec<_>>()
        .join("\n"))
}

fn rust_files(dir: &Path, found: &mut Vec<PathBuf>) -> anyhow::Result<()> {
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            rust_files(&path, found)?;
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            found.push(path);
        }
    }
    Ok(())
}

/// R1 B1: outside `platform/windows` nothing names the native backends, the backend traits
/// or the session gate. The compiler enforces the rest: the backends have a private field,
/// and `session::open`, `Adapter` and the adapter constructors are `pub(super)`.
#[test]
fn plt_002_backends_and_the_gate_are_reachable_only_inside_the_adapter_tree() -> anyhow::Result<()>
{
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let tree = source.join("platform").join("windows");
    let mut files = Vec::new();
    rust_files(&source, &mut files)?;
    ensure!(files.len() > 20, "the walk found the crate");
    let forbidden = [
        "NativeWindows",
        "NativeClipboard",
        "NativeSecrets",
        "WindowApi",
        "ClipboardApi",
        "SecretApi",
        "session::open",
        "Adapter for",
    ];
    for file in files.iter().filter(|file| !file.starts_with(&tree)) {
        let text = code(file)?;
        for name in forbidden {
            ensure!(!text.contains(name), "{} names {name}", file.display());
        }
    }
    // Inside the tree only the three adapter entry points open a session, and only the
    // session reserves a lease.
    for (file, opens, acquires) in [
        ("window.rs", 1, 0),
        ("clipboard.rs", 1, 0),
        ("vault.rs", 1, 0),
        ("session.rs", 0, 1),
        ("apartment.rs", 0, 0),
        ("compat.rs", 0, 0),
        ("process.rs", 0, 0),
        ("mod.rs", 0, 0),
    ] {
        let text = code(&tree.join(file))?;
        ensure!(text.matches("session::open(").count() == opens, "{file}");
        ensure!(text.matches(".acquire(").count() == acquires, "{file}");
    }
    Ok(())
}

#[test]
fn plt_002_every_policy_stop_releases_the_resource_once_and_for_good() -> anyhow::Result<()> {
    let stops: [(&str, Change); 4] = [
        ("safe mode", Bench::enter_safe_mode),
        ("consent revoked", |bench| {
            bench
                .core
                .set_consent(PermissionKind::WindowsSystemControl, false);
            Ok(())
        }),
        ("disabled", |bench| bench.enable(WINDOW_FEATURE, false)),
        ("shutdown", |bench| {
            ensure!(bench.core.shutdown(), "cleanup completes inside shutdown");
            Ok(())
        }),
    ];
    for (name, stop) in stops {
        let bench = Bench::ready(WINDOW_FEATURE)?;
        let (session, released) = open_window(&bench)?;
        ensure!(!session.is_stopped() && session.with(|_| Ok(())).is_ok());
        ensure!(session.completion().is_none());

        stop(&bench)?;
        ensure!(count(&released) == 1 && session.is_stopped(), "{name}");
        ensure!(
            session.completion() == Some(Completion::Confirmed),
            "{name}"
        );
        ensure!(
            session.with(|_| Ok(())) == Err(PlatformError::Stopped),
            "{name}"
        );

        // Undoing the cause revives nothing: no hidden restart.
        bench
            .core
            .set_consent(PermissionKind::WindowsSystemControl, true);
        bench.enable(WINDOW_FEATURE, true)?;
        if name != "shutdown" {
            bench.leave_safe_mode()?;
        }
        ensure!(session.is_stopped() && count(&released) == 1, "{name}");
        ensure!(session.close(&bench.core) == Completion::Confirmed);
        ensure!(count(&released) == 1, "{name}: released twice");

        // A new request through the dispatcher is the only way back, and not after shutdown.
        let reopened = bench.token(WINDOW_FEATURE).is_ok_and(|token| {
            open_counted(&bench, &token, Capability::WindowControl)
                .0
                .is_ok()
        });
        ensure!(
            reopened == (name != "shutdown"),
            "{name}: reopened {reopened}"
        );
    }
    Ok(())
}

#[test]
fn plt_002_the_indicator_event_follows_the_cleanup() -> anyhow::Result<()> {
    let bench = Bench::ready(WINDOW_FEATURE)?;
    let released = Arc::new(AtomicUsize::new(0));
    // How many resources were released when each "nothing active" event was delivered.
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (sink, counter) = (Arc::clone(&seen), Arc::clone(&released));
    bench.core.subscribe(move |envelope| {
        let idle = matches!(
            &envelope.event,
            AppEvent::PermissionStatusChanged(change) if change.active_feature_ids.is_empty()
        );
        if idle {
            sink.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(count(&counter));
        }
    });
    let stops_seen = || seen.lock().unwrap_or_else(PoisonError::into_inner).clone();

    let token = bench.token(WINDOW_FEATURE)?;
    let start = || {
        open(&bench.core, &token, || {
            Ok(Resource {
                released: Arc::clone(&released),
            })
        })
    };

    // Owner close: cleanup, then the lease release that publishes the stop.
    let session = start()?;
    let before = stops_seen().len();
    session.close(&bench.core);
    ensure!(stops_seen().get(before..) == Some([1].as_slice()));

    // Policy stop: the cancel callback has finished before the event leaves.
    let session = start()?;
    bench.enable(WINDOW_FEATURE, false)?;
    ensure!(stops_seen().last() == Some(&2) && session.is_stopped());
    Ok(())
}

#[test]
fn plt_002_a_failed_start_leaves_nothing_behind() -> anyhow::Result<()> {
    let bench = Bench::ready(WINDOW_FEATURE)?;
    let token = bench.token(WINDOW_FEATURE)?;
    let released = Arc::new(AtomicUsize::new(0));
    let failure = PlatformError::Os {
        api: "CreateSomething",
        code: -2_147_024_891,
    };
    let result: Result<Session<Resource>, _> = open(&bench.core, &token, || {
        // A partial resource exists when the start fails.
        let _partial = Resource {
            released: Arc::clone(&released),
        };
        Err(failure.clone())
    });
    ensure!(result.err() == Some(failure) && count(&released) == 1);
    // The lifecycle is not stuck: the next open works.
    let (session, _) = open_window(&bench)?;
    session.close(&bench.core);
    Ok(())
}

#[test]
fn plt_002_a_stop_during_start_cleans_up_after_the_start_returns() -> anyhow::Result<()> {
    let bench = Bench::ready(WINDOW_FEATURE)?;
    let token = bench.token(WINDOW_FEATURE)?;
    let released = Arc::new(AtomicUsize::new(0));
    let mut released_inside_start = usize::MAX;
    let result = open(&bench.core, &token, || {
        let resource = Resource {
            released: Arc::clone(&released),
        };
        // Consent goes away while the resource is being created.
        bench
            .core
            .set_consent(PermissionKind::WindowsSystemControl, false);
        released_inside_start = count(&released);
        Ok(resource)
    });
    ensure!(matches!(result, Err(PlatformError::Stopped)), "{result:?}");
    ensure!(released_inside_start == 0 && count(&released) == 1);
    Ok(())
}

#[test]
fn plt_002_a_policy_stop_waits_for_the_call_in_flight() -> anyhow::Result<()> {
    let bench = Bench::ready(WINDOW_FEATURE)?;
    let (session, released) = open_window(&bench)?;
    let session = Arc::new(session);
    let order = Arc::new(Mutex::new(Vec::new()));
    let note = |order: &Mutex<Vec<&'static str>>, step| {
        order
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(step);
    };

    let (entered, in_call) = mpsc::channel();
    let (resume, resumed) = mpsc::channel::<()>();
    let (caller_session, caller_order, caller_released) = (
        Arc::clone(&session),
        Arc::clone(&order),
        Arc::clone(&released),
    );
    let caller = thread::spawn(move || {
        caller_session.with(|_| {
            let _ = entered.send(());
            let _ = resumed.recv_timeout(WAIT);
            // Still inside the call: the resource must not have been released yet.
            if count(&caller_released) == 0 {
                note(&caller_order, "call finished with its resource");
            }
            Ok(())
        })
    });
    in_call.recv_timeout(WAIT)?;

    let (finished, stop_done) = mpsc::channel();
    let (stopper_core, stopper_order) = (Arc::clone(&bench.core), Arc::clone(&order));
    let stopper = thread::spawn(move || {
        stopper_core.set_consent(PermissionKind::WindowsSystemControl, false);
        note(&stopper_order, "stop returned");
        let _ = finished.send(());
    });
    // The stop cannot complete while the call holds the resource.
    ensure!(stop_done.recv_timeout(Duration::from_millis(200)).is_err());
    ensure!(count(&released) == 0);

    resume.send(())?;
    stop_done.recv_timeout(WAIT)?;
    ensure!(caller.join().is_ok_and(|result| result.is_ok()) && stopper.join().is_ok());
    ensure!(count(&released) == 1 && session.is_stopped());
    let order = order.lock().unwrap_or_else(PoisonError::into_inner).clone();
    ensure!(
        order == ["call finished with its resource", "stop returned"],
        "{order:?}"
    );
    Ok(())
}

/// R3 (D-077): phase 1 of a stop never waits for a call in flight. While a call holds the
/// session, a revoke raises the signal at once, the session reads as stopped, and a new call
/// is refused without waiting behind that call. The cleanup (phase 2) waits for the call and
/// runs after it. R4: the test watches the signal itself and checks the session before it
/// touches the core, so no core lock orders those checks.
#[test]
fn plt_002_r3_phase_one_never_waits_for_the_call_in_flight() -> anyhow::Result<()> {
    let bench = Bench::ready(WINDOW_FEATURE)?;
    let (session, released) = open_window(&bench)?;
    let session = Arc::new(session);
    let (entered, in_call) = mpsc::channel();
    let (resume, resumed) = mpsc::channel::<()>();
    let caller_session = Arc::clone(&session);
    let caller = thread::spawn(move || {
        caller_session.with(|_| {
            let _ = entered.send(());
            let _ = resumed.recv_timeout(WAIT);
            Ok(())
        })
    });
    in_call.recv_timeout(WAIT)?;

    let core = Arc::clone(&bench.core);
    let stopper =
        thread::spawn(move || core.set_consent(PermissionKind::WindowsSystemControl, false));
    until(|| session.stop.is_set())?;
    ensure!(session.is_stopped());
    ensure!(session.with(|_| Ok(())) == Err(PlatformError::Stopped));
    ensure!(count(&released) == 0 && !stopper.is_finished());
    // Only now the core: the revoke is published, although the call still holds the session.
    ensure!(
        !bench
            .core
            .settings_snapshot()
            .granted_permissions
            .contains(&PermissionKind::WindowsSystemControl)
    );

    resume.send(())?;
    ensure!(caller.join().is_ok_and(|result| result.is_ok()));
    ensure!(stopper.join().is_ok_and(|changed| changed));
    ensure!(count(&released) == 1 && session.completion() == Some(Completion::Confirmed));
    Ok(())
}

#[test]
fn plt_002_dropping_a_session_still_cleans_up() -> anyhow::Result<()> {
    let bench = Bench::ready(WINDOW_FEATURE)?;
    let (session, released) = open_window(&bench)?;
    drop(session);
    ensure!(count(&released) == 1);
    // The lease is still listed, so policy reaps it later without a second release (O-17).
    bench.core.shutdown();
    ensure!(count(&released) == 1);
    Ok(())
}

/// A gate a release waits at until the test opens it. Bounded, so a broken run fails
/// instead of hanging.
#[derive(Default)]
struct Gate {
    open: Mutex<bool>,
    opened: Condvar,
}

impl Gate {
    fn wait(&self) {
        let open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        drop(
            self.opened
                .wait_timeout_while(open, WAIT, |open| !*open)
                .unwrap_or_else(PoisonError::into_inner),
        );
    }

    fn open(&self) {
        *self.open.lock().unwrap_or_else(PoisonError::into_inner) = true;
        self.opened.notify_all();
    }
}

/// A synthetic window-control resource whose release announces itself, waits at the gate,
/// then marks the cleanup finished. Counts releases.
struct Held {
    entered: mpsc::Sender<()>,
    gate: Arc<Gate>,
    finished: Arc<AtomicBool>,
    releases: Arc<AtomicUsize>,
}

impl Adapter for Held {
    const CAPABILITY: Capability = Capability::WindowControl;

    fn release(&mut self) -> Completion {
        self.releases.fetch_add(1, Ordering::SeqCst);
        let _ = self.entered.send(());
        self.gate.wait();
        self.finished.store(true, Ordering::SeqCst);
        Completion::Confirmed
    }
}

/// A session whose release the test holds, with the handles to watch it.
struct HeldSession {
    session: Session<Held>,
    shared: Arc<Shared<Held>>,
    entered: mpsc::Receiver<()>,
    gate: Arc<Gate>,
    finished: Arc<AtomicBool>,
    releases: Arc<AtomicUsize>,
}

fn open_held(bench: &Bench) -> anyhow::Result<HeldSession> {
    let (entered, entered_rx) = mpsc::channel();
    let gate = Arc::new(Gate::default());
    let finished = Arc::new(AtomicBool::new(false));
    let releases = Arc::new(AtomicUsize::new(0));
    let resource = Held {
        entered,
        gate: Arc::clone(&gate),
        finished: Arc::clone(&finished),
        releases: Arc::clone(&releases),
    };
    let session = open(&bench.core, &bench.token(WINDOW_FEATURE)?, || Ok(resource))?;
    Ok(HeldSession {
        shared: Arc::clone(&session.shared),
        session,
        entered: entered_rx,
        gate,
        finished,
        releases,
    })
}

/// Waits until `ready` holds, without guessing a duration; fails after [`WAIT`].
fn until(mut ready: impl FnMut() -> bool) -> anyhow::Result<()> {
    let deadline = Instant::now() + WAIT;
    while !ready() {
        ensure!(Instant::now() < deadline, "condition not reached");
        thread::yield_now();
    }
    Ok(())
}

/// How a test ends a session from the owner's side, on its own thread.
type OwnerEnd = fn(Session<Held>, Arc<AppCore>) -> Option<Completion>;
/// How policy ends it, on its own thread. Returns what the core reported, if anything.
type PolicyEnd = fn(&AppCore) -> Option<bool>;

const OWNER_ENDS: [(&str, OwnerEnd); 2] = [
    ("close", |session, core| Some(session.close(&core))),
    ("drop", |session, _| {
        drop(session);
        None
    }),
];

const POLICY_ENDS: [(&str, PolicyEnd); 3] = [
    ("shutdown", |core| Some(core.shutdown())),
    ("shutdown and wait", |core| {
        core.shutdown_and_wait();
        Some(true)
    }),
    ("consent revoked", |core| {
        core.set_consent(PermissionKind::WindowsSystemControl, false);
        None
    }),
];

/// R1 B2, Astra's probe: the owner's release is held, then policy stops the lease. The
/// policy side must not return, and shutdown must not say "complete", before the release
/// has finished. Every owner end against every policy end.
#[test]
fn plt_002_a_policy_stop_waits_for_the_owners_release() -> anyhow::Result<()> {
    for (owner_name, owner_end) in OWNER_ENDS {
        for (policy_name, policy_end) in POLICY_ENDS {
            let case = format!("{owner_name} then {policy_name}");
            let bench = Bench::ready(WINDOW_FEATURE)?;
            let held = open_held(&bench)?;
            let core = Arc::clone(&bench.core);
            let owner = thread::spawn(move || owner_end(held.session, core));
            held.entered.recv_timeout(WAIT)?;

            let (done, policy_done) = mpsc::channel();
            let (core, finished) = (Arc::clone(&bench.core), Arc::clone(&held.finished));
            let policy = thread::spawn(move || {
                let reported = policy_end(&core);
                let _ = done.send((reported, finished.load(Ordering::SeqCst)));
            });
            // The policy side is now inside the cancel callback, waiting for the release.
            until(|| held.shared.waiters.load(Ordering::SeqCst) == 1)?;
            ensure!(policy_done.try_recv().is_err(), "{case}: returned early");
            ensure!(!held.finished.load(Ordering::SeqCst), "{case}");

            held.gate.open();
            let (reported, finished_when_returned) = policy_done.recv_timeout(WAIT)?;
            ensure!(
                finished_when_returned,
                "{case}: returned before the cleanup ended"
            );
            ensure!(
                reported != Some(false),
                "{case}: shutdown said incomplete at the end"
            );
            let owner_result = owner
                .join()
                .map_err(|_| anyhow::anyhow!("owner panicked"))?;
            ensure!(owner_result.is_none_or(|completion| completion == Completion::Confirmed));
            ensure!(
                policy.join().is_ok() && held.releases.load(Ordering::SeqCst) == 1,
                "{case}"
            );
        }
    }
    Ok(())
}

/// R1 B2, the other order: policy's release is held, then the owner ends the session. The
/// owner does not return before that release has finished, and nothing is released twice.
#[test]
fn plt_002_the_owner_waits_for_a_policy_release() -> anyhow::Result<()> {
    for (owner_name, owner_end) in OWNER_ENDS {
        for (policy_name, policy_end) in POLICY_ENDS {
            let case = format!("{policy_name} then {owner_name}");
            let bench = Bench::ready(WINDOW_FEATURE)?;
            let held = open_held(&bench)?;
            let (core, finished) = (Arc::clone(&bench.core), Arc::clone(&held.finished));
            let (policy_returned, policy_done) = mpsc::channel();
            let policy = thread::spawn(move || {
                let reported = policy_end(&core);
                let _ = policy_returned.send((reported, finished.load(Ordering::SeqCst)));
            });
            held.entered.recv_timeout(WAIT)?;

            let (owner_returned, owner_done) = mpsc::channel();
            let (core, finished) = (Arc::clone(&bench.core), Arc::clone(&held.finished));
            let session = held.session;
            let owner = thread::spawn(move || {
                let completion = owner_end(session, core);
                let _ = owner_returned.send((completion, finished.load(Ordering::SeqCst)));
            });
            until(|| held.shared.waiters.load(Ordering::SeqCst) == 1)?;
            ensure!(
                owner_done.try_recv().is_err(),
                "{case}: owner returned early"
            );
            ensure!(
                policy_done.try_recv().is_err(),
                "{case}: policy returned early"
            );

            held.gate.open();
            let (completion, owner_saw_finished) = owner_done.recv_timeout(WAIT)?;
            let (reported, policy_saw_finished) = policy_done.recv_timeout(WAIT)?;
            ensure!(owner_saw_finished && policy_saw_finished, "{case}");
            ensure!(completion.is_none_or(|completion| completion == Completion::Confirmed));
            ensure!(reported != Some(false), "{case}");
            ensure!(owner.join().is_ok() && policy.join().is_ok(), "{case}");
            ensure!(
                held.releases.load(Ordering::SeqCst) == 1,
                "{case}: released twice"
            );
        }
    }
    Ok(())
}

/// R1 B2: while the owner's release runs, a revoke's indicator event is held back; it is
/// delivered only once that release has finished.
#[test]
fn plt_002_the_stop_event_waits_for_a_release_in_flight() -> anyhow::Result<()> {
    let bench = Bench::ready(WINDOW_FEATURE)?;
    let held = open_held(&bench)?;
    // Whether the cleanup had finished when each "nothing active" event was delivered.
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (sink, finished) = (Arc::clone(&seen), Arc::clone(&held.finished));
    bench.core.subscribe(move |envelope| {
        if matches!(
            &envelope.event,
            AppEvent::PermissionStatusChanged(change) if change.active_feature_ids.is_empty()
        ) {
            sink.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(finished.load(Ordering::SeqCst));
        }
    });
    let core = Arc::clone(&bench.core);
    let owner = thread::spawn(move || held.session.close(&core));
    held.entered.recv_timeout(WAIT)?;
    let core = Arc::clone(&bench.core);
    let revoke =
        thread::spawn(move || core.set_consent(PermissionKind::WindowsSystemControl, false));
    until(|| held.shared.waiters.load(Ordering::SeqCst) == 1)?;
    ensure!(
        seen.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_empty()
    );

    held.gate.open();
    ensure!(revoke.join().is_ok_and(|changed| changed));
    ensure!(
        owner
            .join()
            .is_ok_and(|completion| completion == Completion::Confirmed)
    );
    let seen = seen.lock().unwrap_or_else(PoisonError::into_inner).clone();
    ensure!(
        !seen.is_empty() && seen.iter().all(|&finished| finished),
        "{seen:?}"
    );
    Ok(())
}

/// A window-control resource whose release calls the core, which the adapter contract
/// forbids. Used only to show that such a reentrant stop cannot deadlock the session.
struct Reentrant {
    core: Arc<AppCore>,
    shutdown_said: Arc<Mutex<Option<bool>>>,
}

impl Adapter for Reentrant {
    const CAPABILITY: Capability = Capability::WindowControl;

    fn release(&mut self) -> Completion {
        *self
            .shutdown_said
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(self.core.shutdown());
        Completion::Confirmed
    }
}

/// R1 B2: reentrant stops. A subscriber that shuts the core down while the stop event is
/// delivered, and a subscriber that closes the session from inside that delivery, finish
/// without deadlock and release once. A release that itself shuts the core down (forbidden
/// to adapters) does not deadlock either; its nested shutdown runs on the releasing thread
/// and cannot wait for the release it is part of.
#[test]
fn plt_002_reentrant_stops_neither_deadlock_nor_release_twice() -> anyhow::Result<()> {
    let bench = Bench::ready(WINDOW_FEATURE)?;
    let (session, released) = open_window(&bench)?;
    let slot = Arc::new(Mutex::new(Some(session)));
    let (inner_core, inner_slot) = (Arc::clone(&bench.core), Arc::clone(&slot));
    let closed_inside = Arc::new(Mutex::new(None));
    let record = Arc::clone(&closed_inside);
    bench.core.subscribe(move |envelope| {
        if matches!(&envelope.event, AppEvent::PermissionStatusChanged(_)) {
            let taken = inner_slot
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            if let Some(session) = taken {
                *record.lock().unwrap_or_else(PoisonError::into_inner) =
                    Some(session.close(&inner_core));
                inner_core.shutdown();
            }
        }
    });
    let (done, returned) = mpsc::channel();
    let core = Arc::clone(&bench.core);
    let stopper = thread::spawn(move || {
        core.set_consent(PermissionKind::WindowsSystemControl, false);
        let _ = done.send(());
    });
    returned.recv_timeout(WAIT)?;
    ensure!(stopper.join().is_ok());
    ensure!(count(&released) == 1);
    ensure!(
        *closed_inside.lock().unwrap_or_else(PoisonError::into_inner)
            == Some(Completion::Confirmed)
    );
    ensure!(bench.core.shutdown());

    // The forbidden case: the release reenters the core on its own thread.
    let bench = Bench::ready(WINDOW_FEATURE)?;
    let said = Arc::new(Mutex::new(None));
    let resource = Reentrant {
        core: Arc::clone(&bench.core),
        shutdown_said: Arc::clone(&said),
    };
    let session = open(&bench.core, &bench.token(WINDOW_FEATURE)?, || Ok(resource))?;
    let (done, returned) = mpsc::channel();
    let core = Arc::clone(&bench.core);
    let owner = thread::spawn(move || {
        let _ = done.send(session.close(&core));
    });
    ensure!(returned.recv_timeout(WAIT)? == Completion::Confirmed);
    ensure!(owner.join().is_ok());
    ensure!(
        said.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some()
    );
    Ok(())
}

/// A synthetic window-control resource whose release is confirmed only once the test says
/// so. Counts its releases and its drop.
struct Flaky {
    confirms: Arc<AtomicBool>,
    releases: Arc<AtomicUsize>,
    dropped: Arc<AtomicUsize>,
}

impl Drop for Flaky {
    fn drop(&mut self) {
        self.dropped.fetch_add(1, Ordering::SeqCst);
    }
}

impl Adapter for Flaky {
    const CAPABILITY: Capability = Capability::WindowControl;

    fn release(&mut self) -> Completion {
        self.releases.fetch_add(1, Ordering::SeqCst);
        if self.confirms.load(Ordering::SeqCst) {
            Completion::Confirmed
        } else {
            Completion::Unconfirmed
        }
    }
}

/// A [`Flaky`] session and the handles to watch it.
struct FlakySession {
    session: Session<Flaky>,
    confirms: Arc<AtomicBool>,
    releases: Arc<AtomicUsize>,
    dropped: Arc<AtomicUsize>,
}

fn open_flaky(bench: &Bench) -> anyhow::Result<FlakySession> {
    let confirms = Arc::new(AtomicBool::new(false));
    let releases = Arc::new(AtomicUsize::new(0));
    let dropped = Arc::new(AtomicUsize::new(0));
    let resource = Flaky {
        confirms: Arc::clone(&confirms),
        releases: Arc::clone(&releases),
        dropped: Arc::clone(&dropped),
    };
    let session = open(&bench.core, &bench.token(WINDOW_FEATURE)?, || Ok(resource))?;
    Ok(FlakySession {
        session,
        confirms,
        releases,
        dropped,
    })
}

/// A policy stop that leaves consent and Safe Mode as they are, so only the lifecycle gate
/// can refuse the next open.
fn switch_off_and_on(bench: &Bench) -> anyhow::Result<()> {
    bench.enable(WINDOW_FEATURE, false)?;
    bench.enable(WINDOW_FEATURE, true)
}

/// O-18 / D-071, adapter and core together: whichever way a session ends, an unconfirmed
/// release reaches the core as a pending cleanup. The resource is kept, the feature stays in
/// the indicator, the lifecycle gate stays closed and nothing reopens. A later tick tries
/// the same release again; once it is confirmed the resource is dropped, the feature is
/// announced inactive and a new session can open. Brief items 1 to 4, 9, 12 and 14.
#[test]
fn plt_002_o18_every_way_a_session_ends_tells_the_core_how_the_release_ended() -> anyhow::Result<()>
{
    for (way, releases_before_the_tick) in [("policy", 1), ("close", 1), ("drop, then policy", 2)] {
        let bench = Bench::ready(WINDOW_FEATURE)?;
        let flaky = open_flaky(&bench)?;
        let session = match way {
            "policy" => {
                switch_off_and_on(&bench)?;
                Some(flaky.session)
            }
            "close" => {
                ensure!(flaky.session.close(&bench.core) == Completion::Unconfirmed);
                None
            }
            _ => {
                // Dropped without `close`: the core hears nothing yet (O-17) ...
                drop(flaky.session);
                ensure!(bench.core.unsettled().is_empty(), "{way}");
                // ... and learns the outcome when policy reaps the lease.
                switch_off_and_on(&bench)?;
                None
            }
        };
        ensure!(
            bench.core.unsettled() == [(WINDOW_FEATURE, Cleanup::Pending)],
            "{way}: {:?}",
            bench.core.unsettled()
        );
        ensure!(
            session.as_ref().is_none_or(|session| {
                session.completion() == Some(Completion::Unconfirmed)
                    && session.with(|_| Ok(())) == Err(PlatformError::Stopped)
            }),
            "{way}"
        );
        ensure!(count(&flaky.releases) == releases_before_the_tick, "{way}");
        ensure!(count(&flaky.dropped) == 0, "{way}: the resource is gone");
        ensure!(
            bench.last_active(PermissionKind::WindowsSystemControl) == Some(vec![WINDOW_FEATURE]),
            "{way}: announced as stopped"
        );
        ensure!(bench.gate_closed(WINDOW_FEATURE)?, "{way}: reopened");

        // Still not confirmed on the next tick: nothing changes.
        bench.tick();
        ensure!(bench.core.unsettled() == [(WINDOW_FEATURE, Cleanup::Pending)]);
        ensure!(count(&flaky.dropped) == 0 && bench.gate_closed(WINDOW_FEATURE)?);

        flaky.confirms.store(true, Ordering::SeqCst);
        bench.tick();
        ensure!(bench.core.unsettled().is_empty(), "{way}");
        ensure!(count(&flaky.dropped) == 1, "{way}");
        ensure!(
            count(&flaky.releases) == releases_before_the_tick + 2,
            "{way}"
        );
        ensure!(
            session
                .as_ref()
                .is_none_or(|session| session.completion() == Some(Completion::Confirmed)),
            "{way}"
        );
        ensure!(
            bench.last_active(PermissionKind::WindowsSystemControl) == Some(Vec::new()),
            "{way}"
        );
        // Settled once: another tick and the owner's late close release nothing again.
        bench.tick();
        ensure!(session.is_none_or(|session| session.close(&bench.core) == Completion::Confirmed));
        ensure!(
            count(&flaky.releases) == releases_before_the_tick + 2,
            "{way}"
        );
        ensure!(
            !bench.gate_closed(WINDOW_FEATURE)? && bench.core.shutdown(),
            "{way}"
        );
    }
    Ok(())
}

/// O-18 / D-071: an owner that closes a session policy stopped earlier tries the release
/// again and tells the core; a confirmed result settles the lease without waiting for a tick.
/// A cleanup that never confirms is abandoned after the deadline, the resource is dropped,
/// and the feature stays listed and blocked. Shutdown is incomplete the whole time.
#[test]
fn plt_002_o18_an_owner_close_can_settle_and_a_deadline_abandons() -> anyhow::Result<()> {
    let bench = Bench::ready(WINDOW_FEATURE)?;
    let flaky = open_flaky(&bench)?;
    switch_off_and_on(&bench)?;
    ensure!(bench.core.unsettled() == [(WINDOW_FEATURE, Cleanup::Pending)]);
    flaky.confirms.store(true, Ordering::SeqCst);
    ensure!(flaky.session.close(&bench.core) == Completion::Confirmed);
    ensure!(bench.core.unsettled().is_empty() && count(&flaky.dropped) == 1);
    ensure!(!bench.gate_closed(WINDOW_FEATURE)?);

    let bench = Bench::ready(WINDOW_FEATURE)?;
    let flaky = open_flaky(&bench)?;
    switch_off_and_on(&bench)?;
    bench.advance(ABANDON_AFTER)?;
    bench.tick();
    ensure!(bench.core.unsettled() == [(WINDOW_FEATURE, Cleanup::Abandoned)]);
    ensure!(count(&flaky.releases) == 2, "asked one last time");
    ensure!(
        bench.last_active(PermissionKind::WindowsSystemControl) == Some(vec![WINDOW_FEATURE]),
        "abandoned was announced as stopped"
    );
    bench.tick();
    ensure!(count(&flaky.releases) == 2 && !bench.core.shutdown());
    ensure!(
        flaky.session.completion() == Some(Completion::Unconfirmed),
        "the session agrees with the core"
    );

    // The owner still holds the session: a later close that reads the undo back is the one
    // thing that clears an abandoned cleanup. Only then is the shutdown complete.
    flaky.confirms.store(true, Ordering::SeqCst);
    ensure!(flaky.session.close(&bench.core) == Completion::Confirmed);
    ensure!(bench.core.unsettled().is_empty() && count(&flaky.dropped) == 1);
    ensure!(bench.core.shutdown());
    Ok(())
}

/// A window-control resource whose destructor waits for the test, as `WindowController`'s
/// does real work (`undo_all`) when it is dropped. Its release confirms or not, as set.
struct Stuck {
    confirms: bool,
    began: mpsc::Sender<()>,
    go: mpsc::Receiver<()>,
    finished: Arc<AtomicBool>,
}

impl Drop for Stuck {
    fn drop(&mut self) {
        let _ = self.began.send(());
        let _ = self.go.recv_timeout(WAIT);
        self.finished.store(true, Ordering::SeqCst);
    }
}

impl Adapter for Stuck {
    const CAPABILITY: Capability = Capability::WindowControl;

    fn release(&mut self) -> Completion {
        if self.confirms {
            Completion::Confirmed
        } else {
            Completion::Unconfirmed
        }
    }
}

/// The test's side of a [`Stuck`] resource.
struct StuckHandles {
    began: mpsc::Receiver<()>,
    go: mpsc::Sender<()>,
    finished: Arc<AtomicBool>,
}

fn open_stuck(bench: &Bench, confirms: bool) -> anyhow::Result<(Session<Stuck>, StuckHandles)> {
    let (began_tx, began) = mpsc::channel();
    let (go, go_rx) = mpsc::channel();
    let finished = Arc::new(AtomicBool::new(false));
    let resource = Stuck {
        confirms,
        began: began_tx,
        go: go_rx,
        finished: Arc::clone(&finished),
    };
    let session = open(&bench.core, &bench.token(WINDOW_FEATURE)?, || Ok(resource))?;
    Ok((
        session,
        StuckHandles {
            began,
            go,
            finished,
        },
    ))
}

/// What Host Exit returned, with whether the destructor had finished by then, and its thread.
type Exit = (
    mpsc::Receiver<(Vec<(u16, Cleanup)>, bool)>,
    thread::JoinHandle<()>,
);

/// Host Exit on its own thread; sends what it returned and whether the destructor had
/// finished by then.
fn exit_in_background(bench: &Bench, finished: &Arc<AtomicBool>) -> Exit {
    let (done, exited) = mpsc::channel();
    let (core, finished) = (Arc::clone(&bench.core), Arc::clone(finished));
    let exit = thread::spawn(move || {
        let left = core.shutdown_and_wait();
        let _ = done.send((left, finished.load(Ordering::SeqCst)));
    });
    (exited, exit)
}

/// F-06 Revision 2, P2-2 on the adapter path: the owner closed a session it could not
/// confirm and holds nothing more, so the core's callback holds the last handle to the
/// resource. When the deadline gives the cleanup up, the core drops that callback, and with
/// it the resource, whose destructor runs (for a window adapter, `undo_all`). Host Exit
/// waits for that destructor.
#[test]
fn plt_002_r2_host_exit_waits_for_the_destructor_of_an_abandoned_adapter() -> anyhow::Result<()> {
    let bench = Bench::ready(WINDOW_FEATURE)?;
    let (session, stuck) = open_stuck(&bench, false)?;
    ensure!(session.close(&bench.core) == Completion::Unconfirmed);
    ensure!(bench.core.unsettled() == [(WINDOW_FEATURE, Cleanup::Pending)]);
    bench.advance(ABANDON_AFTER)?;
    let core = Arc::clone(&bench.core);
    let retry = thread::spawn(move || core.retry_cleanup());
    stuck.began.recv_timeout(WAIT)?;
    ensure!(bench.core.unsettled() == [(WINDOW_FEATURE, Cleanup::Abandoned)]);
    let (exited, exit) = exit_in_background(&bench, &stuck.finished);
    ensure!(
        exited.recv_timeout(Duration::from_millis(100)).is_err(),
        "host exit returned while the destructor ran"
    );
    stuck.go.send(())?;
    let (left, finished_first) = exited.recv_timeout(WAIT)?;
    ensure!(retry.join().is_ok() && exit.join().is_ok());
    ensure!(
        finished_first,
        "host exit returned before the destructor finished"
    );
    ensure!(left == [(WINDOW_FEATURE, Cleanup::Abandoned)]);
    Ok(())
}

/// F-06 Revision 2, P2-2: the owner drops its session while a policy stop releases it and
/// the resource destructor is still running. Neither the owner's drop nor Host Exit returns
/// before that destructor has finished.
#[test]
fn plt_002_r2_a_drop_during_a_policy_release_waits_for_the_destructor() -> anyhow::Result<()> {
    let bench = Bench::ready(WINDOW_FEATURE)?;
    let (session, stuck) = open_stuck(&bench, true)?;
    let core = Arc::clone(&bench.core);
    let revoke = thread::spawn(move || {
        core.set_consent(PermissionKind::WindowsSystemControl, false);
    });
    stuck.began.recv_timeout(WAIT)?;
    let (dropped, owner_done) = mpsc::channel();
    let finished = Arc::clone(&stuck.finished);
    let owner = thread::spawn(move || {
        drop(session);
        let _ = dropped.send(finished.load(Ordering::SeqCst));
    });
    let (exited, exit) = exit_in_background(&bench, &stuck.finished);
    let wait = Duration::from_millis(100);
    ensure!(
        owner_done.recv_timeout(wait).is_err(),
        "the drop returned while the destructor ran"
    );
    ensure!(
        exited.recv_timeout(wait).is_err(),
        "host exit returned while the destructor ran"
    );
    stuck.go.send(())?;
    ensure!(owner_done.recv_timeout(WAIT)?, "the drop returned first");
    let (left, finished_first) = exited.recv_timeout(WAIT)?;
    ensure!(revoke.join().is_ok() && owner.join().is_ok() && exit.join().is_ok());
    ensure!(finished_first && left.is_empty());
    Ok(())
}

/// A window-control resource whose release unwinds, which the adapter contract forbids.
struct Unwinding;

impl Adapter for Unwinding {
    const CAPABILITY: Capability = Capability::WindowControl;

    fn release(&mut self) -> Completion {
        std::panic::resume_unwind(Box::new("the release unwound"))
    }
}

/// O-18 / D-071: a release that unwound has lost its resource, so nothing can try again.
/// The core hears `Failed`, never `Confirmed`: the feature stays listed, later ticks ask
/// nothing, and shutdown is incomplete.
#[test]
fn plt_002_o18_a_release_that_unwound_is_failed_not_confirmed() -> anyhow::Result<()> {
    let bench = Bench::ready(WINDOW_FEATURE)?;
    let session = open(&bench.core, &bench.token(WINDOW_FEATURE)?, || Ok(Unwinding))?;
    let core = Arc::clone(&bench.core);
    let owner = thread::spawn(move || session.close(&core));
    ensure!(owner.join().is_err(), "the release did not unwind");
    ensure!(
        bench.core.unsettled().is_empty(),
        "the core was not told yet"
    );

    ensure!(!bench.core.shutdown());
    ensure!(bench.core.unsettled() == [(WINDOW_FEATURE, Cleanup::Failed)]);
    bench.tick();
    ensure!(bench.core.unsettled() == [(WINDOW_FEATURE, Cleanup::Failed)]);
    ensure!(
        bench.core.shutdown_and_wait() == [(WINDOW_FEATURE, Cleanup::Failed)],
        "exit reported a failed cleanup as done"
    );
    Ok(())
}

mod confirmation;
