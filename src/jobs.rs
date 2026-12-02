//! Scheduled injections: a message put into a thread on a schedule, after which the
//! thread works on it in the background like on any message. Each is a Markdown file
//! under `data/jobs/`: the schedule and bookkeeping in the frontmatter, the message
//! in the body.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use time::{OffsetDateTime, format_description::well_known::Rfc3339};

use crate::{
    cron, doc,
    error::AppError,
    store,
    tools::{self, Registry, ToolCtx, ToolSpec},
};

/// Leave a busy thread alone; the run is recorded as skipped.
pub const SKIP_IF_BUSY: &str = "skip";
/// Wait for the thread's next step, like a message typed while it works.
pub const QUEUE_IF_BUSY: &str = "queue";

/// An injection's body is a message for a thread.
pub const KIND_MESSAGE: &str = "message";
/// …or a Lua script: run in the sandbox, it decides whom to wake, and with what.
pub const KIND_SCRIPT: &str = "script";

/// A script's status while it runs, on the page.
pub const RUNNING_STATUS: &str = "running";

/// The most of its memory a script may keep between runs.
pub const MAX_STATE: usize = 64 << 10;
/// The most of one run's output kept in the record, for the page.
pub const MAX_OUTPUT: usize = 4 << 10;
/// After this many failed runs in a row, the job's own thread is told.
pub const NOTICE_EVERY: u32 = 3;
/// The most injections one chat may have — a model in a loop stops here.
pub const MAX_PER_CHAT: usize = 50;

fn message_kind() -> String {
    KIND_MESSAGE.to_string()
}

fn no_state() -> serde_json::Value {
    serde_json::Value::Null
}

/// `message` or `script`, or why not.
pub fn check_kind(kind: Option<&str>) -> Result<String, String> {
    match kind.unwrap_or(KIND_MESSAGE) {
        KIND_MESSAGE => Ok(KIND_MESSAGE.to_string()),
        KIND_SCRIPT => Ok(KIND_SCRIPT.to_string()),
        other => Err(format!(
            "`kind` must be `{KIND_MESSAGE}` or `{KIND_SCRIPT}`, not `{other}`"
        )),
    }
}

fn yes() -> bool {
    true
}

fn skip_if_busy() -> String {
    SKIP_IF_BUSY.to_string()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Job {
    pub id: String,
    pub thread: String,
    pub chat: String,
    pub name: String,
    /// What the schedule parser understands; see `cron`.
    pub schedule: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    /// `skip` or `queue`; see the constants above.
    #[serde(default = "skip_if_busy")]
    pub if_busy: String,
    pub created: String,
    pub updated: String,
    #[serde(default)]
    pub next_run: Option<String>,
    #[serde(default)]
    pub last_run: Option<String>,
    /// For a message: `injected`, `skipped`, `thread closed`, `thread gone` or `failed`.
    /// For a script: `ran`, `injected`, `failed`, `timeout`, `skipped` — or `running`.
    #[serde(default)]
    pub last_status: Option<String>,
    #[serde(default)]
    pub runs: u64,
    /// `message` or `script`; the body of the file is the one or the other.
    #[serde(default = "message_kind")]
    pub kind: String,
    /// A script's last output — what it printed, what it called, or why it stopped — cut short.
    #[serde(default)]
    pub last_output: Option<String>,
    /// Runs in a row that failed or timed out; one that finished starts them over.
    #[serde(default)]
    pub failures: u32,
    /// A script's memory between runs, kept only from a run that finished.
    #[serde(default = "no_state")]
    pub state: serde_json::Value,
}

impl Job {
    pub fn is_script(&self) -> bool {
        self.kind == KIND_SCRIPT
    }
}

/// What a new or changed injection is asked to be. The engine validates it, since it
/// knows the threads.
#[derive(Deserialize, Default, Clone)]
pub struct JobPatch {
    #[serde(default)]
    pub thread: Option<String>,
    /// `message` or `script`; the body — `prompt` — is the one or the other.
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub prompt: Option<String>,
    #[serde(default)]
    pub schedule: Option<String>,
    #[serde(default)]
    pub if_busy: Option<String>,
    #[serde(default)]
    pub enabled: Option<bool>,
}

pub struct Jobs {
    dir: PathBuf,
}

impl Jobs {
    pub fn new(root: &Path) -> Self {
        Self {
            dir: root.join("jobs"),
        }
    }

    pub async fn init(&self) -> Result<(), AppError> {
        tokio::fs::create_dir_all(&self.dir).await?;
        Ok(())
    }

    pub async fn list(&self) -> Vec<Job> {
        let mut out = Vec::new();
        let Ok(mut rd) = tokio::fs::read_dir(&self.dir).await else {
            return out;
        };
        while let Ok(Some(entry)) = rd.next_entry().await {
            if entry.path().extension().is_none_or(|e| e != "md") {
                continue;
            }
            let Ok(src) = tokio::fs::read_to_string(entry.path()).await else {
                continue;
            };
            if let Ok(job) = store::from_meta::<Job>(&src) {
                out.push(job);
            }
        }
        out.sort_by(|a, b| a.created.cmp(&b.created));
        out
    }

    fn file(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.md"))
    }

    /// The job and the message it injects.
    pub async fn read(&self, id: &str) -> Result<(Job, String), AppError> {
        let src = match tokio::fs::read_to_string(self.file(id)).await {
            Ok(src) => src,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(AppError::not_found("injection"));
            }
            Err(e) => return Err(e.into()),
        };
        let doc = doc::split(&src);
        let job: Job = serde_json::from_value(serde_json::Value::Object(doc.meta))
            .map_err(|e| AppError::internal(format!("corrupt injection: {e}")))?;
        // The file keeps a final newline; the message does not need it.
        Ok((job, doc.body.trim().to_string()))
    }

    pub async fn write(&self, job: &Job, prompt: &str) -> Result<(), AppError> {
        let meta = serde_json::to_value(job)?;
        let meta = meta
            .as_object()
            .ok_or_else(|| AppError::internal("job is not an object"))?;
        store::atomic_write(&self.file(&job.id), doc::render(meta, prompt).as_bytes()).await
    }

    pub async fn delete(&self, id: &str) -> Result<(), AppError> {
        match tokio::fs::remove_file(self.file(id)).await {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                Err(AppError::not_found("injection"))
            }
            other => other.map_err(Into::into),
        }
    }
}

/// A name for an injection nobody named: the start of its message, cut at a word.
pub fn name_from(prompt: &str) -> String {
    let line = prompt
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("Injection");
    let mut name: String = line.chars().take(48).collect();
    if name.chars().count() < line.chars().count() {
        match name.rfind(' ').filter(|at| *at > 16) {
            Some(at) => name.truncate(at),
            None => {
                while !name.is_char_boundary(name.len()) {
                    name.pop();
                }
            }
        }
        name.push('…');
    }
    name
}

/// A name for a script nobody named: its first comment, without the dashes.
pub fn name_from_script(code: &str) -> String {
    let line = code
        .lines()
        .map(str::trim)
        .filter_map(|l| l.strip_prefix("--").map(str::trim))
        .find(|rest| !rest.is_empty())
        .unwrap_or("Script");
    name_from(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripts_are_named_by_their_first_comment_and_kinds_are_two() {
        assert_eq!(
            name_from_script("-- Check the certificates\nlocal x = 1"),
            "Check the certificates"
        );
        assert_eq!(name_from_script("local x = 1\n-- late"), "late");
        assert_eq!(name_from_script(""), "Script");
        assert_eq!(check_kind(None), Ok("message".into()));
        assert_eq!(check_kind(Some("script")), Ok("script".into()));
        assert!(
            check_kind(Some("poem"))
                .unwrap_err()
                .contains("`kind` must be")
        );
        // A record from before scripts were has their defaults.
        let old = serde_json::from_value::<Job>(serde_json::json!({
            "id": "j", "thread": "t", "chat": "c", "name": "n", "schedule": "every 1h",
            "created": "c", "updated": "u"
        }))
        .unwrap();
        assert_eq!(old.kind, "message");
        assert_eq!(old.state, serde_json::Value::Null);
        assert_eq!((old.failures, old.runs, old.last_output), (0, 0, None));
    }

    #[test]
    fn names_come_from_the_message_and_cut_at_a_word() {
        assert_eq!(
            name_from("Check the certificates"),
            "Check the certificates"
        );
        assert_eq!(
            name_from("\n  Check certificate expiry on the edge proxies and write what you find  "),
            "Check certificate expiry on the edge proxies…"
        );
        assert_eq!(name_from(""), "Injection");
    }
}

// ---- the model's own way with injections

/// How `remind{ after = … }` reads — `after`, not `in`: `in` is a word of Lua, and the
/// model calls this from scripts too.: `20m`, `1h30m`, `2d`, `1w`, `90s` — in seconds.
fn in_seconds(spec: &str) -> Result<i64, String> {
    let shape = "`after` is a time from now, as in `20m`, `1h30m`, `2d` or `1w`";
    let mut total = 0i64;
    let mut rest = spec.trim();
    while !rest.is_empty() {
        let digits = rest.chars().take_while(char::is_ascii_digit).count();
        if digits == 0 {
            return Err(format!("{shape} — not `{spec}`"));
        }
        let (count, unit) = rest.split_at(digits);
        let count: i64 = count.parse().map_err(|_| shape.to_string())?;
        let seconds = match unit.chars().next() {
            Some('s') => 1,
            Some('m') => 60,
            Some('h') => 3_600,
            Some('d') => 86_400,
            Some('w') => 604_800,
            _ => return Err(format!("{shape} — not `{spec}`")),
        };
        rest = &unit[1..];
        total += count.saturating_mul(seconds);
    }
    if total < 60 {
        return Err("nothing under a minute: the scheduler looks every 15 seconds".into());
    }
    Ok(total)
}

/// `20m` said in words, for the answer.
fn in_words(seconds: i64) -> String {
    const UNITS: [(i64, &str); 5] = [
        (604_800, "week"),
        (86_400, "day"),
        (3_600, "hour"),
        (60, "minute"),
        (1, "second"),
    ];
    let (size, unit) = UNITS
        .iter()
        .find(|(size, _)| seconds >= *size)
        .unwrap_or(&(1, "second"));
    let count = seconds / size;
    format!("{count} {unit}{}", if count == 1 { "" } else { "s" })
}

/// One injection as a line for the model.
fn line_of(job: &serde_json::Value) -> String {
    let text = |key: &str| {
        job[key]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .unwrap_or_else(|| "-".to_string())
    };
    format!(
        "{}{} ({}) — {} — next {} — last {} — {} › {}",
        if job["enabled"].as_bool() == Some(false) {
            "[paused] "
        } else {
            ""
        },
        text("name"),
        text("id"),
        text("schedule_text"),
        text("next_run"),
        text("last_status"),
        text("chat_title"),
        text("thread_title")
    )
}

/// The tools by which the model wakes itself and schedules work: act mode only, since
/// they change what the service will do later.
pub fn register(r: &mut Registry) {
    let spec = ToolSpec::new;

    r.register(
        spec(
            "remind",
            "jobs",
            false,
            "Put a message in front of you in this thread after a delay — wake yourself \
             when there is something to come back to. It is an injection with schedule \
             `once`, shows in Injections, and waits if the thread is busy.",
            tools::obj(
                &[
                    ("text", "string", "What you are to be told when the time comes, as if the operator typed it."),
                    ("after", "string", "How long to wait: `20m`, `1h30m`, `2d`. Nothing under a minute."),
                    ("at", "string", "Or when: an RFC 3339 time to come, `2026-12-02T09:00:00Z`. One of `after` and `at`."),
                ],
                &["text"],
            ),
        ),
        |ctx: ToolCtx, args: serde_json::Value| async move {
            let text = tools::required(&args, "text")?.trim().to_string();
            let now = OffsetDateTime::now_utc();
            let at = match (tools::arg(&args, "after"), tools::arg(&args, "at")) {
                (Some(_), Some(_)) => {
                    return Err("one of `after` and `at`, not both".into());
                }
                (Some(wait), None) => now + time::Duration::seconds(in_seconds(wait)?),
                (None, Some(at)) => OffsetDateTime::parse(at.trim(), &Rfc3339)
                    .map_err(|_| "`at` is an RFC 3339 time, as in `2026-12-02T09:00:00Z`".to_string())?,
                (None, None) => return Err("say when: `after` or `at`".into()),
            };
            if at <= now {
                return Err("that time is in the past".into());
            }
            let seconds = (at - now).whole_seconds();
            let job = ctx
                .app
                .create_job(JobPatch {
                    thread: Some(ctx.thread_id.clone()),
                    name: Some(name_from(&text)),
                    prompt: Some(text),
                    schedule: Some(format!("once {}", cron::stamp(&at))),
                    if_busy: Some(QUEUE_IF_BUSY.to_string()),
                    ..Default::default()
                })
                .await
                .map_err(|e| e.message)?;
            Ok(format!(
                "Reminder set for {} — in {}. It is in Injections as “{}” ({}); `schedule_cancel` undoes it.",
                cron::stamp(&at),
                in_words(seconds),
                job["name"].as_str().unwrap_or_default(),
                job["id"].as_str().unwrap_or_default()
            ))
        },
    );

    r.register(
        spec(
            "schedule",
            "jobs",
            false,
            "Schedule an injection: a message put into a thread on a schedule, or a Lua \
             script run by the service on it. A script runs in the sandbox with the \
             chat's tools as `tools.<name>`, `http.request` and `http.json` to read \
             APIs, `state` for its memory between runs, and `inject{ thread, text }` to \
             wake a thread (this one unless it names another). It costs no tokens until \
             it injects. Try a script with `dry_run` first: it runs now, shows what it \
             would inject, and nothing is scheduled.",
            tools::obj(
                &[
                    ("schedule", "string", "`every 30m`, a cron (`0 6 * * *`), or `once 2026-12-02T09:00:00Z`. Not more often than once a minute."),
                    ("text", "string", "The message to inject. One of `text` and `script`."),
                    ("script", "string", "A Lua 5.4 script. One of `text` and `script`."),
                    ("name", "string", "A short name; the start of the message or the script's first comment otherwise."),
                    ("thread", "string", "The thread to inject into; this one unless said."),
                    ("if_busy", "string", "`skip` or `queue` when the thread is busy. A message skips by default; a script waits."),
                    ("dry_run", "boolean", "For a script: run it now and show what it would inject, without scheduling it."),
                ],
                &["schedule"],
            ),
        ),
        |ctx: ToolCtx, args: serde_json::Value| async move {
            let schedule = tools::required(&args, "schedule")?.trim().to_string();
            let text = tools::arg(&args, "text").map(str::trim).filter(|t| !t.is_empty());
            let script = tools::arg(&args, "script").map(str::trim).filter(|s| !s.is_empty());
            let (kind, body) = match (text, script) {
                (Some(_), Some(_)) => return Err("one of `text` and `script`, not both".into()),
                (Some(text), None) => (KIND_MESSAGE, text.to_string()),
                (None, Some(code)) => (KIND_SCRIPT, code.to_string()),
                (None, None) => return Err("say what to schedule: `text` or `script`".into()),
            };
            let thread = tools::arg(&args, "thread").unwrap_or(&ctx.thread_id).to_string();
            if kind == KIND_SCRIPT && args.get("dry_run").and_then(serde_json::Value::as_bool) == Some(true) {
                let dry = ctx.app.dry_run(&thread, &body).await.map_err(|e| e.message)?;
                return Ok(format!(
                    "Dry run of the script — {}.\n\n{}\n— calls:\n{}\nNothing was injected and nothing was scheduled; call again without `dry_run` to schedule it.",
                    if dry["ok"] == true { "it ran to the end" } else { "it stopped" },
                    dry["output"].as_str().unwrap_or_default(),
                    dry["calls"].as_str().unwrap_or_default()
                ));
            }
            let job = ctx
                .app
                .create_job(JobPatch {
                    thread: Some(thread),
                    kind: Some(kind.to_string()),
                    name: tools::arg(&args, "name").map(str::to_string),
                    prompt: Some(body),
                    schedule: Some(schedule),
                    if_busy: tools::arg(&args, "if_busy").map(str::to_string),
                    ..Default::default()
                })
                .await
                .map_err(|e| e.message)?;
            Ok(format!(
                "Scheduled “{}” ({}): {}; next run {}. It is in Injections.",
                job["name"].as_str().unwrap_or_default(),
                job["kind"].as_str().unwrap_or_default(),
                job["schedule_text"].as_str().unwrap_or_default(),
                job["next_run"].as_str().unwrap_or("none"),
            ))
        },
    );

    r.register(
        spec(
            "schedule_list",
            "jobs",
            false,
            "The injections there are, a line each: name, id, kind, schedule, next run, last \
             status, and the chat and thread. Use it before making another, and to find an \
             id for `schedule_cancel`.",
            tools::obj(&[], &[]),
        ),
        |ctx: ToolCtx, _args: serde_json::Value| async move {
            let jobs = ctx.app.jobs_api().await;
            if jobs.is_empty() {
                return Ok("No injections yet.".into());
            }
            let lines: Vec<String> = jobs.iter().map(line_of).collect();
            Ok(format!("{} injections:\n{}", lines.len(), lines.join("\n")))
        },
    );

    r.register(
        spec(
            "schedule_cancel",
            "jobs",
            false,
            "Cancel an injection of this chat, by id or by name. What it already put into \
             threads stays there.",
            tools::obj(
                &[
                    (
                        "id",
                        "string",
                        "The injection's id, as `schedule_list` shows.",
                    ),
                    (
                        "name",
                        "string",
                        "Or its name, if only one injection of this chat has it.",
                    ),
                ],
                &[],
            ),
        ),
        |ctx: ToolCtx, args: serde_json::Value| async move {
            let id = tools::arg(&args, "id")
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let name = tools::arg(&args, "name")
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let (id, name) = match (id, name) {
                (Some(id), None) => (id.to_string(), None),
                (None, Some(name)) => (String::new(), Some(name.to_string())),
                _ => return Err("one of `id` and `name`".into()),
            };
            let jobs = ctx.app.jobs_api().await;
            let mine = |job: &serde_json::Value| job["chat"].as_str() == Some(ctx.chat_id.as_str());
            let found: Vec<&serde_json::Value> = jobs
                .iter()
                .filter(|job| {
                    job["id"].as_str() == Some(id.as_str())
                        || name
                            .as_deref()
                            .is_some_and(|n| job["name"].as_str() == Some(n))
                })
                .collect();
            let [job] = found.as_slice() else {
                return Err(match found.len() {
                    0 => format!(
                        "no injection {} in this chat",
                        if name.is_some() {
                            "of that name"
                        } else {
                            "with that id"
                        }
                    ),
                    _ => format!(
                        "{} injections carry that name; go by id, from `schedule_list`",
                        found.len()
                    ),
                });
            };
            if !mine(job) {
                return Err(format!(
                    "that injection belongs to chat “{}”, not this one",
                    job["chat_title"].as_str().unwrap_or("another")
                ));
            }
            let id = job["id"].as_str().unwrap_or_default().to_string();
            ctx.app.delete_job(&id).await.map_err(|e| e.message)?;
            Ok(format!(
                "Cancelled “{}” ({}).",
                job["name"].as_str().unwrap_or_default(),
                job["schedule_text"].as_str().unwrap_or_default()
            ))
        },
    );
}

/// What every system prompt says of them.
pub fn prompt_section() -> &'static str {
    "## Injections\n\n`remind{ text, after }` puts a message in this thread after a delay, to come back to something. `schedule{ … }` makes an injection — a message, or a Lua script the service runs on a schedule with `http` to read APIs, `state` to remember between runs and `inject` to wake a thread — and costs no tokens until it injects; try a script with `dry_run` first. `schedule_list` and `schedule_cancel` manage them; all of it shows in Injections.\n\n"
}

#[cfg(test)]
mod tool_tests {
    use super::*;
    use crate::{
        engine::App,
        store::{ChatMeta, ToolPolicy},
    };
    use serde_json::{Value, json};
    use std::sync::Arc;

    /// A chat in act mode with a thread, and a way to call the tools as the model would.
    async fn bed() -> (tempfile::TempDir, Arc<App>, ChatMeta, String) {
        let dir = tempfile::tempdir().unwrap();
        let app = crate::engine::App::for_tests(dir.path()).await;
        let chat = app
            .store
            .create_chat_with("c", "default", crate::store::MODE_ACT, vec![])
            .await
            .unwrap();
        let thread = app
            .create_thread(&chat.id, Some("Ops".to_string()))
            .await
            .unwrap();
        let id = thread.id.clone();
        (dir, app, chat, id)
    }

    async fn tool(
        app: &Arc<App>,
        chat: &ChatMeta,
        thread: &str,
        name: &str,
        args: Value,
    ) -> Result<String, String> {
        app.tools
            .call(
                ToolCtx {
                    app: app.clone(),
                    chat_id: chat.id.clone(),
                    thread_id: thread.to_string(),
                    cancel: Default::default(),
                    out: Default::default(),
                },
                &ToolPolicy::of(chat),
                name,
                args,
            )
            .await
    }

    async fn jobs_of(app: &Arc<App>) -> Vec<Value> {
        app.jobs_api().await
    }

    #[tokio::test]
    async fn a_reminder_is_a_once_injection_for_this_thread() {
        let (_dir, app, chat, thread) = bed().await;
        let said = tool(
            &app,
            &chat,
            &thread,
            "remind",
            json!({ "text": "check the certs", "after": "20m" }),
        )
        .await
        .unwrap();
        assert!(
            said.starts_with("Reminder set for ")
                && said.contains("— in 20 minutes. It is in Injections as “check the certs”"),
            "{said}"
        );
        let jobs = jobs_of(&app).await;
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0]["kind"], "message");
        assert_eq!(jobs[0]["if_busy"], "queue");
        assert_eq!(jobs[0]["thread"], thread);
        assert!(jobs[0]["schedule"].as_str().unwrap().starts_with("once 20"));

        for (args, words) in [
            (
                json!({ "text": "x", "after": "30s" }),
                "nothing under a minute",
            ),
            (
                json!({ "text": "x", "after": "soon" }),
                "`after` is a time from now",
            ),
            (
                json!({ "text": "x", "after": "20m", "at": "2999-01-01T00:00:00Z" }),
                "one of `after` and `at`",
            ),
            (json!({ "text": "x" }), "say when"),
            (
                json!({ "text": "x", "at": "2020-01-01T00:00:00Z" }),
                "in the past",
            ),
            (json!({ "text": "x", "at": "tomorrow" }), "RFC 3339"),
            (json!({ "after": "20m" }), "`text` is required"),
        ] {
            let err = tool(&app, &chat, &thread, "remind", args)
                .await
                .unwrap_err();
            assert!(err.contains(words), "{err}");
        }
        assert_eq!(in_seconds("1h30m"), Ok(5_400));
        assert_eq!(in_seconds("2d"), Ok(172_800));
        assert_eq!(in_words(1_200), "20 minutes");
        assert_eq!(in_words(3_600), "1 hour");
    }

    #[tokio::test]
    async fn schedule_makes_a_message_or_a_script_and_a_dry_run_schedules_nothing() {
        let (_dir, app, chat, thread) = bed().await;
        let said = tool(
            &app,
            &chat,
            &thread,
            "schedule",
            json!({ "schedule": "every 30m", "text": "look in on the edge" }),
        )
        .await
        .unwrap();
        assert!(
            said.starts_with("Scheduled “look in on the edge” (message): Every 30 minutes"),
            "{said}"
        );
        assert_eq!(jobs_of(&app).await[0]["if_busy"], "skip");

        // A dry run shows what the script would do, and makes nothing.
        let said = tool(
            &app,
            &chat,
            &thread,
            "schedule",
            json!({ "schedule": "every 1h", "script": "-- Watch the edge\ninject{ text = 'would wake' } return 'ran'", "dry_run": true }),
        )
        .await
        .unwrap();
        assert!(
            said.starts_with("Dry run of the script — it ran to the end."),
            "{said}"
        );
        assert!(
            said.contains("dry run: not injected") && said.contains("→ inject: dry run"),
            "{said}"
        );
        assert_eq!(jobs_of(&app).await.len(), 1);

        let said = tool(
            &app,
            &chat,
            &thread,
            "schedule",
            json!({ "schedule": "every 1h", "script": "-- Watch the edge\ninject{ text = 'would wake' } return 'ran'", "if_busy": "queue" }),
        )
        .await
        .unwrap();
        assert!(
            said.starts_with("Scheduled “Watch the edge” (script)"),
            "{said}"
        );
        let jobs = jobs_of(&app).await;
        assert_eq!(jobs.len(), 2);
        assert_eq!(
            (jobs[1]["kind"].clone(), jobs[1]["if_busy"].clone()),
            (json!("script"), json!("queue"))
        );

        for (args, words) in [
            (json!({ "schedule": "every 1h" }), "say what to schedule"),
            (
                json!({ "schedule": "every 1h", "text": "a", "script": "return 1" }),
                "not both",
            ),
            (
                json!({ "schedule": "every 1h", "script": "return +" }),
                "does not parse",
            ),
            (
                json!({ "schedule": "every 30s", "text": "a" }),
                "use m, h, d or w",
            ),
            (
                json!({ "schedule": "once 2020-01-01T00:00:00Z", "text": "a" }),
                "in the past",
            ),
        ] {
            let err = tool(&app, &chat, &thread, "schedule", args)
                .await
                .unwrap_err();
            assert!(err.contains(words), "{err}");
        }
    }

    #[tokio::test]
    async fn the_list_shows_all_and_cancelling_stays_within_the_chat() {
        let (_dir, app, chat, thread) = bed().await;
        let theirs = app
            .store
            .create_chat_with("d", "default", crate::store::MODE_ACT, vec![])
            .await
            .unwrap();
        let their_thread = app.create_thread(&theirs.id, None).await.unwrap();
        tool(
            &app,
            &chat,
            &thread,
            "schedule",
            json!({ "schedule": "every 1h", "text": "mine", "name": "Sweep" }),
        )
        .await
        .unwrap();
        tool(
            &app,
            &theirs,
            &their_thread.id,
            "schedule",
            json!({ "schedule": "every 1h", "text": "theirs", "name": "Guard" }),
        )
        .await
        .unwrap();

        let listed = tool(&app, &chat, &thread, "schedule_list", json!({}))
            .await
            .unwrap();
        assert!(listed.starts_with("2 injections:\n"), "{listed}");
        assert!(
            listed.contains("Sweep (") && listed.contains("Guard (") && listed.contains("c › Ops"),
            "{listed}"
        );

        // Another chat's injection is not mine to cancel.
        let err = tool(
            &app,
            &chat,
            &thread,
            "schedule_cancel",
            json!({ "name": "Guard" }),
        )
        .await
        .unwrap_err();
        assert!(err.contains("belongs to chat “d”"), "{err}");
        let said = tool(
            &app,
            &chat,
            &thread,
            "schedule_cancel",
            json!({ "name": "Sweep" }),
        )
        .await
        .unwrap();
        assert!(said.starts_with("Cancelled “Sweep”"), "{said}");
        assert_eq!(jobs_of(&app).await.len(), 1);
        let err = tool(
            &app,
            &chat,
            &thread,
            "schedule_cancel",
            json!({ "name": "Sweep" }),
        )
        .await
        .unwrap_err();
        assert!(err.contains("no injection of that name"), "{err}");
        let err = tool(&app, &chat, &thread, "schedule_cancel", json!({}))
            .await
            .unwrap_err();
        assert!(err.contains("one of `id` and `name`"), "{err}");
    }

    #[tokio::test]
    async fn plan_mode_has_no_scheduling() {
        let (_dir, app, mut chat, thread) = bed().await;
        chat.mode = crate::store::MODE_PLAN.to_string();
        let err = tool(
            &app,
            &chat,
            &thread,
            "remind",
            json!({ "text": "x", "after": "20m" }),
        )
        .await
        .unwrap_err();
        assert!(
            err.contains("`remind` is not available in this chat while it is in plan mode"),
            "{err}"
        );
        assert!(jobs_of(&app).await.is_empty());
    }
}
