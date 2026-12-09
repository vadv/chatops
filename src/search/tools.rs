//! The search tools the agent is given.

use super::*;

use crate::tools::{self, Registry, ToolCtx, ToolSpec, obj, required};
use serde_json::json;

/// `workspace_search` — ranked; `workspace_grep` — exact. Both read-only, both in plan mode.
pub fn register(r: &mut Registry) {
    r.register(
        ToolSpec::new(
            "workspace_search",
            "workspace",
            true,
            "Ranked search over every text file of this chat's workspace — notes, logs, \
             configs, scripts — in English and in Russian (stemmed, ё = е). Use it to find \
             your own notes and artifacts instead of listing and reading files. Give up to \
             five formulations: other words, the other language (the notes may not be in \
             the language you think in). Each goes through AND, then OR, then a pass for \
             typos; results are fused, one best passage per file, with the lines to read on \
             from, the words that found it and a snippet with them marked **so**. A phrase \
             in quotes must appear as it is; `kube*` matches what starts so. A misspelled \
             word is found only from six letters on. For an exact string — an IP, a hash — \
             use workspace_grep.",
            json!({
                "type": "object",
                "properties": {
                    // A single formulation or a list: the schema says so properly, or a
                    // strict server refuses the whole request.
                    "queries": {
                        "anyOf": [
                            { "type": "string" },
                            { "type": "array", "items": { "type": "string" } }
                        ],
                        "description": "One to five formulations, e.g. [\"oomkilled pod restart\", \"перезапуск пода\"]."
                    },
                    "path": { "type": "string", "description": "Only files under this folder, relative to the workspace." },
                    "kind": { "type": "string", "description": "Only files of this kind: md, log, json, …" },
                    "since": { "type": "string", "description": "Only files modified since: `7d`, `12h`, or `2026-11-01`." },
                    "sort": { "type": "string", "description": "`score` (best first, the default) or `recent`." },
                    "limit": { "type": "integer", "description": "Files to return, 1–30. Default 8." }
                },
                "required": ["queries"]
            })
        ),
        |ctx: ToolCtx, args: serde_json::Value| async move {
            let queries = match args.get("queries") {
                Some(serde_json::Value::String(one)) => vec![one.clone()],
                Some(serde_json::Value::Array(many)) => many.iter().filter_map(serde_json::Value::as_str).map(str::to_string).collect(),
                _ => return Err("`queries` must be a string or a list of strings".into()),
            };
            // Models now and then send the list as a string holding JSON.
            let queries: Vec<String> = queries
                .into_iter()
                .flat_map(|q| match serde_json::from_str::<Vec<String>>(&q) {
                    Ok(many) => many,
                    Err(_) => vec![q],
                })
                .collect();
            let queries: Vec<String> = queries.into_iter().map(|q| q.trim().to_string()).filter(|q| !q.is_empty()).take(5).collect();
            if queries.is_empty() {
                return Err("give at least one formulation in `queries`".into());
            }
            let since = match tools::arg(&args, "since") {
                Some(text) => Some(parse_since(text)?),
                None => None,
            };
            let ask = Ask {
                queries: queries.clone(),
                path: tools::arg(&args, "path").map(str::to_string),
                kind: tools::arg(&args, "kind").map(|k| k.trim_start_matches('.').to_ascii_lowercase()),
                since,
                recent: tools::arg(&args, "sort") == Some("recent"),
                limit: args.get("limit").and_then(serde_json::Value::as_u64).unwrap_or(8) as usize,
            };
            let index = ctx.app.search_index(&ctx.chat_id).await?;
            let state = index.refresh().await?;
            let started = Instant::now();
            let results = index.clone().search(ask).await;
            tracing::info!(target: "chat::search", chat = %ctx.chat_id, queries = ?queries, modes = ?results.modes, files = results.files, took_ms = results.took_ms, refreshed = ?(state.added, state.changed, state.removed), "workspace_search");
            let _ = started;
            Ok(render(&results, &queries))
        },
    );

    r.register(
        ToolSpec::new(
            "workspace_grep",
            "workspace",
            true,
            "A regular expression over every text file of the workspace, line by line — \
             for exact things that words lose: an IP, a commit hash, `10.0.0.12`, a flag. \
             Case-insensitive. Returns `path:line: snippet`, at most `max` hits. For \
             finding notes by meaning, use workspace_search.",
            obj(
                &[
                    (
                        "query",
                        "string",
                        "A regular expression, e.g. \"10\\\\.0\\\\.0\\\\.\\\\d+\".",
                    ),
                    (
                        "path",
                        "string",
                        "Optional folder to look under, relative to the workspace.",
                    ),
                    ("max", "integer", "Hits to return, up to 200. Default 40."),
                ],
                &["query"],
            ),
        ),
        |ctx: ToolCtx, args: serde_json::Value| async move {
            let query = required(&args, "query")?.to_string();
            let under = tools::arg(&args, "path").map(str::to_string);
            let max = args
                .get("max")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(40)
                .clamp(1, 200) as usize;
            let root = ctx.app.store.workspace_dir(&ctx.chat_id);
            let pattern = query.clone();
            let hits = tokio::task::spawn_blocking(move || {
                grep(&root, &pattern, under.as_deref(), None, max)
            })
            .await
            .map_err(|e| e.to_string())??;
            if hits.is_empty() {
                return Ok(format!("No line matches `{query}`."));
            }
            let mut out = hits
                .iter()
                .map(|h| format!("{}:{}: {}", h.path, h.line, h.text))
                .collect::<Vec<_>>()
                .join("\n");
            if hits.len() == max {
                out.push_str(&format!(
                    "\n\n({max} hits; narrow the query or pass a larger `max`)"
                ));
            }
            Ok(out)
        },
    );
}

/// The index of a chat, as the page's search box needs it.
pub async fn run(app: &crate::engine::App, chat: &str, ask: Ask) -> Results {
    match app.search_index(chat).await {
        Ok(index) => match index.refresh().await {
            Ok(_) => index.search(ask).await,
            Err(error) => Results {
                hits: vec![],
                files: 0,
                passages: 0,
                modes: vec![format!("failed: {error}")],
                index: IndexState::default(),
                took_ms: 0,
            },
        },
        Err(error) => Results {
            hits: vec![],
            files: 0,
            passages: 0,
            modes: vec![format!("failed: {error}")],
            index: IndexState::default(),
            took_ms: 0,
        },
    }
}
