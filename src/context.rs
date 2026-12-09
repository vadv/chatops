//! Context construction: the model's view is the wire log, read.
//!
//! ```text
//! system prompt (stable) ─┬─ prompt library entry (the chat's system prompt)
//!                         ├─ runtime notes (how memory and the digest work)
//!                         └─ tool sections
//! thread digest ──────────── rolling summary of the folded-away part
//! wire entries ───────────── every block since the digest, as written at completion
//! volatile tail ──────────── ids, titles, chat note, memory index
//! [service] Now ──────────── the clock, last
//! ```
//!
//! Nothing here renders a block: each wire entry was produced once, when its block completed
//! (`crate::wire`), and is sent as it was produced. That is what keeps the server's prefix cache
//! warm between calls. Budget relief is compaction only — it moves the digest forward and never
//! rewrites what was sent.

use crate::{llm::Msg, wire::WireEntry};

pub struct Ctx<'a> {
    /// The stable head. Names no thread, chat, note, file, or time.
    pub system: String,
    /// The whole wire log, in wire order.
    pub wire: &'a [WireEntry],
    /// Blocks up to this transcript seq are folded into the digest, so their entries are not
    /// sent. The window comes from this pointer, never from `ThreadMeta::digest_w`: a fold that
    /// leaves that mirror behind sends the whole folded history again on every step.
    pub digest_upto: u64,
    /// The digest text, or the line that says nothing is folded yet.
    pub digest: String,
    /// Ids, titles, the chat note, the memory index. Changes often; sent last.
    pub volatile: String,
    /// Wall clock. Last, so a changed second costs nothing before it.
    pub now: String,
    /// Send `volatile` and `now` as trailing system turns. `false` (a continuation-cache server
    /// like basalt) expects them already folded into `system` by `frozen_head`, and trails nothing.
    pub volatile_tail: bool,
    pub budget_tokens: usize,
}

pub struct Built {
    pub messages: Vec<Msg>,
    /// Estimated size of the whole prompt, in tokens, every message counted.
    pub tokens: usize,
    /// `tokens > budget_tokens`. The engine compacts on this; `build` never squeezes.
    pub over_budget: bool,
    /// Where the tokens went, by what carries them.
    pub tally: Tally,
    /// Transcript seq of the first entry included.
    pub window_from: u64,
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

const PER_MESSAGE: usize = 8;

fn tally_of(messages: &[Msg]) -> Tally {
    let mut t = Tally::default();
    for m in messages {
        match m {
            Msg::System(text) => t.system += estimate(text) + PER_MESSAGE,
            Msg::User(text) => t.user += estimate(text) + PER_MESSAGE,
            Msg::Assistant {
                content,
                reasoning,
                tool_calls,
            } => {
                let text = estimate(content);
                let thought = reasoning.as_deref().map_or(0, estimate);
                let calls = tool_calls
                    .iter()
                    .map(|c| estimate(&c.args) + 12)
                    .sum::<usize>();
                let n = text + thought + calls + PER_MESSAGE;
                t.assistant += text;
                t.reasoning += thought;
                t.calls += n - text - thought;
            }
            Msg::Tool { content, .. } => t.results += estimate(content) + PER_MESSAGE,
        }
    }
    t
}

/// The head for a continuation-cache server (basalt): the stable prompt, the volatile tail and the
/// clock joined into one system turn, frozen for the turn so no changing turn trails the conversation
/// and breaks the reuse of everything before it.
pub fn frozen_head(stable: &str, volatile: &str, now: &str) -> String {
    if now.is_empty() {
        format!("{stable}\n\n{volatile}")
    } else {
        format!("{stable}\n\n{volatile}\n\n[service] Now: {now} (UTC).")
    }
}

/// Build the prompt: head, digest, every wire entry after the digest, tail, clock.
pub fn build(ctx: &Ctx) -> Built {
    // Inclusive: `digest_upto` is the last block folded, so the log starts after its entry.
    // The cut is by `w`, never by `seq`: `w` is the append order, `seq` is correlation only and
    // one legacy repair left a tail `seq` in the middle of the file.
    // The same number the `ThreadMeta` mirror keeps, computed from the pointer we trust.
    let folded_w = ctx
        .wire
        .iter()
        .filter(|e| e.seq <= ctx.digest_upto)
        .map(|e| e.w)
        .max()
        .unwrap_or(0);
    let from = ctx.wire.partition_point(|e| e.w <= folded_w);
    let mut messages = Vec::with_capacity(ctx.wire.len() - from + 4);
    messages.push(Msg::System(ctx.system.clone()));
    messages.push(Msg::System(format!("## Thread digest\n\n{}", ctx.digest)));
    messages.extend(ctx.wire[from..].iter().map(|e| e.msg.clone()));
    if ctx.volatile_tail {
        messages.push(Msg::System(ctx.volatile.clone()));
        if !ctx.now.is_empty() {
            messages.push(Msg::System(format!("[service] Now: {} (UTC).", ctx.now)));
        }
    }
    // The tally and the total are one number, not two: the whole prompt is what the six parts
    // carry, so a message is counted once.
    let tally = tally_of(&messages);
    let tokens =
        tally.system + tally.user + tally.assistant + tally.reasoning + tally.calls + tally.results;
    Built {
        messages,
        tokens,
        over_budget: tokens > ctx.budget_tokens,
        tally,
        window_from: ctx.wire.get(from).map_or(0, |e| e.seq),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(w: u64, seq: u64, msg: Msg) -> WireEntry {
        WireEntry { w, seq, msg }
    }

    /// The window follows the block pointer, not the wire numbering. Entries folded into the
    /// digest stay out of the request however they are numbered: when `digest_w` was the guide,
    /// a fold that left it behind sent the whole history again on every later step.
    #[test]
    fn folded_entries_stay_out_when_the_wire_numbering_is_ahead_of_the_pointer() {
        let wire = [
            entry(900, 1, Msg::User("a".into())),
            entry(901, 2, Msg::User("b".into())),
            entry(902, 3, Msg::User("c".into())),
        ];
        let b = build(&ctx(&wire, 2, 1_000));
        assert!(
            b.messages
                .iter()
                .all(|m| m.content() != "a" && m.content() != "b"),
            "folded entries were sent again"
        );
        assert!(b.messages.iter().any(|m| m.content() == "c"));
        assert_eq!(b.window_from, 3);
    }

    fn ctx<'a>(wire: &'a [WireEntry], digest_upto: u64, budget: usize) -> Ctx<'a> {
        Ctx {
            system: "sys".into(),
            wire,
            digest_upto,
            digest: "_(nothing folded)_".into(),
            volatile: "[service] Thread T".into(),
            now: "2026-01-01T00:00:00Z".into(),
            volatile_tail: true,
            budget_tokens: budget,
        }
    }

    #[test]
    fn the_shape_is_head_digest_entries_tail_clock() {
        let wire = [
            entry(1, 1, Msg::User("one".into())),
            entry(
                2,
                2,
                Msg::Assistant {
                    content: "two".into(),
                    reasoning: None,
                    tool_calls: vec![],
                },
            ),
        ];
        let b = build(&ctx(&wire, 0, 1_000));
        let roles: Vec<&str> = b.messages.iter().map(|m| m.role()).collect();
        assert_eq!(
            roles,
            ["system", "system", "user", "assistant", "system", "system"]
        );
        assert!(b.messages[1].content().contains("nothing folded"));
        assert!(b.messages[4].content().contains("Thread T"));
        assert!(b.messages[5].content().starts_with("[service] Now:"));
    }

    /// A continuation-cache provider (basalt) gets the volatile tail and the clock folded into the
    /// head by `frozen_head`, and nothing trails the conversation: the last message is a wire entry,
    /// so the server reuses the whole growing prefix by continuation instead of stopping at the head.
    fn ctx_frozen<'a>(wire: &'a [WireEntry], digest_upto: u64, budget: usize) -> Ctx<'a> {
        Ctx {
            system: frozen_head("sys", "[service] Thread T", "2026-01-01T00:00:00Z"),
            wire,
            digest_upto,
            digest: "_(nothing folded)_".into(),
            volatile: String::new(),
            now: String::new(),
            volatile_tail: false,
            budget_tokens: budget,
        }
    }

    #[test]
    fn basalt_shape_folds_the_tail_into_the_head_and_trails_nothing() {
        let wire = [
            entry(1, 1, Msg::User("one".into())),
            entry(
                2,
                2,
                Msg::Assistant {
                    content: "two".into(),
                    reasoning: None,
                    tool_calls: vec![],
                },
            ),
        ];
        let b = build(&ctx_frozen(&wire, 0, 1_000));
        let roles: Vec<&str> = b.messages.iter().map(|m| m.role()).collect();
        assert_eq!(roles, ["system", "system", "user", "assistant"]);
        assert!(
            b.messages[0].content().contains("Thread T"),
            "head carries the volatile tail"
        );
        assert!(
            b.messages[0].content().contains("[service] Now:"),
            "head carries the clock"
        );
        assert!(b.messages[1].content().contains("nothing folded"));
        assert!(
            matches!(b.messages.last().unwrap(), Msg::Assistant { .. }),
            "the conversation, not a service turn, is last"
        );
    }

    #[test]
    fn basalt_longer_log_keeps_the_shorter_logs_prefix() {
        let base = [
            entry(1, 1, Msg::User("one".into())),
            entry(
                2,
                2,
                Msg::Assistant {
                    content: "two".into(),
                    reasoning: None,
                    tool_calls: vec![],
                },
            ),
        ];
        let mut longer = base.to_vec();
        longer.push(entry(3, 3, Msg::User("three".into())));
        let a = build(&ctx_frozen(&base, 0, 1_000));
        let b = build(&ctx_frozen(&longer, 0, 1_000));
        // No trailing turns to exclude: the whole shorter prompt is a prefix of the longer one.
        for i in 0..a.messages.len() {
            assert_eq!(
                format!("{:?}", a.messages[i]),
                format!("{:?}", b.messages[i]),
                "message {i} changed"
            );
        }
        assert_eq!(b.messages.len(), a.messages.len() + 1);
    }

    #[test]
    fn frozen_head_joins_the_parts_and_omits_an_empty_clock() {
        assert_eq!(
            frozen_head("sys", "vol", "2026-01-01T00:00:00Z"),
            "sys\n\nvol\n\n[service] Now: 2026-01-01T00:00:00Z (UTC)."
        );
        assert_eq!(frozen_head("sys", "vol", ""), "sys\n\nvol");
    }

    /// One legacy repair answered an assistant out of the tail of the transcript, so the entry
    /// that answers it carries a tail `seq` while sitting in the middle of the file. A window cut
    /// by `seq` reads that entry as unfolded even though the fold has passed its assistant, and
    /// opens on a tool result with no call in front of it.
    #[test]
    fn the_window_is_cut_by_w_and_not_by_a_mis_numbered_seq() {
        let wire = [
            entry(1, 1, Msg::User("a".into())),
            entry(
                2,
                2,
                Msg::Assistant {
                    content: String::new(),
                    reasoning: None,
                    tool_calls: vec![crate::llm::ToolCall {
                        id: "c1".into(),
                        name: "t".into(),
                        args: "{}".into(),
                    }],
                },
            ),
            entry(
                3,
                1500,
                Msg::Tool {
                    call_id: "c1".into(),
                    content: "r".into(),
                },
            ),
            entry(4, 3, Msg::User("b".into())),
            entry(5, 4, Msg::User("c".into())),
        ];
        // Folded through seq 3. By `seq` the entry at w=3 is still unfolded — it carries 1500 —
        // so a `seq` cut would start the window there instead of after the fold.
        let b = build(&ctx(&wire, 3, 1_000));
        assert_eq!(b.window_from, 4);
        assert!(
            b.messages.iter().all(|m| !matches!(m, Msg::Tool { .. })),
            "a folded assistant's result was sent with no call in front of it"
        );
        assert!(
            b.messages
                .iter()
                .all(|m| m.content() != "a" && m.content() != "b"),
            "folded entries were sent again"
        );
    }

    #[test]
    fn the_digest_pointer_is_inclusive() {
        let wire = [
            entry(1, 1, Msg::User("a".into())),
            entry(2, 2, Msg::User("b".into())),
            entry(3, 3, Msg::User("c".into())),
        ];
        let b = build(&ctx(&wire, 2, 1_000));
        // w=1 and w=2 are folded; only c remains.
        assert!(
            b.messages
                .iter()
                .all(|m| m.content() != "a" && m.content() != "b")
        );
        assert!(b.messages.iter().any(|m| m.content() == "c"));
        assert_eq!(b.window_from, 3);
    }

    // The invariant the wire log exists for: the prefix of a shorter log is the prefix of
    // a longer one, byte for byte. Whatever was sent once is sent again exactly so.
    #[test]
    fn a_longer_log_keeps_the_shorter_logs_prefix() {
        let base = [
            entry(1, 1, Msg::User("one".into())),
            entry(
                2,
                2,
                Msg::Assistant {
                    content: "two".into(),
                    reasoning: Some("think".into()),
                    tool_calls: vec![],
                },
            ),
            entry(
                3,
                3,
                Msg::Tool {
                    call_id: "c".into(),
                    content: "three".into(),
                },
            ),
        ];
        let mut longer = base.to_vec();
        longer.push(entry(4, 4, Msg::User("four".into())));
        longer.push(entry(
            5,
            5,
            Msg::Assistant {
                content: "five".into(),
                reasoning: None,
                tool_calls: vec![],
            },
        ));
        let a = build(&ctx(&base, 0, 1_000));
        let b = build(&ctx(&longer, 0, 1_000));
        let n = a.messages.len() - 2; // exclude volatile tail + clock
        for i in 0..n {
            assert_eq!(
                format!("{:?}", a.messages[i]),
                format!("{:?}", b.messages[i]),
                "message {i} changed"
            );
        }
        assert_eq!(b.messages.len(), a.messages.len() + 2);
    }

    #[test]
    fn over_budget_counts_every_message_including_the_tail() {
        let wire = [entry(1, 1, Msg::User("x".repeat(600)))];
        // The entry alone is ~208 tokens; tail + clock add more.
        let tight = build(&ctx(&wire, 0, 230));
        assert!(tight.over_budget, "tail must be counted");
        let roomy = build(&ctx(&wire, 0, 1_000));
        assert!(!roomy.over_budget);
    }

    /// The tally is the whole prompt: the six parts add up to `tokens`, so nothing is counted
    /// twice. An assistant message with text, reasoning and a call is the case that used to be
    /// counted by both `msg_tokens` and `tally_of`.
    #[test]
    fn the_tally_adds_up_to_the_whole_prompt() {
        let wire = [
            entry(1, 1, Msg::User("one".into())),
            entry(
                2,
                2,
                Msg::Assistant {
                    content: "a".repeat(300),
                    reasoning: Some("b".repeat(300)),
                    tool_calls: vec![crate::llm::ToolCall {
                        id: "c1".into(),
                        name: "n".into(),
                        args: "{}".into(),
                    }],
                },
            ),
            entry(
                3,
                3,
                Msg::Tool {
                    call_id: "c1".into(),
                    content: "d".repeat(300),
                },
            ),
        ];
        let b = build(&ctx(&wire, 0, 10_000));
        let t = b.tally;
        assert!(t.reasoning > 0);
        assert_eq!(
            t.system + t.user + t.assistant + t.reasoning + t.calls + t.results,
            b.tokens
        );
    }

    #[test]
    fn tally_splits_the_assistant_message() {
        let wire = [entry(
            1,
            1,
            Msg::Assistant {
                content: "a".repeat(300),
                reasoning: Some("b".repeat(300)),
                tool_calls: vec![crate::llm::ToolCall {
                    id: "c".into(),
                    name: "n".into(),
                    args: "{}".into(),
                }],
            },
        )];
        let b = build(&ctx(&wire, 0, 10_000));
        assert!(b.tally.assistant >= 100);
        assert!(b.tally.reasoning >= 100);
        assert!(b.tally.calls >= 12);
    }

    trait Role {
        fn role(&self) -> &'static str;
        fn content(&self) -> String;
    }
    impl Role for Msg {
        fn role(&self) -> &'static str {
            match self {
                Msg::System(_) => "system",
                Msg::User(_) => "user",
                Msg::Assistant { .. } => "assistant",
                Msg::Tool { .. } => "tool",
            }
        }
        fn content(&self) -> String {
            match self {
                Msg::System(t) | Msg::User(t) => t.clone(),
                Msg::Assistant { content, .. } => content.clone(),
                Msg::Tool { content, .. } => content.clone(),
            }
        }
    }
}
