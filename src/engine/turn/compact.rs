//! Folding the oldest turns into a digest once the window runs out of room.

use super::*;

pub fn human_len(bytes: u64) -> String {
    match bytes {
        0..=999 => format!("{bytes} B"),
        1_000..=999_999 => format!("{:.1} kB", bytes as f64 / 1000.0),
        _ => format!("{:.1} MB", bytes as f64 / 1_000_000.0),
    }
}

/// Fold blocks `from..=to` into the thread digest, slice by slice, persisting progress.
pub async fn compact(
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
            // Not the thread's session: a compaction prompt shares nothing with the thread's
            // prefix, and on a server with per-session prefix cache it would evict the
            // thread's warm cache on every fold.
            session: Some(format!("{}-compact", h.id)),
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
    notice(app, h, "compaction", &folded)
        .await
        .map_err(|e| e.message)?;
    // The notice is the last folded block. `digest_w` is the wire seq of the last entry
    // at or before `digest_upto`: `build` sends everything after it. Set only now, after
    // the notice's own entry is written, so the fold covers exactly what was folded.
    {
        let mut inner = h.lock();
        inner.meta.digest_w = inner
            .wire
            .iter()
            .filter(|e| e.seq <= inner.meta.digest_upto)
            .map(|e| e.w)
            .max()
            .unwrap_or(0);
    }
    h.persist(&app.store).await;
    Ok(())
}

/// Fold the oldest turns into the digest on request: the operator's button and the model's
/// `compact_context` tool. The same policy as the automatic fold — the newest `COMPACT_KEEP`
/// turns stay verbatim — the same slices, the same persistence after every slice.
///
/// Whether a busy thread may be folded while its turn runs is the caller's decision, not this
/// function's: a fold writes the wire log too, so a mid-turn caller has to run it at a step
/// boundary rather than between an assistant and its tool results.
pub async fn compact_now(
    app: &Arc<App>,
    h: &Arc<ThreadHandle>,
) -> Result<serde_json::Value, AppError> {
    let provider = match app.resolve(&h.meta().provider).await {
        Resolved::Found { provider } => provider,
        Resolved::Unresolved(note) => {
            return Err(AppError::new(
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                "no_provider",
                note,
            ));
        }
    };
    let before = h.meta().digest_upto;
    let Some(to) = fold_target(&h.blocks(), before, COMPACT_KEEP) else {
        return Err(AppError::conflict(
            "nothing to fold: too few whole turns sit after the digest",
        ));
    };
    let model = app.model(&provider);
    phase(app, h, "compacting");
    compact(app, h, model.as_ref(), &provider, before + 1, to)
        .await
        .map_err(|e| AppError::new(axum::http::StatusCode::BAD_GATEWAY, "compaction_failed", e))?;
    let digest = app
        .store
        .read_digest(&h.chat_id, &h.id)
        .await
        .unwrap_or_default();
    let meta = h.meta();
    Ok(serde_json::json!({
        "folded_upto": meta.digest_upto,
        "digest_w": meta.digest_w,
        "digest_tokens": crate::context::estimate(&digest),
    }))
}

/// Transcript text for the digest: blocks `from..=to`, cut to roughly `cap` bytes.
pub fn slice_text(blocks: &[Block], from: u64, to: u64, cap: usize) -> (String, u64) {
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

pub fn render_for_digest(b: &Block) -> String {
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
