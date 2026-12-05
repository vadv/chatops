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
        append_block(h, block).await?;
    }
    h.persist(&app.store).await;
    Ok(())
}

/// Append a finished user or system block: file first, then memory and events.
pub async fn append_block(h: &ThreadHandle, block: Block) -> Result<(), AppError> {
    {
        let mut w = h.writer.lock().await;
        w.simple(&block);
        w.sync().await?;
    }
    let mut inner = h.lock();
    inner.blocks.push(block.clone());
    inner.meta.updated = block.ts.clone();
    emit(&mut inner, "block_start", block.to_api());
    Ok(())
}

pub async fn notice(h: &ThreadHandle, code: &str, text: &str) -> Result<(), AppError> {
    let block = Block::system(h.next_seq(), ids::now_rfc3339(), code, text);
    append_block(h, block).await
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
