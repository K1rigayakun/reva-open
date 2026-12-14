//! Read-only clipboard watch (SEC-002) and the clipboard calls the vault builds on (SEC-001).
//!
//! [`ClipboardWatch`] reports that the clipboard changed and what text it now holds. It has
//! no call that writes, clears or locks the clipboard, so a service built on it can alert
//! and nothing else. The only clear in the tree is [`ClipboardApi::clear_if`], which the
//! vault uses and which never removes anything but the exact text it was given.
//!
//! A reported change carries the sequence number of the content its text was read from:
//! the number is taken after the clipboard was opened and again before it was closed, and a
//! read during which it moved is read again.
//!
//! Sequence number zero has two meanings (O-19): no `WINSTA_ACCESSCLIPBOARD` access, or a
//! clipboard nothing was copied to since logon. The watch therefore starts on an open and
//! close of the clipboard, which reads and changes nothing: an open that succeeds proves
//! access and zero is a valid start. A failed open is retried, and a start that never
//! opens is [`PlatformError::Unavailable`], which a caller may retry. Its reason says busy
//! only when `GetOpenClipboardWindow` names a holder window. Win32 has no reliable signal
//! that tells an application that opened the clipboard without a window from a process
//! without access: both fail the open and both leave `GetOpenClipboardWindow` NULL. So
//! that case stays "cause unknown" and never becomes `Unsupported`.
//!
//! shortcut: the watch is polled by its owner through `GetClipboardSequenceNumber`, with no
//! listener window and no thread here; move to `AddClipboardFormatListener` on an owner
//! thread if the poll interval becomes a latency or CPU problem.
#![cfg_attr(
    not(test),
    expect(dead_code, reason = "first callers are the slice 2-08 services")
)]

use std::ffi::c_void;
use std::time::Duration;

use windows::Win32::Foundation::HGLOBAL;
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
    GetOpenClipboardWindow, IsClipboardFormatAvailable, OpenClipboard,
};

use super::compat::Capability;
use super::session::{self, Adapter, Session};
use super::{PlatformError, os};
use crate::app::AppCore;
use crate::registry::AuthorizedAction;

/// Standard clipboard format of UTF-16 text (`CF_UNICODETEXT`, value 13 in windows 0.61.3
/// `Win32/System/Ole`; that feature is not enabled for one constant).
const CF_UNICODETEXT: u32 = 13;
/// Longest text the adapter reads, in UTF-16 units `[ASUMSI]`. Links, account numbers and
/// tokens are far shorter; anything longer is reported as "no text".
pub const MAX_TEXT_UNITS: usize = 8192;
/// Reads of one change before a poll gives up `[ASUMSI]`. Each retry means the clipboard
/// changed while it was being read.
const READ_ATTEMPTS: usize = 3;
/// Opens of a clipboard at sequence zero before the watch gives up starting `[ASUMSI]`.
const OPEN_ATTEMPTS: usize = 5;
/// Pause between those opens `[ASUMSI]`: another application holds the clipboard open for
/// as long as one read or write takes, so the whole wait is about 40 ms.
const OPEN_STEP: Duration = Duration::from_millis(10);
/// Why a start failed when the last failed open found a window holding the clipboard: busy.
const HELD_BY_WINDOW: &str = "another window holds the clipboard open";
/// Why a start failed when the last failed open found no holder window: an application
/// that opened the clipboard without a window, or no access. Win32 does not say which.
const CAUSE_UNKNOWN: &str = "the clipboard could not be opened and no window holds it";

// Signatures as in windows 0.61.3 `Win32/System/Memory/mod.rs`. Declared here because that
// cargo feature also brings in the process-memory calls the SAFE-001 static test forbids;
// these three only reach the clipboard block returned by `GetClipboardData`.
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GlobalLock(memory: HGLOBAL) -> *mut c_void;
    fn GlobalUnlock(memory: HGLOBAL) -> i32;
    fn GlobalSize(memory: HGLOBAL) -> usize;
}

/// The clipboard calls of the OS. The native implementation is [`NativeClipboard`]; tests
/// use a fake.
pub trait ClipboardApi: Send {
    /// Counter that changes whenever the clipboard content changes. Zero means either no
    /// clipboard access or nothing copied since logon; only [`Self::access`] tells them apart.
    fn sequence(&self) -> u32;

    /// Opens and closes the clipboard without reading or changing anything, and returns the
    /// sequence number seen while it was open. Success proves this process has access.
    ///
    /// # Errors
    /// Returns [`PlatformError::Os`] when the clipboard cannot be opened: it is busy, or this
    /// process has no access. [`Self::held_elsewhere`] can confirm busy, never no access.
    fn access(&self) -> Result<u32, PlatformError>;

    /// Whether a window has the clipboard open right now (`GetOpenClipboardWindow`).
    /// `false` proves nothing: it is also the answer while an application holds the
    /// clipboard opened without a window.
    fn held_elsewhere(&self) -> bool;

    /// Pauses between two attempts to open a busy clipboard.
    fn wait(&self);

    /// One read of the clipboard text in one open/close: the sequence number right after
    /// opening, the text (`None` when it holds no text or more than [`MAX_TEXT_UNITS`]),
    /// and the sequence number right before closing. Equal numbers mean the text belongs to
    /// that content.
    ///
    /// # Errors
    /// Returns [`PlatformError::Os`] when the clipboard cannot be opened (busy, or no
    /// access) or the read fails.
    fn read(&self) -> Result<(u32, Option<String>, u32), PlatformError>;

    /// Empties the clipboard only while its text is exactly `expected`, in one open/close so
    /// nothing can change in between. Returns whether it was emptied.
    ///
    /// # Errors
    /// Returns [`PlatformError::Os`] when the clipboard is busy or a call fails.
    fn clear_if(&self, expected: &[u8]) -> Result<bool, PlatformError>;
}

/// The Win32 clipboard. Only this module tree can make one, so no code outside the
/// adapters can read or clear the clipboard.
#[derive(Debug, Clone, Copy)]
pub struct NativeClipboard(());

impl NativeClipboard {
    /// The native backend; for the adapter tree only.
    pub(super) const fn new() -> Self {
        Self(())
    }
}

/// The clipboard, open for this thread until dropped.
struct Opened;

impl Opened {
    fn open() -> Result<Self, PlatformError> {
        // SAFETY: no owner window is passed; the matching close is in `Drop`.
        unsafe { OpenClipboard(None) }.map_err(os("OpenClipboard"))?;
        Ok(Self)
    }

    /// Reads the text of the clipboard that `_open` keeps open.
    fn text(_open: &Self) -> Result<Option<String>, PlatformError> {
        // SAFETY: plain query on the open clipboard.
        if unsafe { IsClipboardFormatAvailable(CF_UNICODETEXT) }.is_err() {
            return Ok(None);
        }
        // SAFETY: the clipboard is open; the handle stays owned by the clipboard.
        let handle = unsafe { GetClipboardData(CF_UNICODETEXT) }.map_err(os("GetClipboardData"))?;
        let memory = HGLOBAL(handle.0);
        // SAFETY: `memory` is the live clipboard block; the lock is released below.
        let start = unsafe { GlobalLock(memory) }.cast::<u16>();
        if start.is_null() {
            return Err(os("GlobalLock")(windows::core::Error::from_win32()));
        }
        // SAFETY: same live block; the size is in bytes.
        let units = unsafe { GlobalSize(memory) } / size_of::<u16>();
        let text = (units <= MAX_TEXT_UNITS).then(|| {
            // SAFETY: the locked block holds `units` readable, aligned UTF-16 units and is
            // not modified while the clipboard is open here.
            let block = unsafe { std::slice::from_raw_parts(start, units) };
            let length = block.iter().position(|&unit| unit == 0).unwrap_or(units);
            String::from_utf16_lossy(block.get(..length).unwrap_or_default())
        });
        // SAFETY: pairs with the successful lock above. The result only says whether other
        // locks remain.
        unsafe { GlobalUnlock(memory) };
        Ok(text)
    }
}

impl Drop for Opened {
    fn drop(&mut self) {
        // SAFETY: pairs with the successful `OpenClipboard` of `open` on this thread.
        if unsafe { CloseClipboard() }.is_err() {
            eprintln!("failed to close the clipboard");
        }
    }
}

impl ClipboardApi for NativeClipboard {
    fn sequence(&self) -> u32 {
        // SAFETY: takes no arguments and has no preconditions.
        unsafe { GetClipboardSequenceNumber() }
    }

    fn access(&self) -> Result<u32, PlatformError> {
        let opened = Opened::open()?;
        // SAFETY: takes no arguments and has no preconditions.
        let sequence = unsafe { GetClipboardSequenceNumber() };
        drop(opened);
        Ok(sequence)
    }

    fn held_elsewhere(&self) -> bool {
        // SAFETY: takes no arguments; the handle is only tested for null, never used.
        unsafe { GetOpenClipboardWindow() }.is_ok()
    }

    fn wait(&self) {
        std::thread::sleep(OPEN_STEP);
    }

    fn read(&self) -> Result<(u32, Option<String>, u32), PlatformError> {
        let opened = Opened::open()?;
        // SAFETY: takes no arguments and has no preconditions.
        let before = unsafe { GetClipboardSequenceNumber() };
        let text = Opened::text(&opened)?;
        // SAFETY: as above.
        let after = unsafe { GetClipboardSequenceNumber() };
        drop(opened);
        Ok((before, text, after))
    }

    fn clear_if(&self, expected: &[u8]) -> Result<bool, PlatformError> {
        let opened = Opened::open()?;
        if Opened::text(&opened)?.as_deref().map(str::as_bytes) != Some(expected) {
            return Ok(false);
        }
        // SAFETY: the clipboard is open for this thread.
        unsafe { EmptyClipboard() }.map_err(os("EmptyClipboard"))?;
        Ok(true)
    }
}

/// One observed clipboard change.
#[derive(Clone, PartialEq, Eq)]
pub struct ClipboardChange {
    /// The OS sequence number of this content.
    pub sequence: u32,
    /// Its text, if it is text of readable size. Never logged by the adapter.
    pub text: Option<String>,
}

impl std::fmt::Debug for ClipboardChange {
    /// The text may be a secret, so only its presence is shown.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ClipboardChange")
            .field("sequence", &self.sequence)
            .field("has_text", &self.text.is_some())
            .finish()
    }
}

/// Reports clipboard changes made after it started. Read-only by construction.
#[derive(Debug)]
pub struct ClipboardWatch<A: ClipboardApi = NativeClipboard> {
    api: A,
    last: u32,
}

impl<A: ClipboardApi> ClipboardWatch<A> {
    /// Starts at the current content, which is not reported: only later changes are. A
    /// clipboard nothing was copied to since logon is a valid start at sequence zero (O-19).
    /// Nothing is read and nothing is written.
    ///
    /// # Errors
    /// Returns [`PlatformError::Unavailable`] when the clipboard did not open in any
    /// attempt; try again later. The reason is [`HELD_BY_WINDOW`] when the last failed open
    /// found a holder window, otherwise [`CAUSE_UNKNOWN`]. Never `Unsupported`: a failed
    /// open does not prove that this process has no access.
    pub(super) fn new(api: A) -> Result<Self, PlatformError> {
        let mut reason = CAUSE_UNKNOWN;
        for attempt in 0..OPEN_ATTEMPTS {
            if attempt > 0 {
                api.wait();
            }
            // Only a process with clipboard access gets a nonzero number.
            let last = api.sequence();
            if last != 0 {
                return Ok(Self { api, last });
            }
            if let Ok(last) = api.access() {
                return Ok(Self { api, last });
            }
            reason = if api.held_elsewhere() {
                HELD_BY_WINDOW
            } else {
                CAUSE_UNKNOWN
            };
        }
        Err(PlatformError::Unavailable {
            capability: Capability::ClipboardWatch,
            reason,
        })
    }

    /// The change since the last report. `last` moves only to the sequence number of a
    /// consistent read, so a busy clipboard, or a read during which the content changed,
    /// reports the change on a later poll, and never under another number.
    fn poll(&mut self) -> Result<Option<ClipboardChange>, PlatformError> {
        if self.api.sequence() == self.last {
            return Ok(None);
        }
        for _ in 0..READ_ATTEMPTS {
            let (before, text, after) = self.api.read()?;
            if before != after {
                continue;
            }
            if before == self.last {
                return Ok(None);
            }
            self.last = before;
            return Ok(Some(ClipboardChange {
                sequence: before,
                text,
            }));
        }
        Err(PlatformError::NotVerified("a consistent clipboard read"))
    }
}

impl<A: ClipboardApi + 'static> Adapter for ClipboardWatch<A> {
    const CAPABILITY: Capability = Capability::ClipboardWatch;
}

impl<A: ClipboardApi + 'static> Session<ClipboardWatch<A>> {
    /// The change since the previous poll, if any. The owner decides how often to ask.
    ///
    /// # Errors
    /// Returns [`PlatformError::Stopped`] after policy stopped the watch,
    /// [`PlatformError::Os`] when the clipboard cannot be opened (busy, or no access) and
    /// [`PlatformError::NotVerified`]
    /// when it kept changing while being read; the change is then reported later.
    pub fn poll(&self) -> Result<Option<ClipboardChange>, PlatformError> {
        self.with(ClipboardWatch::poll)
    }
}

/// Opens the clipboard watch for an authorized action. The feature must belong to the
/// privacy service; the capability needs no consent of its own (O-13), and the feature's
/// registry gates apply through the lease.
///
/// # Errors
/// See [`session::open`].
pub fn watch(
    core: &AppCore,
    action: &AuthorizedAction,
) -> Result<Session<ClipboardWatch>, PlatformError> {
    session::open(core, action, || ClipboardWatch::new(NativeClipboard::new()))
}

// The fake clipboard is shared with the vault tests.
#[cfg(test)]
pub(super) mod tests;
