//! The queue entering the transcript: draining what arrived, appending it, and saying what phase the turn is in.

use super::*;

/// Everything waiting, in the order it arrived, for a step boundary.
///
/// One rule — arrival order. Draining by delivery mode used to reorder the conversation.
pub fn take_pending(h: &ThreadHandle) -> Vec<Queued> {
    let mut inner = h.lock();
    let items: Vec<Queued> = inner.queue.drain(..).collect();
    if !items.is_empty() {
        emit(&mut inner, "queue", json!({ "queue": [] }));
    }
    items
}

pub async fn deliver(app: &App, h: &ThreadHandle, items: Vec<Queued>) -> Result<(), AppError> {
    // The drained queue is written only after the messages reached the transcript, and every
    // so a death in between replays nothing and loses nothing: on reload the delivered ids are
    // in the transcript and the rest of the queue is still there. Persisting first lost prompts.
    for q in items {
        let mut block = Block::user(h.next_seq(), q.ts, q.text);
        block.attrs.insert("queued_id".into(), json!(q.id));
        if let Some(job) = &q.job {
            block.attrs.insert("job".into(), json!(job.id));
            block.attrs.insert("job_name".into(), json!(job.name));
            if job.kind != jobs::KIND_MESSAGE {
                block.attrs.insert("job_kind".into(), json!(job.kind));
            }
        }
        if !q.attachments.is_empty() {
            block
                .attrs
                .insert("attachments".into(), json!(q.attachments));
        }
        append_block(app, h, block).await?;
    }
    h.persist(&app.store).await;
    Ok(())
}

/// The one completion path. Writes transcript blocks, then their wire entries — that order — then
/// one sync, then publishes to memory. `new_blocks` are the blocks written now; a wire entry may
/// still name one already on disk.
///
/// On any error the handle is poisoned: nothing more is written through it and no model call is
/// built from it.
pub async fn commit(
    h: &ThreadHandle,
    new_blocks: &[Block],
    wire: &[(u64, Option<Msg>)],
) -> Result<(), AppError> {
    {
        let inner = h.lock();
        if inner.poisoned {
            return Err(AppError::internal(
                "thread handle is poisoned; it reloads after this turn",
            ));
        }
    }
    let mut w = h.writer.lock().await;
    let mut written = Vec::with_capacity(wire.len());
    let result: Result<(), AppError> = async {
        for b in new_blocks {
            if b.kind == Kind::Tool {
                w.tool_result(b);
            } else {
                w.simple(b);
            }
        }
        for (seq, msg) in wire {
            if let Some(m) = msg {
                let wn = w
                    .wire(*seq, m)
                    .map_err(|e| AppError::internal(e.to_string()))?;
                written.push(crate::wire::WireEntry {
                    w: wn,
                    seq: *seq,
                    msg: m.clone(),
                });
            }
        }
        w.sync()
            .await
            .map_err(|e| AppError::internal(e.to_string()))
    }
    .await;
    match result {
        Ok(()) => {
            let mut inner = h.lock();
            for b in new_blocks {
                // A block the caller already published (`run_tools` shows tool blocks as
                // open before they run) is completed in place; anything else is appended.
                if let Some(existing) = inner.blocks.iter_mut().find(|e| e.seq == b.seq) {
                    *existing = b.clone();
                    emit(&mut inner, "block_end", b.to_api());
                } else {
                    inner.blocks.push(b.clone());
                    inner.meta.updated = b.ts.clone();
                    emit(&mut inner, "block_start", b.to_api());
                }
            }
            // A wire entry for a block that was sealed earlier (an assistant whose entry
            // waits for its tool results) closes that block now: its `block_end` is the
            // moment its results are on disk. A sealed block whose entry is `None` — a
            // stopped or failed reply that produced nothing — closes here too: the wire
            // gap is legal, but a step left open on screen is not.
            for (seq, _) in wire {
                if !new_blocks.iter().any(|b| b.seq == *seq)
                    && let Some(api) = inner
                        .blocks
                        .iter()
                        .find(|e| e.seq == *seq && e.complete)
                        .map(Block::to_api)
                {
                    emit(&mut inner, "block_end", api);
                }
            }
            inner.wire.extend(written);
            Ok(())
        }
        Err(e) => {
            h.lock().poisoned = true;
            Err(e)
        }
    }
}

/// Append a finished user or system block: file first, then memory and events.
pub async fn append_block(app: &App, h: &ThreadHandle, block: Block) -> Result<(), AppError> {
    let masker = app.masker(&h.chat_id).await;
    let seq = block.seq;
    let msg = crate::wire::user(&block, &masker);
    commit(h, &[block], &[(seq, Some(msg))]).await
}

pub async fn notice(app: &App, h: &ThreadHandle, code: &str, text: &str) -> Result<(), AppError> {
    let block = Block::system(h.next_seq(), ids::now_rfc3339(), code, text);
    append_block(app, h, block).await
}

/// What the running turn is busy with: an ephemeral event for the thread stream,
/// and part of the thread's state as the rest of the UI sees it.
pub fn phase(app: &App, h: &ThreadHandle, phase: &str) {
    {
        let mut inner = h.lock();
        // `idle` is the absence of a phase, not a phase of its own: the field is emptied so no
        // reader has to decide whether `Some("idle")` means busy or free.
        inner.phase = (phase != "idle").then(|| phase.to_string());
        emit(&mut inner, "phase", json!({ "phase": phase }));
    }
    app.bus
        .send(json!({ "type": "thread", "data": h.meta_api() }));
}
