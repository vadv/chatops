//! Folding the oldest turns into a digest once the window runs out of room.

use super::*;

pub fn human_len(bytes: u64) -> String {
    match bytes {
        0..=999 => format!("{bytes} B"),
        1_000..=999_999 => format!("{:.1} kB", bytes as f64 / 1000.0),
        _ => format!("{:.1} MB", bytes as f64 / 1_000_000.0),
    }
}

/// Compute how far to fold: not just what didn't fit, but all old turns except the last few.
/// This frees enough room for dozens of calls instead of re-compacting every 2–3 steps.
fn fold_target(blocks: &[Block], digest_upto: u64) -> u64 {
    // Find user-turn boundaries (block indices, not seq).
    let starts: Vec<usize> = blocks
        .iter()
        .enumerate()
        .filter(|(_, b)| b.kind == Kind::User)
        .map(|(i, _)| i)
        .collect();
    let turns = starts.len();
    // Keep the last 3 turns verbatim; fold everything before that.
    let keep = 3;
    if turns <= keep {
        // Too few turns — fold up to the first block of the last turn.
        return starts.last().map(|&i| blocks[i].seq).unwrap_or(digest_upto);
    }
    // Fold up to the start of the third-to-last turn.
    let fold_idx = starts[turns - keep];
    blocks[fold_idx].seq.saturating_sub(1)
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
    // Expand the fold range: not just what didn't fit, but all old turns.
    let to = fold_target(&blocks, from).max(to);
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
    notice(app, h, "compaction", &folded)
        .await
        .map_err(|e| e.message)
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
