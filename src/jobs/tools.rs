// ---- the model's own way with injections

use time::{OffsetDateTime, format_description::well_known::Rfc3339};

use crate::{
    cron,
    tools::{self, Registry, ToolCtx, ToolSpec},
};

use super::{JobPatch, KIND_MESSAGE, KIND_SCRIPT, QUEUE_IF_BUSY, name_from};

/// How `remind{ after = … }` reads — `after`, not `in`: `in` is a word of Lua, and the
/// model calls this from scripts too.: `20m`, `1h30m`, `2d`, `1w`, `90s` — in seconds.
pub(super) fn in_seconds(spec: &str) -> Result<i64, String> {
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
pub(super) fn in_words(seconds: i64) -> String {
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
pub(super) fn line_of(job: &serde_json::Value) -> String {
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
