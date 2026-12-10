/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Bounded multi-subscriber event bus for DevTools panels.
//!
//! Each browser window's [`DevToolsPanel`](crate::devtools::DevToolsPanel) subscribes
//! to its own bounded receiver and unsubscribes automatically on drop, fixing
//! multi-window support and preventing unbounded memory growth from noisy pages.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};

use super::lock_or_recover;
use crate::devtools::panel::DevToolsEvent;

/// Maximum buffered events per DevTools window before non-blocking `try_send` drops new events.
const MAX_SUBSCRIBER_QUEUE: usize = 4096;

struct Subscriber {
    id: u64,
    tx: crossbeam_channel::Sender<DevToolsEvent>,
}

static NEXT_SUBSCRIBER_ID: AtomicU64 = AtomicU64::new(1);
static SUBSCRIBERS: LazyLock<Mutex<Vec<Subscriber>>> = LazyLock::new(|| Mutex::new(Vec::new()));

/// Cloneable, non-blocking event broadcaster.
#[derive(Clone, Default)]
pub struct DevToolsSender;

impl DevToolsSender {
    /// Broadcast an event to all active DevTools panel subscribers without blocking.
    ///
    /// Disconnected subscribers are pruned lazily; full queues drop the event
    /// rather than blocking the devtools server thread or growing unboundedly.
    pub fn send(&self, event: DevToolsEvent) {
        broadcast_event(event);
    }
}

/// Get a [`DevToolsSender`] handle for broadcasting events to all DevTools panels.
pub fn sender() -> DevToolsSender {
    DevToolsSender
}

/// Broadcast a [`DevToolsEvent`] to all subscribed DevTools panels.
pub(crate) fn broadcast_event(event: DevToolsEvent) {
    let mut subs = lock_or_recover(&SUBSCRIBERS);
    if subs.is_empty() {
        return;
    }
    // Deliver without cloning when there is only a single window (the common case).
    if subs.len() == 1 {
        if let Err(crossbeam_channel::TrySendError::Disconnected(_)) = subs[0].tx.try_send(event) {
            subs.clear();
        }
        return;
    }
    let mut disconnected = Vec::new();
    let last = subs.len() - 1;
    for (idx, sub) in subs.iter().enumerate() {
        let ev = if idx == last {
            // Move into the last subscriber.
            if let Err(crossbeam_channel::TrySendError::Disconnected(_)) = sub.tx.try_send(event) {
                disconnected.push(sub.id);
            }
            break;
        } else {
            event.clone()
        };
        if let Err(crossbeam_channel::TrySendError::Disconnected(_)) = sub.tx.try_send(ev) {
            disconnected.push(sub.id);
        }
    }
    if !disconnected.is_empty() {
        subs.retain(|s| !disconnected.contains(&s.id));
    }
}

/// Owned subscription for one [`DevToolsPanel`](crate::devtools::DevToolsPanel).
/// Automatically unregisters from the global bus when dropped.
pub(crate) struct EventSubscription {
    id: u64,
    rx: crossbeam_channel::Receiver<DevToolsEvent>,
}

impl EventSubscription {
    pub(crate) fn subscribe() -> Self {
        let id = NEXT_SUBSCRIBER_ID.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = crossbeam_channel::bounded(MAX_SUBSCRIBER_QUEUE);
        lock_or_recover(&SUBSCRIBERS).push(Subscriber { id, tx });
        Self { id, rx }
    }

    pub(crate) fn try_recv(&self) -> Result<DevToolsEvent, crossbeam_channel::TryRecvError> {
        self.rx.try_recv()
    }
}

impl Drop for EventSubscription {
    fn drop(&mut self) {
        let mut subs = lock_or_recover(&SUBSCRIBERS);
        subs.retain(|s| s.id != self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multi_window_subscribers_both_receive_events() {
        let sub1 = EventSubscription::subscribe();
        let sub2 = EventSubscription::subscribe();

        sender().send(DevToolsEvent::TitleChanged {
            pipeline_id: None,
            title: "Hello".into(),
        });

        let ev1 = sub1.try_recv().expect("window 1 should receive event");
        let ev2 = sub2.try_recv().expect("window 2 should receive event");
        assert!(matches!(ev1, DevToolsEvent::TitleChanged { title, .. } if title == "Hello"));
        assert!(matches!(ev2, DevToolsEvent::TitleChanged { title, .. } if title == "Hello"));
    }

    #[test]
    fn dropped_subscription_is_unregistered() {
        let sub = EventSubscription::subscribe();
        let id = sub.id;
        assert!(lock_or_recover(&SUBSCRIBERS).iter().any(|s| s.id == id));
        drop(sub);
        assert!(!lock_or_recover(&SUBSCRIBERS).iter().any(|s| s.id == id));
    }
}
