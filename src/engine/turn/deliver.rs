//! The queue entering the transcript: draining what arrived, appending it, and saying what phase the turn is in.

use super::*;

/// Everything waiting, in the order it arrived, for a step boundary.
///
/// Draining by delivery mode used to reorder the conversation: a message typed
/// later could be taken ahead of one typed earlier, so the transcript order was
/// not the order the operator typed. One rule now — arrival order.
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
    // block carries the id it came from. A death in between therefore replays nothing and
    // loses nothing: on reload the delivered ids are already in the transcript and the rest
    // of the queue is still there. Persisting first lost accepted prompts silently.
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

/// The one completion path. Writes transcript blocks, then their wire entries, then one
/// sync — transcript first, wire second — and only then publishes to memory. A wire entry
/// may name a block that is already on disk (an assistant sealed earlier whose entry is
/// produced with its tool results); `new_blocks` are the ones written now.
///
/// On any error the handle is poisoned: nothing further is written through it, no model
/// call is built from it, and the turn that failed evicts it when it cleans up.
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
            // moment its results are on disk.
            for (seq, msg) in wire {
                if msg.is_none() {
                    continue;
                }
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
        inner.phase = Some(phase.to_string());
        emit(&mut inner, "phase", json!({ "phase": phase }));
    }
    app.bus
        .send(json!({ "type": "thread", "data": h.meta_api() }));
}
