//! Scheduled injections: a message put into a thread on a schedule, after which the
//! thread works on it in the background like on any message. Each is a Markdown file
//! under `data/jobs/`: the schedule and bookkeeping in the frontmatter, the message
//! in the body.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{doc, error::AppError, store};

mod tools;

pub use tools::{prompt_section, register};

#[cfg(test)]
mod tool_tests;

/// Leave a busy thread alone; the run is recorded as skipped.
pub const SKIP_IF_BUSY: &str = "skip";
/// Wait for the thread's next step, like a message typed while it works.
pub const QUEUE_IF_BUSY: &str = "queue";

/// An injection's body is a message for a thread.
pub const KIND_MESSAGE: &str = "message";
/// …or a Lua script: run in the sandbox, it decides whom to wake, and with what.
pub const KIND_SCRIPT: &str = "script";

/// Each run's message goes into the job's own thread — the old way, and the default.
pub const TARGET_THREAD: &str = "thread";
/// Each run's message goes into a fresh thread inside the job's chat.
pub const TARGET_NEW_THREAD: &str = "new_thread";

fn default_target() -> String {
    TARGET_THREAD.to_string()
}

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
    /// `thread` or `new_thread`: where a run's message lands. A record from before this
    /// field existed reads as `thread`.
    #[serde(default = "default_target")]
    pub target: String,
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
    /// `thread` or `new_thread`; absent keeps what the job already is.
    #[serde(default)]
    pub target: Option<String>,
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

    /// Every job, and the files that could not be read (the directory itself, when even listing
    /// failed). A list with any of those is incomplete, and nothing may be decided from it: a
    /// thread that owns an unreadable job still owns it.
    pub async fn list_checked(&self) -> (Vec<Job>, Vec<String>) {
        let mut out = Vec::new();
        let mut unreadable = Vec::new();
        let mut rd = match tokio::fs::read_dir(&self.dir).await {
            Ok(rd) => rd,
            Err(_) => return (out, vec!["jobs directory".into()]),
        };
        loop {
            let entry = match rd.next_entry().await {
                Ok(Some(entry)) => entry,
                Ok(None) => break,
                Err(_) => {
                    unreadable.push("jobs directory".into());
                    break;
                }
            };
            if entry.path().extension().is_none_or(|e| e != "md") {
                continue;
            }
            let name = || entry.file_name().to_string_lossy().into_owned();
            let Ok(src) = tokio::fs::read_to_string(entry.path()).await else {
                unreadable.push(name());
                continue;
            };
            match store::from_meta::<Job>(&src) {
                Ok(job) => out.push(job),
                Err(_) => unreadable.push(name()),
            }
        }
        out.sort_by(|a, b| a.created.cmp(&b.created));
        (out, unreadable)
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
        assert_eq!(
            old.target, "thread",
            "a record without the field is a thread target"
        );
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

    #[tokio::test]
    async fn a_new_thread_target_round_trips_through_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let store = Jobs::new(dir.path());
        store.init().await.unwrap();
        let job = Job {
            id: "j1".into(),
            thread: "owner".into(),
            chat: "c".into(),
            target: TARGET_NEW_THREAD.into(),
            name: "watcher".into(),
            schedule: "every 1h".into(),
            enabled: true,
            if_busy: SKIP_IF_BUSY.into(),
            created: "c".into(),
            updated: "u".into(),
            next_run: None,
            last_run: None,
            last_status: None,
            runs: 0,
            kind: KIND_MESSAGE.into(),
            last_output: None,
            failures: 0,
            state: serde_json::Value::Null,
        };
        store.write(&job, "check this").await.unwrap();
        let (back, body) = store.read("j1").await.unwrap();
        assert_eq!(back.target, "new_thread");
        assert_eq!(body, "check this");
    }
}
