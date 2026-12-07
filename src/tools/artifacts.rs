//! Artifact retrieval tools: read and grep the immutable tool-call / tool-result files.

use super::*;
use crate::artifacts::{self, Manifest};

/// Parse `r124`, `c124`, or a canonical artifact path into (kind, seq, thread_hint).
enum Ref {
    Result { seq: u64, thread: Option<String> },
    Call { seq: u64, thread: Option<String> },
}

fn parse_ref(s: &str) -> Option<Ref> {
    let s = s.trim();
    // r124 / c124
    if let Some(rest) = s.strip_prefix('r') {
        if let Ok(seq) = rest.parse::<u64>() {
            return Some(Ref::Result { seq, thread: None });
        }
    }
    if let Some(rest) = s.strip_prefix('c') {
        if let Ok(seq) = rest.parse::<u64>() {
            return Some(Ref::Call { seq, thread: None });
        }
    }
    // Path forms: .../<thread>/results/00000124.log or .../<thread>/calls/00000124.json
    let path = s.strip_prefix("/chat/artifacts/").unwrap_or(s);
    let parts: Vec<&str> = path.split('/').collect();
    // Expect: <thread>/<kind>/<file>
    if parts.len() >= 3 {
        let thread = parts[0].to_string();
        let kind = parts[1];
        let file = parts[2];
        let seq_str = file.split('.').next().unwrap_or("");
        if let Ok(seq) = seq_str.parse::<u64>() {
            return match kind {
                "results" => Some(Ref::Result {
                    seq,
                    thread: Some(thread),
                }),
                "calls" => Some(Ref::Call {
                    seq,
                    thread: Some(thread),
                }),
                _ => None,
            };
        }
    }
    None
}

pub(super) fn register(r: &mut Registry) {
    let mut spec = ToolSpec::new(
        "artifact_read",
        "thread",
        true,
        "Read lines of a tool artifact by ID (`r124` for a result, `c124` for call \
         arguments) or canonical path. Returns up to 200 lines; use `offset` for more. \
         Always available, even in plan mode.",
        obj(
            &[
                (
                    "artifact",
                    "string",
                    "Artifact ID (r124, c124) or canonical path.",
                ),
                ("offset", "integer", "First line to show, from 1."),
                ("limit", "integer", "How many lines (up to 200)."),
                ("thread_id", "string", "Another thread of this chat."),
            ],
            &["artifact"],
        ),
    )
    .always();
    spec.timeout = Some(Duration::from_secs(30));
    r.register(spec, |ctx: ToolCtx, args: Value| async move {
        artifact_read(ctx, args).await
    });

    let mut spec = ToolSpec::new(
        "artifact_grep",
        "thread",
        true,
        "Regex search over tool artifacts of this thread. Returns matching lines with \
         artifact IDs and paths. Always available, even in plan mode.",
        obj(
            &[
                ("query", "string", "Regular expression."),
                ("tool", "string", "Limit to one tool name."),
                ("thread_id", "string", "Another thread of this chat."),
            ],
            &["query"],
        ),
    )
    .always();
    spec.timeout = Some(Duration::from_secs(30));
    r.register(spec, |ctx: ToolCtx, args: Value| async move {
        artifact_grep(ctx, args).await
    });
}

fn resolve_path(
    ctx: &ToolCtx,
    r: &Ref,
    thread_hint: &Option<String>,
    explicit_thread: Option<&str>,
) -> Result<(std::path::PathBuf, String, &'static str), String> {
    let thread_id = explicit_thread
        .map(str::to_string)
        .or_else(|| thread_hint.clone())
        .unwrap_or_else(|| ctx.thread_id.clone());
    // Cross-thread access requires explicit thread_id within the same chat.
    if thread_id != ctx.thread_id && explicit_thread.is_none() {
        return Err(format!(
            "`{}` is not in this thread; specify `thread_id` or a canonical path",
            match r {
                Ref::Result { seq, .. } => format!("r{seq}"),
                Ref::Call { seq, .. } => format!("c{seq}"),
            }
        ));
    }
    let root = ctx.app.store.chat_dir(&ctx.chat_id).join("artifacts");
    let (kind_dir, ext, label) = match r {
        Ref::Result { .. } => ("results", "log", "r"),
        Ref::Call { .. } => ("calls", "json", "c"),
    };
    let seq = match r {
        Ref::Result { seq, .. } | Ref::Call { seq, .. } => *seq,
    };
    let path = root
        .join(&thread_id)
        .join(kind_dir)
        .join(format!("{seq:08}.{ext}"));
    if !path.exists() {
        return Err(format!("unknown artifact `{label}{seq}`"));
    }
    Ok((path, thread_id, label))
}

async fn artifact_read(ctx: ToolCtx, args: Value) -> ToolResult {
    let raw = required(&args, "artifact")?;
    let r = parse_ref(raw).ok_or_else(|| format!("cannot parse artifact reference `{raw}`"))?;
    let explicit_thread = arg(&args, "thread_id");
    let (path, thread_id, label) = resolve_path(&ctx, &r, &None, explicit_thread)?;
    let seq = match &r {
        Ref::Result { seq, .. } | Ref::Call { seq, .. } => *seq,
    };

    let offset = args
        .get("offset")
        .and_then(Value::as_u64)
        .unwrap_or(1)
        .max(1) as usize;
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(200)
        .clamp(1, 200) as usize;

    let bytes = tokio::fs::read(&path)
        .await
        .map_err(|e| format!("{label}{seq}: {e}"))?;
    let view = crate::workspace::page(&bytes, &path.display().to_string(), offset, limit)
        .map_err(|e| format!("{label}{seq}: {e}"))?;

    if view.binary {
        return Ok(format!(
            "`{label}{seq}` is a binary artifact. Use container tools to examine it.\n{}",
            artifacts::result_path(&thread_id, seq)
        ));
    }

    let mut out = format!(
        "{label}{seq} · lines {}–{} of {}\n{}\n\n{}\n",
        view.from,
        view.to,
        view.total_lines,
        artifacts::result_path(&thread_id, seq),
        view.text,
    );
    if view.to < view.total_lines {
        out.push_str(&format!("(next: offset={})\n", view.to + 1));
    }
    // Cap output to 16 KB inline budget.
    if out.len() > artifacts::RETRIEVAL_INLINE_LIMIT {
        out.truncate(artifacts::RETRIEVAL_INLINE_LIMIT);
        out.push_str("\n…[truncated; use offset for more]…");
    }
    Ok(out)
}

async fn artifact_grep(ctx: ToolCtx, args: Value) -> ToolResult {
    let query = required(&args, "query")?;
    let explicit_thread = arg(&args, "thread_id");
    let thread_id = explicit_thread
        .map(str::to_string)
        .unwrap_or_else(|| ctx.thread_id.clone());

    let root = ctx.app.store.chat_dir(&ctx.chat_id).join("artifacts");
    let under = format!("{thread_id}/");

    let lines = crate::search::grep(&root, query, Some(&under), 50)?;

    if lines.is_empty() {
        return Ok(format!(
            "No matches for /{query}/ in artifacts of thread {thread_id}."
        ));
    }

    // Filter by tool name if requested.
    let tool_filter = arg(&args, "tool");
    let manifest = Manifest::load(&artifacts::manifest_path(
        &ctx.app.store.thread_dir_path(&ctx.chat_id, &thread_id),
    ));

    let mut out = String::new();
    let mut shown = 0;
    for line in &lines {
        if shown >= 20 {
            out.push_str(&format!("… {} more matches omitted\n", lines.len() - shown));
            break;
        }
        // Extract seq from path: .../<thread>/results/00000124.log
        let seq = line
            .path
            .rsplit('/')
            .next()
            .and_then(|f| f.split('.').next())
            .and_then(|s| s.parse::<u64>().ok());
        let (label, tool_name) = match seq {
            Some(s) => {
                let is_call = line.path.contains("/calls/");
                let item = manifest.lookup(s);
                let tool = item.map(|i| i.tool.as_str()).unwrap_or("?");
                if let Some(tf) = tool_filter {
                    if tool != tf {
                        continue;
                    }
                }
                (if is_call { "c" } else { "r" }, tool)
            }
            None => ("?", "?"),
        };
        let seq_str = seq.map(|s| s.to_string()).unwrap_or_default();
        out.push_str(&format!(
            "{label}{seq_str} · {tool_name} · line {}\n{}\n",
            line.line, line.text
        ));
        shown += 1;
    }
    if let Some(first_seq) = lines.iter().find_map(|l| {
        l.path
            .rsplit('/')
            .next()
            .and_then(|f| f.split('.').next())
            .and_then(|s| s.parse::<u64>().ok())
    }) {
        out.push_str(&format!(
            "Read: artifact_read(\"r{first_seq}\", offset=…)\n"
        ));
    }
    // Cap output to 16 KB inline budget.
    if out.len() > artifacts::RETRIEVAL_INLINE_LIMIT {
        out.truncate(artifacts::RETRIEVAL_INLINE_LIMIT);
        out.push_str("\n…[truncated; refine the query]…");
    }
    Ok(out)
}
