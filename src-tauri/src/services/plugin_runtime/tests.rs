//! PLUG-001 and SBX-001 to SBX-006: the plugin trust boundary on a real core.
//!
//! The core is the real `AppCore` on a manual clock (the F-06 bench), and every token comes
//! from `registry::authorize`. The engines are fixtures: benign Rust closures that stand in
//! for an engine binding and report to the meter the way a binding must. They are not Lua or
//! WebAssembly, so these tests prove the host side of the boundary and nothing about a real
//! interpreter. Threads are ordered with channels. The only timed waits are the bounded
//! `stop_wait` of the code under test and `WAIT`, the bound after which a broken run fails.

use std::collections::BTreeSet;
use std::fmt;
use std::panic::resume_unwind;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context as _, anyhow, ensure};
use serde_json::{Value, json};

use super::manifest::{Capability, EngineKind, MAX_MANIFEST_BYTES, Manifest, ManifestError};
use super::sandbox::{Backend, Engine, Exit, HostCalls, HostRequest, Limits, Phase, Sandbox};
use super::{
    Instance, NOT_PAUSED, OTHER_MODULE, Package, PluginError, UNDECLARED_PERMISSION, open,
    open_with,
};
use crate::app::{AppCore, after_consume};
use crate::domain::feature::{FeatureModule, PermissionKind, SafeModePolicy};
use crate::platform::windows::session::tests::Bench;
use crate::policy::action_confirmation::{ConfirmationError, ConfirmationId, Ticket};
use crate::policy::leases::{ABANDON_AFTER, Cleanup};
use crate::registry::{
    AuthorizedAction, DispatchError, DispatchFeatureRequest, PolicySnapshot, Registry, authorize,
};

const WAIT: Duration = Duration::from_secs(5);
/// Plugin and Lua Script Sandbox: plugin runtime service, `pause`, declares
/// `local_files_or_storage`.
const PLUGIN_FEATURE: u16 = 233;
/// Self-Update and Profile Export: another service, `pause`, declares
/// `local_files_or_storage`.
const OTHER_FEATURE: u16 = 234;
const STORAGE: PermissionKind = PermissionKind::LocalFilesOrStorage;
/// Small bounds, so a fixture exceeds them in a few steps.
const QUICK: Limits = Limits {
    memory_bytes: 1024 * 1024,
    fuel: 10_000,
    slice: Duration::from_millis(100),
    stop_wait: Duration::from_millis(20),
};
const MANIFEST: &str = r#"{"manifestVersion":1,"id":"dev.reva.fixture","name":"Fixture",
    "engine":"lua","capabilities":["storage_read","storage_write","network"]}"#;
const GET: HostRequest<'static> = HostRequest::StorageGet { key: "k" };
const PUT: HostRequest<'static> = HostRequest::StoragePut {
    key: "k",
    value: b"v",
};
const FETCH: HostRequest<'static> = HostRequest::Fetch {
    url: "https://example.invalid/",
};

type Body = Box<dyn FnMut(&mut HostCalls<'_>) -> Result<(), String> + Send>;
type Notes = Arc<Mutex<Vec<String>>>;
/// Announces that a call is in flight, then waits until the test lets it go.
type Hold = (mpsc::Sender<()>, mpsc::Receiver<()>);
/// One state change a test applies to the core.
type Change = fn(&Bench) -> anyhow::Result<()>;
/// An engine body that fails.
type Crash = fn(&mut HostCalls<'_>) -> Result<(), String>;
/// One change to the registry row of feature 233.
type Drift = fn(&mut Value);
/// What a fixture's destructor does after it counted itself.
type Hook = Box<dyn FnOnce() + Send>;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn count(counter: &AtomicUsize) -> usize {
    counter.load(Ordering::SeqCst)
}

fn wait_at((entered, resume): &Hold) {
    let _ = entered.send(());
    let _ = resume.recv_timeout(WAIT);
}

fn until(mut done: impl FnMut() -> bool) -> anyhow::Result<()> {
    let started = Instant::now();
    while !done() {
        ensure!(started.elapsed() < WAIT, "timed out");
        thread::yield_now();
    }
    Ok(())
}

/// A benign stand-in for an engine binding. Counts its drops.
struct Fixture {
    body: Body,
    drops: Arc<AtomicUsize>,
    on_drop: Option<Hook>,
}

impl fmt::Debug for Fixture {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Fixture")
    }
}

impl Engine for Fixture {
    fn run(&mut self, _entry: &str, host: &mut HostCalls<'_>) -> Result<(), String> {
        (self.body)(host)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.drops.fetch_add(1, Ordering::SeqCst);
        if let Some(hook) = self.on_drop.take() {
            hook();
        }
    }
}

/// An in-memory backend: records what it served, can hold a call in flight, and can take
/// time on the bench clock.
struct Store {
    served: Notes,
    hold: Option<Hold>,
    /// Every call moves this clock forward by this much before it returns.
    slow: Option<(Arc<Bench>, Duration)>,
}

impl fmt::Debug for Store {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Store")
    }
}

impl Backend for Store {
    fn serve(&mut self, request: HostRequest<'_>) -> Result<Vec<u8>, String> {
        lock(&self.served).push(format!("{request:?}"));
        if let Some(hold) = &self.hold {
            wait_at(hold);
        }
        if let Some((clock, takes)) = &self.slow {
            let _ = clock.advance(*takes);
        }
        Ok(b"value".to_vec())
    }
}

struct Setup {
    manifest: &'static str,
    limits: Limits,
    hold: Option<Hold>,
    slow: Option<(Arc<Bench>, Duration)>,
    on_drop: Option<Hook>,
}

impl Default for Setup {
    fn default() -> Self {
        Self {
            manifest: MANIFEST,
            limits: QUICK,
            hold: None,
            slow: None,
            on_drop: None,
        }
    }
}

struct Rig {
    instance: Instance,
    /// The token that opened the instance; still held after a stop closed its gates.
    token: AuthorizedAction,
    drops: Arc<AtomicUsize>,
    served: Notes,
}

/// Approves `package` with a ticket for its own preview, as the trusted host prompt would.
fn approve(
    bench: &Bench,
    package: &mut Package,
    token: &AuthorizedAction,
) -> anyhow::Result<Result<(), PluginError>> {
    let id = bench.confirm(token, package.approval_operation()?)?;
    Ok(package.approve(Ticket {
        core: &bench.core,
        action: token,
        id,
    }))
}

/// Grants `capability` with a fresh token and a ticket approved as the trusted prompt would.
fn grant(
    bench: &Bench,
    instance: &Instance,
    capability: Capability,
) -> anyhow::Result<Result<(), PluginError>> {
    bench.confirmed(
        PLUGIN_FEATURE,
        instance.grant_operation(capability),
        |ticket| instance.grant(ticket, capability),
    )
}

/// A ticket no core issued: for the gates that refuse before any ticket is consumed.
const fn unissued<'a>(core: &'a AppCore, action: &'a AuthorizedAction) -> Ticket<'a> {
    Ticket {
        core,
        action,
        id: ConfirmationId::never_issued(),
    }
}

/// A package that passes the launch gate, with the token that approved it.
fn trusted(bench: &Bench, manifest: &str) -> anyhow::Result<(Package, AuthorizedAction)> {
    let token = bench.token(PLUGIN_FEATURE)?;
    let mut package = Package::parse(manifest)?;
    package.verified = true; // only a test can: the build has no signature verifier
    approve(bench, &mut package, &token)??;
    Ok((package, token))
}

/// Starts an instance whose engine is `body`.
fn start(
    bench: &Bench,
    setup: Setup,
    body: impl FnMut(&mut HostCalls<'_>) -> Result<(), String> + Send + 'static,
) -> anyhow::Result<Rig> {
    let (package, token) = trusted(bench, setup.manifest)?;
    let drops = Arc::new(AtomicUsize::new(0));
    let served = Notes::default();
    let sandbox = Sandbox {
        engine: Box::new(Fixture {
            body: Box::new(body),
            drops: Arc::clone(&drops),
            on_drop: setup.on_drop,
        }),
        backend: Box::new(Store {
            served: Arc::clone(&served),
            hold: setup.hold,
            slow: setup.slow,
        }),
    };
    let instance = open_with(&bench.core, &token, &package, setup.limits, || Ok(sandbox))?;
    Ok(Rig {
        instance,
        token,
        drops,
        served,
    })
}

fn joined<T>(result: thread::Result<T>) -> anyhow::Result<T> {
    result.map_err(|_| anyhow!("a test thread panicked"))
}

#[test]
fn plug_001_nothing_runs_until_signature_permissions_and_confirmation_pass() -> anyhow::Result<()> {
    let bench = Bench::ready(PLUGIN_FEATURE)?;
    bench.enable(OTHER_FEATURE, true)?;
    let token = bench.token(PLUGIN_FEATURE)?;
    let other = bench.token(OTHER_FEATURE)?;
    let mut package = Package::parse(MANIFEST)?;
    let mut boots = 0;
    let mut attempt = |package: &Package, token: &AuthorizedAction| {
        open_with(&bench.core, token, package, QUICK, || {
            boots += 1;
            Err("startup reached".to_owned())
        })
        .err()
    };

    // Validation alone opens nothing: no signature, no confirmation.
    ensure!(attempt(&package, &token) == Some(PluginError::Unsigned));
    package.verified = true;
    ensure!(attempt(&package, &token) == Some(PluginError::Unapproved));
    // A valid token of another feature neither approves nor starts a plugin.
    let foreign = Some(PluginError::NotPermitted {
        feature_id: OTHER_FEATURE,
        reason: OTHER_MODULE,
    });
    ensure!(package.approve(unissued(&bench.core, &other)).err() == foreign);
    ensure!(attempt(&package, &other) == foreign);
    approve(&bench, &mut package, &token)??;
    ensure!(attempt(&package, &other) == foreign);

    // Only now startup is reached, exactly once; its failure leaves nothing behind.
    let started = attempt(&package, &token);
    ensure!(started == Some(PluginError::Startup("startup reached".to_owned())));
    ensure!(boots == 1);
    ensure!(bench.core.unsettled().is_empty());
    ensure!(bench.last_active(STORAGE) == Some(Vec::new()));
    Ok(())
}

#[test]
fn plug_001_a_closed_core_gate_stops_a_trusted_package_before_startup() -> anyhow::Result<()> {
    // A token that was valid when issued, then each core gate closes before the start.
    let closers: [(&str, Change); 3] = [
        ("disabled", |bench| bench.enable(PLUGIN_FEATURE, false)),
        ("safe mode", Bench::enter_safe_mode),
        ("consent", |bench| {
            ensure!(bench.core.set_consent(STORAGE, false));
            Ok(())
        }),
    ];
    for (name, close) in closers {
        let bench = Bench::ready(PLUGIN_FEATURE)?;
        let (package, token) = trusted(&bench, MANIFEST)?;
        close(&bench)?;
        let mut boots = 0;
        let refused = open_with(&bench.core, &token, &package, QUICK, || {
            boots += 1;
            Err(String::new())
        });
        ensure!(matches!(refused, Err(PluginError::Denied(_))), "{name}");
        ensure!(boots == 0, "{name}");
    }
    Ok(())
}

#[test]
fn plug_001_the_production_entry_starts_nothing_without_an_engine() -> anyhow::Result<()> {
    let bench = Bench::ready(PLUGIN_FEATURE)?;
    let untrusted = Package::parse(MANIFEST)?;
    let token = bench.token(PLUGIN_FEATURE)?;
    ensure!(open(&bench.core, &token, &untrusted).err() == Some(PluginError::Unsigned));

    for (engine, kind) in [("lua", EngineKind::Lua), ("wasm", EngineKind::Wasm)] {
        let manifest = json!({ "manifestVersion": 1, "id": "dev.reva.fixture",
            "name": "Fixture", "engine": engine, "capabilities": [] })
        .to_string();
        let (package, token) = trusted(&bench, &manifest)?;
        let refused = open(&bench.core, &token, &package).err();
        ensure!(refused == Some(PluginError::EngineUnavailable(kind)));
    }
    // No lease was taken: nothing is listed and the indicator never named the feature.
    ensure!(bench.core.unsettled().is_empty());
    ensure!(bench.last_active(STORAGE) == Some(Vec::new()));
    Ok(())
}

#[test]
fn sbx_001_a_malformed_manifest_is_refused_before_anything_else() -> anyhow::Result<()> {
    let manifest = |id: &str, name: &str, capabilities: &[&str]| {
        json!({ "manifestVersion": 1, "id": id, "name": name, "engine": "lua",
            "capabilities": capabilities })
        .to_string()
    };
    let good = Manifest::parse(&manifest("dev.reva-1_x", "Fixture", &["storage_read"]))?;
    ensure!(good.id() == "dev.reva-1_x" && good.name() == "Fixture");
    ensure!(good.engine() == EngineKind::Lua);
    ensure!(good.capabilities() == &BTreeSet::from([Capability::StorageRead]));

    let long = "a".repeat(65);
    let malformed = [
        "not json".to_owned(),
        r#"{"manifestVersion":1,"id":"a","name":"A","engine":"lua"}"#.to_owned(),
        r#"{"manifestVersion":1,"id":"a","name":"A","engine":"lua","capabilities":[],"x":1}"#
            .to_owned(),
        r#"{"manifestVersion":1,"id":"a","id":"b","name":"A","engine":"lua","capabilities":[]}"#
            .to_owned(),
        r#"{"manifestVersion":1,"id":"a","name":"A","engine":"native","capabilities":[]}"#
            .to_owned(),
        r#"{"manifestVersion":"1","id":"a","name":"A","engine":"lua","capabilities":[]}"#
            .to_owned(),
        r#"{"manifestVersion":1,"id":"a","name":"A","engine":"lua","capabilities":"network"}"#
            .to_owned(),
    ];
    for json in malformed {
        let refused = Manifest::parse(&json).err();
        ensure!(
            matches!(refused, Some(ManifestError::Malformed(_))),
            "{json}"
        );
    }
    let versioned = r#"{"manifestVersion":2,"id":"a","name":"A","engine":"lua","capabilities":[]}"#;
    ensure!(Manifest::parse(versioned).err() == Some(ManifestError::Version(2)));
    let oversized = format!(
        "{}{}",
        manifest("a", "A", &[]),
        " ".repeat(MAX_MANIFEST_BYTES)
    );
    ensure!(Manifest::parse(&oversized).err() == Some(ManifestError::TooLarge));

    for id in ["", "Upper", ".dot", "a b", "a/b", long.as_str()] {
        let refused = Manifest::parse(&manifest(id, "A", &[])).err();
        ensure!(refused == Some(ManifestError::Field("id")), "{id}");
    }
    for name in ["", "   ", "a\u{7}b", long.as_str()] {
        let refused = Manifest::parse(&manifest("a", name, &[])).err();
        ensure!(refused == Some(ManifestError::Field("name")), "{name:?}");
    }
    // Nothing outside the host's list can even be asked for.
    for unknown in [
        "filesystem",
        "os",
        "process",
        "secrets",
        "registry",
        "settings",
        "clipboard",
        "window",
    ] {
        let refused = Manifest::parse(&manifest("a", "A", &["storage_read", unknown])).err();
        let expected = ManifestError::UnknownCapability(unknown.to_owned());
        ensure!(refused == Some(expected), "{unknown}");
    }
    for unreadable in ["", "Storage_Read", "storage read", long.as_str()] {
        let refused = Manifest::parse(&manifest("a", "A", &[unreadable])).err();
        ensure!(
            refused == Some(ManifestError::Field("capabilities")),
            "{unreadable}"
        );
    }
    let twice = Manifest::parse(&manifest("a", "A", &["network", "network"])).err();
    ensure!(twice == Some(ManifestError::DuplicateCapability(Capability::Network)));

    // The package gate reports the same refusal and holds nothing.
    let refused = Package::parse(versioned).err();
    ensure!(refused == Some(PluginError::Manifest(ManifestError::Version(2))));
    Ok(())
}

#[test]
fn sbx_002_without_a_grant_no_host_call_reaches_the_backend() -> anyhow::Result<()> {
    let bench = Bench::ready(PLUGIN_FEATURE)?;
    bench.enable(OTHER_FEATURE, true)?;
    let replies = Notes::default();
    let log = Arc::clone(&replies);
    let rig = start(&bench, Setup::default(), move |host| {
        for request in [GET, PUT, FETCH] {
            lock(&log).push(format!("{:?}", host.call(request)));
        }
        Ok(())
    })?;
    let core = &bench.core;

    // Started with nothing: storage, network and everything else are closed.
    ensure!(rig.instance.status().grants.is_empty());
    rig.instance.run(core, "main")?;
    ensure!(
        *lock(&replies)
            == [
                "Err(NotGranted(StorageRead))",
                "Err(NotGranted(StorageWrite))",
                "Err(NotGranted(Network))"
            ]
    );
    ensure!(lock(&rig.served).is_empty());
    ensure!(rig.instance.status().refused == 3);

    // One grant opens one capability, not its neighbour.
    grant(&bench, &rig.instance, Capability::StorageRead)??;
    lock(&replies).clear();
    rig.instance.run(core, "main")?;
    ensure!(
        *lock(&replies)
            == [
                "Ok([118, 97, 108, 117, 101])",
                "Err(NotGranted(StorageWrite))",
                "Err(NotGranted(Network))"
            ]
    );
    ensure!(*lock(&rig.served) == [r#"StorageGet { key: "k" }"#]);
    ensure!(rig.instance.status().grants == [Capability::StorageRead]);

    // The feature's registry row is the ceiling: 233 does not declare `network`.
    let network = grant(&bench, &rig.instance, Capability::Network)?;
    ensure!(
        network
            == Err(PluginError::NotPermitted {
                feature_id: PLUGIN_FEATURE,
                reason: UNDECLARED_PERMISSION
            })
    );
    // Another feature's token grants nothing.
    let other = bench.token(OTHER_FEATURE)?;
    let foreign = rig
        .instance
        .grant(unissued(core, &other), Capability::StorageWrite);
    ensure!(
        foreign
            == Err(PluginError::NotPermitted {
                feature_id: OTHER_FEATURE,
                reason: OTHER_MODULE
            })
    );
    ensure!(rig.instance.status().grants == [Capability::StorageRead]);

    // The manifest is the ceiling too: what it does not ask for cannot be granted.
    let narrow = r#"{"manifestVersion":1,"id":"a","name":"A","engine":"lua",
        "capabilities":["storage_read"]}"#;
    let setup = Setup {
        manifest: narrow,
        ..Setup::default()
    };
    let modest = start(&bench, setup, |_| Ok(()))?;
    let unasked = grant(&bench, &modest.instance, Capability::StorageWrite)?;
    ensure!(unasked == Err(PluginError::NotRequested(Capability::StorageWrite)));
    ensure!(modest.instance.close(core) == Cleanup::Confirmed);
    ensure!(rig.instance.close(core) == Cleanup::Confirmed);
    Ok(())
}

#[test]
fn sbx_002_a_grant_is_revoked_while_the_plugin_runs() -> anyhow::Result<()> {
    let bench = Bench::ready(PLUGIN_FEATURE)?;
    let replies = Notes::default();
    let log = Arc::clone(&replies);
    let (entered, in_slice) = mpsc::channel();
    let (resume, resumed) = mpsc::channel();
    let hold: Hold = (entered, resumed);
    let rig = start(&bench, Setup::default(), move |host| {
        lock(&log).push(format!("{:?}", host.call(GET)));
        wait_at(&hold);
        lock(&log).push(format!("{:?}", host.call(GET)));
        Ok(())
    })?;
    grant(&bench, &rig.instance, Capability::StorageRead)??;

    thread::scope(|scope| {
        let slice = scope.spawn(|| rig.instance.run(&bench.core, "main"));
        in_slice.recv_timeout(WAIT)?;
        ensure!(rig.instance.status().in_flight == 1);
        ensure!(rig.instance.revoke(Capability::StorageRead));
        ensure!(!rig.instance.revoke(Capability::StorageRead));
        resume.send(())?;
        // The slice goes on without the capability; the instance is not ended.
        ensure!(joined(slice.join())? == Ok(()));
        Ok(())
    })?;
    ensure!(
        *lock(&replies)
            == [
                "Ok([118, 97, 108, 117, 101])",
                "Err(NotGranted(StorageRead))"
            ]
    );
    let status = rig.instance.status();
    ensure!(status.phase == Phase::Running && status.grants.is_empty());
    ensure!(status.refused == 1 && lock(&rig.served).len() == 1);
    ensure!(rig.instance.close(&bench.core) == Cleanup::Confirmed);
    Ok(())
}

/// What every ended instance must show: released once, measured, and gone from the core.
fn ended(bench: &Bench, rig: &Rig, exit: Exit) -> anyhow::Result<()> {
    let status = rig.instance.status();
    ensure!(
        status.phase == Phase::Done(Cleanup::Confirmed),
        "{status:?}"
    );
    ensure!(status.exit == Some(exit), "{status:?}");
    ensure!(status.grants.is_empty() && status.in_flight == 0 && status.memory_bytes == 0);
    ensure!(count(&rig.drops) == 1);
    ensure!(bench.core.unsettled().is_empty());
    ensure!(bench.last_active(STORAGE) == Some(Vec::new()));
    // Nothing new is admitted, and no capability comes back.
    ensure!(rig.instance.run(&bench.core, "main") == Err(PluginError::Stopped));
    // No ticket can be had any more; an ended instance refuses before looking for one.
    let grant = rig
        .instance
        .grant(unissued(&bench.core, &rig.token), Capability::StorageRead);
    ensure!(grant == Err(PluginError::Stopped));
    ensure!(count(&rig.drops) == 1);
    Ok(())
}

#[test]
fn sbx_003_a_slice_that_spends_its_fuel_is_ended_and_cleaned_up() -> anyhow::Result<()> {
    let bench = Bench::ready(PLUGIN_FEATURE)?;
    let notes = Notes::default();
    let log = Arc::clone(&notes);
    let rig = start(&bench, Setup::default(), move |host| {
        // Five times its fuel, ignoring every halt, as a script that catches errors would.
        let (mut ticks, mut halts) = (0, 0);
        for _ in 0..50 {
            match host.tick(1_000) {
                Ok(()) => ticks += 1,
                Err(_) => halts += 1,
            }
        }
        let after = (host.tick(0), host.grow(1), host.call(GET));
        lock(&log).push(format!("{ticks}/{halts} {after:?}"));
        Ok(()) // and then claims it finished
    })?;
    grant(&bench, &rig.instance, Capability::StorageRead)??;
    ensure!(bench.last_active(STORAGE) == Some(vec![PLUGIN_FEATURE]));

    let ran = rig.instance.run(&bench.core, "main");
    ensure!(ran == Err(PluginError::Ended(Exit::Timeout)));
    // Ten ticks of a thousand fit the fuel; once halted, nothing works any more.
    let halted = "10/40 (Err(Timeout), Err(Timeout), Err(Halted(Timeout)))";
    ensure!(*lock(&notes) == [halted]);
    ensure!(lock(&rig.served).is_empty());
    ended(&bench, &rig, Exit::Timeout)
}

#[test]
fn sbx_003_a_slice_past_its_deadline_is_ended() -> anyhow::Result<()> {
    let bench = Arc::new(Bench::ready(PLUGIN_FEATURE)?);
    let notes = Notes::default();
    let log = Arc::clone(&notes);
    let clock = Arc::clone(&bench);
    let rig = start(&bench, Setup::default(), move |host| {
        // Few instructions, but slow ones: the fuel is not spent, the clock is.
        let before = host.tick(1);
        let _ = clock.advance(QUICK.slice);
        lock(&log).push(format!("{before:?} {:?}", host.tick(1)));
        Ok(())
    })?;
    let ran = rig.instance.run(&bench.core, "main");
    ensure!(ran == Err(PluginError::Ended(Exit::Timeout)));
    ensure!(*lock(&notes) == ["Ok(()) Err(Timeout)"]);
    ended(&bench, &rig, Exit::Timeout)
}

/// Time taken of the 100 ms `QUICK` budget on the bench clock, which moves in 1 ms steps: the
/// last step before the deadline, the deadline itself, and the first step past it, with
/// whether the slice must end there (`>=`: reaching the deadline is a timeout, D-089).
const EDGES: [(u64, bool); 3] = [(99, false), (100, true), (101, true)];

/// Runs one slice and checks how it ended: `ends` when it reached its deadline.
fn edge(bench: &Bench, rig: Rig, ends: bool) -> anyhow::Result<()> {
    let ran = rig.instance.run(&bench.core, "main");
    if ends {
        ensure!(ran == Err(PluginError::Ended(Exit::Timeout)), "{ran:?}");
        return ended(bench, &rig, Exit::Timeout);
    }
    ensure!(ran == Ok(()), "{ran:?}");
    let status = rig.instance.status();
    ensure!(
        status.phase == Phase::Running && status.exit.is_none(),
        "{status:?}"
    );
    ensure!(rig.instance.close(&bench.core) == Cleanup::Confirmed);
    Ok(())
}

/// P2-2 (F-07 R1), the reviewer's `LATE_RETURN`: the engine reports once in time, runs on to
/// or past the deadline and returns `Ok` with no report after it. The return itself is read
/// against the deadline, so the slice ends, and the instance admits nothing after it.
#[test]
fn sbx_003_a_slice_that_returns_at_or_past_its_deadline_is_ended() -> anyhow::Result<()> {
    for (taken, ends) in EDGES {
        let bench = Arc::new(Bench::ready(PLUGIN_FEATURE)?);
        let clock = Arc::clone(&bench);
        let rig = start(&bench, Setup::default(), move |host| {
            host.tick(1).map_err(|halt| format!("{halt:?}"))?;
            let _ = clock.advance(Duration::from_millis(taken));
            Ok(())
        })?;
        edge(&bench, rig, ends).with_context(|| format!("{taken} ms"))?;
    }
    Ok(())
}

/// P2-2 (F-07 R1), the reviewer's `SLOW_HOST`: a granted read is admitted in time, the
/// backend returns at or past the deadline, and the engine returns at once. The reply is
/// withheld and the slice ends; the backend did serve the request, and that stays done.
#[test]
fn sbx_003_a_host_call_that_returns_at_or_past_the_deadline_ends_the_slice() -> anyhow::Result<()> {
    for (taken, ends) in EDGES {
        let bench = Arc::new(Bench::ready(PLUGIN_FEATURE)?);
        let replies = Notes::default();
        let log = Arc::clone(&replies);
        let setup = Setup {
            slow: Some((Arc::clone(&bench), Duration::from_millis(taken))),
            ..Setup::default()
        };
        let rig = start(&bench, setup, move |host| {
            lock(&log).push(format!("{:?}", host.call(GET)));
            Ok(())
        })?;
        grant(&bench, &rig.instance, Capability::StorageRead)??;
        let served = Arc::clone(&rig.served);
        edge(&bench, rig, ends).with_context(|| format!("{taken} ms"))?;
        let heard = if ends {
            "Err(Halted(Timeout))"
        } else {
            "Ok([118, 97, 108, 117, 101])"
        };
        ensure!(*lock(&replies) == [heard], "{taken} ms");
        ensure!(
            *lock(&served) == [r#"StorageGet { key: "k" }"#],
            "{taken} ms"
        );
    }
    Ok(())
}

#[test]
fn sbx_003_an_engine_that_outgrows_its_memory_is_ended() -> anyhow::Result<()> {
    let bench = Bench::ready(PLUGIN_FEATURE)?;
    let notes = Notes::default();
    let log = Arc::clone(&notes);
    let rig = start(&bench, Setup::default(), move |host| {
        // Memory given back can be taken again; the limit itself cannot be passed.
        let whole = host.grow(QUICK.memory_bytes);
        host.shrink(QUICK.memory_bytes / 2);
        let again = host.grow(QUICK.memory_bytes / 2);
        let over = (host.grow(1), host.tick(0), host.call(GET));
        lock(&log).push(format!("{whole:?} {again:?} {over:?}"));
        Ok(())
    })?;
    let ran = rig.instance.run(&bench.core, "main");
    ensure!(ran == Err(PluginError::Ended(Exit::Memory)));
    let halted = "Ok(()) Ok(()) (Err(Memory), Err(Memory), Err(Halted(Memory)))";
    ensure!(*lock(&notes) == [halted]);
    ended(&bench, &rig, Exit::Memory)
}

#[test]
fn sbx_003_a_policy_stop_cancels_a_slice_that_is_running() -> anyhow::Result<()> {
    let bench = Bench::ready(PLUGIN_FEATURE)?;
    let notes = Notes::default();
    let log = Arc::clone(&notes);
    let (entered, in_slice) = mpsc::channel();
    // The cleanup may wait as long as the test allows: the slice must leave by itself.
    let setup = Setup {
        limits: Limits {
            stop_wait: WAIT,
            ..QUICK
        },
        ..Setup::default()
    };
    let rig = start(&bench, setup, move |host| {
        let _ = entered.send(());
        let started = Instant::now();
        // Spends no fuel and no clock: only a cancellation ends this loop.
        while host.tick(0).is_ok() && started.elapsed() < WAIT {
            thread::yield_now();
        }
        lock(&log).push(format!("{:?} {:?}", host.tick(0), host.call(GET)));
        Ok(())
    })?;
    grant(&bench, &rig.instance, Capability::StorageRead)??;

    thread::scope(|scope| {
        let slice = scope.spawn(|| rig.instance.run(&bench.core, "main"));
        in_slice.recv_timeout(WAIT)?;
        // The revoke returns only after the cleanup, which needed the slice to be gone.
        ensure!(bench.core.set_consent(STORAGE, false));
        ensure!(joined(slice.join())? == Err(PluginError::Stopped));
        Ok(())
    })?;
    ensure!(*lock(&notes) == ["Err(Cancelled) Err(Halted(Cancelled))"]);
    ensure!(lock(&rig.served).is_empty());
    ended(&bench, &rig, Exit::Policy)
}

#[test]
fn sbx_004_every_policy_stop_ends_the_instance_and_takes_its_grants() -> anyhow::Result<()> {
    let stops: [(&str, Change); 4] = [
        ("safe mode", Bench::enter_safe_mode),
        ("consent revoke", |bench| {
            ensure!(bench.core.set_consent(STORAGE, false));
            Ok(())
        }),
        ("feature off", |bench| bench.enable(PLUGIN_FEATURE, false)),
        ("shutdown", |bench| {
            ensure!(bench.core.shutdown());
            Ok(())
        }),
    ];
    for (name, stop) in stops {
        let bench = Bench::ready(PLUGIN_FEATURE)?;
        let rig = start(&bench, Setup::default(), |_| Ok(()))?;
        grant(&bench, &rig.instance, Capability::StorageRead)??;
        rig.instance.run(&bench.core, "main")?;
        let running = rig.instance.status();
        ensure!(running.phase == Phase::Running && running.exit.is_none());
        ensure!(running.grants == [Capability::StorageRead]);
        ensure!(bench.last_active(STORAGE) == Some(vec![PLUGIN_FEATURE]));

        stop(&bench)?;
        ended(&bench, &rig, Exit::Policy).context(name)?;
    }
    Ok(())
}

#[test]
fn sbx_004_an_owner_close_ends_the_lease_and_a_drop_still_cleans_up() -> anyhow::Result<()> {
    let bench = Bench::ready(PLUGIN_FEATURE)?;
    let Rig {
        instance, drops, ..
    } = start(&bench, Setup::default(), |_| Ok(()))?;
    ensure!(instance.close(&bench.core) == Cleanup::Confirmed);
    ensure!(count(&drops) == 1);
    ensure!(bench.last_active(STORAGE) == Some(Vec::new()));

    let Rig {
        instance, drops, ..
    } = start(&bench, Setup::default(), |_| Ok(()))?;
    drop(instance);
    ensure!(count(&drops) == 1);
    // The core was not told, so the lease is still listed until policy reaps it (O-17).
    ensure!(bench.last_active(STORAGE) == Some(vec![PLUGIN_FEATURE]));
    ensure!(bench.core.shutdown());
    ensure!(count(&drops) == 1);
    Ok(())
}

/// D-077: phase 1 of a batch stop closes every instance of the batch at once. While the
/// first cleanup still waits for its slice, the second instance has not been cleaned up, and
/// already admits nothing. The test watches the signal itself before it checks the instance.
#[test]
fn sbx_004_a_batch_stop_admits_nothing_before_the_cleanup_gets_its_turn() -> anyhow::Result<()> {
    let bench = Bench::ready(PLUGIN_FEATURE)?;
    let (entered, in_slice) = mpsc::channel();
    let (resume, resumed) = mpsc::channel();
    let hold: Hold = (entered, resumed);
    let patient = Setup {
        limits: Limits {
            stop_wait: WAIT,
            ..QUICK
        },
        ..Setup::default()
    };
    let first = start(&bench, patient, move |_| {
        wait_at(&hold);
        Ok(())
    })?;
    let second = start(&bench, Setup::default(), |_| Ok(()))?;
    let core = &bench.core;
    grant(&bench, &second.instance, Capability::StorageRead)??;

    thread::scope(|scope| {
        let slice = scope.spawn(|| first.instance.run(core, "main"));
        in_slice.recv_timeout(WAIT)?;
        let stopper = scope.spawn(|| core.set_consent(STORAGE, false));
        until(|| second.instance.stop.is_set())?;

        ensure!(second.instance.run(core, "main") == Err(PluginError::Stopped));
        // The grant admission itself, which a confirmed grant reaches after its ticket.
        let shared = &second.instance.shared;
        ensure!(!shared.grant(&second.instance.stop, Capability::StorageWrite));
        // Its cleanup has not started: the first one is still waiting for its slice.
        ensure!(second.instance.status().phase == Phase::Running);
        ensure!(count(&second.drops) == 0 && count(&first.drops) == 0);
        ensure!(!stopper.is_finished());

        resume.send(())?;
        // The slice was admitted before the stop, so it finished its work.
        ensure!(joined(slice.join())? == Ok(()));
        ensure!(joined(stopper.join())?);
        Ok(())
    })?;
    ended(&bench, &first, Exit::Policy)?;
    ended(&bench, &second, Exit::Policy)
}

/// A host call admitted before the stop is in flight. The stop returns within its bound and
/// reports `Pending`; nothing is released or announced as stopped until the call has left.
#[test]
fn sbx_004_a_stop_is_pending_while_a_host_call_is_in_flight() -> anyhow::Result<()> {
    let bench = Bench::ready(PLUGIN_FEATURE)?;
    let replies = Notes::default();
    let log = Arc::clone(&replies);
    let (entered, in_call) = mpsc::channel();
    let (resume, resumed) = mpsc::channel();
    let setup = Setup {
        hold: Some((entered, resumed)),
        ..Setup::default()
    };
    let rig = start(&bench, setup, move |host| {
        let calls = (host.call(GET), host.call(GET));
        lock(&log).push(format!("{calls:?}"));
        Ok(())
    })?;
    let core = &bench.core;
    grant(&bench, &rig.instance, Capability::StorageRead)??;
    let pending = [(PLUGIN_FEATURE, Cleanup::Pending)];

    thread::scope(|scope| {
        let slice = scope.spawn(|| rig.instance.run(core, "main"));
        in_call.recv_timeout(WAIT)?;
        ensure!(rig.instance.status().in_flight == 2);

        ensure!(core.set_consent(STORAGE, false));
        ensure!(core.unsettled() == pending);
        let status = rig.instance.status();
        ensure!(status.phase == Phase::Stopping && status.exit == Some(Exit::Policy));
        ensure!(status.grants.is_empty() && status.in_flight == 2);
        // The engine is still tracked and the indicator still names the feature.
        ensure!(count(&rig.drops) == 0);
        ensure!(bench.last_active(STORAGE) == Some(vec![PLUGIN_FEATURE]));
        // Asking again while the call is still out changes nothing.
        bench.tick();
        ensure!(core.unsettled() == pending && count(&rig.drops) == 0);

        resume.send(())?;
        ensure!(joined(slice.join())? == Err(PluginError::Stopped));
        Ok(())
    })?;
    // The call in flight completed; the next one was refused and told the engine to stop.
    ensure!(*lock(&replies) == ["(Ok([118, 97, 108, 117, 101]), Err(Halted(Cancelled)))"]);
    ensure!(lock(&rig.served).len() == 1);
    ensure!(count(&rig.drops) == 0);

    // The retry worker asks again, and only now the release is confirmed and announced.
    bench.tick();
    ended(&bench, &rig, Exit::Policy)
}

/// An engine that never leaves cannot be killed in-process. The cleanup stays `Pending`,
/// the core gives it up as `Abandoned`, and nothing ever calls it released.
#[test]
fn sbx_004_an_engine_that_never_leaves_is_abandoned_not_confirmed() -> anyhow::Result<()> {
    let bench = Bench::ready(PLUGIN_FEATURE)?;
    let (entered, in_slice) = mpsc::channel();
    let (resume, resumed) = mpsc::channel();
    let hold: Hold = (entered, resumed);
    let rig = start(&bench, Setup::default(), move |_| {
        wait_at(&hold);
        Ok(())
    })?;
    let core = &bench.core;

    thread::scope(|scope| {
        let slice = scope.spawn(|| rig.instance.run(core, "main"));
        in_slice.recv_timeout(WAIT)?;
        bench.enable(PLUGIN_FEATURE, false)?;
        ensure!(core.unsettled() == [(PLUGIN_FEATURE, Cleanup::Pending)]);

        bench.advance(ABANDON_AFTER)?;
        bench.tick();
        ensure!(core.unsettled() == [(PLUGIN_FEATURE, Cleanup::Abandoned)]);
        bench.tick();
        ensure!(core.unsettled() == [(PLUGIN_FEATURE, Cleanup::Abandoned)]);
        let status = rig.instance.status();
        ensure!(status.phase == Phase::Stopping && status.in_flight == 1);
        ensure!(count(&rig.drops) == 0);

        resume.send(())?;
        // Back 30 s past its 100 ms deadline: a timeout (P2-2, D-089), whatever it returned.
        ensure!(joined(slice.join())? == Err(PluginError::Ended(Exit::Timeout)));
        Ok(())
    })?;
    // The late slice released the engine itself, and its confirmed report settled the
    // abandoned record (D-072). The first cause stands. Nobody asked the cleanup again; the
    // owner's close of a slice that comes back in time is
    // `sbx_004_host_exit_abandons_an_engine_that_never_leaves`.
    ended(&bench, &rig, Exit::Policy)
}

/// Host Exit with work stuck in plugin code: it cannot wait for it, so it returns with the
/// cleanup `Abandoned`, never `Confirmed`, and the engine still in use is not released.
#[test]
fn sbx_004_host_exit_abandons_an_engine_that_never_leaves() -> anyhow::Result<()> {
    let bench = Bench::ready(PLUGIN_FEATURE)?;
    let (entered, in_slice) = mpsc::channel();
    let (resume, resumed) = mpsc::channel();
    let hold: Hold = (entered, resumed);
    let rig = start(&bench, Setup::default(), move |_| {
        wait_at(&hold);
        Ok(())
    })?;
    let core = &bench.core;

    thread::scope(|scope| {
        let slice = scope.spawn(|| rig.instance.run(core, "main"));
        in_slice.recv_timeout(WAIT)?;
        ensure!(core.shutdown_and_wait() == [(PLUGIN_FEATURE, Cleanup::Abandoned)]);
        let status = rig.instance.status();
        ensure!(status.phase == Phase::Stopping && status.in_flight == 1);
        ensure!(count(&rig.drops) == 0);
        ensure!(bench.last_active(STORAGE) == Some(vec![PLUGIN_FEATURE]));
        resume.send(())?;
        ensure!(joined(slice.join())? == Ok(()));
        Ok(())
    })?;
    let Rig {
        instance, drops, ..
    } = rig;
    ensure!(instance.close(core) == Cleanup::Confirmed);
    ensure!(count(&drops) == 1 && core.unsettled().is_empty());
    Ok(())
}

/// P2-1 (F-07 R1), the reviewer's `OWNER_DROP`: an owner's close that is running the
/// destructors is finalization, not work stuck in plugin code. Host Exit's cancel callback
/// waits for it, so Host Exit returns only after the destructors, with the lease settled.
#[test]
fn sbx_004_host_exit_waits_for_the_destructors_of_an_owner_close() -> anyhow::Result<()> {
    let bench = Bench::ready(PLUGIN_FEATURE)?;
    let (entered, in_drop) = mpsc::channel();
    let (resume, resumed) = mpsc::channel();
    let hold: Hold = (entered, resumed);
    let returned = Arc::new(AtomicUsize::new(0));
    let after = Arc::clone(&returned);
    let setup = Setup {
        on_drop: Some(Box::new(move || {
            wait_at(&hold);
            after.fetch_add(1, Ordering::SeqCst);
        })),
        ..Setup::default()
    };
    let Rig {
        instance, drops, ..
    } = start(&bench, setup, |_| Ok(()))?;
    let shared = Arc::clone(&instance.shared);
    let core = &bench.core;

    thread::scope(|scope| {
        let close = scope.spawn(|| instance.close(core));
        in_drop.recv_timeout(WAIT)?;
        let exit = scope.spawn(|| (core.shutdown_and_wait(), count(&returned)));
        // The exit's cancel callback waits for this release instead of giving up on it.
        until(|| shared.waiters.load(Ordering::SeqCst) == 1)?;
        ensure!(!exit.is_finished() && count(&returned) == 0);
        ensure!(bench.last_active(STORAGE) == Some(vec![PLUGIN_FEATURE]));
        resume.send(())?;
        ensure!(joined(close.join())? == Cleanup::Confirmed);
        // Host Exit returned after the destructor did, and nothing is left unsettled.
        ensure!(joined(exit.join())? == (Vec::new(), 1));
        Ok(())
    })?;
    ensure!(count(&drops) == 1 && core.unsettled().is_empty());
    ensure!(bench.last_active(STORAGE) == Some(Vec::new()));
    Ok(())
}

/// A destructor that calls the core on its own thread reaches the cancel callback of the
/// release that runs it. That callback does not wait for itself: it reports `Pending`, and
/// the owner's report settles the lease once the destructor returned.
#[test]
fn sbx_004_a_destructor_that_calls_the_core_does_not_wait_for_itself() -> anyhow::Result<()> {
    let bench = Bench::ready(PLUGIN_FEATURE)?;
    let seen = Notes::default();
    let log = Arc::clone(&seen);
    let inner = Arc::clone(&bench.core);
    let setup = Setup {
        on_drop: Some(Box::new(move || {
            let revoked = inner.set_consent(STORAGE, false);
            lock(&log).push(format!("{revoked} {:?}", inner.unsettled()));
        })),
        ..Setup::default()
    };
    let Rig {
        instance, drops, ..
    } = start(&bench, setup, |_| Ok(()))?;
    // Detached: a release that waited for itself fails this test instead of hanging it.
    let (sent, closed) = mpsc::channel();
    let core = Arc::clone(&bench.core);
    let _detached = thread::spawn(move || sent.send(instance.close(&core)));
    ensure!(closed.recv_timeout(WAIT)? == Cleanup::Confirmed);
    ensure!(*lock(&seen) == ["true [(233, Pending)]"]);
    ensure!(count(&drops) == 1 && bench.core.unsettled().is_empty());
    ensure!(bench.last_active(STORAGE) == Some(Vec::new()));
    Ok(())
}

#[test]
fn sbx_004_a_release_that_unwinds_is_failed_not_confirmed() -> anyhow::Result<()> {
    let bench = Bench::ready(PLUGIN_FEATURE)?;
    let setup = Setup {
        on_drop: Some(Box::new(|| resume_unwind(Box::new("fixture destructor")))),
        ..Setup::default()
    };
    let Rig {
        instance, drops, ..
    } = start(&bench, setup, |_| Ok(()))?;
    let shared = Arc::clone(&instance.shared);
    // Approved while the gates were open: an approval needs the lifecycle gate too (D-097).
    let (package, token) = trusted(&bench, MANIFEST)?;

    ensure!(instance.close(&bench.core) == Cleanup::Failed);
    ensure!(shared.status().phase == Phase::Done(Cleanup::Failed));
    ensure!(count(&drops) == 1);
    let failed = [(PLUGIN_FEATURE, Cleanup::Failed)];
    ensure!(bench.core.unsettled() == failed);
    // Still listed as active, never asked again, and the feature starts nothing new.
    ensure!(bench.last_active(STORAGE) == Some(vec![PLUGIN_FEATURE]));
    bench.tick();
    ensure!(bench.core.unsettled() == failed && count(&drops) == 1);
    let again = open_with(&bench.core, &token, &package, QUICK, || Err(String::new()));
    let blocked = DispatchError::ServiceUnavailable {
        module: FeatureModule::PluginRuntimeService,
    };
    ensure!(again.err() == Some(PluginError::Denied(blocked.clone())));
    // Nor can a new approval be asked for.
    let fresh = bench.token(PLUGIN_FEATURE)?;
    let asked = bench
        .core
        .request_confirmation(&fresh, package.approval_operation()?);
    ensure!(asked.err() == Some(ConfirmationError::Denied(blocked)));
    Ok(())
}

#[test]
fn sbx_004_a_crash_ends_the_instance_with_a_measured_status() -> anyhow::Result<()> {
    let crashes: [(&str, Crash); 2] = [
        ("error", |_| Err("trap".to_owned())),
        ("unwind", |_| resume_unwind(Box::new("fixture crash"))),
    ];
    for (name, crash) in crashes {
        let bench = Bench::ready(PLUGIN_FEATURE)?;
        let rig = start(&bench, Setup::default(), crash)?;
        grant(&bench, &rig.instance, Capability::StorageRead)??;
        let ran = rig.instance.run(&bench.core, "main");
        ensure!(ran == Err(PluginError::Ended(Exit::Crashed)), "{name}");
        ended(&bench, &rig, Exit::Crashed).context(name)?;
    }
    Ok(())
}

#[test]
fn sbx_004_one_instance_runs_one_slice_at_a_time() -> anyhow::Result<()> {
    let bench = Bench::ready(PLUGIN_FEATURE)?;
    let (entered, in_slice) = mpsc::channel();
    let (resume, resumed) = mpsc::channel();
    let hold: Hold = (entered, resumed);
    let rig = start(&bench, Setup::default(), move |_| {
        wait_at(&hold);
        Ok(())
    })?;
    thread::scope(|scope| {
        let slice = scope.spawn(|| rig.instance.run(&bench.core, "main"));
        in_slice.recv_timeout(WAIT)?;
        ensure!(rig.instance.run(&bench.core, "main") == Err(PluginError::Busy));
        resume.send(())?;
        ensure!(joined(slice.join())? == Ok(()));
        Ok(())
    })?;
    ensure!(rig.instance.close(&bench.core) == Cleanup::Confirmed);
    Ok(())
}

#[test]
fn sbx_005_nothing_a_plugin_reaches_touches_the_registry_settings_or_secrets() -> anyhow::Result<()>
{
    // Static: the modules an engine sees name no core, registry, platform or OS API.
    let sources = [
        ("sandbox.rs", include_str!("sandbox.rs")),
        ("manifest.rs", include_str!("manifest.rs")),
    ];
    let forbidden = [
        "AppCore",
        "crate::app",
        "crate::registry",
        "crate::platform",
        "crate::events",
        "crate::services",
        "std::fs",
        "std::net",
        "std::process",
        "std::env",
        "unsafe",
    ];
    for (name, source) in sources {
        for needle in forbidden {
            ensure!(!source.contains(needle), "{name} names {needle}");
        }
    }

    // Dynamic: with every grantable capability in force, a slice that makes every request
    // leaves the settings, the consent and the feature status exactly as they were.
    let bench = Bench::ready(PLUGIN_FEATURE)?;
    let rig = start(&bench, Setup::default(), |host| {
        for request in [GET, PUT, FETCH] {
            let _ = host.call(request);
        }
        Ok(())
    })?;
    let core = &bench.core;
    for capability in [Capability::StorageRead, Capability::StorageWrite] {
        grant(&bench, &rig.instance, capability)??;
    }
    let before = (core.settings_snapshot(), core.feature_status());
    rig.instance.run(core, "main")?;
    ensure!(lock(&rig.served).len() == 2);
    ensure!((core.settings_snapshot(), core.feature_status()) == before);
    ensure!(rig.instance.close(core) == Cleanup::Confirmed);
    Ok(())
}

/// A core whose registry row 233 was changed by `edit`, with a token `authorize` issued for
/// that registry.
fn drifted(edit: Drift) -> anyhow::Result<(AppCore, AuthorizedAction)> {
    let status = include_str!("../../../../features/feature-status.v1.json");
    let mut document: Value = serde_json::from_str(include_str!(
        "../../../../features/feature-registry.v1.json"
    ))?;
    let row = document
        .pointer_mut("/features/232")
        .context("row of feature 233")?;
    ensure!(row.get("id") == Some(&json!(PLUGIN_FEATURE)));
    edit(row);
    let document = document.to_string();
    let registry = Registry::from_json(&document, status)?;
    let granted = registry
        .feature(PLUGIN_FEATURE)
        .context("feature 233")?
        .permissions
        .clone(); // owned copy for the policy snapshot
    let token = authorize(
        &registry,
        &BTreeSet::from([PLUGIN_FEATURE]),
        &PolicySnapshot {
            safe_mode_active: false,
            granted,
            epoch: 0,
        },
        DispatchFeatureRequest {
            feature_id: u32::from(PLUGIN_FEATURE),
            action: "open".to_owned(),
            payload: None,
            request_id: "f07".to_owned(),
        },
    )?;
    Ok((AppCore::new(Registry::from_json(&document, status)?), token))
}

#[test]
fn sbx_006_the_service_runs_only_under_the_registry_contract_of_feature_233() -> anyhow::Result<()>
{
    let registry = Registry::load_embedded()?;
    let owners: Vec<u16> = registry
        .features()
        .iter()
        .filter(|feature| feature.module == FeatureModule::PluginRuntimeService)
        .map(|feature| feature.id)
        .collect();
    ensure!(owners == [PLUGIN_FEATURE]);
    let row = registry.feature(PLUGIN_FEATURE).context("feature 233")?;
    ensure!(row.permissions == [STORAGE] && row.safe_mode_policy == SafeModePolicy::Pause);
    ensure!(!row.default_enabled && row.actions == ["open"]);

    // A registry that drifts from that contract closes the service, whatever the token says.
    let drifts: [(&str, Drift); 3] = [
        (NOT_PAUSED, |row| row["safeModePolicy"] = json!("hard_off")),
        (NOT_PAUSED, |row| {
            row["safeModePolicy"] = json!("allow_or_reduced");
        }),
        (UNDECLARED_PERMISSION, |row| row["permissions"] = json!([])),
    ];
    for (reason, edit) in drifts {
        let (core, token) = drifted(edit)?;
        let refused = Package::parse(MANIFEST)?
            .approve(unissued(&core, &token))
            .err();
        let expected = PluginError::NotPermitted {
            feature_id: PLUGIN_FEATURE,
            reason,
        };
        ensure!(refused == Some(expected), "{reason}");
    }
    // The contract itself passes the rule; only the missing ticket refuses (D-097).
    let (core, token) = drifted(|_| {})?;
    let refused = Package::parse(MANIFEST)?.approve(unissued(&core, &token));
    ensure!(refused == Err(PluginError::Unconfirmed(ConfirmationError::Unknown)));
    Ok(())
}

// --- O-12 / F08-02 tests 9 and 10, and stale tokens on approve and grant (D-093..D-097) ---

/// Test 9: the package changes after its preview: the ticket for the previewed package approves no
/// other package, not even one that differs only in its bytes, and it is spent on the try.
#[test]
fn o12_09_a_package_that_changed_after_the_preview_is_not_approved() -> anyhow::Result<()> {
    let bench = Bench::ready(PLUGIN_FEATURE)?;
    let token = bench.token(PLUGIN_FEATURE)?;
    let previewed = Package::parse(MANIFEST)?;
    let reformatted = format!("{MANIFEST} ");
    let other_id = MANIFEST.replace("dev.reva.fixture", "dev.reva.other");
    for changed in [reformatted.as_str(), other_id.as_str()] {
        let id = bench.confirm(&token, previewed.approval_operation()?)?;
        let mut swapped = Package::parse(changed)?;
        swapped.verified = true;
        let ticket = Ticket {
            core: &bench.core,
            action: &token,
            id,
        };
        let refused = swapped.approve(ticket);
        ensure!(refused == Err(PluginError::Unconfirmed(ConfirmationError::Mismatch)));
        ensure!(!swapped.approved);
        // Spent: the package it was previewed for cannot use it either.
        let mut original = previewed.clone();
        let replay = original.approve(ticket);
        ensure!(replay == Err(PluginError::Unconfirmed(ConfirmationError::Unknown)));
        let mut boots = 0;
        let started = open_with(&bench.core, &token, &swapped, QUICK, || {
            boots += 1;
            Err("startup reached".to_owned())
        });
        ensure!(started.err() == Some(PluginError::Unapproved) && boots == 0);
    }
    Ok(())
}

/// Test 10: a grant with a ticket for another capability, or for another instance, is refused and
/// grants nothing.
#[test]
fn o12_10_a_grant_with_a_ticket_for_another_capability_grants_nothing() -> anyhow::Result<()> {
    let bench = Bench::ready(PLUGIN_FEATURE)?;
    let rig = start(&bench, Setup::default(), |_| Ok(()))?;
    let other = start(&bench, Setup::default(), |_| Ok(()))?;
    let token = bench.token(PLUGIN_FEATURE)?;
    let mismatch = Err(PluginError::Unconfirmed(ConfirmationError::Mismatch));

    let read = bench.confirm(
        &token,
        rig.instance.grant_operation(Capability::StorageRead)?,
    )?;
    let ticket = |id| Ticket {
        core: &bench.core,
        action: &token,
        id,
    };
    ensure!(rig.instance.grant(ticket(read), Capability::StorageWrite) == mismatch);
    let elsewhere = bench.confirm(
        &token,
        other.instance.grant_operation(Capability::StorageRead)?,
    )?;
    ensure!(
        rig.instance
            .grant(ticket(elsewhere), Capability::StorageRead)
            == mismatch
    );
    ensure!(rig.instance.status().grants.is_empty() && other.instance.status().grants.is_empty());
    // Both tickets are spent.
    let spent = Err(PluginError::Unconfirmed(ConfirmationError::Unknown));
    ensure!(rig.instance.grant(ticket(read), Capability::StorageRead) == spent);
    ensure!(
        other
            .instance
            .grant(ticket(elsewhere), Capability::StorageRead)
            == spent
    );
    ensure!(rig.instance.close(&bench.core) == Cleanup::Confirmed);
    ensure!(other.instance.close(&bench.core) == Cleanup::Confirmed);
    Ok(())
}

/// A token or ticket issued before Safe Mode, a consent revoke, disabling 233, or a cleanup
/// that held the lifecycle gate approves and grants nothing, even after the policy is back.
#[test]
fn o12_stale_tokens_and_tickets_neither_approve_nor_grant() -> anyhow::Result<()> {
    let closers: [(&str, Change); 4] = [
        ("safe mode", |bench| {
            bench.enter_safe_mode()?;
            bench.leave_safe_mode()
        }),
        ("consent revoked", |bench| {
            bench.core.set_consent(STORAGE, false);
            bench.core.set_consent(STORAGE, true);
            Ok(())
        }),
        ("233 disabled", |bench| {
            bench.enable(PLUGIN_FEATURE, false)?;
            bench.enable(PLUGIN_FEATURE, true)
        }),
        ("cleanup", |bench| {
            let rig = start(bench, Setup::default(), |_| Ok(()))?;
            ensure!(rig.instance.close(&bench.core) == Cleanup::Confirmed);
            Ok(())
        }),
    ];
    for (name, close) in closers {
        let bench = Bench::ready(PLUGIN_FEATURE)?;
        let rig = start(&bench, Setup::default(), |_| Ok(()))?;
        let token = bench.token(PLUGIN_FEATURE)?;
        let mut package = Package::parse(MANIFEST)?;
        let approval = bench.confirm(&token, package.approval_operation()?)?;
        let grant = bench.confirm(
            &token,
            rig.instance.grant_operation(Capability::StorageRead)?,
        )?;
        close(&bench)?;
        let stale = Err(PluginError::Unconfirmed(ConfirmationError::StalePolicy));
        let ticket = |id| Ticket {
            core: &bench.core,
            action: &token,
            id,
        };
        ensure!(package.approve(ticket(approval)) == stale, "{name}");
        // The old token cannot even ask again.
        let again = bench
            .core
            .request_confirmation(&token, package.approval_operation()?);
        ensure!(
            again.err() == Some(ConfirmationError::StalePolicy),
            "{name}"
        );
        if !rig.instance.status().grants.is_empty()
            || rig
                .instance
                .grant(ticket(grant), Capability::StorageRead)
                .is_ok()
        {
            anyhow::bail!("{name}: a stale ticket granted a capability");
        }
        ensure!(
            !package.approved && rig.instance.status().grants.is_empty(),
            "{name}"
        );
    }
    Ok(())
}

// --- R1 T2-03: plugin grant and approval between consumption and admission ---

/// A cleanup of feature 233 that stays `Pending`: the lifecycle gate is closed.
fn leave_a_pending_cleanup(bench: &Bench) -> anyhow::Result<()> {
    let token = bench.token(PLUGIN_FEATURE)?;
    let lease = bench
        .core
        .acquire(&token, || Cleanup::Pending)?
        .start(|| Ok(()))?;
    bench.core.release(lease, Cleanup::Pending);
    ensure!(bench.core.unsettled() == [(PLUGIN_FEATURE, Cleanup::Pending)]);
    Ok(())
}

/// Hook body: announces the gap and waits for the test.
fn hold_the_gap(entered: mpsc::Sender<()>, resume: mpsc::Receiver<()>) {
    after_consume::install(move || {
        let _ = entered.send(());
        let _ = resume.recv_timeout(WAIT);
    });
}

#[test]
fn r1_t2_03_a_grant_across_an_epoch_change_or_a_pending_cleanup_is_refused() -> anyhow::Result<()> {
    let cases: [(&str, Change); 2] = [
        ("unrelated consent", |bench| {
            bench.core.set_consent(PermissionKind::Camera, true);
            Ok(())
        }),
        ("cleanup pending", leave_a_pending_cleanup),
    ];
    for (name, change) in cases {
        let bench = Bench::ready(PLUGIN_FEATURE)?;
        let rig = start(&bench, Setup::default(), |_| Ok(()))?;
        let token = bench.token(PLUGIN_FEATURE)?;
        let operation = rig.instance.grant_operation(Capability::StorageWrite)?;
        let id = bench.confirm(&token, operation)?;
        let (entered_tx, entered) = mpsc::channel();
        let (resume_tx, resume) = mpsc::channel::<()>();
        let (instance, core, action) = (&rig.instance, &bench.core, &token);
        let result = thread::scope(|scope| -> anyhow::Result<_> {
            let call = scope.spawn(move || {
                hold_the_gap(entered_tx, resume);
                instance.grant(Ticket { core, action, id }, Capability::StorageWrite)
            });
            entered.recv_timeout(WAIT)?;
            let changed = change(&bench);
            resume_tx.send(())?;
            changed?;
            call.join().map_err(|_| anyhow!("the grant panicked"))
        })?;
        ensure!(
            matches!(result, Err(PluginError::Unconfirmed(_))),
            "{name}: {result:?}"
        );
        ensure!(rig.instance.status().grants.is_empty(), "{name}");
        ensure!(
            bench.core.admitted() == 0 && lock(&rig.served).is_empty(),
            "{name}"
        );
    }
    Ok(())
}

#[test]
fn r1_t2_03_an_approval_across_an_epoch_change_is_refused() -> anyhow::Result<()> {
    let bench = Bench::ready(PLUGIN_FEATURE)?;
    let token = bench.token(PLUGIN_FEATURE)?;
    let mut package = Package::parse(MANIFEST)?;
    let id = bench.confirm(&token, package.approval_operation()?)?;
    let (entered_tx, entered) = mpsc::channel();
    let (resume_tx, resume) = mpsc::channel::<()>();
    let (core, action) = (&bench.core, &token);
    let result = thread::scope(|scope| -> anyhow::Result<_> {
        let package = &mut package;
        let call = scope.spawn(move || {
            hold_the_gap(entered_tx, resume);
            package.approve(Ticket { core, action, id })
        });
        entered.recv_timeout(WAIT)?;
        bench.core.set_consent(PermissionKind::Camera, true);
        resume_tx.send(())?;
        call.join().map_err(|_| anyhow!("the approval panicked"))
    })?;
    ensure!(result == Err(PluginError::Unconfirmed(ConfirmationError::StalePolicy)));
    ensure!(!package.approved && bench.core.admitted() == 0);
    Ok(())
}
