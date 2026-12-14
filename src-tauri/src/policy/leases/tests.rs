//! D-077, layer A: the stop protocol checked against the memory model, for a caller that
//! never synchronises with the core or the stopping thread except through its own stop signal
//! and its session lock: no `AppCore` call and no channel before the admission. This is not a
//! stress test. Every interleaving and every value a read may return is explored once, and the
//! code under test is the production `raise`, `admit` and `observe`.
//!
//! The model is the view-based operational semantics of release/acquire atomics:
//! - each write to a location is a message in that location's modification order;
//! - a thread reads a location only at or after its view of that location;
//! - a plain load may return any such message;
//! - a read-modify-write reads the newest message and puts its own right after it, so the
//!   read-modify-writes of one flag are totally ordered; its message carries on the release
//!   sequence of the message it read;
//! - a release write carries the writer's view, and an acquire read joins the view of the
//!   message it read;
//! - a mutex hands the view of its unlock to its next lock.
//!
//! `SeqCst` counts as acquire and release only, which is weaker; the protocol uses none. Each
//! signal is its own location with its own modification order.
//!
//! The program: a stopper changes the policy (a plain write), raises the signals of sessions
//! A and B (phase 1), then for A and then B takes the session lock, releases the resource and
//! unlocks (phase 2). One caller on A or on B: early refusal, session lock, admission, change,
//! unlock. Invariants, in every execution:
//! - an admission that runs after the stop of its own signal never admits;
//! - a caller that reads its signal raised also sees the policy change;
//! - no change survives the cleanup of its session.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::Ordering;

use anyhow::{Context as _, bail, ensure};

use super::{Flag, admit, observe, raise};

const POLICY: usize = 0;
const LOCATIONS: usize = 3;
const STOPPER: usize = 0;
const CALLER: usize = 1;
/// Stopper steps: policy change, raise A, raise B, lock A, release A, lock B, release B.
const STOPPER_DONE: usize = 7;
/// Caller steps: early refusal, lock, admission, change, unlock.
const CALLER_DONE: usize = 5;

type View = [usize; LOCATIONS];

/// The location of the stop signal of session 0 (A) or 1 (B).
const fn signal(session: usize) -> usize {
    1 + session
}

const fn name(session: usize) -> &'static str {
    if session == 0 { "A" } else { "B" }
}

const fn who(thread: usize) -> &'static str {
    if thread == STOPPER {
        "stopper"
    } else {
        "caller"
    }
}

const fn acquires(order: Ordering) -> bool {
    matches!(
        order,
        Ordering::Acquire | Ordering::AcqRel | Ordering::SeqCst
    )
}

const fn releases(order: Ordering) -> bool {
    matches!(
        order,
        Ordering::Release | Ordering::AcqRel | Ordering::SeqCst
    )
}

fn join(into: &mut View, other: &View) {
    for (mine, theirs) in into.iter_mut().zip(other) {
        *mine = (*mine).max(*theirs);
    }
}

#[derive(Clone, Copy)]
struct Message {
    value: bool,
    view: View,
}

/// Depth-first enumeration of executions: replays a prefix of choices, extends it with first
/// choices, and moves the last choice that has another option on.
#[derive(Default)]
struct Choices {
    taken: Vec<(usize, usize)>,
    at: usize,
}

impl Choices {
    fn pick(&mut self, options: usize) -> usize {
        if self.at == self.taken.len() {
            self.taken.push((0, options));
        }
        let pick = self.taken.get(self.at).map_or(0, |&(pick, _)| pick);
        self.at += 1;
        pick
    }

    fn next(&mut self) -> bool {
        self.at = 0;
        while let Some((pick, options)) = self.taken.pop() {
            if pick + 1 < options {
                self.taken.push((pick + 1, options));
                return true;
            }
        }
        false
    }
}

struct Memory {
    locations: [Vec<Message>; LOCATIONS],
    views: [View; 2],
    choices: Choices,
    trace: Vec<String>,
    /// An index the model itself got wrong; the run fails.
    broken: bool,
}

impl Memory {
    fn new(choices: Choices) -> Self {
        let initial = Message {
            value: false,
            view: [0; LOCATIONS],
        };
        Self {
            locations: [vec![initial], vec![initial], vec![initial]],
            views: [[0; LOCATIONS]; 2],
            choices,
            trace: Vec::new(),
            broken: false,
        }
    }

    fn view(&self, thread: usize, location: usize) -> Option<usize> {
        self.views.get(thread)?.get(location).copied()
    }

    /// Reads the newest message of `location` and puts `read | value` right after it.
    fn rmw(
        &mut self,
        thread: usize,
        location: usize,
        value: bool,
        order: Ordering,
    ) -> Option<bool> {
        let mut mine = *self.views.get(thread)?;
        let messages = self.locations.get_mut(location)?;
        let read = *messages.last()?;
        let index = messages.len();
        if acquires(order) {
            join(&mut mine, &read.view);
        }
        *mine.get_mut(location)? = index;
        // The new message carries on the release sequence of the message it read.
        let mut carried = read.view;
        if releases(order) {
            join(&mut carried, &mine);
        }
        *carried.get_mut(location)? = index;
        messages.push(Message {
            value: read.value | value,
            view: carried,
        });
        *self.views.get_mut(thread)? = mine;
        Some(read.value)
    }

    /// A plain load: any message at or after the thread's view, chosen by the explorer.
    fn load(&mut self, thread: usize, location: usize, order: Ordering) -> Option<bool> {
        let from = self.view(thread, location)?;
        let newer = self.locations.get(location)?.len().checked_sub(from)?;
        let index = from + self.choices.pick(newer);
        let read = *self.locations.get(location)?.get(index)?;
        let view = self.views.get_mut(thread)?;
        *view.get_mut(location)? = index;
        if acquires(order) {
            join(view, &read.view);
        }
        Some(read.value)
    }

    /// A plain write by the only writer of `location`.
    fn write(&mut self, thread: usize, location: usize) -> Option<()> {
        let messages = self.locations.get_mut(location)?;
        let index = messages.len();
        let view = self.views.get_mut(thread)?;
        *view.get_mut(location)? = index;
        messages.push(Message {
            value: true,
            view: *view,
        });
        Some(())
    }

    fn checked<T: Default>(&mut self, result: Option<T>) -> T {
        result.unwrap_or_else(|| {
            self.broken = true;
            T::default()
        })
    }
}

/// One thread's handle to one signal of the model.
struct ModelFlag {
    memory: Rc<RefCell<Memory>>,
    thread: usize,
    location: usize,
}

impl ModelFlag {
    fn note(&self, memory: &mut Memory, operation: &str, read: bool) {
        let session = name(usize::from(self.location != signal(0)));
        memory.trace.push(format!(
            "{}: {operation} on signal {session} read {read}",
            who(self.thread)
        ));
    }
}

impl Flag for ModelFlag {
    fn fetch_or(&self, value: bool, order: Ordering) -> bool {
        let mut memory = self.memory.borrow_mut();
        let result = memory.rmw(self.thread, self.location, value, order);
        let read = memory.checked(result);
        self.note(&mut memory, &format!("fetch_or({value}, {order:?})"), read);
        read
    }

    fn load(&self, order: Ordering) -> bool {
        let mut memory = self.memory.borrow_mut();
        let result = memory.load(self.thread, self.location, order);
        let read = memory.checked(result);
        self.note(&mut memory, &format!("load({order:?})"), read);
        read
    }
}

/// The three protocol functions under test.
#[derive(Clone, Copy)]
struct Protocol {
    raise: fn(&ModelFlag),
    admit: fn(&ModelFlag) -> bool,
    observe: fn(&ModelFlag) -> bool,
}

const PRODUCTION: Protocol = Protocol {
    raise: raise::<ModelFlag>,
    admit: admit::<ModelFlag>,
    observe: observe::<ModelFlag>,
};

#[derive(Clone, Copy, Default)]
struct Session {
    holder: Option<usize>,
    /// The view the last unlock left in the mutex.
    view: View,
    raised: bool,
    released: bool,
    changed: bool,
}

/// What one execution showed, to prove the explored cases are not vacuous.
#[derive(Default)]
struct Seen {
    early_refusals: usize,
    admission_refusals: usize,
    admitted: usize,
    stopped_during_call: usize,
}

struct Run {
    protocol: Protocol,
    memory: Rc<RefCell<Memory>>,
    target: usize,
    sessions: [Session; 2],
    stopper: usize,
    caller: usize,
    admitted: bool,
}

impl Run {
    fn flag(&self, thread: usize, session: usize) -> ModelFlag {
        ModelFlag {
            memory: Rc::clone(&self.memory),
            thread,
            location: signal(session),
        }
    }

    fn session(&mut self, index: usize) -> anyhow::Result<&mut Session> {
        self.sessions.get_mut(index).context("model session")
    }

    fn note(&self, line: String) {
        self.memory.borrow_mut().trace.push(line);
    }

    fn free(&self, index: usize) -> bool {
        self.sessions
            .get(index)
            .is_some_and(|session| session.holder.is_none())
    }

    fn ready(&self, thread: usize) -> bool {
        if thread == STOPPER {
            match self.stopper {
                3 => self.free(0),
                5 => self.free(1),
                step => step < STOPPER_DONE,
            }
        } else {
            match self.caller {
                1 => self.free(self.target),
                step => step < CALLER_DONE,
            }
        }
    }

    fn lock(&mut self, thread: usize, index: usize) -> anyhow::Result<()> {
        let handed = self.session(index)?.view;
        let mut memory = self.memory.borrow_mut();
        join(
            memory.views.get_mut(thread).context("thread view")?,
            &handed,
        );
        drop(memory);
        self.session(index)?.holder = Some(thread);
        self.note(format!("{}: locks session {}", who(thread), name(index)));
        Ok(())
    }

    fn unlock(&mut self, thread: usize, index: usize) -> anyhow::Result<()> {
        let view = *self
            .memory
            .borrow()
            .views
            .get(thread)
            .context("thread view")?;
        let session = self.session(index)?;
        session.view = view;
        session.holder = None;
        self.note(format!("{}: unlocks session {}", who(thread), name(index)));
        Ok(())
    }

    /// The caller read its signal raised: it must also see the policy change.
    fn sees_the_policy(&self) -> anyhow::Result<()> {
        let seen = self.memory.borrow().view(CALLER, POLICY).context("view")?;
        ensure!(
            seen >= 1,
            "a caller saw its signal raised but not the policy change"
        );
        Ok(())
    }

    fn stopper_step(&mut self, seen: &mut Seen) -> anyhow::Result<()> {
        match self.stopper {
            0 => {
                let wrote = self.memory.borrow_mut().write(STOPPER, POLICY);
                wrote.context("policy write")?;
                self.note("stopper: policy change".to_owned());
            }
            step @ (1 | 2) => {
                let index = step - 1;
                (self.protocol.raise)(&self.flag(STOPPER, index));
                let caller_inside = self.admitted && self.caller < CALLER_DONE;
                if index == self.target && caller_inside {
                    seen.stopped_during_call += 1;
                }
                self.session(index)?.raised = true;
            }
            step @ (3 | 5) => self.lock(STOPPER, (step - 3) / 2)?,
            step => {
                let index = (step - 4) / 2;
                let session = self.session(index)?;
                session.released = true;
                session.changed = false;
                self.note(format!("stopper: phase 2 releases session {}", name(index)));
                self.unlock(STOPPER, index)?;
            }
        }
        self.stopper += 1;
        Ok(())
    }

    fn caller_step(&mut self, seen: &mut Seen) -> anyhow::Result<()> {
        let target = self.target;
        self.caller = match self.caller {
            0 if (self.protocol.observe)(&self.flag(CALLER, target)) => {
                seen.early_refusals += 1;
                self.sees_the_policy()?;
                CALLER_DONE
            }
            0 => 1,
            1 => {
                self.lock(CALLER, target)?;
                2
            }
            2 => {
                let stop_ran = self.session(target)?.raised;
                if !(self.protocol.admit)(&self.flag(CALLER, target)) {
                    seen.admission_refusals += 1;
                    self.sees_the_policy()?;
                    4
                } else if self.session(target)?.released {
                    4
                } else {
                    ensure!(
                        !stop_ran,
                        "a caller was admitted after the stop of its signal"
                    );
                    self.admitted = true;
                    seen.admitted += 1;
                    3
                }
            }
            3 => {
                ensure!(
                    !self.session(target)?.released,
                    "a change after the cleanup"
                );
                self.session(target)?.changed = true;
                self.note("caller: changes the resource".to_owned());
                4
            }
            _ => {
                self.unlock(CALLER, target)?;
                CALLER_DONE
            }
        };
        Ok(())
    }

    fn execute(&mut self, seen: &mut Seen) -> anyhow::Result<()> {
        loop {
            let ready: Vec<usize> = [STOPPER, CALLER]
                .into_iter()
                .filter(|&thread| self.ready(thread))
                .collect();
            if ready.is_empty() {
                break;
            }
            let pick = self.memory.borrow_mut().choices.pick(ready.len());
            if *ready.get(pick).context("scheduled thread")? == STOPPER {
                self.stopper_step(seen)?;
            } else {
                self.caller_step(seen)?;
            }
        }
        ensure!(
            self.stopper == STOPPER_DONE && self.caller == CALLER_DONE,
            "deadlock"
        );
        ensure!(
            self.sessions.iter().all(|session| !session.changed),
            "a change survived the cleanup"
        );
        ensure!(
            !self.memory.borrow().broken,
            "the model indexed outside itself"
        );
        Ok(())
    }
}

/// Explores every execution of the program with the caller on `target`. Returns what the
/// executions showed, or the first execution that breaks an invariant, with its trace.
fn explore(protocol: Protocol, target: usize) -> anyhow::Result<(usize, Seen)> {
    let mut choices = Choices::default();
    let mut seen = Seen::default();
    let mut executions = 0;
    loop {
        let mut run = Run {
            protocol,
            memory: Rc::new(RefCell::new(Memory::new(choices))),
            target,
            sessions: [Session::default(); 2],
            stopper: 0,
            caller: 0,
            admitted: false,
        };
        let outcome = run.execute(&mut seen);
        let mut memory = run.memory.borrow_mut();
        if let Err(error) = outcome {
            bail!("{error}; execution:\n{}", memory.trace.join("\n"));
        }
        executions += 1;
        choices = std::mem::take(&mut memory.choices);
        if !choices.next() {
            return Ok((executions, seen));
        }
    }
}

/// D-077 as built: in every execution, for a caller on the first or the second session of
/// the batch, an admission after the stop of its own signal refuses, a refused caller sees the
/// policy change, and phase 2 undoes a call admitted before the stop. Every case occurs.
#[test]
fn r4_an_unassisted_caller_is_admitted_only_before_its_stop() -> anyhow::Result<()> {
    for target in [0, 1] {
        let (executions, seen) = explore(PRODUCTION, target)?;
        println!(
            "target={target} executions={executions} early_refusals={} admission_refusals={} \
             admitted={} stopped_during_call={}",
            seen.early_refusals, seen.admission_refusals, seen.admitted, seen.stopped_during_call
        );
        ensure!(seen.early_refusals > 0 && seen.admission_refusals > 0);
        ensure!(seen.admitted > 0 && seen.stopped_during_call > 0);
    }
    Ok(())
}

/// The model can fail. The Revision 3 protocol (plain `Acquire` loads) gives Astra's
/// counterexample: the early check reads `false` before the stop, the admission under the
/// session lock runs after it and still reads `false`. A relaxed admission is caught as well:
/// the caller is refused but does not see the policy change.
#[test]
fn r4_the_model_finds_the_counterexample_of_plain_loads() -> anyhow::Result<()> {
    let loads = Protocol {
        raise: PRODUCTION.raise,
        admit: |flag| !flag.load(Ordering::Acquire),
        observe: |flag| flag.load(Ordering::Acquire),
    };
    let error = explore(loads, 1).err().context("plain loads pass")?;
    println!("{error:#}");
    ensure!(format!("{error:#}").contains("admitted after the stop"));

    let relaxed = Protocol {
        admit: |flag| !flag.fetch_or(false, Ordering::Relaxed),
        ..PRODUCTION
    };
    let error = explore(relaxed, 1)
        .err()
        .context("a relaxed admission passes")?;
    ensure!(format!("{error:#}").contains("not the policy change"));
    Ok(())
}
