//! Folding the oldest turns into a digest once the window runs out of room.

use super::*;

pub fn human_len(bytes: u64) -> String {
    match bytes {
        0..=999 => format!("{bytes} B"),
        1_000..=999_999 => format!("{:.1} kB", bytes as f64 / 1000.0),
        _ => format!("{:.1} MB", bytes as f64 / 1_000_000.0),
    }
}

/// The `w` of the last wire entry whose block is covered by a digest up to `upto`. Blocks that
/// render to no message have no entry, so this sits below `upto`. `context::build` cuts the
/// window the same way, by `w` and never by `seq`; this is the mirror the pages show.
fn folded_w(wire: &[crate::wire::WireEntry], upto: u64) -> u64 {
    wire.iter()
        .filter(|e| e.seq <= upto)
        .map(|e| e.w)
        .max()
        .unwrap_or(0)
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
        // Both pointers move together, on every slice: a fold that dies halfway (the model is
        // unreachable, the digest comes back empty) must not leave the wire pointer behind, or
        // every later step sends what the digest already covers.
        let mut inner = h.lock();
        inner.meta.digest_upto = pos - 1;
        inner.meta.digest_w = folded_w(&inner.wire, inner.meta.digest_upto);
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
    h.persist(&app.store).await;
    Ok(())
}

/// Fold the oldest turns into the digest because the operator asked. A fold writes a notice and
/// moves the digest pointer, so it runs with the thread's turn gate held: a turn running or
/// starting would put those entries between an assistant and its results.
pub async fn compact_now(
    app: &Arc<App>,
    h: &Arc<ThreadHandle>,
) -> Result<serde_json::Value, AppError> {
    // Held for the fold, and never waited for: a turn owns the gate, so taking it here is what
    // keeps a turn started a moment ago from writing under us. Waiting instead would park the
    // request until that turn ended.
    let Ok(_turn) = h.gate.try_lock() else {
        return Err(AppError::conflict("thread is running; stop it first"));
    };
    // The fold announces `compacting` and must take the announcement back whatever it ends
    // in: a model, digest or write error would otherwise leave the UI folding forever.
    let result = fold_requested(app, h).await;
    phase(app, h, "idle");
    result
}

/// The fold a thread asked for, from inside its own turn or from [`compact_now`]. Keeps the
/// newest `COMPACT_KEEP` turns verbatim, as the automatic fold does.
pub(super) async fn fold_requested(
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
    // The refusal names its numbers: "too few turns" left the operator pressing again.
    let have = whole_turns(&h.blocks(), before);
    let Some(to) = fold_target(&h.blocks(), before, COMPACT_KEEP) else {
        return Err(AppError::conflict(format!(
            "nothing to fold: {have} whole {plural} sit after the digest and the newest \
             {COMPACT_KEEP} stay verbatim — {needed} more {plural2} and this becomes possible",
            plural = if have == 1 { "turn" } else { "turns" },
            needed = COMPACT_KEEP + 1 - have,
            plural2 = if COMPACT_KEEP + 1 - have == 1 {
                "turn"
            } else {
                "turns"
            },
        )));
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
