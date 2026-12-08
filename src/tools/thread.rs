//! thread

use super::*;

/// Resolve the thread a tool call refers to: this one, or another thread of the same chat.
async fn target_thread(ctx: &ToolCtx, args: &Value) -> Result<Arc<ThreadHandle>, String> {
    let id = arg(args, "thread_id").unwrap_or(&ctx.thread_id).to_string();
    let handle = ctx.app.thread(&id).await.map_err(|e| e.message)?;
    if handle.chat_id != ctx.chat_id {
        return Err("that thread belongs to another chat".into());
    }
    Ok(handle)
}
pub(super) async fn thread_list(ctx: ToolCtx) -> ToolResult {
    let metas = ctx.app.thread_metas(&ctx.chat_id).await;
    if metas.is_empty() {
        return Ok("No threads in this chat yet.".into());
    }
    Ok(metas
        .iter()
        .map(|m| {
            format!(
                "{}\t{}\t{}\t{}",
                m.id,
                m.status,
                m.updated.get(..16).unwrap_or(&m.updated).replace('T', " "),
                if m.title.is_empty() {
                    "(untitled)"
                } else {
                    m.title.as_str()
                }
            )
        })
        .collect::<Vec<_>>()
        .join("\n"))
}
/// Text of a block as searched: message text, reasoning, tool call arguments, tool output.
fn searchable(b: &Block) -> String {
    match b.kind {
        Kind::User | Kind::System => b.text.clone(),
        Kind::Assistant => {
            let mut s = format!("{}\n{}", b.text(), b.thinking());
            for (call, args) in b.tool_calls() {
                s.push_str(&format!("\n{} {}", call.name, args));
            }
            s
        }
        Kind::Tool => b.output.clone(),
    }
}
pub(super) async fn thread_search(ctx: ToolCtx, args: Value) -> ToolResult {
    let query = required(&args, "query")?;
    let re = regex(query)?;
    let handle = target_thread(&ctx, &args).await?;
    let mut hits = 0usize;
    let mut out = String::new();
    for b in &handle.blocks() {
        for (i, line) in searchable(b).lines().enumerate() {
            if re.is_match(line) {
                hits += 1;
                if hits <= 50 {
                    out.push_str(&format!(
                        "#{} {} (line {}): {}\n",
                        b.seq,
                        b.kind.label(),
                        i + 1,
                        snippet(line, &re, 220)
                    ));
                }
            }
        }
    }
    Ok(match hits {
        0 => format!("No matches for /{query}/ in the transcript."),
        n if n > 50 => format!("{out}… {} more matches omitted", n - 50),
        _ => out,
    })
}
pub(super) async fn thread_read(ctx: ToolCtx, args: Value) -> ToolResult {
    let handle = target_thread(&ctx, &args).await?;
    let blocks = handle.blocks();
    let last = blocks.last().map_or(0, |b| b.seq);
    let to = args
        .get("to")
        .and_then(Value::as_u64)
        .unwrap_or(last)
        .min(last);
    let from = args
        .get("from")
        .and_then(Value::as_u64)
        .unwrap_or(to.saturating_sub(19))
        .max(1);
    let mut out = String::new();
    for b in blocks.iter().filter(|b| (from..=to).contains(&b.seq)) {
        let piece = render_block(b, 1_500);
        if out.len() + piece.len() > MAX_READ_CHARS {
            out.push_str(&format!(
                "\n[stopped before block #{}; call again with from={}]",
                b.seq, b.seq
            ));
            return Ok(out);
        }
        out.push_str(&piece);
    }
    Ok(if out.is_empty() {
        format!("No blocks in #{from}–#{to}.")
    } else {
        out
    })
}
/// Compact, line-oriented rendering of one block for the model.
fn render_block(b: &Block, cap: usize) -> String {
    let ts = b.ts.get(..16).unwrap_or(&b.ts).replace('T', " ");
    match b.kind {
        Kind::User => format!("[#{} user {ts}]\n{}\n\n", b.seq, b.text),
        Kind::System => format!("[#{} system {ts}] {}\n", b.seq, b.text),
        Kind::Assistant => {
            let mut out = format!("[#{} assistant {ts}]\n", b.seq);
            let text = b.text();
            if !text.is_empty() {
                out.push_str(&text);
                out.push('\n');
            }
            for (call, args) in b.tool_calls() {
                out.push_str(&format!("  → {}({})\n", call.name, cap_chars(&args, 300)));
            }
            out.push('\n');
            out
        }
        Kind::Tool => {
            let ok = b.attrs.get("ok").and_then(Value::as_bool).unwrap_or(false);
            let ms = b.attrs.get("ms").and_then(Value::as_u64).unwrap_or(0);
            let name = b.call.as_ref().map(|c| c.name.as_str()).unwrap_or("?");
            let status = if ok { "ok" } else { "error" };
            let pointer = format!("r{} · artifact_read(\"r{}\")", b.seq, b.seq);
            format!(
                "[#{} tool {name} {status} {ms}ms] {}\n{}\n\n",
                b.seq,
                pointer,
                cap_chars(&b.output, cap)
            )
        }
    }
}

/// Ask for this thread's oldest turns to be folded into its digest. The fold itself happens in
/// the turn that ran this call, at its next step boundary.
pub(super) async fn compact_context(ctx: ToolCtx) -> ToolResult {
    let h = ctx
        .app
        .thread(&ctx.thread_id)
        .await
        .map_err(|e| e.message)?;
    h.request_compaction();
    Ok(
        "Fold requested: this thread's oldest turns go into its digest at the end of this step.          The newest three turns stay verbatim, and nothing in the transcript is deleted — only          replaced by the digest for future requests."
            .to_string(),
    )
}
