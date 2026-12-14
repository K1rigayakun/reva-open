//! The only `unsafe` in the POC: thin wrappers over documented user32/kernel32/bcrypt calls.
//!
//! Read-only queries about the cursor and our own window, plus the OS random generator. No
//! hooks, no input injection and no access to other processes.

use std::ffi::c_void;
use std::time::Duration;

use serde::Serialize;
use windows::Win32::Foundation::{
    FILETIME, GetLastError, HWND, POINT, RECT, SetLastError, WIN32_ERROR,
};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, GetMonitorInfoW, MONITOR_DEFAULTTONULL, MONITORINFO, MonitorFromWindow,
    ScreenToClient,
};
use windows::Win32::Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom};
use windows::Win32::System::Threading::{GetCurrentThread, GetCurrentThreadId, GetThreadTimes};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    GA_ROOT, GWL_EXSTYLE, GetAncestor, GetClientRect, GetCursorPos, GetWindowLongPtrW,
    GetWindowThreadProcessId, WindowFromPoint,
};

/// `WS_EX_TOPMOST` (`0x0000_0008`) extended window style bit.
const WS_EX_TOPMOST_BIT: isize = 0x0000_0008;
/// `WS_EX_TRANSPARENT` (`0x0000_0020`) extended window style bit.
const WS_EX_TRANSPARENT_BIT: isize = 0x0000_0020;
/// `WS_EX_LAYERED` (`0x0008_0000`) extended window style bit.
const WS_EX_LAYERED_BIT: isize = 0x0008_0000;

/// Extended window style (`GWL_EXSTYLE`) value read from Win32.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct ExStyle(pub isize);

impl ExStyle {
    /// Wraps a raw `GetWindowLongPtrW(..., GWL_EXSTYLE)` return value.
    pub const fn new(raw: isize) -> Self {
        Self(raw)
    }

    /// Raw integer value returned by `GetWindowLongPtrW`.
    pub const fn raw(self) -> isize {
        self.0
    }

    /// Whether `WS_EX_TRANSPARENT` (`0x0000_0020`) is set on the window.
    pub const fn is_transparent(self) -> bool {
        (self.0 & WS_EX_TRANSPARENT_BIT) != 0
    }

    /// Whether `WS_EX_LAYERED` (`0x0008_0000`) is set on the window.
    pub const fn is_layered(self) -> bool {
        (self.0 & WS_EX_LAYERED_BIT) != 0
    }

    /// Whether `WS_EX_TOPMOST` (`0x0000_0008`) is set on the window.
    pub const fn is_topmost(self) -> bool {
        (self.0 & WS_EX_TOPMOST_BIT) != 0
    }

    /// Passive layered windows require both bits. Interaction requires transparency off.
    pub const fn matches_ignoring(self, ignoring: bool) -> bool {
        if ignoring {
            self.is_layered() && self.is_transparent()
        } else {
            !self.is_transparent()
        }
    }

    /// Formats the extended style as a `0x`-prefixed hexadecimal string for diagnostic logs.
    pub fn to_hex(self) -> String {
        format!("0x{:08x}", self.0)
    }
}

/// Diagnostic classification of a hit-test probe relative to the requested click-through state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbeStatus {
    /// Both `GWL_EXSTYLE` (`WS_EX_TRANSPARENT`) and `WindowFromPoint` match the requested state.
    Matched,
    /// `WS_EX_TRANSPARENT` in `GWL_EXSTYLE` had not yet settled to match `ignoring` when sampled.
    UnsettledExStyle,
    /// `WS_EX_TRANSPARENT` is cleared (`false`) for interactive mode, but `WindowFromPoint`
    /// resolved to a different top-level window (`root_hwnd != reva_hwnd`).
    OccludedByOtherWindow,
    /// `WS_EX_TRANSPARENT` is cleared (`false`) for interactive mode, but `WindowFromPoint`
    /// returned a null window handle (`root_hwnd == 0`).
    NoWindowAtPoint,
    /// `WS_EX_TRANSPARENT` is set (`true`) for click-through mode, yet `WindowFromPoint` still
    /// resolved to the Reva overlay window (`root_hwnd == reva_hwnd`).
    ClickThroughLeak,
}

impl ProbeStatus {
    /// Classifies a hit-test probe against the requested `ignoring` state.
    ///
    /// Both `ex_style_before` (sampled immediately before `WindowFromPoint`) and `ex_style_after`
    /// (sampled immediately after `GetAncestor`) must match `ignoring` for the style to be
    /// considered settled during the hit-test query.
    pub const fn classify(
        ignoring: bool,
        ex_style_before: ExStyle,
        ex_style_after: ExStyle,
        reva_hwnd: isize,
        root_hwnd: isize,
    ) -> Self {
        let style_settled =
            ex_style_before.matches_ignoring(ignoring) && ex_style_after.matches_ignoring(ignoring);
        if !style_settled {
            return Self::UnsettledExStyle;
        }
        let owns_point = root_hwnd != 0 && root_hwnd == reva_hwnd;
        if ignoring {
            if owns_point {
                Self::ClickThroughLeak
            } else {
                Self::Matched
            }
        } else if owns_point {
            Self::Matched
        } else if root_hwnd == 0 {
            Self::NoWindowAtPoint
        } else {
            Self::OccludedByOtherWindow
        }
    }

    /// Whether the mismatch is caused by an unsettled `GWL_EXSTYLE` transition rather than
    /// a hit-test failure.
    pub const fn is_unsettled(self) -> bool {
        matches!(self, Self::UnsettledExStyle)
    }

    /// Whether `GWL_EXSTYLE` was already settled in the wanted state but `WindowFromPoint`
    /// disagreed with the expected window ownership.
    pub const fn is_hit_test_mismatch(self) -> bool {
        matches!(
            self,
            Self::OccludedByOtherWindow | Self::NoWindowAtPoint | Self::ClickThroughLeak
        )
    }
}

/// Snapshot of a single Win32 hit-test and extended-style query at a screen coordinate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PointProbe {
    /// Screen coordinate (physical px) passed to `WindowFromPoint`.
    pub screen: (i32, i32),
    /// Top-level `HWND` of the Reva overlay window.
    pub reva_hwnd: isize,
    /// Raw `HWND` returned by `WindowFromPoint(screen)`.
    pub window_from_point_hwnd: isize,
    /// Root `HWND` returned by `GetAncestor(window_from_point_hwnd, GA_ROOT)`.
    pub root_hwnd: isize,
    /// `GWL_EXSTYLE` sampled immediately before `WindowFromPoint`.
    pub ex_style_before: Option<ExStyle>,
    /// `GWL_EXSTYLE` sampled immediately after `GetAncestor`.
    pub ex_style: Option<ExStyle>,
    /// Whether `root_hwnd` equals `reva_hwnd` (non-zero).
    pub owns_point: bool,
}

impl PointProbe {
    /// Classifies this probe against the requested `ignoring` state.
    pub const fn classify(self, ignoring: bool) -> ProbeStatus {
        match (self.ex_style_before, self.ex_style) {
            (Some(before), Some(after)) => {
                ProbeStatus::classify(ignoring, before, after, self.reva_hwnd, self.root_hwnd)
            }
            _ => ProbeStatus::UnsettledExStyle,
        }
    }

    /// Whether `GWL_EXSTYLE` already matched `ignoring` both before and after `WindowFromPoint`.
    pub const fn is_style_settled(self, ignoring: bool) -> bool {
        !self.classify(ignoring).is_unsettled()
    }
}

/// Formats a raw `HWND` integer as a `0x`-prefixed hexadecimal string for diagnostic logs.
pub fn format_hwnd(hwnd: isize) -> String {
    format!("0x{hwnd:08x}")
}

/// Cursor position in physical px.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cursor {
    /// Position in screen coordinates.
    pub screen: (i32, i32),
    /// Position relative to the window client area.
    pub client: (i32, i32),
}

fn work_rect(r: RECT) -> Option<crate::app::PhysicalRect> {
    let width = u32::try_from(r.right.checked_sub(r.left)?).ok()?;
    let height = u32::try_from(r.bottom.checked_sub(r.top)?).ok()?;
    (width > 0 && height > 0).then_some(crate::app::PhysicalRect {
        x: r.left,
        y: r.top,
        width,
        height,
    })
}

/// Top-level window handle stored as an integer so it can be used from the watcher thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowHandle(isize);

impl WindowHandle {
    /// Wraps the handle Tauri reports for the overlay window.
    pub fn new(hwnd: HWND) -> Self {
        Self(hwnd.0 as isize)
    }

    /// Raw integer value of the underlying `HWND`.
    pub const fn raw(self) -> isize {
        self.0
    }

    const fn hwnd(self) -> HWND {
        HWND(self.0 as *mut c_void)
    }

    #[cfg(test)]
    pub(super) const fn fixture(raw: isize) -> Self {
        Self(raw)
    }

    pub(super) fn work_area(self) -> Option<crate::app::PhysicalRect> {
        let mut info = MONITORINFO {
            cbSize: u32::try_from(std::mem::size_of::<MONITORINFO>()).ok()?,
            ..MONITORINFO::default()
        };
        // SAFETY: Query only. The sized output buffer lives through the synchronous call.
        unsafe {
            let monitor = MonitorFromWindow(self.hwnd(), MONITOR_DEFAULTTONULL);
            if monitor.0.is_null() || !GetMonitorInfoW(monitor, &raw mut info).as_bool() {
                return None;
            }
        }
        work_rect(info.rcWork)
    }

    /// Whether this thread owns the window that receives Tauri operations.
    pub fn on_owner_thread(self) -> bool {
        // SAFETY: Query by value, with no process ID output pointer.
        unsafe { GetWindowThreadProcessId(self.hwnd(), None) == GetCurrentThreadId() }
    }

    /// A destroyed window has no owner thread.
    pub fn is_gone(self) -> bool {
        // SAFETY: No process ID output pointer is supplied.
        unsafe {
            SetLastError(WIN32_ERROR(0));
            GetWindowThreadProcessId(self.hwnd(), None) == 0 && GetLastError() == WIN32_ERROR(1400)
        }
    }

    /// Returns no style when the native query failed.
    pub fn try_ex_style(self) -> Option<ExStyle> {
        // SAFETY: Last error is thread-local. No intervening OS calls after the read.
        unsafe {
            SetLastError(WIN32_ERROR(0));
            let style = self.ex_style();
            Self::checked_style(style, || GetLastError())
        }
    }

    fn checked_style(style: ExStyle, last_error: impl FnOnce() -> WIN32_ERROR) -> Option<ExStyle> {
        (style.raw() != 0 || last_error() == WIN32_ERROR(0)).then_some(style)
    }

    /// Raw diagnostic value. Zero can also indicate a failed read.
    pub fn ex_style(self) -> ExStyle {
        // SAFETY: `GetWindowLongPtrW` takes the handle by value and returns 0 when invalid.
        let raw = unsafe { GetWindowLongPtrW(self.hwnd(), GWL_EXSTYLE) };
        ExStyle::new(raw)
    }

    /// Current cursor position, or `None` when it cannot be read (for example on the secure desktop).
    pub fn cursor(self) -> Option<Cursor> {
        let mut point = POINT::default();
        // SAFETY: `point` is a valid, writable POINT for the duration of the call.
        unsafe { GetCursorPos(&raw mut point) }.ok()?;
        let screen = (point.x, point.y);
        // SAFETY: `point` is valid and writable; an invalid HWND only makes the call return FALSE.
        unsafe { ScreenToClient(self.hwnd(), &raw mut point) }
            .as_bool()
            .then_some(Cursor {
                screen,
                client: (point.x, point.y),
            })
    }

    /// DPI of the window (96 = 100%); `0` if the handle is no longer valid.
    pub fn dpi(self) -> u32 {
        // SAFETY: takes the handle by value and returns 0 for an invalid one.
        unsafe { GetDpiForWindow(self.hwnd()) }
    }

    /// Client area size in physical px.
    pub fn client_size(self) -> Option<(i32, i32)> {
        let mut rect = RECT::default();
        // SAFETY: `rect` is a valid, writable RECT for the duration of the call.
        unsafe { GetClientRect(self.hwnd(), &raw mut rect) }.ok()?;
        Some((rect.right - rect.left, rect.bottom - rect.top))
    }

    /// Converts a client-area point to screen coordinates (physical px).
    pub fn to_screen(self, client: (i32, i32)) -> Option<(i32, i32)> {
        let mut point = POINT {
            x: client.0,
            y: client.1,
        };
        // SAFETY: `point` is valid and writable; an invalid HWND only makes the call return FALSE.
        unsafe { ClientToScreen(self.hwnd(), &raw mut point) }
            .as_bool()
            .then_some((point.x, point.y))
    }

    /// Queries system hit-testing (`WindowFromPoint` + `GetAncestor(..., GA_ROOT)`) and
    /// `GWL_EXSTYLE` for `screen`, returning whether this window owns the point alongside
    /// the raw handles and extended style snapshot.
    pub fn owns_point(self, screen: (i32, i32)) -> PointProbe {
        let point = POINT {
            x: screen.0,
            y: screen.1,
        };
        let ex_style_before = self.try_ex_style();
        // SAFETY: `WindowFromPoint` takes a plain `POINT` by value and returns a null handle when
        // no window covers the point.
        let hit = unsafe { WindowFromPoint(point) };
        // SAFETY: `GetAncestor` takes the handle by value and returns a null handle when `hit` is
        // null or invalid.
        let root = unsafe { GetAncestor(hit, GA_ROOT) };
        let ex_style = self.try_ex_style();
        let reva_hwnd = self.0;
        let window_from_point_hwnd = hit.0 as isize;
        let root_hwnd = root.0 as isize;
        let owns_point = root_hwnd != 0 && root_hwnd == reva_hwnd;
        PointProbe {
            screen,
            reva_hwnd,
            window_from_point_hwnd,
            root_hwnd,
            ex_style_before,
            ex_style,
            owns_point,
        }
    }
}

/// 16 bytes from the system-preferred CSPRNG (`BCryptGenRandom`); `None` when it fails.
pub fn random_bytes() -> Option<[u8; 16]> {
    let mut bytes = [0_u8; 16];
    // SAFETY: `bytes` is a live, writable buffer for the whole call and its length is passed
    // with it; BCRYPT_USE_SYSTEM_PREFERRED_RNG requires the null algorithm handle given here.
    let status = unsafe { BCryptGenRandom(None, &mut bytes, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
    status.is_ok().then_some(bytes)
}

/// Kernel + user CPU time consumed so far by the calling thread.
pub fn thread_cpu_time() -> Option<Duration> {
    let (mut created, mut exited, mut kernel, mut user) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    // SAFETY: the pseudo-handle from GetCurrentThread is always valid for the calling thread and
    // all four out-pointers reference live FILETIME values.
    unsafe {
        GetThreadTimes(
            GetCurrentThread(),
            &raw mut created,
            &raw mut exited,
            &raw mut kernel,
            &raw mut user,
        )
    }
    .ok()?;
    let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
    // FILETIME counts 100 ns intervals
    let hundred_nanos = ticks(kernel).checked_add(ticks(user))?;
    Some(Duration::from_nanos(hundred_nanos.saturating_mul(100)))
}

#[cfg(test)]
mod tests {
    use windows::Win32::UI::WindowsAndMessaging::{
        WS_EX_LAYERED, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
    };

    use super::*;

    #[test]
    fn signed_monitor_origin_and_checked_extent() {
        let r = RECT {
            left: -1920,
            top: -40,
            right: 0,
            bottom: 1000,
        };
        assert_eq!(
            work_rect(r),
            Some(crate::app::PhysicalRect {
                x: -1920,
                y: -40,
                width: 1920,
                height: 1040,
            })
        );
        for right in [-1921, -1920, i32::MAX] {
            assert_eq!(work_rect(RECT { right, ..r }), None);
        }
    }

    #[test]
    fn missing_probe_style_is_unsettled() {
        let mut probe = PointProbe {
            screen: (0, 0),
            reva_hwnd: 1,
            window_from_point_hwnd: 1,
            root_hwnd: 1,
            ex_style_before: None,
            ex_style: Some(ExStyle::new(0)),
            owns_point: true,
        };
        assert_eq!(probe.classify(false), ProbeStatus::UnsettledExStyle);
        std::mem::swap(&mut probe.ex_style_before, &mut probe.ex_style);
        assert!(!probe.is_style_settled(false));
    }

    #[test]
    fn zero_style_requires_successful_native_read() {
        let plain = ExStyle::new(0);
        assert_eq!(WindowHandle::checked_style(plain, || WIN32_ERROR(5)), None);
        assert_eq!(
            WindowHandle::checked_style(plain, || WIN32_ERROR(0)),
            Some(plain)
        );
        let layered = ExStyle::new(WS_EX_LAYERED_BIT);
        assert_eq!(
            WindowHandle::checked_style(layered, || WIN32_ERROR(5)),
            Some(layered)
        );
    }

    #[test]
    fn ex_style_decodes_transparent_layered_and_topmost_bits() {
        assert_eq!(
            isize::try_from(WS_EX_TRANSPARENT.0),
            Ok(WS_EX_TRANSPARENT_BIT)
        );
        assert_eq!(isize::try_from(WS_EX_LAYERED.0), Ok(WS_EX_LAYERED_BIT));
        assert_eq!(isize::try_from(WS_EX_TOPMOST.0), Ok(WS_EX_TOPMOST_BIT));

        let plain = ExStyle::new(0);
        assert!(!plain.is_transparent());
        assert!(!plain.is_layered());
        assert!(!plain.is_topmost());
        assert!(plain.matches_ignoring(false));
        assert!(!plain.matches_ignoring(true));
        assert!(!ExStyle::new(WS_EX_TRANSPARENT_BIT).matches_ignoring(true));
        assert_eq!(plain.to_hex(), "0x00000000");

        let interactive_overlay = ExStyle::new(WS_EX_LAYERED_BIT | WS_EX_TOPMOST_BIT);
        assert!(!interactive_overlay.is_transparent());
        assert!(interactive_overlay.is_layered());
        assert!(interactive_overlay.is_topmost());
        assert!(interactive_overlay.matches_ignoring(false));
        assert!(!interactive_overlay.matches_ignoring(true));
        assert_eq!(interactive_overlay.to_hex(), "0x00080008");

        let ignoring_overlay =
            ExStyle::new(WS_EX_LAYERED_BIT | WS_EX_TOPMOST_BIT | WS_EX_TRANSPARENT_BIT);
        assert!(ignoring_overlay.is_transparent());
        assert!(ignoring_overlay.is_layered());
        assert!(ignoring_overlay.is_topmost());
        assert!(ignoring_overlay.matches_ignoring(true));
        assert!(!ignoring_overlay.matches_ignoring(false));
        assert_eq!(ignoring_overlay.to_hex(), "0x00080028");
    }

    #[test]
    fn probe_status_distinguishes_unsettled_style_from_occlusion_and_match() {
        let reva_hwnd = 0x0012_0340_isize;
        let other_hwnd = 0x0005_0110_isize;
        let interactive_style = ExStyle::new(WS_EX_LAYERED_BIT | WS_EX_TOPMOST_BIT);
        let ignoring_style =
            ExStyle::new(WS_EX_LAYERED_BIT | WS_EX_TOPMOST_BIT | WS_EX_TRANSPARENT_BIT);

        // 1. Normal interactive match
        let matched_interactive = ProbeStatus::classify(
            false,
            interactive_style,
            interactive_style,
            reva_hwnd,
            reva_hwnd,
        );
        assert_eq!(matched_interactive, ProbeStatus::Matched);
        assert!(!matched_interactive.is_unsettled());
        assert!(!matched_interactive.is_hit_test_mismatch());

        // 2. Normal click-through match
        let matched_ignoring =
            ProbeStatus::classify(true, ignoring_style, ignoring_style, reva_hwnd, other_hwnd);
        assert_eq!(matched_ignoring, ProbeStatus::Matched);
        assert!(!matched_ignoring.is_unsettled());
        assert!(!matched_ignoring.is_hit_test_mismatch());

        // 3. Unsettled style when switching to interactive (WS_EX_TRANSPARENT still set)
        let unsettled_to_interactive =
            ProbeStatus::classify(false, ignoring_style, ignoring_style, reva_hwnd, other_hwnd);
        assert_eq!(unsettled_to_interactive, ProbeStatus::UnsettledExStyle);
        assert!(unsettled_to_interactive.is_unsettled());
        assert!(!unsettled_to_interactive.is_hit_test_mismatch());

        // 4. Unsettled style when switching to click-through (WS_EX_TRANSPARENT still cleared)
        let unsettled_to_ignoring = ProbeStatus::classify(
            true,
            interactive_style,
            interactive_style,
            reva_hwnd,
            reva_hwnd,
        );
        assert_eq!(unsettled_to_ignoring, ProbeStatus::UnsettledExStyle);
        assert!(unsettled_to_ignoring.is_unsettled());
        assert!(!unsettled_to_ignoring.is_hit_test_mismatch());

        // 5. Mid-call style change between before and after GWL_EXSTYLE reads
        let mid_transition = ProbeStatus::classify(
            false,
            ignoring_style,
            interactive_style,
            reva_hwnd,
            other_hwnd,
        );
        assert_eq!(mid_transition, ProbeStatus::UnsettledExStyle);
        assert!(mid_transition.is_unsettled());

        // 6. Style settled as interactive, but another window owns the point in Z-order
        let occluded = ProbeStatus::classify(
            false,
            interactive_style,
            interactive_style,
            reva_hwnd,
            other_hwnd,
        );
        assert_eq!(occluded, ProbeStatus::OccludedByOtherWindow);
        assert!(!occluded.is_unsettled());
        assert!(occluded.is_hit_test_mismatch());

        // 7. Style settled as interactive, but WindowFromPoint returned NULL
        let null_hit =
            ProbeStatus::classify(false, interactive_style, interactive_style, reva_hwnd, 0);
        assert_eq!(null_hit, ProbeStatus::NoWindowAtPoint);
        assert!(null_hit.is_hit_test_mismatch());

        // 8. Style settled as click-through, yet WindowFromPoint still returned Reva
        let leak =
            ProbeStatus::classify(true, ignoring_style, ignoring_style, reva_hwnd, reva_hwnd);
        assert_eq!(leak, ProbeStatus::ClickThroughLeak);
        assert!(leak.is_hit_test_mismatch());
    }
}
