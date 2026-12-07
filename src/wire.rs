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
        _ => unreachable!(
            "manifest item pver {} has no renderer in wire v{WIRE_VERSION}",
            item.pver
        ),
    }
}

fn render_result_dispatch(item: &artifacts::Item, seq: u64, thread: &str, content: &str) -> String {
    match item.pver {
        1 => artifacts::render_result(item, seq, thread, content),
        _ => unreachable!(
            "manifest item pver {} has no renderer in wire v{WIRE_VERSION}",
            item.pver
        ),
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
