//! WIN-001 and WIN-002 at the adapter level: the target guard, "only the chosen window",
//! and putting everything back.
//!
//! The window manager is a fake, except in the `plt_native_` tests (windows of this test
//! process, and a read-only walk over the real desktop) and the ignored `plt_host_` test,
//! which changes a window of a helper process it starts itself. The fake models posted
//! changes: they reach the window at once, after a number of waits, or not until the test
//! delivers them, and always in the order they were posted.

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Barrier, Mutex, MutexGuard, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context as _, ensure};
use windows::Win32::Foundation::{HANDLE, LPARAM, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, DispatchMessageW, GetMessageW, MSG, PostThreadMessageW,
    RemovePropW, SetPropW, TranslateMessage, WM_APP, WM_QUIT, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_POPUP, WS_VISIBLE,
};
use windows::core::w;

use super::{
    Facts, Layered, Layering, MIN_OPACITY_PERCENT, NativeWindows, PROTECTED_CLASSES, Placement,
    Target, TargetRefusal, WindowApi, WindowController, WindowId, set_layered,
};
use crate::domain::feature::PermissionKind;
use crate::platform::windows::PlatformError;
use crate::platform::windows::compat::Capability;
use crate::platform::windows::session::tests::{Bench, WINDOW_FEATURE};
use crate::platform::windows::session::{self, Completion, Session};
use crate::policy::action_confirmation::{ConfirmationError, Ticket};
use crate::policy::leases::{ABANDON_AFTER, Cleanup};
use crate::policy::safe_mode::{DEFAULT_TRIGGERS, POLL_INTERVAL, STALE_AFTER};
use crate::registry::{DispatchError, DispatchFeatureRequest};

const OWN_PID: u32 = 4242;
const NOTEPAD: WindowId = WindowId(0x10);
const EDITOR: WindowId = WindowId(0x20);
const ACCESS_DENIED: PlatformError = PlatformError::Os {
    api: "SetLayeredWindowAttributes",
    code: -2_147_024_891,
};
const TOPMOST_DENIED: PlatformError = PlatformError::Os {
    api: "SetWindowPos",
    code: -2_147_024_891,
};
const UNMARK_DENIED: PlatformError = PlatformError::Os {
    api: "RemovePropW",
    code: -2_147_024_891,
};
const WAIT: Duration = Duration::from_secs(5);

const fn alpha(value: u8) -> Layering {
    Layering::Layered(Layered {
        alpha: Some(value),
        key: None,
    })
}

const fn key(color: u32) -> Layering {
    Layering::Layered(Layered {
        alpha: None,
        key: Some(color),
    })
}

const fn alpha_and_key(value: u8, color: u32) -> Layering {
    Layering::Layered(Layered {
        alpha: Some(value),
        key: Some(color),
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FakeWindow {
    facts: Facts,
    placement: Placement,
}

/// When a posted change reaches its window.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Pump {
    /// At once, as for a window of a thread that answers immediately.
    #[default]
    Immediate,
    /// After this many waits of the adapter.
    After(usize),
    /// Not until the test delivers it: the owning thread is busy.
    Stalled,
}

#[derive(Debug, Clone, Copy)]
enum Posted {
    Topmost(bool),
    Minimize,
    Placement(Placement),
}

#[derive(Debug, Default)]
struct Desktop {
    windows: BTreeMap<isize, FakeWindow>,
    processes: Option<Vec<(u32, String)>>,
    /// Every call that changes a window, in order.
    changes: Vec<String>,
    /// Layering changes are refused by the OS (an elevated target, for example).
    layering_denied: bool,
    /// Topmost changes are refused by the OS.
    topmost_denied: bool,
    pump: Pump,
    posted: Vec<(isize, Posted)>,
    waits: usize,
    /// A window that closes at the adapter's next wait.
    vanish: Option<isize>,
    /// The application moves this window at the adapter's next wait, after the posted
    /// changes that wait delivers.
    moves: Option<(isize, Placement)>,
    /// The adapter's next wait announces itself on the sender and blocks until the test
    /// sends on the other end (bounded by [`WAIT`]).
    hold: Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>,
    /// The OS refuses incarnation marks (UIPI, for example).
    mark_denied: bool,
    /// Every mark removal asked for, in order: window and mark.
    unmarked: Vec<(isize, u64)>,
    /// How many more removals of an incarnation mark the OS refuses.
    unmark_refusals: usize,
}

impl Desktop {
    fn apply(&mut self, id: isize, posted: Posted) {
        if let Some(window) = self.windows.get_mut(&id) {
            match posted {
                Posted::Topmost(topmost) => window.facts.topmost = topmost,
                Posted::Minimize => window.facts.minimized = true,
                Posted::Placement(placement) => {
                    window.placement = placement;
                    window.facts.minimized = false;
                }
            }
        }
    }

    fn deliver(&mut self) {
        for (id, posted) in std::mem::take(&mut self.posted) {
            self.apply(id, posted);
        }
    }
}

#[derive(Debug, Clone, Default)]
struct FakeWindows(Arc<Mutex<Desktop>>);

fn placement(left: i32) -> Placement {
    Placement {
        show: 1,
        min: (-1, -1),
        max: (-1, -1),
        normal: (left, 50, left + 800, 650),
    }
}

/// A fresh window: every call is a new window object, which carries no incarnation mark, as
/// a replacement window on a reused handle would not (T2-01).
fn window(pid: u32, class: &str) -> FakeWindow {
    FakeWindow {
        facts: Facts {
            pid,
            class: class.to_owned(),
            title: format!("window of {pid}"),
            refusal: None,
            minimized: false,
            topmost: false,
            layering: Layering::None,
            incarnation: None,
        },
        placement: placement(100),
    }
}

impl FakeWindows {
    /// A desktop with two ordinary application windows.
    fn desktop() -> Self {
        let fake = Self::default();
        {
            let mut desktop = fake.desktop_mut();
            desktop.processes = Some(vec![
                (OWN_PID, "reva.exe".to_owned()),
                (10, "notepad.exe".to_owned()),
                (20, "Code.exe".to_owned()),
            ]);
            desktop.windows.insert(NOTEPAD.0, window(10, "Notepad"));
            desktop
                .windows
                .insert(EDITOR.0, window(20, "Chrome_WidgetWin_1"));
        }
        fake
    }

    fn desktop_mut(&self) -> MutexGuard<'_, Desktop> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Adds a window owned by `executable`.
    fn add(&self, id: isize, pid: u32, executable: &str, class: &str) -> WindowId {
        let mut desktop = self.desktop_mut();
        if let Some(processes) = desktop.processes.as_mut() {
            processes.push((pid, executable.to_owned()));
        }
        desktop.windows.insert(id, window(pid, class));
        drop(desktop);
        WindowId(id)
    }

    fn edit(&self, id: WindowId, edit: impl FnOnce(&mut FakeWindow)) -> anyhow::Result<()> {
        edit(
            self.desktop_mut()
                .windows
                .get_mut(&id.0)
                .context("the window exists")?,
        );
        Ok(())
    }

    fn state(&self, id: WindowId) -> anyhow::Result<FakeWindow> {
        self.desktop_mut()
            .windows
            .get(&id.0)
            .cloned()
            .context("the window exists")
    }

    fn changes(&self) -> Vec<String> {
        self.desktop_mut().changes.clone()
    }

    fn pump(&self, pump: Pump) {
        self.desktop_mut().pump = pump;
    }

    /// The busy thread gets to its queue: every posted change lands.
    fn deliver(&self) {
        self.desktop_mut().deliver();
    }

    /// The busy thread handles only the oldest change in its queue.
    fn deliver_one(&self) {
        let mut desktop = self.desktop_mut();
        if !desktop.posted.is_empty() {
            let (id, posted) = desktop.posted.remove(0);
            desktop.apply(id, posted);
        }
    }

    fn post(&self, id: WindowId, name: &str, posted: Posted) -> Result<(), PlatformError> {
        let mut desktop = self.desktop_mut();
        desktop.changes.push(format!("{name}:{:#x}", id.0));
        if !desktop.windows.contains_key(&id.0) {
            return Err(PlatformError::Target(TargetRefusal::Gone));
        }
        if desktop.pump == Pump::Immediate {
            desktop.apply(id.0, posted);
        } else {
            desktop.posted.push((id.0, posted));
        }
        drop(desktop);
        Ok(())
    }
}

impl WindowApi for FakeWindows {
    fn own_pid(&self) -> u32 {
        OWN_PID
    }

    fn processes(&self) -> Option<Vec<(u32, String)>> {
        self.desktop_mut().processes.clone()
    }

    fn top_level(&self) -> Result<Vec<WindowId>, PlatformError> {
        Ok(self
            .desktop_mut()
            .windows
            .keys()
            .map(|&id| WindowId(id))
            .collect())
    }

    fn facts(&self, id: WindowId) -> Result<Facts, PlatformError> {
        self.desktop_mut()
            .windows
            .get(&id.0)
            .map(|window| window.facts.clone())
            .ok_or(PlatformError::Target(TargetRefusal::Gone))
    }

    fn placement(&self, id: WindowId) -> Result<Placement, PlatformError> {
        self.desktop_mut()
            .windows
            .get(&id.0)
            .map(|window| window.placement)
            .ok_or(PlatformError::Target(TargetRefusal::Gone))
    }

    fn set_placement(&self, id: WindowId, placement: &Placement) -> Result<(), PlatformError> {
        self.post(id, "placement", Posted::Placement(*placement))
    }

    fn minimize(&self, id: WindowId) -> Result<(), PlatformError> {
        self.post(id, "minimize", Posted::Minimize)
    }

    fn set_topmost(&self, id: WindowId, topmost: bool) -> Result<(), PlatformError> {
        if self.desktop_mut().topmost_denied {
            self.desktop_mut()
                .changes
                .push(format!("topmost-denied:{:#x}", id.0));
            return Err(TOPMOST_DENIED);
        }
        self.post(id, "topmost", Posted::Topmost(topmost))
    }

    fn set_layering(&self, id: WindowId, layering: Layering) -> Result<(), PlatformError> {
        let mut desktop = self.desktop_mut();
        if desktop.layering_denied {
            desktop.changes.push(format!("alpha-denied:{:#x}", id.0));
            return Err(ACCESS_DENIED);
        }
        desktop.changes.push(format!("alpha:{:#x}", id.0));
        desktop
            .windows
            .get_mut(&id.0)
            .map(|window| window.facts.layering = layering)
            .ok_or(PlatformError::Target(TargetRefusal::Gone))
    }

    fn wait(&self) {
        let hold = self.desktop_mut().hold.take();
        if let Some((entered, resume)) = hold {
            let _ = entered.send(());
            let _ = resume.recv_timeout(WAIT);
        }
        let mut desktop = self.desktop_mut();
        desktop.waits += 1;
        if let Some(id) = desktop.vanish.take() {
            desktop.windows.remove(&id);
        }
        if let Pump::After(left) = desktop.pump {
            if left <= 1 {
                desktop.pump = Pump::Immediate;
                desktop.deliver();
            } else {
                desktop.pump = Pump::After(left - 1);
            }
        }
        if let Some((id, placement)) = desktop.moves.take()
            && let Some(window) = desktop.windows.get_mut(&id)
        {
            window.placement = placement;
        }
    }

    fn mark(&self, id: WindowId) -> Result<u64, PlatformError> {
        // Far from the small values a test may force, and never the same twice.
        static NEXT: AtomicU64 = AtomicU64::new(1 << 32);
        let mut desktop = self.desktop_mut();
        let denied = desktop.mark_denied;
        let marked = desktop
            .windows
            .get_mut(&id.0)
            .map(|target| match target.facts.incarnation {
                Some(mark) => Ok(mark),
                None if denied => Err(ACCESS_DENIED),
                None => {
                    let mark = NEXT.fetch_add(1, Ordering::Relaxed);
                    target.facts.incarnation = Some(mark);
                    Ok(mark)
                }
            });
        drop(desktop);
        marked.unwrap_or(Err(PlatformError::Target(TargetRefusal::Gone)))
    }

    /// As the native backend: the mark comes off the window if it still carries that mark.
    fn unmark(&self, id: WindowId, mark: u64) -> Result<(), PlatformError> {
        let mut desktop = self.desktop_mut();
        desktop.unmarked.push((id.0, mark));
        if desktop.unmark_refusals > 0 {
            desktop.unmark_refusals -= 1;
            return Err(UNMARK_DENIED);
        }
        if let Some(window) = desktop.windows.get_mut(&id.0)
            && window.facts.incarnation == Some(mark)
        {
            window.facts.incarnation = None;
        }
        drop(desktop);
        Ok(())
    }
}

type Controller = WindowController<FakeWindows>;
/// One way policy stops the adapter.
type Stop = fn(&Bench) -> anyhow::Result<()>;

fn controller(fake: &FakeWindows) -> Controller {
    // The controller's own handle to the shared fake desktop.
    WindowController::new(fake.clone(), DEFAULT_TRIGGERS)
}

fn open_fake(bench: &Bench, fake: &FakeWindows) -> anyhow::Result<Session<Controller>> {
    let api = fake.clone(); // the adapter's handle to the shared fake desktop
    Ok(session::open(
        &bench.core,
        &bench.token(WINDOW_FEATURE)?,
        || Ok(WindowController::new(api, DEFAULT_TRIGGERS)),
    )?)
}

fn refusal_of(result: &Result<Target, PlatformError>) -> Option<TargetRefusal> {
    match result {
        Err(PlatformError::Target(why)) => Some(*why),
        _ => None,
    }
}

#[test]
fn win_002_the_guard_refuses_game_system_shell_and_own_windows() -> anyhow::Result<()> {
    let fake = FakeWindows::desktop();
    let trigger = DEFAULT_TRIGGERS
        .first()
        .context("a trigger is configured")?;
    let own = fake.add(0x30, OWN_PID, "reva.exe", "ordinary");
    let game = fake.add(0x31, 31, &trigger.to_ascii_uppercase(), "UnrealWindow");
    let system = fake.add(0x32, 32, "CSRSS.EXE", "ordinary");
    let sign_in = fake.add(0x33, 33, "LogonUI.exe", "ordinary");
    let rescue = fake.add(0x34, 34, "taskmgr.exe", "TaskManagerWindow");
    let taskbar = fake.add(0x35, 35, "explorer.exe", "Shell_TrayWnd");
    let desktop = fake.add(0x36, 35, "explorer.exe", "Progman");
    let explorer = fake.add(0x37, 35, "explorer.exe", "CabinetWClass");
    let hidden = fake.add(0x38, 38, "helper.exe", "ordinary");
    let child = fake.add(0x39, 39, "helper2.exe", "ordinary");
    let hung = fake.add(0x3a, 40, "frozen.exe", "ordinary");
    fake.edit(hidden, |window| {
        window.facts.refusal = Some(TargetRefusal::Hidden);
    })?;
    fake.edit(child, |window| {
        window.facts.refusal = Some(TargetRefusal::NotTopLevel);
    })?;
    fake.edit(hung, |window| {
        window.facts.refusal = Some(TargetRefusal::NotResponding);
    })?;
    // A window whose owner is not in the process list cannot be shown to be safe.
    let orphan = WindowId(0x3b);
    fake.desktop_mut()
        .windows
        .insert(orphan.0, window(999, "ordinary"));

    let mut controller = controller(&fake);
    for (window, expected) in [
        (own, TargetRefusal::OwnWindow),
        (game, TargetRefusal::Game),
        (system, TargetRefusal::Protected),
        (sign_in, TargetRefusal::Protected),
        (rescue, TargetRefusal::Protected),
        (taskbar, TargetRefusal::Protected),
        (desktop, TargetRefusal::Protected),
        (hidden, TargetRefusal::Hidden),
        (child, TargetRefusal::NotTopLevel),
        (hung, TargetRefusal::NotResponding),
        (orphan, TargetRefusal::UnknownOwner),
        (WindowId(0x99), TargetRefusal::Gone),
    ] {
        ensure!(
            refusal_of(&controller.describe(window)) == Some(expected),
            "{window:?} should be refused as {expected:?}"
        );
    }

    // Only the ordinary application windows are offered to the picker, with a preview.
    let offered: Vec<WindowId> = controller.targets()?.iter().map(Target::id).collect();
    ensure!(offered == [NOTEPAD, EDITOR, explorer], "{offered:?}");
    let preview = controller.describe(NOTEPAD)?;
    ensure!(
        preview.executable == "notepad.exe"
            && preview.class == "Notepad"
            && preview.opacity_percent == 100
            && !preview.topmost
            && !preview.minimized
    );
    // The guard itself changes nothing.
    ensure!(fake.changes().is_empty());
    Ok(())
}

#[test]
fn win_002_a_change_reaches_only_the_chosen_window_and_is_put_back() -> anyhow::Result<()> {
    let fake = FakeWindows::desktop();
    let editor_before = fake.state(EDITOR)?;
    let mut controller = controller(&fake);
    let target = controller.describe(NOTEPAD)?;
    // Taken with the mark on: the window keeps it while the controller lives.
    let notepad_before = fake.state(NOTEPAD)?;

    controller.set_opacity(&target, 50)?;
    controller.set_topmost(&target, true)?;
    let changed = fake.state(NOTEPAD)?.facts;
    ensure!(changed.layering == alpha(127) && changed.topmost);
    ensure!(
        fake.state(EDITOR)? == editor_before,
        "another window changed"
    );
    ensure!(
        fake.changes()
            .iter()
            .all(|change| change.ends_with(":0x10")),
        "{:?}",
        fake.changes()
    );
    // The preview of the changed window shows the impact.
    let preview = controller.describe(NOTEPAD)?;
    ensure!(preview.opacity_percent == 49 && preview.topmost);

    // A second change keeps the first original, not the intermediate state.
    controller.set_opacity(&target, 80)?;
    controller.restore(&target)?;
    ensure!(fake.state(NOTEPAD)? == notepad_before && controller.journal.is_empty());
    // Restoring an untouched window is a no-op.
    let count = fake.changes().len();
    controller.restore(&target)?;
    ensure!(fake.changes().len() == count);
    Ok(())
}

#[test]
fn win_002_stopping_the_adapter_puts_opacity_and_topmost_back() -> anyhow::Result<()> {
    let stops: [(&str, Stop); 3] = [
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
    for (name, stop) in stops {
        let fake = FakeWindows::desktop();
        // The editor is already half transparent and topmost by its own choice.
        fake.edit(EDITOR, |window| {
            window.facts.layering = alpha(200);
            window.facts.topmost = true;
        })?;
        let before = (fake.state(NOTEPAD)?, fake.state(EDITOR)?);
        let bench = Bench::ready(WINDOW_FEATURE)?;
        let session = open_fake(&bench, &fake)?;
        let (notepad, editor) = (session.describe(NOTEPAD)?, session.describe(EDITOR)?);
        ensure!(session.targets()?.len() == 2);
        bench.confirmed(
            WINDOW_FEATURE,
            super::opacity_operation(&notepad, 30),
            |ticket| session.set_opacity(ticket, &notepad, 30),
        )??;
        bench.confirmed(
            WINDOW_FEATURE,
            super::topmost_operation(&notepad, true),
            |ticket| session.set_topmost(ticket, &notepad, true),
        )??;
        bench.confirmed(
            WINDOW_FEATURE,
            super::opacity_operation(&editor, 100),
            |ticket| session.set_opacity(ticket, &editor, 100),
        )??;
        bench.confirmed(
            WINDOW_FEATURE,
            super::topmost_operation(&editor, false),
            |ticket| session.set_topmost(ticket, &editor, false),
        )??;
        ensure!(fake.state(EDITOR)?.facts.layering == alpha(255));
        // Tickets approved before the stop: the stop makes every one of them stale.
        let token = bench.token(WINDOW_FEATURE)?;
        let opacity = bench.confirm(&token, super::opacity_operation(&notepad, 60)?)?;
        let topmost = bench.confirm(&token, super::topmost_operation(&notepad, true)?)?;
        let park = bench.confirm(&token, super::park_operation(&notepad)?)?;
        let ticket = |id| Ticket {
            core: &bench.core,
            action: &token,
            id,
        };

        stop(&bench)?;
        ensure!(
            (fake.state(NOTEPAD)?, fake.state(EDITOR)?) == before,
            "{name}: windows were not put back"
        );
        ensure!(
            session.completion() == Some(Completion::Confirmed),
            "{name}"
        );
        // Afterwards the adapter is inert.
        let count = fake.changes().len();
        // Stale, or gone with the table at shutdown: refused before the window either way.
        let refused = |result: Result<(), PlatformError>| {
            matches!(
                result,
                Err(PlatformError::Unconfirmed(
                    ConfirmationError::StalePolicy | ConfirmationError::Unknown
                ))
            )
        };
        ensure!(
            refused(session.set_opacity(ticket(opacity), &notepad, 60))
                && refused(session.set_topmost(ticket(topmost), &notepad, true))
                && refused(session.park(ticket(park), &notepad))
                && session.restore_operation(&notepad) == Err(PlatformError::Stopped)
                && session.describe(NOTEPAD) == Err(PlatformError::Stopped)
                && session.targets() == Err(PlatformError::Stopped),
            "{name}"
        );
        ensure!(
            fake.changes().len() == count,
            "{name}: a change after the stop"
        );
    }
    Ok(())
}

#[test]
fn win_002_opacity_stays_in_range_and_owner_layered_windows_are_left_alone() -> anyhow::Result<()> {
    let fake = FakeWindows::desktop();
    let mut controller = controller(&fake);
    let target = controller.describe(NOTEPAD)?;
    for percent in [0, MIN_OPACITY_PERCENT - 1, 101, u8::MAX] {
        ensure!(
            controller.set_opacity(&target, percent)
                == Err(PlatformError::Invalid("opacity percent")),
            "{percent}"
        );
    }
    controller.set_opacity(&target, MIN_OPACITY_PERCENT)?;
    ensure!(fake.state(NOTEPAD)?.facts.layering == alpha(51));
    // Back to fully opaque removes the layering the adapter added.
    controller.set_opacity(&target, 100)?;
    ensure!(fake.state(NOTEPAD)?.facts.layering == Layering::None);

    fake.edit(EDITOR, |window| window.facts.layering = Layering::Owner)?;
    let editor = controller.describe(EDITOR)?;
    let count = fake.changes().len();
    ensure!(
        controller.set_opacity(&editor, 50)
            == Err(PlatformError::Target(TargetRefusal::LayeredByOwner))
    );
    ensure!(fake.changes().len() == count);
    Ok(())
}

/// R1 B5: every layering the adapter can read back survives an opacity change and its
/// undo, color key included; the one it cannot read back is refused before any change.
/// Astra's native reproduction was alpha 200 with a color key (flags 3) coming back as
/// alpha only (flags 2).
#[test]
fn win_002_opacity_keeps_the_applications_layering_and_undoes_it_exactly() -> anyhow::Result<()> {
    const MAGENTA: u32 = 0x00FF_00FF;
    let originals = [
        (Layering::None, alpha(127), alpha(255)),
        (alpha(200), alpha(127), alpha(255)),
        (
            key(MAGENTA),
            alpha_and_key(127, MAGENTA),
            alpha_and_key(255, MAGENTA),
        ),
        (
            alpha_and_key(200, MAGENTA),
            alpha_and_key(127, MAGENTA),
            alpha_and_key(255, MAGENTA),
        ),
    ];
    for (original, at_half, at_full) in originals {
        for undo in ["restore", "cleanup"] {
            let fake = FakeWindows::desktop();
            fake.edit(NOTEPAD, |window| window.facts.layering = original)?;
            let mut controller = controller(&fake);
            let target = controller.describe(NOTEPAD)?;
            controller.set_opacity(&target, 50)?;
            ensure!(
                fake.state(NOTEPAD)?.facts.layering == at_half,
                "{original:?}"
            );
            controller.set_opacity(&target, 100)?;
            let full = fake.state(NOTEPAD)?.facts.layering;
            // A window that was not layered is simply opaque again.
            let expected_full = if original == Layering::None {
                Layering::None
            } else {
                at_full
            };
            ensure!(full == expected_full, "{original:?}: {full:?}");
            if undo == "restore" {
                controller.restore(&target)?;
            } else {
                drop(controller);
            }
            ensure!(
                fake.state(NOTEPAD)?.facts.layering == original,
                "{original:?} after {undo}"
            );
        }
    }

    // Layering the adapter cannot read back exactly is never touched, also not on undo.
    let fake = FakeWindows::desktop();
    fake.edit(NOTEPAD, |window| window.facts.layering = Layering::Owner)?;
    let mut controller = controller(&fake);
    let target = controller.describe(NOTEPAD)?;
    ensure!(
        controller.set_opacity(&target, 50)
            == Err(PlatformError::Target(TargetRefusal::LayeredByOwner))
    );
    ensure!(controller.journal.is_empty() && fake.changes().is_empty());
    Ok(())
}

#[test]
fn win_002_a_window_that_changed_since_the_preview_is_not_touched() -> anyhow::Result<()> {
    let fake = FakeWindows::desktop();
    let mut controller = controller(&fake);
    let target = controller.describe(NOTEPAD)?;
    controller.set_topmost(&target, true)?;

    // The window closes and its handle value is reused by another process.
    fake.edit(NOTEPAD, |window| {
        *window = self::window(20, "Chrome_WidgetWin_1");
    })?;
    let reused = fake.state(NOTEPAD)?;
    let count = fake.changes().len();
    for result in [
        controller.set_topmost(&target, false),
        controller.set_opacity(&target, 50),
        controller.park(&target),
    ] {
        ensure!(result == Err(PlatformError::Target(TargetRefusal::Gone)));
    }
    // Cleanup does not hand the old window's state to the new owner of the handle.
    drop(controller);
    ensure!(fake.state(NOTEPAD)? == reused && fake.changes().len() == count);

    // A window that stops answering after the preview is refused, not waited for.
    let mut controller = self::controller(&fake);
    let editor = controller.describe(EDITOR)?;
    fake.edit(EDITOR, |window| {
        window.facts.refusal = Some(TargetRefusal::NotResponding);
    })?;
    ensure!(controller.park(&editor) == Err(PlatformError::Target(TargetRefusal::NotResponding)));
    ensure!(fake.changes().len() == count);
    Ok(())
}

#[test]
fn win_002_an_os_refusal_is_reported_and_cleanup_still_runs() -> anyhow::Result<()> {
    let fake = FakeWindows::desktop();
    let mut controller = controller(&fake);
    let target = controller.describe(NOTEPAD)?;
    let before = fake.state(NOTEPAD)?;
    controller.set_topmost(&target, true)?;
    fake.desktop_mut().layering_denied = true;
    ensure!(controller.set_opacity(&target, 50) == Err(ACCESS_DENIED));
    ensure!(fake.state(NOTEPAD)?.facts.layering == Layering::None);

    // The failed step does not stop the other reverts, and nothing panics.
    drop(controller);
    ensure!(fake.state(NOTEPAD)? == before);

    // Without a readable process list no owner can be checked, so nothing is a target.
    fake.desktop_mut().processes = None;
    let mut controller = self::controller(&fake);
    let unsupported = |result: &PlatformError| {
        matches!(
            result,
            PlatformError::Unsupported {
                capability: Capability::WindowControl,
                ..
            }
        )
    };
    ensure!(
        controller
            .describe(NOTEPAD)
            .is_err_and(|error| unsupported(&error))
    );
    ensure!(controller.targets().is_err_and(|error| unsupported(&error)));
    Ok(())
}

/// R1 B3, Astra's reproduction: opacity 50%, then the OS refuses to put the alpha back. The
/// undo stays recorded, so a retry, or the adapter's cleanup, still restores the window.
#[test]
fn win_002_a_failed_restore_keeps_the_undo_for_a_retry() -> anyhow::Result<()> {
    for finish in ["retry", "cleanup"] {
        let fake = FakeWindows::desktop();
        let before = fake.state(NOTEPAD)?;
        let mut controller = controller(&fake);
        let target = controller.describe(NOTEPAD)?;
        controller.set_opacity(&target, 50)?;

        fake.desktop_mut().layering_denied = true;
        ensure!(
            controller.restore(&target) == Err(ACCESS_DENIED),
            "{finish}"
        );
        ensure!(fake.state(NOTEPAD)?.facts.layering == alpha(127));
        ensure!(
            controller.journal.len() == 1,
            "{finish}: the undo was dropped"
        );

        // The refusal was temporary.
        fake.desktop_mut().layering_denied = false;
        if finish == "retry" {
            controller.restore(&target)?;
            ensure!(controller.journal.is_empty());
        }
        // Either way the controller ends here, and its mark comes off with it.
        drop(controller);
        ensure!(fake.state(NOTEPAD)? == before, "{finish}");
    }
    Ok(())
}

/// R1 B3: a partial restore undoes what it can and keeps exactly the rest; the retry only
/// touches what was left.
#[test]
fn win_002_a_partial_restore_keeps_only_what_is_not_undone() -> anyhow::Result<()> {
    let fake = FakeWindows::desktop();
    let mut controller = controller(&fake);
    let target = controller.describe(NOTEPAD)?;
    let before = fake.state(NOTEPAD)?;
    controller.set_opacity(&target, 40)?;
    controller.set_topmost(&target, true)?;
    controller.park(&target)?;

    fake.desktop_mut().layering_denied = true;
    ensure!(controller.restore(&target) == Err(ACCESS_DENIED));
    let state = fake.state(NOTEPAD)?.facts;
    ensure!(!state.topmost && !state.minimized && state.layering == alpha(102));
    let entry = controller.journal.first().context("the entry stays")?;
    ensure!(entry.layering == Some(Layering::None));
    ensure!(entry.topmost.is_none() && entry.placement.is_none());

    fake.desktop_mut().layering_denied = false;
    let count = fake.changes().len();
    controller.restore(&target)?;
    ensure!(fake.changes().get(count..) == Some(["alpha:0x10".to_owned()].as_slice()));
    ensure!(fake.state(NOTEPAD)? == before && controller.journal.is_empty());
    Ok(())
}

/// R1 B3: a target that is gone needs nothing undone. Its entry leaves the journal, the
/// restore says why, and the cleanup tries nothing on it.
#[test]
fn win_002_a_destroyed_target_leaves_nothing_to_undo() -> anyhow::Result<()> {
    let fake = FakeWindows::desktop();
    let mut controller = controller(&fake);
    let target = controller.describe(NOTEPAD)?;
    controller.set_opacity(&target, 50)?;
    controller.set_topmost(&target, true)?;
    fake.desktop_mut().windows.remove(&NOTEPAD.0);

    ensure!(controller.restore(&target) == Err(PlatformError::Target(TargetRefusal::Gone)));
    ensure!(controller.journal.is_empty());
    let count = fake.changes().len();
    drop(controller);
    ensure!(fake.changes().len() == count);
    Ok(())
}

/// R1 B4: a posted change counts once the window shows it. Delayed delivery is waited for,
/// a stalled window is `Pending` with its undo kept, an OS refusal is an error, and a
/// window that disappears while waited for is `Gone`.
#[test]
fn win_002_a_posted_change_counts_only_once_the_window_shows_it() -> anyhow::Result<()> {
    let fake = FakeWindows::desktop();
    let mut controller = controller(&fake);
    let target = controller.describe(NOTEPAD)?;

    // Delivered after three waits: confirmed, and only then.
    fake.pump(Pump::After(3));
    controller.set_topmost(&target, true)?;
    ensure!(fake.state(NOTEPAD)?.facts.topmost && fake.desktop_mut().waits == 3);

    // The owning thread does not get to its queue within the bound.
    fake.pump(Pump::Stalled);
    ensure!(controller.set_topmost(&target, false) == Err(PlatformError::Pending("SetWindowPos")));
    ensure!(fake.state(NOTEPAD)?.facts.topmost, "nothing changed yet");
    ensure!(controller.park(&target) == Err(PlatformError::Pending("ShowWindowAsync")));
    ensure!(controller.restore(&target) == Err(PlatformError::Pending("SetWindowPos")));
    // Both undos stay (R1 B4a, B4b). The topmost undo is the change already queued, so it is
    // safe to send again; the placement is not sent behind the queued minimize.
    let entry = controller.journal.first().context("the undo stays")?;
    ensure!(entry.topmost == Some(false) && entry.placement == Some(placement(100)));
    ensure!(
        fake.changes()
            == [
                "topmost:0x10",
                "topmost:0x10",
                "minimize:0x10",
                "topmost:0x10"
            ],
        "{:?}",
        fake.changes()
    );

    // The thread catches up; the retry confirms both undos.
    fake.deliver();
    fake.pump(Pump::Immediate);
    controller.restore(&target)?;
    let state = fake.state(NOTEPAD)?.facts;
    ensure!(!state.topmost && !state.minimized && controller.journal.is_empty());

    // An OS refusal is an error, not a pending change.
    fake.desktop_mut().topmost_denied = true;
    ensure!(controller.set_topmost(&target, true) == Err(TOPMOST_DENIED));
    fake.desktop_mut().topmost_denied = false;

    // The window closes while its change is waited for.
    let editor = controller.describe(EDITOR)?;
    fake.pump(Pump::After(5));
    fake.desktop_mut().vanish = Some(EDITOR.0);
    ensure!(
        controller.set_topmost(&editor, true) == Err(PlatformError::Target(TargetRefusal::Gone))
    );
    ensure!(fake.changes().last().map(String::as_str) == Some("topmost:0x20"));
    Ok(())
}

/// R1 B4, Astra's reproduction: a policy stop whose posted undo has not landed. The session
/// reports the cleanup as unconfirmed instead of complete; once the window catches up, the
/// undo is there. A window that answers gives a confirmed cleanup.
#[test]
fn win_002_a_stop_reports_a_posted_undo_that_has_not_landed() -> anyhow::Result<()> {
    for stalled in [false, true] {
        let fake = FakeWindows::desktop();
        let bench = Bench::ready(WINDOW_FEATURE)?;
        let session = open_fake(&bench, &fake)?;
        let target = session.describe(NOTEPAD)?;
        bench.confirmed(
            WINDOW_FEATURE,
            super::topmost_operation(&target, true),
            |ticket| session.set_topmost(ticket, &target, true),
        )??;
        if stalled {
            fake.pump(Pump::Stalled);
        }
        bench
            .core
            .set_consent(PermissionKind::WindowsSystemControl, false);
        let after_stop = fake.state(NOTEPAD)?.facts.topmost;
        let expected = if stalled {
            Completion::Unconfirmed
        } else {
            Completion::Confirmed
        };
        ensure!(session.completion() == Some(expected), "stalled {stalled}");
        ensure!(
            after_stop == stalled,
            "stalled {stalled}: topmost {after_stop}"
        );
        fake.deliver();
        ensure!(!fake.state(NOTEPAD)?.facts.topmost);
        // The owner's close tries what is left again (D-071): the undo now reads back.
        ensure!(session.close(&bench.core) == Completion::Confirmed);
        ensure!(bench.core.unsettled().is_empty());
    }
    Ok(())
}

/// Whether the core refuses a new window adapter because a cleanup is not settled.
fn reopen_refused(bench: &Bench, fake: &FakeWindows) -> anyhow::Result<bool> {
    let api = fake.clone(); // the adapter's handle to the shared fake desktop
    let opened = session::open(&bench.core, &bench.token(WINDOW_FEATURE)?, || {
        Ok(WindowController::new(api, DEFAULT_TRIGGERS))
    });
    Ok(matches!(
        opened,
        Err(PlatformError::Denied(
            DispatchError::ServiceUnavailable { .. }
        ))
    ))
}

/// A session that made the notepad window topmost, read back, on a fresh bench.
fn topmost_session(fake: &FakeWindows) -> anyhow::Result<(Bench, Session<Controller>)> {
    let bench = Bench::ready(WINDOW_FEATURE)?;
    let session = open_fake(&bench, fake)?;
    let target = session.describe(NOTEPAD)?;
    bench.confirmed(
        WINDOW_FEATURE,
        super::topmost_operation(&target, true),
        |ticket| session.set_topmost(ticket, &target, true),
    )??;
    Ok((bench, session))
}

/// O-18, Astra's reproduction, adapter and core together (D-071): the window is topmost,
/// its message pump is held, and a policy stop posts the undo and runs out of wait. The
/// window is still topmost when the stop returns, and the core now says so: the cleanup is
/// pending, the feature stays in the indicator, and no new session opens. A tick while the
/// pump is still held changes nothing. Once the pump runs the undo lands, the next tick
/// reads it back, and only then is the stop complete.
#[test]
fn win_002_o18_the_core_holds_a_stop_until_the_posted_undo_shows() -> anyhow::Result<()> {
    let pending = [(WINDOW_FEATURE, Cleanup::Pending)];
    let fake = FakeWindows::desktop();
    let (bench, session) = topmost_session(&fake)?;
    fake.pump(Pump::Stalled);
    bench.enable(WINDOW_FEATURE, false)?;
    bench.enable(WINDOW_FEATURE, true)?;
    ensure!(
        fake.state(NOTEPAD)?.facts.topmost,
        "still topmost at the stop"
    );
    ensure!(session.completion() == Some(Completion::Unconfirmed));
    ensure!(bench.core.unsettled() == pending);
    ensure!(
        bench.last_active(PermissionKind::WindowsSystemControl) == Some(vec![WINDOW_FEATURE]),
        "the stop was announced as done"
    );
    ensure!(reopen_refused(&bench, &fake)?);

    bench.tick();
    ensure!(bench.core.unsettled() == pending && fake.state(NOTEPAD)?.facts.topmost);

    fake.deliver();
    fake.pump(Pump::Immediate);
    ensure!(!fake.state(NOTEPAD)?.facts.topmost);
    ensure!(
        bench.core.unsettled() == pending,
        "not settled before it is read back"
    );
    bench.tick();
    ensure!(bench.core.unsettled().is_empty());
    ensure!(session.completion() == Some(Completion::Confirmed));
    ensure!(bench.last_active(PermissionKind::WindowsSystemControl) == Some(Vec::new()));
    ensure!(!reopen_refused(&bench, &fake)?);
    ensure!(session.close(&bench.core) == Completion::Confirmed && bench.core.shutdown());

    // The same window at shutdown: not complete while the undo is not read back.
    let fake = FakeWindows::desktop();
    let (bench, _session) = topmost_session(&fake)?;
    fake.pump(Pump::Stalled);
    ensure!(
        !bench.core.shutdown(),
        "shutdown said complete; still topmost"
    );
    ensure!(fake.state(NOTEPAD)?.facts.topmost && bench.core.unsettled() == pending);
    fake.deliver();
    bench.tick();
    ensure!(bench.core.shutdown(), "the read-back undo completes it");

    // The same window at Host Exit: one last try, then reported as abandoned, not as done.
    let fake = FakeWindows::desktop();
    let (bench, _session) = topmost_session(&fake)?;
    fake.pump(Pump::Stalled);
    let left = bench.core.shutdown_and_wait();
    ensure!(
        left == [(WINDOW_FEATURE, Cleanup::Abandoned)],
        "exit: {left:?}"
    );
    ensure!(fake.state(NOTEPAD)?.facts.topmost && !bench.core.shutdown());
    Ok(())
}

/// B4a carried through to the core (D-070, D-071): a stop behind a change that never showed
/// is not acknowledged by the window reading as before both. Even after both land and the
/// window is right again, no read can prove it, so the core never hears `Confirmed`: the
/// cleanup stays pending until the deadline and is then abandoned. When the first change
/// showed during the stop's wait, the stop is confirmed and the core lists nothing.
#[test]
fn win_002_o18_b4a_a_stop_no_read_can_prove_is_abandoned_not_confirmed() -> anyhow::Result<()> {
    let fake = FakeWindows::desktop();
    let bench = Bench::ready(WINDOW_FEATURE)?;
    let session = open_fake(&bench, &fake)?;
    let target = session.describe(NOTEPAD)?;
    fake.pump(Pump::Stalled);
    ensure!(
        bench.confirmed(
            WINDOW_FEATURE,
            super::topmost_operation(&target, true),
            |ticket| session.set_topmost(ticket, &target, true)
        )? == Err(PlatformError::Pending("SetWindowPos"))
    );
    revoke(&bench);
    ensure!(
        !fake.state(NOTEPAD)?.facts.topmost,
        "it reads as before both"
    );
    ensure!(bench.core.unsettled() == [(WINDOW_FEATURE, Cleanup::Pending)]);

    fake.deliver_one();
    ensure!(
        fake.state(NOTEPAD)?.facts.topmost,
        "the change lands after the stop"
    );
    fake.deliver();
    fake.pump(Pump::Immediate);
    ensure!(!fake.state(NOTEPAD)?.facts.topmost, "the undo lands last");
    bench.tick();
    ensure!(
        bench.core.unsettled() == [(WINDOW_FEATURE, Cleanup::Pending)],
        "equal state was taken as an acknowledgment"
    );

    bench.advance(ABANDON_AFTER)?;
    bench.tick();
    ensure!(bench.core.unsettled() == [(WINDOW_FEATURE, Cleanup::Abandoned)]);
    ensure!(session.completion() == Some(Completion::Unconfirmed) && !bench.core.shutdown());

    let fake = FakeWindows::desktop();
    let bench = Bench::ready(WINDOW_FEATURE)?;
    let session = open_fake(&bench, &fake)?;
    let target = session.describe(NOTEPAD)?;
    fake.pump(Pump::Stalled);
    ensure!(
        bench
            .confirmed(
                WINDOW_FEATURE,
                super::topmost_operation(&target, true),
                |ticket| session.set_topmost(ticket, &target, true)
            )?
            .is_err()
    );
    fake.pump(Pump::After(2));
    revoke(&bench);
    ensure!(session.completion() == Some(Completion::Confirmed));
    ensure!(bench.core.unsettled().is_empty() && bench.core.shutdown());
    Ok(())
}

/// B4b carried through to the core (D-070, D-071): a stop while a restore is still on its
/// way. The user brought the parked window back somewhere else, so it is no longer minimized,
/// which is not the saved placement: the stop is unconfirmed and the core keeps it pending,
/// tick after tick. Once the queued restore lands, the next tick reads the saved placement
/// back and the core settles.
#[test]
fn win_001_o18_b4b_a_stop_is_pending_until_the_saved_placement_is_back() -> anyhow::Result<()> {
    let fake = FakeWindows::desktop();
    let before = fake.state(NOTEPAD)?;
    let bench = Bench::ready(WINDOW_FEATURE)?;
    let session = open_fake(&bench, &fake)?;
    let target = session.describe(NOTEPAD)?;
    bench.confirmed(WINDOW_FEATURE, super::park_operation(&target), |ticket| {
        session.park(ticket, &target)
    })??;
    fake.pump(Pump::Stalled);
    fake.edit(NOTEPAD, |window| {
        window.facts.minimized = false;
        window.placement = placement(900);
    })?;
    ensure!(
        bench.confirmed(
            WINDOW_FEATURE,
            session.restore_operation(&target),
            |ticket| session.restore(ticket, &target)
        )? == Err(PlatformError::Pending("SetWindowPlacement"))
    );

    bench.enable(WINDOW_FEATURE, false)?;
    ensure!(session.completion() == Some(Completion::Unconfirmed));
    ensure!(bench.core.unsettled() == [(WINDOW_FEATURE, Cleanup::Pending)]);
    bench.tick();
    ensure!(
        bench.core.unsettled() == [(WINDOW_FEATURE, Cleanup::Pending)],
        "not minimized was taken as restored"
    );

    fake.deliver();
    fake.pump(Pump::Immediate);
    bench.tick();
    ensure!(bench.core.unsettled().is_empty() && fake.state(NOTEPAD)? == before);
    ensure!(session.completion() == Some(Completion::Confirmed) && bench.core.shutdown());
    Ok(())
}

/// One way policy stops the window adapter.
fn revoke(bench: &Bench) {
    bench
        .core
        .set_consent(PermissionKind::WindowsSystemControl, false);
}

/// R1 B4a, Astra's reproduction: the window is not topmost; "topmost" is posted to a thread
/// that has not reached its queue, and the stop sends the undo behind it. The window still
/// reads "not topmost", the state from before both changes, which acknowledges neither: the
/// stop is unconfirmed. Delivered in order, the first change lands after the stop, the undo
/// after it. When the thread catches up during the stop's wait, the first change shows, the
/// undo follows and the stop is confirmed. A minimize still queued at the stop would also
/// land after it, so that stop is unconfirmed too; parking itself stays (WIN-001).
#[test]
fn win_002_b4a_a_stop_is_confirmed_only_once_every_posted_change_showed() -> anyhow::Result<()> {
    let pending = Err(PlatformError::Pending("SetWindowPos"));

    // Initial write and undo both queued.
    let fake = FakeWindows::desktop();
    let bench = Bench::ready(WINDOW_FEATURE)?;
    let session = open_fake(&bench, &fake)?;
    let target = session.describe(NOTEPAD)?;
    fake.pump(Pump::Stalled);
    ensure!(
        bench.confirmed(
            WINDOW_FEATURE,
            super::topmost_operation(&target, true),
            |ticket| session.set_topmost(ticket, &target, true)
        )? == pending
    );
    revoke(&bench);
    ensure!(
        !fake.state(NOTEPAD)?.facts.topmost,
        "it reads as before both"
    );
    ensure!(session.completion() == Some(Completion::Unconfirmed));
    fake.deliver_one();
    ensure!(
        fake.state(NOTEPAD)?.facts.topmost,
        "the first change lands after the stop"
    );
    fake.deliver_one();
    ensure!(!fake.state(NOTEPAD)?.facts.topmost, "the undo lands last");
    ensure!(fake.changes() == ["topmost:0x10", "topmost:0x10"]);
    ensure!(session.close(&bench.core) == Completion::Unconfirmed);

    // The thread reaches its queue during the stop's wait.
    let fake = FakeWindows::desktop();
    let bench = Bench::ready(WINDOW_FEATURE)?;
    let session = open_fake(&bench, &fake)?;
    let target = session.describe(NOTEPAD)?;
    fake.pump(Pump::Stalled);
    ensure!(
        bench.confirmed(
            WINDOW_FEATURE,
            super::topmost_operation(&target, true),
            |ticket| session.set_topmost(ticket, &target, true)
        )? == pending
    );
    fake.pump(Pump::After(2));
    revoke(&bench);
    ensure!(session.completion() == Some(Completion::Confirmed));
    ensure!(!fake.state(NOTEPAD)?.facts.topmost && fake.desktop_mut().posted.is_empty());
    ensure!(fake.changes() == ["topmost:0x10", "topmost:0x10"]);

    // A minimize still queued at the stop.
    let fake = FakeWindows::desktop();
    let bench = Bench::ready(WINDOW_FEATURE)?;
    let session = open_fake(&bench, &fake)?;
    let target = session.describe(NOTEPAD)?;
    fake.pump(Pump::Stalled);
    ensure!(
        bench.confirmed(WINDOW_FEATURE, super::park_operation(&target), |ticket| {
            session.park(ticket, &target)
        })? == Err(PlatformError::Pending("ShowWindowAsync"))
    );
    revoke(&bench);
    ensure!(session.completion() == Some(Completion::Unconfirmed));
    fake.deliver();
    ensure!(fake.state(NOTEPAD)?.facts.minimized && fake.changes() == ["minimize:0x10"]);
    Ok(())
}

/// R1 B4a for a restore and for a new change: neither is sent behind a different change that
/// has not shown, because the window could not tell them apart. Both are pending, nothing is
/// sent and the undo stays. The same change again is safe to send. Once the thread reaches
/// its queue during the restore's wait, the change shows, then the undo is sent and confirmed.
#[test]
fn win_002_b4a_nothing_is_sent_behind_a_different_change_that_has_not_shown() -> anyhow::Result<()>
{
    let fake = FakeWindows::desktop();
    let mut controller = controller(&fake);
    let target = controller.describe(NOTEPAD)?;
    let pending = Err(PlatformError::Pending("SetWindowPos"));
    fake.pump(Pump::Stalled);
    ensure!(controller.set_topmost(&target, true) == pending);
    ensure!(controller.set_topmost(&target, true) == pending);
    let sent = fake.changes();
    ensure!(sent == ["topmost:0x10", "topmost:0x10"]);
    ensure!(controller.set_topmost(&target, false) == pending);
    ensure!(controller.restore(&target) == pending);
    ensure!(fake.changes() == sent, "nothing was sent behind it");
    let entry = controller.journal.first().context("the undo stays")?;
    ensure!(entry.topmost == Some(false) && entry.topmost_posted == Some(true));

    fake.pump(Pump::After(2));
    controller.restore(&target)?;
    ensure!(!fake.state(NOTEPAD)?.facts.topmost && controller.journal.is_empty());
    ensure!(fake.changes().len() == sent.len() + 1);
    Ok(())
}

#[test]
fn win_001_parking_minimizes_and_restore_returns_the_placement() -> anyhow::Result<()> {
    let fake = FakeWindows::desktop();
    let mut controller = controller(&fake);
    let target = controller.describe(NOTEPAD)?;
    let before = fake.state(NOTEPAD)?;

    controller.park(&target)?;
    ensure!(fake.state(NOTEPAD)?.facts.minimized);
    // Parking again does not overwrite the remembered placement with the minimized one.
    controller.park(&target)?;
    ensure!(controller.journal.len() == 1 && fake.changes() == ["minimize:0x10"]);

    // While parked, the application moved its restore position; restore brings back the
    // placement from before parking.
    fake.edit(NOTEPAD, |window| window.placement = placement(900))?;
    controller.restore(&target)?;
    ensure!(fake.state(NOTEPAD)? == before && controller.journal.is_empty());
    ensure!(fake.changes() == ["minimize:0x10", "placement:0x10"]);

    // A window the user minimized themselves is not adopted as parked.
    fake.edit(EDITOR, |window| window.facts.minimized = true)?;
    let editor = controller.describe(EDITOR)?;
    controller.park(&editor)?;
    ensure!(controller.journal.is_empty() && fake.changes().len() == 2);
    Ok(())
}

#[test]
fn win_001_a_stop_leaves_parked_windows_minimized_and_reachable() -> anyhow::Result<()> {
    let fake = FakeWindows::desktop();
    let mut controller = controller(&fake);
    let target = controller.describe(NOTEPAD)?;
    controller.park(&target)?;
    controller.set_topmost(&target, true)?;
    drop(controller);
    let after = fake.state(NOTEPAD)?.facts;
    // Topmost is undone; the window is not raised again, and it was never hidden.
    ensure!(after.minimized && !after.topmost && after.refusal.is_none());
    ensure!(
        fake.changes() == ["minimize:0x10", "topmost:0x10", "topmost:0x10"],
        "{:?}",
        fake.changes()
    );
    Ok(())
}

/// R1 B4b: a restore counts once the window is back at the saved placement, not merely no
/// longer minimized. While the restore is queued, the user brings the parked window back
/// somewhere else, or maximized: still pending, and the undo stays. Once the queued restore
/// lands, the retry confirms it.
#[test]
fn win_001_b4b_a_restore_counts_only_with_the_saved_placement_back() -> anyhow::Result<()> {
    let maximized = Placement {
        show: 3,
        ..placement(100)
    };
    for (case, elsewhere) in [("moved", placement(900)), ("maximized", maximized)] {
        let fake = FakeWindows::desktop();
        let mut controller = controller(&fake);
        let target = controller.describe(NOTEPAD)?;
        let before = fake.state(NOTEPAD)?;
        controller.park(&target)?;

        fake.pump(Pump::Stalled);
        fake.edit(NOTEPAD, |window| {
            window.facts.minimized = false;
            window.placement = elsewhere;
        })?;
        ensure!(
            controller.restore(&target) == Err(PlatformError::Pending("SetWindowPlacement")),
            "{case}"
        );
        let entry = controller.journal.first().context("the undo stays")?;
        ensure!(entry.placement == Some(before.placement), "{case}");

        fake.deliver();
        fake.pump(Pump::Immediate);
        controller.restore(&target)?;
        ensure!(
            fake.state(NOTEPAD)? == before && controller.journal.is_empty(),
            "{case}"
        );
    }
    Ok(())
}

/// R1 B4b: a delayed restore is waited for and checked against the saved placement. A
/// restore is not sent behind a minimize that has not shown, and parking again does not read
/// the window as parked while a restore is on its way. A placement the application changes
/// right after the restore landed is not confirmed. A window that closes during the wait
/// leaves nothing to undo. Every other failure keeps the undo.
#[test]
fn win_001_b4b_a_delayed_or_disturbed_restore_keeps_the_undo() -> anyhow::Result<()> {
    let parked = |fake: &FakeWindows| -> anyhow::Result<(Controller, Target)> {
        let mut controller = self::controller(fake);
        let target = controller.describe(NOTEPAD)?;
        controller.park(&target)?;
        Ok((controller, target))
    };
    let saved = placement(100);
    let undo_kept = |controller: &Controller| {
        controller
            .journal
            .first()
            .is_some_and(|entry| entry.placement == Some(saved))
    };

    // Delivered after three waits; the application had moved its restore position meanwhile.
    let fake = FakeWindows::desktop();
    let (mut controller, target) = parked(&fake)?;
    fake.edit(NOTEPAD, |window| window.placement = placement(900))?;
    fake.pump(Pump::After(3));
    controller.restore(&target)?;
    ensure!(fake.state(NOTEPAD)?.placement == saved && fake.desktop_mut().waits == 3);
    ensure!(controller.journal.is_empty());

    // The minimize is still queued: the restore is not sent behind it.
    let fake = FakeWindows::desktop();
    let mut controller = self::controller(&fake);
    let target = controller.describe(NOTEPAD)?;
    fake.pump(Pump::Stalled);
    ensure!(controller.park(&target) == Err(PlatformError::Pending("ShowWindowAsync")));
    ensure!(controller.restore(&target) == Err(PlatformError::Pending("ShowWindowAsync")));
    ensure!(fake.changes() == ["minimize:0x10"] && undo_kept(&controller));
    fake.deliver();
    fake.pump(Pump::Immediate);
    controller.restore(&target)?;
    let state = fake.state(NOTEPAD)?;
    ensure!(state.placement == saved && !state.facts.minimized && controller.journal.is_empty());

    // The restore is still queued: parking again waits for it instead of reading the window,
    // still minimized, as parked.
    let fake = FakeWindows::desktop();
    let (mut controller, target) = parked(&fake)?;
    fake.pump(Pump::Stalled);
    let pending = Err(PlatformError::Pending("SetWindowPlacement"));
    ensure!(controller.restore(&target) == pending);
    let sent = fake.changes();
    ensure!(controller.park(&target) == pending && fake.changes() == sent);
    ensure!(undo_kept(&controller));

    // The application moves its window right after the restore landed.
    let fake = FakeWindows::desktop();
    let (mut controller, target) = parked(&fake)?;
    fake.pump(Pump::After(1));
    fake.desktop_mut().moves = Some((NOTEPAD.0, placement(900)));
    ensure!(controller.restore(&target) == pending);
    ensure!(undo_kept(&controller));

    // The window closes during the wait.
    let fake = FakeWindows::desktop();
    let (mut controller, target) = parked(&fake)?;
    fake.pump(Pump::After(5));
    fake.desktop_mut().vanish = Some(NOTEPAD.0);
    ensure!(controller.restore(&target) == Err(PlatformError::Target(TargetRefusal::Gone)));
    ensure!(controller.journal.is_empty());
    Ok(())
}

/// R3 (D-077), Astra's probe: the watchdog enters Safe Mode and stops two window sessions in
/// one batch, and the first cleanup is held in its first wait for its window. By then the
/// second session is already stopped: a new change on it is refused before it reaches the
/// window, and Safe Mode blocks dispatch. Its cleanup still runs once the first one has
/// finished, and puts back the change it made before the stop. The channel that reports the
/// held cleanup still orders the checks after phase 1; the caller without any such handoff is
/// layer A, the protocol model in `policy/leases/tests.rs`.
#[test]
fn plt_002_r3_a_batch_stop_refuses_every_session_before_its_first_cleanup() -> anyhow::Result<()> {
    let bench = Bench::ready(WINDOW_FEATURE)?;
    let (first_fake, second_fake) = (FakeWindows::desktop(), FakeWindows::desktop());
    let first = open_fake(&bench, &first_fake)?;
    let second = open_fake(&bench, &second_fake)?;
    let (notepad, editor) = (first.describe(NOTEPAD)?, second.describe(EDITOR)?);
    bench.confirmed(
        WINDOW_FEATURE,
        super::topmost_operation(&notepad, true),
        |ticket| first.set_topmost(ticket, &notepad, true),
    )??;
    bench.confirmed(
        WINDOW_FEATURE,
        super::topmost_operation(&editor, true),
        |ticket| second.set_topmost(ticket, &editor, true),
    )??;
    let untouched = second.describe(NOTEPAD)?;

    // The first cleanup posts its undo, then is held in its first wait for the window.
    let (entered_tx, entered) = mpsc::channel();
    let (resume, resumed) = mpsc::channel();
    first_fake.desktop_mut().hold = Some((entered_tx, resumed));
    first_fake.pump(Pump::After(1));

    // The detector went quiet: the watchdog tick enters Safe Mode and runs the batch stop.
    bench.advance(STALE_AFTER + POLL_INTERVAL)?;
    let core = Arc::clone(&bench.core);
    let watchdog = thread::spawn(move || core.expire_detection());
    entered.recv_timeout(WAIT)?;

    // The second session is asked before anything here touches the core (R4): the order of
    // these checks does not lend them the core lock's synchronisation.
    let second_is_stopped = second.is_stopped();
    // The session admission itself, which a confirmed call reaches after its ticket: no core
    // lock is taken on the way, so the refusal comes from the stop signal alone.
    let second_mutation = second.with(|controller| controller.set_topmost(&untouched, true));
    let second_window_topmost = second_fake.state(NOTEPAD)?.facts.topmost;
    let dispatched = bench.core.dispatch(DispatchFeatureRequest {
        feature_id: u32::from(WINDOW_FEATURE),
        action: "open".to_owned(),
        payload: None,
        request_id: "r3".to_owned(),
    });
    let safe_mode_blocks_dispatch =
        matches!(dispatched, Err(DispatchError::SafeModeBlocked { .. }));
    let probe = format!(
        "safe_mode_blocks_dispatch={safe_mode_blocks_dispatch} \
         second_is_stopped={second_is_stopped} second_mutation={second_mutation:?} \
         second_window_topmost={second_window_topmost}"
    );
    println!("{probe}");
    ensure!(safe_mode_blocks_dispatch && second_is_stopped, "{probe}");
    ensure!(
        second_mutation == Err(PlatformError::Stopped) && !second_window_topmost,
        "{probe}"
    );
    ensure!(!second_fake.changes().contains(&"topmost:0x10".to_owned()));
    // Stopped is not cleaned up: the second cleanup has not started yet.
    ensure!(second_fake.state(EDITOR)?.facts.topmost && second.completion().is_none());
    ensure!(first.is_stopped() && !watchdog.is_finished());

    resume.send(())?;
    watchdog
        .join()
        .map_err(|_| anyhow::anyhow!("the watchdog panicked"))?;
    ensure!(!first_fake.state(NOTEPAD)?.facts.topmost);
    ensure!(!second_fake.state(EDITOR)?.facts.topmost);
    ensure!(!second_fake.state(NOTEPAD)?.facts.topmost);
    ensure!(first.completion() == Some(Completion::Confirmed));
    ensure!(second.completion() == Some(Completion::Confirmed));
    ensure!(bench.core.unsettled().is_empty());
    ensure!(first.close(&bench.core) == Completion::Confirmed);
    ensure!(second.close(&bench.core) == Completion::Confirmed);
    Ok(())
}

/// An invisible window of this test process, destroyed on drop.
struct OwnWindow(WindowId);

impl OwnWindow {
    fn create() -> anyhow::Result<Self> {
        // SAFETY: a system window class, constant strings, no parent, menu or parameters.
        let handle = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                w!("STATIC"),
                w!("reva-f06-own-window"),
                WS_POPUP,
                40,
                40,
                320,
                200,
                None,
                None,
                None,
                None,
            )
        }?;
        Ok(Self(WindowId::from(handle)))
    }
}

impl Drop for OwnWindow {
    fn drop(&mut self) {
        // SAFETY: the window was created by this thread and is destroyed once.
        if unsafe { DestroyWindow(self.0.handle()) }.is_err() {
            eprintln!("the test window was not destroyed");
        }
    }
}

/// The Win32 bindings against a real window. The window belongs to this process and is
/// never shown, so nothing on the user's desktop changes.
#[test]
fn plt_native_window_backend_reads_and_writes_one_real_window() -> anyhow::Result<()> {
    // Keep this process's window order independent of other native probes.
    const CHILD: &str = "REVA_WINDOW_ROUNDTRIP_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let test = "platform::windows::window::tests::plt_native_window_backend_reads_and_writes_one_real_window";
        let output = std::process::Command::new(std::env::current_exe()?)
            .args(["--exact", test, "--format", "pretty"])
            .env(CHILD, "1")
            .output()?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        ensure!(
            output.status.success() && stdout.contains("test result: ok. 1 passed;"),
            "isolated window test failed: {stdout} {}",
            String::from_utf8_lossy(&output.stderr)
        );
        return Ok(());
    }
    let own = OwnWindow::create()?;
    let (api, id) = (NativeWindows(()), own.0);

    let facts = api.facts(id)?;
    ensure!(facts.pid == std::process::id() && facts.class.eq_ignore_ascii_case("static"));
    // A window of this process: its caption is not asked from its thread.
    ensure!(facts.title.is_empty() && facts.layering == Layering::None);
    ensure!(facts.refusal == Some(TargetRefusal::Hidden) && !facts.topmost && !facts.minimized);
    ensure!(api.top_level()?.contains(&id));

    // A hidden popup can remain outside the visible Z order, even after
    // SWP_SHOWWINDOW. Use a dedicated visible non-activating surface for this
    // transition. The original hidden probe keeps its rejection and placement.
    // SAFETY: a system class and constant strings, with no external owner.
    let visible = OwnWindow(WindowId::from(unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            w!("STATIC"),
            w!("reva-f06-topmost-probe"),
            WS_POPUP | WS_VISIBLE,
            40,
            40,
            1,
            1,
            None,
            None,
            None,
            None,
        )
    }?));
    ensure!(!api.facts(visible.0)?.topmost);
    api.set_topmost(visible.0, true)?;
    ensure!(api.facts(visible.0)?.topmost);
    api.set_topmost(visible.0, false)?;
    ensure!(!api.facts(visible.0)?.topmost);
    drop(visible);
    ensure!(api.facts(id)?.refusal == Some(TargetRefusal::Hidden));

    // R1 B5: every supported layering reads back exactly, color key included.
    for layering in [
        alpha(128),
        key(0x0000_FF00),
        alpha_and_key(200, 0x00FF_00FF),
        alpha(64),
    ] {
        api.set_layering(id, layering)?;
        ensure!(api.facts(id)?.layering == layering, "{layering:?}");
    }
    api.set_layering(id, Layering::None)?;
    ensure!(api.facts(id)?.layering == Layering::None);
    ensure!(api.set_layering(id, Layering::Owner) == Err(PlatformError::Invalid("layering")));

    // Layered without attributes cannot be read back exactly, so it is the application's.
    let bare = OwnWindow::create()?;
    set_layered(bare.0.handle(), true)?;
    ensure!(api.facts(bare.0)?.layering == Layering::Owner);

    let original = api.placement(id)?;
    ensure!(original.normal == (40, 40, 360, 240), "{original:?}");
    let moved = Placement {
        normal: (60, 70, 380, 270),
        ..original
    };
    api.set_placement(id, &moved)?;
    ensure!(api.placement(id)?.normal == moved.normal);

    // The guarded path refuses it: it is Reva's own window.
    let mut controller = WindowController::new(NativeWindows(()), DEFAULT_TRIGGERS);
    ensure!(refusal_of(&controller.describe(id)) == Some(TargetRefusal::OwnWindow));

    // A destroyed window is `Gone` for every call, never undefined behaviour.
    drop(own);
    ensure!(api.facts(id) == Err(PlatformError::Target(TargetRefusal::Gone)));
    ensure!(api.set_topmost(id, true).is_err() && api.set_layering(id, alpha(9)).is_err());
    ensure!(api.placement(id).is_err() && api.minimize(id).is_err());
    Ok(())
}

/// A read-only walk over the real desktop: whatever is open, the guard never offers a
/// window of this process, a shell surface or a window without a known owner. Prints
/// counts only, no titles.
#[test]
fn plt_native_window_targets_on_this_desktop_pass_the_guard() -> anyhow::Result<()> {
    let controller = WindowController::new(NativeWindows(()), DEFAULT_TRIGGERS);
    let all = NativeWindows(()).top_level()?;
    let targets = controller.targets()?;
    println!(
        "PLT-NATIVE {}",
        serde_json::json!({
            "test": "window-targets",
            "topLevelWindows": all.len(),
            "eligibleTargets": targets.len(),
        })
    );
    ensure!(targets.len() <= all.len());
    for target in &targets {
        ensure!(target.pid != std::process::id() && !target.executable.is_empty());
        ensure!(
            !PROTECTED_CLASSES
                .iter()
                .any(|class| class.eq_ignore_ascii_case(&target.class))
        );
        ensure!(
            !DEFAULT_TRIGGERS
                .iter()
                .any(|trigger| trigger.eq_ignore_ascii_case(&target.executable))
        );
    }
    Ok(())
}

/// Waits for an asynchronous window change of another thread.
fn eventually(mut check: impl FnMut() -> anyhow::Result<bool>) -> anyhow::Result<bool> {
    for _ in 0..100 {
        if check()? {
            return Ok(true);
        }
        thread::sleep(Duration::from_millis(50));
    }
    Ok(false)
}

/// Thread message that holds the pumping thread until it is released.
const HOLD: u32 = WM_APP + 6;

/// A visible window far off-screen, owned by a helper thread with its own message queue,
/// so a change posted to it waits for that thread. The thread can be held to model a
/// window whose thread has not reached its queue yet. Nothing on screen changes.
struct PumpedWindow {
    id: WindowId,
    thread: u32,
    held: mpsc::Receiver<()>,
    resume: mpsc::Sender<()>,
    join: Option<thread::JoinHandle<()>>,
}

impl PumpedWindow {
    fn start() -> anyhow::Result<Self> {
        let (ready_tx, ready) = mpsc::channel();
        let (held_tx, held) = mpsc::channel();
        let (resume, resumed) = mpsc::channel::<()>();
        let join = thread::spawn(move || {
            // SAFETY: a system window class, constant strings, no parent, menu or parameters.
            let created = unsafe {
                CreateWindowExW(
                    WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                    w!("STATIC"),
                    w!("reva-f06-pumped-window"),
                    WS_POPUP | WS_VISIBLE,
                    -20_000,
                    -20_000,
                    160,
                    100,
                    None,
                    None,
                    None,
                    None,
                )
            };
            let handle = match created {
                Ok(handle) => handle,
                Err(error) => {
                    let _ = ready_tx.send(Err(error.code().0));
                    return;
                }
            };
            // SAFETY: takes no arguments.
            let thread = unsafe { GetCurrentThreadId() };
            let _ = ready_tx.send(Ok((WindowId::from(handle), thread)));
            let mut message = MSG::default();
            // SAFETY: `message` is a live out structure; this thread owns the queue.
            while unsafe { GetMessageW(&raw mut message, None, 0, 0) }.0 > 0 {
                if message.message == HOLD {
                    let _ = held_tx.send(());
                    let _ = resumed.recv_timeout(WAIT);
                    continue;
                }
                // SAFETY: a message this thread has just received.
                unsafe {
                    let _ = TranslateMessage(&raw const message);
                    let _ = DispatchMessageW(&raw const message);
                }
            }
            // SAFETY: created by this thread and destroyed once, here.
            if unsafe { DestroyWindow(handle) }.is_err() {
                eprintln!("the pumped test window was not destroyed");
            }
        });
        let (id, thread) = ready
            .recv_timeout(WAIT)?
            .map_err(|code| anyhow::anyhow!("CreateWindowExW failed with {code:#010x}"))?;
        Ok(Self {
            id,
            thread,
            held,
            resume,
            join: Some(join),
        })
    }

    /// Holds the thread at its next message until [`Self::release`].
    fn hold(&self) -> anyhow::Result<()> {
        // SAFETY: by-value arguments.
        unsafe { PostThreadMessageW(self.thread, HOLD, WPARAM(0), LPARAM(0)) }?;
        self.held.recv_timeout(WAIT)?;
        Ok(())
    }

    fn release(&self) {
        let _ = self.resume.send(());
    }
}

impl Drop for PumpedWindow {
    fn drop(&mut self) {
        self.release();
        // SAFETY: by-value arguments.
        if unsafe { PostThreadMessageW(self.thread, WM_QUIT, WPARAM(0), LPARAM(0)) }.is_err() {
            eprintln!("the pumped test window thread was not asked to quit");
        }
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

/// The native backend, except that this test process does not count as Reva, so the
/// pumped window of a test thread can pass the guard. Everything else is [`NativeWindows`].
#[derive(Debug)]
struct NativeForeign;

impl WindowApi for NativeForeign {
    fn own_pid(&self) -> u32 {
        0
    }

    fn processes(&self) -> Option<Vec<(u32, String)>> {
        NativeWindows(()).processes()
    }

    fn top_level(&self) -> Result<Vec<WindowId>, PlatformError> {
        NativeWindows(()).top_level()
    }

    fn facts(&self, window: WindowId) -> Result<Facts, PlatformError> {
        NativeWindows(()).facts(window)
    }

    fn placement(&self, window: WindowId) -> Result<Placement, PlatformError> {
        NativeWindows(()).placement(window)
    }

    fn set_placement(&self, window: WindowId, placement: &Placement) -> Result<(), PlatformError> {
        NativeWindows(()).set_placement(window, placement)
    }

    fn minimize(&self, window: WindowId) -> Result<(), PlatformError> {
        NativeWindows(()).minimize(window)
    }

    fn set_topmost(&self, window: WindowId, topmost: bool) -> Result<(), PlatformError> {
        NativeWindows(()).set_topmost(window, topmost)
    }

    fn set_layering(&self, window: WindowId, layering: Layering) -> Result<(), PlatformError> {
        NativeWindows(()).set_layering(window, layering)
    }

    fn wait(&self) {
        NativeWindows(()).wait();
    }

    fn mark(&self, window: WindowId) -> Result<u64, PlatformError> {
        NativeWindows(()).mark(window)
    }

    fn unmark(&self, window: WindowId, mark: u64) -> Result<(), PlatformError> {
        NativeWindows(()).unmark(window, mark)
    }
}

/// The window adapter on [`NativeForeign`], through the gates.
fn open_native(bench: &Bench) -> Result<Session<WindowController<NativeForeign>>, PlatformError> {
    session::open(&bench.core, &bench.token(WINDOW_FEATURE)?, || {
        Ok(WindowController::new(NativeForeign, DEFAULT_TRIGGERS))
    })
}

/// R1 B4 and B5 on real windows. A window owned by another thread gets its topmost change
/// posted, as a window of another application does. With that thread answering, a policy
/// stop returns only once the undo shows, and alpha 200 with a color key comes back as
/// exactly that. With the thread held, the posted undo cannot land: the stop still returns
/// within the bound, and the session says the cleanup is unconfirmed instead of complete.
///
/// Ignored by default because it shows a window (off-screen): after that, this host no
/// longer lets the same process make a hidden window topmost, which breaks the hidden-window
/// test above when both run in one process (`evidence/platform/SYS-2-08/r1/
/// probe-hidden-topmost.txt`). The runner gives it a process of its own.
#[test]
#[ignore = "shows an off-screen window; run through tools/run_platform_native.ps1 (step thread-window)"]
fn plt_host_thread_window_stop_confirms_posted_undos() -> anyhow::Result<()> {
    const MAGENTA: u32 = 0x00FF_00FF;
    let window = PumpedWindow::start()?;
    let native = NativeWindows(());
    let original = alpha_and_key(200, MAGENTA);
    native.set_layering(window.id, original)?;

    // The owning thread answers.
    let bench = Bench::ready(WINDOW_FEATURE)?;
    let session = open_native(&bench)?;
    let target = session.describe(window.id)?;
    bench.confirmed(
        WINDOW_FEATURE,
        super::opacity_operation(&target, 50),
        |ticket| session.set_opacity(ticket, &target, 50),
    )??;
    bench.confirmed(
        WINDOW_FEATURE,
        super::topmost_operation(&target, true),
        |ticket| session.set_topmost(ticket, &target, true),
    )??;
    let changed = native.facts(window.id)?;
    let applied = changed.topmost && changed.layering == alpha_and_key(127, MAGENTA);
    bench
        .core
        .set_consent(PermissionKind::WindowsSystemControl, false);
    let stopped = native.facts(window.id)?;
    let answering = session.completion();

    // The owning thread is held while the stop runs.
    let bench = Bench::ready(WINDOW_FEATURE)?;
    let session = open_native(&bench)?;
    let target = session.describe(window.id)?;
    bench.confirmed(
        WINDOW_FEATURE,
        super::topmost_operation(&target, true),
        |ticket| session.set_topmost(ticket, &target, true),
    )??;
    window.hold()?;
    let started = Instant::now();
    bench
        .core
        .set_consent(PermissionKind::WindowsSystemControl, false);
    let stop_millis = started.elapsed().as_millis();
    let held = native.facts(window.id)?;
    let held_completion = session.completion();
    // O-18 / D-071: the core now hears that the undo was not read back.
    let core_unsettled = bench.core.unsettled();
    let core_says_complete = bench.core.shutdown();
    window.release();
    let landed = eventually(|| Ok(!native.facts(window.id)?.topmost))?;
    // One watchdog tick after the thread ran again: the core asks, the undo reads back.
    bench.tick();
    let core_unsettled_after_tick = bench.core.unsettled();
    let core_says_complete_after_tick = bench.core.shutdown();
    let completion_after_tick = session.completion();

    println!(
        "PLT-NATIVE {}",
        serde_json::json!({
            "test": "posted-undo-completion",
            "answering": {
                "opacityAndTopmostApplied": applied,
                "topmostUndoneWhenStopReturned": !stopped.topmost,
                "originalFlags": 3,
                "layeringAfterStop": format!("{:?}", stopped.layering),
                "layeringRestoredExactly": stopped.layering == original,
                "completion": format!("{answering:?}"),
            },
            "held": {
                "stopMillis": stop_millis,
                "stillTopmostWhenStopReturned": held.topmost,
                "completion": format!("{held_completion:?}"),
                "coreUnsettledWhenStopReturned": format!("{core_unsettled:?}"),
                "coreShutdownSaysComplete": core_says_complete,
                "undoLandedAfterRelease": landed,
                "coreUnsettledAfterTick": format!("{core_unsettled_after_tick:?}"),
                "coreShutdownSaysCompleteAfterTick": core_says_complete_after_tick,
                "completionAfterTick": format!("{completion_after_tick:?}"),
            },
        })
    );
    ensure!(applied, "the changes did not show");
    ensure!(
        !stopped.topmost && stopped.layering == original,
        "{stopped:?}"
    );
    ensure!(answering == Some(Completion::Confirmed));
    ensure!(held.topmost && held_completion == Some(Completion::Unconfirmed));
    ensure!(
        core_unsettled == [(WINDOW_FEATURE, Cleanup::Pending)] && !core_says_complete,
        "the core counted an unconfirmed stop as complete"
    );
    ensure!(landed, "the posted undo never landed");
    ensure!(
        core_unsettled_after_tick.is_empty()
            && core_says_complete_after_tick
            && completion_after_tick == Some(Completion::Confirmed),
        "the core did not settle once the undo read back"
    );
    native.set_layering(window.id, Layering::None)?;
    Ok(())
}

/// R1 B4a on a real window, Astra's sequence: the thread is held, so "topmost" is queued, and
/// the stop sends the undo behind it. When the stop returns the window reads "not topmost",
/// the state from before both changes, and the session says unconfirmed instead of complete.
/// After the thread runs again the window is watched for a second and must end not topmost.
/// Whether it was topmost in between is printed, not required: both changes may be applied
/// between two reads. Same off-screen window and runner step as the test above.
#[test]
#[ignore = "shows an off-screen window; run through tools/run_platform_native.ps1 (step thread-window)"]
fn plt_host_thread_window_queued_change_leaves_the_stop_unconfirmed() -> anyhow::Result<()> {
    let window = PumpedWindow::start()?;
    let native = NativeWindows(());
    let bench = Bench::ready(WINDOW_FEATURE)?;
    let session = open_native(&bench)?;
    let target = session.describe(window.id)?;
    window.hold()?;
    let change = bench.confirmed(
        WINDOW_FEATURE,
        super::topmost_operation(&target, true),
        |ticket| session.set_topmost(ticket, &target, true),
    )?;
    let started = Instant::now();
    revoke(&bench);
    let stop_millis = started.elapsed().as_millis();
    let at_stop = native.facts(window.id)?.topmost;
    let completion = session.completion();
    window.release();
    let mut seen_topmost = false;
    let watching = Instant::now();
    while watching.elapsed() < Duration::from_secs(1) {
        seen_topmost |= native.facts(window.id)?.topmost;
        thread::sleep(Duration::from_millis(1));
    }
    let at_end = native.facts(window.id)?.topmost;
    // O-18 / D-071: no read can prove this stop (B4a), so a tick must leave it pending, and
    // Host Exit must give it up as abandoned instead of waiting or calling it done.
    bench.tick();
    let core_after_tick = bench.core.unsettled();
    let exiting = Instant::now();
    let core_at_exit = bench.core.shutdown_and_wait();
    let exit_millis = exiting.elapsed().as_millis();
    println!(
        "PLT-NATIVE {}",
        serde_json::json!({
            "test": "queued-change-stop",
            "change": format!("{change:?}"),
            "stopMillis": stop_millis,
            "topmostWhenStopReturned": at_stop,
            "completion": format!("{completion:?}"),
            "topmostSeenAfterRelease": seen_topmost,
            "topmostAtEnd": at_end,
            "coreUnsettledAfterTick": format!("{core_after_tick:?}"),
            "coreUnsettledAtHostExit": format!("{core_at_exit:?}"),
            "hostExitMillis": exit_millis,
        })
    );
    ensure!(change == Err(PlatformError::Pending("SetWindowPos")));
    ensure!(!at_stop && completion == Some(Completion::Unconfirmed));
    ensure!(!at_end, "the window ended topmost");
    ensure!(core_after_tick == [(WINDOW_FEATURE, Cleanup::Pending)]);
    ensure!(core_at_exit == [(WINDOW_FEATURE, Cleanup::Abandoned)]);
    Ok(())
}

/// The whole guarded path against a window of another process: a small form shown by a
/// PowerShell helper this test starts and ends itself. The form is visible for a few
/// seconds. Run through `tools/run_platform_native.ps1 -IncludeForeignWindow`.
#[test]
#[ignore = "shows a helper window; run through tools/run_platform_native.ps1 -IncludeForeignWindow"]
fn plt_host_foreign_window_is_changed_and_put_back() -> anyhow::Result<()> {
    const SCRIPT: &str = "Add-Type -AssemblyName System.Windows.Forms; \
        $form = New-Object System.Windows.Forms.Form; \
        $form.Text = 'reva-f06-target'; $form.Width = 360; $form.Height = 220; \
        [void]$form.ShowDialog()";
    let mut helper = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", SCRIPT])
        .spawn()
        .context("the PowerShell helper starts")?;
    let helper_pid = helper.id();

    let outcome = (|| -> anyhow::Result<()> {
        let api = NativeWindows(());
        let mut controller = WindowController::new(NativeWindows(()), DEFAULT_TRIGGERS);
        let mut found = None;
        ensure!(
            eventually(|| {
                found = controller
                    .targets()?
                    .into_iter()
                    .find(|target| target.pid == helper_pid && target.title == "reva-f06-target");
                Ok(found.is_some())
            })?,
            "the helper window did not appear"
        );
        // Enumeration does not claim a window. Verify the helper before changing it.
        let target = controller.describe(found.context("the helper window")?.id)?;
        ensure!(target.pid == helper_pid && target.title == "reva-f06-target");
        let before = api.facts(target.id)?;
        ensure!(before.layering == Layering::None && !before.topmost && !before.minimized);
        let placement_before = api.placement(target.id)?;

        // Each call returns once the window shows the change (R1 B4).
        controller.set_opacity(&target, 60)?;
        controller.set_topmost(&target, true)?;
        let changed = api.facts(target.id)?;
        let applied = changed.topmost && changed.layering == alpha(153);

        controller.park(&target)?;
        let parked = api.facts(target.id)?.minimized;

        controller.restore(&target)?;
        let after = api.facts(target.id)?;
        let restored = !after.minimized && !after.topmost;
        println!(
            "PLT-NATIVE {}",
            serde_json::json!({
                "test": "foreign-window",
                "opacityAndTopmostApplied": applied,
                "parked": parked,
                "restored": restored,
                "layeringRemoved": after.layering == Layering::None,
                "placementRestored": api.placement(target.id)?.normal == placement_before.normal,
            })
        );
        ensure!(applied && parked && restored && after.layering == Layering::None);
        ensure!(api.placement(target.id)?.normal == placement_before.normal);

        // Cleanup on drop: opacity goes back even without an explicit restore.
        controller.set_opacity(&target, 70)?;
        drop(controller);
        ensure!(api.facts(target.id)?.layering == Layering::None);
        Ok(())
    })();

    // End only the helper this test started, whatever happened above.
    helper.kill().context("the helper is ended")?;
    helper.wait()?;
    outcome
}

/// The production entry point: the native adapter exists only behind the gates.
#[test]
fn plt_native_window_control_opens_only_through_the_gates() -> anyhow::Result<()> {
    let bench = Bench::ready(WINDOW_FEATURE)?;
    let stale = bench.token(WINDOW_FEATURE)?;
    bench.enter_safe_mode()?;
    let refused = super::open(&bench.core, &stale);
    ensure!(
        matches!(refused, Err(PlatformError::Denied(_))),
        "{refused:?}"
    );

    bench.leave_safe_mode()?;
    let session = super::open(&bench.core, &bench.token(WINDOW_FEATURE)?)?;
    // Read-only on the real desktop; nothing is changed and nothing is printed.
    ensure!(session.targets().is_ok());
    ensure!(session.close(&bench.core) == Completion::Confirmed);
    Ok(())
}

// --- R1 T2-01 / T2-02: window incarnation (fake backend unless named native) ---

/// Destroys the window on `id` and creates a new window object there, with the same process
/// and class: a handle reused by its own application.
fn replace(fake: &FakeWindows, id: WindowId) -> anyhow::Result<()> {
    let old = fake.state(id)?;
    let mut new = window(old.facts.pid, &old.facts.class);
    new.facts.title = "another document".to_owned();
    fake.desktop_mut().windows.insert(id.0, new);
    Ok(())
}

#[test]
fn r1_t2_01_a_replacement_on_the_same_handle_gets_no_change() -> anyhow::Result<()> {
    let bench = Bench::ready(WINDOW_FEATURE)?;
    let fake = FakeWindows::desktop();
    let session = open_fake(&bench, &fake)?;
    let target = session.describe(NOTEPAD)?;
    let token = bench.token(WINDOW_FEATURE)?;
    let topmost = bench.confirm(&token, super::topmost_operation(&target, true)?)?;
    let opacity = bench.confirm(&token, super::opacity_operation(&target, 50)?)?;
    let park = bench.confirm(&token, super::park_operation(&target)?)?;
    replace(&fake, NOTEPAD)?;
    let ticket = |id| Ticket {
        core: &bench.core,
        action: &token,
        id,
    };
    let gone = Err(PlatformError::Target(TargetRefusal::Gone));
    ensure!(session.set_topmost(ticket(topmost), &target, true) == gone);
    ensure!(session.set_opacity(ticket(opacity), &target, 50) == gone);
    ensure!(session.park(ticket(park), &target) == gone);
    ensure!(fake.changes().is_empty(), "{:?}", fake.changes());
    // Described again, the replacement is another target: the old preview does not fit it.
    let fresh = session.describe(NOTEPAD)?;
    ensure!(fresh.incarnation.is_some() && fresh.incarnation != target.incarnation);
    ensure!(super::topmost_operation(&fresh, true)? != super::topmost_operation(&target, true)?);
    Ok(())
}

#[test]
fn r1_t2_01_a_window_that_cannot_be_marked_is_not_a_target() -> anyhow::Result<()> {
    let fake = FakeWindows::desktop();
    fake.edit(NOTEPAD, |window| window.facts.incarnation = None)?;
    fake.desktop_mut().mark_denied = true;
    let bench = Bench::ready(WINDOW_FEATURE)?;
    let session = open_fake(&bench, &fake)?;
    ensure!(session.describe(NOTEPAD) == Err(ACCESS_DENIED));
    // The picker still lists it, but no change accepts a target without a verified mark.
    let listed = session
        .targets()?
        .into_iter()
        .find(|target| target.id() == NOTEPAD)
        .context("the picker lists the window")?;
    let unmarked = Err(PlatformError::NotVerified("the window identity"));
    ensure!(super::topmost_operation(&listed, true) == unmarked);
    ensure!(session.restore_operation(&listed) == unmarked);
    ensure!(fake.changes().is_empty());
    Ok(())
}

/// The window the journal recorded is no longer the same: its class changed, or its handle
/// now holds a replacement.
fn swap(fake: &FakeWindows, how: &str) -> anyhow::Result<()> {
    if how == "class" {
        fake.edit(NOTEPAD, |window| {
            window.facts.class = "ReplacementClass".to_owned();
        })
    } else {
        replace(fake, NOTEPAD)
    }
}

#[test]
fn r1_t2_02_restore_refuses_a_window_that_is_no_longer_the_same() -> anyhow::Result<()> {
    for how in ["class", "replacement"] {
        let bench = Bench::ready(WINDOW_FEATURE)?;
        let fake = FakeWindows::desktop();
        let session = open_fake(&bench, &fake)?;
        let notepad = session.describe(NOTEPAD)?;
        bench.confirmed(
            WINDOW_FEATURE,
            super::topmost_operation(&notepad, true),
            |ticket| session.set_topmost(ticket, &notepad, true),
        )??;
        let token = bench.token(WINDOW_FEATURE)?;
        let id = bench.confirm(&token, session.restore_operation(&notepad)?)?;
        swap(&fake, how)?;
        fake.desktop_mut().changes.clear();
        let ticket = Ticket {
            core: &bench.core,
            action: &token,
            id,
        };
        let result = session.restore(ticket, &notepad);
        ensure!(
            result == Err(PlatformError::Target(TargetRefusal::Gone)),
            "{how}: {result:?}"
        );
        ensure!(fake.changes().is_empty(), "{how}: {:?}", fake.changes());
        ensure!(session.close(&bench.core) == Completion::Confirmed, "{how}");
        ensure!(fake.changes().is_empty(), "{how}: the cleanup touched it");
    }
    Ok(())
}

#[test]
fn r1_t2_02_cleanup_skips_a_changed_window_and_still_undoes_the_others() -> anyhow::Result<()> {
    for how in ["class", "replacement"] {
        let bench = Bench::ready(WINDOW_FEATURE)?;
        let fake = FakeWindows::desktop();
        let session = open_fake(&bench, &fake)?;
        let (notepad, editor) = (session.describe(NOTEPAD)?, session.describe(EDITOR)?);
        for target in [&notepad, &editor] {
            bench.confirmed(
                WINDOW_FEATURE,
                super::topmost_operation(target, true),
                |ticket| session.set_topmost(ticket, target, true),
            )??;
        }
        swap(&fake, how)?;
        fake.desktop_mut().changes.clear();
        ensure!(session.close(&bench.core) == Completion::Confirmed, "{how}");
        // Only the editor got its undo; whatever now sits on the notepad handle got nothing.
        ensure!(
            fake.changes() == ["topmost:0x20"],
            "{how}: {:?}",
            fake.changes()
        );
        ensure!(!fake.state(EDITOR)?.facts.topmost, "{how}");
        // Both marks are released: neither window has anything left to undo.
        let unmarked: Vec<isize> = fake
            .desktop_mut()
            .unmarked
            .iter()
            .map(|&(id, _)| id)
            .collect();
        ensure!(
            unmarked.contains(&NOTEPAD.0) && unmarked.contains(&EDITOR.0),
            "{how}: {unmarked:?}"
        );
    }
    Ok(())
}

/// The native mark: per window, readable from another thread, removed only by its own value,
/// and gone with its window. A reused handle cannot be forced here; a new window is checked
/// to start without a mark whatever handle it got.
#[test]
fn plt_native_window_incarnation_mark_belongs_to_one_window() -> anyhow::Result<()> {
    let api = NativeWindows(());
    let (first, second) = (OwnWindow::create()?, OwnWindow::create()?);
    ensure!(api.facts(first.0)?.incarnation.is_none());
    ensure!(api.facts(second.0)?.incarnation.is_none());
    let mark = api.mark(first.0)?;
    ensure!(mark != 0 && api.facts(first.0)?.incarnation == Some(mark));
    ensure!(api.mark(first.0)? == mark, "a marked window keeps its mark");
    ensure!(
        api.facts(second.0)?.incarnation.is_none(),
        "the mark is per window"
    );
    let other = api.mark(second.0)?;
    ensure!(other != mark);
    let id = first.0;
    let seen = thread::spawn(move || NativeWindows(()).facts(id).map(|facts| facts.incarnation))
        .join()
        .map_err(|_| anyhow::anyhow!("the reader panicked"))??;
    ensure!(seen == Some(mark), "the mark lives on the window");
    api.unmark(first.0, other)?;
    ensure!(
        api.facts(first.0)?.incarnation == Some(mark),
        "another value removes nothing"
    );
    api.unmark(first.0, mark)?;
    ensure!(api.facts(first.0)?.incarnation.is_none());
    api.mark(first.0)?;
    drop(first);
    ensure!(api.facts(id) == Err(PlatformError::Target(TargetRefusal::Gone)));
    let third = OwnWindow::create()?;
    ensure!(
        api.facts(third.0)?.incarnation.is_none(),
        "a new window carries no mark (same handle: {})",
        third.0 == id
    );
    Ok(())
}

// --- R2 R1-T2-01 to R1-T2-04: ownership of the incarnation mark ---

/// A value another program could have left in the property Reva uses.
const FOREIGN: u64 = 0x51a7;
const UNMARKED: PlatformError = PlatformError::NotVerified("the window identity");

fn property_value(value: u64) -> anyhow::Result<HANDLE> {
    Ok(HANDLE(usize::try_from(value)? as *mut c_void))
}

/// Sets the mark property of a window of this test directly, as another program could.
fn set_property(id: WindowId, value: u64) -> anyhow::Result<()> {
    // SAFETY: a window of this test; the value is an opaque integer, never dereferenced.
    unsafe { SetPropW(id.handle(), super::MARK, Some(property_value(value)?)) }?;
    Ok(())
}

/// Removes the mark property of a window of this test, whatever it holds.
fn clear_property(id: WindowId) {
    // SAFETY: a window of this test; the removed value is an integer and needs no freeing.
    let _ = unsafe { RemovePropW(id.handle(), super::MARK) };
}

#[test]
fn r2_t2_01_a_mark_stays_while_another_controller_needs_it() -> anyhow::Result<()> {
    let fake = FakeWindows::desktop();
    let (mut writer, mut observer) = (controller(&fake), controller(&fake));
    let target = writer.describe(NOTEPAD)?;
    writer.set_topmost(&target, true)?;
    ensure!(observer.describe(NOTEPAD)?.incarnation == target.incarnation);
    ensure!(observer.undo_all() == Completion::Confirmed && observer.marks.is_empty());
    // The observer let go of the mark; the writer's undo still recognizes its window.
    ensure!(fake.state(NOTEPAD)?.facts.incarnation == target.incarnation);
    ensure!(fake.desktop_mut().unmarked.is_empty());
    ensure!(writer.undo_all() == Completion::Confirmed);
    let after = fake.state(NOTEPAD)?;
    ensure!(!after.facts.topmost && after.facts.incarnation.is_none());
    Ok(())
}

#[test]
fn r2_t2_01_a_listed_window_with_a_foreign_value_has_no_identity() -> anyhow::Result<()> {
    let fake = FakeWindows::desktop();
    fake.edit(NOTEPAD, |window| {
        window.facts.incarnation = Some(FOREIGN);
    })?;
    let controller = controller(&fake);
    let listed = controller
        .targets()?
        .into_iter()
        .find(|target| target.id() == NOTEPAD)
        .context("the picker lists the window")?;
    ensure!(listed.incarnation.is_none());
    ensure!(super::topmost_operation(&listed, true) == Err(UNMARKED));
    Ok(())
}

#[test]
fn r2_t2_01_native_foreign_property_is_neither_adopted_nor_removed() -> anyhow::Result<()> {
    let own = OwnWindow::create()?;
    let api = NativeWindows(());
    set_property(own.0, FOREIGN)?;
    ensure!(api.mark(own.0) == Err(UNMARKED));
    api.unmark(own.0, FOREIGN)?;
    let left = api.facts(own.0)?.incarnation;
    clear_property(own.0);
    ensure!(left == Some(FOREIGN), "the foreign value stays: {left:?}");
    Ok(())
}

#[test]
fn r2_t2_02_native_unmark_leaves_a_value_that_replaced_the_mark() -> anyhow::Result<()> {
    let own = OwnWindow::create()?;
    let (api, id) = (NativeWindows(()), own.0);
    let mark = api.mark(id)?;
    set_property(id, FOREIGN)?;
    api.unmark(id, mark)?;
    let replaced = api.facts(id)?.incarnation;
    // A value removed in a race goes back only where nothing was set since.
    clear_property(id);
    super::put_back(id.handle(), property_value(0x77)?);
    let restored = api.facts(id)?.incarnation;
    super::put_back(id.handle(), property_value(FOREIGN)?);
    let kept = api.facts(id)?.incarnation;
    clear_property(id);
    ensure!(replaced == Some(FOREIGN), "{replaced:?}");
    ensure!(restored == Some(0x77) && kept == Some(0x77));
    Ok(())
}

#[test]
fn r2_t2_02_native_concurrent_callers_get_one_mark() -> anyhow::Result<()> {
    let own = OwnWindow::create()?;
    let id = own.0;
    let start = Barrier::new(4);
    let marks = thread::scope(|scope| {
        let callers: Vec<_> = (0..4)
            .map(|_| {
                scope.spawn(|| {
                    start.wait();
                    NativeWindows(()).mark(id)
                })
            })
            .collect();
        callers
            .into_iter()
            .map(|caller| {
                caller
                    .join()
                    .map_err(|_| anyhow::anyhow!("a caller panicked"))
            })
            .collect::<anyhow::Result<Vec<_>>>()
    })?;
    let carried = NativeWindows(()).facts(id)?.incarnation;
    if let Some(mark) = carried {
        NativeWindows(()).unmark(id, mark)?;
    }
    ensure!(
        carried.is_some()
            && marks
                .iter()
                .all(|mark| mark.as_ref().ok() == carried.as_ref())
    );
    ensure!(NativeWindows(()).facts(id)?.incarnation.is_none());
    Ok(())
}

#[test]
fn r2_t2_03_a_mark_that_cannot_be_removed_is_kept_for_a_retry() -> anyhow::Result<()> {
    let fake = FakeWindows::desktop();
    let mut controller = controller(&fake);
    let mark = controller.describe(NOTEPAD)?.incarnation;
    fake.desktop_mut().unmark_refusals = 1;
    ensure!(controller.undo_all() == Completion::Unconfirmed);
    ensure!(controller.marks.len() == 1 && fake.state(NOTEPAD)?.facts.incarnation == mark);
    ensure!(controller.undo_all() == Completion::Confirmed && controller.marks.is_empty());
    ensure!(fake.state(NOTEPAD)?.facts.incarnation.is_none());
    Ok(())
}

/// A fake desktop for the facts and the effects, the real property list of a window of this
/// test for the marks: the controller's mark ownership against `SetPropW` and `RemovePropW`
/// without touching a window of the user.
#[derive(Debug, Clone)]
struct NativeMarks(FakeWindows);

impl NativeMarks {
    fn on(own: &OwnWindow) -> Self {
        let fake = FakeWindows::desktop();
        fake.desktop_mut()
            .windows
            .insert(own.0.0, window(10, "Notepad"));
        Self(fake)
    }
}

impl WindowApi for NativeMarks {
    fn own_pid(&self) -> u32 {
        self.0.own_pid()
    }

    fn processes(&self) -> Option<Vec<(u32, String)>> {
        self.0.processes()
    }

    fn top_level(&self) -> Result<Vec<WindowId>, PlatformError> {
        self.0.top_level()
    }

    fn facts(&self, id: WindowId) -> Result<Facts, PlatformError> {
        let mut facts = self.0.facts(id)?;
        facts.incarnation = super::read_mark(id.handle());
        Ok(facts)
    }

    fn placement(&self, id: WindowId) -> Result<Placement, PlatformError> {
        self.0.placement(id)
    }

    fn set_placement(&self, id: WindowId, placement: &Placement) -> Result<(), PlatformError> {
        self.0.set_placement(id, placement)
    }

    fn minimize(&self, id: WindowId) -> Result<(), PlatformError> {
        self.0.minimize(id)
    }

    fn set_topmost(&self, id: WindowId, topmost: bool) -> Result<(), PlatformError> {
        self.0.set_topmost(id, topmost)
    }

    fn set_layering(&self, id: WindowId, layering: Layering) -> Result<(), PlatformError> {
        self.0.set_layering(id, layering)
    }

    fn wait(&self) {
        self.0.wait();
    }

    fn mark(&self, id: WindowId) -> Result<u64, PlatformError> {
        NativeWindows(()).mark(id)
    }

    fn unmark(&self, id: WindowId, mark: u64) -> Result<(), PlatformError> {
        NativeWindows(()).unmark(id, mark)
    }
}

/// The race the second read cannot see: another program sets the property right before
/// `RemovePropW`. The removal takes that value; it is set again, the removal counts as not
/// done and the cleanup as unconfirmed, and the retry, which finds no mark of Reva's there any
/// more, leaves the other program's value alone.
#[test]
fn r2_t2_02_native_a_value_removed_in_the_last_gap_is_put_back_and_unconfirmed()
-> anyhow::Result<()> {
    let own = OwnWindow::create()?;
    let api = NativeMarks::on(&own);
    let mut controller = WindowController::new(api.clone(), DEFAULT_TRIGGERS);
    let target = controller.describe(own.0)?;
    controller.set_topmost(&target, true)?;
    let id = own.0;
    super::before_remove::install(move || {
        if set_property(id, FOREIGN).is_err() {
            eprintln!("the race value was not set");
        }
    });
    let first = controller.undo_all();
    let (kept, after_first) = (controller.marks.len(), api.facts(id)?.incarnation);
    let retry = controller.undo_all();
    let (left, after_retry) = (controller.marks.len(), api.facts(id)?.incarnation);
    clear_property(id);
    ensure!(
        !api.0.state(id)?.facts.topmost,
        "the undo ran before the mark removal"
    );
    ensure!(
        first == Completion::Unconfirmed && kept == 1,
        "{first:?} {kept}"
    );
    ensure!(
        after_first == Some(FOREIGN),
        "the removed value is back: {after_first:?}"
    );
    ensure!(
        retry == Completion::Confirmed && left == 0,
        "{retry:?} {left}"
    );
    ensure!(
        after_retry == Some(FOREIGN),
        "the retry left it: {after_retry:?}"
    );
    Ok(())
}

/// The native removal on its own: a value that took the mark's place in the last gap is not
/// reported as the mark's removal.
#[test]
fn r2_t2_02_native_unmark_reports_a_removed_foreign_value() -> anyhow::Result<()> {
    let own = OwnWindow::create()?;
    let (api, id) = (NativeWindows(()), own.0);
    let mark = api.mark(id)?;
    super::before_remove::install(move || {
        if set_property(id, FOREIGN).is_err() {
            eprintln!("the race value was not set");
        }
    });
    let result = api.unmark(id, mark);
    let after = api.facts(id)?.incarnation;
    clear_property(id);
    ensure!(
        result == Err(UNMARKED) && after == Some(FOREIGN),
        "{result:?} {after:?}"
    );
    Ok(())
}

#[test]
fn r2_t2_04_no_mark_is_issued_twice() -> anyhow::Result<()> {
    let mut registry = super::MarkerRegistry::new();
    let budget = super::MARK_BUDGET;
    // Hash outputs that differ only in the low bit are different marks.
    ensure!(registry.issue(0x100, budget) == 0x100 && registry.issue(0x101, budget) == 0x101);
    // The same output again, twice: each time a value never issued before.
    ensure!(registry.issue(0x100, budget) == 0x102 && registry.issue(0x100, budget) == 0x103);
    ensure!(registry.issue(99, budget) == 99 && registry.issue(99, budget) == 100);
    ensure!(registry.issue(0, budget) == 1, "0 is no mark");
    // A repeat at the top of the range skips 0 and the issued 1.
    ensure!(registry.issue(u64::MAX, budget) == u64::MAX);
    ensure!(registry.issue(u64::MAX, budget) == 2);
    // 0x100, 0x101, 0x102, 0x103, 99, 100, 1, u64::MAX, 2: nine marks, all different.
    ensure!(registry.issued.len() == 9);

    // The process allocator: different marks, never 0.
    let (first, second) = (super::fresh_mark(), super::fresh_mark());
    ensure!(first != 0 && second != 0 && first != second);
    Ok(())
}

/// Exhaustion on the real budget, in a registry of the test's own: the last mark allowed is
/// issued and was never issued before, every later request is refused, and nothing is issued
/// twice. The process registry is not touched.
#[test]
fn r2_t2_04_a_spent_budget_fails_closed_for_good() -> anyhow::Result<()> {
    let budget = super::MARK_BUDGET;
    let last_free = u64::try_from(budget)?;
    let mut registry = super::MarkerRegistry::new();
    // One short of the budget: marks 1 to budget - 1 are taken.
    registry.issued = (1..last_free).collect();
    ensure!(registry.issued.len() == budget - 1);
    // The candidate is taken; the allocator moves on to the one value left.
    let last = registry.issue(last_free - 1, budget);
    ensure!(last == last_free, "the last allowed mark: {last:#x}");
    ensure!(registry.issued.len() == budget);
    for candidate in [last_free + 1, 0, 1, last, u64::MAX] {
        ensure!(
            registry.issue(candidate, budget) == 0,
            "refused after the budget"
        );
    }
    ensure!(
        registry.issued.len() == budget,
        "nothing issued after the budget"
    );
    ensure!(
        registry.issued.iter().copied().eq(1..=last_free),
        "each mark once"
    );
    Ok(())
}

/// A backend without a mark to give: the window is no target, and nothing is changed.
#[test]
fn r2_t2_04_no_mark_to_give_is_no_target_and_no_effect() -> anyhow::Result<()> {
    let fake = FakeWindows::desktop();
    fake.edit(NOTEPAD, |window| window.facts.incarnation = Some(0))?;
    let bench = Bench::ready(WINDOW_FEATURE)?;
    let session = open_fake(&bench, &fake)?;
    ensure!(session.describe(NOTEPAD) == Err(UNMARKED));
    ensure!(fake.changes().is_empty() && fake.desktop_mut().unmarked.is_empty());
    ensure!(session.close(&bench.core) == Completion::Confirmed);
    ensure!(fake.changes().is_empty());
    Ok(())
}

// --- R3 R2-T2-01: every journal entry has its controller's own claim on the mark ---

/// How many controllers claim the mark `target` carries; `None` once the registry forgot it.
fn claims(target: &Target) -> Option<usize> {
    let mark = target.incarnation?;
    super::markers().claims.get(&(target.id.0, mark)).copied()
}

/// A target of another session, or of the picker, which this session never described: the
/// change claims its mark first, so the other session's cleanup leaves the mark this undo
/// needs, and the undo still puts the window back.
#[test]
fn r3_r2_t2_01_a_borrowed_or_listed_target_is_claimed_before_its_change() -> anyhow::Result<()> {
    for listed in [false, true] {
        let bench = Bench::ready(WINDOW_FEATURE)?;
        let fake = FakeWindows::desktop();
        let (first, second) = (open_fake(&bench, &fake)?, open_fake(&bench, &fake)?);
        let described = first.describe(NOTEPAD)?;
        let target = if listed {
            second
                .targets()?
                .into_iter()
                .find(|target| target.id() == NOTEPAD)
                .context("the picker lists the window")?
        } else {
            described.clone()
        };
        ensure!(target.incarnation == described.incarnation && claims(&described) == Some(1));
        bench.confirmed(
            WINDOW_FEATURE,
            super::topmost_operation(&target, true),
            |ticket| second.set_topmost(ticket, &target, true),
        )??;
        ensure!(
            claims(&described) == Some(2),
            "{listed}: the change claimed the mark"
        );
        let held =
            second.with(|controller| Ok((controller.marks.len(), controller.journal.len())))?;
        ensure!(held == (1, 1), "{listed}: {held:?}");
        ensure!(first.close(&bench.core) == Completion::Confirmed);
        ensure!(
            fake.state(NOTEPAD)?.facts.incarnation == described.incarnation,
            "{listed}: the mark stays for the second undo"
        );
        ensure!(second.close(&bench.core) == Completion::Confirmed);
        let after = fake.state(NOTEPAD)?.facts;
        ensure!(!after.topmost, "{listed}: the change was put back");
        ensure!(after.incarnation.is_none() && claims(&described).is_none());
    }
    Ok(())
}

/// A target whose mark its controller already let go of is refused by every change before
/// anything is sent: the mark is no longer Reva's to claim.
#[test]
fn r3_r2_t2_01_a_target_whose_mark_was_let_go_gets_no_change() -> anyhow::Result<()> {
    let fake = FakeWindows::desktop();
    let (mut first, mut second) = (controller(&fake), controller(&fake));
    let target = first.describe(NOTEPAD)?;
    ensure!(first.undo_all() == Completion::Confirmed && claims(&target).is_none());
    fake.desktop_mut().changes.clear();
    ensure!(second.set_topmost(&target, true) == Err(UNMARKED));
    ensure!(second.set_opacity(&target, 50) == Err(UNMARKED));
    ensure!(second.park(&target) == Err(UNMARKED));
    ensure!(fake.changes().is_empty() && second.journal.is_empty() && second.marks.is_empty());
    ensure!(second.undo_all() == Completion::Confirmed && fake.changes().is_empty());
    Ok(())
}

// --- R3 R2-T2-02: one original state per window incarnation and kind of change ---

/// The window incarnation of `target` in the registry.
fn key_of(target: &Target) -> anyhow::Result<(isize, u64)> {
    Ok((
        target.id.0,
        target.incarnation.context("a described target")?,
    ))
}

/// How many controllers owe the original topmost and layering of `key`.
fn owners(key: (isize, u64)) -> (Option<usize>, Option<usize>) {
    let markers = super::markers();
    (
        markers.topmost.get(&key).map(|original| original.owners),
        markers.layering.get(&key).map(|original| original.owners),
    )
}

/// Two writers, A then B, on one window; the first to close leaves the window as the other
/// has it, and the last puts back the state from before A's change, whichever order.
#[test]
fn r3_r2_t2_02_two_writers_restore_the_original_state_in_either_order() -> anyhow::Result<()> {
    for a_first in [true, false] {
        let fake = FakeWindows::desktop();
        let (mut a, mut b) = (controller(&fake), controller(&fake));
        let ta = a.describe(NOTEPAD)?;
        a.set_topmost(&ta, true)?;
        a.set_opacity(&ta, 50)?;
        let tb = b.describe(NOTEPAD)?;
        b.set_topmost(&tb, false)?;
        b.set_opacity(&tb, 80)?;
        let key = key_of(&ta)?;
        // B owes A's original state, not the state A left.
        let recorded = b
            .journal
            .first()
            .map(|entry| (entry.topmost, entry.layering));
        ensure!(
            recorded == Some((Some(false), Some(Layering::None))),
            "{recorded:?}"
        );
        ensure!(owners(key) == (Some(2), Some(2)));
        let (early, late) = if a_first {
            (&mut a, &mut b)
        } else {
            (&mut b, &mut a)
        };
        fake.desktop_mut().changes.clear();
        ensure!(early.undo_all() == Completion::Confirmed, "{a_first}");
        ensure!(fake.changes().is_empty(), "{a_first}: {:?}", fake.changes());
        ensure!(owners(key) == (Some(1), Some(1)));
        ensure!(fake.state(NOTEPAD)?.facts.incarnation == ta.incarnation);
        ensure!(late.undo_all() == Completion::Confirmed, "{a_first}");
        let after = fake.state(NOTEPAD)?.facts;
        ensure!(
            !after.topmost && after.layering == Layering::None,
            "{a_first}: {after:?}"
        );
        ensure!(after.incarnation.is_none() && owners(key) == (None, None));
    }
    Ok(())
}

/// The last owner's undo fails: its part, the shared original state and the mark all stay,
/// the cleanup is unconfirmed, and the retry puts the original state back. In either order.
#[test]
fn r3_r2_t2_02_a_failed_last_undo_keeps_the_original_for_the_retry() -> anyhow::Result<()> {
    for a_first in [true, false] {
        let fake = FakeWindows::desktop();
        let (mut a, mut b) = (controller(&fake), controller(&fake));
        let ta = a.describe(NOTEPAD)?;
        a.set_topmost(&ta, true)?;
        a.set_opacity(&ta, 50)?;
        let tb = b.describe(NOTEPAD)?;
        b.set_opacity(&tb, 80)?;
        b.set_topmost(&tb, false)?;
        let key = key_of(&ta)?;
        let (early, late) = if a_first {
            (&mut a, &mut b)
        } else {
            (&mut b, &mut a)
        };
        ensure!(early.undo_all() == Completion::Confirmed, "{a_first}");
        {
            let mut desktop = fake.desktop_mut();
            desktop.layering_denied = true;
            desktop.topmost_denied = true;
        }
        ensure!(late.undo_all() == Completion::Unconfirmed, "{a_first}");
        ensure!(
            owners(key) == (Some(1), Some(1)),
            "{a_first}: nothing given up"
        );
        ensure!(late.journal.len() == 1 && late.marks.len() == 1);
        ensure!(fake.state(NOTEPAD)?.facts.incarnation == ta.incarnation);
        // A partial retry: the layering undo goes through, the topmost one still fails.
        fake.desktop_mut().layering_denied = false;
        ensure!(late.undo_all() == Completion::Unconfirmed, "{a_first}");
        ensure!(owners(key) == (Some(1), None) && late.journal.len() == 1);
        ensure!(fake.state(NOTEPAD)?.facts.layering == Layering::None);
        fake.desktop_mut().topmost_denied = false;
        ensure!(late.undo_all() == Completion::Confirmed, "{a_first}");
        let after = fake.state(NOTEPAD)?.facts;
        ensure!(!after.topmost && after.layering == Layering::None);
        ensure!(after.incarnation.is_none() && owners(key) == (None, None));
        ensure!(late.journal.is_empty() && late.marks.is_empty());
    }
    Ok(())
}

/// A controller dropped while another one still owes the same original state gives its
/// part up without touching the window; the other, now the last owner, puts it back.
#[test]
fn r3_r2_t2_02_a_dropped_owner_leaves_the_original_to_the_other() -> anyhow::Result<()> {
    let fake = FakeWindows::desktop();
    let (mut a, mut b) = (controller(&fake), controller(&fake));
    let ta = a.describe(NOTEPAD)?;
    a.set_opacity(&ta, 50)?;
    let tb = b.describe(NOTEPAD)?;
    b.set_opacity(&tb, 80)?;
    let key = key_of(&ta)?;
    fake.desktop_mut().changes.clear();
    drop(a);
    ensure!(fake.changes().is_empty(), "{:?}", fake.changes());
    ensure!(owners(key) == (None, Some(1)));
    ensure!(b.undo_all() == Completion::Confirmed);
    ensure!(fake.state(NOTEPAD)?.facts.layering == Layering::None && owners(key) == (None, None));
    Ok(())
}

/// Through the sessions: a restore of a part another session still owes only gives it up
/// and leaves the window alone; a restore approved while the part was shared is refused once
/// it is no longer shared, since it would now put the original state back; a fresh approval
/// does that.
#[test]
fn r3_r2_t2_02_a_restore_gives_up_a_shared_part_and_follows_its_plan() -> anyhow::Result<()> {
    let bench = Bench::ready(WINDOW_FEATURE)?;
    let fake = FakeWindows::desktop();
    let (a, b) = (open_fake(&bench, &fake)?, open_fake(&bench, &fake)?);
    let ta = a.describe(NOTEPAD)?;
    bench.confirmed(
        WINDOW_FEATURE,
        super::topmost_operation(&ta, true),
        |ticket| a.set_topmost(ticket, &ta, true),
    )??;
    let tb = b.describe(NOTEPAD)?;
    bench.confirmed(
        WINDOW_FEATURE,
        super::opacity_operation(&tb, 50),
        |ticket| b.set_opacity(ticket, &tb, 50),
    )??;
    bench.confirmed(
        WINDOW_FEATURE,
        super::topmost_operation(&tb, true),
        |ticket| b.set_topmost(ticket, &tb, true),
    )??;
    let token = bench.token(WINDOW_FEATURE)?;
    let shared_plan = b.restore_operation(&tb)?;
    ensure!(format!("{shared_plan:?}").contains("left to other controllers: topmost=true"));
    let stale = bench.confirm(&token, shared_plan)?;

    let plan = a.restore_operation(&ta)?;
    ensure!(format!("{plan:?}").contains("left to other controllers: topmost=true"));
    fake.desktop_mut().changes.clear();
    bench.confirmed(WINDOW_FEATURE, Ok(plan), |ticket| a.restore(ticket, &ta))??;
    ensure!(fake.changes().is_empty(), "{:?}", fake.changes());
    ensure!(
        fake.state(NOTEPAD)?.facts.topmost,
        "the other session's change stays"
    );

    let ticket = Ticket {
        core: &bench.core,
        action: &token,
        id: stale,
    };
    ensure!(b.restore(ticket, &tb) == Err(PlatformError::Unconfirmed(ConfirmationError::Mismatch)));
    ensure!(fake.changes().is_empty());

    let plan = b.restore_operation(&tb)?;
    ensure!(format!("{plan:?}").contains("left to other controllers: topmost=false"));
    bench.confirmed(WINDOW_FEATURE, Ok(plan), |ticket| b.restore(ticket, &tb))??;
    let after = fake.state(NOTEPAD)?.facts;
    ensure!(!after.topmost && after.layering == Layering::None);
    ensure!(a.close(&bench.core) == Completion::Confirmed);
    ensure!(b.close(&bench.core) == Completion::Confirmed);
    ensure!(fake.state(NOTEPAD)?.facts.incarnation.is_none());
    Ok(())
}

/// The last owner dropped with an undo it could not confirm: no controller is left to retry
/// it, so the record goes and the change stays (the drop limit of R1-T2-03), instead of a
/// stale original that a later controller would hand over to nobody.
#[test]
fn r3_r2_t2_02_a_dropped_last_owner_leaves_no_stale_original() -> anyhow::Result<()> {
    let fake = FakeWindows::desktop();
    let mut a = controller(&fake);
    let ta = a.describe(NOTEPAD)?;
    a.set_opacity(&ta, 50)?;
    let key = key_of(&ta)?;
    fake.desktop_mut().layering_denied = true;
    drop(a);
    ensure!(owners(key) == (None, None));
    ensure!(fake.state(NOTEPAD)?.facts.layering != Layering::None);
    Ok(())
}

// --- R4 R3-T2-01..03: reservations and generations of the shared original states ---
//
// Every scenario runs once per kind of change (0 topmost, 1 layering, 2 placement), on its
// own thread with a time bound: a reentrant hook that met a lock held on the same thread
// would hang, and the bound turns that into a failure instead.

use super::checkpoint;
use std::cell::RefCell;
use std::rc::Rc;

const KINDS: [&str; 3] = ["topmost", "layering", "placement"];

/// Runs `scenario` on a thread of its own and fails if it does not end within [`WAIT`].
fn no_deadlock(
    name: &'static str,
    scenario: impl FnOnce() -> anyhow::Result<()> + Send + 'static,
) -> anyhow::Result<()> {
    let (done, finished) = mpsc::channel();
    thread::spawn(move || {
        let _ = done.send(scenario());
    });
    finished
        .recv_timeout(WAIT)
        .map_err(|_| anyhow::anyhow!("{name}: no end within the bound (deadlock)"))?
        .with_context(|| name.to_owned())
}

/// The change of kind `kind`: topmost on, opacity `percent`, or parking.
fn change(c: &mut Controller, t: &Target, kind: usize, percent: u8) -> Result<(), PlatformError> {
    match kind {
        0 => c.set_topmost(t, true),
        1 => c.set_opacity(t, percent),
        _ => c.park(t),
    }
}

/// The window's state of kind `kind`, as text: topmost, layering, or minimized and placement.
fn look(fake: &FakeWindows, kind: usize) -> anyhow::Result<String> {
    let window = fake.state(NOTEPAD)?;
    Ok(match kind {
        0 => format!("{}", window.facts.topmost),
        1 => format!("{:?}", window.facts.layering),
        _ => format!("{} {:?}", window.facts.minimized, window.placement),
    })
}

/// The user brings a parked window back and moves it, so it can be parked again.
fn unpark(fake: &FakeWindows, left: i32) -> anyhow::Result<()> {
    fake.edit(NOTEPAD, |window| {
        window.facts.minimized = false;
        window.placement = placement(left);
    })
}

/// The record of kind `kind` on `key`: owners, generation, whether someone holds it, and its
/// original state as text (the placement's as the window state of `look` would show it
/// unparked).
fn record(kind: usize, key: (isize, u64)) -> Option<(usize, u64, bool, String)> {
    let markers = super::markers();
    match kind {
        0 => markers.topmost.get(&key).map(|o| {
            let state = o.state.map(|s| s.to_string()).unwrap_or_default();
            (o.owners, o.generation, o.busy.is_some(), state)
        }),
        1 => markers.layering.get(&key).map(|o| {
            let state = o.state.map(|s| format!("{s:?}")).unwrap_or_default();
            (o.owners, o.generation, o.busy.is_some(), state)
        }),
        _ => markers.placement.get(&key).map(|o| {
            let state = o.state.map(|s| format!("false {s:?}")).unwrap_or_default();
            (o.owners, o.generation, o.busy.is_some(), state)
        }),
    }
}

/// The checkpoint of kind `kind` among `points`.
fn at(kind: usize, points: [&'static str; 3]) -> &'static str {
    points.get(kind).copied().unwrap_or("none")
}

/// R3-T2-01: the last owner's cleanup runs after another controller read the window and
/// before it reserved its change. The change reads the window again under its reservation:
/// its original state is the state after that cleanup, not the reading before it.
#[test]
fn r4_r3_t2_01_a_cleanup_before_the_reservation_leaves_a_fresh_original() -> anyhow::Result<()> {
    for (kind, &name) in KINDS.iter().enumerate() {
        no_deadlock(name, move || {
            let fake = FakeWindows::desktop();
            let a = Rc::new(RefCell::new(controller(&fake)));
            let mut b = controller(&fake);
            let t = a.borrow_mut().describe(NOTEPAD)?;
            let key = key_of(&t)?;
            let before = look(&fake, kind)?;
            change(&mut a.borrow_mut(), &t, kind, 40)?;
            if kind == 2 {
                unpark(&fake, 200)?;
            }
            let seen = Rc::new(RefCell::new(None));
            let (closing, target, out) = (Rc::clone(&a), t.clone(), Rc::clone(&seen));
            checkpoint::install(
                at(
                    kind,
                    [
                        "before-reserve-topmost",
                        "before-reserve-layering",
                        "before-reserve-placement",
                    ],
                ),
                move || {
                    let mut a = closing.borrow_mut();
                    let restored = if kind == 2 {
                        a.restore(&target)
                    } else {
                        Ok(())
                    };
                    *out.borrow_mut() = Some((restored, a.undo_all(), record(kind, key)));
                },
            );
            change(&mut b, &t, kind, 70)?;
            let cleanup = seen.borrow_mut().take();
            ensure!(
                cleanup == Some((Ok(()), Completion::Confirmed, None)),
                "the cleanup ran first and finished: {cleanup:?}"
            );
            let joined = record(kind, key);
            ensure!(
                joined.as_ref().map(|r| (r.0, r.2, r.3.as_str()))
                    == Some((1, false, before.as_str())),
                "B's original is the state after the cleanup: {joined:?} vs {before}"
            );
            ensure!(look(&fake, kind)? != before, "B's change shows");
            let restored = if kind == 2 { b.restore(&t) } else { Ok(()) };
            ensure!(restored.is_ok() && b.undo_all() == Completion::Confirmed);
            ensure!(look(&fake, kind)? == before && record(kind, key).is_none());
            Ok(())
        })?;
    }
    Ok(())
}

/// While a change holds its reservation (after it joined, before it reads the window), a
/// change of a third controller is refused before any effect, the cleanup of the other owner
/// only hands its part over, and nothing moves the generation. No lock is held across the
/// window calls, so none of this blocks.
#[test]
fn r4_r3_t2_01_a_reserved_change_refuses_others_and_keeps_its_generation() -> anyhow::Result<()> {
    for (kind, &name) in KINDS.iter().enumerate() {
        no_deadlock(name, move || {
            let fake = FakeWindows::desktop();
            let a = Rc::new(RefCell::new(controller(&fake)));
            let c = Rc::new(RefCell::new(controller(&fake)));
            let mut b = controller(&fake);
            let t = a.borrow_mut().describe(NOTEPAD)?;
            let key = key_of(&t)?;
            let before = look(&fake, kind)?;
            change(&mut a.borrow_mut(), &t, kind, 40)?;
            if kind == 2 {
                unpark(&fake, 200)?;
            }
            let generation = record(kind, key).map(|r| r.1);
            let seen = Rc::new(RefCell::new(Vec::new()));
            let (owner, third, target, out, copy) = (
                Rc::clone(&a),
                Rc::clone(&c),
                t.clone(),
                Rc::clone(&seen),
                fake.clone(),
            );
            checkpoint::install(
                at(
                    kind,
                    [
                        "reserved-topmost",
                        "reserved-layering",
                        "reserved-placement",
                    ],
                ),
                move || {
                    let mut out = out.borrow_mut();
                    out.push(format!("held {:?}", record(kind, key)));
                    copy.desktop_mut().changes.clear();
                    let refused = change(&mut third.borrow_mut(), &target, kind, 90);
                    out.push(format!("third {refused:?} {:?}", copy.changes()));
                    let handed = owner.borrow_mut().undo_all();
                    out.push(format!(
                        "owner {handed:?} {:?} {:?}",
                        copy.changes(),
                        record(kind, key)
                    ));
                },
            );
            change(&mut b, &t, kind, 70)?;
            let seen = seen.borrow_mut().split_off(0);
            let next = generation.map(|g| g + 1);
            ensure!(
                seen.first()
                    == Some(&format!(
                        "held {:?}",
                        next.zip(record(kind, key).map(|r| r.3))
                            .map(|(g, s)| (2, g, true, s))
                    )),
                "B joined when it reserved, generation moved once: {seen:?}"
            );
            let busy = "third Err(Unavailable { capability: WindowControl, reason: \"another session is changing or putting back this window right now\" }) []";
            ensure!(seen.get(1).map(String::as_str) == Some(busy), "{seen:?}");
            let handed = format!(
                "owner Confirmed [] {:?}",
                next.zip(record(kind, key).map(|r| r.3))
                    .map(|(g, s)| (1, g, true, s))
            );
            ensure!(
                seen.get(2) == Some(&handed),
                "the owner handed over: {seen:?}"
            );
            ensure!(record(kind, key).map(|r| (r.0, r.1, r.2)) == next.map(|g| (1, g, false)));
            ensure!(look(&fake, kind)? != before && c.borrow().journal.is_empty());
            let restored = if kind == 2 { b.restore(&t) } else { Ok(()) };
            ensure!(restored.is_ok() && b.undo_all() == Completion::Confirmed);
            ensure!(look(&fake, kind)? == before && record(kind, key).is_none());
            Ok(())
        })?;
    }
    Ok(())
}

/// R3-T2-03: a change joins after the last owner reserved its undo and before the undo was
/// applied. The change supersedes the undo: the cleanup hands the part over without touching
/// the window, so the change stays, and a restore keeps the part and reports `Mismatch`.
#[test]
fn r4_r3_t2_03_a_change_supersedes_an_undo_not_yet_applied() -> anyhow::Result<()> {
    for (kind, &name) in KINDS.iter().enumerate() {
        // The cleanup never unparks, so parking is put back by a restore.
        for cleanup in [true, false] {
            if kind == 2 && cleanup {
                continue;
            }
            no_deadlock(name, move || {
                let fake = FakeWindows::desktop();
                let mut a = controller(&fake);
                let b = Rc::new(RefCell::new(controller(&fake)));
                let t = a.describe(NOTEPAD)?;
                let key = key_of(&t)?;
                let before = look(&fake, kind)?;
                change(&mut a, &t, kind, 40)?;
                let seen = Rc::new(RefCell::new(None));
                let (joining, target, out, copy) =
                    (Rc::clone(&b), t.clone(), Rc::clone(&seen), fake.clone());
                checkpoint::install(
                    at(kind, ["undo-topmost", "undo-layering", "undo-placement"]),
                    move || {
                        let held = record(kind, key);
                        if kind == 2 && unpark(&copy, 200).is_err() {
                            return;
                        }
                        let joined = change(&mut joining.borrow_mut(), &target, kind, 70);
                        *out.borrow_mut() = Some((held, joined, record(kind, key)));
                    },
                );
                fake.desktop_mut().changes.clear();
                let ended = if cleanup {
                    a.undo_all() == Completion::Confirmed
                } else {
                    a.restore(&t) == Err(PlatformError::Unconfirmed(ConfirmationError::Mismatch))
                };
                let during = seen.borrow_mut().take();
                let joined = during.as_ref().map(|(held, joined, after)| {
                    (
                        held.as_ref().map(|r| (r.0, r.2)),
                        joined.is_ok(),
                        after.as_ref().map(|r| r.0),
                    )
                });
                ensure!(
                    joined == Some((Some((1, true)), true, Some(2))),
                    "undo reserved by the last owner; the change joined: {during:?}"
                );
                ensure!(ended, "{cleanup}: the undo was superseded");
                let b_state = look(&fake, kind)?;
                ensure!(
                    b_state != before,
                    "{cleanup}: B's change was not overwritten"
                );
                let owners = record(kind, key).map(|r| (r.0, r.2));
                ensure!(
                    owners == Some((if cleanup { 1 } else { 2 }, false)),
                    "{cleanup}: {owners:?}"
                );
                if !cleanup {
                    ensure!(a.journal.len() == 1, "the restore keeps the part");
                    ensure!(a.undo_all() == Completion::Confirmed && look(&fake, kind)? == b_state);
                }
                let mut b = b.borrow_mut();
                let restored = if kind == 2 { b.restore(&t) } else { Ok(()) };
                ensure!(restored.is_ok() && b.undo_all() == Completion::Confirmed);
                ensure!(look(&fake, kind)? == before && record(kind, key).is_none());
                Ok(())
            })?;
        }
    }
    Ok(())
}

/// Once the last owner's undo applies, a change of another controller is refused before any
/// effect instead of waiting; the undo completes, and the change is accepted afterwards.
#[test]
fn r4_r3_t2_03_an_undo_being_applied_refuses_a_change() -> anyhow::Result<()> {
    for (kind, &name) in KINDS.iter().enumerate() {
        no_deadlock(name, move || {
            let fake = FakeWindows::desktop();
            let mut a = controller(&fake);
            let b = Rc::new(RefCell::new(controller(&fake)));
            let t = a.describe(NOTEPAD)?;
            let key = key_of(&t)?;
            let before = look(&fake, kind)?;
            change(&mut a, &t, kind, 40)?;
            let seen = Rc::new(RefCell::new(None));
            let (joining, target, out) = (Rc::clone(&b), t.clone(), Rc::clone(&seen));
            checkpoint::install(
                at(
                    kind,
                    [
                        "applying-topmost",
                        "applying-layering",
                        "applying-placement",
                    ],
                ),
                move || {
                    let refused = change(&mut joining.borrow_mut(), &target, kind, 70);
                    *out.borrow_mut() = Some((refused, record(kind, key).map(|r| (r.0, r.2))));
                },
            );
            let restored = if kind == 2 { a.restore(&t) } else { Ok(()) };
            ensure!(restored.is_ok() && a.undo_all() == Completion::Confirmed);
            let during = seen.borrow_mut().take();
            ensure!(
                during == Some((Err(super::BUSY), Some((1, true)))),
                "{during:?}"
            );
            ensure!(look(&fake, kind)? == before && record(kind, key).is_none());
            ensure!(
                b.borrow().journal.is_empty(),
                "the refused change recorded nothing"
            );
            change(&mut b.borrow_mut(), &t, kind, 70)?;
            ensure!(look(&fake, kind)? != before);
            let mut b = b.borrow_mut();
            let restored = if kind == 2 { b.restore(&t) } else { Ok(()) };
            ensure!(restored.is_ok() && b.undo_all() == Completion::Confirmed);
            ensure!(look(&fake, kind)? == before);
            Ok(())
        })?;
    }
    Ok(())
}

/// A failed last-owner undo ends its reservation and keeps the original state, the part and
/// the retry: another controller can join meanwhile, and the cleanup is not confirmed until
/// the undo is.
#[test]
fn r4_a_failed_undo_ends_its_reservation_and_keeps_the_retry() -> anyhow::Result<()> {
    for kind in 0..2 {
        let fake = FakeWindows::desktop();
        let mut a = controller(&fake);
        let t = a.describe(NOTEPAD)?;
        let key = key_of(&t)?;
        let before = look(&fake, kind)?;
        change(&mut a, &t, kind, 40)?;
        let generation = record(kind, key).map(|r| r.1);
        if kind == 0 {
            fake.desktop_mut().topmost_denied = true;
        } else {
            fake.desktop_mut().layering_denied = true;
        }
        ensure!(a.undo_all() == Completion::Unconfirmed);
        let kept = record(kind, key).map(|r| (r.0, r.1, r.2));
        ensure!(kept == generation.map(|g| (1, g, false)), "{kept:?}");
        {
            let mut desktop = fake.desktop_mut();
            desktop.topmost_denied = false;
            desktop.layering_denied = false;
        }
        ensure!(a.undo_all() == Completion::Confirmed);
        ensure!(look(&fake, kind)? == before && record(kind, key).is_none());
    }
    Ok(())
}

/// R3-T2-02: a restore approved while a part was shared is refused with `Mismatch` and no
/// effect when the other owner closes, or changes the part again (a new generation), after
/// the plan was read again under the session lock; the part stays recorded, and a fresh
/// approval puts the original state back.
#[test]
fn r4_r3_t2_02_a_restore_is_held_to_its_approved_plan() -> anyhow::Result<()> {
    for (kind, &name) in KINDS.iter().enumerate() {
        for other_closes in [true, false] {
            no_deadlock(name, move || held_to_plan(kind, name, other_closes))?;
        }
    }
    Ok(())
}

/// One run of [`r4_r3_t2_02_a_restore_is_held_to_its_approved_plan`].
fn held_to_plan(kind: usize, name: &'static str, other_closes: bool) -> anyhow::Result<()> {
    let bench = Bench::ready(WINDOW_FEATURE)?;
    let fake = FakeWindows::desktop();
    let a = open_fake(&bench, &fake)?;
    let slot = Rc::new(RefCell::new(Some(open_fake(&bench, &fake)?)));
    let ta = a.describe(NOTEPAD)?;
    let key = key_of(&ta)?;
    let before = look(&fake, kind)?;
    let session_change = |s: &Session<Controller>, t: &Target, percent| match kind {
        0 => bench.confirmed(WINDOW_FEATURE, super::topmost_operation(t, true), |k| {
            s.set_topmost(k, t, true)
        }),
        1 => bench.confirmed(WINDOW_FEATURE, super::opacity_operation(t, percent), |k| {
            s.set_opacity(k, t, percent)
        }),
        _ => bench.confirmed(WINDOW_FEATURE, super::park_operation(t), |k| s.park(k, t)),
    };
    session_change(&a, &ta, 40)??;
    if kind == 2 {
        unpark(&fake, 200)?;
    }
    let tb = slot.borrow().as_ref().context("open")?.describe(NOTEPAD)?;
    session_change(slot.borrow().as_ref().context("open")?, &tb, 70)??;
    let plan = a.restore_operation(&ta)?;
    let text = format!("{plan:?}");
    let left = text
        .split("left to other controllers:")
        .nth(1)
        .and_then(|rest| rest.split(';').next());
    ensure!(
        left.is_some_and(|left| left.contains(&format!(" {name}=true"))),
        "the plan hands the part over: {text}"
    );
    let token = bench.token(WINDOW_FEATURE)?;
    let id = bench.confirm(&token, plan)?;
    // The other session closes, or changes the part again on its own controller
    // (a new generation; the approval of that change is not what is tested here).
    let (other, core, target, copy) = (Rc::clone(&slot), Arc::clone(&bench.core), tb, fake.clone());
    let seen = Rc::new(RefCell::new(None));
    let out = Rc::clone(&seen);
    checkpoint::install("approved-restore", move || {
        let done = if other_closes {
            let session = other.borrow_mut().take();
            format!("{:?}", session.map(|s| s.close(&core)))
        } else {
            if kind == 2 && unpark(&copy, 300).is_err() {
                return;
            }
            let slot = other.borrow();
            format!(
                "{:?}",
                slot.as_ref()
                    .map(|s| s.with(|c| change(c, &target, kind, 80)))
            )
        };
        copy.desktop_mut().changes.clear();
        *out.borrow_mut() = Some(done);
    });
    let result = a.restore(
        Ticket {
            core: &bench.core,
            action: &token,
            id,
        },
        &ta,
    );
    let during = seen.borrow_mut().take();
    let expected = if other_closes {
        "Some(Confirmed)"
    } else {
        "Some(Ok(()))"
    };
    ensure!(
        during.as_deref() == Some(expected),
        "{other_closes}: {during:?}"
    );
    ensure!(
        result == Err(PlatformError::Unconfirmed(ConfirmationError::Mismatch)),
        "{other_closes}: {result:?}"
    );
    ensure!(
        fake.changes().is_empty(),
        "{other_closes}: {:?}",
        fake.changes()
    );
    let held = a.with(|c| Ok(c.journal.len()))?;
    ensure!(held == 1, "the part stays recorded");
    let owners = record(kind, key).map(|r| r.0);
    ensure!(
        owners == Some(if other_closes { 1 } else { 2 }),
        "{owners:?}"
    );
    if let Some(other) = slot.borrow_mut().take() {
        ensure!(other.close(&bench.core) == Completion::Confirmed);
    }
    let fresh = a.restore_operation(&ta)?;
    bench.confirmed(WINDOW_FEATURE, Ok(fresh), |k| a.restore(k, &ta))??;
    ensure!(look(&fake, kind)? == before, "the original state is back");
    ensure!(a.close(&bench.core) == Completion::Confirmed);
    ensure!(record(kind, key).is_none());
    Ok(())
}

// --- R5 R4-T2-01..02: an owed original state is never let go while no other owner remains ---

/// R4-T2-01: B joins A's original state; then, while B holds its reservation, A's cleanup
/// hands its part over (or, in the control, does not run), and B's change stops before it
/// sends anything: the window is layered by its owner, or already minimized. After the
/// handoff B is the last owner and keeps the original state and its part, so B's restore
/// puts it back; without the handoff B reverses its join and A still owes it.
#[test]
fn r5_r4_t2_01_a_join_stopped_after_a_handoff_keeps_the_original() -> anyhow::Result<()> {
    for kind in [1, 2] {
        for handoff in [true, false] {
            no_deadlock(at(kind, KINDS), move || stopped_join(kind, handoff))?;
        }
    }
    Ok(())
}

/// One run of [`r5_r4_t2_01_a_join_stopped_after_a_handoff_keeps_the_original`].
fn stopped_join(kind: usize, handoff: bool) -> anyhow::Result<()> {
    let fake = FakeWindows::desktop();
    let a = Rc::new(RefCell::new(controller(&fake)));
    let mut b = controller(&fake);
    let t = a.borrow_mut().describe(NOTEPAD)?;
    let key = key_of(&t)?;
    let before = look(&fake, kind)?;
    change(&mut a.borrow_mut(), &t, kind, 40)?;
    let changed = look(&fake, kind)?;
    let generation = record(kind, key).map(|r| r.1);
    let seen = Rc::new(RefCell::new(None));
    let (owner, out, copy) = (Rc::clone(&a), Rc::clone(&seen), fake.clone());
    checkpoint::install(
        at(kind, ["", "reserved-layering", "reserved-placement"]),
        move || {
            let held = record(kind, key).map(|r| (r.0, r.2));
            let closed = handoff.then(|| owner.borrow_mut().undo_all());
            let after = record(kind, key).map(|r| (r.0, r.2));
            // Another program layers its window; a parked window is minimized already.
            let edited = kind != 1
                || copy
                    .edit(NOTEPAD, |w| w.facts.layering = Layering::Owner)
                    .is_ok();
            *out.borrow_mut() = Some((held, closed, after, edited));
        },
    );
    let result = change(&mut b, &t, kind, 70);
    let during = seen.borrow_mut().take();
    let closed = handoff.then_some(Completion::Confirmed);
    let left = if handoff { 1 } else { 2 };
    ensure!(
        during == Some((Some((2, true)), closed, Some((left, true)), true)),
        "{handoff}: B joined, A handed over or not: {during:?}"
    );
    let expected = if kind == 1 {
        Err(PlatformError::Target(TargetRefusal::LayeredByOwner))
    } else {
        Ok(())
    };
    ensure!(result == expected, "{result:?}");
    if kind == 1 {
        fake.edit(NOTEPAD, |w| w.facts.layering = alpha(102))?;
    }
    ensure!(look(&fake, kind)? == changed, "B sent nothing");
    let kept = record(kind, key);
    ensure!(
        kept.as_ref().map(|r| (r.0, r.1, r.2)) == generation.map(|g| (1, g + 1, false)),
        "{handoff}: the original state stays owed once: {kept:?}"
    );
    let mut first = a.borrow_mut();
    let owner: &mut Controller = if handoff { &mut b } else { &mut first };
    ensure!(
        owner.journal.len() == 1,
        "{handoff}: the last owner holds the part"
    );
    owner.restore(&t)?;
    ensure!(owner.undo_all() == Completion::Confirmed);
    ensure!(look(&fake, kind)? == before && record(kind, key).is_none());
    ensure!(b.undo_all() == Completion::Confirmed && b.journal.is_empty());
    Ok(())
}

/// R4-T2-02: A's cleanup reserved the last undo; B's change supersedes it, then stops on a
/// window layered by its owner and reverses its join. A is the last owner again: its cleanup
/// puts the original state back instead of handing the part to no one.
#[test]
fn r5_r4_t2_02_a_superseded_cleanup_keeps_the_last_original() -> anyhow::Result<()> {
    no_deadlock("layering", || {
        let fake = FakeWindows::desktop();
        let mut a = controller(&fake);
        let b = Rc::new(RefCell::new(controller(&fake)));
        let t = a.describe(NOTEPAD)?;
        let key = key_of(&t)?;
        let before = look(&fake, 1)?;
        change(&mut a, &t, 1, 40)?;
        let seen = Rc::new(RefCell::new(None));
        let (joining, target, out, copy) =
            (Rc::clone(&b), t.clone(), Rc::clone(&seen), fake.clone());
        checkpoint::install("undo-layering", move || {
            let held = record(1, key).map(|r| (r.0, r.2));
            let owned = copy.edit(NOTEPAD, |w| w.facts.layering = Layering::Owner);
            let refused = change(&mut joining.borrow_mut(), &target, 1, 70);
            let back = copy.edit(NOTEPAD, |w| w.facts.layering = alpha(102));
            let after = record(1, key).map(|r| (r.0, r.2));
            *out.borrow_mut() = Some((held, owned.is_ok() && back.is_ok(), refused, after));
        });
        let done = a.undo_all();
        let during = seen.borrow_mut().take();
        let refusal = Err(PlatformError::Target(TargetRefusal::LayeredByOwner));
        ensure!(
            during == Some((Some((1, true)), true, refusal, Some((1, false)))),
            "A's undo superseded, B reversed its join: {during:?}"
        );
        ensure!(
            done == Completion::Confirmed && a.journal.is_empty(),
            "{done:?}"
        );
        ensure!(look(&fake, 1)? == before && record(1, key).is_none());
        let mut b = b.borrow_mut();
        ensure!(b.journal.is_empty() && b.undo_all() == Completion::Confirmed);
        Ok(())
    })
}
