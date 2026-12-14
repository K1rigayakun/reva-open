//! IPC error envelope: `{ code, message }`. No stack traces, paths or secrets cross the boundary.

use std::fmt::Display;

use serde::Serialize;

/// An error with a stable machine-readable code. The message is for humans and may change.
pub trait ErrorCode: Display {
    /// Stable `domain/reason` code.
    fn code(&self) -> &'static str;
}

/// What a rejected command returns to the frontend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct IpcError {
    /// Stable `domain/reason` code.
    pub code: &'static str,
    /// Human-readable detail.
    pub message: String,
}

impl<E: ErrorCode> From<E> for IpcError {
    fn from(error: E) -> Self {
        Self {
            code: error.code(),
            message: error.to_string(),
        }
    }
}
