//! A scripted stand-in for a real model, so the whole pipeline runs with none.

use super::*;

/// A scripted stand-in for a real model. It streams reasoning, text and a small tool
/// loop so the whole pipeline can be exercised with no model server running.
pub struct MockProvider;
const PLAN_ANSWER: &str = "\
Here's where things stand, as acted out by the built-in **mock provider** in plan mode:

1. Reasoned about the request.
2. Looked at the chat memory with `memory_list`.

Nothing was stored: this chat is in plan mode, so the tools that write were not offered. \
The next step would be to save a note with `memory_write`, which needs the chat switched \
to act mode.
";
#[async_trait]
impl ChatModel for MockProvider {
    async fn stream(&self, req: CompletionRequest) -> Result<ItemStream, LlmError> {
        let available: HashSet<String> = req
            .tools
            .iter()
            .filter_map(|t| {
                t.pointer("/function/name")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .collect();
        // Where are we in the script: tool results delivered since the operator's last message.
        // A `[system]` notice is the service talking, not a new turn. With none of the operator's
        // messages in the request, the turn's start sits in the digest (a fold inside the turn):
        // the script's tool steps are over and the reply finishes the turn.
        let is_operator = |m: &Msg| matches!(m, Msg::User(t) if !t.starts_with("[system]"));
        let step = if req.messages.iter().any(is_operator) {
            req.messages
                .iter()
                .rev()
                .take_while(|m| !is_operator(m))
                .filter(|m| matches!(m, Msg::Tool { .. }))
                .count()
        } else {
            usize::MAX
        };
        let question: String = req
            .messages
            .iter()
            .rev()
            .find_map(|m| match m {
                Msg::User(t) => Some(
                    t.lines()
                        .rev()
                        .find(|l| !l.trim().is_empty())
                        .unwrap_or("")
                        .to_string(),
                ),
                _ => None,
            })
            .unwrap_or_default();
        let question: String = question.chars().take(80).collect();

        let mut script: Vec<(StreamItem, Duration)> = Vec::new();
        match step {
            0 if question.starts_with("notify user") && available.contains("notify") => {
                let args = json!({ "message": "The production deploy is healthy." });
                script.extend(tool_call("call_mock_notify", "notify", &args.to_string()));
            }
            0 if question.starts_with("wait for user") && available.contains("wait_for_user") => {
                let args = json!({
                    "question": "Which environment should I use?",
                    "choices": [
                        { "id": "staging", "title": "Staging" },
                        { "id": "production", "title": "Production — check first" },
                        { "id": "hold", "title": "Neither; wait for me" },
                    ],
                });
                script.extend(tool_call(
                    "call_mock_wait",
                    "wait_for_user",
                    &args.to_string(),
                ));
            }
            0 if question.starts_with("compact the context")
                && available.contains("compact_context") =>
            {
                script.extend(tool_call("call_mock_fold", "compact_context", "{}"));
            }
            0 if available.contains("memory_list") => {
                script.extend(speaking(
                    format!(
                        "The user asked: “{question}”.\nBefore answering I should check what the chat \
                         already knows, so I don't repeat work that an earlier thread already did."
                    ),
                    Part::Reasoning,
                ));
                script.extend(speaking(
                    "Let me look at the chat memory first.".into(),
                    Part::Content,
                ));
                script.extend(tool_call("call_mock_1", "memory_list", "{}"));
            }
            1 if available.contains("memory_write") => {
                script.extend(speaking(
                    "The memory index is in front of me. I'll jot down a note about this request so a \
                     future thread remembers it."
                        .into(),
                    Part::Reasoning,
                ));
                script.extend(speaking(
                    "Saving a short note to memory.".into(),
                    Part::Content,
                ));
                let args = json!({
                    "path": format!("notes/mock-{}.md", ids::ulid().to_lowercase()),
                    "content": format!("# Mock note\n\nAsked: {question}\n\n_Saved by the mock provider._\n"),
                });
                script.extend(tool_call("call_mock_2", "memory_write", &args.to_string()));
            }
            _ => {
                // Only claim what this chat allowed: one in plan mode was never offered `memory_write`.
                let writable = available.contains("memory_write");
                let thought = if writable {
                    "Note saved. Time to answer."
                } else {
                    "Nothing was changed; time to report."
                };
                script.extend(speaking(thought.into(), Part::Reasoning));
                script.extend(speaking(
                    if writable { FINAL_ANSWER } else { PLAN_ANSWER }.to_string(),
                    Part::Content,
                ));
            }
        }
        script.push((
            StreamItem::Finished {
                reason: Some("stop".into()),
                usage: Usage::default(),
            },
            Duration::ZERO,
        ));
        script.push((
            StreamItem::Finished {
                reason: None,
                usage: Usage {
                    input_tokens: Some(512),
                    output_tokens: Some(96),
                    cached_tokens: Some(0),
                },
            },
            Duration::ZERO,
        ));

        Ok(Box::pin(stream::iter(script).then(
            |(item, delay)| async move {
                tokio::time::sleep(delay).await;
                Ok(item)
            },
        )))
    }

    async fn models(&self) -> Result<Vec<String>, LlmError> {
        Ok(vec!["mock:chat".into()])
    }
}
#[derive(Clone, Copy)]
pub(super) enum Part {
    Reasoning,
    Content,
}
/// Split text into small chunks so the UI sees a realistic token cadence.
pub(super) fn speaking(text: String, part: Part) -> Vec<(StreamItem, Duration)> {
    let (kind, chunk, delay): (fn(String) -> StreamItem, usize, u64) = match part {
        Part::Reasoning => (StreamItem::Reasoning, 16, 14),
        Part::Content => (StreamItem::Content, 12, 10),
    };
    text.chars()
        .collect::<Vec<_>>()
        .chunks(chunk)
        .map(|c| (kind(c.iter().collect()), Duration::from_millis(delay)))
        .collect()
}
/// A tool call whose arguments are streamed in two halves.
fn tool_call(id: &str, name: &str, args: &str) -> Vec<(StreamItem, Duration)> {
    let (a, b) = args.split_at(args.len() / 2);
    vec![
        (
            StreamItem::ToolStart {
                index: 0,
                id: id.into(),
                name: name.into(),
            },
            Duration::from_millis(80),
        ),
        (
            StreamItem::ToolArgs {
                index: 0,
                args: a.to_string(),
            },
            Duration::from_millis(40),
        ),
        (
            StreamItem::ToolArgs {
                index: 0,
                args: b.to_string(),
            },
            Duration::from_millis(40),
        ),
    ]
}
