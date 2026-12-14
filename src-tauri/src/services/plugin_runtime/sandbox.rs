//! One running plugin, and the only door between it and the host (F-07).
//!
//! This module holds no handle to the application core, the registry, settings, storage or
//! the OS, and plugin code reaches the host through [`HostCalls`] alone. What a plugin can do
//! is therefore the closed [`HostRequest`] list, each entry gated by one [`Capability`].
//!
//! Lifecycle is the core lease (D-071 to D-077), not a second state machine. The lock here
//! only guards what the lease cannot see: the grants, the work in flight and the engine.
//!
//! Admission (D-077): every execution slice and every host call takes the state lock, asks
//! `StopSignal::admit()` under it, registers itself as in flight, and releases the lock
//! before any plugin or backend code runs. Work admitted before the stop is in flight; the
//! cleanup takes the same lock and does not release the engine while any is left.
//!
//! Cleanup never waits without bound for plugin code. It cancels, revokes every grant, waits
//! at most `Limits::stop_wait` for work in flight, and otherwise reports `Cleanup::Pending`
//! with the engine still tracked, so the core asks again (D-071, D-076).
//!
//! A release is different (F-07 R1, D-088): once nothing is in flight, the thread that wins
//! `Phase::Releasing` runs the destructors, and every other ender waits for them to return
//! before it reports. The core counts a cancel callback as a cleanup step while it runs, so
//! Host Exit cannot return while a release started by the owner or by a slice is under way.
//! The destructors bound that wait; a release reached again from its own thread reports
//! `Pending` instead of waiting for itself.

use std::collections::BTreeSet;
use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, ThreadId};
use std::time::Duration;

use super::manifest::Capability;
use crate::policy::leases::{Cleanup, StopSignal};

/// Host-chosen bounds of one plugin instance. A manifest cannot change them. There are no
/// production values yet: they need an engine to be measured against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Most memory the engine may hold, in bytes.
    pub memory_bytes: usize,
    /// Instruction units one slice may spend.
    pub fuel: u64,
    /// Longest one slice may run, on the core clock.
    pub slice: Duration,
    /// Longest one cleanup attempt waits for work in flight before it reports `Pending`.
    pub stop_wait: Duration,
}

/// Why the host told the engine to stop executing. Sticky for the rest of the slice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Halt {
    /// The instance is being stopped.
    Cancelled,
    /// The slice spent its fuel or ran past its deadline.
    Timeout,
    /// The engine asked for more memory than its limit.
    Memory,
}

/// Why an instance stopped. The first cause stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    /// Policy stopped the lease: Safe Mode, a consent revoke, the feature switched off, or
    /// shutdown.
    Policy,
    /// The owner closed or dropped the instance.
    Closed,
    /// A slice exceeded its time limit.
    Timeout,
    /// The engine exceeded its memory limit.
    Memory,
    /// The engine reported an error or unwound.
    Crashed,
}

/// Where an instance is in its life.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Accepting slices and host calls.
    Running,
    /// Stopped: nothing new is admitted, every grant is gone, the engine is not released yet.
    Stopping,
    /// The engine is being released right now, by this thread: its destructors are running.
    Releasing(ThreadId),
    /// Never started, or released, with how that release ended.
    Done(Cleanup),
}

/// One thing a plugin asks of the host. Closed: an operation that is not listed here does
/// not exist for a plugin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostRequest<'a> {
    /// Read one of the plugin's own stored values.
    StorageGet {
        /// Name of the value.
        key: &'a str,
    },
    /// Write one of the plugin's own stored values.
    StoragePut {
        /// Name of the value.
        key: &'a str,
        /// Its new content.
        value: &'a [u8],
    },
    /// Fetch a resource from the network.
    Fetch {
        /// Where from.
        url: &'a str,
    },
}

impl HostRequest<'_> {
    /// The one capability that covers this request. Exhaustive on purpose: a new request
    /// cannot compile without naming its capability.
    pub const fn capability(&self) -> Capability {
        match self {
            Self::StorageGet { .. } => Capability::StorageRead,
            Self::StoragePut { .. } => Capability::StorageWrite,
            Self::Fetch { .. } => Capability::Network,
        }
    }
}

/// Why a host call did not return a reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostError {
    /// The host told the engine to stop; the engine must return now.
    Halted(Halt),
    /// The capability is not granted right now. The plugin may go on without it.
    NotGranted(Capability),
    /// The backend failed.
    Backend(String),
}

/// Serves the requests the broker let through. Host code, owned by the instance and dropped
/// with it. One-shot: a reply never carries a handle that outlives the call, so a revoke
/// leaves nothing behind.
pub trait Backend: Send + fmt::Debug {
    /// Serves one granted request.
    ///
    /// # Errors
    /// Returns a message that is safe to hand back to the plugin.
    fn serve(&mut self, request: HostRequest<'_>) -> Result<Vec<u8>, String>;
}

/// A script engine binding. Host code that executes untrusted plugin code.
///
/// Contract: the binding reports executed instructions through [`HostCalls::tick`] and every
/// allocation through [`HostCalls::grow`], stops as soon as either returns an error, and
/// gives plugin code no other way out than [`HostCalls::call`]. Its destructor, like the
/// backend's, returns in bounded time and runs no plugin code: Host Exit waits for it.
pub trait Engine: Send + fmt::Debug {
    /// Runs one entry point until it returns or the host says stop.
    ///
    /// # Errors
    /// Returns the engine's own failure; the instance then ends as crashed.
    fn run(&mut self, entry: &str, host: &mut HostCalls<'_>) -> Result<(), String>;
}

/// The engine of an instance with the backend that serves it.
#[derive(Debug)]
pub struct Sandbox {
    /// Executes the plugin.
    pub engine: Box<dyn Engine>,
    /// Serves its granted requests.
    pub backend: Box<dyn Backend>,
}

/// A point-in-time view of an instance, for indicators and reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    /// Where the instance is in its life.
    pub phase: Phase,
    /// Why it stopped, once it has.
    pub exit: Option<Exit>,
    /// The capabilities that are in force right now.
    pub grants: Vec<Capability>,
    /// Slices and host calls admitted and not yet finished.
    pub in_flight: usize,
    /// Host calls refused for a missing grant.
    pub refused: u64,
    /// Memory the engine has reported as held, in bytes.
    pub memory_bytes: usize,
}

/// How one slice ended when it did not simply return.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Ended {
    /// Not admitted, or cancelled by a stop that is under way elsewhere.
    Stopped,
    /// Another slice holds the engine.
    Busy,
    /// The slice ended the instance, and this is how its cleanup went.
    Exit(Exit, Cleanup),
}

#[derive(Debug)]
struct State {
    phase: Phase,
    /// `None` before startup, while a slice runs it, and once it is released.
    sandbox: Option<Sandbox>,
    grants: BTreeSet<Capability>,
    in_flight: usize,
    exit: Option<Exit>,
    refused: u64,
}

/// What the instance, its slices and the lease's cancel callback share.
#[derive(Debug)]
pub(super) struct Shared {
    state: Mutex<State>,
    /// Signalled when work in flight leaves and when a release ends.
    idle: Condvar,
    /// Raised when a stop begins, so a running slice halts at its next report.
    cancelled: AtomicBool,
    memory: AtomicUsize,
    limits: Limits,
    /// Enders waiting for another thread's release; lets tests see a waiter without timing.
    #[cfg(test)]
    pub(super) waiters: AtomicUsize,
}

/// One admitted piece of work. Leaves on every exit path, unwinding included.
struct InFlight<'a> {
    shared: &'a Shared,
    /// The engine a slice took out; goes back before the slice counts as gone.
    sandbox: Option<Sandbox>,
}

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        let mut state = self.shared.state();
        if let Some(sandbox) = self.sandbox.take() {
            state.sandbox = Some(sandbox);
        }
        state.in_flight = state.in_flight.saturating_sub(1);
        drop(state);
        self.shared.idle.notify_all();
    }
}

impl Shared {
    /// An instance that has not started: nothing to release.
    pub(super) fn new(limits: Limits) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(State {
                phase: Phase::Done(Cleanup::Confirmed),
                sandbox: None,
                grants: BTreeSet::new(),
                in_flight: 0,
                exit: None,
                refused: 0,
            }),
            idle: Condvar::new(),
            cancelled: AtomicBool::new(false),
            memory: AtomicUsize::new(0),
            limits,
            #[cfg(test)]
            waiters: AtomicUsize::new(0),
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        // Every transition leaves a whole state behind, so a poisoned lock is usable.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Startup finished: the instance runs, with no grant.
    pub(super) fn load(&self, sandbox: Sandbox) {
        let mut state = self.state();
        state.sandbox = Some(sandbox);
        state.phase = Phase::Running;
    }

    /// Stops admission for good: nothing new starts, every grant is gone, and a running
    /// slice halts at its next report. Returns the lock it did that under.
    fn begin(&self, cause: Exit) -> MutexGuard<'_, State> {
        let mut state = self.state();
        if state.phase == Phase::Running {
            state.phase = Phase::Stopping;
            state.exit = Some(cause);
            state.grants.clear();
            self.cancelled.store(true, Ordering::Release);
        }
        state
    }

    /// Grants one capability to the running instance; `false` once it has stopped. The
    /// admission is the same as for work: under the lock, so no grant lands after a stop.
    pub(super) fn grant(&self, stop: &StopSignal, capability: Capability) -> bool {
        let mut state = self.state();
        let admitted = stop.admit() && state.phase == Phase::Running;
        if admitted {
            state.grants.insert(capability);
        }
        admitted
    }

    /// Withdraws one capability; `true` when it was in force. Always allowed. A call already
    /// in flight finishes; the next one is refused.
    pub(super) fn revoke(&self, capability: Capability) -> bool {
        self.state().grants.remove(&capability)
    }

    pub(super) fn status(&self) -> Status {
        let state = self.state();
        Status {
            phase: state.phase,
            exit: state.exit,
            grants: state.grants.iter().copied().collect(),
            in_flight: state.in_flight,
            refused: state.refused,
            memory_bytes: self.memory.load(Ordering::Relaxed),
        }
    }

    /// Runs one execution slice with a fresh budget. `now` is the core clock.
    ///
    /// The meter's verdict stands over whatever the engine returns: an engine that swallows
    /// a halt and returns `Ok` has still ended its instance, and so has one that returns at
    /// or past its deadline without another report.
    pub(super) fn run(
        &self,
        stop: &StopSignal,
        now: &dyn Fn() -> Duration,
        entry: &str,
    ) -> Result<(), Ended> {
        let mut slice = {
            let mut state = self.state();
            if !stop.admit() || state.phase != Phase::Running {
                return Err(Ended::Stopped);
            }
            let Some(sandbox) = state.sandbox.take() else {
                return Err(Ended::Busy);
            };
            state.in_flight = state.in_flight.saturating_add(1);
            drop(state);
            InFlight {
                shared: self,
                sandbox: Some(sandbox),
            }
        };
        // The lock is released: plugin code never runs under it.
        let Some(Sandbox { engine, backend }) = slice.sandbox.as_mut() else {
            return Err(Ended::Stopped);
        };
        let mut host = HostCalls {
            shared: self,
            stop,
            backend: backend.as_mut(),
            now,
            fuel: self.limits.fuel,
            deadline: now().saturating_add(self.limits.slice),
            halt: None,
        };
        let returned = catch_unwind(AssertUnwindSafe(|| engine.run(entry, &mut host)));
        // Time passes after the last report too: the deadline is read once more before a
        // return counts as success. A halt already set stands (D-089).
        let halt = host.overrun().err();
        let exit = match (halt, returned) {
            (Some(Halt::Cancelled), _) => {
                drop(slice);
                return Err(Ended::Stopped);
            }
            (Some(Halt::Timeout), _) => Exit::Timeout,
            (Some(Halt::Memory), _) => Exit::Memory,
            (None, Ok(Ok(()))) => {
                drop(slice);
                return Ok(());
            }
            (None, Ok(Err(_)) | Err(_)) => Exit::Crashed,
        };
        // Admission closes before the engine goes back, so no slice follows on it.
        drop(self.begin(exit));
        drop(slice);
        Err(Ended::Exit(exit, self.finish(exit)))
    }

    /// Ends the instance, whoever asks, and reports how far that got in the core's terms.
    /// Used by the lease's cancel callback, by the owner, and by a slice that ended its
    /// instance. Safe to call again: it tries again what is left.
    ///
    /// Work in flight may be plugin code that never returns, so it gets `stop_wait` at most.
    /// A release under way on another thread is finalization: nothing is in flight any more
    /// and only destructors run, so its end is awaited, and the caller (the cancel callback,
    /// which the core counts while it runs) reports what that release reported (D-088).
    ///
    /// `Pending`: work is still in flight after the bounded wait, or this thread is the one
    /// releasing (a destructor called back into the core). The engine stays tracked.
    /// `Failed`: the release itself unwound.
    pub(super) fn finish(&self, cause: Exit) -> Cleanup {
        let me = thread::current().id();
        let (mut state, _) = self
            .idle
            .wait_timeout_while(self.begin(cause), self.limits.stop_wait, |state| {
                state.in_flight != 0
            })
            .unwrap_or_else(PoisonError::into_inner);
        loop {
            match state.phase {
                Phase::Done(outcome) => return outcome,
                // Waiting here would never end, and the release is not confirmed yet.
                Phase::Releasing(releaser) if releaser == me => return Cleanup::Pending,
                Phase::Releasing(_) => {
                    #[cfg(test)]
                    self.waiters.fetch_add(1, Ordering::SeqCst);
                    state = self
                        .idle
                        .wait(state)
                        .unwrap_or_else(PoisonError::into_inner);
                    #[cfg(test)]
                    self.waiters.fetch_sub(1, Ordering::SeqCst);
                }
                Phase::Running | Phase::Stopping if state.in_flight != 0 => {
                    return Cleanup::Pending;
                }
                Phase::Running | Phase::Stopping => break,
            }
        }
        state.phase = Phase::Releasing(me);
        let sandbox = state.sandbox.take();
        drop(state);
        // Finalization: the engine and backend destructors run with no lock held, and the
        // release counts as ended only after they return (D-075).
        let outcome = if catch_unwind(AssertUnwindSafe(move || drop(sandbox))).is_ok() {
            self.memory.store(0, Ordering::Relaxed);
            Cleanup::Confirmed
        } else {
            Cleanup::Failed
        };
        self.state().phase = Phase::Done(outcome);
        self.idle.notify_all();
        outcome
    }
}

/// The host as one running slice sees it: the meter and the capability broker.
pub struct HostCalls<'a> {
    shared: &'a Shared,
    stop: &'a StopSignal,
    backend: &'a mut dyn Backend,
    now: &'a dyn Fn() -> Duration,
    fuel: u64,
    deadline: Duration,
    halt: Option<Halt>,
}

impl fmt::Debug for HostCalls<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("HostCalls")
            .field("fuel", &self.fuel)
            .field("halt", &self.halt)
            .finish_non_exhaustive()
    }
}

impl HostCalls<'_> {
    /// Cancellation and the deadline. Once a halt is set it is returned every time, so
    /// plugin code that catches the error cannot go on.
    fn check(&mut self) -> Result<(), Halt> {
        // An observation, not an admission: it only makes a running slice leave early.
        if self.halt.is_none()
            && (self.stop.is_set() || self.shared.cancelled.load(Ordering::Acquire))
        {
            self.halt = Some(Halt::Cancelled);
        }
        self.overrun()
    }

    /// The deadline alone, on the core clock the slice started on. A slice may use strictly
    /// less than its budget: reaching the deadline is already a timeout. Read at every report,
    /// after every host operation and when the engine returns, because time passes between
    /// reports too (D-089).
    fn overrun(&mut self) -> Result<(), Halt> {
        if self.halt.is_none() && (self.now)() >= self.deadline {
            self.halt = Some(Halt::Timeout);
        }
        self.halt.map_or(Ok(()), Err)
    }

    /// The engine reports `units` executed instructions.
    ///
    /// # Errors
    /// Returns why execution must stop now.
    pub fn tick(&mut self, units: u64) -> Result<(), Halt> {
        self.check()?;
        if let Some(left) = self.fuel.checked_sub(units) {
            self.fuel = left;
            Ok(())
        } else {
            self.halt = Some(Halt::Timeout);
            Err(Halt::Timeout)
        }
    }

    /// The engine asks to hold `bytes` more memory.
    ///
    /// # Errors
    /// Returns why the allocation is refused and execution must stop now.
    pub fn grow(&mut self, bytes: usize) -> Result<(), Halt> {
        self.check()?;
        let held = self.shared.memory.load(Ordering::Relaxed);
        if let Some(total) = held
            .checked_add(bytes)
            .filter(|&total| total <= self.shared.limits.memory_bytes)
        {
            self.shared.memory.store(total, Ordering::Relaxed);
            Ok(())
        } else {
            self.halt = Some(Halt::Memory);
            Err(Halt::Memory)
        }
    }

    /// The engine gave `bytes` back.
    pub fn shrink(&self, bytes: usize) {
        let held = self.shared.memory.load(Ordering::Relaxed);
        self.shared
            .memory
            .store(held.saturating_sub(bytes), Ordering::Relaxed);
    }

    /// One host operation on behalf of the plugin. Admitted on its own: the slice that makes
    /// the call carries no permission into it, and the grant is read at this moment.
    ///
    /// An operation that returns at or past the deadline ends the slice: its reply is not
    /// handed to the plugin. Whatever the backend already did stays done; the host cannot
    /// undo it.
    ///
    /// # Errors
    /// Returns [`HostError::Halted`] when the engine must stop, [`HostError::NotGranted`]
    /// when the capability is not in force, or the backend's failure.
    pub fn call(&mut self, request: HostRequest<'_>) -> Result<Vec<u8>, HostError> {
        self.check().map_err(HostError::Halted)?;
        let capability = request.capability();
        let shared = self.shared;
        let in_flight = {
            let mut state = shared.state();
            if !self.stop.admit() || state.phase != Phase::Running {
                drop(state);
                self.halt = Some(Halt::Cancelled);
                return Err(HostError::Halted(Halt::Cancelled));
            }
            if !state.grants.contains(&capability) {
                state.refused = state.refused.saturating_add(1);
                return Err(HostError::NotGranted(capability));
            }
            state.in_flight = state.in_flight.saturating_add(1);
            drop(state);
            InFlight {
                shared,
                sandbox: None,
            }
        };
        // The lock is released: the backend never runs under it.
        let reply = self.backend.serve(request).map_err(HostError::Backend);
        drop(in_flight);
        self.overrun().map_err(HostError::Halted)?;
        reply
    }
}
