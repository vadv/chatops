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

/// Why the running turn was asked to stop.
///
/// Carried with the cancellation instead of guessed afterwards. Reading the front
/// of the queue to work out what happened could not tell an interrupt from a Stop
/// pressed a second before it, and the transcript recorded "Stopped by user." for
/// both — a sentence that was, in one of those cases, not true.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StopReason {
    /// The operator pressed Stop.
    User,
    /// A message asked for the floor, so the turn was cut short for it.
    Interrupt,
}

pub(crate) struct Inner {
    pub n: u64,
    pub meta: ThreadMeta,
    pub blocks: Vec<Block>,
    pub queue: VecDeque<Queued>,
    pub cancel: Option<CancellationToken>,
    /// Set when a running turn is cancelled, and read by that turn to say why it ended.
    pub stop_reason: Option<StopReason>,

    /// What the running turn is busy with; `None` when idle.
    pub phase: Option<String>,
    pub(super) tx: broadcast::Sender<Event>,
    /// Immutable tool-artifact projection manifest for this thread.
    pub artifacts: crate::artifacts::Manifest,
    /// The model's view, one entry per renderable block, in wire order. Append-only;
    /// `context::build` only reads it. See `docs/wire-log.md`.
    pub wire: Vec<crate::wire::WireEntry>,
    /// Set when a completion path failed to sync. Every operation on this handle refuses
    /// until it is evicted at the end of the failing turn.
    pub poisoned: bool,
    /// `compact_context` asked for a fold. The turn performs it at its next step boundary —
    /// see `request_compaction` — so a notice never lands between an assistant and its results.
    pub compact_requested: bool,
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

    /// Ask the thread to fold its oldest turns into the digest. Nothing is folded here: the
    /// running turn does it at its next step boundary, where the wire log sits between turns.
    /// A fold the turn never reached (cancelled, failed) is done by the next turn instead.
    pub fn request_compaction(&self) {
        self.lock().compact_requested = true;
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

    /// Ask the running turn to stop, recording why, so the transcript can say so.
    pub(crate) fn request_stop(&self, reason: StopReason) {
        let mut inner = self.lock();
        inner.stop_reason = Some(reason);
        if let Some(cancel) = inner.cancel.as_ref() {
            cancel.cancel();
        }
    }

    /// The reason this turn was cancelled, once, clearing it for the next one.
    pub(crate) fn take_stop_reason(&self) -> Option<StopReason> {
        self.lock().stop_reason.take()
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

    #[cfg(test)]
    pub fn set_pending_for_tests(&self, pending: Option<crate::store::PendingQuestion>) {
        self.lock().meta.waiting_for_user = pending;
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
    let mut v = inner.meta.public_json();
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
