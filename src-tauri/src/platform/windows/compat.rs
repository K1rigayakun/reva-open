//! API compatibility gate (F-06): which Windows API families this build may use.
//!
//! One row per capability records the binding crate at its locked version, the cargo
//! features the capability needs and how far the binding has been verified. An adapter opens
//! only when its row is at least [`Evidence::Compiled`]. Anything below degrades to
//! [`PlatformError::Unsupported`], so an unverified API is never called.
//!
//! `docs/API_VERIFICATION.md` carries the same rows for people. `compat/tests.rs` keeps this
//! table equal to `Cargo.toml` and `Cargo.lock`.
#![cfg_attr(
    not(test),
    expect(dead_code, reason = "first callers are the slice 2-08 services")
)]

use super::PlatformError;

/// Crate that provides every binding below.
pub const BINDING_CRATE: &str = "windows";
/// Its version in `Cargo.lock`. A different resolved version voids every row.
pub const BINDING_VERSION: &str = "0.61.3";

/// One OS API family behind one adapter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Capability {
    /// Click-through overlay host and its cursor watcher (F-01, `poc`).
    OverlayHitTest,
    /// State of the voice shortcut only.
    VoiceShortcut,
    /// Executable names and ids of running processes (F-05, `process`).
    ProcessInventory,
    /// Topmost, opacity and parking of another application's window (`window`).
    WindowControl,
    /// Clipboard change detection and text read (`clipboard`).
    ClipboardWatch,
    /// Secrets in the Windows credential store, plus the guarded clipboard clear (`vault`).
    SecretVault,
    /// A thread that owns a COM multithreaded apartment (`apartment`).
    ComApartment,
    /// System media sessions (GSMTC). Slice 2-02.
    MediaSessions,
    /// User notification listener. Slice 2-03.
    NotificationListener,
    /// `Windows.Graphics.Capture`. Slices that sample the screen.
    ScreenCapture,
    /// OLE drag and drop. Slice 2-04.
    OleDragDrop,
}

/// How far a binding has been checked, weakest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Evidence {
    /// Nothing checked against the locked crate version.
    NotVerified,
    /// The binding was read in the crate source at [`BINDING_VERSION`]. Not compiled here.
    SourceReference,
    /// Its cargo features are enabled and the adapter compiles and links.
    Compiled,
    /// As `Compiled`, and a native test ran on a Windows host (see `evidence/platform/`).
    HostRun,
}

/// One row of the compatibility table.
#[derive(Debug, Clone, Copy)]
pub struct Binding {
    /// The capability the row belongs to.
    pub capability: Capability,
    /// Functions or types the adapter uses, as named in the crate.
    pub apis: &'static str,
    /// Cargo features of [`BINDING_CRATE`] the adapter needs.
    pub features: &'static [&'static str],
    /// Verification level of this exact binding.
    pub evidence: Evidence,
}

/// Every Windows API family Reva uses or plans to use. Rows below `Compiled` are the
/// bindings `docs/API_VERIFICATION.md` still lists as unverified for compile and runtime.
pub const BINDINGS: &[Binding] = &[
    Binding {
        capability: Capability::VoiceShortcut,
        apis: "GetAsyncKeyState, CUIAutomation, IUIAutomation::ElementFromHandle, RawViewWalker, \
               CurrentBoundingRectangle, CurrentControlType, CurrentIsOffscreen",
        features: &["Win32_UI_Input_KeyboardAndMouse", "Win32_UI_Accessibility"],
        evidence: Evidence::Compiled,
    },
    Binding {
        capability: Capability::OverlayHitTest,
        apis: "GetCursorPos, GetClientRect, ScreenToClient, ClientToScreen, WindowFromPoint, \
               GetDpiForWindow, GetThreadTimes; bcrypt BCryptGenRandom (D-090 document token)",
        features: &[
            "Win32_Foundation",
            "Win32_UI_WindowsAndMessaging",
            "Win32_Graphics_Gdi",
            "Win32_UI_HiDpi",
            "Win32_System_Threading",
            "Win32_Security_Cryptography",
        ],
        evidence: Evidence::HostRun,
    },
    Binding {
        capability: Capability::ProcessInventory,
        apis: "CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, CloseHandle",
        features: &["Win32_Foundation", "Win32_System_Diagnostics_ToolHelp"],
        evidence: Evidence::HostRun,
    },
    Binding {
        capability: Capability::WindowControl,
        apis: "EnumWindows, IsWindow, GetWindowThreadProcessId, GetClassNameW, GetWindowTextW, \
               GetAncestor, IsWindowVisible, IsHungAppWindow, IsIconic, GetWindowLongPtrW, \
               SetWindowLongPtrW, GetLayeredWindowAttributes, SetLayeredWindowAttributes, \
               SetWindowPos, GetWindowPlacement, SetWindowPlacement, ShowWindowAsync",
        features: &["Win32_Foundation", "Win32_UI_WindowsAndMessaging"],
        evidence: Evidence::HostRun,
    },
    Binding {
        capability: Capability::ClipboardWatch,
        apis: "GetClipboardSequenceNumber, OpenClipboard, GetOpenClipboardWindow, \
               IsClipboardFormatAvailable, GetClipboardData, CloseClipboard; kernel32 GlobalLock, GlobalSize, GlobalUnlock \
               declared in `clipboard.rs`",
        features: &["Win32_Foundation", "Win32_System_DataExchange"],
        evidence: Evidence::Compiled,
    },
    Binding {
        capability: Capability::SecretVault,
        apis: "CredWriteW, CredReadW, CredDeleteW, CredFree, EmptyClipboard",
        features: &[
            "Win32_Foundation",
            "Win32_Security_Credentials",
            "Win32_System_DataExchange",
        ],
        evidence: Evidence::Compiled,
    },
    Binding {
        capability: Capability::ComApartment,
        apis: "CoInitializeEx, CoUninitialize, CoGetApartmentType",
        features: &["Win32_Foundation", "Win32_System_Com"],
        evidence: Evidence::HostRun,
    },
    Binding {
        capability: Capability::MediaSessions,
        apis: "Media::Control::GlobalSystemMediaTransportControlsSessionManager::RequestAsync",
        features: &["Media_Control"],
        evidence: Evidence::SourceReference,
    },
    Binding {
        capability: Capability::NotificationListener,
        apis: "UI::Notifications::Management::UserNotificationListener::RequestAccessAsync",
        features: &["UI_Notifications_Management"],
        evidence: Evidence::SourceReference,
    },
    Binding {
        capability: Capability::ScreenCapture,
        apis: "Graphics::Capture::{GraphicsCaptureItem, GraphicsCapturePicker, \
               GraphicsCaptureSession}, IGraphicsCaptureItemInterop",
        features: &["Graphics_Capture", "Win32_System_WinRT_Graphics_Capture"],
        evidence: Evidence::SourceReference,
    },
    Binding {
        capability: Capability::OleDragDrop,
        apis: "OleInitialize, OleUninitialize, DoDragDrop",
        features: &["Win32_System_Ole", "Win32_System_Com"],
        evidence: Evidence::SourceReference,
    },
];

/// The row of one capability.
pub fn binding(capability: Capability) -> Option<&'static Binding> {
    BINDINGS.iter().find(|row| row.capability == capability)
}

/// The gate itself: only a binding that is compiled into this build may be used.
const fn gate(capability: Capability, evidence: Evidence) -> Result<(), PlatformError> {
    let reason = match evidence {
        Evidence::Compiled | Evidence::HostRun => return Ok(()),
        Evidence::SourceReference => "its binding is not compiled into this build",
        Evidence::NotVerified => "its API is not verified for the locked crate version",
    };
    Err(PlatformError::Unsupported { capability, reason })
}

/// Passes when the capability's binding may be used. Every adapter calls this first.
///
/// # Errors
/// Returns [`PlatformError::Unsupported`] for a binding that is missing, unverified or not
/// compiled in.
pub fn require(capability: Capability) -> Result<(), PlatformError> {
    gate(
        capability,
        binding(capability).map_or(Evidence::NotVerified, |row| row.evidence),
    )
}

#[cfg(test)]
mod tests;
