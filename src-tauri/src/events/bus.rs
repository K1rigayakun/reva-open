//! The central event bus: one total order, delivery outside every lock.

use std::collections::VecDeque;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::{AppEvent, EVENT_VERSION, Envelope};
use crate::domain::feature::PermissionKind;

type Sink = Arc<dyn Fn(&Envelope) + Send + Sync>;

#[derive(Default)]
struct Queue {
    sequence: u64,
    pending: VecDeque<Envelope>,
    delivering: bool,
    cleanup_pending: usize,
}

/// Orders events and hands them to the subscribers.
///
/// Publishing has two halves so the event order always equals the state order:
/// [`Self::enqueue`] runs inside the lock that guards the state the event describes, and
/// [`Self::flush`] runs after that lock is released. One thread at a time delivers; any other
/// thread that flushes meanwhile leaves its events to that thread. Subscribers are therefore
/// called in sequence order, never concurrently and never under a bus or state lock, so they
/// may publish or call back into the core.
///
/// The queue is unbounded on purpose: only policy transitions publish (human or two-second
/// scale), and dropping one would leave the UI showing a state the core has left.
#[derive(Default)]
pub struct EventBus {
    queue: Mutex<Queue>,
    sinks: Mutex<Vec<Sink>>,
}

impl EventBus {
    /// Blocks delivery until the corresponding cleanup has completed. Runtime lock first.
    pub fn hold_cleanup(&self, count: usize) {
        self.queue().cleanup_pending += count;
    }

    /// Marks cleanup complete; the caller flushes after releasing the runtime lock.
    pub fn complete_cleanup(&self) {
        self.queue().cleanup_pending -= 1;
    }

    /// Keeps `feature_id` listed as active in the queued indicator events of `permissions`.
    ///
    /// For a stop whose cleanup did not confirm (D-071): the events queued when the lease
    /// was stopped say the feature is inactive, which only a confirmed cleanup makes true.
    /// The caller still holds that stop's cleanup hold, so none of them has been delivered.
    /// Runtime lock first.
    pub fn keep_active(&self, feature_id: u16, permissions: &[PermissionKind]) {
        for envelope in &mut self.queue().pending {
            if let AppEvent::PermissionStatusChanged(change) = &mut envelope.event
                && permissions.contains(&change.permission)
                && let Err(at) = change.active_feature_ids.binary_search(&feature_id)
            {
                change.active_feature_ids.insert(at, feature_id);
            }
        }
    }

    fn queue(&self) -> MutexGuard<'_, Queue> {
        // Every critical section leaves the queue whole, so a poisoned lock is still usable.
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Adds a subscriber. It sees events flushed from now on, must not panic, and must
    /// return promptly without blocking the publisher (which can be the expiry watchdog).
    pub fn subscribe(&self, sink: impl Fn(&Envelope) + Send + Sync + 'static) {
        self.sinks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Arc::new(sink));
    }

    /// Stamps and queues an event. Call it while holding the lock of the state it describes.
    pub fn enqueue(&self, event: AppEvent) {
        let mut queue = self.queue();
        queue.sequence = queue.sequence.saturating_add(1);
        let sequence = queue.sequence;
        queue.pending.push_back(Envelope {
            event_version: EVENT_VERSION,
            sequence,
            event,
        });
    }

    /// Delivers everything queued, in order. Call it after releasing every other lock.
    pub fn flush(&self) {
        {
            let mut queue = self.queue();
            if queue.delivering || queue.cleanup_pending != 0 {
                return;
            }
            queue.delivering = true;
        }
        // Shared handles to the subscribers, so none of them runs under the list lock.
        let sinks: Vec<Sink> = self
            .sinks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        loop {
            let next = {
                let mut queue = self.queue();
                let next = if queue.cleanup_pending == 0 {
                    queue.pending.pop_front()
                } else {
                    None
                };
                // Cleared in the same critical section that saw the queue empty, so an event
                // queued after this point is delivered by its own publisher.
                queue.delivering = next.is_some();
                next
            };
            let Some(envelope) = next else { break };
            for sink in &sinks {
                sink(&envelope);
            }
        }
    }
}

impl fmt::Debug for EventBus {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let queue = self.queue();
        formatter
            .debug_struct("EventBus")
            .field("sequence", &queue.sequence)
            .field("pending", &queue.pending.len())
            .finish_non_exhaustive()
    }
}
