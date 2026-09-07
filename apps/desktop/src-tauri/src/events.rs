//! Backend-to-frontend event delivery abstraction.
//!
//! The desktop facade and the UI event pump emit progress and projection events. In the Tauri
//! shell those go to the webview through `AppHandle::emit`; in headless/automation mode they are
//! broadcast to RPC subscribers instead. Both are [`EventSink`] implementations, so the facade
//! never depends on Tauri directly.

use std::sync::{Arc, Mutex, mpsc};

use serde::Serialize;

const SUBSCRIBER_QUEUE_CAPACITY: usize = 256;

/// Destination for named JSON events (`float://event`, `float://import-progress`, ...).
pub trait EventSink: Clone + Send + Sync + 'static {
    /// Delivers one already-serialized event payload. Delivery failures are best-effort.
    fn emit_json(&self, name: &str, payload: serde_json::Value);

    /// Serializes `payload` and delivers it under `name`.
    fn emit_event<T: Serialize>(&self, name: &str, payload: T) {
        if let Ok(value) = serde_json::to_value(payload) {
            self.emit_json(name, value);
        }
    }
}

impl<R: tauri::Runtime> EventSink for tauri::AppHandle<R> {
    fn emit_json(&self, name: &str, payload: serde_json::Value) {
        let _ = tauri::Emitter::emit(self, name, payload);
    }
}

/// Object-safe view of an [`EventSink`] so shells can hand each other opaque sinks.
pub trait DynEventSink: Send + Sync {
    /// Delivers one serialized event.
    fn emit_json_dyn(&self, name: &str, payload: serde_json::Value);
}

impl<S: EventSink> DynEventSink for S {
    fn emit_json_dyn(&self, name: &str, payload: serde_json::Value) {
        self.emit_json(name, payload);
    }
}

/// Delivers every event to a primary sink and, when present, a secondary opaque sink.
///
/// This is how GUI-initiated import/export progress reaches automation subscribers and how
/// RPC-initiated progress reaches the webview when both shells run in one process.
#[derive(Clone)]
pub struct FanOutSink<S: EventSink> {
    primary: S,
    secondary: Option<Arc<dyn DynEventSink>>,
}

impl<S: EventSink> FanOutSink<S> {
    /// Wraps `primary`, mirroring to `secondary` when given.
    pub fn new(primary: S, secondary: Option<Arc<dyn DynEventSink>>) -> Self {
        Self { primary, secondary }
    }
}

impl<S: EventSink> EventSink for FanOutSink<S> {
    fn emit_json(&self, name: &str, payload: serde_json::Value) {
        if let Some(secondary) = &self.secondary {
            secondary.emit_json_dyn(name, payload.clone());
        }
        self.primary.emit_json(name, payload);
    }
}

/// One delivered event as seen by a broadcast subscriber.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct BroadcastEvent {
    /// Event name, e.g. `float://event`.
    pub event: String,
    /// Event payload.
    pub payload: serde_json::Value,
}

/// Fan-out sink for headless/automation mode: every subscriber receives every event.
///
/// Subscribers whose receiver has been dropped are pruned on the next emit.
#[derive(Clone, Default)]
pub struct EventBroadcaster {
    subscribers: Arc<Mutex<Vec<mpsc::SyncSender<BroadcastEvent>>>>,
}

impl EventBroadcaster {
    /// Registers a new subscriber and returns its receiver.
    pub fn subscribe(&self) -> mpsc::Receiver<BroadcastEvent> {
        let (sender, receiver) = mpsc::sync_channel(SUBSCRIBER_QUEUE_CAPACITY);
        if let Ok(mut subscribers) = self.subscribers.lock() {
            subscribers.push(sender);
        }
        receiver
    }

    /// Number of live subscribers (for diagnostics and tests).
    pub fn subscriber_count(&self) -> usize {
        self.subscribers.lock().map(|s| s.len()).unwrap_or(0)
    }
}

impl EventSink for EventBroadcaster {
    fn emit_json(&self, name: &str, payload: serde_json::Value) {
        let Ok(mut subscribers) = self.subscribers.lock() else {
            return;
        };
        subscribers.retain(|subscriber| {
            match subscriber.try_send(BroadcastEvent {
                event: name.to_owned(),
                payload: payload.clone(),
            }) {
                Ok(()) => true,
                // A slow subscriber is disconnected at the bounded queue limit.
                // Socket/SSE clients treat disconnect as event loss and reconnect by
                // querying a fresh project projection before subscribing again.
                Err(mpsc::TrySendError::Full(_)) | Err(mpsc::TrySendError::Disconnected(_)) => {
                    false
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fan_out_delivers_to_both_sinks() {
        let a = EventBroadcaster::default();
        let b = EventBroadcaster::default();
        let ra = a.subscribe();
        let rb = b.subscribe();
        let sink = FanOutSink::new(a, Some(Arc::new(b) as Arc<dyn DynEventSink>));
        sink.emit_event(
            "float://import-progress",
            serde_json::json!({"stage": "done"}),
        );
        assert_eq!(ra.recv().unwrap().payload["stage"], "done");
        assert_eq!(rb.recv().unwrap().payload["stage"], "done");
        let lone = FanOutSink::new(EventBroadcaster::default(), None);
        lone.emit_json("float://event", serde_json::Value::Null);
    }

    #[test]
    fn broadcaster_fans_out_and_prunes_dropped_subscribers() {
        let broadcaster = EventBroadcaster::default();
        let a = broadcaster.subscribe();
        let b = broadcaster.subscribe();
        broadcaster.emit_event("float://event", serde_json::json!({"type": "revision"}));
        assert_eq!(a.recv().unwrap().event, "float://event");
        assert_eq!(b.recv().unwrap().payload["type"], "revision");
        drop(a);
        broadcaster.emit_json("float://event", serde_json::Value::Null);
        assert_eq!(broadcaster.subscriber_count(), 1);
        assert_eq!(b.recv().unwrap().payload, serde_json::Value::Null);
    }

    #[test]
    fn slow_subscriber_is_disconnected_at_bounded_capacity() {
        let broadcaster = EventBroadcaster::default();
        let receiver = broadcaster.subscribe();
        for sequence in 0..=SUBSCRIBER_QUEUE_CAPACITY {
            broadcaster.emit_event("float://event", serde_json::json!({"sequence": sequence}));
        }
        assert_eq!(broadcaster.subscriber_count(), 0);
        assert_eq!(receiver.into_iter().count(), SUBSCRIBER_QUEUE_CAPACITY);
    }
}
