//! Context construction: the transcript is the archive, the prompt is a bounded view over it.
//!
//! ```text
//! system prompt ─┬─ prompt library entry (the chat's system prompt)
//!                ├─ runtime notes (now, ids, how memory and the digest work)
//!                ├─ chat memory index
//!                └─ thread digest ─── rolling summary of the folded-away part
//! recent turns ──── verbatim blocks that fit the budget, oldest first
//! ```
//!
//! When older turns fall out of the window before the digest covers them, `Built::uncovered`
//! tells the engine which blocks to fold into the digest first. If the newest turn alone is
//! too big, the builder escalates through levels — elide old tool results, drop older
//! reasoning, shed the oldest steps, shrink remaining tool results — without ever touching
//! the archive on disk.

use crate::{
    llm::{Msg, ToolCall},
    transcript::{Block, Kind},
};

/// In the newest turn, tool results older than this many are the first to be elided.
const KEEP_RECENT_TOOL_RESULTS: usize = 3;
/// Tool results above this size are sent head + tail with a pointer to the archive.
const MAX_TOOL_RESULT: usize = 12_000;

pub struct Ctx<'a> {
    pub system: String,
    pub blocks: &'a [Block],
    /// Last block seq already folded into the digest.
    pub digest_upto: u64,
    pub budget_tokens: usize,
    /// Wall clock for this call. It goes at the end of the request, never in the system
    /// prompt: a timestamp at the front changes every second, and a changed prefix means
    /// the server re-reads the whole prompt from scratch on every single call.
    pub now: String,
    /// What the model must know but what changes often: the chat note, thread title, the
    /// memory index, the digest. Sent as the last-but-one system message, after the stable
    /// prefix and the transcript, so a change here costs the tail and not the whole prompt.
    pub volatile: String,
    /// Immutable artifact projection manifest for this thread.
    pub artifacts: &'a crate::artifacts::Manifest,
    /// Thread ID for artifact paths in projections.
    pub thread_id: &'a str,
}

pub struct Built {
    pub messages: Vec<Msg>,
    /// Estimated size of the whole prompt, in tokens.
    pub tokens: usize,
    /// Where those tokens went, by what carries them.
    pub tally: Tally,
    /// Seq of the first block that is in the window verbatim.
    pub window_from: u64,
    /// Inclusive block range that is neither in the window nor in the digest.
    pub uncovered: Option<(u64, u64)>,
    /// How hard the builder had to squeeze: 0 as is · 1 old tool results elided ·
    /// 2 older reasoning dropped · 3 oldest steps shed · 4 kept tool results shrunk.
    pub level: usize,
}

/// The prompt's tokens by what carries them — the readout of what the context holds.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Tally {
    /// The system prompt as sent, digest included; the reader of the report splits it.
    pub system: usize,
    /// User messages and service notices.
    pub user: usize,
    pub assistant: usize,
    pub reasoning: usize,
    /// Tool calls: their arguments.
    pub calls: usize,
    /// Tool results, as projected or elided.
    pub results: usize,
}

/// Rough token estimate: three bytes per token. Conservative for code, JSON and Cyrillic.
pub fn estimate(text: &str) -> usize {
    text.len().div_ceil(3)
}

pub fn build(ctx: &Ctx) -> Built {
    let mut built = assemble(ctx);
    // The volatile line goes last. Everything before it — system prompt, digest, the whole
    // transcript — stays byte-identical call after call, which is what lets the server reuse
    // its prefix cache instead of re-reading tens of thousands of tokens every step.
    if !ctx.volatile.is_empty() {
        let n = estimate(&ctx.volatile) + 8;
        built.tokens += n;
        built.tally.system += n;
        built.messages.push(Msg::System(ctx.volatile.clone()));
    }
    if !ctx.now.is_empty() {
        let line = format!("[service] Now: {} (UTC).", ctx.now);
        built.tokens += estimate(&line) + 8;
        built.tally.system += estimate(&line) + 8;
        // A system message, not a user one: the operator's own words are what the transcript
        // shows as theirs, and a service line must not impersonate one. Anything that reads
        // the request from the end (the mock provider counts tool results back to the last
        // user turn) keeps working only while the tail is not a user message.
        built.messages.push(Msg::System(line));
    }
    built
}

fn assemble(ctx: &Ctx) -> Built {
    // A turn starts at every user message; leading service notices join the first turn.
    let mut starts: Vec<usize> = ctx
        .blocks
        .iter()
        .enumerate()
        .filter(|(_, b)| b.kind == Kind::User)
        .map(|(i, _)| i)
        .collect();
    if starts.first().is_some_and(|&i| i > 0) {
        starts.insert(0, 0);
    }
    let turns = starts.len();

    // The newest turn is always in; older ones join while they fit whole.
    let mut avail = ctx.budget_tokens.saturating_sub(estimate(&ctx.system) + 16);
    let mut first = turns.saturating_sub(1);
    if turns > 0 {
        avail = avail.saturating_sub(group_tokens(
            &ctx.blocks[starts[turns - 1]..],
            ctx.artifacts,
            ctx.thread_id,
        ));
        while first > 0 {
            let older = group_tokens(
                &ctx.blocks[starts[first - 1]..starts[first]],
                ctx.artifacts,
                ctx.thread_id,
            );
            if older > avail {
                break;
            }
            avail -= older;
            first -= 1;
        }
    }

    let from = starts.get(first).copied().unwrap_or(0);
    let window = &ctx.blocks[from..];
    let window_from = window.first().map_or(0, |b| b.seq);
    let uncovered = (ctx.digest_upto + 1 < window_from).then(|| (ctx.digest_upto, window_from - 1));

    // Steps (assistant messages) of the newest turn can be shed as a last resort.
    let newest_from = ctx
        .blocks
        .iter()
        .rposition(|b| b.kind == Kind::User)
        .unwrap_or(0);
    let steps = ctx.blocks[newest_from..]
        .iter()
        .filter(|b| b.kind == Kind::Assistant)
        .count();
    let sheddable = 0..steps.saturating_sub(1);

    // Escalation order: elide old results → drop old reasoning → shrink kept results →
    // shed steps → shed steps and shrink. The narrative of the turn is kept as long as possible.
    let mut tightest: Option<(Vec<Msg>, usize, usize, Tally)> = None;
    let candidates = (0..3)
        .map(|level| (level, 0))
        .chain(std::iter::once((4, 0)))
        .chain(sheddable.clone().map(|drop| (3, drop)))
        .chain(sheddable.map(|drop| (4, drop)));
    for (level, drop) in candidates {
        let (messages, tokens, tally) = render(ctx, window, level, drop);
        if tokens <= ctx.budget_tokens {
            return Built {
                messages,
                tokens,
                window_from,
                uncovered,
                level,
                tally,
            };
        }
        tightest = Some((messages, tokens, level, tally));
    }
    // Nothing fit even at the last level: send the smallest thing we have.
    let (messages, tokens, level, tally) = tightest.unwrap_or_else(|| {
        let system = estimate(&ctx.system) + 8;
        (
            vec![Msg::System(ctx.system.clone())],
            system,
            4,
            Tally {
                system,
                ..Tally::default()
            },
        )
    });
    Built {
        messages,
        tokens,
        window_from,
        uncovered,
        level,
        tally,
    }
}

fn group_tokens(blocks: &[Block], manifest: &crate::artifacts::Manifest, thread_id: &str) -> usize {
    blocks
        .iter()
        .map(|b| block_tokens(b, manifest, thread_id) + 8)
        .sum()
}

fn block_tokens(b: &Block, manifest: &crate::artifacts::Manifest, thread_id: &str) -> usize {
    match b.kind {
        Kind::User | Kind::System => estimate(&b.text),
        Kind::Assistant => {
            let args_size: usize = b
                .tool_calls()
                .iter()
                .map(|(c, a)| {
                    manifest
                        .call_seq(&c.id)
                        .and_then(|seq| manifest.lookup(seq).map(|item| (seq, item)))
                        .map(|(seq, item)| {
                            let cleaned = crate::llm::clean_args(a);
                            estimate(&crate::artifacts::render_call(
                                item, seq, thread_id, &cleaned,
                            ))
                        })
                        .unwrap_or_else(|| estimate(a))
                        + 12
                })
                .sum();
            estimate(&b.text()) + estimate(&b.thinking()) + args_size
        }
        Kind::Tool => manifest
            .lookup(b.seq)
            .map(|item| {
                let content = crate::artifacts::render_result(item, b.seq, thread_id, &b.output);
                estimate(&content)
            })
            .unwrap_or_else(|| estimate(&project(&b.output, b.seq, MAX_TOOL_RESULT))),
    }
}

fn resolve_open(
    msgs: &mut Vec<Msg>,
    open: &mut Vec<String>,
    tokens: &mut usize,
    tally: &mut Tally,
) {
    // Tool results must directly follow the assistant message that asked for them.
    for call_id in open.drain(..) {
        put(
            msgs,
            tokens,
            tally,
            |t| &mut t.results,
            Msg::Tool {
                call_id,
                content: "[no result: the turn was interrupted before this tool returned]".into(),
            },
        );
    }
}

/// One message in: its tokens go to the tally as a whole.
fn put(
    msgs: &mut Vec<Msg>,
    tokens: &mut usize,
    tally: &mut Tally,
    to: fn(&mut Tally) -> &mut usize,
    msg: Msg,
) {
    let n = msg.chars().div_ceil(3) + 4;
    *tokens += n;
    *to(tally) += n;
    msgs.push(msg);
}

fn render(ctx: &Ctx, window: &[Block], level: usize, drop: usize) -> (Vec<Msg>, usize, Tally) {
    let cap = if level == 4 {
        MAX_TOOL_RESULT / 4
    } else {
        MAX_TOOL_RESULT
    };
    let mut msgs: Vec<Msg> = vec![Msg::System(ctx.system.clone())];
    let mut tokens = estimate(&ctx.system) + 8;
    let mut tally = Tally {
        system: tokens,
        ..Tally::default()
    };

    let newest_from = window
        .iter()
        .rposition(|b| b.kind == Kind::User)
        .unwrap_or(0);
    let last_assistant = window.iter().rposition(|b| b.kind == Kind::Assistant);
    let tool_blocks: Vec<usize> = window
        .iter()
        .enumerate()
        .filter(|(_, b)| b.kind == Kind::Tool)
        .map(|(i, _)| i)
        .collect();
    let keep_tools_from = tool_blocks.len().saturating_sub(KEEP_RECENT_TOOL_RESULTS);

    let mut step = 0usize; // assistant messages seen in the newest turn
    let mut dropped: Vec<String> = Vec::new(); // call ids belonging to shed steps
    let mut open: Vec<String> = Vec::new(); // tool calls still awaiting a result

    for (i, b) in window.iter().enumerate() {
        let in_newest = i >= newest_from;
        match b.kind {
            Kind::User => {
                resolve_open(&mut msgs, &mut open, &mut tokens, &mut tally);
                let mut text = match b.attrs.get("job_name").and_then(serde_json::Value::as_str) {
                    Some(name) => format!(
                        "[a scheduled injection called \"{name}\", not typed by the user] {}",
                        b.text
                    ),
                    None => b.text.clone(),
                };
                // The model has no eyes: the message names what was attached.
                if let Some(files) = b
                    .attrs
                    .get("attachments")
                    .and_then(serde_json::Value::as_array)
                    && !files.is_empty()
                {
                    let names: Vec<&str> =
                        files.iter().filter_map(serde_json::Value::as_str).collect();
                    text = format!("[attached: {}] {}", names.join(", "), text);
                }
                put(
                    &mut msgs,
                    &mut tokens,
                    &mut tally,
                    |t| &mut t.user,
                    Msg::User(text),
                );
            }
            Kind::System => {
                resolve_open(&mut msgs, &mut open, &mut tokens, &mut tally);
                put(
                    &mut msgs,
                    &mut tokens,
                    &mut tally,
                    |t| &mut t.user,
                    Msg::User(format!("[system] {}", b.text)),
                );
            }
            Kind::Assistant => {
                // A reply that never completed carries nothing the model needs.
                if b.failed() && b.tool_calls().is_empty() {
                    continue;
                }
                let calls = b.tool_calls();
                if level >= 3 && in_newest && step < drop {
                    step += 1;
                    dropped.extend(calls.iter().map(|(c, _)| c.id.clone()));
                    if step == drop {
                        resolve_open(&mut msgs, &mut open, &mut tokens, &mut tally);
                        put(
                            &mut msgs,
                            &mut tokens,
                            &mut tally,
                            |t| &mut t.user,
                            Msg::User(format!(
                                "[{drop} earlier step(s) of this turn were dropped from the context to \
                             fit the window; use thread_read to see them]"
                            )),
                        );
                    }
                    continue;
                }
                resolve_open(&mut msgs, &mut open, &mut tokens, &mut tally);
                // Reasoning is only replayed within the turn the model is still in.
                let reasoning = (in_newest && (level < 2 || Some(i) == last_assistant))
                    .then(|| b.thinking())
                    .filter(|r| !r.is_empty());
                let tool_calls = calls
                    .into_iter()
                    .map(|(call, args)| {
                        open.push(call.id.clone());
                        // Only substitute args for older turns — never the current one.
                        // Substituting inside the active turn would rewrite the prefix
                        // mid-turn and invalidate the entire downstream cache.
                        let args = if !in_newest {
                            ctx.artifacts
                                .call_seq(&call.id)
                                .and_then(|seq| ctx.artifacts.lookup(seq).map(|item| (seq, item)))
                                .map(|(seq, item)| {
                                    let cleaned = crate::llm::clean_args(&args);
                                    crate::artifacts::render_call(
                                        item,
                                        seq,
                                        ctx.thread_id,
                                        &cleaned,
                                    )
                                })
                                .unwrap_or(args)
                        } else {
                            args
                        };
                        ToolCall {
                            id: call.id,
                            name: call.name,
                            args,
                        }
                    })
                    .collect();
                // One message, three kinds of content: its tokens are shared out by their size.
                let reasoning_bytes = reasoning.as_ref().map_or(0, |r| r.len());
                let msg = Msg::Assistant {
                    content: b.text(),
                    reasoning,
                    tool_calls,
                };
                let n = msg.chars().div_ceil(3) + 4;
                let all = msg.chars().max(1);
                let text = n.saturating_mul(b.text().len()) / all;
                let thought = n.saturating_mul(reasoning_bytes) / all;
                tally.assistant += text;
                tally.reasoning += thought;
                tally.calls += n - text - thought;
                tokens += n;
                msgs.push(msg);
                if in_newest {
                    step += 1;
                }
            }
            Kind::Tool => {
                let Some(call) = &b.call else { continue };
                if dropped.contains(&call.id) {
                    continue;
                }
                // Artifact projections apply only to older turns. Inside the active turn
                // the raw output is sent as-is so the prefix stays byte-identical across
                // tool steps — substituting mid-turn would invalidate downstream cache.
                let content = if !in_newest {
                    ctx.artifacts
                        .lookup(b.seq)
                        .map(|item| {
                            crate::artifacts::render_result(item, b.seq, ctx.thread_id, &b.output)
                        })
                        .unwrap_or_else(|| project(&b.output, b.seq, cap))
                } else {
                    let rank = tool_blocks.iter().position(|&t| t == i).unwrap_or(0);
                    let elide = level >= 1 && rank < keep_tools_from;
                    if elide {
                        format!(
                            "[result elided to save context: {} chars; block #{}; use thread_read to see it]",
                            b.output.len(),
                            b.seq
                        )
                    } else {
                        project(&b.output, b.seq, cap)
                    }
                };
                open.retain(|id| id != &call.id);
                put(
                    &mut msgs,
                    &mut tokens,
                    &mut tally,
                    |t| &mut t.results,
                    Msg::Tool {
                        call_id: call.id.clone(),
                        content,
                    },
                );
            }
        }
    }
    resolve_open(&mut msgs, &mut open, &mut tokens, &mut tally);
    (msgs, tokens, tally)
}

/// Head + tail of a large tool output, with a pointer back to the archive.
fn project(output: &str, seq: u64, cap: usize) -> String {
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

    const TS: &str = "2026-11-30T10:00:00.000Z";

    fn user(seq: u64, text: &str) -> Block {
        Block::user(seq, TS, text)
    }

    fn say(seq: u64, text: &str) -> Block {
        let mut b = Block::assistant(seq, TS, "m");
        b.complete = true;
        b.parts.push(Part {
            kind: PartKind::Text,
            text: text.into(),
            call: None,
            ms: None,
        });
        b
    }

    fn call(seq: u64, id: &str) -> Block {
        let mut b = Block::assistant(seq, TS, "m");
        b.complete = true;
        b.parts.push(Part {
            kind: PartKind::Tool,
            text: "{}".into(),
            call: Some(Call {
                id: id.into(),
                name: "t".into(),
            }),
            ms: None,
        });
        b
    }

    fn result(seq: u64, id: &str, output: &str) -> Block {
        let mut b = Block::tool(
            seq,
            TS,
            Call {
                id: id.into(),
                name: "t".into(),
            },
        );
        b.output = output.into();
        b.complete = true;
        b
    }

    /// One user message followed by `n` tool steps with the given result sizes.
    fn tool_turn(sizes: &[usize]) -> Vec<Block> {
        let mut blocks = vec![user(1, "q")];
        for (i, size) in sizes.iter().enumerate() {
            let seq = 2 + (i as u64) * 2;
            let id = format!("c{i}");
            blocks.push(call(seq, &id));
            blocks.push(result(seq + 1, &id, &"y".repeat(*size)));
        }
        blocks
    }

    fn ctx(blocks: &[Block], budget: usize) -> Ctx<'_> {
        ctx_at(blocks, budget, "")
    }

    fn ctx_at<'b>(blocks: &'b [Block], budget: usize, now: &str) -> Ctx<'b> {
        static EMPTY: std::sync::OnceLock<crate::artifacts::Manifest> = std::sync::OnceLock::new();
        Ctx {
            system: "sys".into(),
            blocks,
            digest_upto: 0,
            budget_tokens: budget,
            now: now.into(),
            artifacts: EMPTY.get_or_init(crate::artifacts::Manifest::fresh),
            thread_id: "T1",
            volatile: String::new(),
        }
    }

    /// Everything except the closing clock line must be byte-identical between two calls.
    /// That is what lets a model server reuse its prefix cache: one changing byte near the
    /// head makes it re-read the whole prompt from scratch on every step of every turn, and
    /// the operator pays for the entire context each time.
    #[test]
    fn only_the_closing_clock_line_moves_between_calls() {
        let blocks = tool_turn(&[40, 40]);
        let a = build(&ctx_at(&blocks, 4_096, "2026-12-03T21:00:00+00:00"));
        let b = build(&ctx_at(&blocks, 4_096, "2026-12-03T21:00:07+00:00"));

        let head = |m: &[Msg]| match m.first() {
            Some(Msg::System(s)) => s.clone(),
            other => panic!("no system prompt: {other:?}"),
        };
        assert_eq!(
            head(&a.messages),
            head(&b.messages),
            "the head of the cached prefix must not move"
        );

        let last = |m: &[Msg]| match m.last() {
            Some(Msg::System(s)) => s.clone(),
            other => panic!("no closing line: {other:?}"),
        };
        let ta = last(&a.messages);
        let tb = last(&b.messages);
        assert!(ta.contains("21:00:00"), "{ta}");
        assert!(tb.contains("21:00:07"), "{tb}");

        // The clock is the only difference, and it sits last: everything before it, the
        // system prompt and the whole transcript, is the same request byte for byte.
        let body = |m: &[Msg]| format!("{:?}", &m[..m.len() - 1]);
        assert_eq!(body(&a.messages), body(&b.messages));
    }

    fn roles(messages: &[Msg]) -> Vec<&'static str> {
        messages
            .iter()
            .map(|m| match m {
                Msg::System(_) => "system",
                Msg::User(_) => "user",
                Msg::Assistant { .. } => "assistant",
                Msg::Tool { .. } => "tool",
            })
            .collect()
    }

    #[test]
    fn an_attached_file_is_named_to_the_model() {
        let mut block = user(1, "what is on this screenshot?");
        block.attrs.insert(
            "attachments".into(),
            serde_json::json!(["attachments/shot.png"]),
        );
        let built = build(&ctx(&[block], 100_000));
        let Msg::User(text) = &built.messages[1] else {
            panic!("a user message");
        };
        assert_eq!(
            text,
            "[attached: attachments/shot.png] what is on this screenshot?"
        );
    }

    #[test]
    fn everything_fits_when_the_budget_is_generous() {
        let blocks = [user(1, "one"), say(2, "hi")];
        let built = build(&ctx(&blocks, 100_000));
        assert_eq!(roles(&built.messages), vec!["system", "user", "assistant"]);
        assert_eq!(built.level, 0);
        assert_eq!(built.uncovered, None);
        assert_eq!(built.window_from, 1);
    }

    #[test]
    fn the_tally_adds_up_to_the_whole_prompt() {
        // A turn with every kind of content: the readout must account for every token.
        let blocks = [
            user(1, "list the containers"),
            call(2, "c0"),
            result(3, "c0", &"x".repeat(900)),
            say(4, "done"),
            user(5, "and now?"),
        ];
        for budget in [100_000, 600] {
            let built = build(&ctx(&blocks, budget));
            let t = built.tally;
            assert_eq!(
                t.system + t.user + t.assistant + t.reasoning + t.calls + t.results,
                built.tokens,
                "budget {budget}"
            );
            assert!(
                t.results > 0 && t.calls > 0 && t.user > 0,
                "budget {budget}: {t:?}"
            );
            assert_eq!(t.reasoning, 0, "nothing to reason about in these blocks");
        }
    }

    #[test]
    fn older_turns_that_fall_out_are_reported_for_the_digest() {
        let blocks = [user(1, "one"), say(2, "hi"), user(3, "two"), say(4, "ho")];
        let built = build(&ctx(&blocks, 40));
        assert_eq!(built.uncovered, Some((0, 2)));
        assert_eq!(built.window_from, 3);
        assert!(matches!(built.messages[1], Msg::User(ref t) if t == "two"));

        // Once the digest covers them, nothing is missing.
        let with_digest = Ctx {
            digest_upto: 2,
            ..ctx(&blocks, 40)
        };
        assert_eq!(build(&with_digest).uncovered, None);
    }

    #[test]
    fn failed_replies_are_skipped_and_orphan_calls_get_a_result() {
        let mut failed = say(2, "");
        failed.attrs.insert("stop".into(), json!("error"));
        let blocks = [user(1, "one"), failed];
        let built = build(&ctx(&blocks, 100_000));
        assert_eq!(roles(&built.messages), vec!["system", "user"]);

        let blocks = [user(1, "one"), call(2, "c1")];
        let built = build(&ctx(&blocks, 100_000));
        assert_eq!(
            roles(&built.messages),
            vec!["system", "user", "assistant", "tool"]
        );
        assert!(matches!(&built.messages[3], Msg::Tool { call_id, content }
            if call_id == "c1" && content.contains("no result")));
    }

    #[test]
    fn large_tool_results_are_projected_with_a_pointer() {
        let big = "x".repeat(20_000);
        let blocks = [user(1, "one"), call(2, "c1"), result(3, "c1", &big)];
        let built = build(&ctx(&blocks, 100_000));
        let Msg::Tool { content, .. } = &built.messages[3] else {
            panic!("expected a tool message")
        };
        assert!(content.contains("chars omitted"));
        assert!(content.contains("block #3"));
        assert!(content.starts_with("xxxx") && content.ends_with("xxxx"));
        assert!(content.len() < big.len());
    }

    #[test]
    fn newest_turn_is_elided_first() {
        // Three huge old results, three small recent ones.
        let blocks = tool_turn(&[60_000, 60_000, 60_000, 300, 300, 300]);
        assert_eq!(build(&ctx(&blocks, 100_000)).level, 0);

        let medium = build(&ctx(&blocks, 5_000));
        assert_eq!(medium.level, 1, "eliding old tool results should be enough");
        assert!(medium.tokens <= 5_000);
        let Msg::Tool { content, .. } = &medium.messages[3] else {
            panic!("expected a tool message")
        };
        assert!(
            content.contains("elided"),
            "the oldest result is elided first"
        );
        let Msg::Tool { content, .. } = &medium.messages[13] else {
            panic!("expected a tool message")
        };
        assert_eq!(content.len(), 300, "recent results stay verbatim");
    }

    #[test]
    fn newest_turn_sheds_oldest_steps_when_needed() {
        let blocks = tool_turn(&[60_000, 60_000, 60_000, 300, 300, 300]);
        let tiny = build(&ctx(&blocks, 330));
        assert_eq!(tiny.level, 3);
        assert!(tiny.tokens <= 330, "{}", tiny.tokens);
        assert!(
            tiny.messages
                .iter()
                .any(|m| matches!(m, Msg::User(t) if t.contains("dropped from the context")))
        );
        // Every assistant that still asks for a tool still has its answers right after it.
        for (i, m) in tiny.messages.iter().enumerate() {
            if let Msg::Assistant { tool_calls, .. } = m {
                for c in tool_calls {
                    let answered = tiny.messages[i + 1..]
                        .iter()
                        .take_while(|m| matches!(m, Msg::Tool { .. }))
                        .any(|m| matches!(m, Msg::Tool { call_id, .. } if call_id == &c.id));
                    assert!(answered, "call {} lost its result", c.id);
                }
            }
        }
    }

    #[test]
    fn kept_results_are_shrunk_before_steps_are_shed() {
        // Six mid-size results: three stay in full, which is more than the budget allows.
        let blocks = tool_turn(&[6_000, 6_000, 6_000, 6_000, 6_000, 6_000]);
        assert_eq!(build(&ctx(&blocks, 100_000)).level, 0);
        let built = build(&ctx(&blocks, 5_000));
        assert_eq!(built.level, 4);
        assert!(built.tokens <= 5_000, "{}", built.tokens);
        let shrunk: Vec<&Msg> = built
            .messages
            .iter()
            .filter(|m| matches!(m, Msg::Tool { content, .. } if content.contains("chars omitted")))
            .collect();
        assert_eq!(shrunk.len(), 3, "the three kept results are shrunk");
    }

    #[test]
    fn reasoning_is_replayed_only_in_the_newest_turn() {
        let mut first = say(2, "a");
        first.parts.push(Part {
            kind: PartKind::Thinking,
            text: "old thought".into(),
            call: None,
            ms: None,
        });
        let mut last = say(4, "b");
        last.parts.push(Part {
            kind: PartKind::Thinking,
            text: "fresh thought".into(),
            call: None,
            ms: None,
        });
        let blocks = [user(1, "one"), first, user(3, "two"), last];
        let built = build(&ctx(&blocks, 100_000));
        let Msg::Assistant { reasoning, .. } = &built.messages[2] else {
            panic!("expected an assistant message")
        };
        assert!(reasoning.is_none(), "older turns do not replay reasoning");
        let Msg::Assistant { reasoning, .. } = &built.messages[4] else {
            panic!("expected an assistant message")
        };
        assert_eq!(reasoning.as_deref(), Some("fresh thought"));
    }

    #[test]
    fn injections_say_where_they_come_from() {
        let mut b = user(1, "check the certificates");
        b.attrs.insert("job_name".into(), json!("Nightly check"));
        let plain = user(2, "and the disks");
        let built = build(&ctx(&[b, plain], 100_000));
        assert!(
            matches!(&built.messages[1], Msg::User(t) if t == "[a scheduled injection called \"Nightly check\", not typed by the user] check the certificates")
        );
        assert!(matches!(&built.messages[2], Msg::User(t) if t == "and the disks"));
    }

    #[test]
    fn system_notices_travel_as_bracketed_user_messages() {
        let blocks = [
            user(1, "one"),
            say(2, "hi"),
            Block::system(3, TS, "compaction", "folded"),
        ];
        let built = build(&ctx(&blocks, 100_000));
        assert!(matches!(&built.messages[3], Msg::User(t) if t == "[system] folded"));
    }

    #[test]
    fn empty_transcript_is_just_the_system_prompt() {
        let built = build(&ctx(&[], 1_000));
        assert_eq!(roles(&built.messages), vec!["system"]);
        assert_eq!(built.uncovered, None);
    }
}

#[cfg(test)]
mod cache_tests {
    use super::*;
    use crate::artifacts::Manifest;
    use crate::transcript::{Call, Part, PartKind};

    fn tool_block(seq: u64, call_id: &str, output: &str) -> Block {
        let mut b = Block::tool(
            seq,
            "2024-01-01T00:00:00Z",
            Call {
                id: call_id.into(),
                name: "container_exec".into(),
            },
        );
        b.output = output.into();
        b.complete = true;
        b.attrs.insert("ok".into(), serde_json::json!(true));
        b.attrs.insert("ms".into(), serde_json::json!(100));
        b
    }

    fn assistant_with_call(seq: u64, call_id: &str, args: &str) -> Block {
        let mut b = Block::assistant(seq, "2024-01-01T00:00:00Z", "test");
        b.parts.push(Part {
            kind: PartKind::Tool,
            text: args.into(),
            call: Some(Call {
                id: call_id.into(),
                name: "container_exec".into(),
            }),
            ms: None,
        });
        b
    }

    // Regression: adding a new tool result must not change earlier messages.
    // This is the property that keeps the model server's prefix cache warm.
    #[test]
    fn adding_a_tool_result_does_not_rewrite_earlier_messages() {
        let manifest = Manifest::fresh();
        let base = vec![
            Block::user(1, "2024-01-01T00:00:00Z", "hello"),
            assistant_with_call(2, "c1", "{\"cmd\":\"ls\"}"),
            tool_block(3, "c1", "file1\nfile2"),
        ];
        let mut extended = base.clone();
        extended.push(assistant_with_call(4, "c2", "{\"cmd\":\"pwd\"}"));
        extended.push(tool_block(5, "c2", "/workspace"));

        let ctx_base = Ctx {
            system: "sys".into(),
            blocks: &base,
            digest_upto: 0,
            budget_tokens: 100_000,
            now: String::new(),
            artifacts: &manifest,
            thread_id: "T",
            volatile: String::new(),
        };
        let ctx_ext = Ctx {
            system: "sys".into(),
            blocks: &extended,
            digest_upto: 0,
            budget_tokens: 100_000,
            now: String::new(),
            artifacts: &manifest,
            thread_id: "T",
            volatile: String::new(),
        };
        let a = build(&ctx_base);
        let b = build(&ctx_ext);

        // Everything that was sent before must be byte-identical now.
        for (i, (m1, m2)) in a.messages.iter().zip(b.messages.iter()).enumerate() {
            let j1 = format!("{:?}", m1);
            let j2 = format!("{:?}", m2);
            assert_eq!(j1, j2, "message {i} changed when a tool result was added");
        }
    }

    // Regression: a manifest entry for an OLD block (previous turn) must not
    // affect the CURRENT turn's messages.
    #[test]
    fn manifest_entries_for_old_turns_do_not_touch_the_current_turn() {
        let mut manifest = Manifest::fresh();
        manifest.items.insert(
            3,
            crate::artifacts::make_item(
                "container_exec",
                "c1",
                true,
                100,
                "{\"cmd\":\"ls\"}",
                "file1\nfile2",
            ),
        );

        let mut blocks = vec![
            Block::user(1, "2024-01-01T00:00:00Z", "turn one"),
            assistant_with_call(2, "c1", "{\"cmd\":\"ls\"}"),
            tool_block(3, "c1", "file1\nfile2"),
            Block::user(4, "2024-01-01T00:00:01Z", "turn two"),
            assistant_with_call(5, "c2", "{\"cmd\":\"pwd\"}"),
            tool_block(6, "c2", "/workspace"),
        ];

        let ctx1 = Ctx {
            system: "sys".into(),
            blocks: &blocks,
            digest_upto: 0,
            budget_tokens: 100_000,
            now: String::new(),
            artifacts: &manifest,
            thread_id: "T",
            volatile: String::new(),
        };
        let first = build(&ctx1);

        // Add a new step to the current turn.
        blocks.push(assistant_with_call(7, "c3", "{\"cmd\":\"whoami\"}"));
        blocks.push(tool_block(8, "c3", "agent"));
        let ctx2 = Ctx {
            system: "sys".into(),
            blocks: &blocks,
            digest_upto: 0,
            budget_tokens: 100_000,
            now: String::new(),
            artifacts: &manifest,
            thread_id: "T",
            volatile: String::new(),
        };
        let second = build(&ctx2);

        for (i, (m1, m2)) in first
            .messages
            .iter()
            .zip(second.messages.iter())
            .enumerate()
        {
            let j1 = format!("{:?}", m1);
            let j2 = format!("{:?}", m2);
            assert_eq!(j1, j2, "message {i} changed inside the current turn");
        }
    }
}

#[cfg(test)]
mod cache_tests_window {
    use super::*;
    use crate::artifacts::Manifest;
    use crate::transcript::{Call, Part, PartKind};

    fn tool_block(seq: u64, call_id: &str, output: &str) -> Block {
        let mut b = Block::tool(
            seq,
            "2024-01-01T00:00:00Z",
            Call {
                id: call_id.into(),
                name: "container_exec".into(),
            },
        );
        b.output = output.into();
        b.complete = true;
        b.attrs.insert("ok".into(), serde_json::json!(true));
        b.attrs.insert("ms".into(), serde_json::json!(100));
        b
    }
    fn assistant_with_call(seq: u64, call_id: &str, args: &str) -> Block {
        let mut b = Block::assistant(seq, "2024-01-01T00:00:00Z", "test");
        b.parts.push(Part {
            kind: PartKind::Tool,
            text: args.into(),
            call: Some(Call {
                id: call_id.into(),
                name: "container_exec".into(),
            }),
            ms: None,
        });
        b
    }

    // Budget tight: the window must not shift when a new step is added, or the
    // first message changes and the whole prefix is lost.
    #[test]
    fn tight_budget_window_start_does_not_shift_when_a_step_is_added() {
        let manifest = Manifest::fresh();
        let mut blocks = vec![Block::user(1, "2024-01-01T00:00:00Z", "turn")];
        let mut seq = 2;
        for i in 0..20 {
            blocks.push(assistant_with_call(
                seq,
                &format!("c{i}"),
                "{\"cmd\":\"ls\"}",
            ));
            blocks.push(tool_block(seq + 1, &format!("c{i}"), &"x".repeat(400)));
            seq += 2;
        }
        let before = build(&Ctx {
            system: "sys".into(),
            blocks: &blocks,
            digest_upto: 0,
            budget_tokens: 5_000,
            now: String::new(),
            artifacts: &manifest,
            thread_id: "T",
            volatile: String::new(),
        });
        blocks.push(assistant_with_call(seq, "cnew", "{\"cmd\":\"pwd\"}"));
        blocks.push(tool_block(seq + 1, "cnew", "/workspace"));
        let after = build(&Ctx {
            system: "sys".into(),
            blocks: &blocks,
            digest_upto: 0,
            budget_tokens: 5_000,
            now: String::new(),
            artifacts: &manifest,
            thread_id: "T",
            volatile: String::new(),
        });
        assert_eq!(
            before.window_from, after.window_from,
            "window start moved: {} -> {}",
            before.window_from, after.window_from
        );
        assert_eq!(before.level, after.level, "squeeze level changed");
        // The elide ranks are relative to the newest tool block; a new step shifts them.
        let n = before.messages.len().min(after.messages.len());
        let mut diff = None;
        for i in 0..n {
            if format!("{:?}", before.messages[i]) != format!("{:?}", after.messages[i]) {
                diff = Some(i);
                break;
            }
        }
        if let Some(i) = diff {
            panic!(
                "message {i} changed; before level={} after level={}",
                before.level, after.level
            );
        }
    }
}
