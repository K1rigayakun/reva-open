//! Secrets in the Windows credential store, and the only clipboard clear (SEC-001).
//!
//! A secret is written to the per-user credential store, which encrypts it at rest, and is
//! read back before the write counts. The clipboard is cleared only by
//! [`Vault::clear_clipboard_if_stored`], which reads the secret back from the store first
//! and empties the clipboard only while it still holds exactly that secret. A failed or
//! unverified write therefore can never be followed by a clear.
//!
//! Writing, removing a secret and clearing the clipboard are confirmed operations (D-097):
//! the preview names the secret and the effect, never the secret itself. The value a store
//! writes is bound to its ticket as sealed bytes, compared at consumption and never shown.
//!
//! shortcut: the store encrypts with the user's Windows credentials; the PIN of feature 121
//! is a gate in the service, not a key. Bind it cryptographically (for example as DPAPI
//! entropy) when the vault service is built. No guarantee covers all OS or process memory.
#![cfg_attr(
    not(test),
    expect(dead_code, reason = "first callers are the slice 2-08 services")
)]

pub mod input;

use std::fmt;
use std::ptr;

use windows::Win32::Foundation::ERROR_NOT_FOUND;
use windows::Win32::Security::Credentials::{
    CRED_MAX_CREDENTIAL_BLOB_SIZE, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW,
    CredDeleteW, CredFree, CredReadW, CredWriteW,
};
use windows::core::{PCWSTR, PWSTR};

use super::clipboard::{ClipboardApi, NativeClipboard};
use super::compat::Capability;
use super::session::{self, Adapter, Session};
use super::{PlatformError, os};
use crate::app::AppCore;
use crate::policy::action_confirmation::{Operation, Ticket};
use crate::registry::AuthorizedAction;

/// Longest secret name in bytes `[ASUMSI]`.
const MAX_NAME_LEN: usize = 64;
/// Prefix of every credential target Reva owns.
const TARGET_PREFIX: &str = "Reva/vault/";

/// The secret store of the OS. The native implementation is [`NativeSecrets`]; tests use a
/// fake.
pub trait SecretApi: Send {
    /// Writes `secret` under `target`, replacing an older value.
    ///
    /// # Errors
    /// Returns [`PlatformError::Os`] when the store refuses.
    fn write(&self, target: &str, secret: &[u8]) -> Result<(), PlatformError>;

    /// The secret under `target`, or `None` when there is none.
    ///
    /// # Errors
    /// Returns [`PlatformError::Os`] when the store cannot be read.
    fn read(&self, target: &str) -> Result<Option<Vec<u8>>, PlatformError>;

    /// Removes the secret under `target`. Removing a missing secret succeeds.
    ///
    /// # Errors
    /// Returns [`PlatformError::Os`] when the store refuses.
    fn delete(&self, target: &str) -> Result<(), PlatformError>;
}

/// The Windows credential store (generic credentials of the current user). Only this
/// module tree can make one, so no code outside the adapters can reach the store.
#[derive(Debug, Clone, Copy)]
pub struct NativeSecrets(());

impl NativeSecrets {
    /// The native backend; for the adapter tree only.
    pub(super) const fn new() -> Self {
        Self(())
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

fn missing(error: &windows::core::Error) -> bool {
    error.code() == ERROR_NOT_FOUND.to_hresult()
}

fn native_read<T>(
    target: &str,
    inspect: impl FnOnce(&[u8]) -> T,
) -> Result<Option<T>, PlatformError> {
    let target = wide(target);
    let mut found: *mut CREDENTIALW = ptr::null_mut();
    // SAFETY: `target` is NUL-terminated and alive; `found` is a valid out pointer.
    match unsafe {
        CredReadW(
            PCWSTR(target.as_ptr()),
            CRED_TYPE_GENERIC,
            None,
            &raw mut found,
        )
    } {
        Ok(()) => {}
        Err(error) if missing(&error) => return Ok(None),
        Err(error) => return Err(os("CredReadW")(error)),
    }
    // SAFETY: on success `found` points to one credential the system keeps alive until
    // `CredFree`; its blob pointer covers `CredentialBlobSize` bytes when not null.
    let secret = unsafe {
        let credential = &*found;
        let size = usize::try_from(credential.CredentialBlobSize).unwrap_or(0);
        if credential.CredentialBlob.is_null() || size == 0 {
            inspect(&[])
        } else {
            inspect(std::slice::from_raw_parts(credential.CredentialBlob, size))
        }
    };
    // SAFETY: `found` came from `CredReadW` and is not used after this call.
    unsafe { CredFree(found.cast()) };
    Ok(Some(secret))
}

impl SecretApi for NativeSecrets {
    fn write(&self, target: &str, secret: &[u8]) -> Result<(), PlatformError> {
        let mut target = wide(target);
        let credential = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: PWSTR(target.as_mut_ptr()),
            CredentialBlobSize: u32::try_from(secret.len())
                .map_err(|_| PlatformError::Invalid("secret"))?,
            // The store only reads the blob; the field type is mutable for the read side.
            CredentialBlob: secret.as_ptr().cast_mut(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            ..CREDENTIALW::default()
        };
        // SAFETY: `credential` and the buffers it points to (`target`, `secret`) outlive the
        // call, and the store copies them.
        unsafe { CredWriteW(&raw const credential, 0) }.map_err(os("CredWriteW"))
    }

    fn read(&self, target: &str) -> Result<Option<Vec<u8>>, PlatformError> {
        native_read(target, <[u8]>::to_vec)
    }

    fn delete(&self, target: &str) -> Result<(), PlatformError> {
        let target = wide(target);
        // SAFETY: `target` is NUL-terminated and alive for the call.
        match unsafe { CredDeleteW(PCWSTR(target.as_ptr()), CRED_TYPE_GENERIC, None) } {
            Err(error) if !missing(&error) => Err(os("CredDeleteW")(error)),
            _ => Ok(()),
        }
    }
}

/// Stores secrets and clears the clipboard of a secret that is verifiably stored.
pub struct Vault<S: SecretApi = NativeSecrets, C: ClipboardApi = NativeClipboard> {
    secrets: S,
    clipboard: C,
}

impl<S: SecretApi, C: ClipboardApi> fmt::Debug for Vault<S, C> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("Vault").finish_non_exhaustive()
    }
}

/// Credential target of a secret name. Names are `[A-Za-z0-9_-]`, 1 to 64 bytes.
fn target_of(name: &str) -> Result<String, PlatformError> {
    let valid = !name.is_empty()
        && name.len() <= MAX_NAME_LEN
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-');
    if valid {
        Ok(format!("{TARGET_PREFIX}{name}"))
    } else {
        Err(PlatformError::Invalid("secret name"))
    }
}

fn secret_operation(
    kind: &'static str,
    name: &str,
    effect: String,
) -> Result<Operation, PlatformError> {
    target_of(name)?;
    Ok(Operation::new(kind, format!("secret name={name}"), effect)?)
}

/// The confirmed operation of [`Session::store`]. The preview shows the name and the size;
/// the value is sealed into the ticket.
///
/// # Errors
/// [`PlatformError::Invalid`] for a bad name or size.
pub fn store_operation(name: &str, secret: &[u8]) -> Result<Operation, PlatformError> {
    let limit = usize::try_from(CRED_MAX_CREDENTIAL_BLOB_SIZE).unwrap_or(0);
    if secret.is_empty() || secret.len() > limit {
        return Err(PlatformError::Invalid("secret size"));
    }
    Ok(secret_operation(
        "vault.store",
        name,
        format!(
            "store a {} byte secret, replacing any stored value",
            secret.len()
        ),
    )?
    .sealed(secret))
}

/// The confirmed operation of [`Session::forget`].
///
/// # Errors
/// [`PlatformError::Invalid`] for a bad name.
pub fn forget_operation(name: &str) -> Result<Operation, PlatformError> {
    secret_operation("vault.forget", name, "delete the stored secret".to_owned())
}

/// The confirmed operation of [`Session::clear_clipboard_if_stored`].
///
/// # Errors
/// [`PlatformError::Invalid`] for a bad name.
pub fn clear_clipboard_operation(name: &str) -> Result<Operation, PlatformError> {
    secret_operation(
        "vault.clear-clipboard",
        name,
        "empty the clipboard if it holds exactly this stored secret".to_owned(),
    )
}

impl<S: SecretApi, C: ClipboardApi> Vault<S, C> {
    /// A vault over the given store and clipboard.
    pub(super) const fn new(secrets: S, clipboard: C) -> Self {
        Self { secrets, clipboard }
    }

    fn store(&self, name: &str, secret: &[u8]) -> Result<(), PlatformError> {
        let target = target_of(name)?;
        let limit = usize::try_from(CRED_MAX_CREDENTIAL_BLOB_SIZE).unwrap_or(0);
        if secret.is_empty() || secret.len() > limit {
            return Err(PlatformError::Invalid("secret size"));
        }
        self.secrets.write(&target, secret)?;
        let verified = self.secrets.read(&target)?.is_some_and(|mut stored| {
            let matches = stored == secret;
            stored.fill(0);
            std::hint::black_box(&mut stored);
            matches
        });
        if verified {
            return Ok(());
        }
        // Do not leave a value behind that is not the one the user gave.
        self.secrets.delete(&target)?;
        Err(PlatformError::NotVerified("the secret write"))
    }

    fn reveal(&self, name: &str) -> Result<Option<Vec<u8>>, PlatformError> {
        self.secrets.read(&target_of(name)?)
    }

    fn forget(&self, name: &str) -> Result<(), PlatformError> {
        self.secrets.delete(&target_of(name)?)
    }

    fn clear_clipboard_if_stored(&self, name: &str) -> Result<bool, PlatformError> {
        match self.reveal(name)? {
            Some(secret) if !secret.is_empty() => self.clipboard.clear_if(&secret),
            _ => Ok(false),
        }
    }
}

impl<S: SecretApi + 'static, C: ClipboardApi + 'static> Adapter for Vault<S, C> {
    const CAPABILITY: Capability = Capability::SecretVault;
}

impl Session<Vault> {
    /// Query presence without copying a credential value into a Rust vector.
    pub fn is_stored(&self, name: &str) -> Result<bool, PlatformError> {
        self.with(|_| {
            Ok(native_read(&target_of(name)?, |bytes| !bytes.is_empty())?.unwrap_or(false))
        })
    }
}

impl<S: SecretApi + 'static, C: ClipboardApi + 'static> Session<Vault<S, C>> {
    /// Stores `secret` under `name` and reads it back, with a ticket for
    /// [`store_operation`] of the same name and secret. On a mismatch the value is removed.
    ///
    /// # Errors
    /// Returns [`PlatformError::Unconfirmed`] without a ticket for exactly this operation,
    /// [`PlatformError::Invalid`] for a bad name or size,
    /// [`PlatformError::NotVerified`] when the read-back differs, [`PlatformError::Os`] when
    /// the store fails and [`PlatformError::Stopped`] after policy stopped the vault.
    pub fn store(
        &self,
        ticket: Ticket<'_>,
        name: &str,
        secret: &[u8],
    ) -> Result<(), PlatformError> {
        let operation = store_operation(name, secret)?;
        self.confirmed(ticket, &operation, |vault| vault.store(name, secret))
    }

    /// The secret stored under `name`. The caller must not log it.
    ///
    /// # Errors
    /// As [`Self::store`], without the verification case.
    pub fn reveal(&self, name: &str) -> Result<Option<Vec<u8>>, PlatformError> {
        self.with(|vault| vault.reveal(name))
    }

    /// Removes the secret stored under `name`, with a ticket for [`forget_operation`].
    ///
    /// # Errors
    /// As [`Self::reveal`], plus [`PlatformError::Unconfirmed`].
    pub fn forget(&self, ticket: Ticket<'_>, name: &str) -> Result<(), PlatformError> {
        let operation = forget_operation(name)?;
        self.confirmed(ticket, &operation, |vault| vault.forget(name))
    }

    /// Empties the clipboard only when `name` is stored and the clipboard text is exactly
    /// that stored secret. Returns whether it was emptied. The user's approval is the ticket
    /// for [`clear_clipboard_operation`]; this call guarantees the order "ticket consumed,
    /// verified in the store, then cleared".
    ///
    /// # Errors
    /// As [`Self::reveal`], plus [`PlatformError::Unconfirmed`]; a busy clipboard is
    /// [`PlatformError::Os`] and clears nothing.
    pub fn clear_clipboard_if_stored(
        &self,
        ticket: Ticket<'_>,
        name: &str,
    ) -> Result<bool, PlatformError> {
        let operation = clear_clipboard_operation(name)?;
        self.confirmed(ticket, &operation, |vault| {
            vault.clear_clipboard_if_stored(name)
        })
    }
}

/// Opens the vault for an authorized action. The feature must belong to the privacy service
/// and declare `local_files_or_storage`, the consent that covers keeping data on this PC.
///
/// # Errors
/// See [`session::open`].
pub fn open(core: &AppCore, action: &AuthorizedAction) -> Result<Session<Vault>, PlatformError> {
    session::open(core, action, || {
        Ok(Vault::new(NativeSecrets::new(), NativeClipboard::new()))
    })
}

#[cfg(test)]
mod tests;
