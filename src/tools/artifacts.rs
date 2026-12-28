//! Artifact retrieval tools: read and grep the immutable tool-call / tool-result files.

use super::*;
use crate::artifacts::{self, Manifest};

/// Parse `r124`, `c124`, or a canonical artifact path into (kind, seq, thread_hint).
#[derive(Clone)]
enum Ref {
    Result { seq: u64, thread: Option<String> },
    Call { seq: u64, thread: Option<String> },
}

fn is_safe_id(s: &str) -> bool {
    !s.is_empty()
        && !s.contains('/')
        && !s.contains('\\')
        && !s.contains("..")
        && !s.starts_with('.')
}

fn parse_ref(s: &str) -> Option<Ref> {
    let s = s.trim();
    // r124 / c124
    if let Some(rest) = s.strip_prefix('r')
        && let Ok(seq) = rest.parse::<u64>()
    {
        return Some(Ref::Result { seq, thread: None });
    }
    if let Some(rest) = s.strip_prefix('c')
        && let Ok(seq) = rest.parse::<u64>()
    {
        return Some(Ref::Call { seq, thread: None });
    }
    // Path forms: .../<thread>/results/00000124.log or .../<thread>/calls/00000124.json
    let path = s.strip_prefix("/chat/artifacts/").unwrap_or(s);
    let parts: Vec<&str> = path.split('/').collect();
    // Expect: <thread>/<kind>/<file>
    if parts.len() >= 3 {
        let _thread = parts[0];
        let kind = parts[1];
        let file = parts[2];
        let seq_str = file.split('.').next().unwrap_or("");
        if let Ok(seq) = seq_str.parse::<u64>() {
            return match kind {
                "results" => Some(Ref::Result {
                    seq,
                    thread: Some(parts[0].to_string()),
                }),
                "calls" => Some(Ref::Call {
                    seq,
                    thread: Some(parts[0].to_string()),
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
                (
                    "all_threads",
                    "boolean",
                    "Search artifacts of every thread in this chat.",
                ),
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
    explicit_thread: Option<&str>,
) -> Result<(std::path::PathBuf, String, &'static str), String> {
    let thread_id = explicit_thread
        .map(str::to_string)
        .or_else(|| match r {
            Ref::Result { thread, .. } | Ref::Call { thread, .. } => thread.clone(),
        })
        .unwrap_or_else(|| ctx.thread_id.clone());
    if !is_safe_id(&thread_id) {
        return Err(format!("invalid thread id `{thread_id}`"));
    }
    // A partial trash move can leave files behind after the transcript is gone.
    if !ctx.app.thread_in_chat(&ctx.chat_id, &thread_id) {
        return Err(format!("thread `{thread_id}` is not in this chat"));
    }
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
    let (path, thread_id, label) = resolve_path(&ctx, &r, explicit_thread)?;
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

    // One path per ref kind, used by the binary note and the text header alike: `c12` reads the
    // arguments file and must not be told about the result file.
    let shown = match &r {
        Ref::Result { .. } => artifacts::result_path(&thread_id, seq),
        Ref::Call { .. } => artifacts::call_path(&thread_id, seq),
    };

    if view.binary {
        return Ok(format!(
            "`{label}{seq}` is a binary artifact. Use container tools to examine it.\n{shown}"
        ));
    }

    let mut out = format!(
        "{label}{seq} · lines {}–{} of {}\n{}\n\n{}\n",
        view.from, view.to, view.total_lines, shown, view.text,
    );
    if view.to < view.total_lines {
        out.push_str(&format!("(next: offset={})\n", view.to + 1));
    }
    // Cap output to 16 KB inline budget.
    let suffix = "\n…[truncated; use offset for more]…";
    if out.len() + suffix.len() > artifacts::RETRIEVAL_INLINE_LIMIT {
        let mut cut = artifacts::RETRIEVAL_INLINE_LIMIT.saturating_sub(suffix.len());
        while cut > 0 && !out.is_char_boundary(cut) {
            cut -= 1;
        }
        out.truncate(cut);
        out.push_str(suffix);
    }
    Ok(out)
}

async fn artifact_grep(ctx: ToolCtx, args: Value) -> ToolResult {
    let query = required(&args, "query")?.to_string();
    let explicit_thread = arg(&args, "thread_id");
    let thread_id = explicit_thread
        .map(str::to_string)
        .unwrap_or_else(|| ctx.thread_id.clone());
    if !ctx.app.thread_in_chat(&ctx.chat_id, &thread_id) {
        return Err(format!("thread `{thread_id}` is not in this chat"));
    }

    let root = ctx.app.store.chat_dir(&ctx.chat_id).join("artifacts");
    let all = args
        .get("all_threads")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let under = if all {
        None
    } else {
        Some(format!("{thread_id}/"))
    };

    // Which tool wrote which artifact is the manifest's business, so the tool filter belongs to
    // the walk. Filtering the returned lines instead answers "no matches" whenever the first
    // `max` hits happen to belong to other tools.
    let tool_filter = arg(&args, "tool").map(str::to_string);
    let manifests = std::cell::RefCell::new(std::collections::HashMap::<String, Manifest>::new());
    let chat_id = ctx.chat_id.clone();
    let app = ctx.app.clone();
    let tool_of = move |path: &str| -> Option<String> {
        let mut parts = path.split('/');
        let thread = parts.next()?;
        parts.next()?; // results | calls
        let seq = parts.next()?.split('.').next()?.parse::<u64>().ok()?;
        let mut cache = manifests.borrow_mut();
        let m = cache.entry(thread.to_string()).or_insert_with(|| {
            Manifest::load(&artifacts::manifest_path(
                &app.store.thread_dir_path(&chat_id, thread),
            ))
        });
        m.lookup(seq).map(|i| i.tool.clone())
    };
    // The walk and its filter move into the blocking task, while the "No matches" line below
    // still names the tool: the message keeps its own copy.
    let walked_filter = tool_filter.clone();
    let app = ctx.app.clone();
    let chat = ctx.chat_id.clone();
    let in_tool = move |path: &str| {
        path.split_once('/')
            .is_some_and(|(id, _)| app.thread_in_chat(&chat, id))
            && match walked_filter.as_deref() {
                None => true,
                Some(tf) => tool_of(path).is_some_and(|t| t == tf),
            }
    };
    // The walk reads every artifact it can reach, so it runs off the async worker: a grep over
    // a few hundred MB of `container_exec` output must not hold up every request on that worker.
    let pattern = query.clone();
    let lines = tokio::task::spawn_blocking(move || {
        crate::search::grep(&root, &pattern, under.as_deref(), Some(&in_tool), 200)
    })
    .await
    .map_err(|e| e.to_string())??;

    if lines.is_empty() {
        let scope = match tool_filter.as_deref() {
            Some(tf) => format!("of tool `{tf}` in artifacts of thread {thread_id}."),
            None => format!("in artifacts of thread {thread_id}."),
        };
        return Ok(format!("No matches for /{query}/ {scope}"));
    }

    // The current thread's manifest labels each hit; another thread's artifact shows "?".
    let manifest = Manifest::load(&artifacts::manifest_path(
        &ctx.app.store.thread_dir_path(&ctx.chat_id, &thread_id),
    ));
    let mut out = String::new();
    for line in lines.iter().take(20) {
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
                (if is_call { "c" } else { "r" }, tool)
            }
            None => ("?", "?"),
        };
        let seq_str = seq.map(|s| s.to_string()).unwrap_or_default();
        out.push_str(&format!(
            "{label}{seq_str} · {tool_name} · line {}\n{}\n",
            line.line, line.text
        ));
    }
    if lines.len() > 20 {
        out.push_str(&format!("… {} more matches omitted\n", lines.len() - 20));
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
    let suffix = "\n…[truncated; refine the query]…";
    if out.len() + suffix.len() > artifacts::RETRIEVAL_INLINE_LIMIT {
        let mut cut = artifacts::RETRIEVAL_INLINE_LIMIT.saturating_sub(suffix.len());
        while cut > 0 && !out.is_char_boundary(cut) {
            cut -= 1;
        }
        out.truncate(cut);
        out.push_str(suffix);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pointer_a_container_path_and_a_relative_path_reach_the_same_artifact() {
        assert!(matches!(
            parse_ref("r124"),
            Some(Ref::Result {
                seq: 124,
                thread: None
            })
        ));
        assert!(matches!(
            parse_ref("  c12 "),
            Some(Ref::Call {
                seq: 12,
                thread: None
            })
        ));
        assert!(matches!(
            parse_ref("/chat/artifacts/t-1/results/00000124.log"),
            Some(Ref::Result {
                seq: 124,
                thread: Some(_)
            })
        ));
        assert!(matches!(
            parse_ref("t-1/calls/00000007.json"),
            Some(Ref::Call {
                seq: 7,
                thread: Some(_)
            })
        ));
        for junk in ["nonsense", "t-1/other/00000007.json", "t-1/results/x.log"] {
            assert!(parse_ref(junk).is_none(), "{junk} is not a reference");
        }
    }

    #[test]
    fn a_thread_hint_never_walks_out_of_the_artifacts_directory() {
        // The thread hint arrives from the model, and it is the only thing between this tool
        // and another chat's files.
        for bad in ["..", "../t-1", "a/b", "", ".hidden", "a\\b"] {
            assert!(!is_safe_id(bad), "{bad} must not name a thread");
        }
        assert!(is_safe_id("01HZY3K9"));
    }

    #[tokio::test]
    async fn the_header_names_the_file_that_was_read() {
        // `c12` reads the arguments file. Telling the model about the result file sends it to
        // read something else.
        let dir = tempfile::tempdir().unwrap();
        let app = crate::engine::App::for_tests(dir.path()).await;
        let chat_id = app.store.create_chat("test", "").await.unwrap().id;
        let thread_id = app.create_thread(&chat_id, None).await.unwrap().id.clone();
        let ctx = ToolCtx {
            app: app.clone(),
            chat_id,
            thread_id,
            cancel: Default::default(),
            out: Default::default(),
        };
        let calls = app
            .store
            .chat_dir(&ctx.chat_id)
            .join("artifacts")
            .join(&ctx.thread_id)
            .join("calls");
        std::fs::create_dir_all(&calls).unwrap();
        std::fs::write(calls.join("00000012.json"), b"{\"path\": \"notes.md\"}\n").unwrap();
        let thread = ctx.thread_id.clone();
        let out = artifact_read(ctx.clone(), json!({ "artifact": "c12" }))
            .await
            .unwrap();
        assert!(out.contains(&artifacts::call_path(&thread, 12)), "{out}");
        assert!(!out.contains(&artifacts::result_path(&thread, 12)), "{out}");

        // Simulate an interrupted move: only the artifact files remain in the chat.
        let retired = app.create_thread(&ctx.chat_id, None).await.unwrap();
        let id = retired.id.clone();
        app.delete_thread(retired).await.unwrap();
        let leftover = app
            .store
            .chat_dir(&ctx.chat_id)
            .join("artifacts")
            .join(&id)
            .join("calls");
        std::fs::create_dir_all(&leftover).unwrap();
        std::fs::write(leftover.join("00000012.json"), "retired.md").unwrap();
        assert!(
            artifact_read(ctx.clone(), json!({"thread_id": id, "artifact": "c12"}))
                .await
                .is_err()
        );
        assert!(
            artifact_grep(ctx.clone(), json!({"thread_id": id, "query": "md"}))
                .await
                .is_err()
        );
        let hits = artifact_grep(ctx, json!({"all_threads": true, "query": "md"}))
            .await
            .unwrap();
        assert!(
            hits.contains("notes.md") && !hits.contains("retired.md"),
            "{hits}"
        );
    }
}
