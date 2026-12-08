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
    r.register(
        ToolSpec {
            name: "compact_context",
            category: "thread",
            read_only: false,
            always: false,
            timeout: None,
            description: "Fold this thread's oldest turns into its digest now. Its context                           window is about to run out and the fold is what frees room: the                           oldest whole turns are replaced by a summary the thread keeps                           reading, the newest three turns stay verbatim. Nothing is deleted                           from the transcript. Use it when you can tell the old part of the                           conversation is no longer needed verbatim — not on every step: a                           fold costs a model call and loses detail.",
            parameters: obj(&[], &[]),
        },
        |ctx, _args| async move { compact_context(ctx).await },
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
    artifacts::register(&mut r);
    r
}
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

// What the children need of each other, kept inside this module.
use memory::{memory_delete, memory_list, memory_read, memory_write};
mod artifacts;
use thread::{compact_context, thread_list, thread_read, thread_search};

mod memory;
mod thread;

#[cfg(test)]
mod tests;
