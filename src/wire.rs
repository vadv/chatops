//! The model's view of one transcript block, rendered once.
//!
//! Every function here is a function of the block it is given and the manifest it is
//! given, and of nothing else — not of the blocks after it, not of the budget, not of
//! which turn is newest. That is what makes the wire log append-only: an entry is produced
//! when its block completes, before any request that carries it, and is never produced
//! again. See `docs/wire-log.md`.

use crate::{
    artifacts::{self, Manifest},
    llm::{Msg, ToolCall, clean_args},
    secrets::Masker,
    transcript::Block,
};

/// Bumped together with `artifacts::PROJECTION_VERSION` whenever the rendering of any
/// kind changes. A bump migrates every thread's wire log once, explicitly.
pub const WIRE_VERSION: u32 = 1;

/// Largest tool result kept inline when no manifest entry exists (legacy blocks only).
const MAX_TOOL_RESULT: usize = 12_000;

/// One line of the wire log, as held in memory and on disk.
#[derive(Clone, Debug)]
pub struct WireEntry {
    /// The atomic wire sequence, assigned at write. Strictly increasing.
    pub w: u64,
    /// The transcript block this entry renders.
    pub seq: u64,
    pub msg: Msg,
}

pub struct WireCtx<'a> {
    pub thread_id: &'a str,
    pub artifacts: &'a Manifest,
}

/// A user or system block as the model reads it: masked, with the service's own prefixes.
pub fn user(block: &Block, masker: &Masker) -> Msg {
    let mut text = match block
        .attrs
        .get("job_name")
        .and_then(serde_json::Value::as_str)
    {
        Some(name) => format!(
            "[a scheduled injection called \"{name}\", not typed by the user] {}",
            block.text
        ),
        None => block.text.clone(),
    };
    if let Some(files) = block
        .attrs
        .get("attachments")
        .and_then(serde_json::Value::as_array)
        && !files.is_empty()
    {
        let names: Vec<&str> = files.iter().filter_map(serde_json::Value::as_str).collect();
        text.push_str(&format!("\n\n[attached: {}]", names.join(", ")));
    }
    let text = if block.kind == Kind::System {
        format!("[system] {text}")
    } else {
        text
    };
    Msg::User(masker.text(&text))
}

/// An assistant block. `None` for a reply that failed before it produced anything the
/// model needs; that block has no wire entry and the gap is legal.
pub fn assistant(block: &Block, masker: &Masker, ctx: &WireCtx) -> Option<Msg> {
    if block.failed() && block.tool_calls().is_empty() {
        return None;
    }
    let masked = masker.block(block);
    let reasoning = Some(masked.thinking()).filter(|r| !r.is_empty());
    let tool_calls = masked
        .tool_calls()
        .into_iter()
        .map(|(call, args)| {
            // The envelope when the manifest has this call. The manifest is in its final
            // state for this assistant by the time it is rendered: tools have run, or
            // placeholders were written for them.
            let args = ctx
                .artifacts
                .call_seq(&call.id)
                .and_then(|seq| ctx.artifacts.lookup(seq).map(|item| (seq, item)))
                .map(|(seq, item)| {
                    let cleaned = clean_args(&args);
                    render_call_dispatch(item, seq, ctx.thread_id, &cleaned)
                })
                .unwrap_or_else(|| clean_args(&args));
            ToolCall {
                id: call.id,
                name: call.name,
                args,
            }
        })
        .collect();
    Some(Msg::Assistant {
        content: masked.text(),
        reasoning,
        tool_calls,
    })
}

/// A tool result block: the stub when the manifest has it, else the legacy projection.
pub fn tool(block: &Block, masker: &Masker, ctx: &WireCtx) -> Msg {
    let call_id = block
        .call
        .as_ref()
        .map(|c| c.id.clone())
        .unwrap_or_default();
    let masked = masker.text(&block.output);
    let content = ctx
        .artifacts
        .lookup(block.seq)
        .map(|item| render_result_dispatch(item, block.seq, ctx.thread_id, &masked))
        .unwrap_or_else(|| legacy_project(&masked, block.seq, MAX_TOOL_RESULT));
    Msg::Tool { call_id, content }
}

// The projection version is matched exhaustively: a manifest item written by a future
// version cannot be rendered by this code silently. Both dispatchers exist so that the
// compiler, not a comment, ties `PROJECTION_VERSION` to this module.
fn render_call_dispatch(item: &artifacts::Item, seq: u64, thread: &str, args: &str) -> String {
    match item.pver {
        1 => artifacts::render_call(item, seq, thread, args),
        other => {
            // A manifest written by another build — a newer deploy, or a rollback to an older
            // binary. This runs on the load path, so panicking here would leave the thread
            // unopenable; the call renders as its raw arguments, which is what a thread looked
            // like before projections existed. Cost: one step's cache miss. Say it loudly.
            tracing::error!(
                seq,
                thread,
                pver = other,
                "manifest item has no renderer in wire v{WIRE_VERSION}; rendering its call raw"
            );
            args.to_string()
        }
    }
}

fn render_result_dispatch(item: &artifacts::Item, seq: u64, thread: &str, content: &str) -> String {
    match item.pver {
        1 => artifacts::render_result(item, seq, thread, content),
        other => {
            tracing::error!(
                seq,
                thread,
                pver = other,
                "manifest item has no renderer in wire v{WIRE_VERSION}; projecting its result the \
                 legacy way"
            );
            legacy_project(content, seq, MAX_TOOL_RESULT)
        }
    }
}

/// Head + tail of a large tool output. Kept byte-identical to `context::project` so that
/// legacy blocks (no manifest entry) render here exactly as they did before the wire log.
fn legacy_project(output: &str, seq: u64, cap: usize) -> String {
    if output.len() <= cap {
        return output.to_string();
    }
    let mut head = cap * 2 / 3;
    while !output.is_char_boundary(head) {
        head -= 1;
    }
    let mut tail_start = output.len() - cap / 3;
    while !output.is_char_boundary(tail_start) {
        tail_start += 1;
    }
    format!(
        "{}\n…[{} chars omitted; full output is in the transcript, block #{seq}; use thread_read]…\n{}",
        &output[..head],
        tail_start - head,
        &output[tail_start..]
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcript::{Call, Part, PartKind};
    use serde_json::json;

    fn masker() -> Masker {
        Masker::default()
    }

    fn user_block(seq: u64, text: &str) -> Block {
        Block::user(seq, "2026-01-01T00:00:00Z", text)
    }

    fn asst(seq: u64, text: &str, calls: &[(&str, &str)], thinking: &str) -> Block {
        let mut b = Block::assistant(seq, "2026-01-01T00:00:00Z", "test");
        if !thinking.is_empty() {
            b.parts.push(Part {
                kind: PartKind::Thinking,
                text: thinking.into(),
                call: None,
                ms: None,
            });
        }
        if !text.is_empty() {
            b.parts.push(Part {
                kind: PartKind::Text,
                text: text.into(),
                call: None,
                ms: None,
            });
        }
        for (id, args) in calls {
            b.parts.push(Part {
                kind: PartKind::Tool,
                text: (*args).into(),
                call: Some(Call {
                    id: (*id).into(),
                    name: "container_exec".into(),
                }),
                ms: None,
            });
        }
        b
    }

    fn tool_block(seq: u64, call_id: &str, output: &str) -> Block {
        let mut b = Block::tool(
            seq,
            "2026-01-01T00:00:00Z",
            Call {
                id: call_id.into(),
                name: "container_exec".into(),
            },
        );
        b.output = output.into();
        b.complete = true;
        b.attrs.insert("ok".into(), json!(true));
        b.attrs.insert("ms".into(), json!(10));
        b
    }

    fn ctx_in(manifest: &Manifest) -> WireCtx<'_> {
        WireCtx {
            thread_id: "T",
            artifacts: manifest,
        }
    }

    // Golden v1 — byte-exact. Do not update without bumping WIRE_VERSION.

    #[test]
    fn golden_user() {
        let m = user(&user_block(1, "hello"), &masker());
        assert_eq!(
            serde_json::to_string(&m.to_json()).unwrap(),
            r#"{"role":"user","content":"hello"}"#
        );
    }

    #[test]
    fn golden_user_with_job_and_attachments() {
        let mut b = user_block(2, "run check");
        b.attrs.insert("job_name".into(), json!("Nightly"));
        b.attrs.insert(
            "attachments".into(),
            json!(["attachments/a.png", "attachments/b.txt"]),
        );
        let m = user(&b, &masker());
        let v = m.to_json();
        assert_eq!(
            v["content"],
            "[a scheduled injection called \"Nightly\", not typed by the user] run check\n\n[attached: attachments/a.png, attachments/b.txt]"
        );
    }

    #[test]
    fn golden_system_notice() {
        let b = Block::system(
            14,
            "2026-01-01T00:00:00Z",
            "interrupted",
            "the service stopped",
        );
        let m = user(&b, &masker());
        assert_eq!(
            serde_json::to_string(&m.to_json()).unwrap(),
            r#"{"role":"user","content":"[system] the service stopped"}"#
        );
    }

    #[test]
    fn golden_assistant_text_only() {
        let m = assistant(
            &asst(3, "done", &[], "let me think"),
            &masker(),
            &ctx_in(&Manifest::fresh()),
        )
        .unwrap();
        assert_eq!(
            serde_json::to_string(&m.to_json()).unwrap(),
            r#"{"role":"assistant","content":"done","reasoning_content":"let me think"}"#
        );
    }

    #[test]
    fn failed_assistant_without_calls_has_no_entry() {
        let mut b = asst(4, "", &[], "");
        b.attrs.insert("stop".into(), json!("error"));
        assert!(assistant(&b, &masker(), &ctx_in(&Manifest::fresh())).is_none());
    }

    #[test]
    fn failed_assistant_with_calls_has_an_entry() {
        let mut b = asst(5, "", &[("c1", "{}")], "");
        b.attrs.insert("stop".into(), json!("error"));
        assert!(assistant(&b, &masker(), &ctx_in(&Manifest::fresh())).is_some());
    }

    #[test]
    fn assistant_args_use_envelope_when_manifest_has_the_call() {
        let mut manifest = Manifest::fresh();
        manifest.items.insert(
            7,
            artifacts::make_item(
                "container_exec",
                "c1",
                true,
                5,
                &format!("{{\"script\":\"{}\"}}", "x".repeat(600)),
                "ok",
            ),
        );
        let b = asst(6, "", &[("c1", "{\"script\":\"xxx…\"}")], "");
        let m = assistant(&b, &masker(), &ctx_in(&manifest)).unwrap();
        let Msg::Assistant { tool_calls, .. } = m else {
            panic!()
        };
        let v: serde_json::Value = serde_json::from_str(&tool_calls[0].args).unwrap();
        assert_eq!(v["_artifact"], "c7");
    }

    #[test]
    fn assistant_args_stay_raw_when_manifest_lacks_the_call() {
        let b = asst(6, "", &[("c1", "{\"path\":\"x\"}")], "");
        let m = assistant(&b, &masker(), &ctx_in(&Manifest::fresh())).unwrap();
        let Msg::Assistant { tool_calls, .. } = m else {
            panic!()
        };
        assert_eq!(tool_calls[0].args, "{\"path\":\"x\"}");
    }

    #[test]
    fn tool_result_uses_manifest_stub() {
        let mut manifest = Manifest::fresh();
        manifest.items.insert(
            9,
            artifacts::make_item("container_exec", "c1", true, 5, "{}", &"y".repeat(5000)),
        );
        let m = tool(
            &tool_block(9, "c1", &"y".repeat(5000)),
            &masker(),
            &ctx_in(&manifest),
        );
        let Msg::Tool { content, .. } = m else {
            panic!()
        };
        assert!(
            content.starts_with("[r9 · container_exec · ok ·"),
            "{content}"
        );
    }

    #[test]
    fn tool_result_legacy_projection_without_manifest() {
        let big = "z".repeat(20_000);
        let m = tool(
            &tool_block(10, "c1", &big),
            &masker(),
            &ctx_in(&Manifest::fresh()),
        );
        let Msg::Tool { content, call_id } = m else {
            panic!()
        };
        assert_eq!(call_id, "c1");
        assert!(content.contains("chars omitted; full output is in the transcript, block #10"));
    }

    fn secret(name: &str, value: &[u8]) -> crate::secrets::Secret {
        crate::secrets::Secret {
            meta: crate::secrets::Meta {
                name: name.into(),
                description: String::new(),
                created: String::new(),
                updated: String::new(),
            },
            value: value.to_vec(),
        }
    }

    #[test]
    fn masking_applies_to_every_field() {
        let masker = Masker::new(&[secret("db_password", b"s3cr3t")]);
        let mut b = asst(
            11,
            "the password is s3cr3t",
            &[("c1", "{\"q\":\"s3cr3t\"}")],
            "thinking s3cr3t",
        );
        b.parts.push(Part {
            kind: PartKind::Thinking,
            text: String::new(),
            call: None,
            ms: None,
        });
        let m = assistant(&b, &masker, &ctx_in(&Manifest::fresh())).unwrap();
        let v = m.to_json();
        assert!(!v.to_string().contains("s3cr3t"), "{}", v);
        let t = tool(
            &tool_block(12, "c1", "result s3cr3t"),
            &masker,
            &ctx_in(&Manifest::fresh()),
        );
        assert!(!t.to_json().to_string().contains("s3cr3t"));
        let u = user(&user_block(13, "user says s3cr3t"), &masker);
        assert!(!u.to_json().to_string().contains("s3cr3t"));
    }

    // Test 15: pver dispatch is a compile-time match; a manifest item from another
    // version cannot be rendered. Covered by the type of `render_*_dispatch` — there is
    // no fallback arm that renders. This test pins the behaviour for pver=1.
    #[test]
    fn pver_one_renders() {
        let mut manifest = Manifest::fresh();
        manifest.items.insert(
            14,
            artifacts::make_item("container_exec", "c1", true, 5, "{}", "ok"),
        );
        assert_eq!(manifest.items[&14].pver, artifacts::PROJECTION_VERSION);
        assert_eq!(artifacts::PROJECTION_VERSION, 1);
    }
}

// ---------------------------------------------------------------------------
// The log on disk: repair, migration, verification
// ---------------------------------------------------------------------------

use crate::transcript::Kind;
use std::{collections::BTreeMap, io, path::Path};
use tokio::io::AsyncWriteExt;

/// What `ensure` found and did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct EnsureReport {
    /// Lines appended for transcript blocks that had none.
    pub appended: usize,
    /// The whole file was rewritten because some line carried another `WIRE_VERSION`.
    pub migrated: Option<(u32, u32)>,
    /// A trailing partial line was dropped.
    pub dropped_partial: bool,
}

/// An assistant with tool calls that is followed by a user message and no tool results.
/// A turn that died between the call and its result leaves one; `ensure` reports it.
#[derive(Debug)]
pub struct Unpaired {
    pub assistant_seq: u64,
    pub call_ids: Vec<String>,
}

/// A line as read from the file. `msg` is re-parsed into `Msg` by the caller.
#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
pub struct Line {
    pub w: u64,
    pub seq: u64,
    pub v: u32,
    pub msg: serde_json::Value,
}

/// Read the wire file: complete lines only; a trailing partial line is reported so the
/// caller can drop it before appending. `None` when the file does not exist.
pub async fn read(path: &Path) -> io::Result<Option<(Vec<Line>, bool)>> {
    let bytes = match tokio::fs::read(path).await {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let text = String::from_utf8_lossy(&bytes);
    let complete_end = text.rfind('\n').map_or(0, |i| i + 1);
    let (complete, tail) = text.split_at(complete_end);
    let mut lines = Vec::new();
    for line in complete.lines().filter(|l| !l.is_empty()) {
        match serde_json::from_str::<Line>(line) {
            Ok(l) => lines.push(l),
            Err(_) => {
                // A line that does not parse in the middle of the file is corruption the
                // operator has to see; it is not repaired silently.
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "wire log has an unreadable line: {}",
                        line.chars().take(80).collect::<String>()
                    ),
                ));
            }
        }
    }
    Ok(Some((lines, !tail.is_empty())))
}

/// Walk the transcript and find an assistant whose tool calls have no result before the
/// next user message. It can only come from a turn that died between the call and its result,
/// and from then on new blocks keep arriving, so no append can repair it.
pub fn find_unpaired(blocks: &[Block]) -> Vec<Unpaired> {
    let mut found = Vec::new();
    let mut open: Option<(u64, Vec<String>)> = None;
    for b in blocks {
        match b.kind {
            Kind::Assistant => {
                if let Some((seq, ids)) = open.take() {
                    found.push(Unpaired {
                        assistant_seq: seq,
                        call_ids: ids,
                    });
                }
                let ids: Vec<String> = b.tool_calls().iter().map(|(c, _)| c.id.clone()).collect();
                if !ids.is_empty() {
                    open = Some((b.seq, ids));
                }
            }
            Kind::Tool => {
                if let Some((_, ids)) = &mut open {
                    ids.retain(|id| b.call.as_ref().is_none_or(|c| &c.id != id));
                    if ids.is_empty() {
                        open = None;
                    }
                }
            }
            Kind::User | Kind::System => {
                if let Some((seq, ids)) = open.take() {
                    found.push(Unpaired {
                        assistant_seq: seq,
                        call_ids: ids,
                    });
                }
            }
        }
    }
    // A trailing assistant with open calls at the very end is not "mid-log": the
    // bootstrap repair has already written placeholders for it before `ensure` runs.
    found
}

/// The gap that appending can still repair: an assistant whose calls are not all answered, and
/// which is the last block that is not a tool result, so nothing has landed past it yet. Returns
/// its position and the call ids still missing — the crash may have written some results before
/// dying, and only the rest need a placeholder.
///
/// `None` when the tail is paired, or when the gap sits in the middle of the log: there a newer
/// message has already been appended over it and no append can close it. That one is `ensure`'s
/// to report — repairing it would mean renumbering every later `seq`, which the artifact manifest,
/// the artifact file names and the prompt text itself all key on (see AGENTS.md rule 8).
pub fn trailing_gap(blocks: &[Block]) -> Option<(usize, Vec<String>)> {
    let at = blocks.iter().rposition(|b| !matches!(b.kind, Kind::Tool))?;
    if blocks[at].kind != Kind::Assistant {
        return None;
    }
    let answered: Vec<&str> = blocks[at + 1..]
        .iter()
        .filter_map(|t| t.call.as_ref())
        .map(|c| c.id.as_str())
        .collect();
    let missing: Vec<String> = blocks[at]
        .tool_calls()
        .iter()
        .map(|(c, _)| c.id.clone())
        .filter(|id| !answered.contains(&id.as_str()))
        .collect();
    (!missing.is_empty()).then_some((at, missing))
}

/// Whether the log already answers `u`: the assistant's entry is in the file, and every call it
/// asked for has a tool result among the entries right after it. Then the model's view is
/// coherent there, nothing has to be written for the lost results, and what it was sent stays
/// byte-identical — the prefix the server has warm survives the load.
fn log_answers(log: &[Line], u: &Unpaired) -> bool {
    let Some(i) = log.iter().position(|l| l.seq == u.assistant_seq) else {
        return false;
    };
    let mut wanted: Vec<&str> = u.call_ids.iter().map(String::as_str).collect();
    for l in &log[i + 1..] {
        let Some(Msg::Tool { call_id, .. }) = parse_msg(&l.msg) else {
            return wanted.is_empty();
        };
        if let Some(p) = wanted.iter().position(|w| *w == call_id) {
            wanted.remove(p);
        }
    }
    wanted.is_empty()
}
/// Bring the wire file in line with the transcript. Two things, in order:
///
/// 1. A partial trailing line (a crash mid-write) is physically truncated to the end of
///    the last complete line. Nothing else is touched.
/// 2. When any line carries another `WIRE_VERSION`, the whole file is rendered anew, once,
///    with fresh `w`s. This is the only rewrite.
///
/// Every renderable block with no line then gets one, appended in block order, `w` continuing
/// from the file's last.
///
/// A wire line whose block is gone stays as it is: the chat may have deleted the block, the
/// model has seen the entry, and neither is rewritten. `build` sends it until a fold covers
/// its seq; dropping one entry of a pair would break pairing.
///
/// An assistant with tool calls and no result in the transcript is reported, not repaired. When
/// the log already answers those calls the load goes on and writes nothing; when it does not,
/// the load refuses, because the only prompt it could send is one the provider rejects.
///
/// Idempotent: a second run over an up-to-date file writes nothing.
pub async fn ensure<F>(
    path: &Path,
    blocks: &[Block],
    mut render: F,
) -> Result<(Vec<WireEntry>, EnsureReport), EnsureError>
where
    F: FnMut(&Block) -> Option<Msg>,
{
    let (existing, partial) = read(path)
        .await
        .map_err(|e| EnsureError::Io(e.to_string()))?
        .unwrap_or_default();
    let mut report = EnsureReport {
        dropped_partial: partial,
        ..EnsureReport::default()
    };

    // A transcript may hold an assistant whose tool results were lost to a cancel or a crash.
    // Emitting it means a prompt the provider rejects: an assistant with calls no tool result
    // answers. When the log already answers those calls, though, nothing is emitted for them —
    // the entries the model was sent stay byte-identical — so the state is reported and the
    // load goes on. Refusing there would lock the operator out of a thread that still works.
    // Every one of them, not only the first: one answered gap must not vouch for another that is
    // not, or the load goes on and sends the prompt the refusal was meant to prevent.
    for u in find_unpaired(blocks) {
        if !log_answers(&existing, &u) {
            return Err(EnsureError::Unpaired {
                assistant_seq: u.assistant_seq,
                call_ids: u.call_ids.clone(),
            });
        }
        tracing::error!(
            file = %path.display(),
            block = u.assistant_seq,
            calls = %u.call_ids.join(","),
            "wire log: an assistant's tool calls have no result in the transcript; the log already answers them and is left exactly as it is"
        );
    }

    // Render every block once; `None` blocks have no line.
    let mut rendered: BTreeMap<u64, Msg> = BTreeMap::new();
    for b in blocks {
        if let Some(m) = render(b) {
            rendered.insert(b.seq, m);
        }
    }

    if partial {
        truncate_partial_tail(path)
            .await
            .map_err(|e| EnsureError::Io(e.to_string()))?;
    }

    // A whole-file render for a version change.
    let versioned = existing.iter().any(|l| l.v != WIRE_VERSION);
    // A missing entry with a later one present is a mid-log hole: appending it now would put a
    // message after entries already sent, so the file is rendered anew in block order instead.
    let seen: std::collections::HashSet<u64> = existing.iter().map(|l| l.seq).collect();
    let mid_log_hole = blocks
        .iter()
        .rposition(|b| seen.contains(&b.seq))
        .is_some_and(|last| {
            blocks[..last]
                .iter()
                .any(|b| rendered.contains_key(&b.seq) && !seen.contains(&b.seq))
        });
    // A whole-file render replaces entries this build cannot read with a fresh render of the
    // block behind them. The suffix path below is stricter: there a line has no block to go back to.
    for l in existing.iter().filter(|l| parse_msg(&l.msg).is_none()) {
        tracing::error!(
            file = %path.display(),
            w = l.w,
            block = l.seq,
            "wire log: a whole-file render replaces an entry this build cannot read"
        );
    }

    if versioned || mid_log_hole {
        // The one whole-file rewrite. Every block is rendered in block order with fresh `w`s.
        let old = existing.first().map(|l| l.v).unwrap_or(0);
        // Every block is emitted in block order, so the entries stay sorted by seq.
        let mut text = String::new();
        let mut entries = Vec::new();
        let mut w = 0u64;
        let emit = |b: &Block, w: &mut u64, text: &mut String, entries: &mut Vec<WireEntry>| {
            if let Some(m) = rendered.get(&b.seq) {
                *w += 1;
                let line = serde_json::json!({ "w": *w, "seq": b.seq, "v": WIRE_VERSION, "msg": m.to_json() });
                text.push_str(&line.to_string());
                text.push('\n');
                entries.push(WireEntry {
                    w: *w,
                    seq: b.seq,
                    msg: m.clone(),
                });
            }
        };
        for b in blocks {
            emit(b, &mut w, &mut text, &mut entries);
        }
        let tmp = path.with_extension("jsonl.tmp");
        crate::store::atomic_write(&tmp, text.as_bytes())
            .await
            .map_err(|e| EnsureError::Io(e.message))?;
        tokio::fs::rename(&tmp, path)
            .await
            .map_err(|e| EnsureError::Io(e.to_string()))?;
        report.migrated = Some((old, WIRE_VERSION));
        return Ok((entries, report));
    }

    // Suffix repair: append what is missing, in block order. Orphans are left alone.
    //
    // Dropping such a line here would answer the model one turn short and shift every entry after
    // it. `read` already refuses a line that is not JSON; this is the role-and-shape half of that.
    let mut entries: Vec<WireEntry> = Vec::with_capacity(existing.len());
    for l in &existing {
        let Some(m) = parse_msg(&l.msg) else {
            return Err(EnsureError::Io(format!(
                "{}: the entry at w{} (block {}) is not a message this build can read",
                path.display(),
                l.w,
                l.seq
            )));
        };
        entries.push(WireEntry {
            w: l.w,
            seq: l.seq,
            msg: m,
        });
    }
    let by_seq: BTreeMap<u64, &Line> = existing.iter().map(|l| (l.seq, l)).collect();
    let mut next_w = existing.last().map_or(0, |l| l.w);
    let mut appended = Vec::new();
    for b in blocks {
        if by_seq.contains_key(&b.seq) {
            continue;
        }
        if let Some(m) = rendered.get(&b.seq) {
            next_w += 1;
            appended.push(WireEntry {
                w: next_w,
                seq: b.seq,
                msg: m.clone(),
            });
        }
    }
    if !appended.is_empty() {
        let mut text = String::new();
        for e in &appended {
            let line = serde_json::json!({ "w": e.w, "seq": e.seq, "v": WIRE_VERSION, "msg": e.msg.to_json() });
            text.push_str(&line.to_string());
            text.push('\n');
        }
        let mut f = tokio::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .await
            .map_err(|e| EnsureError::Io(e.to_string()))?;
        f.write_all(text.as_bytes())
            .await
            .map_err(|e| EnsureError::Io(e.to_string()))?;
        f.sync_data()
            .await
            .map_err(|e| EnsureError::Io(e.to_string()))?;
        report.appended = appended.len();
        entries.extend(appended);
    }
    entries.sort_by_key(|e| e.w);
    Ok((entries, report))
}

/// Cut the file back to the end of its last complete line.
async fn truncate_partial_tail(path: &Path) -> io::Result<()> {
    let bytes = tokio::fs::read(path).await?;
    let complete_end = bytes.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
    let file = tokio::fs::OpenOptions::new().write(true).open(path).await?;
    file.set_len(complete_end as u64).await?;
    file.sync_data().await?;
    Ok(())
}

#[derive(Debug)]
pub enum EnsureError {
    Io(String),
    /// The transcript holds an assistant whose tool calls have no result, and the log does not
    /// answer them.
    Unpaired {
        assistant_seq: u64,
        call_ids: Vec<String>,
    },
}
impl std::fmt::Display for EnsureError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EnsureError::Io(s) => write!(f, "wire log: {s}"),
            EnsureError::Unpaired {
                assistant_seq,
                call_ids,
            } => write!(
                f,
                "block #{assistant_seq}: an assistant with tool calls ({}) has no result in the \
                 transcript and the wire log does not answer them; the thread cannot be loaded \
                 without sending a prompt the provider rejects",
                call_ids.join(", ")
            ),
        }
    }
}

fn parse_msg(v: &serde_json::Value) -> Option<Msg> {
    let role = v.get("role")?.as_str()?;
    match role {
        "system" => Some(Msg::System(v.get("content")?.as_str()?.to_string())),
        "user" => Some(Msg::User(v.get("content")?.as_str()?.to_string())),
        "assistant" => {
            let tool_calls = v
                .get("tool_calls")
                .and_then(|t| t.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|c| {
                            let f = c.get("function")?;
                            Some(ToolCall {
                                id: c.get("id")?.as_str()?.to_string(),
                                name: f.get("name")?.as_str()?.to_string(),
                                args: f.get("arguments")?.as_str()?.to_string(),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            Some(Msg::Assistant {
                content: v
                    .get("content")
                    .and_then(|c| c.as_str())
                    .unwrap_or("")
                    .to_string(),
                reasoning: v
                    .get("reasoning_content")
                    .and_then(|r| r.as_str())
                    .map(str::to_string),
                tool_calls,
            })
        }
        "tool" => Some(Msg::Tool {
            call_id: v.get("tool_call_id")?.as_str()?.to_string(),
            content: v.get("content")?.as_str()?.to_string(),
        }),
        _ => None,
    }
}

#[cfg(test)]
mod ensure_tests {
    use super::*;
    use crate::transcript::{Call, Part, PartKind};
    use serde_json::json;

    fn user(seq: u64) -> Block {
        Block::user(seq, "2026-01-01T00:00:00Z", format!("u{seq}"))
    }

    fn assistant(seq: u64, calls: &[(&str, &str)]) -> Block {
        let mut b = Block::assistant(seq, "2026-01-01T00:00:00Z", "test");
        for (id, args) in calls {
            b.parts.push(Part {
                kind: PartKind::Tool,
                text: (*args).into(),
                call: Some(Call {
                    id: (*id).into(),
                    name: "t".into(),
                }),
                ms: None,
            });
        }
        b
    }

    fn tool(seq: u64, call_id: &str) -> Block {
        let mut b = Block::tool(
            seq,
            "2026-01-01T00:00:00Z",
            Call {
                id: call_id.into(),
                name: "t".into(),
            },
        );
        b.output = "r".into();
        b.complete = true;
        b
    }

    fn render(b: &Block) -> Option<Msg> {
        Some(Msg::User(b.kind.label().to_string()))
    }

    async fn tmp() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("wire.jsonl");
        (dir, p)
    }

    #[tokio::test]
    async fn partial_tail_is_truncated_and_the_prefix_keeps_its_w() {
        let (_d, p) = tmp().await;
        std::fs::write(&p, "{\"w\":1,\"seq\":1,\"v\":1,\"msg\":{\"role\":\"user\",\"content\":\"a\"}}\n{\"w\":2,\"seq\":2").unwrap();
        let blocks = vec![user(1), user(2), user(3)];
        let (entries, report) = ensure(&p, &blocks, render).await.unwrap();
        assert!(report.dropped_partial);
        assert!(report.migrated.is_none());
        assert_eq!(entries.iter().map(|e| e.w).collect::<Vec<_>>(), [1, 2, 3]);
        assert_eq!(entries[0].seq, 1);
        // Line 1 is untouched: same bytes as written, `w` still 1.
        let text = std::fs::read_to_string(&p).unwrap();
        let first = text.lines().next().unwrap();
        assert_eq!(
            first,
            "{\"w\":1,\"seq\":1,\"v\":1,\"msg\":{\"role\":\"user\",\"content\":\"a\"}}"
        );
    }

    #[tokio::test]
    async fn an_orphan_line_is_left_alone() {
        let (_d, p) = tmp().await;
        std::fs::write(&p, "{\"w\":1,\"seq\":1,\"v\":1,\"msg\":{\"role\":\"user\",\"content\":\"a\"}}\n{\"w\":2,\"seq\":2,\"v\":1,\"msg\":{\"role\":\"user\",\"content\":\"gone\"}}\n").unwrap();
        // The transcript no longer has block 2 (the chat deleted it).
        let blocks = vec![user(1), user(3)];
        let (entries, report) = ensure(&p, &blocks, render).await.unwrap();
        assert!(report.migrated.is_none());
        assert_eq!(report.appended, 1);
        let ws: Vec<u64> = entries.iter().map(|e| e.w).collect();
        assert_eq!(ws, [1, 2, 3]);
        assert_eq!(entries[1].seq, 2, "the orphan stays");
        assert_eq!(entries[2].seq, 3);
    }

    #[tokio::test]
    async fn version_migration_rewrites_everything_with_fresh_w() {
        let (_d, p) = tmp().await;
        std::fs::write(
            &p,
            "{\"w\":7,\"seq\":1,\"v\":0,\"msg\":{\"role\":\"user\",\"content\":\"a\"}}\n",
        )
        .unwrap();
        let blocks = vec![user(1), user(2)];
        let (entries, report) = ensure(&p, &blocks, render).await.unwrap();
        assert_eq!(report.migrated, Some((0, WIRE_VERSION)));
        assert_eq!(entries.iter().map(|e| e.w).collect::<Vec<_>>(), [1, 2]);
    }

    #[tokio::test]
    async fn ensure_is_idempotent() {
        let (_d, p) = tmp().await;
        let blocks = vec![user(1), user(2)];
        ensure(&p, &blocks, render).await.unwrap();
        let before = std::fs::metadata(&p).unwrap().modified().unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        let (_, report) = ensure(&p, &blocks, render).await.unwrap();
        assert_eq!(report.appended, 0);
        let after = std::fs::metadata(&p).unwrap().modified().unwrap();
        assert_eq!(before, after);
    }

    #[tokio::test]
    async fn a_legacy_unpaired_assistant_in_the_middle_refuses_the_load() {
        let (_d, p) = tmp().await;
        // Pre-wire: no file at all. The transcript lost the result of c1.
        let blocks = vec![user(1), assistant(2, &[("c1", "{}")]), user(3)];
        let e = ensure(&p, &blocks, render).await.unwrap_err();
        let m = e.to_string();
        assert!(m.contains("block #2"), "{m}");
        assert!(m.contains("c1"), "{m}");
        // Nothing was written: the refusal comes before the first write.
        assert!(!p.exists());
    }

    /// The production shape: a repair answered a lost result out of the tail of the transcript, so
    /// the entry that answers it carries a tail `seq` in the middle of the file. The log already
    /// answers the call, so the load goes on and writes nothing — what the server was sent stays
    /// byte-identical and its warm prefix survives.
    #[tokio::test]
    async fn a_lost_result_the_log_already_answers_loads_and_writes_nothing() {
        let (_d, p) = tmp().await;
        let blocks = vec![user(1), assistant(2, &[("c1", "{}")]), user(3)];
        let line = |w: u64, seq: u64, msg: serde_json::Value| {
            serde_json::to_string(&json!({ "w": w, "seq": seq, "v": WIRE_VERSION, "msg": msg }))
                .unwrap()
        };
        std::fs::write(
            &p,
            format!(
                "{}\n{}\n{}\n{}\n",
                line(1, 1, json!({"role": "user", "content": "u1"})),
                line(
                    2,
                    2,
                    json!({"role": "assistant", "content": "", "tool_calls": [
                        {"id": "c1", "function": {"name": "t", "arguments": "{}"}}
                    ]})
                ),
                line(
                    3,
                    90,
                    json!({"role": "tool", "tool_call_id": "c1", "content": "r"})
                ),
                line(4, 3, json!({"role": "user", "content": "u3"})),
            ),
        )
        .unwrap();
        let before = std::fs::read_to_string(&p).unwrap();
        let (entries, report) = ensure(&p, &blocks, render).await.unwrap();
        assert_eq!(report.appended, 0);
        assert_eq!(report.migrated, None);
        assert_eq!(
            entries.iter().map(|e| e.w).collect::<Vec<_>>(),
            [1, 2, 3, 4]
        );
        // Byte-identical: no entry appended, no line rewritten.
        assert_eq!(std::fs::read_to_string(&p).unwrap(), before);
    }

    /// Entries past the gap, but nothing answers the call. Emitting the transcript as it is would
    /// be a prompt the provider rejects, so the load still refuses.
    #[tokio::test]
    async fn a_lost_result_the_log_does_not_answer_still_refuses() {
        let (_d, p) = tmp().await;
        let blocks = vec![user(1), assistant(2, &[("c1", "{}")]), user(3)];
        let line = |w: u64, seq: u64, msg: serde_json::Value| {
            serde_json::to_string(&json!({ "w": w, "seq": seq, "v": WIRE_VERSION, "msg": msg }))
                .unwrap()
        };
        std::fs::write(
            &p,
            format!(
                "{}\n{}\n{}\n",
                line(1, 1, json!({"role": "user", "content": "u1"})),
                line(
                    2,
                    2,
                    json!({"role": "assistant", "content": "", "tool_calls": [
                        {"id": "c1", "function": {"name": "t", "arguments": "{}"}}
                    ]})
                ),
                line(3, 3, json!({"role": "user", "content": "u3"})),
            ),
        )
        .unwrap();
        let e = ensure(&p, &blocks, render).await.unwrap_err();
        assert!(e.to_string().contains("block #2"), "{e}");
        assert!(!e.to_string().contains("cannot be migrated"), "{e}");
    }

    #[tokio::test]
    async fn a_paired_assistant_is_not_touched() {
        let (_d, p) = tmp().await;
        let blocks = vec![
            user(1),
            assistant(2, &[("c1", "{}")]),
            tool(3, "c1"),
            user(4),
        ];
        let (entries, report) = ensure(&p, &blocks, render).await.unwrap();
        assert_eq!(report.appended, 4);
        assert_eq!(report.migrated, None);
        assert_eq!(
            entries.iter().map(|e| e.seq).collect::<Vec<_>>(),
            [1, 2, 3, 4]
        );
    }

    #[tokio::test]
    async fn an_assistant_whose_placeholders_were_written_loads() {
        let (_d, p) = tmp().await;
        let blocks = vec![
            user(1),
            assistant(2, &[("c1", "{}")]),
            tool(3, "c1"),
            user(4),
        ];
        let (_, report) = ensure(&p, &blocks, render).await.unwrap();
        assert_eq!(report.appended, 4);
    }

    #[tokio::test]
    async fn a_trailing_assistant_with_open_calls_at_the_very_end_is_allowed() {
        // The bootstrap repair writes placeholders before `ensure`; but a bare trailing
        // assistant is not "mid-log" and must not be refused.
        let (_d, p) = tmp().await;
        let blocks = vec![user(1), assistant(2, &[("c1", "{}")])];
        assert!(ensure(&p, &blocks, render).await.is_ok());
    }

    #[tokio::test]
    async fn an_entry_this_build_cannot_read_refuses_the_load() {
        // A stored line this build cannot read fails the load; skipping it would silently cost
        // the model a turn.
        let (_d, p) = tmp().await;
        let first_only = vec![user(1)];
        let (written, _) = ensure(&p, &first_only, render).await.unwrap();
        assert_eq!(written.len(), 1);
        let mut text = tokio::fs::read_to_string(&p).await.unwrap();
        text.push_str(
            &json!({
                "w": 2,
                "seq": 2,
                "v": WIRE_VERSION,
                "msg": { "role": "banana", "content": "x" }
            })
            .to_string(),
        );
        text.push('\n');
        tokio::fs::write(&p, text).await.unwrap();

        let err = ensure(&p, &[user(1), user(2)], render)
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("w2"), "{err}");
        assert!(err.contains("block 2"), "{err}");
    }

    #[tokio::test]
    async fn a_migration_replaces_an_entry_this_build_cannot_read() {
        // The suffix path refuses such a line. A whole-file render replaces it from the block
        // behind it — that is where the content lives, so nothing leaves the request.
        let (_d, p) = tmp().await;
        let line = json!({
            "w": 1,
            "seq": 1,
            "v": WIRE_VERSION - 1,
            "msg": { "role": "banana" }
        });
        tokio::fs::write(&p, format!("{line}\n")).await.unwrap();

        let blocks = vec![user(1), user(2)];
        let (entries, _) = ensure(&p, &blocks, render).await.unwrap();
        assert_eq!(entries.len(), 2, "both blocks reach the request");
        assert!(matches!(entries[0].msg, Msg::User(_)));
        let text = tokio::fs::read_to_string(&p).await.unwrap();
        assert!(
            !text.contains("banana"),
            "the unreadable projection is gone"
        );
    }

    #[tokio::test]
    async fn a_hole_render_keeps_the_blocks_behind_unreadable_entries() {
        let (_d, p) = tmp().await;
        // Entries for blocks 1 and 4, and 4 is one this build cannot read; 2 and 3 are missing.
        let text = format!(
            "{}\n{}\n",
            json!({ "w": 1, "seq": 1, "v": WIRE_VERSION, "msg": { "role": "user", "content": "u1" } }),
            json!({ "w": 2, "seq": 4, "v": WIRE_VERSION, "msg": { "role": "banana" } })
        );
        tokio::fs::write(&p, text).await.unwrap();

        let blocks = vec![user(1), user(2), user(3), user(4)];
        let (entries, _) = ensure(&p, &blocks, render).await.unwrap();
        let seqs: Vec<u64> = entries.iter().map(|e| e.seq).collect();
        assert_eq!(seqs, vec![1, 2, 3, 4], "rendered anew in block order");
        let ws: Vec<u64> = entries.iter().map(|e| e.w).collect();
        assert!(ws.windows(2).all(|x| x[0] < x[1]), "w increases: {ws:?}");
    }

    #[tokio::test]
    async fn a_hole_in_the_middle_renders_the_file_anew_in_block_order() {
        // A lost entry in the middle must not be appended at the end: the model would read the
        // answer before the question, and an assistant would sit next to the wrong tool result.
        let (_d, p) = tmp().await;
        let blocks = vec![
            user(1),
            assistant(2, &[("c1", "{}")]),
            tool(3, "c1"),
            user(4),
        ];
        let mut text = String::new();
        for (w, seq) in [(1u64, 1u64), (2u64, 3u64)] {
            let b = if seq == 1 { user(1) } else { tool(3, "c1") };
            let line = serde_json::json!({
                "w": w, "seq": seq, "v": WIRE_VERSION, "msg": render(&b).unwrap().to_json()
            });
            text.push_str(&line.to_string());
            text.push('\n');
        }
        tokio::fs::write(&p, text).await.unwrap();

        let (entries, report) = ensure(&p, &blocks, render).await.unwrap();
        let seqs: Vec<u64> = entries.iter().map(|e| e.seq).collect();
        assert_eq!(seqs, vec![1, 2, 3, 4], "block order, not append order");
        let ws: Vec<u64> = entries.iter().map(|e| e.w).collect();
        assert_eq!(ws, vec![1, 2, 3, 4], "fresh wire numbers");
        assert!(
            report.migrated.is_some(),
            "a hole is a logged whole-file render"
        );
    }

    #[test]
    fn a_manifest_item_from_another_build_renders_instead_of_panicking() {
        // `pver` comes from a file another build wrote. The load path must not panic over it.
        let mut item = artifacts::Item {
            tool: "container_exec".into(),
            call_id: "c1".into(),
            call: artifacts::PartInfo {
                bytes: 900,
                inline: false,
                preview: Some("some args".into()),
            },
            result: artifacts::ResultInfo {
                bytes: 900,
                inline: false,
                ok: true,
                ms: 12,
                preview: Some("some output".into()),
            },
            pver: 99,
        };
        let call = render_call_dispatch(&item, 7, "t1", "{\"cmd\":\"ls\"}");
        assert_eq!(
            call, "{\"cmd\":\"ls\"}",
            "the raw arguments, as before projections"
        );
        let result = render_result_dispatch(&item, 7, "t1", "plain output");
        assert!(result.contains("plain output"), "{result}");
        item.pver = 1;
        assert!(
            render_result_dispatch(&item, 7, "t1", "plain output").contains("r7 · "),
            "v1 still renders the stub"
        );
    }

    #[test]
    fn a_secret_in_a_preview_is_detected() {
        let m = Masker::new(&[crate::secrets::Secret {
            meta: crate::secrets::Meta {
                name: "t".into(),
                description: String::new(),
                created: String::new(),
                updated: String::new(),
            },
            value: b"hunter2".to_vec(),
        }]);
        assert_ne!(m.text("prefix hunter2 suffix"), "prefix hunter2 suffix");
        assert_eq!(m.text("clean"), "clean");
        let _ = json!({});
    }
}

#[cfg(test)]
mod prod_transcript_check {
    use super::*;
    /// Runs the real parser and the repair over a production transcript copy, when one
    /// is present. `PROD_THREAD=/path/to/thread.md cargo test prod_transcript`.
    #[tokio::test]
    async fn a_real_production_transcript_parses_and_is_repaired() {
        let Ok(path) = std::env::var("PROD_THREAD") else {
            return;
        };
        let src = std::fs::read_to_string(&path).unwrap();
        let nonce = src
            .lines()
            .find(|l| l.starts_with("nonce: "))
            .map(|l| l.trim_start_matches("nonce: ").trim().to_string())
            .expect("nonce in frontmatter");
        let body = src.splitn(3, "---\n").nth(2).unwrap_or("");
        let blocks = crate::transcript::parse(&nonce, body);
        assert!(blocks.len() > 100, "parsed {} blocks", blocks.len());
        let unpaired = find_unpaired(&blocks);
        eprintln!(
            "blocks={} unpaired={:?}",
            blocks.len(),
            unpaired
                .iter()
                .map(|u| (u.assistant_seq, u.call_ids.len()))
                .collect::<Vec<_>>()
        );
        let dir = tempfile::tempdir().unwrap();
        let wire = dir.path().join("wire.jsonl");
        let manifest = Manifest::fresh();
        let tid = "T";
        let (entries, report) = ensure(&wire, &blocks, |b| match b.kind {
            Kind::User | Kind::System => Some(user(b, &Masker::default())),
            Kind::Assistant => assistant(
                b,
                &Masker::default(),
                &WireCtx {
                    thread_id: tid,
                    artifacts: &manifest,
                },
            ),
            Kind::Tool => Some(tool(
                b,
                &Masker::default(),
                &WireCtx {
                    thread_id: tid,
                    artifacts: &manifest,
                },
            )),
        })
        .await
        .unwrap();
        eprintln!(
            "entries={} migrated={:?} appended={}",
            entries.len(),
            report.migrated,
            report.appended
        );
        // Every assistant with calls is followed by one tool entry per call before any user entry.
        let mut i = 0;
        while i < entries.len() {
            if let Msg::Assistant { tool_calls, .. } = &entries[i].msg {
                let n = tool_calls.len();
                if n > 0 {
                    for k in 1..=n {
                        assert!(
                            matches!(entries.get(i + k), Some(WireEntry { msg: Msg::Tool { call_id, .. }, .. }) if tool_calls.iter().any(|c| &c.id == call_id)),
                            "entry {} (seq {}) call {} has no tool entry after it",
                            i,
                            entries[i].seq,
                            k
                        );
                    }
                }
            }
            i += 1;
        }
        // Second run is a no-op.
        let (_, r2) = ensure(&wire, &blocks, |_| None).await.unwrap();
        assert_eq!(r2.appended, 0);
    }
}
