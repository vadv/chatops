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
    fn to_json(&self) -> Value {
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

// ---------------------------------------------------------------------------------------
// OpenAI-compatible HTTP

pub struct HttpProvider {
    base: String,
    key: Option<String>,
    client: reqwest::Client,
}

impl HttpProvider {
    pub fn new(base: String, key: Option<String>, client: reqwest::Client) -> Self {
        Self { base, key, client }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base.trim_end_matches('/'))
    }
}

#[async_trait]
impl ChatModel for HttpProvider {
    async fn stream(&self, req: CompletionRequest) -> Result<ItemStream, LlmError> {
        let mut request = self
            .client
            .post(self.url("/chat/completions"))
            .json(&req.body());
        if let Some(key) = &self.key {
            request = request.bearer_auth(key);
        }
        if let Some(id) = session_id(req.session.as_deref()) {
            request = request.header("x-session-id", id);
        }
        let response = request
            .send()
            .await
            .map_err(|e| LlmError::connect(&self.base, e))?;
        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            return Err(LlmError::new(format!(
                "model server answered {status}: {}",
                truncate(&body, 600)
            )));
        }
        Ok(Box::pin(Decoded {
            sse: Sse::new(response.bytes_stream()),
            queue: Default::default(),
            done: false,
        }))
    }

    async fn models(&self) -> Result<Vec<String>, LlmError> {
        let mut request = self.client.get(self.url("/models"));
        if let Some(key) = &self.key {
            request = request.bearer_auth(key);
        }
        let response = request
            .send()
            .await
            .map_err(|e| LlmError::connect(&self.base, e))?;
        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            return Err(LlmError::new(format!(
                "model server answered {status}: {}",
                truncate(&body, 600)
            )));
        }
        let value: Value = response
            .json()
            .await
            .map_err(|e| LlmError::new(format!("model list is not JSON ({})", e.without_url())))?;
        Ok(value
            .get("data")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|m| m.get("id").and_then(Value::as_str).map(str::to_string))
                    .collect()
            })
            .unwrap_or_default())
    }
}

/// The conversation id as the affinity header takes it: ASCII letters, digits, `._-`, at
/// most 128 characters. None when nothing is left of it.
fn session_id(id: Option<&str>) -> Option<String> {
    let id: String = id?
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        .take(128)
        .collect();
    (!id.is_empty()).then_some(id)
}

/// Turns an SSE byte stream into complete `data:` payloads.
struct Sse<S> {
    upstream: S,
    buf: Vec<u8>,
    data: Option<String>,
    eof: bool,
}

impl<S> Sse<S> {
    fn new(upstream: S) -> Self {
        Self {
            upstream,
            buf: Vec::new(),
            data: None,
            eof: false,
        }
    }

    /// Feed one line; returns a complete event payload when a blank line closes it.
    fn line(&mut self, raw: &[u8]) -> Option<String> {
        let line = String::from_utf8_lossy(raw);
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            return self.data.take().map(|d| d.trim_end().to_string());
        }
        // `event:`, `id:`, `retry:` and comments carry nothing we need.
        if let Some(value) = line.strip_prefix("data:") {
            let data = self.data.get_or_insert_with(String::new);
            data.push_str(value.strip_prefix(' ').unwrap_or(value));
            data.push('\n');
        }
        None
    }
}

impl<S, E> Stream for Sse<S>
where
    S: Stream<Item = Result<bytes::Bytes, E>> + Unpin,
    E: fmt::Display,
{
    type Item = Result<String, LlmError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = &mut *self;
        loop {
            if let Some(i) = this.buf.iter().position(|&b| b == b'\n') {
                let line: Vec<u8> = this.buf.drain(..=i).collect();
                if let Some(data) = this.line(&line) {
                    return Poll::Ready(Some(Ok(data)));
                }
                continue;
            }
            if this.eof {
                if this.buf.is_empty() {
                    // The last event may come without its closing blank line.
                    return Poll::Ready(this.data.take().map(|d| Ok(d.trim_end().to_string())));
                }
                let rest = std::mem::take(&mut this.buf);
                if let Some(data) = this.line(&rest) {
                    return Poll::Ready(Some(Ok(data)));
                }
                continue;
            }
            match this.upstream.poll_next_unpin(cx) {
                Poll::Ready(Some(Ok(chunk))) => this.buf.extend_from_slice(&chunk),
                Poll::Ready(Some(Err(e))) => {
                    return Poll::Ready(Some(Err(LlmError::new(format!(
                        "stream from the model server failed: {e}"
                    )))));
                }
                Poll::Ready(None) => this.eof = true,
                Poll::Pending => return Poll::Pending,
            }
        }
    }
}

/// Decodes SSE payloads into stream items and stops at `[DONE]`.
struct Decoded<S> {
    sse: Sse<S>,
    queue: std::collections::VecDeque<StreamItem>,
    done: bool,
}

impl<S, E> Stream for Decoded<S>
where
    S: Stream<Item = Result<bytes::Bytes, E>> + Unpin,
    E: fmt::Display,
{
    type Item = Result<StreamItem, LlmError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = &mut *self;
        loop {
            if let Some(item) = this.queue.pop_front() {
                return Poll::Ready(Some(Ok(item)));
            }
            if this.done {
                return Poll::Ready(None);
            }
            match this.sse.poll_next_unpin(cx) {
                Poll::Ready(Some(Ok(data))) => {
                    if data.trim() == "[DONE]" {
                        this.done = true;
                    } else {
                        this.queue.extend(decode(&data));
                    }
                }
                Poll::Ready(Some(Err(e))) => {
                    this.done = true;
                    return Poll::Ready(Some(Err(e)));
                }
                Poll::Ready(None) => return Poll::Ready(None),
                Poll::Pending => return Poll::Pending,
            }
        }
    }
}

/// One JSON chunk of a chat-completion stream → zero or more items.
fn decode(data: &str) -> Vec<StreamItem> {
    let Ok(v) = serde_json::from_str::<Value>(data) else {
        return vec![];
    };
    let mut out = Vec::new();

    // Usage-only chunks have empty `choices`.
    if let Some(u) = v.get("usage").filter(|u| !u.is_null()) {
        out.push(StreamItem::Finished {
            reason: None,
            usage: parse_usage(u),
        });
    }
    let Some(choice) = v.get("choices").and_then(|c| c.get(0)) else {
        return out;
    };

    if let Some(delta) = choice.get("delta") {
        let reasoning = delta
            .get("reasoning_content")
            .or_else(|| delta.get("reasoning"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());
        if let Some(r) = reasoning {
            out.push(StreamItem::Reasoning(r.to_string()));
        }
        match delta.get("content") {
            Some(Value::String(s)) if !s.is_empty() => out.push(StreamItem::Content(s.clone())),
            Some(Value::Array(parts)) => {
                for part in parts {
                    if part.get("type").and_then(Value::as_str) == Some("text")
                        && let Some(t) = part
                            .get("text")
                            .and_then(Value::as_str)
                            .filter(|t| !t.is_empty())
                    {
                        out.push(StreamItem::Content(t.to_string()));
                    }
                }
            }
            _ => {}
        }
        if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
            for call in calls {
                let index = call.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                let id = call.get("id").and_then(Value::as_str).unwrap_or("");
                let name = call
                    .pointer("/function/name")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if !id.is_empty() || !name.is_empty() {
                    out.push(StreamItem::ToolStart {
                        index,
                        id: id.to_string(),
                        name: name.to_string(),
                    });
                }
                if let Some(a) = call
                    .pointer("/function/arguments")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    out.push(StreamItem::ToolArgs {
                        index,
                        args: a.to_string(),
                    });
                }
            }
        }
    }

    if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str) {
        out.push(StreamItem::Finished {
            reason: Some(reason.to_string()),
            usage: Usage::default(),
        });
    }
    out
}

fn parse_usage(u: &Value) -> Usage {
    Usage {
        input_tokens: u.get("prompt_tokens").and_then(Value::as_u64),
        output_tokens: u.get("completion_tokens").and_then(Value::as_u64),
        cached_tokens: u
            .get("prompt_tokens_details")
            .and_then(|d| d.get("cached_tokens"))
            .and_then(Value::as_u64),
    }
}

fn truncate(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut cut = max;
    while cut > 0 && !s.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}…", &s[..cut])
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

// ---------------------------------------------------------------------------------------
// Mock

/// A scripted stand-in for a real model. It streams reasoning, text and a small tool
/// loop so the whole pipeline can be exercised with no model server running.
pub struct MockProvider;

const PLAN_ANSWER: &str = "\
Here's where things stand, as acted out by the built-in **mock provider** in plan mode:

1. Reasoned about the request.
2. Looked at the chat memory with `memory_list`.

Nothing was changed: this chat is in plan mode, so only read-only tools were offered. \
The next step would be to save a note with `memory_write`, which needs the chat switched \
to act mode.
";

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
        // Where are we in the script: tool results delivered since the last user message.
        let step = req
            .messages
            .iter()
            .rev()
            .take_while(|m| !matches!(m, Msg::User(_)))
            .filter(|m| matches!(m, Msg::Tool { .. }))
            .count();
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
enum Part {
    Reasoning,
    Content,
}

/// Split text into small chunks so the UI sees a realistic token cadence.
fn speaking(text: String, part: Part) -> Vec<(StreamItem, Duration)> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use futures::stream::iter;
    use std::sync::Arc;

    fn sse_stream(
        chunks: &'static [&'static str],
    ) -> Decoded<impl Stream<Item = Result<bytes::Bytes, std::io::Error>>> {
        Decoded {
            sse: Sse::new(iter(
                chunks
                    .iter()
                    .map(|c| Ok(bytes::Bytes::from_static(c.as_bytes()))),
            )),
            queue: Default::default(),
            done: false,
        }
    }

    fn mock_request(messages: Vec<Msg>) -> CompletionRequest {
        CompletionRequest {
            model: "mock:chat".into(),
            messages,
            tools: vec![
                json!({ "type": "function", "function": { "name": "memory_list" } }),
                json!({ "type": "function", "function": { "name": "memory_write" } }),
            ],
            max_tokens: 512,
            temperature: 0.0,
            params: BTreeMap::new(),
            session: None,
        }
    }

    /// A local OpenAI-compatible server that remembers the one request it was sent.
    async fn recording_server(
        seen: Arc<std::sync::Mutex<Option<(axum::http::HeaderMap, Value)>>>,
    ) -> String {
        let router = axum::Router::new().route(
            "/v1/chat/completions",
            axum::routing::post(move |headers: axum::http::HeaderMap, axum::Json(body): axum::Json<Value>| {
                *seen.lock().unwrap() = Some((headers, body));
                const REPLY: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
                async move { ([(axum::http::header::CONTENT_TYPE, "text/event-stream")], REPLY) }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/v1", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        base
    }

    #[tokio::test]
    async fn request_carries_the_key_and_the_conversation() {
        let seen = Arc::new(std::sync::Mutex::new(None));
        let base = recording_server(seen.clone()).await;
        let provider = HttpProvider::new(base, Some("sk-1".into()), reqwest::Client::new());
        let req = CompletionRequest {
            model: "m".into(),
            messages: vec![Msg::User("hi".into())],
            tools: vec![],
            max_tokens: 100,
            temperature: 0.6,
            params: BTreeMap::new(),
            session: Some("01HXYZ-._ bad chars é".into()),
        };
        let (text, _, reason, _) = gather(provider.stream(req).await.unwrap()).await.unwrap();
        assert_eq!((text.as_str(), reason.as_deref()), ("hi", Some("stop")));

        let (headers, body) = seen.lock().unwrap().take().unwrap();
        let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
        assert_eq!(header("authorization"), Some("Bearer sk-1"));
        assert_eq!(header("x-session-id"), Some("01HXYZ-._badchars"));
        assert_eq!(body["temperature"], 0.6);
        assert_eq!(body["stream"], true);
    }

    #[tokio::test]
    async fn request_without_a_key_or_conversation_sends_neither() {
        let seen = Arc::new(std::sync::Mutex::new(None));
        let base = recording_server(seen.clone()).await;
        let provider = HttpProvider::new(base, None, reqwest::Client::new());
        let mut req = mock_request(vec![Msg::User("hi".into())]);
        req.session = Some(" /// ".into());
        provider
            .stream(req)
            .await
            .unwrap()
            .collect::<Vec<_>>()
            .await;
        let (headers, _) = seen.lock().unwrap().take().unwrap();
        assert!(headers.get("authorization").is_none());
        assert!(headers.get("x-session-id").is_none());
    }

    async fn summarize(messages: Vec<Msg>) -> Vec<String> {
        let items: Vec<StreamItem> = MockProvider
            .stream(mock_request(messages))
            .await
            .unwrap()
            .map(Result::unwrap)
            .collect()
            .await;
        items
            .iter()
            .map(|i| match i {
                StreamItem::Reasoning(s) => format!("R:{s}"),
                StreamItem::Content(s) => format!("C:{s}"),
                StreamItem::ToolStart { index, id, name } => format!("S:{index}:{id}:{name}"),
                StreamItem::ToolArgs { index, args } => format!("A:{index}:{args}"),
                StreamItem::Finished { reason, usage } => {
                    format!("F:{reason:?}:{:?}", usage.input_tokens)
                }
            })
            .collect()
    }

    #[tokio::test]
    async fn decodes_openai_stream_with_tools_and_usage() {
        static CHUNKS: [&str; 10] = [
            "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\",\"reasoning_content\":\"Let me \"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"think.\"}}]}\r\n\r\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"Checking\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\" now.\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"memory_read\",\"arguments\":\"{\\\"path\\\":\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"a.md\\\"}\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":5}}\n\n",
            "data: [DONE]\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"ignored after DONE\"}}]}\n\n",
        ];
        let items: Vec<StreamItem> = sse_stream(&CHUNKS).map(Result::unwrap).collect().await;
        let summary: Vec<String> = items
            .iter()
            .map(|i| match i {
                StreamItem::Reasoning(s) => format!("R:{s}"),
                StreamItem::Content(s) => format!("C:{s}"),
                StreamItem::ToolStart { index, id, name } => format!("S:{index}:{id}:{name}"),
                StreamItem::ToolArgs { index, args } => format!("A:{index}:{args}"),
                StreamItem::Finished { reason, usage } => {
                    format!("F:{reason:?}:{:?}", usage.input_tokens)
                }
            })
            .collect();
        assert_eq!(
            summary,
            vec![
                "R:Let me ".to_string(),
                "R:think.".into(),
                "C:Checking".into(),
                "C: now.".into(),
                "S:0:call_1:memory_read".into(),
                "A:0:{\"path\":".into(),
                "A:0:\"a.md\"}".into(),
                "F:Some(\"tool_calls\"):None".into(),
                "F:None:Some(10)".into(),
            ]
        );
    }

    #[tokio::test]
    async fn handles_reasoning_alias_and_split_chunks() {
        static CHUNKS: [&str; 2] = [
            "data: {\"choices\":[{\"delta\":{\"reasoning\":\"r1\"}}]}\n\ndata: {\"choices\":[{\"delta\":",
            "{\"reasoning_content\":\"r2\"}}]}",
        ];
        let (content, reasoning, reason, _) = gather(Box::pin(sse_stream(&CHUNKS))).await.unwrap();
        assert_eq!(reasoning, "r1r2");
        assert!(content.is_empty());
        assert_eq!(reason, None);
    }

    #[tokio::test]
    async fn stream_error_is_surfaced() {
        let broken = Decoded {
            sse: Sse::new(iter(vec![Err::<bytes::Bytes, _>(std::io::Error::other(
                "boom",
            ))])),
            queue: Default::default(),
            done: false,
        };
        let err = gather(Box::pin(broken)).await.unwrap_err();
        assert!(err.message.contains("boom"));
    }

    #[test]
    fn request_body_applies_params() {
        let req = CompletionRequest {
            model: "m".into(),
            messages: vec![Msg::User("hi".into())],
            tools: vec![json!({ "type": "function", "function": { "name": "t" } })],
            max_tokens: 99,
            temperature: 0.1,
            params: BTreeMap::from([
                ("stream_options".to_string(), Value::Null),
                ("top_p".to_string(), json!(0.9)),
                ("think".to_string(), json!(true)),
            ]),
            session: None,
        };
        let body = req.body();
        assert!(
            body.get("stream_options").is_none(),
            "null removes the field"
        );
        assert_eq!(body["top_p"], 0.9);
        assert_eq!(body["think"], true);
        assert_eq!(body["tool_choice"], "auto");
        assert_eq!(body["messages"][0]["role"], "user");
    }

    #[test]
    fn args_are_always_a_json_object_on_the_wire() {
        assert_eq!(clean_args(""), "{}");
        assert_eq!(clean_args(" {\"a\":1} "), "{\"a\":1}");
        assert!(clean_args("not json").starts_with("{\"_raw\""));
        assert!(clean_args("[1,2]").starts_with("{\"_raw\""));
    }

    #[tokio::test]
    async fn mock_runs_a_two_step_tool_loop() {
        let ask = || vec![Msg::User("How is prod-1?".into())];
        let first = summarize(ask()).await;
        assert!(
            first.iter().any(|s| s.contains("prod-1")),
            "mock reasons about the question"
        );
        assert!(first.iter().any(|s| s == "S:0:call_mock_1:memory_list"));
        assert_eq!(first.iter().filter(|s| s.starts_with('F')).count(), 2);

        let after_list = vec![
            Msg::User("How is prod-1?".into()),
            Msg::Assistant {
                content: String::new(),
                reasoning: None,
                tool_calls: vec![ToolCall {
                    id: "call_mock_1".into(),
                    name: "memory_list".into(),
                    args: "{}".into(),
                }],
            },
            Msg::Tool {
                call_id: "call_mock_1".into(),
                content: "3 files".into(),
            },
        ];
        let second = summarize(after_list).await;
        assert!(second.iter().any(|s| s == "S:0:call_mock_2:memory_write"));

        let after_write = vec![
            Msg::User("How is prod-1?".into()),
            Msg::Assistant {
                content: String::new(),
                reasoning: None,
                tool_calls: vec![ToolCall {
                    id: "call_mock_1".into(),
                    name: "memory_list".into(),
                    args: "{}".into(),
                }],
            },
            Msg::Tool {
                call_id: "call_mock_1".into(),
                content: "3 files".into(),
            },
            Msg::Assistant {
                content: String::new(),
                reasoning: None,
                tool_calls: vec![ToolCall {
                    id: "call_mock_2".into(),
                    name: "memory_write".into(),
                    args: "{}".into(),
                }],
            },
            Msg::Tool {
                call_id: "call_mock_2".into(),
                content: "Wrote 40 bytes".into(),
            },
        ];
        let final_items = summarize(after_write.clone()).await;
        assert!(final_items.iter().any(|s| s == "F:Some(\"stop\"):None"));
        let (content, _, reason, usage) = gather(
            MockProvider
                .stream(mock_request(after_write))
                .await
                .unwrap(),
        )
        .await
        .unwrap();
        assert!(content.contains("mock provider"));
        assert_eq!(reason.as_deref(), Some("stop"));
        assert_eq!(usage.input_tokens, Some(512));
        assert_eq!(MockProvider.models().await.unwrap(), vec!["mock:chat"]);
    }

    #[test]
    fn speaking_splits_into_small_chunks() {
        let items = speaking("abcdef".into(), Part::Content);
        assert_eq!(items.len(), 1);
        assert!(matches!(items[0].0, StreamItem::Content(_)));
    }
}
