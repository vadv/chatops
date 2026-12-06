//! Tools the model can call. The registry is data — a name, a description, a JSON
//! schema and an async function — so ops tools (shell, ssh, kubectl, ...) plug in later.
//!
//! For now: the chat's persistent memory, and recall into the thread archive.

use std::{future::Future, sync::Arc, time::Duration};

use futures::future::BoxFuture;
use regex::RegexBuilder;
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use crate::{
    engine::{App, ThreadHandle},
    store::{QuestionChoice, ToolPolicy as Policy},
    transcript::{Block, Kind},
};

pub const TOOL_TIMEOUT: Duration = Duration::from_secs(300);
/// Largest tool output kept in the transcript; the context builder truncates further.
pub const MAX_TOOL_OUTPUT: usize = 200_000;
/// Largest body of text a single read-type tool returns to the model.
const MAX_READ_CHARS: usize = 16_000;

pub struct ToolSpec {
    pub name: &'static str,
    /// A family of tools, granted or withheld per chat as a whole.
    pub category: &'static str,
    pub description: &'static str,
    pub parameters: Value,
    /// True when the tool only looks at things; such tools work in plan mode too.
    pub read_only: bool,
    /// On for every chat, whatever its categories or mode: a read-only tool that touches
    /// nothing of the chat's own — the web, an image.
    pub always: bool,
    /// How long the tool may take; none means `TOOL_TIMEOUT`.
    pub timeout: Option<Duration>,
}

impl ToolSpec {
    pub fn new(
        name: &'static str,
        category: &'static str,
        read_only: bool,
        description: &'static str,
        parameters: Value,
    ) -> Self {
        Self {
            name,
            category,
            description,
            parameters,
            read_only,
            always: false,
            timeout: None,
        }
    }

    /// On for every chat, whatever its categories or mode. Only a read-only tool can be.
    pub fn always(mut self) -> Self {
        self.always = true;
        self
    }
}

/// Where a long-running tool reports as it goes. What is pushed here reaches the page
/// while the tool runs; the tool's return value is what the model and the transcript get.
#[derive(Clone, Default)]
pub struct LiveOutput(Option<tokio::sync::mpsc::UnboundedSender<String>>);

impl LiveOutput {
    pub fn channel() -> (Self, tokio::sync::mpsc::UnboundedReceiver<String>) {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        (Self(Some(tx)), rx)
    }

    pub fn push(&self, piece: impl Into<String>) {
        if let Some(tx) = &self.0 {
            let _ = tx.send(piece.into());
        }
    }
}

/// A tool answers with text for the model, or a message explaining why it could not.
pub type ToolResult = Result<String, String>;
type ToolFn = Arc<dyn Fn(ToolCtx, Value) -> BoxFuture<'static, ToolResult> + Send + Sync>;

struct Tool {
    spec: ToolSpec,
    run: ToolFn,
}

/// Everything a tool needs to act on behalf of a turn.
#[derive(Clone)]
pub struct ToolCtx {
    pub app: Arc<App>,
    pub chat_id: String,
    pub thread_id: String,
    pub cancel: CancellationToken,
    pub out: LiveOutput,
}

#[derive(Default)]
pub struct Registry {
    tools: Vec<Tool>,
}

impl Registry {
    pub fn register<F, Fut>(&mut self, spec: ToolSpec, run: F)
    where
        F: Fn(ToolCtx, Value) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ToolResult> + Send + 'static,
    {
        assert!(
            !spec.always || spec.read_only,
            "{}: only a read-only tool can be always on",
            spec.name
        );
        self.tools.push(Tool {
            spec,
            run: Arc::new(move |ctx, args| Box::pin(run(ctx, args))),
        });
    }

    /// Every category, in registration order.
    pub fn categories(&self) -> Vec<&'static str> {
        let mut out: Vec<&'static str> = Vec::new();
        for t in &self.tools {
            if !out.contains(&t.spec.category) {
                out.push(t.spec.category);
            }
        }
        out
    }

    pub fn known_category(&self, id: &str) -> bool {
        self.categories().contains(&id)
    }

    /// A tool's spec by name.
    pub fn spec(&self, name: &str) -> Option<&ToolSpec> {
        self.tools
            .iter()
            .find(|t| t.spec.name == name)
            .map(|t| &t.spec)
    }

    /// The tools a policy allows, in registration order — for a sandbox that gives the
    /// model the same tools as functions.
    pub fn specs_allowed(&self, policy: &Policy) -> Vec<&ToolSpec> {
        self.tools
            .iter()
            .filter(|t| t.spec.always || policy.allows(t.spec.category, t.spec.read_only))
            .map(|t| &t.spec)
            .collect()
    }

    /// The catalog as the UI shows it: categories with their tools and classes.
    pub fn catalog(&self) -> Vec<Value> {
        self.categories()
            .into_iter()
            .map(|category| {
                json!({
                    "id": category,
                    "tools": self.tools.iter().filter(|t| t.spec.category == category).map(|t| json!({
                        "name": t.spec.name,
                        "read_only": t.spec.read_only,
                        "always": t.spec.always,
                        "description": t.spec.description,
                    })).collect::<Vec<_>>(),
                })
            })
            .collect()
    }

    /// Whether a chat's policy lets the model use this tool here and now. The tools that
    /// are always on are past the policy.
    pub fn allows(&self, policy: &Policy, name: &str) -> bool {
        self.tools
            .iter()
            .find(|t| t.spec.name == name)
            .is_some_and(|t| t.spec.always || policy.allows(t.spec.category, t.spec.read_only))
    }

    /// Specs of the tools a policy allows, in the shape the chat-completions body expects.
    pub fn specs_for(&self, policy: &Policy) -> Vec<Value> {
        self.tools
            .iter()
            .filter(|t| t.spec.always || policy.allows(t.spec.category, t.spec.read_only))
            .map(|t| {
                json!({
                    "type": "function",
                    "function": {
                        "name": t.spec.name,
                        "description": t.spec.description,
                        "parameters": t.spec.parameters,
                    }
                })
            })
            .collect()
    }

    /// Run a tool for a chat. The policy is checked here, where it cannot be bypassed:
    /// whatever a model may claim, it only ever runs what the chat allows.
    pub async fn call(&self, ctx: ToolCtx, policy: &Policy, name: &str, args: Value) -> ToolResult {
        let tool = self.tools.iter().find(|t| t.spec.name == name);
        let Some(tool) = tool else {
            return Err(format!("unknown tool `{name}`"));
        };
        if !self.allows(policy, name) {
            return Err(format!(
                "`{name}` is not available in this chat while it is in {} mode",
                policy.mode
            ));
        }
        // Each tool answers for its own time; one that overruns is dropped where it
        // stands, and a cancelled turn drops it at its next await point.
        let limit = tool.spec.timeout.unwrap_or(TOOL_TIMEOUT);
        match tokio::time::timeout(limit, (tool.run)(ctx, args)).await {
            Ok(result) => result,
            Err(_) => Err(format!(
                "`{name}` did not finish within {} seconds and was dropped",
                limit.as_secs()
            )),
        }
    }
}

/// The default toolset.
pub fn build() -> Registry {
    let mut r = Registry::default();

    r.register(
        ToolSpec {
            name: "memory_list",
            category: "memory",
            read_only: true,
            always: false,
            timeout: None,
            description: "List the chat's memory files (shared by every thread of this chat). \
                          Returns path, size and first heading per file. Optional `path` narrows \
                          the listing to a subfolder.",
            parameters: obj(
                &[("path", "string", "Optional subfolder, e.g. \"hosts\".")],
                &[],
            ),
        },
        |ctx, args| async move { memory_list(ctx, args).await },
    );
    r.register(
        ToolSpec {
            name: "memory_read",
            category: "memory",
            read_only: true,
            always: false,
            timeout: None,
            description: "Read a memory file — a note under `memory/`, shared by every thread of this chat. \
                          The path is relative to `memory/`: `notes/a.md` (`memory/notes/a.md`, as \
                          workspace_search hands it out, works too). The footer says which lines were shown; \
                          use `offset` (1-based line) and `limit` to page through long files. For a file \
                          elsewhere in the workspace use workspace_read.",
            parameters: obj(
                &[
                    ("path", "string", "File path relative to the memory folder, e.g. \"notes/a.md\"."),
                    ("offset", "integer", "First line to show, 1-based. Default 1."),
                    ("limit", "integer", "How many lines to show. Default 400."),
                ],
                &["path"],
            ),
        },
        |ctx, args| async move { memory_read(ctx, args).await },
    );
    r.register(
        ToolSpec {
            name: "memory_write",
            category: "memory",
            read_only: false,
            always: false,
            timeout: None,
            description: "Create or overwrite a memory file with the given markdown. Use it for \
                          anything that must outlive this thread: environment facts, decisions, \
                          gotchas, where things live (never secrets themselves), runbooks. Prefer \
                          updating an existing note over creating a near-duplicate.",
            parameters: obj(
                &[
                    ("path", "string", "File path relative to the memory folder."),
                    ("content", "string", "Full file content (markdown)."),
                ],
                &["path", "content"],
            ),
        },
        |ctx, args| async move { memory_write(ctx, args).await },
    );
    r.register(
        ToolSpec {
            name: "memory_delete",
            category: "memory",
            read_only: false,
            always: false,
            timeout: None,
            description: "Delete a memory file.",
            parameters: obj(
                &[("path", "string", "File path relative to the memory folder.")],
                &["path"],
            ),
        },
        |ctx, args| async move { memory_delete(ctx, args).await },
    );
    r.register(
        ToolSpec {
            name: "thread_list",
            category: "thread",
            read_only: true,
            always: false,
            timeout: None,
            description: "List the threads of this chat with id, status, title and last update. \
                          Other threads are separate conversations with their own context; read \
                          them to avoid redoing work that was already done there.",
            parameters: obj(&[], &[]),
        },
        |ctx, _args| async move { thread_list(ctx).await },
    );
    r.register(
        ToolSpec {
            name: "thread_search",
            category: "thread",
            read_only: true,
            always: false,
            timeout: None,
            description: "Case-insensitive regex search in a transcript (this thread by default, \
                          or `thread_id`). Covers user and assistant messages, reasoning, tool \
                          calls and tool outputs. Returns `#seq` numbers to feed into thread_read. \
                          Use it whenever something you need is not in your context window.",
            parameters: obj(
                &[
                    ("query", "string", "Regular expression."),
                    (
                        "thread_id",
                        "string",
                        "Another thread of this chat. Defaults to the current one.",
                    ),
                ],
                &["query"],
            ),
        },
        |ctx, args| async move { thread_search(ctx, args).await },
    );
    r.register(
        ToolSpec {
            name: "thread_read",
            category: "thread",
            read_only: true,
            always: false,
            timeout: None,
            description: "Read transcript blocks by seq range (default: the last 20) of this or \
                          another thread of the chat. Long outputs are truncated.",
            parameters: obj(
                &[
                    (
                        "thread_id",
                        "string",
                        "Another thread of this chat. Defaults to the current one.",
                    ),
                    (
                        "from",
                        "integer",
                        "First block seq. Defaults to 20 blocks before `to`.",
                    ),
                    (
                        "to",
                        "integer",
                        "Last block seq. Defaults to the newest block.",
                    ),
                ],
                &[],
            ),
        },
        |ctx, args| async move { thread_read(ctx, args).await },
    );
    crate::containers::register(&mut r);
    crate::search::register(&mut r);
    crate::web::register(&mut r);
    crate::sandbox::register(&mut r);
    crate::jobs::register(&mut r);
    // Always available: asking for missing input is not a workspace operation and is just as
    // necessary in plan mode. Appended after the existing tools to keep their order.
    r.register(
        ToolSpec::new(
            "wait_for_user",
            "thread",
            true,
            "Ask the operator a question only when you cannot finish without their answer. Call \
             it alone: it ends the turn and marks the thread as waiting. Do not use it for a \
             rhetorical question or an ordinary final answer.",
            {
                let mut parameters = obj(
                    &[(
                        "question",
                        "string",
                        "The concrete question the operator must answer.",
                    )],
                    &["question"],
                );
                parameters["properties"]["choices"] = json!({
                    "type": "array",
                    "description": "Optional response buttons. Use 1–4 short, distinct choices.",
                    "maxItems": 4,
                    "items": {
                        "type": "object",
                        "properties": {
                            "id": {"type": "string", "description": "Stable ASCII id: letters, digits, - or _."},
                            "title": {"type": "string", "description": "Short label the operator sees."}
                        },
                        "required": ["id", "title"]
                    }
                });
                parameters
            }
        )
        .always(),
        |_ctx, args| async move {
            wait_question(&args)?;
            Ok("The question is recorded. This turn is waiting for the operator.".into())
        },
    );
    r.register(
        ToolSpec::new(
            "notify",
            "thread",
            true,
            "Send an immediate system notification to the operator. Use only for an important \
             result that needs attention, never for routine progress or instead of a final answer.",
            obj(
                &[(
                    "message",
                    "string",
                    "The short, concrete message worth interrupting for.",
                )],
                &["message"],
            ),
        )
        .always(),
        |ctx, args| async move {
            let message = required(&args, "message")?.to_string();
            let h = ctx
                .app
                .thread(&ctx.thread_id)
                .await
                .map_err(|e| e.message)?;
            ctx.app.notifications.notify(h.meta(), message);
            Ok("The notification was handed to browsers with Agent message enabled.".into())
        },
    );
    r
}

// ---------------------------------------------------------------------------------------
// Schemas and small helpers

pub(crate) fn obj(fields: &[(&str, &str, &str)], required: &[&str]) -> Value {
    let mut properties = Map::new();
    for (name, ty, doc) in fields {
        properties.insert(
            (*name).to_string(),
            json!({ "type": ty, "description": doc }),
        );
    }
    json!({ "type": "object", "properties": properties, "required": required })
}

pub(crate) fn arg<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// The exact string, not trimmed: the text a tool writes, where the whitespace at both ends
/// is part of the content. A secret value or a script must arrive as it was given; a name or a
/// path may not carry the operator's stray newline.
pub(crate) fn raw_arg<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

pub(crate) fn raw_required<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    raw_arg(args, key).ok_or_else(|| format!("argument `{key}` is required"))
}

pub(crate) fn required<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    arg(args, key).ok_or_else(|| format!("argument `{key}` is required"))
}

/// Validate the explicit question and its optional buttons once, for both the tool handler and
/// the engine. An invalid choice must produce a tool error and another model step, never a
/// pending question whose button cannot be answered.
pub(crate) fn wait_question(args: &Value) -> Result<(String, Vec<QuestionChoice>), String> {
    let question = required(args, "question")?.to_string();
    if question.chars().count() > 1_000 {
        return Err("argument `question` is over 1000 characters".into());
    }
    let raw = match args.get("choices") {
        None | Some(Value::Null) => return Ok((question, Vec::new())),
        Some(value) => value
            .as_array()
            .ok_or_else(|| "argument `choices` must be an array".to_string())?,
    };
    if raw.len() > 4 {
        return Err("at most four choices can be shown".into());
    }
    let mut choices = Vec::new();
    for value in raw {
        let id = required(value, "id")?;
        let title = required(value, "title")?;
        if id.len() > 40
            || !id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        {
            return Err("a choice id needs only ASCII letters, digits, - or _ (40 at most)".into());
        }
        if title.chars().count() > 80 {
            return Err("a choice title is over 80 characters".into());
        }
        if choices.iter().any(|old: &QuestionChoice| old.id == id) {
            return Err(format!("choice id `{id}` is listed twice"));
        }
        choices.push(QuestionChoice {
            id: id.to_string(),
            title: title.to_string(),
        });
    }
    Ok((question, choices))
}

fn regex(query: &str) -> Result<regex::Regex, String> {
    RegexBuilder::new(query)
        .case_insensitive(true)
        .build()
        .map_err(|e| format!("invalid regex: {e}"))
}

/// Keep the start of a string, respecting char boundaries.
pub(crate) fn cap_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let end = s.char_indices().nth(max_chars).map_or(s.len(), |(i, _)| i);
    format!("{}… [{} more chars]", &s[..end], s[end..].chars().count())
}

/// A window of the line around the first match.
fn snippet(line: &str, re: &regex::Regex, max_chars: usize) -> String {
    let line = line.trim();
    if line.chars().count() <= max_chars {
        return line.to_string();
    }
    let chars: Vec<char> = line.chars().collect();
    let hit = re
        .find(line)
        .map_or(0, |m| line[..m.start()].chars().count());
    let start = hit
        .saturating_sub(max_chars / 2)
        .min(chars.len() - max_chars);
    format!(
        "{}…",
        chars[start..start + max_chars].iter().collect::<String>()
    )
}

// ---------------------------------------------------------------------------------------
// Memory

async fn memory_list(ctx: ToolCtx, args: Value) -> ToolResult {
    let sub = arg(&args, "path").unwrap_or("").trim_end_matches('/');
    let files = ctx
        .app
        .store
        .list_memory(&ctx.chat_id)
        .await
        .map_err(|e| e.message)?;
    let lines: Vec<String> = files
        .iter()
        .filter(|f| sub.is_empty() || f.path.starts_with(&format!("{sub}/")))
        .map(|f| format!("{}\t{} B\t{}", f.path, f.size, f.title))
        .collect();
    if lines.is_empty() {
        return Ok(if sub.is_empty() {
            "Memory is empty. Use memory_write to create the first note.".into()
        } else {
            format!("No files under `{sub}/`.")
        });
    }
    let count = lines.len();
    Ok(format!("{}\n\n{count} files.", lines.join("\n")))
}

async fn memory_read(ctx: ToolCtx, args: Value) -> ToolResult {
    let path = required(&args, "path")?;
    let content = ctx
        .app
        .store
        .read_memory(&ctx.chat_id, path)
        .await
        .map_err(|e| e.message)?;
    let lines: Vec<&str> = content.lines().collect();
    let offset = args
        .get("offset")
        .and_then(Value::as_u64)
        .unwrap_or(1)
        .max(1) as usize;
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(400)
        .clamp(1, 2_000) as usize;
    let start = (offset - 1).min(lines.len());
    let mut end = (start + limit).min(lines.len());
    let mut body: String = lines[start..end].iter().map(|l| format!("{l}\n")).collect();
    while body.len() > MAX_READ_CHARS && end > start + 1 {
        end -= 1;
        body = lines[start..end].iter().map(|l| format!("{l}\n")).collect();
    }
    let mut footer = format!(
        "[lines {}–{} of {}; {} bytes total]",
        start + 1,
        end,
        lines.len(),
        content.len()
    );
    if end < lines.len() {
        footer.push_str(&format!(" — continue with offset {}", end + 1));
    }
    Ok(format!("{body}\n{footer}"))
}

async fn memory_write(ctx: ToolCtx, args: Value) -> ToolResult {
    let path = required(&args, "path")?;
    let content = raw_required(&args, "content")?;
    ctx.app
        .store
        .write_memory(&ctx.chat_id, path, content)
        .await
        .map_err(|e| e.message)?;
    ctx.app.memory_changed(&ctx.chat_id);
    Ok(format!("Wrote {} bytes to `{path}`.", content.len()))
}

async fn memory_delete(ctx: ToolCtx, args: Value) -> ToolResult {
    let path = required(&args, "path")?;
    ctx.app
        .store
        .delete_memory(&ctx.chat_id, path)
        .await
        .map_err(|e| e.message)?;
    ctx.app.memory_changed(&ctx.chat_id);
    Ok(format!("Deleted `{path}`."))
}

// ---------------------------------------------------------------------------------------
// Thread archive

/// Resolve the thread a tool call refers to: this one, or another thread of the same chat.
async fn target_thread(ctx: &ToolCtx, args: &Value) -> Result<Arc<ThreadHandle>, String> {
    let id = arg(args, "thread_id").unwrap_or(&ctx.thread_id).to_string();
    let handle = ctx.app.thread(&id).await.map_err(|e| e.message)?;
    if handle.chat_id != ctx.chat_id {
        return Err("that thread belongs to another chat".into());
    }
    Ok(handle)
}

async fn thread_list(ctx: ToolCtx) -> ToolResult {
    let metas = ctx.app.thread_metas(&ctx.chat_id).await;
    if metas.is_empty() {
        return Ok("No threads in this chat yet.".into());
    }
    Ok(metas
        .iter()
        .map(|m| {
            format!(
                "{}\t{}\t{}\t{}",
                m.id,
                m.status,
                m.updated.get(..16).unwrap_or(&m.updated).replace('T', " "),
                if m.title.is_empty() {
                    "(untitled)"
                } else {
                    m.title.as_str()
                }
            )
        })
        .collect::<Vec<_>>()
        .join("\n"))
}

/// Text of a block as searched: message text, reasoning, tool call arguments, tool output.
fn searchable(b: &Block) -> String {
    match b.kind {
        Kind::User | Kind::System => b.text.clone(),
        Kind::Assistant => {
            let mut s = format!("{}\n{}", b.text(), b.thinking());
            for (call, args) in b.tool_calls() {
                s.push_str(&format!("\n{} {}", call.name, args));
            }
            s
        }
        Kind::Tool => b.output.clone(),
    }
}

async fn thread_search(ctx: ToolCtx, args: Value) -> ToolResult {
    let query = required(&args, "query")?;
    let re = regex(query)?;
    let handle = target_thread(&ctx, &args).await?;
    let mut hits = 0usize;
    let mut out = String::new();
    for b in &handle.blocks() {
        for (i, line) in searchable(b).lines().enumerate() {
            if re.is_match(line) {
                hits += 1;
                if hits <= 50 {
                    out.push_str(&format!(
                        "#{} {} (line {}): {}\n",
                        b.seq,
                        b.kind.label(),
                        i + 1,
                        snippet(line, &re, 220)
                    ));
                }
            }
        }
    }
    Ok(match hits {
        0 => format!("No matches for /{query}/ in the transcript."),
        n if n > 50 => format!("{out}… {} more matches omitted", n - 50),
        _ => out,
    })
}

async fn thread_read(ctx: ToolCtx, args: Value) -> ToolResult {
    let handle = target_thread(&ctx, &args).await?;
    let blocks = handle.blocks();
    let last = blocks.last().map_or(0, |b| b.seq);
    let to = args
        .get("to")
        .and_then(Value::as_u64)
        .unwrap_or(last)
        .min(last);
    let from = args
        .get("from")
        .and_then(Value::as_u64)
        .unwrap_or(to.saturating_sub(19))
        .max(1);
    let mut out = String::new();
    for b in blocks.iter().filter(|b| (from..=to).contains(&b.seq)) {
        let piece = render_block(b, 1_500);
        if out.len() + piece.len() > MAX_READ_CHARS {
            out.push_str(&format!(
                "\n[stopped before block #{}; call again with from={}]",
                b.seq, b.seq
            ));
            return Ok(out);
        }
        out.push_str(&piece);
    }
    Ok(if out.is_empty() {
        format!("No blocks in #{from}–#{to}.")
    } else {
        out
    })
}

/// Compact, line-oriented rendering of one block for the model.
fn render_block(b: &Block, cap: usize) -> String {
    let ts = b.ts.get(..16).unwrap_or(&b.ts).replace('T', " ");
    match b.kind {
        Kind::User => format!("[#{} user {ts}]\n{}\n\n", b.seq, b.text),
        Kind::System => format!("[#{} system {ts}] {}\n", b.seq, b.text),
        Kind::Assistant => {
            let mut out = format!("[#{} assistant {ts}]\n", b.seq);
            let text = b.text();
            if !text.is_empty() {
                out.push_str(&text);
                out.push('\n');
            }
            for (call, args) in b.tool_calls() {
                out.push_str(&format!("  → {}({})\n", call.name, cap_chars(&args, 300)));
            }
            out.push('\n');
            out
        }
        Kind::Tool => {
            let ok = b.attrs.get("ok").and_then(Value::as_bool).unwrap_or(false);
            let ms = b.attrs.get("ms").and_then(Value::as_u64).unwrap_or(0);
            let name = b.call.as_ref().map(|c| c.name.as_str()).unwrap_or("?");
            let status = if ok { "ok" } else { "error" };
            format!(
                "[#{} tool {name} {status} {ms}ms]\n{}\n\n",
                b.seq,
                cap_chars(&b.output, cap)
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use regex::Regex;

    #[test]
    fn default_registry_is_wired() {
        let r = build();
        let catalog = r.catalog();
        let categories: Vec<&str> = catalog.iter().map(|c| c["id"].as_str().unwrap()).collect();
        assert_eq!(
            categories,
            vec![
                "memory",
                "thread",
                "workspace",
                "docker",
                "secrets",
                "web",
                "vision",
                "code",
                "jobs",
            ]
        );
        let names: Vec<String> = catalog
            .iter()
            .flat_map(|c| {
                c["tools"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|t| t["name"].as_str().unwrap().to_string())
            })
            .collect();
        assert_eq!(
            names,
            vec![
                "memory_list",
                "memory_read",
                "memory_write",
                "memory_delete",
                "thread_list",
                "thread_search",
                "thread_read",
                "wait_for_user",
                "notify",
                "workspace_list",
                "workspace_read",
                "workspace_write",
                "workspace_search",
                "workspace_grep",
                "container_build",
                "container_run",
                "container_exec",
                "container_logs",
                "container_list",
                "container_write",
                "container_read",
                "container_stop",
                "container_start",
                "container_remove",
                "secret_list",
                "secret_read",
                "secret_put",
                "secret_generate",
                "web_search",
                "web_read",
                "web_research",
                "image_describe",
                "lua",
                "remind",
                "schedule",
                "schedule_list",
                "schedule_cancel",
            ]
        );
        let writes: Vec<&str> = catalog[0]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|t| t["read_only"] == false)
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(writes, vec!["memory_write", "memory_delete"]);
        // A strict model server (Z.AI) refuses the whole request over one bad parameter
        // schema: every property needs a real type, not a "string | string[]" shorthand.
        const TYPES: [&str; 8] = [
            "string", "integer", "number", "boolean", "object", "array", "null", "any",
        ];
        for spec in r.specs_for(&Policy {
            mode: "act".into(),
            categories: vec![],
        }) {
            assert_eq!(spec["type"], "function");
            let params = &spec["function"]["parameters"];
            assert_eq!(params["type"], "object");
            for (name, property) in params["properties"].as_object().unwrap() {
                let typed = property["type"]
                    .as_str()
                    .is_some_and(|t| TYPES.contains(&t))
                    || property.get("anyOf").is_some();
                assert!(
                    typed,
                    "`{}` has a parameter `{name}` without a proper type: {property}",
                    spec["function"]["name"]
                );
            }
        }
    }

    #[test]
    fn policy_decides_what_the_model_gets() {
        let r = build();
        let names = |p: &Policy| {
            r.specs_for(p)
                .iter()
                .map(|s| s["function"]["name"].as_str().unwrap().to_string())
                .collect::<Vec<_>>()
        };
        let act = Policy {
            mode: "act".into(),
            categories: vec![],
        };
        let plan = Policy {
            mode: "plan".into(),
            categories: vec![],
        };
        // plan keeps the read-only tools and drops everything that changes things
        assert_eq!(names(&act).len(), 37);
        assert_eq!(
            names(&plan),
            vec![
                "memory_list",
                "memory_read",
                "thread_list",
                "thread_search",
                "thread_read",
                "workspace_list",
                "workspace_read",
                "container_logs",
                "container_list",
                "container_read",
                "secret_list",
                "workspace_search",
                "workspace_grep",
                "web_search",
                "web_read",
                "web_research",
                "image_describe",
                "lua",
                "wait_for_user",
                "notify",
            ]
        );
        // a category withheld from the chat is gone entirely, whatever the mode — except
        // the web and eyes, which are on for every chat: safe, and read-only
        let no_memory = Policy {
            mode: "act".into(),
            categories: vec!["thread".into()],
        };
        assert_eq!(
            names(&no_memory),
            vec![
                "thread_list",
                "thread_search",
                "thread_read",
                "web_search",
                "web_read",
                "web_research",
                "image_describe",
                "lua",
                "wait_for_user",
                "notify",
            ]
        );
        let blind = Policy {
            mode: "plan".into(),
            categories: vec!["thread".into()],
        };
        for name in [
            "web_search",
            "web_read",
            "web_research",
            "image_describe",
            "lua",
            "wait_for_user",
            "notify",
        ] {
            assert!(r.allows(&blind, name), "{name} is on without its category");
        }
        assert!(
            !r.allows(&blind, "memory_read"),
            "the rest still follows the policy"
        );
        assert!(r.allows(&act, "memory_write"));
        assert!(!r.allows(&plan, "memory_write"));
        assert!(!r.allows(&act, "nope"));
    }

    #[test]
    fn snippets_center_on_the_match() {
        let re = Regex::new("needle").unwrap();
        let line = format!("{} needle {}", "a".repeat(300), "b".repeat(300));
        let s = snippet(&line, &re, 220);
        assert!(s.contains("needle"));
        assert!(s.ends_with('…'));
        assert_eq!(s.chars().count(), 221);
        assert_eq!(snippet("short", &re, 220), "short");
    }

    #[test]
    fn cap_respects_char_boundaries() {
        let s = "ю".repeat(50);
        assert_eq!(
            cap_chars(&s, 10),
            format!("{}… [40 more chars]", "ю".repeat(10))
        );
    }

    #[tokio::test]
    async fn unknown_tool_and_missing_args_are_plain_errors() {
        let dir = tempfile::tempdir().unwrap();
        let app = App::for_tests(dir.path()).await;
        let ctx = ToolCtx {
            app: app.clone(),
            chat_id: "0".repeat(26),
            thread_id: "1".repeat(26),
            cancel: CancellationToken::new(),
            out: Default::default(),
        };
        let r = build();
        let act = Policy {
            mode: "act".into(),
            categories: vec![],
        };
        let plan = Policy {
            mode: "plan".into(),
            categories: vec![],
        };
        let err = r
            .call(ctx.clone(), &act, "nope", json!({}))
            .await
            .unwrap_err();
        assert!(err.contains("unknown tool"), "{err}");
        let err = r
            .call(ctx.clone(), &act, "memory_write", json!({ "path": "x.md" }))
            .await
            .unwrap_err();
        assert!(err.contains("`content`"), "{err}");
        // In plan mode the write is refused before it runs, whatever the arguments say.
        let err = r
            .call(
                ctx,
                &plan,
                "memory_write",
                json!({ "path": "x.md", "content": "x" }),
            )
            .await
            .unwrap_err();
        assert!(err.contains("not available"), "{err}");
    }

    #[test]
    fn a_question_choice_has_a_unique_safe_action_id() {
        let (question, choices) = wait_question(&json!({
            "question": "Start VPN?",
            "choices": [
                { "id": "approve", "title": "Approve" },
                { "id": "deny", "title": "Deny" }
            ]
        }))
        .unwrap();
        assert_eq!(question, "Start VPN?");
        assert_eq!(choices.len(), 2);
        assert_eq!(choices[0].id, "approve");

        let duplicate = wait_question(&json!({
            "question": "Start VPN?",
            "choices": [
                { "id": "same", "title": "One" },
                { "id": "same", "title": "Two" }
            ]
        }));
        assert!(duplicate.is_err(), "two buttons cannot share one action");
        let unsafe_id = wait_question(&json!({
            "question": "Start VPN?",
            "choices": [{ "id": "approve?", "title": "Approve" }]
        }));
        assert!(unsafe_id.is_err());
        let too_many = wait_question(&json!({
            "question": "Pick one",
            "choices": (0..5)
                .map(|i| json!({ "id": format!("choice-{i}"), "title": "Choice" }))
                .collect::<Vec<_>>()
        }));
        assert!(too_many.is_err());
    }
}
