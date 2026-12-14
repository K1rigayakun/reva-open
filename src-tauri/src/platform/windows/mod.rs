//! Windows adapters. `unsafe` is confined to this module tree.
//!
//! Layering of the capability adapters (F-06):
//! - [`compat`] decides whether an API family may be used in this build at all;
//! - [`session`] ties every adapter to a core lease, so the dispatcher gates, consent, Safe
//!   Mode and shutdown decide when it may run and when it must be gone;
//! - [`window`], [`clipboard`], [`vault`] and [`apartment`] hide the Win32/COM types behind
//!   plain Rust values. No handle or COM pointer leaves this tree.

pub mod apartment;
pub mod clipboard;
pub mod compat;
pub mod poc;
pub mod process;
pub mod session;
pub mod vault;
pub mod window;

use crate::policy::action_confirmation::ConfirmationError;
use crate::registry::DispatchError;

/// Why an adapter did not do what was asked. Each variant is one fallback state for the
/// calling service; none of them is a crash.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "first callers are the slice 2-08 services")
)]
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PlatformError {
    /// The API family cannot be used in this build or on this host. Fallback: show the
    /// feature as unavailable; retrying does not help.
    #[error("{capability:?} is not available: {reason}")]
    Unsupported {
        /// The refused capability.
        capability: compat::Capability,
        /// Fixed text, safe to log.
        reason: &'static str,
    },
    /// The capability exists but could not be used right now. Fallback: show it as not
    /// available for now and try again later; retrying can succeed.
    #[error("{capability:?} is unavailable right now: {reason}")]
    Unavailable {
        /// The capability that could not be used.
        capability: compat::Capability,
        /// Fixed text, safe to log. Says whether the cause is known.
        reason: &'static str,
    },
    /// A core gate refused: disabled, Safe Mode, missing consent, cleanup pending or
    /// shutdown. Fallback: the dispatcher error the user already knows.
    #[error("not authorized: {0}")]
    Denied(#[from] DispatchError),
    /// A mutating call had no valid confirmation ticket for exactly this operation, or the
    /// ticket was spent, stale, expired or unapproved (D-093). Nothing was changed. Fallback:
    /// show the preview again and ask the user.
    #[error("not confirmed: {0}")]
    Unconfirmed(#[from] ConfirmationError),
    /// The feature's registry row does not allow this capability. Fallback: none; this is a
    /// programming error in the calling service.
    #[error("feature {feature_id} may not use {capability:?}: {reason}")]
    NotPermitted {
        /// The feature that asked.
        feature_id: u16,
        /// The refused capability.
        capability: compat::Capability,
        /// Fixed text, safe to log.
        reason: &'static str,
    },
    /// The adapter was stopped by policy or by its owner and has released everything.
    /// Fallback: stop using it; a new request must pass the dispatcher again.
    #[error("the adapter has been stopped")]
    Stopped,
    /// The target guard refused the window. Fallback: tell the user why, change nothing.
    #[error("target refused: {0:?}")]
    Target(window::TargetRefusal),
    /// An argument is outside the adapter's contract.
    #[error("invalid argument: {0}")]
    Invalid(&'static str),
    /// A write could not be read back, so nothing may rely on it.
    #[error("{0} could not be verified")]
    NotVerified(&'static str),
    /// A change was posted to another thread's window and had not taken effect when the wait
    /// bound ran out. It may still take effect later. Fallback: report it as not done; the
    /// undo stays recorded.
    #[error("{0} was posted but has not taken effect")]
    Pending(&'static str),
    /// The OS call failed. Fallback: report and leave the target as it is.
    #[error("{api} failed with {code:#010x}")]
    Os {
        /// Name of the OS function.
        api: &'static str,
        /// Its `HRESULT`.
        code: i32,
    },
}

/// Maps a binding error to [`PlatformError::Os`]. Only the function name and the code are
/// kept: the system message can contain window titles or paths.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "first callers are the slice 2-08 services")
)]
fn os(api: &'static str) -> impl Fn(windows::core::Error) -> PlatformError {
    move |error| PlatformError::Os {
        api,
        code: error.code().0,
    }
}
