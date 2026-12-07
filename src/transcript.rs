//! Thread transcripts: append-only markdown files that are the source of truth for a thread.
//!
//! ```text
//! ---
//! id: 01J…
//! chat: 01J…
//! nonce: K7Qp2vXn9a
//! created: 2026-11-30T10:00:00.000Z
//! ---
//! <!--⌁K7Qp2vXn9a user 1 {"ts":"2026-11-30T10:00:00.000Z"} -->
//! Check disk on prod-1
//! <!--⌁K7Qp2vXn9a end -->
//!
//! <!--⌁K7Qp2vXn9a assistant 2 {"ts":"…","model":"qwen3"} -->
//! <!--⌁K7Qp2vXn9a thinking -->
//! Look at memory first…
//! <!--⌁K7Qp2vXn9a /thinking -->
//! <!--⌁K7Qp2vXn9a text -->
//! I'll check the notes for **prod-1**.
//! <!--⌁K7Qp2vXn9a /text -->
//! <!--⌁K7Qp2vXn9a call {"id":"call_1","name":"memory_search"} -->
//! {"query":"prod-1"}
//! <!--⌁K7Qp2vXn9a /call -->
//! <!--⌁K7Qp2vXn9a end -->
//!
//! <!--⌁K7Qp2vXn9a tool 3 {"call":"call_1","name":"memory_search","ok":true,"ms":4} -->
//! <!--⌁K7Qp2vXn9a result -->
//! memory/hosts.md:3: prod-1 — 10.0.0.11
//! <!--⌁K7Qp2vXn9a /result -->
//! <!--⌁K7Qp2vXn9a end -->
//! ```
//!
//! The `end` marker carries what is only known once the block is done (stop reason,
//! duration, token usage). Structural lines are whole-line HTML comments carrying the
//! file's random nonce: invisible
//! when the markdown is rendered, and impossible to collide with model or user content.
//! A content line that does start with the marker prefix gets a zero-width space inserted
//! after `<!--` on write and is restored on read.

use std::{borrow::Cow, io, path::Path};

use serde_json::{Map, Value, json};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

/// Start of every structural line.
pub const MARK: &str = "<!--⌁";
/// Escaped form of [`MARK`] inside content.
const ESC: &str = "<!--\u{200B}⌁";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    User,
    Assistant,
    Tool,
    System,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Assistant => "assistant",
            Self::Tool => "tool",
            Self::System => "system",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        match s {
            "user" => Some(Self::User),
            "assistant" => Some(Self::Assistant),
            "tool" => Some(Self::Tool),
            "system" => Some(Self::System),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PartKind {
    Thinking,
    Text,
    Tool,
}

impl PartKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Thinking => "thinking",
            Self::Text => "text",
            Self::Tool => "call",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Call {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part {
    pub kind: PartKind,
    /// Thinking/text content, or the raw arguments string for a tool part.
    pub text: String,
    pub call: Option<Call>,
    /// How long the model spent on this part, when known.
    pub ms: Option<u64>,
}

impl Part {
    pub fn to_api(&self) -> Value {
        match self.kind {
            PartKind::Thinking | PartKind::Text => {
                json!({ "t": self.kind.label(), "text": self.text, "ms": self.ms })
            }
            PartKind::Tool => {
                let call = self.call.as_ref();
                json!({
                    "t": "tool",
                    "id": call.map(|c| c.id.as_str()).unwrap_or(""),
                    "name": call.map(|c| c.name.as_str()).unwrap_or(""),
                    "args": self.text,
                    "input": parse_args(&self.text),
                    "ms": self.ms,
                })
            }
        }
    }
}

/// One entry of the transcript. Maps 1:1 to what the UI shows and (almost) 1:1 to
/// the messages sent to the model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    pub seq: u64,
    pub kind: Kind,
    pub ts: String,
    /// Kind-specific extras: `model`, `stop`, `usage`, `code`, `ok`, `ms`, ...
    pub attrs: Map<String, Value>,
    /// User/system message text.
    pub text: String,
    /// Ordered content of an assistant message.
    pub parts: Vec<Part>,
    /// The call a tool block answers.
    pub call: Option<Call>,
    /// Tool output.
    pub output: String,
    /// Whether the `end` marker has been written.
    pub complete: bool,
    /// Part left open when the file was cut off; only meaningful for an incomplete trailing block.
    pub open_part: Option<&'static str>,
}

impl Block {
    pub fn user(seq: u64, ts: impl Into<String>, text: impl Into<String>) -> Self {
        let mut b = Self::empty(seq, Kind::User, ts);
        b.text = text.into();
        b
    }

    pub fn system(seq: u64, ts: impl Into<String>, code: &str, text: impl Into<String>) -> Self {
        let mut b = Self::empty(seq, Kind::System, ts);
        b.text = text.into();
        b.attrs.insert("code".into(), json!(code));
        b
    }

    pub fn assistant(seq: u64, ts: impl Into<String>, model: &str) -> Self {
        let mut b = Self::empty(seq, Kind::Assistant, ts);
        b.attrs.insert("model".into(), json!(model));
        b
    }

    pub fn tool(seq: u64, ts: impl Into<String>, call: Call) -> Self {
        let mut b = Self::empty(seq, Kind::Tool, ts);
        b.attrs.insert("call".into(), json!(call.id));
        b.attrs.insert("name".into(), json!(call.name));
        b.call = Some(call);
        b
    }

    fn empty(seq: u64, kind: Kind, ts: impl Into<String>) -> Self {
        Self {
            seq,
            kind,
            ts: ts.into(),
            attrs: Map::new(),
            text: String::new(),
            parts: Vec::new(),
            call: None,
            output: String::new(),
            // User and system blocks are written whole, so they are complete the moment they exist.
            complete: matches!(kind, Kind::User | Kind::System),
            open_part: None,
        }
    }

    /// Message text: the body for user/system, concatenated text parts for an assistant.
    pub fn text(&self) -> String {
        match self.kind {
            Kind::Assistant => {
                let parts: Vec<&str> = self
                    .parts
                    .iter()
                    .filter(|p| p.kind == PartKind::Text && !p.text.is_empty())
                    .map(|p| p.text.as_str())
                    .collect();
                parts.join("\n\n")
            }
            _ => self.text.clone(),
        }
    }

    pub fn thinking(&self) -> String {
        self.parts
            .iter()
            .filter(|p| p.kind == PartKind::Thinking)
            .map(|p| p.text.as_str())
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    /// Tool calls issued by an assistant message, with their raw argument strings.
    pub fn tool_calls(&self) -> Vec<(Call, String)> {
        self.parts
            .iter()
            .filter(|p| p.kind == PartKind::Tool)
            .filter_map(|p| p.call.clone().map(|c| (c, p.text.clone())))
            .collect()
    }

    pub fn stop(&self) -> Option<&str> {
        self.attrs.get("stop").and_then(Value::as_str)
    }

    /// The reply never completed: errored, interrupted by a restart, or stopped by the user.
    pub fn failed(&self) -> bool {
        matches!(self.stop(), Some("error" | "interrupted" | "stopped"))
    }

    pub fn to_api(&self) -> Value {
        let mut v = Map::new();
        v.insert("seq".into(), json!(self.seq));
        v.insert("kind".into(), json!(self.kind.label()));
        v.insert("ts".into(), json!(self.ts));
        v.insert("complete".into(), json!(self.complete));
        match self.kind {
            Kind::User | Kind::System => {
                v.insert("text".into(), json!(self.text));
            }
            Kind::Assistant => {
                v.insert(
                    "parts".into(),
                    Value::Array(self.parts.iter().map(Part::to_api).collect()),
                );
            }
            Kind::Tool => {
                v.insert("output".into(), json!(self.output));
            }
        }
        for (k, val) in &self.attrs {
            v.insert(k.clone(), val.clone());
        }
        Value::Object(v)
    }
}

/// Parse tool arguments leniently: `{}` when empty, `null` when not valid JSON.
pub fn parse_args(raw: &str) -> Value {
    if raw.trim().is_empty() {
        return json!({});
    }
    serde_json::from_str(raw).unwrap_or(Value::Null)
}

pub fn m_open(nonce: &str, b: &Block) -> String {
    let mut attrs = Map::new();
    attrs.insert("ts".into(), json!(b.ts));
    attrs.extend(b.attrs.iter().map(|(k, v)| (k.clone(), v.clone())));
    format!(
        "{MARK}{nonce} {} {} {} -->\n",
        b.kind.label(),
        b.seq,
        Value::Object(attrs)
    )
}

pub fn m_end(nonce: &str, attrs: Option<&Value>) -> String {
    match attrs {
        Some(a) => format!("{MARK}{nonce} end {a} -->\n"),
        None => format!("{MARK}{nonce} end -->\n"),
    }
}

pub fn m_part(nonce: &str, label: &str, attrs: Option<&Value>) -> String {
    match attrs {
        Some(a) => format!("{MARK}{nonce} {label} {a} -->\n"),
        None => format!("{MARK}{nonce} {label} -->\n"),
    }
}

pub fn m_part_end(nonce: &str, label: &str, attrs: Option<&Value>) -> String {
    match attrs {
        Some(a) => format!("{MARK}{nonce} /{label} {a} -->\n"),
        None => format!("{MARK}{nonce} /{label} -->\n"),
    }
}

fn settle(cur: &mut Option<Block>, open: Option<&'static str>, buf: &mut String) {
    if buf.is_empty() {
        return;
    }
    // Every line contributes its terminator; the last one is the one before a marker.
    if buf.ends_with('\n') {
        buf.pop();
    }
    let text = std::mem::take(buf);
    let Some(b) = cur.as_mut() else { return };
    match open {
        Some("result") => b.output.push_str(&text),
        Some("thinking" | "text" | "call") => {
            if let Some(p) = b.parts.last_mut() {
                p.text.push_str(&text);
            }
        }
        Some(_) => {}
        None if matches!(b.kind, Kind::User | Kind::System) => b.text.push_str(&text),
        None => {}
    }
}

fn str_field(attrs: &Map<String, Value>, key: &str) -> String {
    attrs
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn marker(
    inner: &str,
    blocks: &mut Vec<Block>,
    cur: &mut Option<Block>,
    open: &mut Option<&'static str>,
) {
    let inner = inner.trim();
    let inner = inner.strip_suffix("-->").unwrap_or(inner).trim();
    *open = None;

    if inner == "end" || inner.starts_with("end ") {
        // What is only known once the block is done rides on the `end` line.
        if let Some(attrs) = inner
            .strip_prefix("end")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            && let Ok(Value::Object(attrs)) = serde_json::from_str(attrs)
            && let Some(b) = cur.as_mut()
        {
            b.attrs.extend(attrs);
        }
        if let Some(mut b) = cur.take() {
            b.complete = true;
            blocks.push(b);
        }
        return;
    }
    if let Some(rest) = inner.strip_prefix('/') {
        // Part close; whatever was open is now closed. What is only known by then
        // (how long the part took) rides on the marker.
        let attrs = rest.trim().split_once(' ').map_or("", |(_, a)| a);
        if let (Ok(Value::Object(attrs)), Some(part)) = (
            serde_json::from_str(attrs),
            cur.as_mut().and_then(|b| b.parts.last_mut()),
        ) && let Some(ms) = attrs.get("ms").and_then(Value::as_u64)
        {
            part.ms = Some(ms);
        }
        return;
    }

    let (token, rest) = inner.split_once(' ').unwrap_or((inner, ""));
    if let Some(kind) = Kind::parse(token) {
        if let Some(b) = cur.take() {
            blocks.push(b); // the previous block was left without an `end` marker
        }
        let (seq, attrs) = rest.split_once(' ').unwrap_or((rest, ""));
        let mut attrs: Map<String, Value> = serde_json::from_str(attrs).unwrap_or_default();
        let ts = attrs
            .remove("ts")
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default();
        let mut b = Block {
            seq: seq.parse().unwrap_or(0),
            kind,
            ts,
            attrs,
            text: String::new(),
            parts: Vec::new(),
            call: None,
            output: String::new(),
            complete: false,
            open_part: None,
        };
        if kind == Kind::Tool {
            b.call = Some(Call {
                id: str_field(&b.attrs, "call"),
                name: str_field(&b.attrs, "name"),
            });
        }
        *cur = Some(b);
        return;
    }

    // Part open. Unknown labels swallow their content.
    *open = Some(match token {
        "thinking" => "thinking",
        "text" => "text",
        "call" => "call",
        "result" => "result",
        _ => "",
    });
    let Some(b) = cur.as_mut() else { return };
    let attrs: Value = serde_json::from_str(rest).unwrap_or(Value::Null);
    let call = Some(Call {
        id: str_field(attrs.as_object().unwrap_or(&Map::new()), "id"),
        name: str_field(attrs.as_object().unwrap_or(&Map::new()), "name"),
    });
    b.parts.push(match token {
        "thinking" => Part {
            kind: PartKind::Thinking,
            text: String::new(),
            call: None,
            ms: None,
        },
        "text" => Part {
            kind: PartKind::Text,
            text: String::new(),
            call: None,
            ms: None,
        },
        "call" => Part {
            kind: PartKind::Tool,
            text: String::new(),
            call,
            ms: None,
        },
        _ => return,
    });
}

/// Parse the body of a transcript (everything below the frontmatter).
pub fn parse(nonce: &str, src: &str) -> Vec<Block> {
    let prefix = format!("{MARK}{nonce} ");
    let mut blocks: Vec<Block> = Vec::new();
    let mut cur: Option<Block> = None;
    let mut open: Option<&'static str> = None;
    let mut buf = String::new();

    for raw in src.split_inclusive('\n') {
        let line = raw.trim_end_matches(['\r', '\n']);
        if let Some(inner) = line.strip_prefix(prefix.as_str()) {
            settle(&mut cur, open, &mut buf);
            marker(inner, &mut blocks, &mut cur, &mut open);
            continue;
        }
        let line: Cow<str> = match line.strip_prefix(ESC) {
            Some(rest) => Cow::Owned(format!("{MARK}{rest}")),
            None => Cow::Borrowed(line),
        };
        if cur.is_some() {
            buf.push_str(&line);
            buf.push('\n');
        }
    }
    settle(&mut cur, open, &mut buf);
    if let Some(mut b) = cur.take() {
        b.open_part = open;
        blocks.push(b);
    }
    blocks
}

/// Buffered appender for a transcript file. Markers and content go into a buffer;
/// `flush`/`sync` are async and called at the engine's pace.
pub struct Writer {
    file: tokio::fs::File,
    nonce: String,
    buf: String,
    at_line_start: bool,
    /// Content has been written since the last structural line.
    dirty: bool,
    /// At least one block is already in the file.
    wrote: bool,
    /// Tail of a content chunk that might turn out to be the start of a marker.
    pending: String,
    /// The model's view, one JSON line per block, append-only. See `docs/wire-log.md`.
    wire_file: Option<tokio::fs::File>,
    wire_buf: String,
    /// The last `w` written: the next entry takes `wire_seq + 1`. Loaded from the file.
    #[allow(dead_code)] // read by `wire()` once commit() lands
    wire_seq: u64,
    /// Set by a failed write. Every method refuses afterwards; the handle is evicted at
    /// the end of the turn so nothing is ever built from a half-written state.
    pub poisoned: bool,
}

impl Writer {
    /// Open for appending. If the file does not end with a newline (cut off mid-line),
    /// the next write starts on a fresh line.
    pub async fn open(path: &Path, nonce: &str) -> io::Result<Self> {
        Self::open_with_wire(path, nonce, None).await
    }

    /// Open with the wire log beside the transcript. `wire_path` is `None` for a
    /// transcript-only writer (bootstrap repair, tests).
    pub async fn open_with_wire(
        path: &Path,
        nonce: &str,
        wire_path: Option<&Path>,
    ) -> io::Result<Self> {
        let mut file = tokio::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .read(true)
            .open(path)
            .await?;
        let (wire_file, wire_seq) = match wire_path {
            Some(wp) => {
                let wf = tokio::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .read(true)
                    .open(wp)
                    .await?;
                let seq = last_wire_seq(wp).await?;
                (Some(wf), seq)
            }
            None => (None, 0),
        };
        let at_line_start = match file.metadata().await?.len() {
            0 => true,
            n => {
                file.seek(io::SeekFrom::Start(n - 1)).await?;
                let mut last = [0u8; 1];
                file.read_exact(&mut last).await?;
                last[0] == b'\n'
            }
        };
        Ok(Self {
            file,
            nonce: nonce.to_string(),
            buf: String::new(),
            at_line_start,
            dirty: false,
            wrote: false,
            pending: String::new(),
            wire_file,
            wire_buf: String::new(),
            wire_seq,
            poisoned: false,
        })
    }

    /// Write a structural line (which always ends with a newline).
    fn line(&mut self, s: &str) {
        self.newline();
        self.buf.push_str(s);
        self.at_line_start = true;
    }

    /// Terminate the current line. Content always gets a terminator of its own, so
    /// trailing newlines in the content survive a round trip.
    fn newline(&mut self) {
        if !self.pending.is_empty() {
            let pending = std::mem::take(&mut self.pending);
            self.buf.push_str(&pending);
            self.at_line_start = false;
        }
        if self.dirty || !self.at_line_start {
            self.buf.push('\n');
        }
        self.at_line_start = true;
        self.dirty = false;
    }

    /// Append content, escaping lines that would look like markers.
    pub fn push(&mut self, s: &str) {
        if s.is_empty() {
            return;
        }
        self.dirty = true;
        if self.pending.is_empty() {
            Self::push_inner(self, s);
        } else {
            let mut joined = std::mem::take(&mut self.pending);
            joined.push_str(s);
            Self::push_inner(self, &joined);
        }
    }

    fn push_inner(this: &mut Self, mut rest: &str) {
        while !rest.is_empty() {
            if this.at_line_start {
                if rest.len() < MARK.len() && MARK.starts_with(rest) {
                    this.pending.push_str(rest);
                    return;
                }
                if let Some(tail) = rest.strip_prefix(MARK) {
                    this.buf.push_str(ESC);
                    rest = tail;
                }
                this.at_line_start = false;
            }
            match rest.find('\n') {
                Some(i) => {
                    this.buf.push_str(&rest[..=i]);
                    this.at_line_start = true;
                    rest = &rest[i + 1..];
                }
                None => {
                    this.buf.push_str(rest);
                    rest = "";
                }
            }
        }
    }

    /// Start a block. Blocks are separated by a blank line so the raw file reads well.
    pub fn begin(&mut self, b: &Block) {
        self.newline();
        if self.wrote {
            self.buf.push('\n');
        }
        self.wrote = true;
        self.at_line_start = true;
        self.buf.push_str(&m_open(&self.nonce, b));
    }

    /// Close the block. `attrs` holds what is only known once it is done (`stop`, `ms`,
    /// `usage`); it rides on the marker line so it survives a reload.
    pub fn end(&mut self, attrs: Option<&Value>) {
        let s = m_end(&self.nonce, attrs);
        self.line(&s);
    }

    pub fn part_begin(&mut self, label: &str, attrs: Option<&Value>) {
        let s = m_part(&self.nonce, label, attrs);
        self.line(&s);
    }

    /// Close a part. `attrs` carries what is only known by then (`ms`).
    pub fn part_end(&mut self, label: &str, attrs: Option<&Value>) {
        let s = m_part_end(&self.nonce, label, attrs);
        self.line(&s);
    }

    /// Write a user or system block whole.
    pub fn simple(&mut self, b: &Block) {
        self.begin(b);
        self.push(&b.text);
        self.end(None);
    }

    /// Write a finished tool result block whole.
    pub fn tool_result(&mut self, b: &Block) {
        self.begin(b);
        self.part_begin("result", None);
        self.push(&b.output);
        self.part_end("result", None);
        self.end(None);
    }

    pub async fn flush(&mut self) -> io::Result<()> {
        if self.poisoned {
            return Err(io::Error::other("writer is poisoned"));
        }
        if !self.buf.is_empty() {
            self.file.write_all(self.buf.as_bytes()).await?;
            self.buf.clear();
        }
        Ok(())
    }

    /// Transcript first, then wire. The order is what the recovery in `wire::ensure`
    /// relies on: a block on disk without a wire line is appended; a wire line without a
    /// block cannot happen and is truncated.
    pub async fn sync(&mut self) -> io::Result<()> {
        if self.poisoned {
            return Err(io::Error::other("writer is poisoned"));
        }
        self.flush().await.inspect_err(|_| self.poisoned = true)?;
        self.file
            .sync_data()
            .await
            .inspect_err(|_| self.poisoned = true)?;
        if let Some(wf) = self.wire_file.as_mut()
            && !self.wire_buf.is_empty()
        {
            let buf = std::mem::take(&mut self.wire_buf);
            // Written once: a partial line is never re-sent. On error the buffer is gone
            // and the writer is poisoned; `ensure` drops the partial tail on the next load.
            wf.write_all(buf.as_bytes())
                .await
                .inspect_err(|_| self.poisoned = true)?;
            wf.sync_data().await.inspect_err(|_| self.poisoned = true)?;
        }
        Ok(())
    }

    /// Append one wire entry. Takes the next `w` from the counter and returns it.
    /// Buffered until the next `sync`, in call order.
    #[allow(dead_code)] // called by commit() in the next commit
    pub fn wire(&mut self, seq: u64, msg: &crate::llm::Msg) -> Result<u64, io::Error> {
        if self.poisoned {
            return Err(io::Error::other("writer is poisoned"));
        }
        if self.wire_file.is_none() {
            return Err(io::Error::other("writer has no wire file"));
        }
        let w = self.wire_seq + 1;
        self.wire_seq = w;
        let line = serde_json::json!({
            "w": w,
            "seq": seq,
            "v": crate::wire::WIRE_VERSION,
            "msg": msg.to_json(),
        });
        self.wire_buf.push_str(&line.to_string());
        self.wire_buf.push('\n');
        Ok(w)
    }
}

/// The last `w` in a wire file. A trailing partial line (no newline) is ignored.
async fn last_wire_seq(path: &Path) -> io::Result<u64> {
    let bytes = match tokio::fs::read(path).await {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e),
    };
    let text = String::from_utf8_lossy(&bytes);
    let mut last = 0u64;
    for line in text.lines() {
        if line.is_empty() {
            continue;
        }
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(line)
            && let Some(w) = v.get("w").and_then(|w| w.as_u64())
        {
            last = w;
        }
    }
    Ok(last)
}

#[cfg(test)]
mod tests {
    use super::*;

    const N: &str = "K7Qp2vXn9a";
    const TS: &str = "2026-11-30T10:00:00.000Z";

    fn roundtrip(src: &str) -> Vec<Block> {
        parse(N, src)
    }

    #[tokio::test]
    async fn full_thread_round_trips() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let mut w = Writer::open(file.path(), N).await.unwrap();

        let user = Block::user(1, TS, "Check disk on prod-1");
        w.simple(&user);

        let mut reply = Block::assistant(2, TS, "qwen3");
        w.begin(&reply);
        w.part_begin("thinking", None);
        w.push("Look at memory first…\nit is in notes.");
        w.part_end("thinking", Some(&json!({ "ms": 1200 })));
        w.part_begin("text", None);
        w.push("I'll check the notes for **prod-1**.");
        w.part_end("text", None);
        reply.parts.push(Part {
            kind: PartKind::Thinking,
            text: "Look at memory first…\nit is in notes.".into(),
            call: None,
            ms: Some(1200),
        });
        reply.parts.push(Part {
            kind: PartKind::Text,
            text: "I'll check the notes for **prod-1**.".into(),
            call: None,
            ms: None,
        });
        let call = Call {
            id: "call_1".into(),
            name: "memory_search".into(),
        };
        w.part_begin("call", Some(&json!({ "id": call.id, "name": call.name })));
        w.push("{\"query\":\"prod-1\"}");
        w.part_end("call", None);
        w.end(None);
        reply.complete = true;
        reply.parts.push(Part {
            kind: PartKind::Tool,
            text: "{\"query\":\"prod-1\"}".into(),
            call: Some(call.clone()),
            ms: None,
        });

        let mut result = Block::tool(3, TS, call.clone());
        result.output = "memory/hosts.md:3: prod-1 — 10.0.0.11\nsecond line".into();
        result.attrs.insert("ok".into(), json!(true));
        result.attrs.insert("ms".into(), json!(4));
        result.complete = true;
        w.tool_result(&result);

        let notice = Block::system(4, TS, "compaction", "Blocks 1–3 folded into the digest");
        w.simple(&notice);
        w.sync().await.unwrap();

        let src = std::fs::read_to_string(file.path()).unwrap();
        let blocks = roundtrip(&src);
        assert_eq!(blocks, vec![user, reply, result, notice]);
        assert!(blocks.iter().all(|b| b.complete));
    }

    #[tokio::test]
    async fn marker_lookalikes_in_content_are_escaped_even_across_chunks() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let mut w = Writer::open(file.path(), N).await.unwrap();
        let mut b = Block::user(1, TS, "");
        w.begin(&b);
        // Chunks deliberately split the prefix and the lookalike marker.
        let chunks = [
            "line one\n<!--",
            "⌁",
            "K7Qp2vXn9a end -->\nline three\n<!--",
            "⌁K7",
        ];
        for chunk in chunks {
            w.push(chunk);
        }
        w.end(None);
        w.sync().await.unwrap();
        b.text = chunks.concat();

        let src = std::fs::read_to_string(file.path()).unwrap();
        assert_eq!(roundtrip(&src), vec![b]);
        // The raw file keeps the lookalike inert.
        assert!(src.contains("<!--\u{200B}⌁K7Qp2vXn9a end -->"));
    }

    #[tokio::test]
    async fn trailing_newlines_are_preserved() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let mut w = Writer::open(file.path(), N).await.unwrap();
        let a = Block::user(1, TS, "no newline at end");
        let b = Block::user(2, TS, "one newline\n");
        let c = Block::user(3, TS, "two newlines\n\n");
        let d = Block::user(4, TS, "");
        w.simple(&a);
        w.simple(&b);
        w.simple(&c);
        w.simple(&d);
        w.sync().await.unwrap();
        let src = std::fs::read_to_string(file.path()).unwrap();
        assert_eq!(roundtrip(&src), vec![a, b, c, d]);
    }

    #[test]
    fn cut_off_trailing_block_is_reported_incomplete() {
        let mut partial = Block::assistant(7, TS, "m");
        let src = format!("{}{}", m_open(N, &partial), m_part(N, "thinking", None));
        partial.parts.push(Part {
            kind: PartKind::Thinking,
            text: "half a thou".into(),
            call: None,
            ms: None,
        });
        let blocks = roundtrip(&format!("{src}half a thou"));
        assert_eq!(blocks.len(), 1);
        assert!(!blocks[0].complete);
        assert_eq!(blocks[0].open_part, Some("thinking"));
        assert_eq!(blocks[0].thinking(), "half a thou");
    }

    #[tokio::test]
    async fn appending_after_unterminated_line_starts_a_fresh_line() {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), "orphan text without newline").unwrap();
        let mut w = Writer::open(file.path(), N).await.unwrap();
        let b = Block::user(1, TS, "hello");
        w.simple(&b);
        w.sync().await.unwrap();
        let src = std::fs::read_to_string(file.path()).unwrap();
        let blocks = roundtrip(&src);
        assert_eq!(blocks, vec![b]);
    }

    #[test]
    fn tool_call_without_end_marker_does_not_break_the_following_block() {
        let user = Block::user(1, TS, "hi");
        let src = format!(
            "{}hi\n{}",
            m_open(N, &user),
            m_open(N, &Block::user(2, TS, "again"))
        );
        let blocks = roundtrip(&format!("{src}again\n{}", m_end(N, None)));
        assert_eq!(blocks.len(), 2);
        assert!(!blocks[0].complete);
        assert_eq!(blocks[0].text, "hi");
        assert!(blocks[1].complete);
        assert_eq!(blocks[1].text, "again");
    }

    #[test]
    fn end_marker_carries_what_is_known_only_when_the_block_is_done() {
        let b = Block::assistant(2, TS, "m");
        let attrs =
            json!({ "stop": "stopped", "ms": 1234, "usage": { "input": 10, "output": null } });
        let src = format!(
            "{}{}text\n{}",
            m_open(N, &b),
            m_part(N, "text", None),
            m_end(N, Some(&attrs))
        );
        let blocks = roundtrip(&src);
        assert!(blocks[0].complete);
        assert_eq!(blocks[0].stop(), Some("stopped"));
        assert_eq!(blocks[0].attrs["ms"], 1234);
        assert_eq!(blocks[0].attrs["usage"]["input"], 10);
        assert!(blocks[0].failed());
    }

    #[test]
    fn api_shape_is_flat() {
        let call = Call {
            id: "c".into(),
            name: "t".into(),
        };
        let mut b = Block::assistant(2, TS, "m");
        b.parts.push(Part {
            kind: PartKind::Tool,
            text: "{\"a\":1}".into(),
            call: Some(call),
            ms: None,
        });
        let v = b.to_api();
        assert_eq!(v["kind"], "assistant");
        assert_eq!(v["parts"][0]["t"], "tool");
        assert_eq!(v["parts"][0]["input"]["a"], 1);
        assert_eq!(v["model"], "m");
    }
}
