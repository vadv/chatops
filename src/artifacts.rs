//! Immutable tool-call and tool-result artifacts.
//!
//! Every tool block gets a call file (pretty JSON args) and a result file (masked output)
//! under `chats/<chat>/artifacts/<thread>/`, plus a sidecar manifest at
//! `threads/<thread>/artifacts.json`. The manifest records formatter inputs — not rendered
//! text — so the projection stays byte-identical across restarts as long as
//! [`PROJECTION_VERSION`] does not change. A new formatter version is an explicit cache
//! reset, never a silent rewrite.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Projection formatter version. Changing the output of [`render_result`] or
/// [`render_call`] requires bumping this and an explicit migration decision.
pub const PROJECTION_VERSION: u32 = 1;

/// Content up to this many bytes stays inline in the model prompt.
pub const INLINE_LIMIT: usize = 512;

/// Retrieval tool results stay inline up to this cap so the model gets real data back.
pub const RETRIEVAL_INLINE_LIMIT: usize = 16 * 1024;

/// First N characters of args saved as preview in the manifest.
const ARGS_PREVIEW: usize = 200;

/// True for tools whose results must stay inline so retrieval stubs remain useful.
pub fn is_retrieval_tool(name: &str) -> bool {
    matches!(
        name,
        "artifact_read" | "artifact_grep" | "thread_read" | "thread_search"
    )
}

// ---------------------------------------------------------------------------
// Manifest
// ---------------------------------------------------------------------------

/// Sidecar manifest for one thread. Rebuilt from `thread.md` when missing or damaged.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Manifest {
    pub v: u32,
    #[serde(default)]
    pub items: BTreeMap<u64, Item>,
}

/// One tool block's artifact record.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Item {
    pub tool: String,
    pub call_id: String,
    pub call: PartInfo,
    pub result: ResultInfo,
    pub pver: u32,
}

/// Metadata about the call arguments file.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PartInfo {
    pub bytes: usize,
    pub inline: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
}

/// Metadata about the result file.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ResultInfo {
    pub ok: bool,
    pub ms: u64,
    pub bytes: usize,
    pub inline: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
}

impl Manifest {
    pub fn fresh() -> Self {
        Self {
            v: PROJECTION_VERSION,
            items: BTreeMap::new(),
        }
    }

    /// Load from disk; a missing file is a new thread, an unreadable one is rebuilt.
    pub fn load(path: &Path) -> Self {
        match std::fs::read_to_string(path) {
            Err(_) => Self::fresh(),
            Ok(raw) => match serde_json::from_str(&raw) {
                Ok(m) => m,
                Err(e) => {
                    tracing::warn!(
                        file = %path.display(),
                        error = %e,
                        "artifact manifest is unreadable; it is rebuilt from the transcript"
                    );
                    Self::fresh()
                }
            },
        }
    }

    /// Persist atomically. Callers write the manifest *after* transcript sync so a crash
    /// between the two is repaired by [`ensure`].
    pub async fn save(&self, path: &Path) -> Result<(), crate::error::AppError> {
        let text = serde_json::to_string_pretty(self)
            .map_err(|e| crate::error::AppError::internal(format!("manifest serialize: {e}")))?;
        crate::store::atomic_write(path, text.as_bytes()).await
    }

    /// Reverse index: call_id → tool-block seq.
    pub fn call_seq(&self, call_id: &str) -> Option<u64> {
        self.items
            .iter()
            .find(|(_, item)| item.call_id == call_id)
            .map(|(seq, _)| *seq)
    }

    pub fn lookup(&self, seq: u64) -> Option<&Item> {
        self.items.get(&seq)
    }
}

// ---------------------------------------------------------------------------
// Paths
// ---------------------------------------------------------------------------

/// Container-visible path for a result artifact.
pub fn result_path(thread: &str, seq: u64) -> String {
    format!("/chat/artifacts/{thread}/results/{seq:08}.log")
}

/// Container-visible path for a call artifact.
pub fn call_path(thread: &str, seq: u64) -> String {
    format!("/chat/artifacts/{thread}/calls/{seq:08}.json")
}

/// Host path for a result artifact.
pub fn result_file(artifacts_root: &Path, thread: &str, seq: u64) -> PathBuf {
    artifacts_root
        .join(thread)
        .join("results")
        .join(format!("{seq:08}.log"))
}

/// Host path for a call artifact.
pub fn call_file(artifacts_root: &Path, thread: &str, seq: u64) -> PathBuf {
    artifacts_root
        .join(thread)
        .join("calls")
        .join(format!("{seq:08}.json"))
}

/// Host path for the sidecar manifest.
pub fn manifest_path(thread_dir: &Path) -> PathBuf {
    thread_dir.join("artifacts.json")
}

// ---------------------------------------------------------------------------
// Formatter v1 — FROZEN. Changing output here requires PROJECTION_VERSION bump.
// ---------------------------------------------------------------------------

/// Human-readable byte count. Frozen copy of `engine::turn::compact::human_len` so
/// projections never shift when that helper evolves.
fn frozen_human_len(bytes: u64) -> String {
    match bytes {
        0..=999 => format!("{bytes} B"),
        1_000..=999_999 => format!("{:.1} kB", bytes as f64 / 1000.0),
        _ => format!("{:.1} MB", bytes as f64 / 1_000_000.0),
    }
}

/// Render the tool-result projection for the model prompt.
///
/// Small results stay inline; large ones become a stub with a pointer to the artifact file.
pub fn render_result(item: &Item, seq: u64, thread: &str, content: &str) -> String {
    let status = if item.result.ok { "ok" } else { "error" };
    if item.result.inline {
        format!("[r{seq} · {} · {status}]\n{content}", item.tool)
    } else {
        let path = result_path(thread, seq);
        format!(
            "[r{seq} · {} · {status} · {}]\n{path}\nUse artifact_read(\"r{seq}\") or artifact_grep(...).",
            item.tool,
            frozen_human_len(item.result.bytes as u64),
        )
    }
}

/// Render the assistant tool-call arguments projection for the model prompt.
///
/// `cleaned_args` is the output of `llm::clean_args` for inline calls; it is ignored
/// when the call is stubbed.
pub fn render_call(item: &Item, seq: u64, thread: &str, cleaned_args: &str) -> String {
    if item.call.inline {
        cleaned_args.to_string()
    } else {
        let path = call_path(thread, seq);
        serde_json::json!({
            "_artifact": format!("c{seq}"),
            "_path": path,
            "_bytes": item.call.bytes,
            "_preview": item.call.preview,
        })
        .to_string()
    }
}

// ---------------------------------------------------------------------------
// Helpers for building items
// ---------------------------------------------------------------------------
// Migration / repair
// ---------------------------------------------------------------------------

/// Pretty-print tool-call args for the artifact file.  Frozen at v1.
pub fn pretty_args(raw: &str) -> String {
    let t = raw.trim();
    if t.is_empty() {
        return "{}".into();
    }
    match serde_json::from_str::<serde_json::Value>(t) {
        Ok(serde_json::Value::Object(_)) => {
            serde_json::to_string_pretty(&serde_json::from_str::<serde_json::Value>(t).unwrap())
                .unwrap_or_else(|_| t.to_string())
        }
        Ok(v) => serde_json::to_string_pretty(&serde_json::json!({ "_raw": v }))
            .unwrap_or_else(|_| t.to_string()),
        Err(_) => serde_json::to_string_pretty(&serde_json::json!({ "_raw": t }))
            .unwrap_or_else(|_| t.to_string()),
    }
}

/// An artifact file that is really a file: a directory would pass for one and fail the reader.
async fn artifact_file(path: &Path) -> bool {
    tokio::fs::metadata(path).await.is_ok_and(|m| m.is_file())
}

/// Write one artifact file: these paths are ours alone, so anything else wearing the name is in
/// the way. A failed write is said out loud, because `artifact_read` will not find the file.
async fn write_artifact(path: &Path, bytes: &[u8]) {
    if let Ok(meta) = tokio::fs::metadata(path).await
        && !meta.is_file()
    {
        let _ = tokio::fs::remove_dir_all(path).await;
    }
    if let Err(e) = crate::store::atomic_write(path, bytes).await {
        tracing::error!(file = %path.display(), error = %e, "the artifact could not be written");
    }
}

/// Rebuild or repair the artifact manifest and files from the transcript.
///
/// Idempotent: existing files and manifest entries are left alone.  A crash between
/// file creation and manifest save is repaired here.  Called once per `load_thread`.
pub async fn ensure(
    store: &crate::store::Store,
    chat_id: &str,
    thread_id: &str,
    blocks: &[crate::transcript::Block],
    masker: &crate::secrets::Masker,
) -> Manifest {
    use crate::transcript::Kind;
    use std::collections::HashMap;

    let artifacts_root = store.chat_dir(chat_id).join("artifacts");
    let thread_dir = store.thread_dir_path(chat_id, thread_id);
    let manifest_file = manifest_path(&thread_dir);
    let mut manifest = Manifest::load(&manifest_file);

    // call_id → masked args text, from assistant Parts. Masked here, once: the manifest
    // and the artifact files are written from masked input exactly as `run_tools` writes
    // them, so a recovery never re-introduces a value the transcript has already hidden.
    let mut call_args: HashMap<String, String> = HashMap::new();
    for b in blocks {
        if b.kind == Kind::Assistant {
            let masked = masker.block(b);
            for (call, args) in masked.tool_calls() {
                call_args.insert(call.id.clone(), args);
            }
        }
    }

    let mut changed = false;
    for b in blocks {
        if b.kind != Kind::Tool {
            continue;
        }
        let Some(call) = &b.call else { continue };
        let seq = b.seq;
        let args_text = call_args.get(&call.id).cloned().unwrap_or_default();
        let output = masker.text(&b.output);

        let cf = call_file(&artifacts_root, thread_id, seq);
        let rf = result_file(&artifacts_root, thread_id, seq);
        let ok = b
            .attrs
            .get("ok")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        let ms = b
            .attrs
            .get("ms")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);

        // Complete and of the current projection version: skip. A stale version, or a file that
        // is not there at all, is rebuilt from the masked block — the one path by which an older
        // raw artifact is replaced.
        let current = manifest
            .items
            .get(&seq)
            .filter(|i| i.pver == PROJECTION_VERSION);
        // shortcut: an up-to-date entry is trusted, so only its files' presence is asked. An
        // artifact edited behind our back stays stale until `PROJECTION_VERSION` changes.
        let files_present = match current {
            Some(_) => artifact_file(&rf).await && artifact_file(&cf).await,
            None => false,
        };
        // A preview written before a secret was known may hold it. Skip only when the
        // masker leaves both previews as they are.
        let previews_clean = current.is_none_or(|i| {
            [&i.call.preview, &i.result.preview]
                .into_iter()
                .flatten()
                .all(|p| masker.text(p) == *p)
        });
        if current.is_some() && files_present && previews_clean {
            continue;
        }

        if let Some(parent) = cf.parent() {
            let _ = tokio::fs::create_dir_all(parent).await;
        }
        write_artifact(&cf, pretty_args(&args_text).as_bytes()).await;
        if let Some(parent) = rf.parent() {
            let _ = tokio::fs::create_dir_all(parent).await;
        }
        write_artifact(&rf, output.as_bytes()).await;

        let item = make_item(&call.name, &call.id, ok, ms, &args_text, &output);
        manifest.items.insert(seq, item);
        changed = true;
    }

    if !changed && manifest_file.exists() {
        return manifest;
    }
    if let Err(e) = manifest.save(&manifest_file).await {
        tracing::error!(
            thread = %thread_id,
            error = %e.message,
            "artifact manifest could not be saved; every load will rebuild the artifacts"
        );
    }
    manifest
}

// ---------------------------------------------------------------------------
// Helpers for building items
// ---------------------------------------------------------------------------
/// Determine whether content should stay inline and compute its preview.
fn part_info(content: &str, retrieval: bool) -> PartInfo {
    let bytes = content.len();
    let inline = if retrieval {
        bytes <= RETRIEVAL_INLINE_LIMIT
    } else {
        bytes <= INLINE_LIMIT
    };
    let preview = (!inline).then(|| content.chars().take(ARGS_PREVIEW).collect::<String>());
    PartInfo {
        bytes,
        inline,
        preview,
    }
}

/// Build a manifest item for a completed tool call.
pub fn make_item(
    tool: &str,
    call_id: &str,
    ok: bool,
    ms: u64,
    call_args_masked: &str,
    result_masked: &str,
) -> Item {
    let retrieval = is_retrieval_tool(tool);
    let call = part_info(call_args_masked, false);
    let r = part_info(result_masked, retrieval);
    Item {
        tool: tool.to_string(),
        call_id: call_id.to_string(),
        call,
        result: ResultInfo {
            ok,
            ms,
            bytes: r.bytes,
            inline: r.inline,
            preview: r.preview,
        },
        pver: PROJECTION_VERSION,
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_item(tool: &str, call_bytes: usize, result_bytes: usize) -> Item {
        Item {
            tool: tool.into(),
            call_id: "tool_abc".into(),
            call: PartInfo {
                bytes: call_bytes,
                inline: call_bytes <= INLINE_LIMIT,
                preview: (call_bytes > INLINE_LIMIT).then(|| "preview".into()),
            },
            result: ResultInfo {
                ok: true,
                ms: 100,
                bytes: result_bytes,
                inline: result_bytes <= INLINE_LIMIT,
                preview: (result_bytes > INLINE_LIMIT).then(|| "preview".into()),
            },
            pver: PROJECTION_VERSION,
        }
    }

    #[test]
    fn manifest_round_trips() {
        let mut m = Manifest::fresh();
        m.items
            .insert(124, sample_item("container_exec", 300, 20_000));
        let json = serde_json::to_string_pretty(&m).unwrap();
        let back: Manifest = serde_json::from_str(&json).unwrap();
        assert_eq!(back.items.len(), 1);
        assert_eq!(back.items[&124].tool, "container_exec");
        assert!(!back.items[&124].result.inline);
        assert!(back.items[&124].call.inline);
    }

    #[test]
    fn lookup_by_call_id() {
        let mut m = Manifest::fresh();
        m.items.insert(124, sample_item("web_search", 100, 5000));
        m.items.insert(125, sample_item("web_read", 100, 300));
        assert_eq!(m.call_seq("tool_abc"), Some(124)); // first match wins
    }

    #[test]
    fn small_result_stays_inline() {
        let item = sample_item("workspace_write", 100, 200);
        let out = render_result(&item, 127, "T1", "memory/plan.md written");
        assert!(out.starts_with("[r127 · workspace_write · ok]"));
        assert!(out.contains("memory/plan.md written"));
        assert!(!out.contains("artifact_read"));
    }

    #[test]
    fn large_result_becomes_stub() {
        let item = sample_item("container_exec", 100, 18_420);
        let out = render_result(&item, 124, "T1", "ignored");
        assert!(out.starts_with("[r124 · container_exec · ok · 18.4 kB]"));
        assert!(out.contains("/chat/artifacts/T1/results/00000124.log"));
        assert!(out.contains("artifact_read(\"r124\")"));
    }

    #[test]
    fn error_result_shows_error() {
        let mut item = sample_item("web_search", 100, 300);
        item.result.ok = false;
        let out = render_result(&item, 50, "T1", "boom");
        assert!(out.contains("error"));
    }

    #[test]
    fn small_args_stay_inline() {
        let item = sample_item("workspace_write", 200, 100);
        let out = render_call(&item, 127, "T1", "{\"path\":\"x\"}");
        assert_eq!(out, "{\"path\":\"x\"}");
    }

    #[test]
    fn large_args_become_envelope() {
        let item = sample_item("container_exec", 18_240, 100);
        let out = render_call(&item, 124, "T1", "ignored");
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["_artifact"], "c124");
        assert_eq!(v["_path"], "/chat/artifacts/T1/calls/00000124.json");
        assert_eq!(v["_bytes"], 18_240);
    }

    #[test]
    fn retrieval_tools_always_inline() {
        assert!(is_retrieval_tool("artifact_read"));
        assert!(is_retrieval_tool("artifact_grep"));
        assert!(is_retrieval_tool("thread_read"));
        assert!(is_retrieval_tool("thread_search"));
        assert!(!is_retrieval_tool("container_exec"));
        assert!(!is_retrieval_tool("web_search"));
    }

    #[test]
    fn make_item_respects_limits() {
        let small = make_item("web_search", "id1", true, 10, "a", "b");
        assert!(small.call.inline);
        assert!(small.result.inline);

        let big = make_item("container_exec", "id2", true, 10, "a", &"x".repeat(5000));
        assert!(big.call.inline);
        assert!(!big.result.inline);

        let retrieval = make_item("artifact_read", "id3", true, 10, "a", &"x".repeat(5000));
        assert!(retrieval.result.inline); // retrieval always inline
    }

    #[test]
    fn frozen_human_len_matches_engine() {
        assert_eq!(frozen_human_len(0), "0 B");
        assert_eq!(frozen_human_len(999), "999 B");
        assert_eq!(frozen_human_len(1_000), "1.0 kB");
        assert_eq!(frozen_human_len(18_420), "18.4 kB");
        assert_eq!(frozen_human_len(999_999), "1000.0 kB");
        assert_eq!(frozen_human_len(1_000_000), "1.0 MB");
    }

    #[test]
    fn golden_projection_v1() {
        // This test freezes the v1 formatter output. Do not update expected strings
        // without bumping PROJECTION_VERSION and planning a cache reset.
        let item = Item {
            tool: "container_exec".into(),
            call_id: "tool_x".into(),
            call: PartInfo {
                bytes: 18_240,
                inline: false,
                preview: Some("set -e\npython analyze.py".into()),
            },
            result: ResultInfo {
                ok: true,
                ms: 4_200,
                bytes: 18_420,
                inline: false,
                preview: None,
            },
            pver: 1,
        };
        let out = render_result(&item, 124, "T1", "ignored");
        assert_eq!(
            out,
            "[r124 · container_exec · ok · 18.4 kB]\n\
             /chat/artifacts/T1/results/00000124.log\n\
             Use artifact_read(\"r124\") or artifact_grep(...)."
        );

        let call_out = render_call(&item, 124, "T1", "ignored");
        let v: serde_json::Value = serde_json::from_str(&call_out).unwrap();
        assert_eq!(v["_artifact"], "c124");
        assert_eq!(v["_bytes"], 18_240);
        assert_eq!(v["_preview"], "set -e\npython analyze.py");

        let small = Item {
            tool: "workspace_write".into(),
            call_id: "tool_y".into(),
            call: PartInfo {
                bytes: 80,
                inline: true,
                preview: None,
            },
            result: ResultInfo {
                ok: true,
                ms: 5,
                bytes: 42,
                inline: true,
                preview: None,
            },
            pver: 1,
        };
        let small_out = render_result(&small, 200, "T1", "memory/plan.md · 42 B written");
        assert_eq!(
            small_out,
            "[r200 · workspace_write · ok]\nmemory/plan.md · 42 B written"
        );
    }

    /// One call with a result, as `run_tools` leaves them.
    fn tool_blocks() -> Vec<crate::transcript::Block> {
        use crate::transcript::{Block, Call, Part, PartKind};
        let call = Call {
            id: "c1".into(),
            name: "bash".into(),
        };
        let mut a = Block::assistant(2, "2026-01-01T00:00:00Z", "mock");
        a.complete = true;
        a.parts.push(Part {
            kind: PartKind::Tool,
            text: "{\"command\":\"ls\"}".into(),
            call: Some(call.clone()),
            ms: None,
        });
        let mut t = Block::tool(3, "2026-01-01T00:00:01Z", call);
        t.complete = true;
        t.output = "file one\nfile two\n".into();
        t.attrs.insert("ok".into(), serde_json::json!(true));
        vec![Block::user(1, "2026-01-01T00:00:00Z", "list"), a, t]
    }

    /// The current-entry fast path asks only whether the two files are there — so it still has
    /// to rebuild when one is gone, or when something that is not a file holds the name.
    #[tokio::test]
    async fn a_current_entry_rebuilds_a_missing_or_wrong_kind_file() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::store::Store::new(dir.path().to_path_buf());
        store.init().await.unwrap();
        let masker = crate::secrets::Masker::default();
        let root = store.chat_dir("c").join("artifacts");
        let blocks = tool_blocks();

        let first = ensure(&store, "c", "t", &blocks, &masker).await;
        let seq = *first.items.keys().next().expect("one item");
        assert!(result_file(&root, "t", seq).is_file());

        std::fs::remove_file(result_file(&root, "t", seq)).unwrap();
        ensure(&store, "c", "t", &blocks, &masker).await;
        assert!(
            result_file(&root, "t", seq).is_file(),
            "a missing artifact is rebuilt"
        );

        // Something else wearing the file's name is not the file.
        std::fs::remove_file(result_file(&root, "t", seq)).unwrap();
        std::fs::create_dir(result_file(&root, "t", seq)).unwrap();
        ensure(&store, "c", "t", &blocks, &masker).await;
        assert!(
            result_file(&root, "t", seq).is_file(),
            "a directory must not pass for an artifact"
        );
    }
}
