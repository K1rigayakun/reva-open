//! SEC-001 at the adapter level: a secret write is verified before the clipboard is cleared.
//!
//! Store and clipboard are fakes except in the `plt_native_` test, which is ignored by
//! default and run through `tools/run_platform_native.ps1`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use anyhow::ensure;

use super::{
    NativeSecrets, SecretApi, TARGET_PREFIX, Vault, clear_clipboard_operation, forget_operation,
    store_operation,
};
use crate::domain::feature::PermissionKind;
use crate::platform::windows::PlatformError;
use crate::platform::windows::clipboard::tests::FakeClipboard;
use crate::platform::windows::compat::Capability;
use crate::platform::windows::session::tests::{Bench, CLIPBOARD_FEATURE, VAULT_FEATURE};
use crate::platform::windows::session::{self, Session};
use crate::policy::action_confirmation::{ConfirmationError, Ticket};

const TOKEN: &[u8] = b"sk-test-0000-not-a-real-key";

#[derive(Debug, Default)]
struct Store {
    values: HashMap<String, Vec<u8>>,
    /// The store keeps something other than what was written.
    corrupt_writes: bool,
    /// Reads fail.
    unreadable: bool,
    writes: usize,
}

#[derive(Debug, Clone, Default)]
struct FakeSecrets(Arc<Mutex<Store>>);

impl FakeSecrets {
    fn store(&self) -> MutexGuard<'_, Store> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

const STORE_DOWN: PlatformError = PlatformError::Os {
    api: "CredReadW",
    code: -2_147_023_728,
};

impl SecretApi for FakeSecrets {
    fn write(&self, target: &str, secret: &[u8]) -> Result<(), PlatformError> {
        let mut store = self.store();
        store.writes += 1;
        let kept = if store.corrupt_writes {
            b"truncated".to_vec()
        } else {
            secret.to_vec()
        };
        store.values.insert(target.to_owned(), kept);
        drop(store);
        Ok(())
    }

    fn read(&self, target: &str) -> Result<Option<Vec<u8>>, PlatformError> {
        let store = self.store();
        if store.unreadable {
            return Err(STORE_DOWN);
        }
        Ok(store.values.get(target).cloned())
    }

    fn delete(&self, target: &str) -> Result<(), PlatformError> {
        self.store().values.remove(target);
        Ok(())
    }
}

type FakeVault = Session<Vault<FakeSecrets, FakeClipboard>>;

fn vault(secrets: &FakeSecrets, clipboard: &FakeClipboard) -> anyhow::Result<(Bench, FakeVault)> {
    let bench = Bench::ready(VAULT_FEATURE)?;
    // The adapter's handles to the shared fakes.
    let (secrets, clipboard) = (secrets.clone(), clipboard.clone());
    let session = session::open(&bench.core, &bench.token(VAULT_FEATURE)?, || {
        Ok(Vault::new(secrets, clipboard))
    })?;
    Ok((bench, session))
}

fn token_text() -> anyhow::Result<&'static str> {
    Ok(std::str::from_utf8(TOKEN)?)
}

#[test]
fn sec_001_a_write_counts_only_after_it_was_read_back() -> anyhow::Result<()> {
    let (secrets, clipboard) = (FakeSecrets::default(), FakeClipboard::holding(None));
    let (bench, vault) = vault(&secrets, &clipboard)?;

    bench.confirmed(VAULT_FEATURE, store_operation("github", TOKEN), |ticket| {
        vault.store(ticket, "github", TOKEN)
    })??;
    ensure!(vault.reveal("github")?.as_deref() == Some(TOKEN));
    ensure!(
        secrets.store().values.keys().collect::<Vec<_>>() == [&format!("{TARGET_PREFIX}github")]
    );

    // The store keeps something else: the write is refused and nothing wrong stays behind.
    secrets.store().corrupt_writes = true;
    ensure!(
        bench.confirmed(VAULT_FEATURE, store_operation("gitlab", TOKEN), |ticket| {
            vault.store(ticket, "gitlab", TOKEN)
        })? == Err(PlatformError::NotVerified("the secret write"))
    );
    ensure!(vault.reveal("gitlab")?.is_none());

    // The store cannot be read: the write cannot be verified either.
    secrets.store().corrupt_writes = false;
    secrets.store().unreadable = true;
    ensure!(
        bench.confirmed(VAULT_FEATURE, store_operation("npm", TOKEN), |ticket| vault
            .store(ticket, "npm", TOKEN))?
            == Err(STORE_DOWN)
    );

    secrets.store().unreadable = false;
    bench.confirmed(VAULT_FEATURE, forget_operation("github"), |ticket| {
        vault.forget(ticket, "github")
    })??;
    ensure!(vault.reveal("github")?.is_none());
    Ok(())
}

#[test]
fn sec_001_the_clipboard_is_cleared_only_of_a_verifiably_stored_secret() -> anyhow::Result<()> {
    let secrets = FakeSecrets::default();
    let clipboard = FakeClipboard::holding(Some(token_text()?));
    let (bench, vault) = vault(&secrets, &clipboard)?;
    let untouched = |clipboard: &FakeClipboard| -> anyhow::Result<bool> {
        let board = clipboard.board();
        Ok(board.clears == 0 && board.text == Ok(Some(token_text()?.to_owned())))
    };

    // Nothing stored yet: the token stays on the clipboard.
    ensure!(
        !bench.confirmed(
            VAULT_FEATURE,
            clear_clipboard_operation("github"),
            |ticket| vault.clear_clipboard_if_stored(ticket, "github")
        )?? && untouched(&clipboard)?
    );

    // The write failed verification: still nothing is cleared.
    secrets.store().corrupt_writes = true;
    ensure!(
        bench
            .confirmed(VAULT_FEATURE, store_operation("github", TOKEN), |ticket| {
                vault.store(ticket, "github", TOKEN)
            })?
            .is_err()
    );
    ensure!(
        !bench.confirmed(
            VAULT_FEATURE,
            clear_clipboard_operation("github"),
            |ticket| vault.clear_clipboard_if_stored(ticket, "github")
        )?? && untouched(&clipboard)?
    );

    // The store is unreadable at clear time: an error, and nothing is cleared.
    secrets.store().corrupt_writes = false;
    bench.confirmed(VAULT_FEATURE, store_operation("github", TOKEN), |ticket| {
        vault.store(ticket, "github", TOKEN)
    })??;
    secrets.store().unreadable = true;
    ensure!(
        bench.confirmed(
            VAULT_FEATURE,
            clear_clipboard_operation("github"),
            |ticket| vault.clear_clipboard_if_stored(ticket, "github")
        )? == Err(STORE_DOWN)
            && untouched(&clipboard)?
    );
    secrets.store().unreadable = false;

    // Stored, but the user has copied something else meanwhile: that is left alone.
    clipboard.copy(Ok(Some("a shopping list")));
    ensure!(!bench.confirmed(
        VAULT_FEATURE,
        clear_clipboard_operation("github"),
        |ticket| vault.clear_clipboard_if_stored(ticket, "github")
    )??);
    ensure!(clipboard.board().text == Ok(Some("a shopping list".to_owned())));
    // Another secret's name never clears this secret.
    clipboard.copy(Ok(Some(token_text()?)));
    ensure!(
        !bench.confirmed(
            VAULT_FEATURE,
            clear_clipboard_operation("gitlab"),
            |ticket| vault.clear_clipboard_if_stored(ticket, "gitlab")
        )?? && untouched(&clipboard)?
    );

    // Stored and still on the clipboard: cleared, exactly once.
    ensure!(bench.confirmed(
        VAULT_FEATURE,
        clear_clipboard_operation("github"),
        |ticket| vault.clear_clipboard_if_stored(ticket, "github")
    )??);
    ensure!(clipboard.board().clears == 1 && clipboard.board().text == Ok(None));
    Ok(())
}

#[test]
fn sec_001_names_and_sizes_outside_the_contract_never_reach_the_store() -> anyhow::Result<()> {
    let (secrets, clipboard) = (FakeSecrets::default(), FakeClipboard::holding(None));
    let (bench, vault) = vault(&secrets, &clipboard)?;
    let long_name = "n".repeat(65);
    for name in [
        "",
        "with space",
        "../escape",
        "back\\slash",
        "ünï",
        long_name.as_str(),
    ] {
        ensure!(
            bench.confirmed(VAULT_FEATURE, store_operation(name, TOKEN), |ticket| vault
                .store(ticket, name, TOKEN))?
                == Err(PlatformError::Invalid("secret name")),
            "{name}"
        );
        ensure!(
            vault.reveal(name).is_err()
                && bench
                    .confirmed(VAULT_FEATURE, forget_operation(name), |ticket| vault
                        .forget(ticket, name))?
                    .is_err(),
            "{name}"
        );
        ensure!(
            bench
                .confirmed(VAULT_FEATURE, clear_clipboard_operation(name), |ticket| {
                    vault.clear_clipboard_if_stored(ticket, name)
                })?
                .is_err(),
            "{name}"
        );
    }
    for secret in [Vec::new(), vec![7_u8; 2561]] {
        ensure!(
            bench.confirmed(VAULT_FEATURE, store_operation("ok", &secret), |ticket| {
                vault.store(ticket, "ok", &secret)
            })? == Err(PlatformError::Invalid("secret size"))
        );
    }
    bench.confirmed(
        VAULT_FEATURE,
        store_operation("largest_OK-name", &[7_u8; 2560]),
        |ticket| vault.store(ticket, "largest_OK-name", &[7_u8; 2560]),
    )??;
    ensure!(secrets.store().writes == 1);
    Ok(())
}

#[test]
fn sec_001_the_vault_follows_consent_and_policy() -> anyhow::Result<()> {
    let (secrets, clipboard) = (FakeSecrets::default(), FakeClipboard::holding(None));

    // A feature without the storage permission cannot open the vault, even with the
    // consent granted for another feature.
    let bench = Bench::ready(CLIPBOARD_FEATURE)?;
    bench
        .core
        .set_consent(PermissionKind::LocalFilesOrStorage, true);
    let refused = session::open(&bench.core, &bench.token(CLIPBOARD_FEATURE)?, || {
        Ok(Vault::new(secrets.clone(), clipboard.clone()))
    });
    ensure!(
        matches!(
            refused,
            Err(PlatformError::NotPermitted {
                capability: Capability::SecretVault,
                ..
            })
        ),
        "{refused:?}"
    );

    // Revoking the storage consent stops a running vault; it cannot write afterwards.
    let (bench, vault) = vault(&secrets, &clipboard)?;
    bench.confirmed(VAULT_FEATURE, store_operation("github", TOKEN), |ticket| {
        vault.store(ticket, "github", TOKEN)
    })??;
    // Tickets approved before the revoke: the revoke makes them stale.
    let token = bench.token(VAULT_FEATURE)?;
    let store = bench.confirm(&token, store_operation("gitlab", TOKEN)?)?;
    let clear = bench.confirm(&token, clear_clipboard_operation("github")?)?;
    let ticket = |id| Ticket {
        core: &bench.core,
        action: &token,
        id,
    };
    bench
        .core
        .set_consent(PermissionKind::LocalFilesOrStorage, false);
    let stale = PlatformError::Unconfirmed(ConfirmationError::StalePolicy);
    ensure!(vault.store(ticket(store), "gitlab", TOKEN) == Err(stale.clone()));
    ensure!(vault.clear_clipboard_if_stored(ticket(clear), "github") == Err(stale));
    ensure!(secrets.store().writes == 1 && clipboard.board().clears == 0);
    Ok(())
}

#[test]
fn sec_001_debug_output_shows_no_secret() -> anyhow::Result<()> {
    let shown = format!(
        "{:?}",
        Vault::new(
            NativeSecrets(()),
            FakeClipboard::holding(Some(token_text()?))
        )
    );
    ensure!(shown == "Vault { .. }", "{shown}");
    Ok(())
}

/// Writes one dummy value to the real credential store of this user, reads it back and
/// deletes it again. The value is not a secret. Run through `tools/run_platform_native.ps1`.
#[test]
#[ignore = "touches the real credential store; run through tools/run_platform_native.ps1"]
fn plt_native_credential_store_round_trip() -> anyhow::Result<()> {
    let name = format!("f06-selftest-{}", std::process::id());
    let dummy = b"reva-f06-dummy-value-not-a-secret";
    let vault = Vault::new(NativeSecrets(()), FakeClipboard::holding(Some("unrelated")));

    ensure!(
        vault.reveal(&name)?.is_none(),
        "a previous run left {name} behind"
    );
    let stored = vault.store(&name, dummy);
    let read_back = vault.reveal(&name);
    // The clipboard holds something else, so nothing is cleared.
    let cleared = vault.clear_clipboard_if_stored(&name);
    // Always remove the dummy, also when an assertion below fails.
    let forgotten = vault.forget(&name);
    let gone = vault.reveal(&name);
    let forgotten_twice = vault.forget(&name);
    println!(
        "PLT-NATIVE {}",
        serde_json::json!({
            "test": "credential-store",
            "stored": stored.is_ok(),
            "readBackEqual": read_back.as_ref().is_ok_and(|value| value.as_deref() == Some(dummy.as_slice())),
            "deleted": forgotten.is_ok() && gone.as_ref().is_ok_and(Option::is_none),
            "deleteMissingIsOk": forgotten_twice.is_ok(),
        })
    );
    stored?;
    ensure!(read_back?.as_deref() == Some(dummy.as_slice()));
    ensure!(!cleared?);
    forgotten?;
    ensure!(gone?.is_none());
    forgotten_twice?;
    Ok(())
}

/// The production entry point: the native vault exists only behind the gates. Opening it
/// touches neither the credential store nor the clipboard.
#[test]
fn plt_native_vault_opens_only_through_the_gates() -> anyhow::Result<()> {
    let bench = Bench::ready(VAULT_FEATURE)?;
    let stale = bench.token(VAULT_FEATURE)?;
    bench
        .core
        .set_consent(PermissionKind::LocalFilesOrStorage, false);
    let refused = super::open(&bench.core, &stale);
    ensure!(
        matches!(refused, Err(PlatformError::Denied(_))),
        "{refused:?}"
    );

    bench
        .core
        .set_consent(PermissionKind::LocalFilesOrStorage, true);
    super::open(&bench.core, &bench.token(VAULT_FEATURE)?)?.close(&bench.core);
    Ok(())
}
