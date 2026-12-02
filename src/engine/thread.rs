//! A resident thread: its transcript, the queue of undelivered messages and the
//! subscribers watching it. Only the engine touches the internals.

use std::{
    collections::VecDeque,
    sync::{Mutex, MutexGuard},
};

use serde_json::{Value, json};
use tokio::sync::{Mutex as AsyncMutex, broadcast};
use tokio_util::sync::CancellationToken;

use super::Event;
use crate::{
    store::{Queued, Store, ThreadMeta},
    transcript::{Block, Writer},
};

/// Blocks sent in a snapshot to a freshly connected client.
const SNAPSHOT_BLOCKS: usize = 60;

pub(crate) struct Inner {
    pub n: u64,
    pub meta: ThreadMeta,
    pub blocks: Vec<Block>,
    pub queue: VecDeque<Queued>,
    pub cancel: Option<CancellationToken>,
    /// What the running turn is busy with; `None` when idle.
    pub phase: Option<String>,
    pub(super) tx: broadcast::Sender<Event>,
}

/// A resident thread: its transcript, the queue of undelivered messages and the
/// subscribers watching it. Only the engine touches the internals.
pub struct ThreadHandle {
    pub id: String,
    pub chat_id: String,
    pub(super) inner: Mutex<Inner>,
    /// Held for the duration of a turn: one turn at a time per thread.
    pub(super) gate: AsyncMutex<()>,
    pub(super) writer: AsyncMutex<Writer>,
}

impl ThreadHandle {
    pub(super) fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Live events. Subscribe before taking a [`snapshot`](Self::snapshot) to miss nothing.
    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.lock().tx.subscribe()
    }

    /// Everything a freshly connected client needs, plus the event counter it was taken at.
    pub fn snapshot(&self) -> (Value, u64) {
        let inner = self.lock();
        let total = inner.blocks.len();
        let from = total.saturating_sub(SNAPSHOT_BLOCKS);
        let blocks: Vec<Value> = inner.blocks[from..].iter().map(Block::to_api).collect();
        (
            json!({ "meta": meta_api(&inner), "blocks": blocks, "total": total, "has_more": from > 0 }),
            inner.n,
        )
    }

    pub fn blocks(&self) -> Vec<Block> {
        self.lock().blocks.clone()
    }

    pub fn meta(&self) -> ThreadMeta {
        self.lock().meta.clone()
    }

    pub fn meta_api(&self) -> Value {
        meta_api(&self.lock())
    }

    pub fn status(&self) -> String {
        self.lock().meta.status.clone()
    }

    pub fn queue(&self) -> Vec<Queued> {
        self.lock().queue.iter().cloned().collect()
    }

    pub fn cancel_token(&self) -> Option<CancellationToken> {
        self.lock().cancel.clone()
    }

    pub(super) fn next_seq(&self) -> u64 {
        self.lock().blocks.last().map_or(1, |b| b.seq + 1)
    }

    /// Persist status, title and queue. A tiny file, rewritten on every change.
    pub(super) async fn persist(&self, store: &Store) {
        let (meta, queue) = {
            let inner = self.lock();
            (
                inner.meta.clone(),
                inner.queue.iter().cloned().collect::<Vec<_>>(),
            )
        };
        if let Err(e) = store.write_thread_state(&meta, &queue).await {
            tracing::error!(thread = %self.id, error = %e.message, "cannot write thread state");
        }
    }

    pub(super) fn set_status(&self, status: &str) {
        let mut inner = self.lock();
        inner.meta.status = status.to_string();
        emit_status(&mut inner);
    }
}

pub(crate) fn emit(inner: &mut Inner, kind: &'static str, data: Value) {
    inner.n += 1;
    let _ = inner.tx.send(Event::new(inner.n, kind, data));
}

/// The full thread state; clients replace theirs with it.
pub(crate) fn emit_status(inner: &mut Inner) {
    let api = meta_api(inner);
    emit(inner, "status", api);
}

pub(crate) fn meta_api(inner: &Inner) -> Value {
    let mut v = serde_json::to_value(&inner.meta).unwrap_or(Value::Null);
    if let Some(obj) = v.as_object_mut() {
        obj.insert(
            "queue".into(),
            json!(inner.queue.iter().collect::<Vec<_>>()),
        );
        obj.insert("blocks".into(), json!(inner.blocks.len()));
        obj.insert(
            "last_seq".into(),
            json!(inner.blocks.last().map_or(0, |b| b.seq)),
        );
        obj.insert("phase".into(), json!(inner.phase));
    }
    v
}
