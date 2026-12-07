//! The wire format as it arrives: SSE frames into stream items.

use super::*;

/// Turns an SSE byte stream into complete `data:` payloads.
pub(super) struct Sse<S> {
    upstream: S,
    buf: Vec<u8>,
    data: Option<String>,
    eof: bool,
}
impl<S> Sse<S> {
    pub(super) fn new(upstream: S) -> Self {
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
pub(super) struct Decoded<S> {
    pub(super) sse: Sse<S>,
    pub(super) queue: std::collections::VecDeque<StreamItem>,
    pub(super) done: bool,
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
        // TEMP: the raw usage block from the server, for cache diagnostics.
        tracing::info!(raw = %u, "server usage");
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
pub(super) fn truncate(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut cut = max;
    while cut > 0 && !s.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}…", &s[..cut])
}
