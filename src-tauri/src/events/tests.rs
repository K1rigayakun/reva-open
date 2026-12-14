//! CORE-001: the event bus keeps one total order and cannot deadlock.

use std::sync::mpsc;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use anyhow::{Context as _, ensure};

use super::*;
use crate::app::PermissionState;
use crate::domain::feature::PermissionKind;

fn event(feature: u16) -> AppEvent {
    AppEvent::PermissionStatusChanged(PermissionStatusChanged {
        permission: PermissionKind::Camera,
        state: PermissionState::Pending,
        active_feature_ids: Vec::new(),
        source_feature_id: Some(feature),
    })
}

fn source(envelope: &Envelope) -> Option<u16> {
    match &envelope.event {
        AppEvent::PermissionStatusChanged(status) => status.source_feature_id,
        AppEvent::SafeModeChanged(_) => None,
    }
}

/// Subscribes a recorder and returns what it has seen so far.
fn record(bus: &EventBus) -> impl Fn() -> Vec<Envelope> {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&seen);
    bus.subscribe(move |envelope| {
        sink.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(envelope.clone());
    });
    move || seen.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

/// Runs `work` on its own thread and fails instead of hanging when it deadlocks.
fn finishes(work: impl FnOnce() + Send + 'static) -> anyhow::Result<()> {
    let (done, wait) = mpsc::channel();
    thread::spawn(move || {
        work();
        let _ = done.send(());
    });
    wait.recv_timeout(Duration::from_secs(30))
        .context("the bus deadlocked")
}

#[test]
fn core_001_payloads_are_versioned_and_sequenced_from_one() -> anyhow::Result<()> {
    let bus = EventBus::default();
    let seen = record(&bus);
    bus.enqueue(event(7));
    bus.enqueue(event(8));
    ensure!(seen().is_empty(), "nothing is delivered before flush");
    bus.flush();
    bus.flush();

    let seen = seen();
    ensure!(seen.len() == 2);
    let wire = serde_json::to_value(&seen)?;
    ensure!(
        wire == serde_json::json!([
            { "eventVersion": 1, "sequence": 1, "permission": "camera", "state": "pending",
              "activeFeatureIds": [], "sourceFeatureId": 7 },
            { "eventVersion": 1, "sequence": 2, "permission": "camera", "state": "pending",
              "activeFeatureIds": [], "sourceFeatureId": 8 },
        ]),
        "{wire}"
    );
    ensure!(
        seen.iter()
            .all(|envelope| envelope.event.name() == "permission:status-changed")
    );
    Ok(())
}

#[test]
fn core_001_concurrent_publishers_are_delivered_in_sequence_order() -> anyhow::Result<()> {
    const THREADS: u16 = 8;
    const EVENTS: u16 = 250;
    let bus = Arc::new(EventBus::default());
    let seen = record(&bus);
    // A second subscriber must see the identical order.
    let also_seen = record(&bus);

    let publishers: Vec<_> = (0..THREADS)
        .map(|thread_index| {
            let bus = Arc::clone(&bus);
            thread::spawn(move || {
                for step in 0..EVENTS {
                    bus.enqueue(event(thread_index * EVENTS + step));
                    bus.flush();
                }
            })
        })
        .collect();
    for publisher in publishers {
        ensure!(publisher.join().is_ok());
    }

    let seen = seen();
    ensure!(seen.len() == usize::from(THREADS * EVENTS));
    // No gap, no duplicate, no reordering: every flush returned only after its event was
    // either delivered or left to the thread that was delivering.
    for (index, envelope) in seen.iter().enumerate() {
        ensure!(envelope.sequence == u64::try_from(index)? + 1);
        ensure!(envelope.event_version == EVENT_VERSION);
    }
    // Each publisher's own events stay in the order it published them.
    for thread_index in 0..THREADS {
        let own: Vec<u16> = seen
            .iter()
            .filter_map(source)
            .filter(|id| id / EVENTS == thread_index)
            .collect();
        ensure!(own.is_sorted() && own.len() == usize::from(EVENTS));
    }
    ensure!(also_seen() == seen);
    Ok(())
}

#[test]
fn core_001_a_subscriber_may_publish_without_deadlock_or_reordering() -> anyhow::Result<()> {
    let bus = Arc::new(EventBus::default());
    let seen = record(&bus);
    let reentrant = Arc::clone(&bus);
    bus.subscribe(move |envelope| {
        // Publishing from inside a delivery: queued behind what is already pending.
        if let Some(id) = source(envelope).filter(|id| *id < 3) {
            reentrant.enqueue(event(id + 10));
            reentrant.flush();
        }
    });

    let publisher = Arc::clone(&bus);
    finishes(move || {
        for id in 0..3 {
            publisher.enqueue(event(id));
        }
        publisher.flush();
    })?;
    let order: Vec<_> = seen().iter().filter_map(source).collect();
    ensure!(order == [0, 1, 2, 10, 11, 12], "{order:?}");
    ensure!(seen().iter().map(|envelope| envelope.sequence).is_sorted());
    Ok(())
}

#[test]
fn core_001_a_late_subscriber_and_an_empty_bus_are_harmless() -> anyhow::Result<()> {
    let bus = EventBus::default();
    bus.flush();
    bus.enqueue(event(1));
    bus.flush();
    let seen = record(&bus);
    bus.enqueue(event(2));
    bus.flush();
    // The sequence is host-wide: the late subscriber sees 2, not a restarted 1.
    let seen = seen();
    ensure!(seen.len() == 1 && seen.first().map(|envelope| envelope.sequence) == Some(2));
    Ok(())
}
