//! O-19 on a real Windows clipboard that is not the operator's. The test process moves from
//! `WinSta0` into the window station of its logon session (`Service-0x0-<luid>$`, the one
//! `CreateWindowStationW` gives an unelevated process for a null name), whose clipboard is
//! separate from the one the operator copies to. There a clipboard at sequence zero, a busy
//! one and a station handle without clipboard access can be produced without reading or
//! changing what the operator copied. Nothing here reads clipboard data or writes a
//! clipboard. Run through `tools/run_platform_native.ps1` (step `clipboard-station`, own
//! process, because the window station belongs to the whole process).

use std::ffi::c_void;
use std::sync::mpsc;
use std::thread;

use anyhow::{anyhow, bail, ensure};
use windows::Win32::Foundation::GENERIC_ALL;
use windows::Win32::System::DataExchange::{CloseClipboard, OpenClipboard};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, WINSTA_ACCESSCLIPBOARD, WINSTA_ALL_ACCESS, WS_EX_TOOLWINDOW,
    WS_POPUP,
};
use windows::core::{PCWSTR, w};

use super::unavailable;
use crate::platform::windows::PlatformError;
use crate::platform::windows::clipboard::{
    CAUSE_UNKNOWN, ClipboardApi, ClipboardWatch, HELD_BY_WINDOW, NativeClipboard,
};

// Signatures as in windows 0.61.3 `Win32/System/StationsAndDesktops/mod.rs`, with the
// handles as raw pointers: that cargo feature is not enabled for one test.
#[link(name = "user32")]
unsafe extern "system" {
    fn GetProcessWindowStation() -> *mut c_void;
    fn CreateWindowStationW(
        name: PCWSTR,
        flags: u32,
        access: u32,
        attributes: *const c_void,
    ) -> *mut c_void;
    fn SetProcessWindowStation(station: *mut c_void) -> i32;
    fn CloseWindowStation(station: *mut c_void) -> i32;
    fn CreateDesktopW(
        name: PCWSTR,
        device: PCWSTR,
        mode: *const c_void,
        flags: u32,
        access: u32,
        attributes: *const c_void,
    ) -> *mut c_void;
    fn SetThreadDesktop(desktop: *mut c_void) -> i32;
    fn CloseDesktop(desktop: *mut c_void) -> i32;
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn last_error() -> i32 {
    windows::core::Error::from_win32().code().0
}

/// This process inside the window station of its logon session, through a handle with
/// `access`, until dropped.
struct Station {
    original: *mut c_void,
    station: *mut c_void,
}

impl Station {
    fn enter(access: u32) -> anyhow::Result<Self> {
        // SAFETY: no arguments; the handle belongs to the process and is not closed here.
        let original = unsafe { GetProcessWindowStation() };
        ensure!(
            !original.is_null(),
            "GetProcessWindowStation {:#010x}",
            last_error()
        );
        // Named stations need rights an unelevated process lacks (ERROR_ACCESS_DENIED on this
        // host); a null name opens or creates the station of the logon session.
        // SAFETY: no name, no flags, no security attributes.
        let station = unsafe { CreateWindowStationW(PCWSTR::null(), 0, access, std::ptr::null()) };
        ensure!(
            !station.is_null(),
            "CreateWindowStationW {:#010x}",
            last_error()
        );
        // From here on, drop restores the original station and closes the new one.
        let entered = Self { original, station };
        // SAFETY: a live window station of this session.
        if unsafe { SetProcessWindowStation(station) } == 0 {
            bail!("SetProcessWindowStation {:#010x}", last_error());
        }
        Ok(entered)
    }
}

impl Drop for Station {
    fn drop(&mut self) {
        // SAFETY: the original station stays open for the life of the process.
        if unsafe { SetProcessWindowStation(self.original) } == 0 {
            eprintln!("the original window station was not restored");
        }
        // SAFETY: created by `enter`, no longer the process station, closed once.
        if unsafe { CloseWindowStation(self.station) } == 0 {
            eprintln!("the test window station was not closed");
        }
    }
}

/// A desktop on the current private station, for the holder's window.
struct Desktop(*mut c_void);

impl Desktop {
    fn create(name: &str) -> anyhow::Result<Self> {
        let name = wide(name);
        // SAFETY: a NUL-terminated name that outlives the call; no device, mode or attributes.
        let desktop = unsafe {
            CreateDesktopW(
                PCWSTR(name.as_ptr()),
                PCWSTR::null(),
                std::ptr::null(),
                0,
                GENERIC_ALL.0,
                std::ptr::null(),
            )
        };
        ensure!(!desktop.is_null(), "CreateDesktopW {:#010x}", last_error());
        Ok(Self(desktop))
    }
}

impl Drop for Desktop {
    fn drop(&mut self) {
        // SAFETY: created by `create`; every thread that used it has been joined.
        if unsafe { CloseDesktop(self.0) } == 0 {
            eprintln!("the test desktop was not closed");
        }
    }
}

/// Another application of the station: a thread that holds its clipboard open from a
/// window until released. It never empties or writes it.
///
/// A holder without a window cannot be made here: `OpenClipboard(NULL)` ties the open to
/// the process, so another thread of this process opens and closes it again (seen on this
/// host, `evidence/platform/SYS-2-08/r1/o19/native/`). That case needs a second process.
struct Holder {
    release: mpsc::Sender<()>,
    thread: thread::JoinHandle<anyhow::Result<()>>,
}

impl Holder {
    /// `desktop` is a desktop handle as a number, so it can cross threads.
    fn start(desktop: usize) -> anyhow::Result<Self> {
        let (opened, open) = mpsc::channel();
        let (release, released) = mpsc::channel::<()>();
        let thread = thread::spawn(move || -> anyhow::Result<()> {
            // SAFETY: a fresh thread with no windows or hooks; the desktop outlives it.
            if unsafe { SetThreadDesktop(desktop as *mut c_void) } == 0 {
                bail!("SetThreadDesktop {:#010x}", last_error());
            }
            // SAFETY: a system window class, constant strings, no parent or parameters.
            let window = unsafe {
                CreateWindowExW(
                    WS_EX_TOOLWINDOW,
                    w!("STATIC"),
                    w!("reva-f06-o19-holder"),
                    WS_POPUP,
                    0,
                    0,
                    1,
                    1,
                    None,
                    None,
                    None,
                    None,
                )
            }?;
            // SAFETY: opened for this thread and closed below.
            let held = unsafe { OpenClipboard(Some(window)) };
            let _ = opened.send(held.is_ok());
            let _ = released.recv();
            let closed = if held.is_ok() {
                // SAFETY: pairs with the successful open above.
                unsafe { CloseClipboard() }
            } else {
                Ok(())
            };
            // SAFETY: created by this thread, destroyed once.
            let destroyed = unsafe { DestroyWindow(window) };
            Ok(held.and(closed).and(destroyed)?)
        });
        if open.recv() == Ok(true) {
            return Ok(Self { release, thread });
        }
        drop(release);
        let joined = thread.join();
        bail!("the holder did not open the clipboard: {joined:?}")
    }

    fn release(self) -> anyhow::Result<()> {
        let _ = self.release.send(());
        self.thread
            .join()
            .map_err(|_| anyhow!("the holder thread panicked"))?
    }
}

/// Where a start of the watch ended: its first sequence number, or the error.
fn start() -> Result<u32, PlatformError> {
    ClipboardWatch::new(NativeClipboard(())).map(|watch| watch.last)
}

fn shown(value: &impl std::fmt::Debug) -> String {
    format!("{value:?}")
}

fn opens_fail(result: &Result<u32, PlatformError>) -> bool {
    matches!(
        result,
        Err(PlatformError::Os {
            api: "OpenClipboard",
            ..
        })
    )
}

/// Runs `measure` on a new thread placed on `desktop`, so that every clipboard call of the
/// measurement goes to the window station of that desktop and not to the operator's.
fn on_desktop<T: Send + 'static>(
    desktop: &Desktop,
    measure: impl FnOnce(usize) -> T + Send + 'static,
) -> anyhow::Result<T> {
    // A handle, not memory: the thread only passes it back to the system.
    let handle = desktop.0 as usize;
    thread::spawn(move || -> anyhow::Result<T> {
        // SAFETY: a fresh thread with no windows or hooks; the desktop outlives it.
        if unsafe { SetThreadDesktop(handle as *mut c_void) } == 0 {
            bail!("SetThreadDesktop {:#010x}", last_error());
        }
        Ok(measure(handle))
    })
    .join()
    .map_err(|_| anyhow!("the measuring thread panicked"))?
}

type Measured = (serde_json::Value, Vec<&'static str>);

/// With clipboard access: a clipboard nothing was copied to, then held by a window.
fn with_access(desktop: usize) -> Measured {
    let clipboard = NativeClipboard(());
    let mut failed = Vec::new();
    let sequence = clipboard.sequence();
    let access = clipboard.access();
    let first = start();
    if !(sequence == 0 && access == Ok(0) && first == Ok(0)) {
        failed.push("sequence zero with access starts the watch at zero");
    }

    let held = match Holder::start(desktop) {
        Ok(holder) => {
            let access = clipboard.access();
            let elsewhere = clipboard.held_elsewhere();
            let busy = start();
            let released = holder.release();
            let freed = start();
            if !opens_fail(&access) {
                failed.push("a clipboard held by a window does not open");
            }
            if !elsewhere {
                failed.push("the holding window is seen");
            }
            if busy != Err(unavailable(HELD_BY_WINDOW)) {
                failed.push("busy is retryable, with the holder window as reason");
            }
            if released.is_err() {
                failed.push("the holder closes what it opened");
            }
            if freed != Ok(0) {
                failed.push("the watch starts once the clipboard is free");
            }
            serde_json::json!({
                "access": shown(&access),
                "heldElsewhere": elsewhere,
                "start": shown(&busy),
                "holderReleased": shown(&released),
                "startAfterRelease": shown(&freed),
            })
        }
        Err(error) => {
            failed.push("a window can hold the clipboard");
            serde_json::json!({ "holder": error.to_string() })
        }
    };

    let report = serde_json::json!({
        "fresh": { "sequence": sequence, "access": shown(&access), "start": shown(&first) },
        "heldByWindow": held,
    });
    (report, failed)
}

/// Through a station handle without `WINSTA_ACCESSCLIPBOARD`.
fn without_access() -> Measured {
    let clipboard = NativeClipboard(());
    let mut failed = Vec::new();
    let sequence = clipboard.sequence();
    let access = clipboard.access();
    let elsewhere = clipboard.held_elsewhere();
    let started = start();
    if !(sequence == 0 && access.is_err() && !elsewhere) {
        failed.push("no access: sequence zero, no open, no holder");
    }
    if started != Err(unavailable(CAUSE_UNKNOWN)) {
        failed.push("no access is retryable with an unknown cause, never unsupported");
    }
    let report = serde_json::json!({
        "sequence": sequence,
        "access": shown(&access),
        "heldElsewhere": elsewhere,
        "start": shown(&started),
    });
    (report, failed)
}

#[test]
#[ignore = "moves the test process into the window station of its logon session; run through tools/run_platform_native.ps1"]
fn plt_host_station_clipboard_sequence_zero_busy_and_no_access() -> anyhow::Result<()> {
    let operator_before = NativeClipboard(()).sequence();
    let all = u32::try_from(WINSTA_ALL_ACCESS)?;
    let no_clipboard = all & !u32::try_from(WINSTA_ACCESSCLIPBOARD)?;

    let station = Station::enter(all)?;
    let desktop = Desktop::create(&format!("reva-f06-o19-{}", std::process::id()))?;
    let (access, mut failed) = on_desktop(&desktop, with_access)?;
    drop(station);
    let station = Station::enter(no_clipboard)?;
    let (denied, more) = on_desktop(&desktop, |_| without_access())?;
    failed.extend(more);
    drop(station);
    drop(desktop);

    let operator_unchanged = NativeClipboard(()).sequence() == operator_before;
    if !operator_unchanged {
        failed.push("the operator's clipboard sequence did not move");
    }
    println!(
        "PLT-NATIVE {}",
        serde_json::json!({
            "test": "clipboard-station",
            "withAccess": access,
            "noAccess": denied,
            "operatorSequenceUnchanged": operator_unchanged,
            "failed": failed,
        })
    );
    ensure!(failed.is_empty(), "{failed:?}");
    Ok(())
}
