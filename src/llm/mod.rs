//! Model providers. One wire format — OpenAI-compatible chat completions with tool
//! calling and `reasoning_content` streaming — covers Ollama, llama.cpp, LM Studio,
//! mlx-lm and vLLM. A built-in mock provider exercises the whole pipeline without a model.

use std::{
    collections::{BTreeMap, HashSet},
    fmt,
    pin::Pin,
    task::{Context, Poll},
    time::Duration,
};

use async_trait::async_trait;
use futures::{Stream, StreamExt, stream};
use serde_json::{Value, json};

use crate::{config::round2, ids};

pub type ItemStream = Pin<Box<dyn Stream<Item = Result<StreamItem, LlmError>> + Send>>;
#[derive(Debug, Clone)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub args: String,
}
/// One message sent to the model.
#[derive(Debug, Clone)]
pub enum Msg {
    System(String),
    User(String),
    Assistant {
        content: String,
        reasoning: Option<String>,
        tool_calls: Vec<ToolCall>,
    },
    Tool {
        call_id: String,
        content: String,
    },
}
impl Msg {
    pub(crate) fn to_json(&self) -> Value {
        match self {
            Msg::System(text) => json!({ "role": "system", "content": text }),
            Msg::User(text) => json!({ "role": "user", "content": text }),
            Msg::Assistant {
                content,
                reasoning,
                tool_calls,
            } => {
                let mut v = json!({ "role": "assistant", "content": content });
                if let Some(r) = reasoning {
                    v["reasoning_content"] = json!(r);
                }
                if !tool_calls.is_empty() {
                    v["tool_calls"] = tool_calls
                        .iter()
                        .map(|c| {
                            json!({
                                "id": c.id,
                                "type": "function",
                                "function": { "name": c.name, "arguments": clean_args(&c.args) },
                            })
                        })
                        .collect();
                }
                v
            }
            Msg::Tool { call_id, content } => {
                json!({ "role": "tool", "tool_call_id": call_id, "content": content })
            }
        }
    }

    /// Size in bytes, for token estimates.
    #[allow(dead_code)]
    pub fn chars(&self) -> usize {
        match self {
            Msg::System(t) | Msg::User(t) => t.len(),
            Msg::Assistant {
                content,
                reasoning,
                tool_calls,
            } => {
                content.len()
                    + reasoning.as_ref().map_or(0, |r| r.len())
                    + tool_calls
                        .iter()
                        .map(|c| c.args.len() + c.name.len())
                        .sum::<usize>()
            }
            Msg::Tool { content, .. } => content.len(),
        }
    }
}
/// Tool arguments as the wire format expects them: a JSON object string.
pub fn clean_args(raw: &str) -> String {
    let t = raw.trim();
    if t.is_empty() {
        return "{}".into();
    }
    match serde_json::from_str::<Value>(t) {
        // Discard copied v1 stubs in history, not the call ID or its paired error.
        Ok(args) if crate::artifacts::is_call_stub(&args) => "{}".into(),
        Ok(Value::Object(_)) => t.to_string(),
        _ => json!({ "_raw": t }).to_string(),
    }
}
#[derive(Debug)]
pub enum StreamItem {
    Reasoning(String),
    Content(String),
    ToolStart {
        index: usize,
        id: String,
        name: String,
    },
    ToolArgs {
        index: usize,
        args: String,
    },
    Finished {
        reason: Option<String>,
        usage: Usage,
    },
}
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Usage {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    /// How much of the input the server served from its prefix cache. Kept because without
    /// it a prompt that is re-read in full on every call looks exactly like one that is not.
    pub cached_tokens: Option<u64>,
}
impl Usage {
    pub fn merge(&mut self, other: Usage) {
        if other.input_tokens.is_some() {
            self.input_tokens = other.input_tokens;
        }
        if other.output_tokens.is_some() {
            self.output_tokens = other.output_tokens;
        }
        if other.cached_tokens.is_some() {
            self.cached_tokens = other.cached_tokens;
        }
    }

    pub fn to_json(&self) -> Value {
        json!({
            "input": self.input_tokens,
            "output": self.output_tokens,
            "cached": self.cached_tokens
        })
    }
}
#[derive(Debug, Clone)]
pub struct LlmError {
    pub message: String,
}
impl LlmError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }

    fn connect(base: &str, e: reqwest::Error) -> Self {
        Self::new(format!(
            "cannot reach the model server at {base} ({})",
            e.without_url()
        ))
    }
}
#[derive(Debug, Clone)]
pub struct CompletionRequest {
    pub model: String,
    pub messages: Vec<Msg>,
    /// Tool specs in OpenAI format.
    pub tools: Vec<Value>,
    pub max_tokens: usize,
    pub temperature: f32,
    /// Extra request-body fields. A `null` value removes the field instead.
    pub params: BTreeMap<String, Value>,
    /// The conversation this request belongs to. Sent as `x-session-id`: routers stick one
    /// conversation to one backend, and tell conversations apart by this header.
    pub session: Option<String>,
}
impl CompletionRequest {
    pub fn body(&self) -> Value {
        let mut body = json!({
            "model": self.model,
            "messages": self.messages.iter().map(Msg::to_json).collect::<Vec<_>>(),
            "stream": true,
            "stream_options": { "include_usage": true },
            "max_tokens": self.max_tokens,
            "temperature": round2(self.temperature),
        });
        if !self.tools.is_empty() {
            body["tools"] = json!(self.tools);
            body["tool_choice"] = json!("auto");
        }
        for (key, value) in &self.params {
            if value.is_null() {
                if let Some(o) = body.as_object_mut() {
                    o.remove(key);
                }
            } else {
                body[key] = value.clone();
            }
        }
        body
    }
}
#[async_trait]
pub trait ChatModel: Send + Sync {
    async fn stream(&self, req: CompletionRequest) -> Result<ItemStream, LlmError>;
    async fn models(&self) -> Result<Vec<String>, LlmError>;
}
/// Run a stream to its end and gather what was said:
/// (content, reasoning, finish reason, usage).
pub async fn gather(
    mut stream: ItemStream,
) -> Result<(String, String, Option<String>, Usage), LlmError> {
    let mut content = String::new();
    let mut reasoning = String::new();
    let mut reason = None;
    let mut usage = Usage::default();
    while let Some(item) = stream.next().await {
        match item? {
            StreamItem::Reasoning(s) => reasoning.push_str(&s),
            StreamItem::Content(s) => content.push_str(&s),
            StreamItem::Finished {
                reason: Some(r),
                usage: u,
            } => {
                reason = Some(r);
                usage.merge(u);
            }
            StreamItem::Finished {
                reason: None,
                usage: u,
            } => usage.merge(u),
            _ => {}
        }
    }
    Ok((content, reasoning, reason, usage))
}

pub use http::HttpProvider;
pub use mock::MockProvider;
// The mock's scripted answers and the helpers its tests drive. Nothing but test code
// reaches in here, so the bridge is built only for it.

#[cfg(test)]
use mock::{Part, speaking};

// What the children need of each other, kept inside this module.
use sse::{Decoded, Sse, truncate};

pub(crate) const FINAL_ANSWER: &str = "\
Here's what just happened, as acted out by the built-in **mock provider**:

1. Reasoned about the request.
2. Listed the chat memory with `memory_list`.
3. Saved a note with `memory_write`.

> You asked: see above.

```bash
echo \"the tool loop works\"
```

| step | tool           | status |
| ---- | -------------- | ------ |
| 1    | `memory_list`  | ok     |
| 2    | `memory_write` | ok     |

**Tip:** point *LLM endpoint* in the admin settings at Ollama, llama.cpp or LM Studio to \
talk to a real model.
";

mod http;
mod mock;
mod sse;

#[cfg(test)]
mod tests;
