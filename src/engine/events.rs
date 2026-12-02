//! What subscribers hear: per-thread events with a monotonically growing number, and
//! the low-frequency, service-wide bus for chats, threads, prompts, settings and memory.

use serde::Serialize;
use serde_json::Value;
use tokio::sync::broadcast;

/// Something that happened in a thread. `n` grows monotonically per thread, so a
/// subscriber can tell live events from the snapshot it started from.
#[derive(Clone, Debug, Serialize)]
pub struct Event {
    pub n: u64,
    #[serde(rename = "type")]
    pub kind: &'static str,
    #[serde(flatten)]
    pub data: Value,
}

impl Event {
    pub fn new(n: u64, kind: &'static str, data: Value) -> Self {
        Self { n, kind, data }
    }
}

/// Low-frequency, service-wide changes (chats, threads, prompts, settings, memory).
#[derive(Clone)]
pub struct Bus {
    tx: broadcast::Sender<Value>,
}

impl Bus {
    pub fn new(capacity: usize) -> Self {
        Self {
            tx: broadcast::channel(capacity).0,
        }
    }

    pub fn send(&self, event: Value) {
        let _ = self.tx.send(event);
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Value> {
        self.tx.subscribe()
    }
}
