//! Reserved, starting and running capabilities that policy can stop.
//!
//! A service that starts anything long-lived (a capture, a listener, a hook, a model session,
//! a job) registers a lease with a cancel callback that cancels the task and releases its
//! handles. Safe Mode, a consent revoke, switching the feature off and shutdown take the
//! matching leases out of the table, except in-flight startup which owns its deferred
//! cleanup. `AppCore` runs callbacks outside its lock and tracks completion.
//!
//! A callback that returns has not proven anything: it reports a [`Cleanup`]. Only
//! [`Cleanup::Confirmed`] ends a lease. Any other report keeps the lease listed as
//! [`Unsettled`], so its feature still counts as active (D-071).
//!
//! Fencing (D-074): a stopped lease keeps one record from the moment its stop begins. The
//! record carries a version that changes whenever its state changes. A callback is asked
//! with the version of that moment, and its answer applies only if the version still holds;
//! otherwise a newer report (the owner's) stands, and the answer is dropped.
//!
//! Two phases (D-077): a batch stop first raises the [`StopSignal`] of every lease it takes,
//! under the core lock and before any callback of the batch runs; only then do the callbacks
//! run, one after the other, outside the lock. The signal stops new calls; the callback still
//! does the cleanup.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// How long a cleanup must have stayed [`Cleanup::Pending`] before the next time it is
/// asked may give it up as [`Cleanup::Abandoned`] `[ASUMSI]`. A threshold that is checked
/// when the cleanup is asked, not a bound on how long a cleanup takes (D-072).
pub const ABANDON_AFTER: Duration = Duration::from_secs(30);

/// How the cleanup of a capability ended, as its cancel callback or its owner reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cleanup {
    /// Every resource is released and every change was read back as undone.
    Confirmed,
    /// The undo was issued but the resource has not been seen to stop. The core asks the
    /// callback again until it reports something else or [`ABANDON_AFTER`] has passed.
    Pending,
    /// The cleanup failed for good: the resource may still be active and nobody can try
    /// again. Terminal.
    Failed,
    /// A pending cleanup that was given up without learning how it ended: the deadline
    /// passed or the host is exiting. Terminal, and never the same as `Confirmed`.
    Abandoned,
}

/// Stops one running capability and reports how far that got. Never called while `AppCore`
/// holds its lock, never concurrently, and again only after it reported [`Cleanup::Pending`].
pub type Cancel = Box<dyn FnMut() -> Cleanup + Send>;

/// Handle a service keeps to end its own lease. Never reused, so a late report about an old
/// lease cannot reach a newer one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LeaseId(u64);

/// Raised once, for good, when policy begins to stop a lease (phase 1, D-077). Raising is one
/// atomic read-modify-write under the core lock: it never waits for a session, a callback or
/// the OS. The holder refuses new calls once it reads it raised; its cleanup still runs later.
///
/// Every access is a read-modify-write on this one flag, so the stop and every read of it are
/// totally ordered in the flag's own modification order, and a read ordered after the stop
/// returns `true` whatever else the reader synchronised with. Starts `false`; nothing ever
/// writes `false` back. The stop is `Release` and every read `Acquire`, so a reader that sees
/// it raised also sees the policy change made before it under the core lock.
#[derive(Debug, Clone, Default)]
pub struct StopSignal(Arc<AtomicBool>);

impl StopSignal {
    /// Status observation: whether policy has begun to stop the lease. Not an admission: a
    /// call that saw `false` here must still pass [`Self::admit`].
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "first callers are the slice 2-08 services")
    )]
    pub fn is_set(&self) -> bool {
        observe(&*self.0)
    }

    /// Authoritative admission of one call; `true` admits it. Call it only while holding the
    /// lock that the lease's cleanup takes before it releases the resource (the session lock):
    /// an admitted call then finishes before that cleanup starts, which undoes its change.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "first callers are the slice 2-08 services")
    )]
    pub fn admit(&self) -> bool {
        admit(&*self.0)
    }

    fn raise(&self) {
        raise(&*self.0);
    }
}

/// The atomic operations the stop protocol is written against: `AtomicBool` in production, a
/// model of the memory model in the protocol tests, which drive the same functions below.
trait Flag {
    fn fetch_or(&self, value: bool, order: Ordering) -> bool;
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "only the protocol model's control reads with a plain load"
        )
    )]
    fn load(&self, order: Ordering) -> bool;
}

impl Flag for AtomicBool {
    fn fetch_or(&self, value: bool, order: Ordering) -> bool {
        Self::fetch_or(self, value, order)
    }

    fn load(&self, order: Ordering) -> bool {
        Self::load(self, order)
    }
}

/// Phase 1: the stop. Monotonic: `fetch_or(true)` can only raise the flag.
fn raise<F: Flag>(flag: &F) {
    flag.fetch_or(true, Ordering::Release);
}

/// The admission read under the session lock: a read-modify-write that writes nothing new.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "first callers are the slice 2-08 services")
)]
fn admit<F: Flag>(flag: &F) -> bool {
    !flag.fetch_or(false, Ordering::Acquire)
}

/// A status read; the same operation as the admission, so it is ordered against the stop too.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "first callers are the slice 2-08 services")
)]
fn observe<F: Flag>(flag: &F) -> bool {
    flag.fetch_or(false, Ordering::Acquire)
}

/// One running capability of one feature.
pub struct Lease {
    id: LeaseId,
    feature_id: u16,
    cancel: Cancel,
    signal: StopSignal,
    pub(crate) starting: bool,
    pub(crate) running: bool,
    pub(crate) stopping: bool,
    /// Version of its stop record when policy took it out to stop it (D-074).
    ticket: u64,
}

impl Lease {
    pub(crate) const fn id(&self) -> LeaseId {
        self.id
    }
    /// The feature that holds the lease.
    pub const fn feature_id(&self) -> u16 {
        self.feature_id
    }

    /// Stops the capability and returns what its callback reported.
    pub fn cancel(mut self) -> (Cleanup, Self) {
        let outcome = (self.cancel)();
        (outcome, self)
    }

    /// The callback, for the caller to drop once the lease has ended.
    pub(crate) fn into_cancel(self) -> Cancel {
        self.cancel
    }
}

impl fmt::Debug for Lease {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Lease")
            .field("id", &self.id)
            .field("feature_id", &self.feature_id)
            .finish_non_exhaustive()
    }
}

/// A stopped capability whose cleanup is not confirmed. Its resource may still be active, so
/// its feature stays listed as active.
pub struct Unsettled {
    id: LeaseId,
    feature_id: u16,
    /// `Pending`, `Failed` or `Abandoned`; a confirmed cleanup is not listed.
    pub(crate) state: Cleanup,
    /// The cancel callback, asked again while the cleanup is pending. `None` while it is
    /// being asked, and for good once the state is terminal.
    pub(crate) retry: Option<Cancel>,
    /// Core time of the first unconfirmed report.
    pub(crate) since: Duration,
    /// Changes with every change of `state`, never otherwise (D-074).
    pub(crate) version: u64,
    /// The first stop of the lease is still running: the record only fences the owner's
    /// reports against that callback's answer, and is not listed yet.
    stopping: bool,
}

impl Unsettled {
    pub(crate) const fn id(&self) -> LeaseId {
        self.id
    }

    /// The feature whose capability is not confirmed stopped.
    pub const fn feature_id(&self) -> u16 {
        self.feature_id
    }

    /// Hands `callback` back to a listed record: kept while the cleanup is pending and
    /// nobody else holds the callback, spent otherwise.
    fn keep(&mut self, callback: Cancel) -> Settled {
        let spent = if self.state == Cleanup::Pending && self.retry.is_none() {
            self.retry = Some(callback);
            None
        } else {
            Some(callback)
        };
        Settled {
            confirmed: None,
            listed: true,
            spent,
        }
    }
}

/// What became of a stopped lease once an answer about it was applied.
pub struct Settled {
    /// The feature, when its cleanup is now confirmed and it is no longer listed.
    pub(crate) confirmed: Option<u16>,
    /// Whether the lease is listed as unsettled afterwards.
    pub(crate) listed: bool,
    /// A callback that will not be asked again. The caller drops it outside the core lock,
    /// and counts that drop as part of the cleanup (D-075).
    pub(crate) spent: Option<Cancel>,
}

impl Settled {
    const fn unchanged() -> Self {
        Self {
            confirmed: None,
            listed: false,
            spent: None,
        }
    }

    fn spent(callback: Cancel) -> Self {
        Self {
            spent: Some(callback),
            ..Self::unchanged()
        }
    }
}

impl fmt::Debug for Settled {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Settled")
            .field("confirmed", &self.confirmed)
            .field("listed", &self.listed)
            .field("spent", &self.spent.is_some())
            .finish()
    }
}

impl fmt::Debug for Unsettled {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Unsettled")
            .field("id", &self.id)
            .field("feature_id", &self.feature_id)
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

/// Every running capability, in start order, and every stopped one that is not confirmed.
#[derive(Debug, Default)]
pub struct LeaseTable {
    next_id: u64,
    /// Last version handed out; versions are unique across the table.
    next_version: u64,
    leases: Vec<Lease>,
    unsettled: Vec<Unsettled>,
}

impl LeaseTable {
    /// Reserves a slot; the resource has not started yet. Returns the lease's stop signal
    /// with its id.
    pub fn insert(&mut self, feature_id: u16, cancel: Cancel) -> (LeaseId, StopSignal) {
        self.next_id = self.next_id.saturating_add(1);
        let id = LeaseId(self.next_id);
        let signal = StopSignal::default();
        self.leases.push(Lease {
            id,
            feature_id,
            cancel,
            signal: signal.clone(), // the table's handle; the other goes to the holder
            starting: false,
            running: false,
            stopping: false,
            ticket: 0,
        });
        (id, signal)
    }

    const fn version(&mut self) -> u64 {
        self.next_version = self.next_version.saturating_add(1);
        self.next_version
    }

    fn position(&self, id: LeaseId) -> Option<usize> {
        self.unsettled.iter().position(|entry| entry.id == id)
    }

    /// Takes one lease out; `None` when policy already took it.
    pub fn remove(&mut self, id: LeaseId) -> Option<Lease> {
        let index = self.leases.iter().position(|lease| lease.id == id)?;
        Some(self.leases.remove(index))
    }

    /// Cancels reservations/running leases now; startup owns cleanup until its callback exits.
    /// The returned feature ids count newly requested cleanups, including deferred startup.
    /// Each lease taken out gets its stop record, so the owner's reports during the stop are
    /// fenced against the callback's answer (D-074). Phase 1 (D-077): every matching lease,
    /// deferred startup included, has its signal raised here, under the core lock, before the
    /// caller runs the first callback of the batch.
    pub fn stop_where(
        &mut self,
        mut matches: impl FnMut(&Lease) -> bool,
    ) -> (Vec<Lease>, Vec<u16>) {
        let mut taken = Vec::new();
        let mut features = Vec::new();
        let mut kept = Vec::new();
        for mut lease in std::mem::take(&mut self.leases) {
            if !lease.stopping && matches(&lease) {
                lease.stopping = true;
                lease.signal.raise();
                features.push(lease.feature_id);
            }
            if lease.stopping && !lease.starting {
                lease.ticket = self.version();
                self.unsettled.push(Unsettled {
                    id: lease.id,
                    feature_id: lease.feature_id,
                    state: Cleanup::Pending,
                    retry: None,
                    since: Duration::ZERO,
                    version: lease.ticket,
                    stopping: true,
                });
                taken.push(lease);
            } else {
                kept.push(lease);
            }
        }
        self.leases = kept;
        (taken, features)
    }

    pub(crate) fn get_mut(&mut self, id: LeaseId) -> Option<&mut Lease> {
        self.leases.iter_mut().find(|lease| lease.id == id)
    }

    /// Feature ids of the capabilities that count as active, one entry per lease: the running
    /// ones, then the stopped ones whose cleanup is not confirmed.
    pub fn feature_ids(&self) -> impl Iterator<Item = u16> + use<'_> {
        self.leases
            .iter()
            .filter(|lease| lease.running && !lease.stopping)
            .map(|lease| lease.feature_id)
            .chain(self.unsettled().map(|entry| entry.feature_id))
    }

    /// The stopped capabilities whose cleanup is not confirmed. A stop whose first callback
    /// is still running is not among them yet.
    pub fn unsettled(&self) -> impl Iterator<Item = &Unsettled> {
        self.unsettled.iter().filter(|entry| !entry.stopping)
    }

    /// Lists a running lease its owner stopped with an unconfirmed `state`. Returns its
    /// callback when it will not be asked again.
    pub(crate) fn park(&mut self, lease: Lease, state: Cleanup, since: Duration) -> Option<Cancel> {
        let (retry, spent) = if state == Cleanup::Pending {
            (Some(lease.cancel), None)
        } else {
            (None, Some(lease.cancel))
        };
        let version = self.version();
        self.unsettled.push(Unsettled {
            id: lease.id,
            feature_id: lease.feature_id,
            state,
            retry,
            since,
            version,
            stopping: false,
        });
        spent
    }

    /// Moves a record to `state`. The version moves when the state does, and only then.
    fn restate(&mut self, index: usize, state: Cleanup) {
        let version = self.next_version.saturating_add(1);
        if let Some(entry) = self.unsettled.get_mut(index)
            && entry.state != state
        {
            self.next_version = version;
            entry.state = state;
            entry.version = version;
        }
    }

    /// Applies the answer of a lease's first stop callback. It stands only if nothing was
    /// reported about the lease while the callback ran; otherwise that newer report does, and
    /// the answer is dropped (D-074).
    pub(crate) fn end_stop(&mut self, lease: Lease, outcome: Cleanup, now: Duration) -> Settled {
        let Lease {
            id, cancel, ticket, ..
        } = lease;
        let Some(index) = self.position(id) else {
            // The owner confirmed the cleanup while the callback ran.
            return Settled::spent(cancel);
        };
        if self
            .unsettled
            .get(index)
            .is_some_and(|entry| entry.version == ticket)
        {
            if outcome == Cleanup::Confirmed {
                self.unsettled.remove(index);
                return Settled::spent(cancel);
            }
            self.restate(index, outcome);
        }
        let Some(entry) = self.unsettled.get_mut(index) else {
            return Settled::spent(cancel);
        };
        entry.stopping = false;
        entry.since = now;
        entry.keep(cancel)
    }

    /// Takes the callback of a listed pending cleanup out to ask it again, with the version
    /// its answer has to find and the time of the first unconfirmed report. `None` when the
    /// cleanup is not pending or its callback is already being asked.
    pub(crate) fn ask(&mut self, id: LeaseId) -> Option<(Cancel, u64, Duration)> {
        let entry = self
            .unsettled
            .iter_mut()
            .find(|entry| entry.id == id && !entry.stopping && entry.state == Cleanup::Pending)?;
        let retry = entry.retry.take()?;
        Some((retry, entry.version, entry.since))
    }

    /// Applies the answer to [`Self::ask`]. It stands only while the record is still at the
    /// version it was asked at: a newer report, such as the owner's `Failed`, is never
    /// overwritten or removed by an older answer (D-074). The callback goes back while the
    /// cleanup is still pending and is spent otherwise.
    pub(crate) fn answer(
        &mut self,
        id: LeaseId,
        ticket: u64,
        outcome: Cleanup,
        callback: Cancel,
    ) -> Settled {
        let Some(index) = self.position(id) else {
            // Settled meanwhile, by the owner's confirmation.
            return Settled::spent(callback);
        };
        if self
            .unsettled
            .get(index)
            .is_some_and(|entry| entry.version == ticket)
        {
            if outcome == Cleanup::Confirmed {
                let entry = self.unsettled.remove(index);
                return Settled {
                    confirmed: Some(entry.feature_id),
                    ..Settled::spent(callback)
                };
            }
            self.restate(index, outcome);
        }
        match self.unsettled.get_mut(index) {
            Some(entry) => entry.keep(callback),
            None => Settled::spent(callback),
        }
    }

    /// Applies the owner's report about a lease that is listed, or whose first stop is still
    /// running (D-071, D-072). `Confirmed` ends it; `Failed` and `Abandoned` make it terminal;
    /// `Pending` changes nothing and never revives a terminal state. A state change moves the
    /// version, so an answer still in flight no longer stands. A report about any other
    /// lease is late or repeated and changes nothing.
    pub(crate) fn report(&mut self, id: LeaseId, outcome: Cleanup) -> Settled {
        let Some(index) = self.position(id) else {
            return Settled::unchanged();
        };
        if outcome == Cleanup::Confirmed {
            let entry = self.unsettled.remove(index);
            // A stop still running has said inactive already; its callback is dropped by the
            // stop once it answers.
            return Settled {
                confirmed: (!entry.stopping).then_some(entry.feature_id),
                listed: false,
                spent: entry.retry,
            };
        }
        if outcome != Cleanup::Pending {
            self.restate(index, outcome);
        }
        let Some(entry) = self.unsettled.get_mut(index) else {
            return Settled::unchanged();
        };
        Settled {
            confirmed: None,
            listed: !entry.stopping,
            spent: if entry.state == Cleanup::Pending {
                None
            } else {
                entry.retry.take()
            },
        }
    }

    /// Host Exit: gives up every listed cleanup that is still pending and not being asked.
    /// Returns their callbacks.
    pub(crate) fn abandon_pending(&mut self) -> Vec<Cancel> {
        let mut spent = Vec::new();
        for index in 0..self.unsettled.len() {
            if let Some(entry) = self.unsettled.get_mut(index)
                && !entry.stopping
                && entry.state == Cleanup::Pending
                && let Some(retry) = entry.retry.take()
            {
                spent.push(retry);
                self.restate(index, Cleanup::Abandoned);
            }
        }
        spent
    }
}

#[cfg(test)]
mod tests;
