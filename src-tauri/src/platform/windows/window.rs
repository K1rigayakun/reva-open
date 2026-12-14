//! Guarded control of another application's window (WIN-001, WIN-002): topmost, opacity
//! and parking.
//!
//! Every change goes to one window that passed the target guard, is recorded before it is
//! applied and is undone when the adapter stops. [`WindowApi`] is the only code that talks
//! to Win32, so the guard and the journal are tested without a desktop.
//!
//! Topmost and parking are posted to the window's own thread (D-059), so a call that returns
//! has only sent the request. The controller reads the window back until the change shows,
//! for a bounded time; a change that has not shown by then is [`PlatformError::Pending`] and
//! its undo stays in the journal.
//!
//! The window's state cannot acknowledge a change sent behind a different one that has not
//! shown: an undo queued behind its own change reads as done before either has run (R1 B4a).
//! So each window keeps the posted change of each kind (topmost; minimize or placement) until
//! it is seen, and a different change of that kind is sent only after that one showed. Only
//! the cleanup, which nothing follows, sends its undo behind such a change, and it then
//! reports the cleanup unconfirmed. A restore counts once the window shows the saved
//! placement again, not merely once it is no longer minimized (R1 B4b).
//!
//! Every change is a confirmed operation (D-097): the caller previews it with
//! [`topmost_operation`], [`opacity_operation`], [`park_operation`] or
//! `Session::restore_operation`, the user approves that preview, and the session call rebuilds
//! the operation from its own arguments and consumes the ticket before it touches the window.
//! The operation names the window by handle, owning process, class, executable and
//! incarnation, and it names the state the preview showed, so a change made since then is a
//! different operation.
//!
//! Incarnation (R1, T2-01): handle, process, class and executable together do not tell a
//! window from a later one that reuses its handle in the same process. [`WindowApi::mark`]
//! puts a random mark in the window's own property list (`SetPropW`, UIPI-bound like every
//! other change here) when the target is described; the property list belongs to that window
//! object and is gone with it, so a replacement carries no mark or another one. Every change,
//! restore, undo and cleanup reads the mark back (`GetPropW`) with the process and class and
//! touches the window only while all match; a window that cannot be marked is not a target.
//! The cleanup removes the marks of windows it has nothing left to undo on (`RemovePropW`).
//!
//! Ownership of the mark (R2, R1-T2-01 to R1-T2-04): [`MarkerRegistry`] records which marks
//! this process put on which window and how many controllers still need each. A value that is
//! not recorded there is a foreign property, or one an earlier run left: the window is then
//! not a target, and the property is neither replaced nor removed. A mark comes off its window
//! when its last controller lets go of it; one that cannot be removed stays with its
//! controller for a retry and leaves the cleanup unconfirmed. No mark value is issued twice
//! while this process runs, and at most [`MARK_BUDGET`] are issued: after that no new mark is
//! issued, so a window that carries none cannot become a target, while a window whose mark is
//! still recorded in the registry stays usable. Nothing makes a mark unique across processes or
//! restarts; a value left by an earlier run counts as foreign.
//!
//! Every journal entry has its controller's own claim (R3, R2-T2-01): a change first claims the
//! target's mark for the controller that makes it, while the registry still records the mark,
//! and only then records its undo. A target listed by the picker or described by another
//! controller carries the mark it was guarded with; that is no claim, and the first change
//! takes one. So no other controller's cleanup can take the mark off while this undo needs it.
//!
//! Several controllers may change the same window (R3, R2-T2-02). The state from before Reva's
//! first change of each kind (topmost, layering, placement) is kept once per window
//! incarnation, with the number of controllers that still owe it; a later controller takes
//! that original state as its own and records no state of an earlier controller's making. A
//! controller that is not the last owner of a kind gives its part up without touching the
//! window; the last one puts the original state back and gives up its part only once that is
//! confirmed. A controller dropped with an undo still owed gives its part up as well, so the
//! remaining owners put it back; when it was the last owner, the change stays, as before.
//!
//! Each of those steps is a reservation of its kind on its window incarnation (R4,
//! R3-T2-01..03), with a generation that moves on with every change and every confirmed undo.
//! A change reserves first: a controller that is not an owner yet joins a recorded original
//! state in that same step, and otherwise reads the window only under the reservation, so no
//! cleanup can fall between the reading that becomes the original state and the change. An
//! undo is decided, for every part of a window at once, in one step that also checks the
//! approved restore plan (who else owes each part, and its generation): a plan that no longer
//! holds is `Mismatch` before anything is sent. The last owner's undo is reserved there; a
//! change that reserves before the undo starts to apply supersedes it, its controller becomes
//! an owner, and the undo is not applied (a restore reports `Mismatch`; for the cleanup see
//! below). From the start of applying until its read-back, and from a change's
//! reservation until it was sent, another controller's change is refused with
//! [`PlatformError::Unavailable`] before any effect; nothing waits, and the registry lock is
//! never held across a window call. A failed or pending undo ends its reservation and keeps
//! the part, the original state and the retry. This orders Reva's own controllers only; it
//! is no lock on the window against other programs.
//!
//! An owed original state is never let go while no other owner remains (R5, R4-T2-01..02).
//! Another owner may hand its part over while a joined change still holds its reservation,
//! so a change that stops before sending anything (the window is layered by its owner, or
//! already minimized) reverses its join only if the registry shows, under its lock, that
//! another owner still owes the original state; otherwise its controller keeps the part for
//! a later restore or cleanup. Likewise a cleanup whose undo was superseded hands its part
//! over only while the registry shows another owner; when the superseding change reversed
//! its join meanwhile, the cleanup is still the last owner and applies the undo itself under
//! a new reservation, or keeps the part (unconfirmed) while another controller holds that
//! kind. Owners count controllers that owe the state, so "another owner" is one that still
//! does.
//!
//! What this cannot promise: the registry orders the callers of this process only. The
//! property list has no add-if-absent and no compare-and-remove, so another process of the
//! same integrity can still write the property between Reva's last read and its `SetPropW` or
//! `RemovePropW`. The read is repeated right before each of the two calls, which narrows that
//! gap and does not close it. A value set in the gap before `SetPropW` is replaced without a
//! trace. One set in the gap before `RemovePropW` is removed; `RemovePropW` returns it, so the
//! removal is reported as not done (the cleanup stays unconfirmed) and the value is set again
//! if nothing else was set since. That is a repair, not a compare-and-delete: if setting it
//! again fails or races once more, the value is lost.
//!
//! Parking minimizes; it never hides. A parked window stays reachable from the taskbar even
//! if Reva is killed, and stopping the adapter (for example when Safe Mode begins) leaves it
//! minimized instead of raising it over whatever the user is doing.
//!
//! shortcut: hiding a parked window needs a journal that survives a crash; add it with the
//! storage slice, not before.
#![cfg_attr(
    not(test),
    expect(dead_code, reason = "first callers are the slice 2-08 services")
)]

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::c_void;
use std::hash::{BuildHasher, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use windows::Win32::Foundation::{
    COLORREF, ERROR_ACCESS_DENIED, HANDLE, HWND, LPARAM, POINT, RECT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GA_ROOT, GWL_EXSTYLE, GetAncestor, GetClassNameW, GetLayeredWindowAttributes,
    GetPropW, GetWindowLongPtrW, GetWindowPlacement, GetWindowTextW, GetWindowThreadProcessId,
    HWND_NOTOPMOST, HWND_TOPMOST, IsHungAppWindow, IsIconic, IsWindow, IsWindowVisible,
    LAYERED_WINDOW_ATTRIBUTES_FLAGS, LWA_ALPHA, LWA_COLORKEY, RemovePropW, SHOW_WINDOW_CMD,
    SW_SHOWMINNOACTIVE, SW_SHOWNOACTIVATE, SW_SHOWNORMAL, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SetLayeredWindowAttributes, SetPropW, SetWindowLongPtrW,
    SetWindowPlacement, SetWindowPos, ShowWindowAsync, WINDOWPLACEMENT, WINDOWPLACEMENT_FLAGS,
    WPF_ASYNCWINDOWPLACEMENT, WS_EX_LAYERED, WS_EX_TOPMOST,
};
use windows::core::{BOOL, PCWSTR, w};

use super::compat::Capability;
use super::session::{self, Adapter, Completion, Session};
use super::{PlatformError, os, process};
use crate::app::AppCore;
use crate::policy::action_confirmation::{ConfirmationError, Operation, Ticket};
use crate::policy::safe_mode::DEFAULT_TRIGGERS;
use crate::registry::AuthorizedAction;

/// Lowest opacity a window may get, so it cannot become invisible `[ASUMSI]`.
pub const MIN_OPACITY_PERCENT: u8 = 20;
/// How often a posted change is read back before it counts as pending `[ASUMSI]`. With
/// [`SETTLE_STEP`] this bounds one wait to about half a second.
const SETTLE_CHECKS: u32 = 50;
/// Pause between two read-backs of a posted change `[ASUMSI]`.
const SETTLE_STEP: Duration = Duration::from_millis(10);
/// Shell surfaces that are never a target `[ASUMSI]`: desktop, taskbar, core shell windows.
const PROTECTED_CLASSES: &[&str] = &[
    "Progman",
    "WorkerW",
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "Windows.UI.Core.CoreWindow",
];
/// System, sign-in, elevation and security processes, plus Task Manager as the user's way
/// out. Their windows are never a target `[ASUMSI]`.
const PROTECTED_EXECUTABLES: &[&str] = &[
    "csrss.exe",
    "wininit.exe",
    "winlogon.exe",
    "services.exe",
    "lsass.exe",
    "smss.exe",
    "dwm.exe",
    "LogonUI.exe",
    "consent.exe",
    "Taskmgr.exe",
    "MsMpEng.exe",
];

/// Identity of a top-level window. Opaque, and never sent over IPC: a service hands the UI
/// its own picker token instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WindowId(isize);

impl WindowId {
    const fn handle(self) -> HWND {
        HWND(self.0 as *mut c_void)
    }
}

impl From<HWND> for WindowId {
    fn from(handle: HWND) -> Self {
        Self(handle.0 as isize)
    }
}

/// Why a window is not a valid target. Nothing was changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetRefusal {
    /// The window no longer exists, or the handle now belongs to another process.
    Gone,
    /// Not a top-level window.
    NotTopLevel,
    /// Not visible; hidden helper windows are left alone.
    Hidden,
    /// The window does not answer; a change could block.
    NotResponding,
    /// The window belongs to Reva.
    OwnWindow,
    /// The owning process is not in the process list, so it cannot be shown to be safe.
    UnknownOwner,
    /// The owning process is a Safe Mode trigger.
    Game,
    /// A shell surface or a system, sign-in or security process.
    Protected,
    /// The application draws the window with its own layering, which an opacity change
    /// would break.
    LayeredByOwner,
}

/// The layered attributes `SetLayeredWindowAttributes` gives a window: a constant alpha, a
/// transparent color key, or both. At least one is set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layered {
    /// Constant alpha, when `LWA_ALPHA` is on.
    pub alpha: Option<u8>,
    /// Color key as a `COLORREF` value, when `LWA_COLORKEY` is on.
    pub key: Option<u32>,
}

/// How a window is layered right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layering {
    /// Not layered: fully opaque.
    None,
    /// Layered with attributes the adapter can read back and set again exactly.
    Layered(Layered),
    /// Layered in a way that cannot be read back or set again exactly: drawn by the
    /// application (`UpdateLayeredWindow`), no attributes, or unknown flags.
    Owner,
}

/// What the OS says about one window. No policy is applied here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Facts {
    /// Owning process id.
    pub pid: u32,
    /// Window class name.
    pub class: String,
    /// Caption. May name a document; never logged by the adapter. Empty for a window of
    /// Reva's own process, whose caption would have to be asked from its thread.
    pub title: String,
    /// Set when the window itself cannot be a target, whoever owns it.
    pub refusal: Option<TargetRefusal>,
    /// Whether it is minimized.
    pub minimized: bool,
    /// Whether it is always on top.
    pub topmost: bool,
    /// Its layering.
    pub layering: Layering,
    /// Reva's incarnation mark on this window, `None` when it carries none (T2-01).
    pub incarnation: Option<u64>,
}

/// Saved position, size and show state of a window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placement {
    show: u32,
    min: (i32, i32),
    max: (i32, i32),
    normal: (i32, i32, i32, i32),
}

impl Placement {
    /// Whether a window placed like this is back at `saved`: the same show state
    /// (`GetWindowPlacement` reads normal, minimized or maximized) and the same restored
    /// rectangle. The minimized position is applied only with `WPF_SETMINPOSITION`, which
    /// restore does not set, so it is not compared; neither is the maximized position.
    fn is_back_at(&self, saved: &Self) -> bool {
        self.show == saved.show && self.normal == saved.normal
    }
}

/// The window calls of the OS. The native implementation is [`NativeWindows`]; tests use a
/// fake. Implementations must not block on a window that does not answer.
pub trait WindowApi: Send {
    /// Process id of Reva itself.
    fn own_pid(&self) -> u32;

    /// Ids and executable names of the running processes; `None` when unreadable.
    fn processes(&self) -> Option<Vec<(u32, String)>>;

    /// Every top-level window, in Z order.
    ///
    /// # Errors
    /// Returns [`PlatformError::Os`] when the enumeration fails.
    fn top_level(&self) -> Result<Vec<WindowId>, PlatformError>;

    /// The facts of one window.
    ///
    /// # Errors
    /// Returns [`PlatformError::Target`] with [`TargetRefusal::Gone`] for a dead handle.
    fn facts(&self, window: WindowId) -> Result<Facts, PlatformError>;

    /// The current placement.
    ///
    /// # Errors
    /// Returns [`PlatformError::Os`] when the OS refuses.
    fn placement(&self, window: WindowId) -> Result<Placement, PlatformError>;

    /// Posts a placement to the window without activating it. Returning means sent.
    ///
    /// # Errors
    /// Returns [`PlatformError::Os`] when the OS refuses.
    fn set_placement(&self, window: WindowId, placement: &Placement) -> Result<(), PlatformError>;

    /// Posts a minimize that activates no other window. Returning means sent.
    ///
    /// # Errors
    /// Returns [`PlatformError::Os`] when the OS refuses.
    fn minimize(&self, window: WindowId) -> Result<(), PlatformError>;

    /// Posts always-on-top on or off, without moving, sizing or activating. Returning means
    /// sent.
    ///
    /// # Errors
    /// Returns [`PlatformError::Os`] when the OS refuses.
    fn set_topmost(&self, window: WindowId, topmost: bool) -> Result<(), PlatformError>;

    /// Gives the window exactly this layering and reads it back. [`Layering::None`] removes
    /// the layering. A failure leaves the layering as it was before the call.
    ///
    /// # Errors
    /// Returns [`PlatformError::Os`] when the OS refuses, [`PlatformError::NotVerified`]
    /// when the read-back differs and [`PlatformError::Invalid`] for [`Layering::Owner`].
    fn set_layering(&self, window: WindowId, layering: Layering) -> Result<(), PlatformError>;

    /// Lets a posted change reach the window before it is read back again. Returns after a
    /// short, bounded time.
    fn wait(&self);

    /// The window's incarnation mark, never 0: the one this process put there, or a new one
    /// set and read back. A value this process did not put there is not a mark.
    ///
    /// # Errors
    /// [`PlatformError::Os`] when the OS refuses the mark (UIPI) and
    /// [`PlatformError::NotVerified`] when the window carries a foreign value, the mark does
    /// not read back or no mark can be issued; the window is then not a target.
    fn mark(&self, window: WindowId) -> Result<u64, PlatformError>;

    /// Removes `mark` from the window if it still carries exactly that mark. The controller
    /// calls this once no controller needs the mark any more.
    ///
    /// # Errors
    /// [`PlatformError::Os`] when the OS refuses and [`PlatformError::NotVerified`] when the
    /// removal took another value than `mark`; the mark then counts as not removed.
    fn unmark(&self, window: WindowId, mark: u64) -> Result<(), PlatformError>;
}

/// Name of Reva's incarnation mark in a window's property list.
const MARK: PCWSTR = w!("Reva.WindowIncarnation");
/// Refusal: the window carries no verified incarnation mark.
const UNMARKED: PlatformError = PlatformError::NotVerified("the window identity");
/// How many marks one process issues before it refuses to mark `[ASUMSI]`. A mark is issued
/// only when a window without one is described, so a session would describe a million
/// windows first. The bound keeps the record of issued marks, which is never pruned, at a few
/// tens of MiB at most.
const MARK_BUDGET: usize = 1 << 20;

/// Which incarnation marks are this process's own (module comment).
#[derive(Debug)]
struct MarkerRegistry {
    /// Every mark this process ever issued. None is issued twice (R1-T2-04).
    issued: BTreeSet<u64>,
    /// The marks this process put on a window, by window and mark, each with the number of
    /// controllers that still need it there (R1-T2-01).
    claims: BTreeMap<(isize, u64), usize>,
    /// Topmost before Reva's first topmost change, by window and mark (R2-T2-02).
    topmost: Originals<bool>,
    /// Layering before Reva's first opacity change, by window and mark.
    layering: Originals<Layering>,
    /// Placement before Reva's first parking, by window and mark.
    placement: Originals<Placement>,
}

/// The state one kind of change found on a window incarnation before Reva's first change of
/// that kind, how many controllers still owe it back, and the step one of them is taking on
/// it (module comment).
#[derive(Debug)]
struct Original<T> {
    /// `None` only while the first owner reads it under its reservation.
    state: Option<T>,
    owners: usize,
    /// Moves on with every change and every confirmed undo of this kind (R4).
    generation: u64,
    /// The reservation of the controller that is taking a step on this kind, if any.
    busy: Option<Busy>,
}

type Originals<T> = BTreeMap<(isize, u64), Original<T>>;

/// The kinds of change whose original state is shared.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Effect {
    Topmost,
    Layering,
    Placement,
}

/// A controller's reservation of one kind of change on one window incarnation (R4). Taking,
/// ending and passing one happens under the registry lock; the window calls in between run
/// without it. Another controller that finds one in its way is refused and never waits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Busy {
    /// A change: read the window, join the owners, send the change. Nothing else may start.
    Changing { by: u64, generation: u64 },
    /// The last owner chose to put the original state back. A change that comes first
    /// supersedes it: its controller is then an owner, and this undo is not applied.
    Undo { by: u64, generation: u64 },
    /// That undo is being applied. Nothing else may start.
    Applying { by: u64, generation: u64 },
}

impl Busy {
    /// The controller holding it.
    const fn by(self) -> u64 {
        match self {
            Self::Changing { by, .. } | Self::Undo { by, .. } | Self::Applying { by, .. } => by,
        }
    }
}

/// Refusal of a change while another controller holds this kind of change on the window.
const BUSY: PlatformError = PlatformError::Unavailable {
    capability: Capability::WindowControl,
    reason: "another session is changing or putting back this window right now",
};

/// Reserves `key` for a change by controller `by`; a reserved undo not yet applied is
/// superseded. A controller that is not an owner yet (`joining`) joins a recorded original
/// state in the same step. Returns the new generation and the state it joined.
///
/// # Errors
/// [`BUSY`] while another change or an undo being applied holds it.
fn reserve<T: Copy>(
    originals: &mut Originals<T>,
    key: (isize, u64),
    by: u64,
    joining: bool,
) -> Result<(u64, Option<T>), PlatformError> {
    let original = originals.entry(key).or_insert(Original {
        state: None,
        owners: 0,
        generation: 0,
        busy: None,
    });
    if matches!(
        original.busy,
        Some(Busy::Changing { .. } | Busy::Applying { .. })
    ) {
        return Err(BUSY);
    }
    original.generation = original.generation.wrapping_add(1);
    original.busy = Some(Busy::Changing {
        by,
        generation: original.generation,
    });
    let joined = if joining { original.state } else { None };
    if joined.is_some() {
        original.owners = original.owners.saturating_add(1);
    }
    Ok((original.generation, joined))
}

/// The first owner's reading, taken under its reservation, becomes the original state.
/// Returns the original state.
fn found<T: Copy>(originals: &mut Originals<T>, key: (isize, u64), now: T) -> T {
    let original = originals.entry(key).or_insert(Original {
        state: None,
        owners: 0,
        generation: 0,
        busy: None,
    });
    original.owners = original.owners.saturating_add(1);
    *original.state.get_or_insert(now)
}

/// What the undo of one part does (R3-T2-02, R3-T2-03).
#[derive(Debug, Clone, Copy)]
enum Decision {
    /// Another owner remains: the part is given up, the window is not touched.
    HandOver,
    /// The last owner: the undo is reserved.
    Undo(Busy),
    /// Another controller holds this kind right now: nothing is done.
    Refused,
}

/// Decides the undo of one part held by controller `by` whose original state is `state`.
fn decide<T: Copy>(originals: &mut Originals<T>, key: (isize, u64), by: u64, state: T) -> Decision {
    let original = originals.entry(key).or_insert(Original {
        state: Some(state),
        owners: 1,
        generation: 0,
        busy: None,
    });
    if original.owners > 1 {
        original.owners -= 1;
        return Decision::HandOver;
    }
    if original.busy.is_some() {
        return Decision::Refused;
    }
    let busy = Busy::Undo {
        by,
        generation: original.generation,
    };
    original.busy = Some(busy);
    Decision::Undo(busy)
}

/// The cleanup's undo of `key` was superseded by a change (R4-T2-02). The part is handed over
/// only while another owner still owes the original state; a change that reversed its join
/// since left this controller the last owner, which then applies the undo under a new
/// reservation, or keeps the part when another controller holds this kind right now.
fn superseded<T>(originals: &mut Originals<T>, key: (isize, u64), by: u64) -> Decision {
    let Some(original) = originals.get_mut(&key) else {
        return Decision::Refused;
    };
    if original.owners > 1 {
        original.owners -= 1;
        return Decision::HandOver;
    }
    if original.busy.is_some() {
        return Decision::Refused;
    }
    let busy = Busy::Applying {
        by,
        generation: original.generation,
    };
    original.busy = Some(busy);
    Decision::Undo(busy)
}

/// Whether another owner shares the original state of `key`, and its generation.
fn seen<T>(originals: &Originals<T>, key: (isize, u64)) -> (bool, u64) {
    originals.get(&key).map_or((false, 0), |original| {
        (original.owners > 1, original.generation)
    })
}

/// A step on a reservation or an ownership, applied under the registry lock.
#[derive(Debug, Clone, Copy)]
enum Act {
    /// Ends this reservation if it is still in place.
    End(Busy),
    /// Starts applying this reserved undo, unless a change superseded it.
    Apply(Busy),
    /// The undo being applied is confirmed: one owner fewer, a new generation.
    Commit(Busy),
    /// Controller `by` gives up its part and any reservation it holds on it.
    Leave(u64),
    /// As `Leave`, for a join whose change stopped before sending anything, and only while
    /// another owner still owes the original state: an owner that handed its part over in
    /// the meantime left it to `by` (R4-T2-01).
    Unjoin(u64),
}

/// Applies `act` to the record of `key`. Returns whether it applied. A record no one owes
/// and no one holds goes.
fn act_on<T>(originals: &mut Originals<T>, key: (isize, u64), act: Act) -> bool {
    let Some(original) = originals.get_mut(&key) else {
        return false;
    };
    let applied = match act {
        Act::End(busy) => original.busy == Some(busy),
        Act::Apply(busy) => matches!(busy, Busy::Undo { .. }) && original.busy == Some(busy),
        Act::Commit(busy) => matches!(busy, Busy::Applying { .. }) && original.busy == Some(busy),
        Act::Leave(_) => true,
        Act::Unjoin(_) => original.owners > 1,
    };
    if applied {
        match act {
            Act::End(_) => original.busy = None,
            Act::Apply(busy) => {
                original.busy = Some(Busy::Applying {
                    by: busy.by(),
                    generation: original.generation,
                });
            }
            Act::Commit(_) => {
                original.busy = None;
                original.owners = original.owners.saturating_sub(1);
                original.generation = original.generation.wrapping_add(1);
            }
            Act::Leave(by) | Act::Unjoin(by) => {
                original.owners = original.owners.saturating_sub(1);
                if original.busy.is_some_and(|busy| busy.by() == by) {
                    original.busy = None;
                }
            }
        }
    }
    if original.owners == 0 && original.busy.is_none() {
        originals.remove(&key);
    }
    applied
}

/// A reservation this controller holds. Dropped, it ends: what it decided stays recorded
/// for a retry. Never made or dropped while the registry lock is held.
#[derive(Debug)]
struct Hold {
    effect: Effect,
    key: (isize, u64),
    busy: Busy,
}

impl Hold {
    /// Starts applying the reserved undo. False when a change superseded it.
    fn apply(&mut self) -> bool {
        let applied = markers().act(self.effect, self.key, Act::Apply(self.busy));
        if applied {
            self.busy = Busy::Applying {
                by: self.busy.by(),
                generation: self.generation(),
            };
        }
        applied
    }

    const fn generation(&self) -> u64 {
        match self.busy {
            Busy::Changing { generation, .. }
            | Busy::Undo { generation, .. }
            | Busy::Applying { generation, .. } => generation,
        }
    }

    /// The undo being applied is confirmed.
    fn commit(&self) {
        markers().act(self.effect, self.key, Act::Commit(self.busy));
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        markers().act(self.effect, self.key, Act::End(self.busy));
    }
}

/// Test checkpoints in the window steps (R4): a hook installed on a thread runs once, when
/// that thread reaches the named point, with no registry lock held.
#[cfg(test)]
pub(super) mod checkpoint {
    use std::cell::RefCell;

    type Hook = (&'static str, Box<dyn FnOnce()>);

    thread_local! {
        static HOOK: RefCell<Option<Hook>> = RefCell::new(None);
    }

    /// Runs `hook` once, when this thread next reaches `point`.
    pub fn install(point: &'static str, hook: impl FnOnce() + 'static) {
        HOOK.with(|slot| *slot.borrow_mut() = Some((point, Box::new(hook))));
    }

    pub(super) fn run(point: &str) {
        let hook = HOOK.with(|slot| {
            let mut slot = slot.borrow_mut();
            if slot.as_ref().is_some_and(|(at, _)| *at == point) {
                slot.take()
            } else {
                None
            }
        });
        if let Some((_, hook)) = hook {
            hook();
        }
    }
}

/// A checkpoint name per kind of change.
#[cfg(test)]
const fn point(effect: Effect, points: [&'static str; 3]) -> &'static str {
    match effect {
        Effect::Topmost => points[0],
        Effect::Layering => points[1],
        Effect::Placement => points[2],
    }
}

static MARKERS: Mutex<MarkerRegistry> = Mutex::new(MarkerRegistry::new());

/// The registry of this process. It orders Reva's own callers; it is no lock on a window's
/// property list.
fn markers() -> MutexGuard<'static, MarkerRegistry> {
    MARKERS.lock().unwrap_or_else(PoisonError::into_inner)
}

impl MarkerRegistry {
    const fn new() -> Self {
        Self {
            issued: BTreeSet::new(),
            claims: BTreeMap::new(),
            topmost: BTreeMap::new(),
            layering: BTreeMap::new(),
            placement: BTreeMap::new(),
        }
    }

    /// Issues `candidate`, or the next value after it that is not 0 and was never issued.
    /// Returns 0, which is no mark, once `budget` marks were issued.
    fn issue(&mut self, candidate: u64, budget: usize) -> u64 {
        if self.issued.len() >= budget {
            return 0;
        }
        let mut mark = candidate;
        // Ends: fewer than `budget` of the 2^64 values are taken.
        while mark == 0 || !self.issued.insert(mark) {
            mark = mark.wrapping_add(1);
        }
        mark
    }

    /// `mark`, when this process put it on `window`; a refusal for any other value.
    fn vouch(&self, window: WindowId, mark: u64) -> Result<u64, PlatformError> {
        if self.claims.contains_key(&(window.0, mark)) {
            Ok(mark)
        } else {
            Err(UNMARKED)
        }
    }

    /// One more controller needs `mark` on `window`.
    fn claim(&mut self, window: WindowId, mark: u64) {
        let claims = self.claims.entry((window.0, mark)).or_insert(0);
        *claims = claims.saturating_add(1);
    }

    /// One controller no longer needs `mark` on `window`. Returns whether none needs it now.
    fn release(&mut self, window: WindowId, mark: u64) -> bool {
        self.claims.get_mut(&(window.0, mark)).is_none_or(|claims| {
            *claims = claims.saturating_sub(1);
            *claims == 0
        })
    }

    /// Drops the record of a mark that is off its window, unless a controller claimed it
    /// since.
    fn forget(&mut self, window: WindowId, mark: u64) {
        if self.claims.get(&(window.0, mark)) == Some(&0) {
            self.claims.remove(&(window.0, mark));
        }
    }

    /// Applies `act` to the original state of `effect` on `key`.
    fn act(&mut self, effect: Effect, key: (isize, u64), act: Act) -> bool {
        match effect {
            Effect::Topmost => act_on(&mut self.topmost, key, act),
            Effect::Layering => act_on(&mut self.layering, key, act),
            Effect::Placement => act_on(&mut self.placement, key, act),
        }
    }

    /// [`superseded`] on the original state of `effect`.
    fn superseded(&mut self, effect: Effect, key: (isize, u64), by: u64) -> Decision {
        match effect {
            Effect::Topmost => superseded(&mut self.topmost, key, by),
            Effect::Layering => superseded(&mut self.layering, key, by),
            Effect::Placement => superseded(&mut self.placement, key, by),
        }
    }
}

/// A new mark: a randomly keyed hash, made unique by the registry. 0 when no mark can be
/// issued any more.
fn fresh_mark() -> u64 {
    let mut hasher = std::hash::RandomState::new().build_hasher();
    hasher.write_u32(std::process::id());
    let digest = hasher.finish();
    markers().issue(digest, MARK_BUDGET)
}

/// Puts back a property value that is not Reva's and was removed in a race, unless something
/// has been set since: a newer value is not replaced.
fn put_back(handle: HWND, value: HANDLE) {
    if read_mark(handle).is_some() {
        return;
    }
    // SAFETY: as in `read_mark`; the value goes back exactly as `RemovePropW` returned it.
    if unsafe { SetPropW(handle, MARK, Some(value)) }.is_err() {
        eprintln!("a window property removed in a race was not put back");
    }
}

/// The mark `handle` carries, if any.
fn read_mark(handle: HWND) -> Option<u64> {
    // SAFETY: the handle is passed by value and validated by the call; `MARK` is a static
    // NUL-terminated string. A stale handle or a missing entry yields a null handle.
    let value = unsafe { GetPropW(handle, MARK) };
    u64::try_from(value.0 as usize)
        .ok()
        .filter(|&mark| mark != 0)
}

/// The Win32 window manager. Only this module tree can make one, so no code outside the
/// adapters can change a window without the guard and the journal.
#[derive(Debug, Clone, Copy)]
pub struct NativeWindows(());

impl NativeWindows {
    /// The native backend; for the adapter tree only.
    pub(super) const fn new() -> Self {
        Self(())
    }
}

fn text(units: &[u16], length: i32) -> String {
    let length = usize::try_from(length).unwrap_or(0);
    String::from_utf16_lossy(units.get(..length).unwrap_or_default())
}

fn show_code(command: SHOW_WINDOW_CMD) -> u32 {
    u32::try_from(command.0).unwrap_or(0)
}

/// Extended style bits of a window; zero for a dead handle.
fn ex_style(handle: HWND) -> u32 {
    // SAFETY: the handle is passed by value and validated by the OS.
    let style = unsafe { GetWindowLongPtrW(handle, GWL_EXSTYLE) };
    u32::try_from(style & 0xFFFF_FFFF).unwrap_or(0)
}

/// The layering of a window as it is now.
fn layering_of(handle: HWND) -> Layering {
    if ex_style(handle) & WS_EX_LAYERED.0 == 0 {
        return Layering::None;
    }
    let (mut key, mut alpha, mut flags) = (COLORREF(0), 0_u8, LAYERED_WINDOW_ATTRIBUTES_FLAGS(0));
    // SAFETY: by-value handle; the out pointers are live locals.
    let read = unsafe {
        GetLayeredWindowAttributes(
            handle,
            Some(&raw mut key),
            Some(&raw mut alpha),
            Some(&raw mut flags),
        )
    };
    let known = LWA_ALPHA.0 | LWA_COLORKEY.0;
    if read.is_err() || flags.0 == 0 || flags.0 & !known != 0 {
        return Layering::Owner;
    }
    Layering::Layered(Layered {
        alpha: (flags.0 & LWA_ALPHA.0 != 0).then_some(alpha),
        key: (flags.0 & LWA_COLORKEY.0 != 0).then_some(key.0),
    })
}

fn set_layered(handle: HWND, layered: bool) -> Result<(), PlatformError> {
    let style = ex_style(handle);
    let wanted = if layered {
        style | WS_EX_LAYERED.0
    } else {
        style & !WS_EX_LAYERED.0
    };
    if wanted != style {
        // SAFETY: by-value arguments. The return value is the old style and cannot signal
        // failure reliably, so the bit is read back below.
        unsafe { SetWindowLongPtrW(handle, GWL_EXSTYLE, isize::try_from(wanted).unwrap_or(0)) };
    }
    if (ex_style(handle) & WS_EX_LAYERED.0 != 0) == layered {
        Ok(())
    } else {
        Err(PlatformError::Os {
            api: "SetWindowLongPtrW",
            code: ERROR_ACCESS_DENIED.to_hresult().0,
        })
    }
}

unsafe extern "system" fn collect(handle: HWND, list: LPARAM) -> BOOL {
    // SAFETY: `list` is the `&mut Vec<WindowId>` that `top_level` passes and keeps alive for
    // the whole synchronous enumeration.
    let list = unsafe { &mut *(list.0 as *mut Vec<WindowId>) };
    list.push(WindowId::from(handle));
    BOOL::from(true)
}

impl WindowApi for NativeWindows {
    fn own_pid(&self) -> u32 {
        std::process::id()
    }

    fn processes(&self) -> Option<Vec<(u32, String)>> {
        process::processes()
    }

    fn top_level(&self) -> Result<Vec<WindowId>, PlatformError> {
        let mut list: Vec<WindowId> = Vec::with_capacity(256);
        // SAFETY: `collect` only uses the pointer during this call, while `list` is alive
        // and not otherwise borrowed.
        unsafe { EnumWindows(Some(collect), LPARAM(&raw mut list as isize)) }
            .map_err(os("EnumWindows"))?;
        Ok(list)
    }

    fn facts(&self, window: WindowId) -> Result<Facts, PlatformError> {
        let handle = window.handle();
        // SAFETY: every call in this function takes the handle by value and validates it
        // itself; a stale handle yields zero or false. Out pointers are live locals.
        if !unsafe { IsWindow(Some(handle)) }.as_bool() {
            return Err(PlatformError::Target(TargetRefusal::Gone));
        }
        let mut pid = 0_u32;
        // SAFETY: as above.
        unsafe { GetWindowThreadProcessId(handle, Some(&raw mut pid)) };
        let mut class = [0_u16; 256];
        // SAFETY: as above; the buffer length is passed by the binding.
        let class_length = unsafe { GetClassNameW(handle, &mut class) };
        let mut title = [0_u16; 512];
        // For a window of another process this reads the stored caption and sends nothing.
        // For one of this process it would send `WM_GETTEXT` to the owning thread and wait
        // for it; such a window is never a target, so its caption is not read.
        let title_length = if pid == std::process::id() {
            0
        } else {
            // SAFETY: as above.
            unsafe { GetWindowTextW(handle, &mut title) }
        };
        // SAFETY: as above.
        let refusal = unsafe {
            if GetAncestor(handle, GA_ROOT) != handle {
                Some(TargetRefusal::NotTopLevel)
            } else if !IsWindowVisible(handle).as_bool() {
                Some(TargetRefusal::Hidden)
            } else if IsHungAppWindow(handle).as_bool() {
                Some(TargetRefusal::NotResponding)
            } else {
                None
            }
        };
        Ok(Facts {
            pid,
            class: text(&class, class_length),
            title: text(&title, title_length),
            refusal,
            // SAFETY: as above.
            minimized: unsafe { IsIconic(handle) }.as_bool(),
            topmost: ex_style(handle) & WS_EX_TOPMOST.0 != 0,
            layering: layering_of(handle),
            incarnation: read_mark(handle),
        })
    }

    fn placement(&self, window: WindowId) -> Result<Placement, PlatformError> {
        let mut raw = WINDOWPLACEMENT {
            length: u32::try_from(size_of::<WINDOWPLACEMENT>()).unwrap_or(0),
            ..WINDOWPLACEMENT::default()
        };
        // SAFETY: `raw` is a live, correctly sized out structure.
        unsafe { GetWindowPlacement(window.handle(), &raw mut raw) }
            .map_err(os("GetWindowPlacement"))?;
        let RECT {
            left,
            top,
            right,
            bottom,
        } = raw.rcNormalPosition;
        Ok(Placement {
            show: raw.showCmd,
            min: (raw.ptMinPosition.x, raw.ptMinPosition.y),
            max: (raw.ptMaxPosition.x, raw.ptMaxPosition.y),
            normal: (left, top, right, bottom),
        })
    }

    fn set_placement(&self, window: WindowId, placement: &Placement) -> Result<(), PlatformError> {
        let (left, top, right, bottom) = placement.normal;
        // "Show normal" would activate the window; restoring must not take the focus.
        let show = if placement.show == show_code(SW_SHOWNORMAL) {
            show_code(SW_SHOWNOACTIVATE)
        } else {
            placement.show
        };
        let raw = WINDOWPLACEMENT {
            length: u32::try_from(size_of::<WINDOWPLACEMENT>()).unwrap_or(0),
            // Posted to the window, so a window that stopped answering cannot block here.
            flags: WINDOWPLACEMENT_FLAGS(WPF_ASYNCWINDOWPLACEMENT.0),
            showCmd: show,
            ptMinPosition: POINT {
                x: placement.min.0,
                y: placement.min.1,
            },
            ptMaxPosition: POINT {
                x: placement.max.0,
                y: placement.max.1,
            },
            rcNormalPosition: RECT {
                left,
                top,
                right,
                bottom,
            },
        };
        // SAFETY: `raw` is a live, correctly sized structure.
        unsafe { SetWindowPlacement(window.handle(), &raw const raw) }
            .map_err(os("SetWindowPlacement"))
    }

    fn minimize(&self, window: WindowId) -> Result<(), PlatformError> {
        // SAFETY: by-value arguments; the request is posted and does not wait.
        if unsafe { ShowWindowAsync(window.handle(), SW_SHOWMINNOACTIVE) }.as_bool() {
            Ok(())
        } else {
            Err(os("ShowWindowAsync")(windows::core::Error::from_win32()))
        }
    }

    fn set_topmost(&self, window: WindowId, topmost: bool) -> Result<(), PlatformError> {
        let after = if topmost {
            HWND_TOPMOST
        } else {
            HWND_NOTOPMOST
        };
        // SAFETY: by-value arguments; posted, so it cannot block on the target.
        unsafe {
            SetWindowPos(
                window.handle(),
                Some(after),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
            )
        }
        .map_err(os("SetWindowPos"))
    }

    fn set_layering(&self, window: WindowId, layering: Layering) -> Result<(), PlatformError> {
        let handle = window.handle();
        let wanted = match layering {
            Layering::None => return set_layered(handle, false),
            Layering::Layered(wanted) => wanted,
            Layering::Owner => return Err(PlatformError::Invalid("layering")),
        };
        let was_layered = ex_style(handle) & WS_EX_LAYERED.0 != 0;
        set_layered(handle, true)?;
        let flags =
            wanted.alpha.map_or(0, |_| LWA_ALPHA.0) | wanted.key.map_or(0, |_| LWA_COLORKEY.0);
        // SAFETY: by-value arguments.
        let applied = unsafe {
            SetLayeredWindowAttributes(
                handle,
                COLORREF(wanted.key.unwrap_or(0)),
                wanted.alpha.unwrap_or(u8::MAX),
                LAYERED_WINDOW_ATTRIBUTES_FLAGS(flags),
            )
        }
        .map_err(os("SetLayeredWindowAttributes"))
        .and_then(|()| {
            if layering_of(handle) == layering {
                Ok(())
            } else {
                Err(PlatformError::NotVerified("the layered window attributes"))
            }
        });
        if applied.is_err() && !was_layered {
            // A layered window without attributes is not drawn: take the bit off again.
            if set_layered(handle, false).is_err() {
                eprintln!("a failed layering change could not be taken back");
            }
        }
        applied
    }

    fn wait(&self) {
        std::thread::sleep(SETTLE_STEP);
    }

    fn mark(&self, window: WindowId) -> Result<u64, PlatformError> {
        let handle = window.handle();
        if let Some(carried) = read_mark(handle) {
            return markers().vouch(window, carried);
        }
        let mark = fresh_mark();
        let raw = usize::try_from(mark)
            .ok()
            .filter(|&raw| raw != 0)
            .ok_or(UNMARKED)?;
        let mut markers = markers();
        // Read again under the registry lock, right before the write: a value that appeared
        // since is another caller's mark or a foreign property, and is not replaced. Another
        // process can still set one between this read and `SetPropW` (module comment).
        if let Some(carried) = read_mark(handle) {
            return markers.vouch(window, carried);
        }
        // SAFETY: the handle is passed by value and validated by the call; `MARK` is a static
        // NUL-terminated string; the data is a plain integer, never dereferenced.
        unsafe { SetPropW(handle, MARK, Some(HANDLE(raw as *mut c_void))) }
            .map_err(os("SetPropW"))?;
        if read_mark(handle) != Some(mark) {
            return Err(UNMARKED);
        }
        markers.claims.insert((window.0, mark), 0);
        drop(markers);
        Ok(mark)
    }

    fn unmark(&self, window: WindowId, mark: u64) -> Result<(), PlatformError> {
        let handle = window.handle();
        if read_mark(handle) != Some(mark) {
            return Ok(());
        }
        let mut markers = markers();
        // Only a mark this process set, and that no controller needs any more, is removed.
        if markers.claims.get(&(window.0, mark)) != Some(&0) {
            return Ok(());
        }
        // Read again under the registry lock, right before the removal: a value that replaced
        // the mark since stays. Another process can still replace it between this read and
        // `RemovePropW` (module comment), which the returned value then shows.
        if read_mark(handle) != Some(mark) {
            markers.claims.remove(&(window.0, mark));
            return Ok(());
        }
        #[cfg(test)]
        before_remove::run();
        // SAFETY: as in `mark`; the returned data handle is an integer and needs no freeing.
        let removed = unsafe { RemovePropW(handle, MARK) }.map_err(os("RemovePropW"))?;
        if u64::try_from(removed.0 as usize) != Ok(mark) {
            // The removal took a value that is not this mark: not Reva's to remove, and no
            // proof that the mark is gone. The caller keeps the mark and asks again.
            put_back(handle, removed);
            return Err(UNMARKED);
        }
        markers.claims.remove(&(window.0, mark));
        drop(markers);
        Ok(())
    }
}

/// A window that passed the target guard, with what the user needs to recognize it and to
/// judge the impact before confirming. Only [`WindowController::describe`] makes one, so no
/// change can reach a window the guard has not seen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    id: WindowId,
    pid: u32,
    /// Executable file name of the owning process.
    pub executable: String,
    /// Window class.
    pub class: String,
    /// Caption. Do not log it.
    pub title: String,
    /// Whether it is always on top right now.
    pub topmost: bool,
    /// Whether it is minimized right now.
    pub minimized: bool,
    /// Current opacity, 100 for an opaque window.
    pub opacity_percent: u8,
    /// The incarnation mark the window carried when it was guarded, if this process recorded
    /// it; `None` otherwise, which no change accepts. Carrying a mark is no claim on it: the
    /// controller that changes the window claims it first (R2-T2-01).
    incarnation: Option<u64>,
}

/// Who a window is: handle, owning process, class, executable and incarnation mark. Every
/// change, journal entry, restore, undo and cleanup is tied to one (T2-01, T2-02).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Identity {
    id: WindowId,
    pid: u32,
    class: String,
    executable: String,
    incarnation: u64,
}

impl Identity {
    /// The identity of a described target.
    ///
    /// # Errors
    /// [`PlatformError::NotVerified`] for a target without an incarnation mark.
    fn of(target: &Target) -> Result<Self, PlatformError> {
        Ok(Self {
            id: target.id,
            pid: target.pid,
            class: target.class.clone(), // the journal's own copy
            executable: target.executable.clone(),
            incarnation: target.incarnation.ok_or(UNMARKED)?,
        })
    }

    /// Whether `facts`, read from this handle, are still this window. The owning process of a
    /// window never changes, so the executable cannot change while the process and the mark
    /// stay the same.
    fn holds(&self, facts: &Facts) -> bool {
        facts.pid == self.pid
            && facts.class == self.class
            && facts.incarnation == Some(self.incarnation)
    }

    /// The window incarnation in the [`MarkerRegistry`]: handle and mark.
    const fn key(&self) -> (isize, u64) {
        (self.id.0, self.incarnation)
    }
}

impl Target {
    /// The window this target stands for.
    pub const fn id(&self) -> WindowId {
        self.id
    }

    /// Canonical identity: handle, owning process, class, executable and incarnation mark.
    ///
    /// # Errors
    /// [`PlatformError::NotVerified`] for a target without an incarnation mark.
    fn identity(&self) -> Result<String, PlatformError> {
        let identity = Identity::of(self)?;
        Ok(format!(
            "window hwnd={:#x} pid={} class={} exe={} incarnation={:#x}",
            identity.id.0, identity.pid, identity.class, identity.executable, identity.incarnation
        ))
    }

    fn operation(&self, kind: &'static str, effect: String) -> Result<Operation, PlatformError> {
        Ok(Operation::new(kind, self.identity()?, effect)?)
    }
}

/// The confirmed operation of [`Session::set_topmost`] on `target`: the preview to show.
///
/// # Errors
/// [`PlatformError::Unconfirmed`] when the target cannot be named canonically.
pub fn topmost_operation(target: &Target, topmost: bool) -> Result<Operation, PlatformError> {
    target.operation(
        "window.set-topmost",
        format!("always on top: {} -> {topmost}", target.topmost),
    )
}

/// The confirmed operation of [`Session::set_opacity`] on `target`.
///
/// # Errors
/// [`PlatformError::Invalid`] for a percent out of range; otherwise as
/// [`topmost_operation`].
pub fn opacity_operation(target: &Target, percent: u8) -> Result<Operation, PlatformError> {
    if !(MIN_OPACITY_PERCENT..=100).contains(&percent) {
        return Err(PlatformError::Invalid("opacity percent"));
    }
    target.operation(
        "window.set-opacity",
        format!("opacity: {}% -> {percent}%", target.opacity_percent),
    )
}

/// The confirmed operation of [`Session::park`] on `target`.
///
/// # Errors
/// As [`topmost_operation`].
pub fn park_operation(target: &Target) -> Result<Operation, PlatformError> {
    target.operation(
        "window.park",
        format!(
            "remember placement and minimize (minimized now: {})",
            target.minimized
        ),
    )
}

/// What a posted minimize or placement asks the window to show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Show {
    /// Minimized: parked.
    Minimized,
    /// Back at this saved placement.
    Placed(Placement),
}

impl Show {
    /// The call that posts it, as named in [`PlatformError::Pending`].
    const fn api(self) -> &'static str {
        match self {
            Self::Minimized => "ShowWindowAsync",
            Self::Placed(_) => "SetWindowPlacement",
        }
    }

    /// Whether the window shows it.
    fn shown(
        self,
        api: &impl WindowApi,
        id: WindowId,
        facts: &Facts,
    ) -> Result<bool, PlatformError> {
        match self {
            Self::Minimized => Ok(facts.minimized),
            Self::Placed(saved) => Ok(!facts.minimized && api.placement(id)?.is_back_at(&saved)),
        }
    }
}

/// Reads a window back until `shown` holds, for a bounded time. The window must still be
/// `identity`.
fn settle(
    api: &impl WindowApi,
    identity: &Identity,
    name: &'static str,
    shown: impl Fn(&Facts) -> Result<bool, PlatformError>,
) -> Result<(), PlatformError> {
    for check in 0..SETTLE_CHECKS {
        if check > 0 {
            api.wait();
        }
        let facts = api.facts(identity.id)?;
        if !identity.holds(&facts) {
            return Err(PlatformError::Target(TargetRefusal::Gone));
        }
        if shown(&facts)? {
            return Ok(());
        }
    }
    Err(PlatformError::Pending(name))
}

/// What the adapter still has to undo on one window: the state from before its first
/// change, one part per kind of change. A part is cleared once its undo is confirmed. The
/// entry also keeps the posted change of each kind the window has not been seen to apply
/// (module comment).
#[derive(Debug)]
struct Entry {
    identity: Identity,
    topmost: Option<bool>,
    layering: Option<Layering>,
    placement: Option<Placement>,
    /// Topmost change posted and not yet seen on the window.
    topmost_posted: Option<bool>,
    /// Minimize or placement posted and not yet seen on the window.
    show_posted: Option<Show>,
}

/// What a restore plan saw of the parts an entry holds: per kind, whether another owner
/// shares its original state (the part is then only handed over) and its generation
/// (R3-T2-02).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct View {
    topmost: Option<(bool, u64)>,
    layering: Option<(bool, u64)>,
    placement: Option<(bool, u64)>,
}

impl View {
    fn of(markers: &MarkerRegistry, entry: &Entry) -> Self {
        let key = entry.identity.key();
        Self {
            topmost: entry.topmost.map(|_| seen(&markers.topmost, key)),
            layering: entry.layering.map(|_| seen(&markers.layering, key)),
            placement: entry.placement.map(|_| seen(&markers.placement, key)),
        }
    }
}

impl Entry {
    const fn new(identity: Identity) -> Self {
        Self {
            identity,
            topmost: None,
            layering: None,
            placement: None,
            topmost_posted: None,
            show_posted: None,
        }
    }

    /// Gives up every part this entry still owes without touching the window: its window is
    /// gone, or the entry ends without that undo (module comment).
    fn give_up(&self, by: u64) {
        let key = self.identity.key();
        let mut markers = markers();
        if self.topmost.is_some() {
            markers.act(Effect::Topmost, key, Act::Leave(by));
        }
        if self.layering.is_some() {
            markers.act(Effect::Layering, key, Act::Leave(by));
        }
        if self.placement.is_some() {
            markers.act(Effect::Placement, key, Act::Leave(by));
        }
    }

    const fn is_empty(&self) -> bool {
        self.topmost.is_none()
            && self.layering.is_none()
            && self.placement.is_none()
            && self.topmost_posted.is_none()
            && self.show_posted.is_none()
    }

    /// Waits, bounded, until the topmost change still on its way shows.
    ///
    /// # Errors
    /// [`PlatformError::Pending`] when it has not shown; it stays recorded.
    fn land_topmost(&mut self, api: &impl WindowApi) -> Result<(), PlatformError> {
        if let Some(topmost) = self.topmost_posted {
            settle(api, &self.identity, "SetWindowPos", |facts| {
                Ok(facts.topmost == topmost)
            })?;
            self.topmost_posted = None;
        }
        Ok(())
    }

    /// Waits, bounded, until the minimize or placement still on its way shows.
    ///
    /// # Errors
    /// [`PlatformError::Pending`] when it has not shown; it stays recorded.
    fn land_show(&mut self, api: &impl WindowApi) -> Result<(), PlatformError> {
        if let Some(show) = self.show_posted {
            let id = self.identity.id;
            settle(api, &self.identity, show.api(), |facts| {
                show.shown(api, id, facts)
            })?;
            self.show_posted = None;
        }
        Ok(())
    }

    /// Posts always-on-top and waits until it shows. A different topmost change still on its
    /// way is waited for first: the window could not tell this one from it (B4a). The same
    /// change is safe to send again.
    ///
    /// # Errors
    /// [`PlatformError::Pending`] when this change, or the earlier one, has not shown within
    /// the bound; in the latter case nothing was sent.
    fn post_topmost(&mut self, api: &impl WindowApi, topmost: bool) -> Result<(), PlatformError> {
        if self.topmost_posted.is_some_and(|posted| posted != topmost) {
            self.land_topmost(api)?;
        }
        api.set_topmost(self.identity.id, topmost)?;
        self.topmost_posted = Some(topmost);
        self.land_topmost(api)
    }

    /// As [`Self::post_topmost`], for a minimize or a placement.
    fn post_show(&mut self, api: &impl WindowApi, show: Show) -> Result<(), PlatformError> {
        if self.show_posted.is_some_and(|posted| posted != show) {
            self.land_show(api)?;
        }
        match show {
            Show::Minimized => api.minimize(self.identity.id)?,
            Show::Placed(placement) => api.set_placement(self.identity.id, &placement)?,
        }
        self.show_posted = Some(show);
        self.land_show(api)
    }

    /// The cleanup's topmost undo. Nothing follows the cleanup, so the undo is sent even
    /// behind a different change that has not shown; it is then reported as pending, since
    /// the window cannot tell the two apart (B4a). The entry ends with the cleanup, so that
    /// second change is not recorded.
    fn undo_topmost_last(
        &mut self,
        api: &impl WindowApi,
        topmost: bool,
    ) -> Result<(), PlatformError> {
        match self.post_topmost(api, topmost) {
            Err(PlatformError::Pending(name)) if self.topmost_posted != Some(topmost) => {
                api.set_topmost(self.identity.id, topmost)?;
                Err(PlatformError::Pending(name))
            }
            other => other,
        }
    }
}

fn listed(list: &[&str], name: &str) -> bool {
    list.iter().any(|entry| entry.eq_ignore_ascii_case(name))
}

fn alpha_of(percent: u8) -> u8 {
    u8::try_from(u16::from(percent) * 255 / 100).unwrap_or(u8::MAX)
}

fn percent_of(layering: Layering) -> u8 {
    match layering {
        Layering::Layered(Layered {
            alpha: Some(alpha), ..
        }) => u8::try_from(u16::from(alpha) * 100 / 255).unwrap_or(100),
        Layering::Layered(_) | Layering::None | Layering::Owner => 100,
    }
}

/// Counts one undo step of a revert. Returns whether the step is done; keeps the first
/// failure in `first`; a window that is gone ends the revert.
fn settled(
    first: &mut Result<(), PlatformError>,
    step: Result<(), PlatformError>,
) -> Result<bool, PlatformError> {
    match step {
        Ok(()) => Ok(true),
        Err(gone @ PlatformError::Target(TargetRefusal::Gone)) => Err(gone),
        Err(error) => {
            if first.is_ok() {
                *first = Err(error);
            }
            Ok(false)
        }
    }
}

/// Changes other applications' windows and puts every change back.
#[derive(Debug)]
pub struct WindowController<A: WindowApi = NativeWindows> {
    api: A,
    triggers: &'static [&'static str],
    journal: Vec<Entry>,
    /// Incarnation marks this controller holds a claim on in the [`MarkerRegistry`], let go
    /// by its cleanup.
    marks: Vec<(WindowId, u64)>,
    /// Who holds a reservation in the [`MarkerRegistry`] (R4); unique in this process.
    id: u64,
}

impl<A: WindowApi> WindowController<A> {
    /// A controller that refuses windows of the `triggers` executables as games.
    pub(super) fn new(api: A, triggers: &'static [&'static str]) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self {
            api,
            triggers,
            journal: Vec::new(),
            marks: Vec::new(),
            id: NEXT.fetch_add(1, Ordering::Relaxed),
        }
    }

    fn inventory(&self) -> Result<Vec<(u32, String)>, PlatformError> {
        self.api.processes().ok_or(PlatformError::Unsupported {
            capability: Capability::WindowControl,
            reason: "the process list cannot be read, so no window owner can be checked",
        })
    }

    /// The target guard: the window's own state, then who owns it.
    fn guard(
        &self,
        processes: &[(u32, String)],
        window: WindowId,
    ) -> Result<Target, PlatformError> {
        let facts = self.api.facts(window)?;
        let refuse = |why| Err(PlatformError::Target(why));
        if facts.pid == self.api.own_pid() {
            return refuse(TargetRefusal::OwnWindow);
        }
        if let Some(why) = facts.refusal {
            return refuse(why);
        }
        let Some((_, executable)) = processes.iter().find(|(pid, _)| *pid == facts.pid) else {
            return refuse(TargetRefusal::UnknownOwner);
        };
        if listed(self.triggers, executable) {
            return refuse(TargetRefusal::Game);
        }
        if listed(PROTECTED_EXECUTABLES, executable) || listed(PROTECTED_CLASSES, &facts.class) {
            return refuse(TargetRefusal::Protected);
        }
        Ok(Target {
            id: window,
            pid: facts.pid,
            executable: executable.clone(), // owned copy for the preview
            class: facts.class,
            title: facts.title,
            topmost: facts.topmost,
            minimized: facts.minimized,
            opacity_percent: percent_of(facts.layering),
            // A value this process did not put there is no identity (R1-T2-01).
            incarnation: facts
                .incarnation
                .filter(|&mark| markers().vouch(window, mark).is_ok()),
        })
    }

    /// The guard, then the incarnation mark: the window is marked (or its mark read) and
    /// guarded again, and the second read must show the same window carrying that mark. The
    /// controller claims the mark until its cleanup.
    fn describe(&mut self, window: WindowId) -> Result<Target, PlatformError> {
        let processes = self.inventory()?;
        let first = self.guard(&processes, window)?;
        let mark = self.api.mark(window)?;
        if mark == 0 {
            return Err(UNMARKED);
        }
        if !self.marks.contains(&(window, mark)) {
            markers().claim(window, mark);
            self.marks.push((window, mark));
        }
        let target = self.guard(&processes, window)?;
        let same = target.pid == first.pid
            && target.class == first.class
            && target.executable == first.executable
            && target.title == first.title;
        if !same || target.incarnation != Some(mark) {
            return Err(UNMARKED);
        }
        Ok(target)
    }

    fn targets(&self) -> Result<Vec<Target>, PlatformError> {
        let processes = self.inventory()?;
        Ok(self
            .api
            .top_level()?
            .into_iter()
            .filter_map(|window| self.guard(&processes, window).ok())
            .collect())
    }

    /// The window is still the incarnation that was described and can still take a change:
    /// same process, class and incarnation mark, so a replacement on the same handle is
    /// refused before anything is sent.
    fn live(&self, target: &Target) -> Result<(Facts, Identity), PlatformError> {
        let identity = Identity::of(target)?;
        let facts = self.api.facts(target.id)?;
        if !identity.holds(&facts) {
            return Err(PlatformError::Target(TargetRefusal::Gone));
        }
        facts
            .refusal
            .map_or(Ok((facts, identity)), |why| Err(PlatformError::Target(why)))
    }

    /// [`Self::live`] for a change, once this controller holds a claim on the target's mark:
    /// the undo it records needs the mark until this controller's cleanup (R2-T2-01). A target
    /// this controller did not describe is claimed here, and only while the registry still
    /// records its mark as Reva's.
    fn own(&mut self, target: &Target) -> Result<(Facts, Identity), PlatformError> {
        let mark = target.incarnation.ok_or(UNMARKED)?;
        if !self.marks.contains(&(target.id, mark)) {
            let mut markers = markers();
            markers.vouch(target.id, mark)?;
            markers.claim(target.id, mark);
            drop(markers);
            self.marks.push((target.id, mark));
        }
        self.live(target)
    }

    /// Takes the journal entry of this window incarnation out of the journal, or starts one.
    fn take_entry(&mut self, identity: Identity) -> Entry {
        match self
            .journal
            .iter()
            .position(|entry| entry.identity == identity)
        {
            Some(index) => self.journal.remove(index),
            None => Entry::new(identity),
        }
    }

    /// Puts an entry back into the journal while it still holds anything.
    fn keep(&mut self, entry: Entry) {
        if !entry.is_empty() {
            self.journal.push(entry);
        }
    }

    fn set_topmost(&mut self, target: &Target, topmost: bool) -> Result<(), PlatformError> {
        let (_, identity) = self.own(target)?;
        #[cfg(test)]
        checkpoint::run("before-reserve-topmost");
        let mut entry = self.take_entry(identity);
        let result = self.change_topmost(&mut entry, target, topmost);
        self.keep(entry);
        result
    }

    /// The topmost change under this controller's reservation (R4, R3-T2-01). A controller
    /// that is not an owner yet joins a recorded original state when it reserves; otherwise
    /// the state to keep is read only after the reservation is taken, so no other
    /// controller's undo can run between that reading and the change.
    fn change_topmost(
        &self,
        entry: &mut Entry,
        target: &Target,
        topmost: bool,
    ) -> Result<(), PlatformError> {
        let key = entry.identity.key();
        let joining = entry.topmost.is_none();
        let (generation, joined) = reserve(&mut markers().topmost, key, self.id, joining)?;
        let _hold = Hold {
            effect: Effect::Topmost,
            key,
            busy: Busy::Changing {
                by: self.id,
                generation,
            },
        };
        if joined.is_some() {
            entry.topmost = joined;
        }
        #[cfg(test)]
        checkpoint::run("reserved-topmost");
        let facts = self.live(target)?.0;
        if entry.topmost.is_none() {
            entry.topmost = Some(found(&mut markers().topmost, key, facts.topmost));
        }
        entry.post_topmost(&self.api, topmost)
    }

    fn set_opacity(&mut self, target: &Target, percent: u8) -> Result<(), PlatformError> {
        if !(MIN_OPACITY_PERCENT..=100).contains(&percent) {
            return Err(PlatformError::Invalid("opacity percent"));
        }
        let (_, identity) = self.own(target)?;
        #[cfg(test)]
        checkpoint::run("before-reserve-layering");
        let mut entry = self.take_entry(identity);
        let result = self.change_layering(&mut entry, target, percent);
        self.keep(entry);
        result
    }

    /// As [`Self::change_topmost`], for the opacity: the layering refusal and the new
    /// layering come from readings taken under the reservation.
    fn change_layering(
        &self,
        entry: &mut Entry,
        target: &Target,
        percent: u8,
    ) -> Result<(), PlatformError> {
        let key = entry.identity.key();
        let joining = entry.layering.is_none();
        let (generation, joined) = reserve(&mut markers().layering, key, self.id, joining)?;
        let _hold = Hold {
            effect: Effect::Layering,
            key,
            busy: Busy::Changing {
                by: self.id,
                generation,
            },
        };
        if joined.is_some() {
            entry.layering = joined;
        }
        #[cfg(test)]
        checkpoint::run("reserved-layering");
        let facts = self.live(target)?.0;
        if facts.layering == Layering::Owner {
            // Sole owner after a handoff: the part stays for a later restore (R4-T2-01).
            if joined.is_some() && markers().act(Effect::Layering, key, Act::Unjoin(self.id)) {
                entry.layering = None;
            }
            return Err(PlatformError::Target(TargetRefusal::LayeredByOwner));
        }
        if entry.layering.is_none() {
            entry.layering = Some(found(&mut markers().layering, key, facts.layering));
        }
        let alpha = Some(alpha_of(percent));
        let wanted = match entry.layering.unwrap_or(facts.layering) {
            // Full opacity on a window that was not layered removes the layering again.
            Layering::None if percent == 100 => Layering::None,
            Layering::None => Layering::Layered(Layered { alpha, key: None }),
            // The application's color key stays; only the alpha is Reva's.
            Layering::Layered(layered) => Layering::Layered(Layered {
                alpha,
                key: layered.key,
            }),
            Layering::Owner => return Err(PlatformError::Target(TargetRefusal::LayeredByOwner)),
        };
        self.api.set_layering(target.id, wanted)
    }

    fn park(&mut self, target: &Target) -> Result<(), PlatformError> {
        let (_, identity) = self.own(target)?;
        let mut entry = self.take_entry(identity);
        // A placement still on its way would bring the window back after it read as parked.
        let result = entry.land_show(&self.api).and_then(|()| {
            #[cfg(test)]
            checkpoint::run("before-reserve-placement");
            self.change_placement(&mut entry, target)
        });
        self.keep(entry);
        result
    }

    /// As [`Self::change_topmost`], for parking: whether the window is minimized already and
    /// the placement to keep are read under the reservation.
    fn change_placement(&self, entry: &mut Entry, target: &Target) -> Result<(), PlatformError> {
        let key = entry.identity.key();
        let joining = entry.placement.is_none();
        let (generation, joined) = reserve(&mut markers().placement, key, self.id, joining)?;
        let _hold = Hold {
            effect: Effect::Placement,
            key,
            busy: Busy::Changing {
                by: self.id,
                generation,
            },
        };
        if joined.is_some() {
            entry.placement = joined;
        }
        #[cfg(test)]
        checkpoint::run("reserved-placement");
        if self.live(target)?.0.minimized {
            // Sole owner after a handoff: the part stays for a later restore (R4-T2-01).
            if joined.is_some() && markers().act(Effect::Placement, key, Act::Unjoin(self.id)) {
                entry.placement = None;
            }
            return Ok(());
        }
        if entry.placement.is_none() {
            let now = self.api.placement(target.id)?;
            entry.placement = Some(found(&mut markers().placement, key, now));
        }
        entry.post_show(&self.api, Show::Minimized)
    }

    /// Undoes what `entry` still holds and clears each part whose undo is confirmed. A
    /// restore also brings a parked window back. The cleanup does not (module comment), but
    /// waits for a minimize or placement still on its way, and sends its topmost undo even
    /// behind a change that has not shown.
    ///
    /// Every part is decided in one step under the registry lock (R4): checked against the
    /// approved `plan` of a restore first, then handed over to another owner or reserved for
    /// its undo ([`Self::part`]).
    ///
    /// # Errors
    /// [`TargetRefusal::Gone`] when the window is gone, or the handle now shows another
    /// process, class or incarnation: nothing is sent and nothing is left to undo.
    /// [`ConfirmationError::Mismatch`] when the shared parts are no longer as `plan` saw them:
    /// nothing is sent and nothing changes. Otherwise the first part that failed, is still
    /// pending, was refused, or (in a restore) was superseded; it stays in the entry, the
    /// other parts are still tried.
    fn revert(
        &self,
        entry: &mut Entry,
        cleanup: bool,
        plan: Option<&View>,
    ) -> Result<(), PlatformError> {
        // A replacement window must never receive another window's old state (T2-02).
        if !entry.identity.holds(&self.api.facts(entry.identity.id)?) {
            return Err(PlatformError::Target(TargetRefusal::Gone));
        }
        let key = entry.identity.key();
        let [layering, topmost, placement] = {
            let mut markers = markers();
            if plan.is_some_and(|plan| *plan != View::of(&markers, entry)) {
                return Err(ConfirmationError::Mismatch.into());
            }
            [
                entry
                    .layering
                    .map(|state| decide(&mut markers.layering, key, self.id, state)),
                entry
                    .topmost
                    .map(|state| decide(&mut markers.topmost, key, self.id, state)),
                entry
                    .placement
                    .filter(|_| !cleanup)
                    .map(|state| decide(&mut markers.placement, key, self.id, state)),
            ]
        };
        // A part handed over is the other owner's now (R2-T2-02).
        if matches!(layering, Some(Decision::HandOver)) {
            entry.layering = None;
        }
        if matches!(topmost, Some(Decision::HandOver)) {
            entry.topmost = None;
            entry.topmost_posted = None;
        }
        if matches!(placement, Some(Decision::HandOver)) {
            entry.placement = None;
            entry.show_posted = None;
        }
        let id = entry.identity.id;
        let mut first = Ok(());
        if let Some(original) = entry.layering
            && self.part(&mut first, cleanup, Effect::Layering, key, layering, || {
                self.api.set_layering(id, original)
            })?
        {
            entry.layering = None;
        }
        if let Some(original) = entry.topmost {
            let done = self.part(&mut first, cleanup, Effect::Topmost, key, topmost, || {
                if cleanup {
                    entry.undo_topmost_last(&self.api, original)
                } else {
                    entry.post_topmost(&self.api, original)
                }
            })?;
            if done {
                entry.topmost = None;
                entry.topmost_posted = None;
            }
        }
        if cleanup {
            // Parking stays, but a change still on its way would land after the cleanup.
            settled(&mut first, entry.land_show(&self.api))?;
        } else if let Some(original) = entry.placement {
            let done = self.part(
                &mut first,
                cleanup,
                Effect::Placement,
                key,
                placement,
                || entry.post_show(&self.api, Show::Placed(original)),
            )?;
            if done {
                entry.placement = None;
                entry.show_posted = None;
            }
        }
        first
    }

    /// The undo of one part that [`decide`] reserved (R3-T2-03), or nothing for a part that
    /// was refused. Returns whether the part is done.
    ///
    /// A change of another controller that reserved this kind before the undo started to
    /// apply superseded it and made that controller an owner. A restore keeps the part and
    /// reports [`ConfirmationError::Mismatch`], since it would not do what was approved. The
    /// cleanup decides again under the registry lock ([`superseded`], R4-T2-02): it hands the
    /// part over without touching the window only while another owner still owes the
    /// original state; when that change reversed its join meanwhile, the cleanup applies the
    /// undo itself, or keeps the part when another controller holds this kind. Once
    /// applying, no change can start until the undo is confirmed or has failed; a failed or
    /// pending undo keeps the part, its original state and the retry.
    ///
    /// # Errors
    /// [`TargetRefusal::Gone`] when the window went away during the undo.
    fn part(
        &self,
        first: &mut Result<(), PlatformError>,
        cleanup: bool,
        effect: Effect,
        key: (isize, u64),
        decision: Option<Decision>,
        undo: impl FnOnce() -> Result<(), PlatformError>,
    ) -> Result<bool, PlatformError> {
        let busy = match decision {
            Some(Decision::Undo(busy)) => busy,
            Some(Decision::HandOver) => return Ok(true),
            Some(Decision::Refused) | None => {
                if first.is_ok() {
                    *first = Err(BUSY);
                }
                return Ok(false);
            }
        };
        let mut hold = Hold { effect, key, busy };
        #[cfg(test)]
        checkpoint::run(point(
            effect,
            ["undo-topmost", "undo-layering", "undo-placement"],
        ));
        if !hold.apply() {
            if !cleanup {
                if first.is_ok() {
                    *first = Err(ConfirmationError::Mismatch.into());
                }
                return Ok(false);
            }
            let again = markers().superseded(effect, key, self.id);
            match again {
                Decision::HandOver => return Ok(true),
                Decision::Undo(applying) => hold.busy = applying,
                Decision::Refused => {
                    if first.is_ok() {
                        *first = Err(BUSY);
                    }
                    return Ok(false);
                }
            }
        }
        #[cfg(test)]
        checkpoint::run(point(
            effect,
            [
                "applying-topmost",
                "applying-layering",
                "applying-placement",
            ],
        ));
        let done = settled(first, undo())?;
        if done {
            hold.commit();
        }
        Ok(done)
    }

    /// What [`Self::restore`] would do on `target`, read from the journal and from the shared
    /// original states, with the view of the shared parts it rests on: the confirmed
    /// operation of a restore. A part another controller still owes is only given up, so the
    /// plan names it; it also names each part's generation, so a change or an undo of another
    /// controller since makes it another operation (R3-T2-02).
    fn planned(&self, target: &Target) -> Result<(Operation, Option<View>), PlatformError> {
        let identity = Identity::of(target)?;
        let Some(entry) = self.journal.iter().find(|entry| entry.identity == identity) else {
            let effect = "nothing recorded to put back".to_owned();
            return Ok((target.operation("window.restore", effect)?, None));
        };
        let view = View::of(&markers(), entry);
        let left = |seen: Option<(bool, u64)>| seen.is_some_and(|(shared, _)| shared);
        let generation = |seen: Option<(bool, u64)>| seen.map(|(_, generation)| generation);
        let effect = format!(
            "put back topmost={:?} layering={:?} placement={:?}; \
             left to other controllers: topmost={} layering={} placement={}; \
             generations: topmost={:?} layering={:?} placement={:?}",
            entry.topmost,
            entry.layering,
            entry.placement,
            left(view.topmost),
            left(view.layering),
            left(view.placement),
            generation(view.topmost),
            generation(view.layering),
            generation(view.placement),
        );
        Ok((target.operation("window.restore", effect)?, Some(view)))
    }

    fn restore_plan(&self, target: &Target) -> Result<Operation, PlatformError> {
        self.planned(target).map(|(operation, _)| operation)
    }

    fn restore(&mut self, target: &Target) -> Result<(), PlatformError> {
        self.restore_as(target, None)
    }

    /// [`Self::restore`], held to the view of an approved `plan` when there is one.
    fn restore_as(&mut self, target: &Target, plan: Option<&View>) -> Result<(), PlatformError> {
        let identity = Identity::of(target)?;
        let Some(index) = self
            .journal
            .iter()
            .position(|entry| entry.identity == identity)
        else {
            return Ok(());
        };
        let mut entry = self.journal.remove(index);
        let result = self.revert(&mut entry, false, plan);
        // What is not confirmed undone stays for a retry and for the final cleanup; a window
        // that is gone, or is now another incarnation, gets nothing and needs nothing.
        if result == Err(PlatformError::Target(TargetRefusal::Gone)) {
            entry.give_up(self.id);
        } else {
            self.keep(entry);
        }
        result
    }

    /// Cleanup of the adapter: opacity and topmost go back on every touched window that
    /// still exists. Unconfirmed when an undo failed or is still pending, or when a change
    /// the adapter posted has not shown yet. Such an entry stays in the journal, so calling
    /// this again tries exactly what is left (D-071). An entry whose window is now another
    /// incarnation is dropped without touching that window; the other entries still run. A
    /// part another controller still owes is given up and left to that controller (R2-T2-02).
    ///
    /// Then this controller lets go of the incarnation marks of windows it has nothing left
    /// to undo on; a mark no other controller needs comes off its window. A mark that cannot
    /// be removed stays in `marks` for the next call and makes the cleanup unconfirmed
    /// (R1-T2-03). Marks of windows still in the journal stay, so a retry can still recognize
    /// them.
    fn undo_all(&mut self) -> Completion {
        let mut completion = Completion::Confirmed;
        for mut entry in std::mem::take(&mut self.journal) {
            match self.revert(&mut entry, true, None) {
                // What is left (the parking, or every part of a window that is gone) ends here.
                Ok(()) | Err(PlatformError::Target(TargetRefusal::Gone)) => entry.give_up(self.id),
                Err(error) => {
                    eprintln!("window state not restored: {error}");
                    completion = Completion::Unconfirmed;
                    self.journal.push(entry);
                }
            }
        }
        for (id, mark) in std::mem::take(&mut self.marks) {
            let pending = self
                .journal
                .iter()
                .any(|entry| entry.identity.id == id && entry.identity.incarnation == mark);
            if pending {
                self.marks.push((id, mark));
            } else if let Err(error) = self.let_go(id, mark) {
                eprintln!("a window incarnation mark was not removed: {error}");
                completion = Completion::Unconfirmed;
                self.marks.push((id, mark));
            }
        }
        completion
    }

    /// Gives up this controller's claim on a mark. The last claim takes the mark off its
    /// window; a window that is gone took the mark with it.
    ///
    /// # Errors
    /// The failed removal. The claim is then taken again, so the mark stays owned.
    fn let_go(&self, id: WindowId, mark: u64) -> Result<(), PlatformError> {
        if !markers().release(id, mark) {
            return Ok(());
        }
        match self.api.unmark(id, mark) {
            Ok(()) | Err(PlatformError::Target(TargetRefusal::Gone)) => {
                markers().forget(id, mark);
                Ok(())
            }
            Err(error) => {
                markers().claim(id, mark);
                Err(error)
            }
        }
    }
}

impl<A: WindowApi> Drop for WindowController<A> {
    /// The same cleanup when the controller is dropped outside a session. In a session the
    /// last handle can be the core's cancel callback, for example once a cleanup is given up
    /// as abandoned; the core counts that drop as cleanup, so Host Exit waits for this undo
    /// (D-075).
    ///
    /// A mark that still could not be removed loses this controller's claim and stays
    /// recorded as Reva's: the next controller that describes the window takes it over. An
    /// undo still owed is given up, so another owner of that original state puts it back; no
    /// controller is left to retry it (module comment).
    fn drop(&mut self) {
        self.undo_all();
        for entry in self.journal.drain(..) {
            entry.give_up(self.id);
        }
        let mut markers = markers();
        for (id, mark) in self.marks.drain(..) {
            markers.release(id, mark);
        }
    }
}

impl<A: WindowApi + 'static> Adapter for WindowController<A> {
    const CAPABILITY: Capability = Capability::WindowControl;

    fn release(&mut self) -> Completion {
        self.undo_all()
    }
}

impl<A: WindowApi + 'static> Session<WindowController<A>> {
    /// Every window that passes the target guard, for the picker.
    ///
    /// # Errors
    /// Returns [`PlatformError::Stopped`] after policy stopped the adapter,
    /// [`PlatformError::Unsupported`] when window owners cannot be checked and
    /// [`PlatformError::Os`] when the enumeration fails.
    pub fn targets(&self) -> Result<Vec<Target>, PlatformError> {
        self.with(|controller| controller.targets())
    }

    /// Runs the target guard on one window, makes sure of its incarnation mark, claims it for
    /// this session, and returns its preview. A target of the picker list, or of another
    /// session, is changed only if it carries a mark this process still records; the change
    /// then claims it for this session first.
    ///
    /// # Errors
    /// Returns [`PlatformError::Target`] with the reason the window is refused,
    /// [`PlatformError::Os`] or [`PlatformError::NotVerified`] when the window cannot be
    /// marked; otherwise as [`Self::targets`].
    pub fn describe(&self, window: WindowId) -> Result<Target, PlatformError> {
        self.with(|controller| controller.describe(window))
    }

    /// The confirmed operation of [`Self::restore`]: what the journal would put back on the
    /// target right now.
    ///
    /// # Errors
    /// [`PlatformError::Stopped`] after policy stopped the adapter.
    pub fn restore_operation(&self, target: &Target) -> Result<Operation, PlatformError> {
        self.with(|controller| controller.restore_plan(target))
    }

    /// Sets or clears always-on-top on the target only, with `ticket` for exactly
    /// [`topmost_operation`] of the same target and value. `Ok` means the window shows it.
    ///
    /// # Errors
    /// Returns [`PlatformError::Unconfirmed`] when the ticket does not admit this operation,
    /// [`PlatformError::Target`] when the window changed since it was described,
    /// [`PlatformError::Os`] when the OS refuses, for example for an elevated window, and
    /// [`PlatformError::Pending`] when the window has not applied it within the wait bound.
    /// `Pending` also means that an earlier, different change of the same kind has not shown
    /// yet: then nothing new was sent. Calling again later sends it once that one showed.
    pub fn set_topmost(
        &self,
        ticket: Ticket<'_>,
        target: &Target,
        topmost: bool,
    ) -> Result<(), PlatformError> {
        let operation = topmost_operation(target, topmost)?;
        self.confirmed(ticket, &operation, |controller| {
            controller.set_topmost(target, topmost)
        })
    }

    /// Sets the opacity of the target only, [`MIN_OPACITY_PERCENT`] to 100, with a ticket for
    /// [`opacity_operation`]. A color key the application set stays.
    ///
    /// # Errors
    /// As [`Self::set_topmost`], plus [`PlatformError::Invalid`] for a percent out of range
    /// and [`PlatformError::NotVerified`] when the new layering does not read back.
    pub fn set_opacity(
        &self,
        ticket: Ticket<'_>,
        target: &Target,
        percent: u8,
    ) -> Result<(), PlatformError> {
        let operation = opacity_operation(target, percent)?;
        self.confirmed(ticket, &operation, |controller| {
            controller.set_opacity(target, percent)
        })
    }

    /// Parks the target: remembers its placement and minimizes it. Needs a ticket for
    /// [`park_operation`].
    ///
    /// # Errors
    /// As [`Self::set_topmost`].
    pub fn park(&self, ticket: Ticket<'_>, target: &Target) -> Result<(), PlatformError> {
        let operation = park_operation(target)?;
        self.confirmed(ticket, &operation, |controller| controller.park(target))
    }

    /// Undoes everything this adapter did to the target: opacity, topmost and parking. A
    /// parked window counts as restored once it shows the placement from before parking.
    /// Needs a ticket for [`Self::restore_operation`]. When the journal, which parts another
    /// session still owes, or the generation of a shared part changed between the preview and
    /// the moment the restore decides its parts, nothing is put back and nothing changes
    /// (`Mismatch`). A part another session still owes is only given up: the window keeps
    /// that session's change, and the last session to give it up puts the original state
    /// back.
    ///
    /// # Errors
    /// As [`Self::set_topmost`], plus [`PlatformError::Unavailable`] while another session
    /// holds a part, and `Mismatch` when another session's change superseded the undo of a
    /// part before it was applied. Whatever is not confirmed undone stays recorded: a retry
    /// tries it again, and the adapter's cleanup does too. A target that is gone is
    /// [`TargetRefusal::Gone`] and leaves nothing recorded.
    pub fn restore(&self, ticket: Ticket<'_>, target: &Target) -> Result<(), PlatformError> {
        let operation = self.restore_operation(target)?;
        self.confirmed(ticket, &operation, |controller| {
            // The journal and the shared parts are read again under the session lock that
            // admits the call; the revert checks the shared parts once more in the same step
            // that decides them, since another session does not take this lock (R3-T2-02).
            let (plan, view) = controller.planned(target)?;
            if plan != operation {
                return Err(ConfirmationError::Mismatch.into());
            }
            #[cfg(test)]
            checkpoint::run("approved-restore");
            controller.restore_as(target, view.as_ref())
        })
    }
}

/// Opens window control for an authorized action. The feature must belong to the window
/// service and declare `windows_system_control`.
///
/// # Errors
/// See [`session::open`].
pub fn open(
    core: &AppCore,
    action: &AuthorizedAction,
) -> Result<Session<WindowController>, PlatformError> {
    session::open(core, action, || {
        Ok(WindowController::new(
            NativeWindows::new(),
            DEFAULT_TRIGGERS,
        ))
    })
}

/// Test barrier for the race the second read cannot see (R2): a hook installed on a thread
/// runs once, right before that thread's next `RemovePropW` of a mark, after the read that
/// found the mark still there.
#[cfg(test)]
mod before_remove {
    use std::cell::RefCell;

    type Hook = Box<dyn FnOnce()>;

    thread_local! {
        static HOOK: RefCell<Option<Hook>> = RefCell::new(None);
    }

    /// Runs `hook` once, at this thread's next mark removal.
    pub fn install(hook: impl FnOnce() + 'static) {
        HOOK.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
    }

    pub(super) fn run() {
        if let Some(hook) = HOOK.with(|slot| slot.borrow_mut().take()) {
            hook();
        }
    }
}

#[cfg(test)]
mod tests;
