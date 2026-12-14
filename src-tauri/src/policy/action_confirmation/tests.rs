//! The confirmation table on its own: binding, single use, expiry, epoch and bounds. The
//! core and adapter sides, races included, are in `platform/windows/session/tests` and
//! `services/plugin_runtime/tests`.

use std::collections::BTreeSet;
use std::time::Duration;

use anyhow::ensure;
use serde_json::{Value, json};

use super::{
    CONFIRMATION_TTL, ConfirmationError, ConfirmationTable, MAX_PENDING, MAX_TEXT_LEN, Operation,
};
use crate::registry::{
    AuthorizedAction, DispatchFeatureRequest, PolicySnapshot, Registry, authorize,
};

const EPOCH: u64 = 3;
const T0: Duration = Duration::from_secs(10);

fn token(
    feature_id: u16,
    action: &str,
    payload: Option<Value>,
) -> anyhow::Result<AuthorizedAction> {
    let registry = Registry::load_embedded()?;
    let granted = registry
        .features()
        .iter()
        .flat_map(|feature| feature.permissions.iter().copied())
        .collect();
    let enabled: BTreeSet<u16> = registry.features().iter().map(|f| f.id).collect();
    let policy = PolicySnapshot {
        safe_mode_active: false,
        granted,
        epoch: EPOCH,
    };
    Ok(authorize(
        &registry,
        &enabled,
        &policy,
        DispatchFeatureRequest {
            feature_id: u32::from(feature_id),
            action: action.to_owned(),
            payload,
            request_id: "o12".to_owned(),
        },
    )?)
}

fn operation(target: &str, effect: &str) -> Result<Operation, ConfirmationError> {
    Operation::new("test.effect", target.to_owned(), effect.to_owned())
}

#[test]
fn o12_a_ticket_admits_exactly_its_preview_once() -> anyhow::Result<()> {
    let (pin, open) = (token(104, "pin", None)?, token(104, "open", None)?);
    let other_feature = token(105, "open", None)?;
    let first = operation("window 1", "topmost: false -> true")?;
    let mut table = ConfirmationTable::default();

    // Consuming before approval spends the request.
    let request = table.request(&pin, first.clone(), EPOCH, T0)?;
    ensure!(
        request.preview() == &first && request.feature_id() == 104 && request.action() == "pin"
    );
    let shown = request.preview();
    ensure!(shown.kind() == "test.effect" && shown.target() == "window 1");
    ensure!(shown.effect() == "topmost: false -> true");
    let refused = table.take(request.id(), &pin, &first, EPOCH, T0);
    ensure!(refused == Err(ConfirmationError::NotApproved));
    ensure!(table.approve(request.id(), EPOCH, T0) == Err(ConfirmationError::Unknown));

    // Any difference from the preview is a mismatch, and the ticket is gone afterwards.
    let changed = [
        (&pin, operation("window 2", "topmost: false -> true")?),
        (&pin, operation("window 1", "topmost: false -> false")?),
        (
            &pin,
            Operation::new(
                "other.kind",
                "window 1".to_owned(),
                "topmost: false -> true".to_owned(),
            )?,
        ),
        (&open, first.clone()),
        (&other_feature, first.clone()),
        (&pin, first.clone().sealed(b"bytes")),
    ];
    for (action, changed) in changed {
        let id = table.request(&pin, first.clone(), EPOCH, T0)?.id();
        table.approve(id, EPOCH, T0)?;
        ensure!(table.take(id, action, &changed, EPOCH, T0) == Err(ConfirmationError::Mismatch));
        ensure!(table.take(id, &pin, &first, EPOCH, T0) == Err(ConfirmationError::Unknown));
    }

    // The exact preview passes once; a replay finds nothing.
    let id = table.request(&pin, first.clone(), EPOCH, T0)?.id();
    table.approve(id, EPOCH, T0)?;
    table.take(id, &pin, &first, EPOCH, T0)?;
    ensure!(table.take(id, &pin, &first, EPOCH, T0) == Err(ConfirmationError::Unknown));
    Ok(())
}

#[test]
fn o12_payload_epoch_and_expiry_are_bound() -> anyhow::Result<()> {
    let spotify = token(1, "play", Some(json!({ "sessionId": "spotify" })))?;
    let browser = token(1, "play", Some(json!({ "sessionId": "browser" })))?;
    let effect = operation("media session", "play")?;
    let mut table = ConfirmationTable::default();

    let id = table.request(&spotify, effect.clone(), EPOCH, T0)?.id();
    table.approve(id, EPOCH, T0)?;
    ensure!(table.take(id, &browser, &effect, EPOCH, T0) == Err(ConfirmationError::Mismatch));

    // An epoch that moved before approval or before consumption refuses.
    let id = table.request(&spotify, effect.clone(), EPOCH, T0)?.id();
    ensure!(table.approve(id, EPOCH + 1, T0) == Err(ConfirmationError::StalePolicy));
    let id = table.request(&spotify, effect.clone(), EPOCH, T0)?.id();
    table.approve(id, EPOCH, T0)?;
    ensure!(
        table.take(id, &spotify, &effect, EPOCH + 1, T0) == Err(ConfirmationError::StalePolicy)
    );

    // Expiry is monotonic and exclusive: `now >= expires` refuses.
    let late = T0 + CONFIRMATION_TTL;
    let just_before = T0 + CONFIRMATION_TTL.saturating_sub(Duration::from_millis(1));
    let id = table.request(&spotify, effect.clone(), EPOCH, T0)?.id();
    ensure!(table.approve(id, EPOCH, late) == Err(ConfirmationError::Expired));
    let id = table.request(&spotify, effect.clone(), EPOCH, T0)?.id();
    table.approve(id, EPOCH, just_before)?;
    ensure!(table.take(id, &spotify, &effect, EPOCH, late) == Err(ConfirmationError::Expired));
    Ok(())
}

#[test]
fn o12_the_table_is_bounded_ids_are_never_reused_and_shutdown_clears_it() -> anyhow::Result<()> {
    let pin = token(104, "pin", None)?;
    let effect = operation("window 1", "park")?;
    let mut table = ConfirmationTable::default();
    let mut ids = Vec::new();
    for _ in 0..MAX_PENDING {
        ids.push(table.request(&pin, effect.clone(), EPOCH, T0)?.id());
    }
    ensure!(table.request(&pin, effect.clone(), EPOCH, T0) == Err(ConfirmationError::Full));
    // Stale and expired requests make room; their ids are not handed out again.
    let fresh = table.request(&pin, effect.clone(), EPOCH + 1, T0)?.id();
    ensure!(!ids.contains(&fresh));
    table.clear();
    ensure!(table.take(fresh, &pin, &effect, EPOCH + 1, T0) == Err(ConfirmationError::Unknown));
    Ok(())
}

#[test]
fn o12_operations_reject_empty_oversized_or_control_text_and_hide_sealed_bytes()
-> anyhow::Result<()> {
    let long = "x".repeat(MAX_TEXT_LEN + 1);
    for (target, effect) in [
        ("", "e"),
        ("  ", "e"),
        ("t", ""),
        ("t\nu", "e"),
        ("t", "e\u{7}"),
        (long.as_str(), "e"),
    ] {
        ensure!(operation(target, effect).is_err(), "{target:?} {effect:?}");
    }
    let shown = format!(
        "{:?}",
        operation("secret name=github", "store")?.sealed(b"sk-live-123")
    );
    ensure!(
        !shown.contains("sk-live") && shown.contains("[redacted]"),
        "{shown}"
    );
    Ok(())
}
