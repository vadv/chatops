//! One turn of a thread: a detached task that delivers what is queued, builds the
//! context, streams the model's answer into the transcript, runs the tools it calls and
//! folds the oldest turns into the digest. The file is the truth; the events are a view.

use super::*;
use stream::{Stop, stream_step};

pub(crate) fn kick(app: Arc<App>, h: Arc<ThreadHandle>) {
    tokio::spawn(async move {
        let _permit = h.gate.lock().await;
        if h.status() == CLOSED {
            return;
        }
        loop {
            // Everything waiting starts one turn together. Taking one at a time meant
            // that a thread coming back after a restart with three undelivered messages
            // asked the model three separate questions.
            let items = take_pending(h.as_ref());
            if items.is_empty() {
                break;
            }
            if deliver(&app, &h, items).await.is_err() {
                break;
            }
            match run_turn(&app, &h).await {
                Outcome::Done => {}
                // A message that cut the turn short takes the floor right after the cut
                // it caused. A plain stop leaves the rest waiting, as before.
                Outcome::Stopped(StopReason::Interrupt) => {}
                Outcome::Stopped(StopReason::User) | Outcome::Failed(_) => break,
            }
        }
        app.bus
            .send(json!({ "type": "thread", "data": h.meta_api() }));
    });
}

enum Outcome {
    /// The model gave a final answer; carry on with whatever is queued.
    Done,
    Stopped(StopReason),

    Failed(String),
}

/// Say why the turn ended, and hand the reason back to the loop that decides
/// whether anything runs next.
async fn stop_outcome(h: &ThreadHandle) -> Outcome {
    let reason = h.take_stop_reason().unwrap_or(StopReason::User);
    // A distinct code, not just distinct words: the transcript, the UI and the tests
    // all key off it, and an interrupt that reported "stopped" was indistinguishable
    // from the operator pressing Stop.
    let (code, text) = match reason {
        StopReason::User => ("stopped", "Stopped by user."),
        StopReason::Interrupt => ("cut", "Turn cut short for a new message."),
    };
    notice(h, code, text).await.ok();
    Outcome::Stopped(reason)
}

/// Everything waiting, in the order it arrived, for a step boundary.
///
/// Draining by delivery mode used to reorder the conversation: a message typed
/// later could be taken ahead of one typed earlier, so the transcript order was
/// not the order the operator typed. One rule now — arrival order.
pub(super) fn take_pending(h: &ThreadHandle) -> Vec<Queued> {
    let mut inner = h.lock();
    let items: Vec<Queued> = inner.queue.drain(..).collect();
    if !items.is_empty() {
        emit(&mut inner, "queue", json!({ "queue": [] }));
    }
    items
}

pub(super) async fn deliver(
    app: &App,
    h: &ThreadHandle,
    items: Vec<Queued>,
) -> Result<(), AppError> {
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
pub(super) async fn append_block(h: &ThreadHandle, block: Block) -> Result<(), AppError> {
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

pub(super) async fn notice(h: &ThreadHandle, code: &str, text: &str) -> Result<(), AppError> {
    let block = Block::system(h.next_seq(), ids::now_rfc3339(), code, text);
    append_block(h, block).await
}

/// What the running turn is busy with: an ephemeral event for the thread stream,
/// and part of the thread's state as the rest of the UI sees it.
pub(super) fn phase(app: &App, h: &ThreadHandle, phase: &str) {
    {
        let mut inner = h.lock();
        inner.phase = Some(phase.to_string());
        emit(&mut inner, "phase", json!({ "phase": phase }));
    }
    app.bus
        .send(json!({ "type": "thread", "data": h.meta_api() }));
}

async fn run_turn(app: &Arc<App>, h: &Arc<ThreadHandle>) -> Outcome {
    let cancel = CancellationToken::new();
    {
        let mut inner = h.lock();
        inner.cancel = Some(cancel.clone());
        inner.meta.status = RUNNING.into();
        inner.meta.last_error = None;
        inner.meta.updated = ids::now_rfc3339();
        emit_status(&mut inner);
    }
    h.persist(&app.store).await;
    app.bus
        .send(json!({ "type": "thread", "data": h.meta_api() }));

    let outcome = turn_steps(app, h, &cancel).await;
    // A turn that stopped between steps leaves tool results as they came; mask them now.
    sweep(h, app.masker(&h.chat_id).await);

    {
        let mut inner = h.lock();
        inner.cancel = None;
        if inner.meta.status == RUNNING {
            inner.meta.status = IDLE.into();
        }
        inner.meta.updated = ids::now_rfc3339();
        if let Outcome::Failed(e) = &outcome {
            inner.meta.last_error = Some(e.clone());
        }
        derive_title(&mut inner);
        inner.phase = None;
        emit(&mut inner, "phase", json!({ "phase": "idle" }));
        emit_status(&mut inner);
    }
    h.persist(&app.store).await;
    app.bus
        .send(json!({ "type": "thread", "data": h.meta_api() }));
    outcome
}

async fn turn_steps(app: &Arc<App>, h: &Arc<ThreadHandle>, cancel: &CancellationToken) -> Outcome {
    // The thread decides which server answers it, so the whole turn — endpoint, key, model,
    // context budget, sampling — follows that choice rather than whatever the service defaults
    // to now.
    let provider = match app.resolve(h.meta().provider.as_deref()).await {
        Resolved::Found { provider, note } => {
            if let Some(note) = note {
                notice(h, "provider", &note).await.ok();
            }
            provider
        }
        Resolved::Unresolved(note) => {
            notice(h, "provider", &note).await.ok();
            return Outcome::Failed(note);
        }
    };
    let model = app.model(&provider);
    let mut first = true;
    loop {
        if !first {
            // Step boundary: messages queued meanwhile can now enter the transcript.
            let items = take_pending(h);

            if let Err(e) = deliver(app, h, items).await {
                return Outcome::Failed(e.message);
            }
        }
        first = false;

        let step = stream_step(app, h, model.as_ref(), &provider, cancel).await;
        let step = match step {
            Ok(step) => step,
            Err(e) => {
                notice(
                    h,
                    "error",
                    &format!("Cannot write the transcript: {}", e.message),
                )
                .await
                .ok();
                return Outcome::Failed(e.message);
            }
        };
        if cancel.is_cancelled() {
            return stop_outcome(h).await;
        }
        match step.stop {
            Stop::Failed(message) => return Outcome::Failed(message),
            Stop::Cancelled => return stop_outcome(h).await,
            Stop::Done => {}
        }
        if step.calls.is_empty() {
            return Outcome::Done;
        }
        if let Err(e) = run_tools(app, h, step.calls, cancel).await {
            notice(
                h,
                "error",
                &format!("Cannot write the transcript: {}", e.message),
            )
            .await
            .ok();
            return Outcome::Failed(e.message);
        }
        if cancel.is_cancelled() {
            return stop_outcome(h).await;
        }
    }
}

pub(super) fn sweep(h: &ThreadHandle, masker: Arc<crate::secrets::Masker>) {
    if masker.is_empty() {
        return;
    }
    let mut inner = h.lock();
    for block in &mut inner.blocks {
        if block.kind != crate::transcript::Kind::User {
            *block = masker.block(block);
        }
    }
}

/// Run the tool calls of a step concurrently and append their results in call order.
/// Mask what is in memory, once the model has had it: from here on the transcript, the
/// page and every later call see `‹secret:name›` where a value was.
pub(super) async fn run_tools(
    app: &Arc<App>,
    h: &Arc<ThreadHandle>,
    calls: Vec<ToolCall>,
    cancel: &CancellationToken,
) -> Result<(), AppError> {
    phase(app, h, "tools");
    let now = ids::now_rfc3339();
    let first_seq = h.next_seq();
    let blocks: Vec<Block> = calls
        .iter()
        .enumerate()
        .map(|(i, c)| {
            Block::tool(
                first_seq + i as u64,
                &now,
                Call {
                    id: c.id.clone(),
                    name: c.name.clone(),
                },
            )
        })
        .collect();
    {
        let mut inner = h.lock();
        for b in &blocks {
            emit(&mut inner, "block_start", b.to_api());
        }
        inner.blocks.extend(blocks.iter().cloned());
    }

    // Read before the futures are built: the policy is the one thing that decides
    // whether a call may run at all.
    let policy = policy(app, &h.chat_id).await;
    // Secret values are masked on their way to the page and to the file. In memory the
    // result stays as it came, so that the model sees it once — in its very next call.
    let masker = app.masker(&h.chat_id).await;

    // A tool may report as it goes; what it pushes reaches the page while it runs.
    let mut forwards = Vec::new();
    let mut contexts = Vec::new();
    for (i, _) in calls.iter().enumerate() {
        let (out, mut rx) = tools::LiveOutput::channel();
        let seq = first_seq + i as u64;
        let handle = h.clone();
        let masker = masker.clone();
        forwards.push(tokio::spawn(async move {
            // The live view is not kept anywhere, so each batch goes out as it comes,
            // masked as well as a whole batch can be; what is kept is masked with a
            // hold-back, in the tool's result.
            while let Some(piece) = rx.recv().await {
                // Whatever piled up meanwhile travels with it.
                let mut batch = piece;
                while let Ok(more) = rx.try_recv() {
                    batch.push_str(&more);
                }
                let shown = masker.text(&batch);
                if shown.is_empty() {
                    continue;
                }
                let mut inner = handle.lock();
                emit(
                    &mut inner,
                    "tool_output",
                    json!({ "seq": seq, "delta": shown }),
                );
            }
        }));
        contexts.push(ToolCtx {
            app: app.clone(),
            chat_id: h.chat_id.clone(),
            thread_id: h.id.clone(),
            cancel: cancel.clone(),
            out,
        });
    }
    let futs = contexts.into_iter().zip(&calls).map(|(ctx, c)| {
        let name = c.name.clone();
        let args = transcript::parse_args(&c.args);
        let policy = &policy;
        async move {
            let started = Instant::now();
            let result = app.tools.call(ctx, policy, &name, args).await;
            (result, started.elapsed().as_millis() as u64)
        }
    });
    let all = join_all(futs);
    tokio::pin!(all);
    // Dropping the futures on stop cancels cooperative tools at their next await point.
    // A tool tidying up after a stop — killing the command it had started — gets a moment.
    let results: Vec<Result<(tools::ToolResult, u64), ()>> = tokio::select! {
        results = &mut all => results.into_iter().map(Ok).collect(),
        _ = cancel.cancelled() => {
            match tokio::time::timeout(Duration::from_millis(1_500), &mut all).await {
                Ok(results) => results.into_iter().map(Ok).collect(),
                Err(_) => calls.iter().map(|_| Err(())).collect(),
            }
        }
    };
    for forward in forwards {
        let _ = forward.await;
    }

    let mut w = h.writer.lock().await;
    for (i, result) in results.into_iter().enumerate() {
        let (ok, ms, output) = match result {
            Ok((Ok(output), ms)) => (true, ms, output),
            Ok((Err(message), ms)) => (false, ms, message),
            Err(()) => (false, 0, "cancelled".to_string()),
        };
        let output = cap_output(&output);
        let block = {
            let mut inner = h.lock();
            let idx = inner.blocks.len() - calls.len() + i;
            let api = {
                let b = &mut inner.blocks[idx];
                b.complete = true;
                b.output = output.clone();
                b.attrs.insert("ok".into(), json!(ok));
                b.attrs.insert("ms".into(), json!(ms));
                masker.block(b).to_api()
            };
            emit(&mut inner, "block_end", api);
            inner.blocks[idx].clone()
        };
        w.tool_result(&masker.block(&block));
    }
    w.sync().await?;
    Ok(())
}

pub(super) fn cap_output(output: &str) -> String {
    if output.len() <= tools::MAX_TOOL_OUTPUT {
        return output.to_string();
    }
    let keep = tools::MAX_TOOL_OUTPUT;
    let mut head = keep * 2 / 3;
    while !output.is_char_boundary(head) {
        head -= 1;
    }
    let mut tail_start = output.len() - keep / 3;
    while !output.is_char_boundary(tail_start) {
        tail_start += 1;
    }
    format!(
        "{}\n…[{} chars omitted]…\n{}",
        &output[..head],
        tail_start - head,
        &output[tail_start..]
    )
}

// -------------------------------------------------------------------------------------
// Context

pub(super) async fn build_context(
    app: &App,
    h: &Arc<ThreadHandle>,
    model: &dyn ChatModel,
    provider: &Provider,
) -> Result<context::Built, String> {
    let chat = app
        .store
        .read_chat_meta(&h.chat_id)
        .await
        .map_err(|e| e.message)?;
    for _ in 0..MAX_COMPACT_ROUNDS {
        let system = system_prompt(app, &chat, &h.meta()).await;
        let built = {
            // Build under the lock: the window is a view of the blocks as they are now.
            let inner = h.lock();
            context::build(&context::Ctx {
                system,
                blocks: &inner.blocks,
                digest_upto: inner.meta.digest_upto,
                budget_tokens: provider.prompt_budget(),
                now: ids::now_rfc3339(),
            })
        };
        match built.uncovered {
            Some((from, to)) => {
                phase(app, h, "compacting");
                if let Err(e) = compact(app, h, model, provider, from, to).await {
                    tracing::warn!(thread = %h.id, error = %e, "compaction failed");
                    notice(
                        h,
                        "error",
                        &format!("Could not fold older blocks into the digest: {e}"),
                    )
                    .await
                    .ok();
                    // Carry on without them: better a shorter memory than a dead thread.
                    return Ok(built);
                }
            }
            None => return Ok(built),
        }
    }
    Err("the context window did not converge".into())
}

/// What the next prompt of a thread will hold, piece by piece: the readout under the
/// composer. Nothing is folded here — that is a turn's business.
pub async fn context_report(app: &App, id: &str) -> Result<serde_json::Value, AppError> {
    let h = app.thread(id).await?;
    let chat = app.store.read_chat_meta(&h.chat_id).await?;
    let meta = h.meta();
    // The readout has to describe the server this thread will actually ask, not whichever one
    // The readout has to describe the server this thread will actually ask, not whichever one
    // the service uses elsewhere: the ctx chip is a promise about a specific window. With no
    // server to promise about it says so, rather than reporting a window of zero.
    let provider = match app.resolve(meta.provider.as_deref()).await {
        Resolved::Found { provider, .. } => provider,
        Resolved::Unresolved(note) => {
            return Err(AppError::new(
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                "no_provider",
                note,
            ));
        }
    };
    let system = system_prompt(app, &chat, &meta).await;
    let digest = if meta.digest_upto > 0 {
        app.store
            .read_digest(&chat.id, &meta.id)
            .await
            .unwrap_or_default()
    } else {
        String::new()
    };
    let tools = app.tools.specs_for(&policy(app, &chat.id).await);
    let (built, reported) = {
        // The same view a turn would build, under the same lock.
        let inner = h.lock();
        let built = context::build(&context::Ctx {
            system,
            blocks: &inner.blocks,
            digest_upto: inner.meta.digest_upto,
            budget_tokens: provider.prompt_budget(),
            now: ids::now_rfc3339(),
        });
        // The input count of the newest model call, as the model server reported it.
        let reported = inner.blocks.iter().rev().find_map(|b| {
            b.attrs
                .get("usage")
                .and_then(|u| u.get("input"))
                .and_then(serde_json::Value::as_u64)
        });
        (built, reported)
    };
    let digest_tokens = context::estimate(&digest);
    // Tool definitions travel with every request, outside the builder's count.
    let tools_tokens = context::estimate(&serde_json::to_string(&tools).unwrap_or_default());
    let t = built.tally;
    Ok(json!({
        "window": provider.context_window,
        "budget": provider.prompt_budget(),
        "reply": provider.max_output_tokens,
        // The whole prompt: messages as the builder estimates them, plus the tools.
        "estimated": built.tokens + tools_tokens,
        "from": built.window_from,
        "level": built.level,
        "digest_upto": meta.digest_upto,
        "reported": reported,
        "parts": {
            "instructions": t.system.saturating_sub(digest_tokens),
            "tools": tools_tokens,
            "digest": digest_tokens,
            "user": t.user,
            "assistant": t.assistant,
            "reasoning": t.reasoning,
            "calls": t.calls,
            "results": t.results,
        },
    }))
}

/// What the model of this chat may use. A chat that cannot be read gets read-only.
pub(super) async fn policy(app: &App, chat_id: &str) -> crate::store::ToolPolicy {
    match app.store.read_chat_meta(chat_id).await {
        Ok(chat) => crate::store::ToolPolicy::of(&chat),
        Err(_) => crate::store::ToolPolicy::locked(),
    }
}

pub(super) async fn system_prompt(
    app: &App,
    chat: &crate::store::ChatMeta,
    meta: &ThreadMeta,
) -> String {
    let prompt = app
        .store
        .read_prompt(&chat.prompt)
        .await
        .map(|p| p.body)
        .unwrap_or_else(|_| FALLBACK_PROMPT.to_string());
    let memory = app.store.list_memory(&chat.id).await.unwrap_or_default();
    let digest = if meta.digest_upto > 0 {
        app.store
            .read_digest(&chat.id, &meta.id)
            .await
            .unwrap_or_default()
    } else {
        String::new()
    };
    let policy = crate::store::ToolPolicy::of(chat);
    let mode = if policy.mode == crate::store::MODE_ACT {
        "This chat is in **act** mode: the tools you have been given are yours to use. Look \
         before you change, do one thing at a time, and say plainly what you did."
    } else {
        "This chat is in **plan** mode: you can read, but nothing else. Investigate as far as \
         the facts allow, then put a concrete plan in front of the operator: steps, exact \
         commands, what each step changes and how to undo it. Do not promise actions you \
         cannot take; say that the chat has to be switched to act mode for them."
    };
    let runtime = RUNTIME
        .replace("{mode}", mode)
        .replace("{chat_id}", &chat.id)
        .replace("{chat_title}", &chat.title)
        .replace("{thread_id}", &meta.id)
        .replace(
            "{thread_title}",
            if meta.title.is_empty() {
                "(untitled)"
            } else {
                &meta.title
            },
        );
    let hands = crate::containers::prompt_section(&policy)
        .map(|section| format!("{section}\n\n"))
        .unwrap_or_default();
    // The web and eyes are on for every chat, so every prompt says of them.
    let web = format!("{}\n", crate::web::prompt_section());
    let code = crate::sandbox::prompt_section();
    let injections = crate::jobs::prompt_section();
    let digest_section = if digest.is_empty() {
        "## Thread digest\n\n_(nothing folded yet: the whole thread is in context)_".to_string()
    } else {
        format!(
            "## Thread digest (covers blocks #1–#{})\n\n{digest}",
            meta.digest_upto
        )
    };
    // The library entry is the base; what the operator wrote about this chat is added
    // after it, for the model to read in every thread.
    let about = app
        .store
        .read_chat(&chat.id)
        .await
        .map(|(_, note)| note)
        .unwrap_or_default();
    let about = if !about.is_empty() {
        format!("## About this chat\n\n{about}\n\n")
    } else {
        Default::default()
    };
    format!(
        "{prompt}\n\n{about}{runtime}\n\n## Chat memory index\n\n{}\n\n{hands}{web}{code}{injections}{digest_section}\n",
        memory_index(&memory)
    )
}

fn memory_index(files: &[MemFile]) -> String {
    const MAX_FILES: usize = 200;
    const MAX_CHARS: usize = 6_000;
    if files.is_empty() {
        return "_(empty — no notes yet)_".into();
    }
    let mut out = String::new();
    for (i, f) in files.iter().enumerate().take(MAX_FILES) {
        let line = format!(
            "- `memory/{}` — {} — {}\n",
            f.path,
            human_len(f.size),
            f.title
        );
        if out.len() + line.len() > MAX_CHARS {
            out.push_str(&format!(
                "- … {} more files; use memory_list\n",
                files.len() - i
            ));
            break;
        }
        out.push_str(&line);
    }
    out
}

pub fn human_len(bytes: u64) -> String {
    match bytes {
        0..=999 => format!("{bytes} B"),
        1_000..=999_999 => format!("{:.1} kB", bytes as f64 / 1000.0),
        _ => format!("{:.1} MB", bytes as f64 / 1_000_000.0),
    }
}

/// Fold blocks `from..=to` into the thread digest, slice by slice, persisting progress.
async fn compact(
    app: &App,
    h: &Arc<ThreadHandle>,
    model: &dyn ChatModel,
    provider: &Provider,
    from: u64,
    to: u64,
) -> Result<(), String> {
    let blocks = h.blocks();
    let mut digest = app
        .store
        .read_digest(&h.chat_id, &h.id)
        .await
        .unwrap_or_default();
    let mut pos = from;
    while pos <= to {
        let (slice, next) = slice_text(&blocks, pos, to, COMPACT_SLICE);
        if slice.is_empty() {
            break;
        }
        let req = CompletionRequest {
            model: provider.model.clone(),
            messages: vec![
                Msg::System(COMPACT_PROMPT.into()),
                Msg::User(format!(
                    "## Current digest\n\n{}\n\n## Transcript chunk (blocks {pos}–{})\n\n{slice}",
                    if digest.is_empty() {
                        "_(empty)_"
                    } else {
                        &digest
                    },
                    next - 1
                )),
            ],
            tools: Vec::new(),
            max_tokens: provider.max_output_tokens.min(4_096),
            temperature: 0.2,
            params: provider.extra_body.clone(),
            session: Some(h.id.clone()),
        };
        let stream = model.stream(req).await.map_err(|e| e.message)?;
        let (text, _, _, _) = llm::gather(stream).await.map_err(|e| e.message)?;
        if text.trim().is_empty() {
            return Err("the digest came back empty".into());
        }
        digest = text.trim().to_string();
        app.store
            .write_digest(&h.chat_id, &h.id, &digest)
            .await
            .map_err(|e| e.message)?;
        pos = next;
        h.lock().meta.digest_upto = pos - 1;
    }
    h.persist(&app.store).await;
    // Block seqs start at 1; an empty digest reports its coverage as 0.
    let first = from.max(1);
    let folded = if pos > from {
        format!(
            "Blocks #{first}–#{} folded into the thread digest.",
            pos - 1
        )
    } else {
        "Nothing to fold.".into()
    };
    notice(h, "compaction", &folded)
        .await
        .map_err(|e| e.message)
}

/// Transcript text for the digest: blocks `from..=to`, cut to roughly `cap` bytes.
fn slice_text(blocks: &[Block], from: u64, to: u64, cap: usize) -> (String, u64) {
    let mut out = String::new();
    let mut next = from;
    for b in blocks.iter().filter(|b| (from..=to).contains(&b.seq)) {
        let piece = render_for_digest(b);
        if !out.is_empty() && out.len() + piece.len() > cap {
            break;
        }
        out.push_str(&piece);
        next = b.seq + 1;
    }
    (out, next)
}

fn render_for_digest(b: &Block) -> String {
    let ts = b.ts.get(..16).unwrap_or(&b.ts).replace('T', " ");
    match b.kind {
        Kind::User => format!("[#{} user {ts}]\n{}\n\n", b.seq, b.text),
        Kind::System => format!("[#{} system {ts}] {}\n", b.seq, b.text),
        Kind::Assistant => {
            let mut out = format!("[#{} assistant {ts}]\n", b.seq);
            let thinking = b.thinking();
            if !thinking.is_empty() {
                out.push_str(&format!("(reasoning) {thinking}\n"));
            }
            let text = b.text();
            if !text.is_empty() {
                out.push_str(&text);
                out.push('\n');
            }
            for (call, args) in b.tool_calls() {
                out.push_str(&format!("→ {}({args})\n", call.name));
            }
            out.push('\n');
            out
        }
        Kind::Tool => {
            let ok = b.attrs.get("ok").and_then(Value::as_bool).unwrap_or(false);
            let name = b.call.as_ref().map(|c| c.name.as_str()).unwrap_or("?");
            let mut output: String = b.output.chars().take(1_200).collect();
            if output.len() < b.output.len() {
                output.push('…');
            }
            format!(
                "[#{} tool {name} {}]\n{output}\n\n",
                b.seq,
                if ok { "ok" } else { "error" }
            )
        }
    }
}

/// Name the thread after its first message, unless it already has a title.
fn derive_title(inner: &mut Inner) {
    if !inner.meta.title.is_empty() {
        return;
    }
    let Some(first) = inner.blocks.iter().find(|b| b.kind == Kind::User) else {
        return;
    };
    let line = first
        .text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("New thread");
    inner.meta.title = line.chars().take(60).collect();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::testkit::*;

    /// The wall clock must not sit in the system prompt. That block is the head of the
    /// cached prefix of every request: one changing second there and the model server
    /// re-reads the whole prompt — library text, chat note, memory index, digest — on every
    /// step of every turn, and the operator pays for the entire context each time.
    #[tokio::test]
    async fn the_system_prompt_carries_no_clock() {
        let dir = tempfile::tempdir().unwrap();
        let app = App::for_tests(dir.path()).await;
        let chat = app
            .store
            .create_chat_with("Incidents", "default", crate::store::MODE_PLAN, vec![])
            .await
            .unwrap();
        let h = app.create_thread(&chat.id, None).await.unwrap();

        let prompt = system_prompt(&app, &chat, &h.meta()).await;
        assert!(
            !prompt.contains("Now:"),
            "the clock is back in the cached prefix"
        );
        // The clock used to be an RFC 3339 stamp, so its date is what has to be absent. A bare
        // digit-T-digit search cannot prove that: the chat and thread ids are ULIDs, base32
        // ids that regularly contain a `T` between two digits and would fail this at random.
        let now = time::OffsetDateTime::now_utc();
        let today = format!(
            "{:04}-{:02}-{:02}",
            now.year(),
            now.month() as u32,
            now.day()
        );
        assert!(
            !prompt.contains(&today),
            "today's date ({today}) sits in the cached prefix"
        );
        assert!(
            prompt.contains(&h.id),
            "the thread still says which thread it is"
        );
    }

    #[tokio::test]
    async fn the_chat_note_follows_the_library_prompt_into_the_system_prompt() {
        let dir = tempfile::tempdir().unwrap();
        let app = App::for_tests(dir.path()).await;
        let chat = app
            .store
            .create_chat_with("Incidents", "default", crate::store::MODE_PLAN, vec![])
            .await
            .unwrap();
        let h = app.create_thread(&chat.id, None).await.unwrap();

        // Nothing written about the chat: there is no section for it.
        let plain = system_prompt(&app, &chat, &h.meta()).await;
        assert!(
            plain.contains("You are a helpful, precise assistant"),
            "{plain}"
        );
        assert!(!plain.contains("## About this chat"), "{plain}");

        // The library entry stays the base, in full; the operator's note comes right after it.
        let note = "Night shift only: say so when a check has to wait for the morning.";
        app.store.write_chat(&chat, note).await.unwrap();
        let with = system_prompt(&app, &chat, &h.meta()).await;
        let base = with.find("You are a helpful, precise assistant").unwrap();
        let section = with.find("## About this chat").unwrap();
        let said = with.find(note).unwrap();
        let runtime = with.find("## Chat memory index").unwrap();
        assert!(base < section && section < said && said < runtime, "{with}");
    }

    #[tokio::test]
    async fn turn_runs_detached_and_leaves_a_replayable_transcript() {
        let dir = tempfile::tempdir().unwrap();
        let app = App::for_tests(dir.path()).await;
        let chat = app
            .store
            .create_chat_with("Incidents", "ops", crate::store::MODE_ACT, vec![])
            .await
            .unwrap();
        let h = app.create_thread(&chat.id, None).await.unwrap();
        let mut events = h.subscribe();

        // The caller returns at once; nobody waits for the turn.
        app.post_message(&h, "  Check disk on prod-1  ".into())
            .await
            .unwrap();
        assert!(
            wait_until(Duration::from_secs(30), || answered(&h, 1)).await,
            "turn should finish"
        );

        let blocks = h.blocks();
        let kinds: Vec<&str> = blocks.iter().map(|b| b.kind.label()).collect();
        assert_eq!(
            kinds,
            vec![
                "user",
                "assistant",
                "tool",
                "assistant",
                "tool",
                "assistant"
            ]
        );
        assert_eq!(blocks[0].text, "Check disk on prod-1");
        assert_eq!(blocks[1].tool_calls()[0].0.name, "memory_list");
        assert_eq!(blocks[3].tool_calls()[0].0.name, "memory_write");
        assert!(blocks[5].text().contains("mock provider"));
        assert!(blocks.iter().all(|b| b.complete));
        assert_eq!(
            h.meta().title,
            "Check disk on prod-1",
            "title derives from the first message"
        );

        // The tool had a real side effect in the chat's memory.
        let files = app.store.list_memory(&chat.id).await.unwrap();
        assert_eq!(files.len(), 1);
        assert!(files[0].path.starts_with("notes/mock-"));

        // What is on disk parses back to the same thread.
        let (_, disk) = app.store.read_transcript(&chat.id, &h.id).await.unwrap();
        assert_eq!(disk.len(), 6);
        assert!(
            disk[1].thinking().contains("prod-1"),
            "reasoning is persisted"
        );
        assert!(
            disk[1].parts[0].ms.is_some(),
            "how long the model thought is persisted"
        );
        assert_eq!(
            disk[2].call.as_ref().unwrap().id,
            disk[1].tool_calls()[0].0.id
        );
        assert_eq!(disk[5].stop(), Some("stop"));

        // A subscriber saw the whole thing stream by.
        let mut seen: Vec<&'static str> = Vec::new();
        while let Ok(ev) = events.try_recv() {
            seen.push(ev.kind);
        }
        for kind in [
            "status",
            "phase",
            "block_start",
            "part_start",
            "delta",
            "part_end",
            "block_end",
        ] {
            assert!(seen.contains(&kind), "missing `{kind}` event");
        }
        assert!(seen.iter().filter(|k| **k == "delta").count() > 20);
    }

    #[tokio::test]
    async fn message_posted_during_a_turn_is_delivered_at_the_next_step_boundary() {
        let dir = tempfile::tempdir().unwrap();
        let app = App::for_tests(dir.path()).await;
        let chat = app
            .store
            .create_chat_with("c", "default", crate::store::MODE_ACT, vec![])
            .await
            .unwrap();
        let h = app.create_thread(&chat.id, None).await.unwrap();

        app.post_message(&h, "first question".into()).await.unwrap();
        assert!(
            wait_until(Duration::from_secs(30), || h
                .blocks()
                .iter()
                .any(|b| b.kind == Kind::Assistant && !b.complete))
            .await
        );
        let second = app
            .post_message(&h, "second question".into())
            .await
            .unwrap();
        assert!(second.queued, "a turn is running, so the message waits");
        assert_eq!(h.queue().len(), 1);
        assert!(
            !h.blocks().iter().any(|b| b.text() == "second question"),
            "not in the transcript yet"
        );

        assert!(wait_until(Duration::from_secs(60), || answered(&h, 1)).await);
        let blocks = h.blocks();
        let users: Vec<usize> = blocks
            .iter()
            .enumerate()
            .filter(|(_, b)| b.kind == Kind::User)
            .map(|(i, _)| i)
            .collect();
        assert_eq!(users.len(), 2);
        // It entered mid-turn: after the first tool result, never between a call and its result.
        let first_tool = blocks.iter().position(|b| b.kind == Kind::Tool).unwrap();
        assert!(
            users[1] > first_tool,
            "the queued message is delivered at a step boundary"
        );
        for (i, b) in blocks.iter().enumerate() {
            if b.kind == Kind::Assistant && !b.tool_calls().is_empty() {
                assert_eq!(
                    blocks[i + 1].kind,
                    Kind::Tool,
                    "block {} is followed by {:?}",
                    b.seq,
                    blocks[i + 1].kind
                );
            }
        }
        assert!(
            is_final(blocks.last().unwrap()),
            "the thread ends with a final answer"
        );
        assert!(h.queue().is_empty());
    }

    /// The invariant that was broken when the queue was drained by delivery mode: a
    /// message typed later could be taken ahead of one typed earlier, so the
    /// transcript order was not the order the operator typed. Nothing here mixes
    /// delivery classes any more, which is the point — this fails the moment anyone
    /// reintroduces a rule about *which* queued message goes first.
    #[tokio::test]
    async fn queued_messages_enter_the_transcript_in_the_order_they_were_sent() {
        let dir = tempfile::tempdir().unwrap();
        let app = App::for_tests(dir.path()).await;
        let chat = app
            .store
            .create_chat_with("c", "default", crate::store::MODE_ACT, vec![])
            .await
            .unwrap();
        let h = app.create_thread(&chat.id, None).await.unwrap();

        app.post_message(&h, "first question".into()).await.unwrap();
        assert!(
            wait_until(Duration::from_secs(30), || h
                .blocks()
                .iter()
                .any(|b| b.kind == Kind::Assistant && !b.complete))
            .await
        );
        for text in ["alpha", "bravo", "charlie"] {
            app.post_message(&h, text.into()).await.unwrap();
        }
        assert_eq!(h.queue().len(), 3, "all three wait behind the running turn");

        assert!(
            wait_until(Duration::from_secs(90), || {
                let blocks = h.blocks();
                ["alpha", "bravo", "charlie"].iter().all(|t| {
                    blocks
                        .iter()
                        .any(|b| b.kind == Kind::User && b.text() == *t)
                })
            })
            .await,
            "every queued message eventually enters"
        );
        let blocks = h.blocks();
        let at = |t: &str| {
            blocks
                .iter()
                .position(|b| b.kind == Kind::User && b.text() == t)
                .unwrap_or(usize::MAX)
        };
        let (a, b, c) = (at("alpha"), at("bravo"), at("charlie"));
        assert!(
            a < b && b < c,
            "the transcript keeps the order they were typed in, got {a} {b} {c}"
        );
        assert!(h.queue().is_empty());
    }

    #[tokio::test]
    async fn an_interrupt_message_cuts_the_turn_and_takes_the_floor() {
        let dir = tempfile::tempdir().unwrap();
        let app = App::for_tests(dir.path()).await;
        let chat = app
            .store
            .create_chat_with("c", "default", crate::store::MODE_ACT, vec![])
            .await
            .unwrap();
        let h = app.create_thread(&chat.id, None).await.unwrap();

        app.post_message(&h, "long running please".into())
            .await
            .unwrap();
        assert!(
            wait_until(Duration::from_secs(30), || h
                .blocks()
                .iter()
                .any(|b| b.kind == Kind::Assistant && !b.complete))
            .await
        );
        app.post_message_with(
            &h,
            "take over now".into(),
            Vec::new(),
            crate::store::Delivery::Interrupt,
        )
        .await
        .unwrap();

        // The running turn is stopped, and the interrupting message starts its own turn
        // right after the stop — without waiting for any step or turn boundary.
        assert!(
            wait_until(Duration::from_secs(60), || h
                .blocks()
                .iter()
                .any(|b| b.text() == "take over now"))
            .await
        );
        assert!(
            wait_until(Duration::from_secs(60), || is_final(
                &h.blocks().last().unwrap().clone()
            ))
            .await
        );
        let blocks = h.blocks();
        let cut = blocks
            .iter()
            .position(|b| b.kind == Kind::System && b.attrs["code"].as_str() == Some("cut"))
            .expect("the first turn was cut short");
        assert!(
            !blocks
                .iter()
                .any(|b| b.kind == Kind::System && b.attrs["code"].as_str() == Some("stopped")),
            "an interrupt is not the operator pressing Stop, and must not be recorded as one"
        );
        let takeover = blocks
            .iter()
            .position(|b| b.text() == "take over now")
            .unwrap();
        assert!(
            takeover > cut,
            "the interrupt lands right after the cut it caused"
        );
        assert!(h.queue().is_empty());
    }

    #[tokio::test]
    async fn stop_interrupts_a_running_turn_and_leaves_the_file_consistent() {
        let dir = tempfile::tempdir().unwrap();
        let app = App::for_tests(dir.path()).await;
        let chat = app
            .store
            .create_chat_with("c", "default", crate::store::MODE_ACT, vec![])
            .await
            .unwrap();
        let h = app.create_thread(&chat.id, None).await.unwrap();

        app.post_message(&h, "long running please".into())
            .await
            .unwrap();
        assert!(
            wait_until(Duration::from_secs(30), || h
                .blocks()
                .iter()
                .any(|b| b.kind == Kind::Assistant && !b.complete))
            .await
        );
        app.stop(&h);
        assert!(wait_until(Duration::from_secs(10), || h.lock().meta.status == IDLE).await);

        let blocks = h.blocks();
        let last = blocks.last().unwrap();
        assert_eq!(
            (last.kind, last.attrs["code"].as_str()),
            (Kind::System, Some("stopped"))
        );
        assert_eq!(blocks[1].stop(), Some("stopped"));
        assert!(blocks.iter().all(|b| b.complete));
        let (_, disk) = app.store.read_transcript(&chat.id, &h.id).await.unwrap();
        assert_eq!(disk.len(), blocks.len());
    }

    #[tokio::test]
    async fn restart_seals_a_cut_block_and_resumes_undelivered_work() {
        let dir = tempfile::tempdir().unwrap();
        let chat_id;
        let thread_id;
        let nonce;
        {
            let app = App::for_tests(dir.path()).await;
            let chat = app
                .store
                .create_chat_with("c", "default", crate::store::MODE_ACT, vec![])
                .await
                .unwrap();
            let h = app
                .create_thread(&chat.id, Some("kept title".into()))
                .await
                .unwrap();
            chat_id = chat.id.clone();
            thread_id = h.id.clone();
            // Simulate a crash mid-turn: state says running, the file ends mid-block.
            let path = app.store.thread_file(&chat.id, &h.id);
            let header = std::fs::read_to_string(&path).unwrap();
            nonce = doc_nonce(&header);
            let partial = Block::user(1, "2026-11-30T10:00:00.000Z", "asked before the crash");
            let reply = Block::assistant(2, "2026-11-30T10:00:01.000Z", "mock:chat");
            let mut text = format!(
                "{header}{}{}{}",
                transcript::m_open(&nonce, &partial),
                transcript::m_end(&nonce, None),
                transcript::m_open(&nonce, &reply)
            );
            text.push_str(&transcript::m_part(&nonce, "thinking", None));
            text.push_str("half a thou");
            std::fs::write(&path, text).unwrap();

            let mut meta = h.meta();
            meta.status = RUNNING.into();
            // Three undelivered messages, the worst case for a crash: they must come
            // back as one question to the model, not three.
            let queue = vec![
                Queued {
                    when: crate::store::Delivery::Queue,
                    id: "q1".into(),
                    ts: "2026-11-30T10:00:02.000Z".into(),
                    text: "one before the crash".into(),
                    job: None,
                    attachments: Vec::new(),
                },
                Queued {
                    when: crate::store::Delivery::Queue,
                    id: "q2".into(),
                    ts: "2026-11-30T10:00:03.000Z".into(),
                    text: "two before the crash".into(),
                    job: None,
                    attachments: Vec::new(),
                },
                Queued {
                    when: crate::store::Delivery::Queue,
                    id: "q3".into(),
                    ts: "2026-11-30T10:00:04.000Z".into(),
                    text: "three before the crash".into(),
                    job: None,
                    attachments: Vec::new(),
                },
            ];
            app.store.write_thread_state(&meta, &queue).await.unwrap();
        }

        // A fresh process over the same data directory.
        let app = App::for_tests(dir.path()).await;
        let h = app.thread(&thread_id).await.unwrap();
        let blocks = h.blocks();
        assert_eq!(blocks[1].stop(), Some("interrupted"));
        assert_eq!(blocks[1].thinking(), "half a thou");
        assert!(blocks[1].complete, "the cut block is sealed");
        assert_eq!(
            (blocks[2].kind, blocks[2].attrs["code"].as_str()),
            (Kind::System, Some("interrupted"))
        );
        assert_eq!(h.meta().title, "kept title");

        // All three resume, in the order they were sent, and the model is asked once.
        assert!(
            wait_until(Duration::from_secs(30), || {
                let blocks = h.blocks();
                [
                    "one before the crash",
                    "two before the crash",
                    "three before the crash",
                ]
                .iter()
                .all(|t| blocks.iter().any(|b| b.text() == *t))
                    // And wait for the reply: without this the count below is read
                    // before the model has answered anything.
                    && blocks.iter().any(is_final)
            })
            .await,
            "every undelivered message enters the transcript"
        );
        let blocks = h.blocks();
        let at = |t: &str| {
            blocks
                .iter()
                .position(|b| b.text() == t)
                .unwrap_or(usize::MAX)
        };
        assert!(
            at("one before the crash") < at("two before the crash")
                && at("two before the crash") < at("three before the crash"),
            "they keep the order they were sent in"
        );
        assert_eq!(
            blocks.iter().filter(|b| is_final(b)).count(),
            1,
            "three waiting messages are one turn, not three model calls"
        );
        let (_, disk) = app
            .store
            .read_transcript(&chat_id, &thread_id)
            .await
            .unwrap();
        assert_eq!(disk.len(), h.blocks().len());
        assert!(disk.iter().all(|b| b.complete));
    }

    /// A crash between “the message reached the transcript” and “the drained queue was
    /// rewritten” must not ask the model the same thing twice: in an act chat a replay runs
    /// real commands again. Each block carries the queued id it came from, so recovery can
    /// tell a delivered message from one that never made it.
    #[tokio::test]
    async fn a_message_already_in_the_transcript_is_not_delivered_twice() {
        let dir = tempfile::tempdir().unwrap();
        let thread_id = {
            let app = App::for_tests(dir.path()).await;
            let chat = app
                .store
                .create_chat_with("Ops", "default", crate::store::MODE_PLAN, vec![])
                .await
                .unwrap();
            let h = app.create_thread(&chat.id, None).await.unwrap();
            let path = app.store.thread_file(&chat.id, &h.id);
            let header = std::fs::read_to_string(&path).unwrap();
            let nonce = doc_nonce(&header);

            // q1 is already in the transcript; q2 was never written.
            let mut delivered = Block::user(1, "2026-11-30T10:00:00.000Z", "already asked");
            delivered.attrs.insert("queued_id".into(), json!("q1"));
            let text = format!(
                "{header}{}{}{}",
                transcript::m_open(&nonce, &delivered),
                "already asked\n",
                transcript::m_end(&nonce, None)
            );
            std::fs::write(&path, text).unwrap();

            let mut meta = h.meta();
            meta.status = RUNNING.into();
            let queued = |id: &str, text: &str| Queued {
                when: crate::store::Delivery::Queue,
                id: id.into(),
                ts: "2026-11-30T10:00:01.000Z".into(),
                text: text.into(),
                job: None,
                attachments: Vec::new(),
            };
            app.store
                .write_thread_state(
                    &meta,
                    &[queued("q1", "already asked"), queued("q2", "never written")],
                )
                .await
                .unwrap();
            h.id.clone()
        };

        // A fresh process over the same data directory.
        let app = App::for_tests(dir.path()).await;
        let h = app.thread(&thread_id).await.unwrap();
        assert!(
            wait_until(Duration::from_secs(30), || {
                h.blocks().iter().any(|b| b.text() == "never written")
            })
            .await,
            "the message that never reached the transcript still runs"
        );
        let blocks = h.blocks();
        assert_eq!(
            blocks
                .iter()
                .filter(|b| b.text() == "already asked")
                .count(),
            1,
            "q1 was already in the transcript and must not be asked a second time"
        );
    }

    /// A message is accepted and persisted while the thread is still idle — a turn marks it
    /// running only later. Recovery that looks only at the status walks straight past such a
    /// thread, so the accepted prompt waits there until something else starts the thread.
    #[tokio::test]
    async fn an_idle_thread_holding_queued_work_is_recovered() {
        let dir = tempfile::tempdir().unwrap();
        let thread_id = {
            let app = App::for_tests(dir.path()).await;
            let chat = app
                .store
                .create_chat_with("Ops", "default", crate::store::MODE_PLAN, vec![])
                .await
                .unwrap();
            let h = app.create_thread(&chat.id, None).await.unwrap();
            let mut meta = h.meta();
            meta.status = IDLE.into();
            app.store
                .write_thread_state(
                    &meta,
                    &[Queued {
                        when: crate::store::Delivery::Queue,
                        id: "q1".into(),
                        ts: "2026-11-30T10:00:01.000Z".into(),
                        text: "asked, then the process died".into(),
                        job: None,
                        attachments: Vec::new(),
                    }],
                )
                .await
                .unwrap();
            h.id.clone()
        };

        // A fresh process over the same data directory.
        let app = App::for_tests(dir.path()).await;
        let h = app.thread(&thread_id).await.unwrap();
        assert!(
            wait_until(Duration::from_secs(30), || {
                h.blocks()
                    .iter()
                    .any(|b| b.text() == "asked, then the process died")
            })
            .await,
            "accepted work in an idle thread must still be carried out"
        );
    }

    /// With a secret in the chat, text is held back on its way to the page and the file
    /// and let through at the end of a part. Memory must end up with the text once,
    /// whole, or the model sees its own tool calls mangled on the next step.
    #[tokio::test]
    async fn masking_keeps_the_stream_whole_in_memory() {
        let dir = tempfile::tempdir().unwrap();
        let app = App::for_tests_with_key(dir.path(), Some(dir.path().join("secrets.key"))).await;
        let chat = app
            .store
            .create_chat_with("s", "default", crate::store::MODE_ACT, vec![])
            .await
            .unwrap();
        app.secrets(&chat.id)
            .await
            .unwrap()
            .write("api_token", b"u1nLagHKTwb44fCTLepvjq3pf8X0", None, false)
            .await
            .unwrap();
        app.secrets_changed(&chat.id).await;
        let h = app.create_thread(&chat.id, None).await.unwrap();
        app.post_message(&h, "check the token please".to_string())
            .await
            .unwrap();
        assert!(wait_until(Duration::from_secs(30), || answered(&h, 1)).await);

        let blocks = h.blocks();
        let steps: Vec<&Block> = blocks
            .iter()
            .filter(|b| b.kind == Kind::Assistant)
            .collect();
        assert_eq!(steps.len(), 3, "the mock's three steps");
        for (b, expected) in steps.iter().zip([
            "Let me look at the chat memory first.",
            "Saving a short note to memory.",
            llm::FINAL_ANSWER,
        ]) {
            let text: String = b
                .parts
                .iter()
                .filter(|p| p.kind == PartKind::Text)
                .map(|p| p.text.as_str())
                .collect();
            assert_eq!(text.trim(), expected.trim(), "each text once and whole");
        }
        // Tool calls, too, are streamed as parts: the first asks for the memory list
        // with `{}`, the second writes a note with a path.
        let args: Vec<String> = steps
            .iter()
            .map(|b| {
                b.parts
                    .iter()
                    .find(|p| p.kind == PartKind::Tool)
                    .map(|p| p.text.clone())
                    .unwrap_or_default()
            })
            .collect();
        assert_eq!(args.len(), 3);
        assert_eq!(args[0].trim(), "{}", "once and whole: {:?}", args[0]);
        let note = transcript::parse_args(&args[1]);
        assert!(
            note.get("path")
                .and_then(Value::as_str)
                .is_some_and(|p| p.starts_with("notes/mock-")),
            "once and whole: {:?}",
            args[1]
        );
        // And what the file keeps is the same text.
        let (_, disk) = app.store.read_transcript(&chat.id, &h.id).await.unwrap();
        let final_disk = disk
            .iter()
            .rfind(|b| b.kind == Kind::Assistant)
            .map(|b| b.text())
            .unwrap_or_default();
        assert_eq!(final_disk.trim(), llm::FINAL_ANSWER.trim());
    }

    #[tokio::test]
    async fn long_threads_fold_old_turns_into_a_digest() {
        let dir = tempfile::tempdir().unwrap();
        let app = App::for_tests(dir.path()).await;
        let mut providers = app.providers().await;
        let mock = providers
            .providers
            .iter_mut()
            .find(|p| p.mock)
            .expect("a test starts with the mock provider");
        mock.context_window = 1_536; // prompt budget ~960 tokens: a couple of turns at most
        mock.max_output_tokens = 64;
        app.save_providers(providers).await.unwrap();
        let chat = app
            .store
            .create_chat_with("c", "default", crate::store::MODE_ACT, vec![])
            .await
            .unwrap();
        let h = app.create_thread(&chat.id, None).await.unwrap();

        for i in 1..=4 {
            app.post_message(&h, format!("question number {i}"))
                .await
                .unwrap();
            assert!(
                wait_until(Duration::from_secs(60), || answered(&h, i)).await,
                "turn {i} should finish"
            );
        }

        let meta = h.meta();
        assert!(meta.digest_upto > 0, "something was folded; got {meta:?}");
        let digest = app
            .store
            .read_digest(&chat.id, &h.id)
            .await
            .unwrap_or_default();
        assert!(!digest.trim().is_empty());
        assert!(
            h.blocks()
                .iter()
                .any(|b| b.kind == Kind::System && b.attrs["code"] == "compaction")
        );
        // The archive itself is untouched: every turn is still fully there.
        assert_eq!(
            h.blocks().iter().filter(|b| b.kind == Kind::User).count(),
            4
        );
        assert_eq!(
            h.blocks().iter().filter(|b| b.kind == Kind::Tool).count(),
            8
        );
    }

    #[tokio::test]
    async fn plan_mode_leaves_the_model_read_only() {
        let dir = tempfile::tempdir().unwrap();
        let app = App::for_tests(dir.path()).await;
        let chat = app.store.create_chat("c", "default").await.unwrap();
        assert_eq!(chat.mode, crate::store::MODE_PLAN);
        let h = app.create_thread(&chat.id, None).await.unwrap();

        app.post_message(&h, "plan something".into()).await.unwrap();
        assert!(wait_until(Duration::from_secs(30), || answered(&h, 1)).await);

        // Only read-only tools were offered, so the mock never got to its write step.
        let blocks = h.blocks();
        let called: Vec<String> = blocks
            .iter()
            .filter(|b| b.kind == Kind::Assistant)
            .flat_map(|b| b.tool_calls())
            .map(|(call, _)| call.name)
            .collect();
        assert_eq!(called, vec!["memory_list".to_string()]);
        assert!(
            app.store.list_memory(&chat.id).await.unwrap().is_empty(),
            "plan mode wrote nothing"
        );

        // Switching the chat is all it takes: the next turn may write.
        let mut meta = chat.clone();
        meta.mode = crate::store::MODE_ACT.into();
        app.store.write_chat(&meta, "").await.unwrap();
        let h = app.thread(&h.id).await.unwrap();
        app.post_message(&h, "now do it".into()).await.unwrap();
        assert!(wait_until(Duration::from_secs(30), || answered(&h, 2)).await);
        assert_eq!(app.store.list_memory(&chat.id).await.unwrap().len(), 1);
    }
}
