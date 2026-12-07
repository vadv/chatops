//! memory

use super::*;

pub(super) async fn memory_list(ctx: ToolCtx, args: Value) -> ToolResult {
    let sub = arg(&args, "path").unwrap_or("").trim_end_matches('/');
    let files = ctx
        .app
        .store
        .list_memory(&ctx.chat_id)
        .await
        .map_err(|e| e.message)?;
    let lines: Vec<String> = files
        .iter()
        .filter(|f| sub.is_empty() || f.path.starts_with(&format!("{sub}/")))
        .map(|f| format!("{}\t{} B\t{}", f.path, f.size, f.title))
        .collect();
    if lines.is_empty() {
        return Ok(if sub.is_empty() {
            "Memory is empty. Use memory_write to create the first note.".into()
        } else {
            format!("No files under `{sub}/`.")
        });
    }
    let count = lines.len();
    Ok(format!("{}\n\n{count} files.", lines.join("\n")))
}
pub(super) async fn memory_read(ctx: ToolCtx, args: Value) -> ToolResult {
    let path = required(&args, "path")?;
    let content = ctx
        .app
        .store
        .read_memory(&ctx.chat_id, path)
        .await
        .map_err(|e| e.message)?;
    let lines: Vec<&str> = content.lines().collect();
    let offset = args
        .get("offset")
        .and_then(Value::as_u64)
        .unwrap_or(1)
        .max(1) as usize;
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(400)
        .clamp(1, 2_000) as usize;
    let start = (offset - 1).min(lines.len());
    let mut end = (start + limit).min(lines.len());
    let mut body: String = lines[start..end].iter().map(|l| format!("{l}\n")).collect();
    while body.len() > MAX_READ_CHARS && end > start + 1 {
        end -= 1;
        body = lines[start..end].iter().map(|l| format!("{l}\n")).collect();
    }
    let mut footer = format!(
        "[lines {}–{} of {}; {} bytes total]",
        start + 1,
        end,
        lines.len(),
        content.len()
    );
    if end < lines.len() {
        footer.push_str(&format!(" — continue with offset {}", end + 1));
    }
    Ok(format!("{body}\n{footer}"))
}
pub(super) async fn memory_write(ctx: ToolCtx, args: Value) -> ToolResult {
    let path = required(&args, "path")?;
    let content = raw_required(&args, "content")?;
    ctx.app
        .store
        .write_memory(&ctx.chat_id, path, content)
        .await
        .map_err(|e| e.message)?;
    ctx.app.memory_changed(&ctx.chat_id);
    Ok(format!("Wrote {} bytes to `{path}`.", content.len()))
}
pub(super) async fn memory_delete(ctx: ToolCtx, args: Value) -> ToolResult {
    let path = required(&args, "path")?;
    ctx.app
        .store
        .delete_memory(&ctx.chat_id, path)
        .await
        .map_err(|e| e.message)?;
    ctx.app.memory_changed(&ctx.chat_id);
    Ok(format!("Deleted `{path}`."))
}
