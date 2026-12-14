//! Explicit action confirmation (O-12, F08-02, D-093..D-097).
//!
//! An [`crate::registry::AuthorizedAction`] proves that a feature may use an action under the
//! policy of the moment it was issued. It does not prove that a person saw and accepted one
//! concrete operation. That is what this module adds, in four separate steps:
//!
//! 1. **Request.** The owning service builds an immutable [`Operation`]: the canonical typed
//!    target and the effect with every parameter that changes the result. `AppCore` records it
//!    as a pending request bound to the feature, the action, the token's canonical payload and
//!    the current `policy_epoch`, with a monotonic expiry. The caller gets the preview back.
//! 2. **Approval.** Only the request id is approved; no target or payload travels with it. The
//!    approval needs a [`UserApproval`], which nothing reachable from the webview can make.
//! 3. **Ticket.** An approved request is the ticket. It stays single use.
//! 4. **Consumption.** The adapter or service rebuilds the operation from the arguments it was
//!    actually given and hands it to `AppCore`. Under the core lock, in one critical section,
//!    the ticket is taken out (whatever the result), and the epoch, expiry, approval, binding,
//!    runtime gates and lifecycle are checked. That critical section is the linearization point
//!    against every policy mutation, which bumps the epoch under the same lock.
//!
//! Consent to a [`crate::domain::feature::PermissionKind`] is a different thing and is never
//! taken as a confirmation, nor a confirmation as consent.

use std::fmt;
use std::time::Duration;

use serde_json::Value;

use crate::app::AppCore;
use crate::registry::{AuthorizedAction, DispatchError};

/// How long a request stays approvable and an approved ticket consumable `[ASUMSI]`.
pub const CONFIRMATION_TTL: Duration = Duration::from_secs(60);
/// Most requests and tickets alive at once `[ASUMSI]`; a full table refuses new requests.
pub const MAX_PENDING: usize = 16;
/// Longest canonical target or effect text, in bytes `[ASUMSI]`.
const MAX_TEXT_LEN: usize = 1024;

/// Why a confirmation was refused. Nothing ran.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ConfirmationError {
    /// A core gate refused: disabled, Safe Mode, missing consent, cleanup pending, shutdown.
    #[error("not authorized: {0}")]
    Denied(#[from] DispatchError),
    /// The token or the ticket was issued under an earlier `policy_epoch`.
    #[error("the policy changed since the token or ticket was issued")]
    StalePolicy,
    /// No such request: never issued, already consumed, or dropped.
    #[error("no such confirmation request")]
    Unknown,
    /// The request was not approved before it was consumed.
    #[error("the operation was not approved")]
    NotApproved,
    /// Past its expiry.
    #[error("the confirmation expired")]
    Expired,
    /// The feature, action, payload, target or effect differs from the preview.
    #[error("the operation differs from the one that was confirmed")]
    Mismatch,
    /// [`MAX_PENDING`] requests are alive, or the id space is spent.
    #[error("too many confirmation requests")]
    Full,
    /// The operation itself is outside the contract.
    #[error("invalid operation: {0}")]
    Invalid(&'static str),
}

/// Identity of one request. Ids are never reused within a core.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConfirmationId(u64);

impl ConfirmationId {
    /// An id no table issues (ids start at 1): for tests of the gates in front of consumption.
    #[cfg(test)]
    pub(crate) const fn never_issued() -> Self {
        Self(0)
    }
}

/// One concrete operation as the user must see it: kind, canonical typed target and effect.
/// Immutable once built. Secret material that changes the result is bound in `sealed`, which
/// is compared but never shown, formatted or logged.
#[derive(Clone, PartialEq, Eq)]
pub struct Operation {
    kind: &'static str,
    target: String,
    effect: String,
    sealed: Option<Vec<u8>>,
}

impl Drop for Operation {
    fn drop(&mut self) {
        if self.kind == "vault.store" {
            if let Some(bytes) = &mut self.sealed {
                bytes.fill(0);
                std::hint::black_box(bytes);
            }
        }
    }
}

impl fmt::Debug for Operation {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Operation")
            .field("kind", &self.kind)
            .field("target", &self.target)
            .field("effect", &self.effect)
            .field("sealed", &self.sealed.as_ref().map(|_| "[redacted]"))
            .finish()
    }
}

fn valid_text(text: &str) -> bool {
    !text.trim().is_empty() && text.len() <= MAX_TEXT_LEN && !text.chars().any(char::is_control)
}

impl Operation {
    /// Builds an operation from canonical text the owning adapter produced.
    ///
    /// # Errors
    /// [`ConfirmationError::Invalid`] for an empty, oversized or control-character target or
    /// effect.
    pub(crate) fn new(
        kind: &'static str,
        target: String,
        effect: String,
    ) -> Result<Self, ConfirmationError> {
        if !valid_text(&target) {
            return Err(ConfirmationError::Invalid("target"));
        }
        if !valid_text(&effect) {
            return Err(ConfirmationError::Invalid("effect"));
        }
        Ok(Self {
            kind,
            target,
            effect,
            sealed: None,
        })
    }

    /// Binds bytes the result depends on but the preview does not show verbatim: a secret, or
    /// the exact bytes of a package. They are compared at consumption only.
    pub(crate) fn sealed(mut self, secret: &[u8]) -> Self {
        self.sealed = Some(secret.to_vec()); // the ticket's own copy, compared only
        self
    }

    /// Stable kind, for example `window.set-topmost`.
    pub const fn kind(&self) -> &'static str {
        self.kind
    }

    /// The canonical target the user confirms.
    pub fn target(&self) -> &str {
        &self.target
    }

    /// The effect the user confirms, with its parameters.
    pub fn effect(&self) -> &str {
        &self.effect
    }
}

/// The immutable preview of a pending request. Approval names [`Self::id`] only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfirmationRequest {
    id: ConfirmationId,
    feature_id: u16,
    action: String,
    preview: Operation,
}

impl ConfirmationRequest {
    /// The request to approve.
    pub const fn id(&self) -> ConfirmationId {
        self.id
    }

    /// The feature that asked.
    pub const fn feature_id(&self) -> u16 {
        self.feature_id
    }

    /// The registry action.
    pub fn action(&self) -> &str {
        &self.action
    }

    /// What will happen, exactly.
    pub const fn preview(&self) -> &Operation {
        &self.preview
    }
}

/// Proof that a person answered the host's own confirmation prompt for one request.
///
/// Trust boundary (D-095): any script in a Reva webview can invoke every IPC command its
/// capability allows, so an IPC call is never evidence of a human decision.
#[derive(Debug)]
pub struct UserApproval(());

impl UserApproval {
    pub(crate) fn prompt_for_key(
        request: &ConfirmationRequest,
        parent: windows::Win32::Foundation::HWND,
        provider: &str,
        key: &str,
    ) -> Option<Self> {
        use windows::Win32::UI::WindowsAndMessaging::{
            IDYES, MB_DEFBUTTON2, MB_ICONQUESTION, MB_YESNO, MessageBoxW,
        };
        use windows::core::{HSTRING, w};
        let preview = request.preview();
        if request.feature_id() != 121
            || request.action() != "save"
            || preview.kind() != "vault.store"
            || preview.target() != format!("secret name={key}")
        {
            return None;
        }
        let body = HSTRING::from(format!(
            "Simpan kunci {provider} untuk akun Windows ini?\n\nKunci lama untuk penyedia ini akan diganti jika ada. Tindakan ini tidak mengirim permintaan ke penyedia."
        ));
        // SAFETY: Both strings live until the synchronous confirmation returns.
        let choice = unsafe {
            MessageBoxW(
                Some(parent),
                &body,
                w!("REVA · Konfirmasi kunci API"),
                MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION,
            )
        };
        (choice == IDYES).then_some(Self(()))
    }

    /// Approve one immutable local note only through the native Windows prompt.
    /// The `WebView` cannot supply the answer, ticket id or destination.
    pub(crate) fn prompt_for_note(request: &ConfirmationRequest) -> Option<Self> {
        use windows::Win32::UI::WindowsAndMessaging::{
            IDYES, MB_DEFBUTTON2, MB_ICONQUESTION, MB_TOPMOST, MB_YESNO, MessageBoxW,
        };
        use windows::core::{HSTRING, w};

        let preview = request.preview();
        if request.feature_id() != 236
            || request.action() != "save"
            || preview.kind() != "journal.append"
            || preview.target() != "Catatan lokal REVA"
        {
            return None;
        }
        let body = HSTRING::from(format!(
            "Simpan ke {} di akun Windows ini?\n\n{}\n\nHanya satu entri yang akan ditambahkan. Persetujuan berlaku 60 detik.",
            preview.target(),
            preview.effect()
        ));
        // SAFETY: The prompt is unowned. Both UTF-16 strings live through the synchronous call.
        let choice = unsafe {
            MessageBoxW(
                None,
                &body,
                w!("REVA · Konfirmasi catatan"),
                MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION | MB_TOPMOST,
            )
        };
        (choice == IDYES).then_some(Self(()))
    }

    /// Test stand-in for the trusted prompt.
    #[cfg(test)]
    pub(crate) const fn for_tests() -> Self {
        Self(())
    }
}

/// What a confirmed call carries: the core that consumes the ticket, the token it was issued
/// for, and the ticket. Every confirmed adapter or service call takes one and consumes it
/// itself, so consumption cannot be split from the call it admits.
#[derive(Debug, Clone, Copy)]
pub struct Ticket<'a> {
    /// The core that issued the ticket.
    pub core: &'a AppCore,
    /// The token the ticket was requested with.
    pub action: &'a AuthorizedAction,
    /// The approved request.
    pub id: ConfirmationId,
}

/// What a ticket is bound to, besides its epoch and expiry.
#[derive(Debug)]
struct Binding {
    feature_id: u16,
    action: String,
    payload: Option<Value>,
    operation: Operation,
}

impl Binding {
    /// Whether `action` and `operation` are exactly what was previewed.
    fn matches(&self, action: &AuthorizedAction, operation: &Operation) -> bool {
        self.feature_id == action.feature_id()
            && self.action == action.action()
            && self.payload.as_ref() == action.payload()
            && self.operation == *operation
    }
}

#[derive(Debug)]
struct Entry {
    id: ConfirmationId,
    binding: Binding,
    epoch: u64,
    expires: Duration,
    approved: bool,
}

/// Pending requests and approved tickets. Owned by `AppCore` and only touched under its lock.
#[derive(Debug, Default)]
pub struct ConfirmationTable {
    last_id: u64,
    entries: Vec<Entry>,
}

impl ConfirmationTable {
    /// Records a pending request. Requests of an older epoch or past expiry are dropped first.
    ///
    /// # Errors
    /// [`ConfirmationError::Full`] when [`MAX_PENDING`] remain alive or ids are spent.
    pub(crate) fn request(
        &mut self,
        action: &AuthorizedAction,
        operation: Operation,
        epoch: u64,
        now: Duration,
    ) -> Result<ConfirmationRequest, ConfirmationError> {
        self.entries
            .retain(|entry| entry.epoch == epoch && now < entry.expires);
        if self.entries.len() >= MAX_PENDING {
            return Err(ConfirmationError::Full);
        }
        self.last_id = self.last_id.checked_add(1).ok_or(ConfirmationError::Full)?;
        let id = ConfirmationId(self.last_id);
        let request = ConfirmationRequest {
            id,
            feature_id: action.feature_id(),
            action: action.action().to_owned(),
            preview: operation.clone(), // the caller's copy; the table keeps the original
        };
        self.entries.push(Entry {
            id,
            binding: Binding {
                feature_id: action.feature_id(),
                action: action.action().to_owned(),
                payload: action.payload().cloned(), // the ticket's own copy
                operation,
            },
            epoch,
            expires: now.saturating_add(CONFIRMATION_TTL),
            approved: false,
        });
        Ok(request)
    }

    /// Turns a pending request into a ticket. A stale or expired request is dropped.
    ///
    /// # Errors
    /// [`ConfirmationError::Unknown`], [`ConfirmationError::StalePolicy`] or
    /// [`ConfirmationError::Expired`].
    pub(crate) fn approve(
        &mut self,
        id: ConfirmationId,
        epoch: u64,
        now: Duration,
    ) -> Result<(), ConfirmationError> {
        let index = self
            .entries
            .iter()
            .position(|entry| entry.id == id)
            .ok_or(ConfirmationError::Unknown)?;
        let entry = self
            .entries
            .get_mut(index)
            .ok_or(ConfirmationError::Unknown)?;
        let refusal = if entry.epoch != epoch {
            ConfirmationError::StalePolicy
        } else if now >= entry.expires {
            ConfirmationError::Expired
        } else {
            entry.approved = true;
            return Ok(());
        };
        self.entries.swap_remove(index);
        Err(refusal)
    }

    /// Consumes ticket `id` for `action` and `operation`. The ticket leaves the table before
    /// any check, so it is single use whatever the outcome, and nothing can put it back.
    ///
    /// # Errors
    /// [`ConfirmationError::Unknown`] (also on replay), [`ConfirmationError::StalePolicy`],
    /// [`ConfirmationError::Expired`], [`ConfirmationError::NotApproved`] or
    /// [`ConfirmationError::Mismatch`].
    pub(crate) fn take(
        &mut self,
        id: ConfirmationId,
        action: &AuthorizedAction,
        operation: &Operation,
        epoch: u64,
        now: Duration,
    ) -> Result<(), ConfirmationError> {
        let index = self
            .entries
            .iter()
            .position(|entry| entry.id == id)
            .ok_or(ConfirmationError::Unknown)?;
        let entry = self.entries.swap_remove(index);
        if entry.epoch != epoch {
            return Err(ConfirmationError::StalePolicy);
        }
        if now >= entry.expires {
            return Err(ConfirmationError::Expired);
        }
        if !entry.approved {
            return Err(ConfirmationError::NotApproved);
        }
        if !entry.binding.matches(action, operation) {
            return Err(ConfirmationError::Mismatch);
        }
        Ok(())
    }

    /// Drops everything: shutdown.
    pub(crate) fn clear(&mut self) {
        self.entries.clear();
    }
}

#[cfg(test)]
mod tests;
