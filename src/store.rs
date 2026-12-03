//! File-system store: every entity is a markdown document under the data directory.
//!
//! ```text
//! <data>/
//!   keys                          access keys, one per line
//!   settings.md                   runtime settings (frontmatter)
//!   prompts/<id>.md               system prompt library
//!   chats/<chat-id>/
//!     chat.md                     title, prompt, free-form description
//!     memory/**                   persistent memory, shared by all threads of the chat
//!     threads/<thread-id>/
//!       thread.md                 append-only transcript
//!       state.md                  status, title, queue of not-yet-delivered messages
//!       digest.md                 rolling summary of the folded-away part of the transcript
//!   trash/                        deleted things, until someone empties it
//! ```

use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Map, Value, json};
use tokio::io::AsyncReadExt;

use crate::{
    config::Settings,
    doc,
    error::AppError,
    ids,
    transcript::{self, Block},
};

pub const IDLE: &str = "idle";
pub const RUNNING: &str = "running";
pub const CLOSED: &str = "closed";

pub const MAX_MEMORY_FILE: usize = 1024 * 1024;

const SETTINGS_NOTE: &str = "_Service settings. Editable here or in the admin UI._";

const DEFAULT_PROMPT: &str = "\
You are a helpful, precise assistant working inside a long-lived chat.

- Answer in the user's language.
- Be direct; skip filler.
- When you use tools, say briefly what you are doing and why.
- The chat memory (markdown files) is shared by all threads of this chat: write durable
  facts, decisions and gotchas there instead of relying on the transcript.
";

const OPS_PROMPT: &str = "\
You are an on-call operations engineer with deep knowledge of Linux, containers,
Kubernetes, networking and CI/CD.

- Diagnose before you change: gather facts first, state a hypothesis, then verify it.
- Never run a destructive action without spelling out exactly what it will do and
  waiting for confirmation.
- Prefer read-only commands; quote the exact commands you ran and their output.
- Keep a running log of what you tried and what you learned in the chat memory, so the
  next shift doesn't start from zero.
- When you're done, finish with: what was wrong, what you changed, how to verify it,
  and what to watch.
";

pub const MODE_PLAN: &str = "plan";
pub const MODE_ACT: &str = "act";

fn default_mode() -> String {
    MODE_PLAN.to_string()
}

pub fn valid_mode(mode: &str) -> bool {
    matches!(mode, MODE_PLAN | MODE_ACT)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChatMeta {
    pub id: String,
    pub title: String,
    /// Id of the system prompt from the prompt library.
    pub prompt: String,
    /// `plan`: the model may only use read-only tools. `act`: every tool the chat has.
    #[serde(default = "default_mode")]
    pub mode: String,
    /// Tool categories this chat may use. Empty means all of them.
    #[serde(default)]
    pub categories: Vec<String>,
    pub created: String,
    pub updated: String,
}

/// Which tools a chat lets its model use. Every thread of the chat follows it.
#[derive(Clone, Debug)]
pub struct ToolPolicy {
    pub mode: String,
    pub categories: Vec<String>,
}

impl ToolPolicy {
    pub fn of(chat: &ChatMeta) -> Self {
        Self {
            mode: chat.mode.clone(),
            categories: chat.categories.clone(),
        }
    }

    /// For a chat that cannot be read: nothing that changes anything.
    pub fn locked() -> Self {
        Self {
            mode: MODE_PLAN.to_string(),
            categories: Vec::new(),
        }
    }

    /// Read-only tools follow the categories alone; a tool that changes things also
    /// needs the chat to be in `act` mode.
    pub fn allows(&self, category: &str, read_only: bool) -> bool {
        let in_scope = self.categories.is_empty() || self.categories.iter().any(|c| c == category);
        in_scope && (read_only || self.mode == MODE_ACT)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ThreadMeta {
    pub id: String,
    pub chat: String,
    /// Empty until set by the user or derived from the first message.
    pub title: String,
    pub status: String,
    pub created: String,
    pub updated: String,
    /// Last block seq folded into the digest. Blocks above it live in the context window only.
    #[serde(default)]
    pub digest_upto: u64,
    #[serde(default)]
    pub last_error: Option<String>,
    /// Which named provider this thread talks to; None follows the service default. It lives
    /// with the thread so the next turn, and the next restart, ask the same server.
    #[serde(default)]
    pub provider: Option<String>,
}

/// When a message sent to a busy agent enters the conversation.
///
/// Two verbs, not three modes. There is no "wait until the agent is free" option,
/// because that is not a choice the operator can make: it is simply what already
/// happens when the turn ends before the next step boundary. Offering it as a
/// per-message switch meant offering a setting whose consequences nobody could
/// predict or check after the fact.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Delivery {
    /// At the next step boundary, in the order it arrived — the default.
    ///
    /// Aliases, not a migration: state files already on disk carry the old names,
    /// and a queue record that fails to read takes the whole thread down with it,
    /// because `load_thread` propagates the error. Both old names meant "put it in
    /// the queue" as far as the operator could tell.
    #[default]
    #[serde(alias = "step")]
    #[serde(alias = "turn")]
    Queue,
    /// Cut the running turn short so this message is the next thing said.
    Interrupt,
}

/// A user message accepted while a turn was running; it enters the transcript when delivered.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Queued {
    pub id: String,
    pub ts: String,
    pub text: String,
    /// The moment it asked for. Records that predate the field, and records naming
    /// the removed modes, are all `Queue`.

    #[serde(default)]
    pub when: Delivery,
    /// Set when the message comes from a scheduled injection rather than a person.
    #[serde(default)]
    pub job: Option<JobRef>,
    /// Files the operator attached, by path under the workspace (`attachments/…`).
    #[serde(default)]
    pub attachments: Vec<String>,
}

/// The injection a message came from.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct JobRef {
    pub id: String,
    pub name: String,
    /// `message` or `script`: what woke the thread.
    #[serde(default = "message_job")]
    pub kind: String,
}

fn message_job() -> String {
    crate::jobs::KIND_MESSAGE.to_string()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PromptMeta {
    pub id: String,
    pub title: String,
    pub description: String,
    pub updated: String,
}

pub struct Prompt {
    pub meta: PromptMeta,
    pub body: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct MemFile {
    pub path: String,
    pub size: u64,
    pub updated: String,
    /// First heading, or the first non-empty line.
    pub title: String,
}

#[derive(Deserialize)]
struct StateDoc {
    #[serde(flatten)]
    meta: ThreadMeta,
    #[serde(default)]
    queue: Vec<Queued>,
}

pub struct Store {
    pub root: PathBuf,
    /// Where the service's age identity lives. When it is set, the keys in `settings.md` are
    /// written as armored ciphertext, so reading the data directory — or copying it to
    /// another machine — no longer hands over the model servers' credentials.
    pub secrets_path: Option<PathBuf>,
}

impl Store {
    /// The root is made absolute: the engine insists on absolute bind-mount sources,
    /// and the service may well be started with `--data-dir data`.
    pub fn new(root: PathBuf) -> Self {
        Self {
            root: std::path::absolute(&root).unwrap_or(root),
            secrets_path: None,
        }
    }

    /// Name the identity the settings' keys are sealed to.
    pub fn with_secrets_path(mut self, path: PathBuf) -> Self {
        self.secrets_path = Some(std::path::absolute(&path).unwrap_or(path));
        self
    }

    /// The identity to seal to. Failing to read it is not something to carry on past:
    /// writing plaintext because the key would not open would quietly undo the encryption
    /// the operator is relying on.
    fn cipher(&self) -> Result<Option<crate::secrets::Key>, AppError> {
        match &self.secrets_path {
            None => Ok(None),
            Some(path) => crate::secrets::Key::load(path).map(Some).map_err(|e| {
                AppError::internal(format!(
                    "{} cannot be read; the settings' keys cannot be written safely without it: {e}",
                    path.display()
                ))
            }),
        }
    }

    /// Write a key into the settings file: sealed when the service has an age identity, and
    /// in the clear only for a store that was never given one.
    fn seal_key(cipher: &Option<crate::secrets::Key>, key: &str) -> Result<String, AppError> {
        match cipher {
            None => Ok(key.to_string()),
            Some(k) => k
                .seal(key)
                .map_err(|e| AppError::internal(format!("cannot seal the model key: {e}"))),
        }
    }

    // ---- paths

    pub fn keys_path(&self) -> PathBuf {
        self.root.join("keys")
    }

    pub fn settings_path(&self) -> PathBuf {
        self.root.join("settings.md")
    }

    fn prompts_dir(&self) -> PathBuf {
        self.root.join("prompts")
    }

    fn chats_dir(&self) -> PathBuf {
        self.root.join("chats")
    }

    pub fn chat_dir(&self, chat: &str) -> PathBuf {
        self.chats_dir().join(chat)
    }

    /// The agent's own directory, the one its containers see as `/workspace`.
    pub fn workspace_dir(&self, chat: &str) -> PathBuf {
        self.chat_dir(chat).join("workspace")
    }

    pub fn workspace(&self, chat: &str) -> crate::workspace::Workspace {
        crate::workspace::Workspace::new(self.workspace_dir(chat))
    }

    /// Memory is a folder of the workspace: the agent's notes sit with the rest of its things.
    fn memory_dir(&self, chat: &str) -> PathBuf {
        self.workspace_dir(chat).join(crate::workspace::MEMORY_DIR)
    }

    fn threads_dir(&self, chat: &str) -> PathBuf {
        self.chat_dir(chat).join("threads")
    }

    pub fn thread_dir_path(&self, chat: &str, thread: &str) -> PathBuf {
        self.threads_dir(chat).join(thread)
    }

    pub fn thread_file(&self, chat: &str, thread: &str) -> PathBuf {
        self.thread_dir_path(chat, thread).join("thread.md")
    }

    fn thread_state_file(&self, chat: &str, thread: &str) -> PathBuf {
        self.thread_dir_path(chat, thread).join("state.md")
    }

    fn thread_digest_file(&self, chat: &str, thread: &str) -> PathBuf {
        self.thread_dir_path(chat, thread).join("digest.md")
    }

    // ---- generic file helpers

    async fn read(&self, path: &Path, what: &str) -> Result<String, AppError> {
        match tokio::fs::read_to_string(path).await {
            Ok(s) => Ok(s),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(AppError::not_found(what)),
            Err(e) => Err(e.into()),
        }
    }

    async fn write_doc<S: Serialize>(
        &self,
        path: &Path,
        meta: &S,
        body: &str,
    ) -> Result<(), AppError> {
        let meta = serde_json::to_value(meta)?
            .as_object()
            .cloned()
            .ok_or_else(|| AppError::internal("metadata is not an object"))?;
        self.write_meta(path, &meta, body).await
    }

    async fn write_meta(
        &self,
        path: &Path,
        meta: &Map<String, Value>,
        body: &str,
    ) -> Result<(), AppError> {
        atomic_write(path, doc::render(meta, body).as_bytes()).await
    }

    pub async fn init(&self) -> Result<(), AppError> {
        for dir in ["prompts", "chats", "trash"] {
            tokio::fs::create_dir_all(self.root.join(dir)).await?;
        }
        if self.list_prompts().await.is_empty() {
            let now = ids::now_rfc3339();
            for (id, title, description, body) in [
                (
                    "default",
                    "General assistant",
                    "Sensible default for everyday work",
                    DEFAULT_PROMPT,
                ),
                (
                    "ops",
                    "Ops engineer",
                    "On-call SRE and infrastructure operator",
                    OPS_PROMPT,
                ),
            ] {
                let meta = PromptMeta {
                    id: id.into(),
                    title: title.into(),
                    description: description.into(),
                    updated: now.clone(),
                };
                self.write_prompt(&meta, body).await?;
            }
        }
        self.move_memory_into_workspaces().await
    }

    /// Memory used to live beside the workspace; it is a folder of it since December
    /// 2026. A chat's old folder is moved in, once.
    async fn move_memory_into_workspaces(&self) -> Result<(), AppError> {
        let Ok(mut rd) = tokio::fs::read_dir(self.chats_dir()).await else {
            return Ok(());
        };
        while let Ok(Some(entry)) = rd.next_entry().await {
            let Ok(kind) = entry.file_type().await else {
                continue;
            };
            let Ok(meta) = tokio::fs::symlink_metadata(entry.path().join("memory")).await else {
                continue;
            };
            let inside = entry
                .path()
                .join("workspace")
                .join(crate::workspace::MEMORY_DIR);
            if !kind.is_dir()
                || !meta.is_dir()
                || tokio::fs::symlink_metadata(&inside).await.is_ok()
            {
                continue;
            }
            tokio::fs::create_dir_all(entry.path().join("workspace")).await?;
            match tokio::fs::rename(entry.path().join("memory"), &inside).await {
                Ok(()) => {
                    tracing::info!(chat = %entry.path().display(), "memory moved into the workspace")
                }
                Err(e) => {
                    tracing::warn!(chat = %entry.path().display(), error = %e, "could not move memory into the workspace")
                }
            }
        }
        Ok(())
    }

    /// Move something to `<data>/trash/` instead of destroying it outright.
    pub async fn trash(&self, path: &Path) -> Result<(), AppError> {
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("item");
        let stamp = ids::now_rfc3339().replace(':', "-");
        let trash = self.root.join("trash");
        tokio::fs::create_dir_all(&trash).await?;
        tokio::fs::rename(path, trash.join(format!("{stamp}-{name}"))).await?;
        Ok(())
    }

    // ---- chats

    pub async fn list_chats(&self) -> Vec<ChatMeta> {
        let mut out = Vec::new();
        let Ok(mut rd) = tokio::fs::read_dir(self.chats_dir()).await else {
            return out;
        };
        while let Ok(Some(entry)) = rd.next_entry().await {
            let Ok(src) = tokio::fs::read_to_string(entry.path().join("chat.md")).await else {
                continue;
            };
            if let Ok(meta) = from_meta::<ChatMeta>(&src) {
                out.push(meta);
            }
        }
        out.sort_by(|a, b| b.updated.cmp(&a.updated));
        out
    }

    /// Chat metadata together with its free-form description.
    /// The chat's record with its addition to the prompt, trimmed: the file's own line
    /// breaks around it are layout, not text.
    pub async fn read_chat(&self, id: &str) -> Result<(ChatMeta, String), AppError> {
        let src = self
            .read(&self.chat_dir(id).join("chat.md"), "chat")
            .await?;
        let meta: ChatMeta = from_meta(&src)?;
        Ok((meta, doc::split(&src).body.trim().to_string()))
    }

    pub async fn read_chat_meta(&self, id: &str) -> Result<ChatMeta, AppError> {
        self.read_chat(id).await.map(|(meta, _)| meta)
    }

    pub async fn write_chat(&self, meta: &ChatMeta, description: &str) -> Result<(), AppError> {
        tokio::fs::create_dir_all(self.chat_dir(&meta.id)).await?;
        tokio::fs::create_dir_all(self.memory_dir(&meta.id)).await?;
        tokio::fs::create_dir_all(self.threads_dir(&meta.id)).await?;
        self.write_doc(&self.chat_dir(&meta.id).join("chat.md"), meta, description)
            .await
    }

    /// A chat in plan mode with every tool category there is.
    #[cfg(test)]
    pub async fn create_chat(&self, title: &str, prompt: &str) -> Result<ChatMeta, AppError> {
        self.create_chat_with(title, prompt, MODE_PLAN, Vec::new())
            .await
    }

    /// `categories` is stored as given, so that categories added later are not granted
    /// to chats that were created before them. Pass the full list for a new chat.
    pub async fn create_chat_with(
        &self,
        title: &str,
        prompt: &str,
        mode: &str,
        categories: Vec<String>,
    ) -> Result<ChatMeta, AppError> {
        let now = ids::now_rfc3339();
        let meta = ChatMeta {
            id: ids::ulid(),
            title: title.trim().to_string(),
            prompt: prompt.to_string(),
            mode: mode.to_string(),
            categories,
            created: now.clone(),
            updated: now,
        };
        self.write_chat(&meta, "").await?;
        Ok(meta)
    }

    // ---- threads

    /// Every thread's stored state and how many messages it still holds undelivered.
    /// Recovery needs the queue, not just the status: a message is accepted and persisted
    /// while the thread is still idle, so a process that dies before the turn starts leaves
    /// real work behind in a thread whose status says nothing is happening.
    pub async fn thread_states(&self, chat: &str) -> Vec<(ThreadMeta, usize)> {
        let mut out = Vec::new();
        let Ok(mut rd) = tokio::fs::read_dir(self.threads_dir(chat)).await else {
            return out;
        };
        while let Ok(Some(entry)) = rd.next_entry().await {
            if !entry.file_type().await.map(|t| t.is_dir()).unwrap_or(false) {
                continue;
            }
            let Ok(src) = tokio::fs::read_to_string(entry.path().join("state.md")).await else {
                continue;
            };
            match from_meta::<StateDoc>(&src) {
                Ok(state) => out.push((state.meta, state.queue.len())),
                Err(e) => {
                    tracing::warn!(path = ?entry.path(), error = %e.message, "unreadable thread state")
                }
            }
        }
        out
    }

    pub async fn list_threads(&self, chat: &str) -> Vec<ThreadMeta> {
        let mut out: Vec<ThreadMeta> = self
            .thread_states(chat)
            .await
            .into_iter()
            .map(|(meta, _)| meta)
            .collect();
        out.sort_by(|a, b| b.updated.cmp(&a.updated));
        out
    }

    pub async fn read_thread_state(
        &self,
        chat: &str,
        thread: &str,
    ) -> Result<(ThreadMeta, Vec<Queued>), AppError> {
        let src = self
            .read(&self.thread_state_file(chat, thread), "thread")
            .await?;
        let state: StateDoc = from_meta(&src)?;
        Ok((state.meta, state.queue))
    }

    pub async fn write_thread_state(
        &self,
        meta: &ThreadMeta,
        queue: &[Queued],
    ) -> Result<(), AppError> {
        let mut value = serde_json::to_value(meta)?;
        value
            .as_object_mut()
            .ok_or_else(|| AppError::internal("thread metadata is not an object"))?
            .insert("queue".into(), json!(queue));
        self.write_doc(&self.thread_state_file(&meta.chat, &meta.id), &value, "")
            .await
    }

    pub async fn create_thread(&self, meta: &ThreadMeta, nonce: &str) -> Result<(), AppError> {
        tokio::fs::create_dir_all(self.thread_dir_path(&meta.chat, &meta.id)).await?;
        let header =
            json!({ "id": meta.id, "chat": meta.chat, "nonce": nonce, "created": meta.created });
        self.write_doc(&self.thread_file(&meta.chat, &meta.id), &header, "")
            .await?;
        self.write_thread_state(meta, &[]).await
    }

    /// The transcript's nonce and its blocks.
    pub async fn read_transcript(
        &self,
        chat: &str,
        thread: &str,
    ) -> Result<(String, Vec<Block>), AppError> {
        let src = self.read(&self.thread_file(chat, thread), "thread").await?;
        let doc = doc::split(&src);
        let nonce = doc
            .meta
            .get("nonce")
            .and_then(Value::as_str)
            .ok_or_else(|| AppError::internal("transcript header has no nonce"))?
            .to_string();
        let blocks = transcript::parse(&nonce, &doc.body);
        Ok((nonce, blocks))
    }

    pub async fn read_digest(&self, chat: &str, thread: &str) -> Option<String> {
        tokio::fs::read_to_string(self.thread_digest_file(chat, thread))
            .await
            .ok()
            .map(|src| doc::split(&src).body)
    }

    pub async fn write_digest(&self, chat: &str, thread: &str, text: &str) -> Result<(), AppError> {
        let meta = json!({ "thread": thread, "updated": ids::now_rfc3339() });
        self.write_doc(&self.thread_digest_file(chat, thread), &meta, text)
            .await
    }

    // ---- memory

    pub async fn list_memory(&self, chat: &str) -> Result<Vec<MemFile>, AppError> {
        let root = self.memory_dir(chat);
        let mut stack = vec![root.clone()];
        let mut out = Vec::new();
        while let Some(dir) = stack.pop() {
            let Ok(mut rd) = tokio::fs::read_dir(&dir).await else {
                continue;
            };
            while let Some(entry) = rd.next_entry().await? {
                let path = entry.path();
                let file_type = entry.file_type().await?;
                if file_type.is_dir() {
                    stack.push(path);
                } else if file_type.is_file() {
                    let rel = path
                        .strip_prefix(&root)
                        .unwrap_or(&path)
                        .to_string_lossy()
                        .replace('\\', "/");
                    if rel
                        .rsplit('/')
                        .next()
                        .is_some_and(|name| name.starts_with('.'))
                    {
                        continue;
                    }
                    let meta = entry.metadata().await?;
                    out.push(MemFile {
                        path: rel,
                        size: meta.len(),
                        updated: meta
                            .modified()
                            .map(ids::system_time_rfc3339)
                            .unwrap_or_default(),
                        title: file_title(&path).await,
                    });
                }
            }
        }
        out.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(out)
    }

    pub async fn read_memory(&self, chat: &str, rel: &str) -> Result<String, AppError> {
        let (path, _) = self.resolve(chat, rel, false).await?;
        self.read(&path, "memory file").await
    }

    pub async fn write_memory(&self, chat: &str, rel: &str, content: &str) -> Result<(), AppError> {
        if content.len() > MAX_MEMORY_FILE {
            return Err(AppError::bad_request("memory file exceeds 1 MiB"));
        }
        let (path, _) = self.resolve(chat, rel, true).await?;
        atomic_write(&path, content.as_bytes()).await
    }

    pub async fn delete_memory(&self, chat: &str, rel: &str) -> Result<(), AppError> {
        let (path, _) = self.resolve(chat, rel, false).await?;
        match tokio::fs::remove_file(&path).await {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                Err(AppError::not_found("memory file"))
            }
            other => other.map_err(Into::into),
        }
    }

    /// Join a user-supplied relative path onto the chat's memory folder, refusing anything
    /// that would leave it (`..`, absolute paths, links) — one component at a time, so a
    /// link planted in the agent-writable workspace leads nowhere.
    async fn resolve(
        &self,
        chat: &str,
        rel: &str,
        create: bool,
    ) -> Result<(PathBuf, String), AppError> {
        tokio::fs::create_dir_all(self.memory_dir(chat)).await?;
        // Memory is a folder of the workspace now, and the search hands out workspace
        // paths: `memory/notes/a.md` names the same note as `notes/a.md`.
        let rel = rel
            .strip_prefix(crate::workspace::MEMORY_DIR)
            .and_then(|r| r.strip_prefix('/'))
            .unwrap_or(rel);
        let (full, rel) = crate::workspace::confine(&self.memory_dir(chat), rel, create)
            .await
            .map_err(AppError::bad_request)?;
        Ok((full, rel))
    }

    // ---- prompts

    pub fn valid_prompt_id(id: &str) -> bool {
        !id.is_empty()
            && id.len() <= 64
            && id.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
            && id
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
    }

    pub async fn list_prompts(&self) -> Vec<PromptMeta> {
        let mut out = Vec::new();
        let Ok(mut rd) = tokio::fs::read_dir(self.prompts_dir()).await else {
            return out;
        };
        while let Ok(Some(entry)) = rd.next_entry().await {
            if entry.path().extension().is_none_or(|e| e != "md") {
                continue;
            }
            let Ok(src) = tokio::fs::read_to_string(entry.path()).await else {
                continue;
            };
            if let Ok(meta) = from_meta::<PromptMeta>(&src) {
                out.push(meta);
            }
        }
        out.sort_by(|a, b| a.id.cmp(&b.id));
        out
    }

    pub async fn read_prompt(&self, id: &str) -> Result<Prompt, AppError> {
        let src = self
            .read(&self.prompts_dir().join(format!("{id}.md")), "prompt")
            .await?;
        Ok(Prompt {
            meta: from_meta(&src)?,
            body: doc::split(&src).body,
        })
    }

    pub async fn write_prompt(&self, meta: &PromptMeta, body: &str) -> Result<(), AppError> {
        if !Self::valid_prompt_id(&meta.id) {
            return Err(AppError::bad_request(
                "prompt id: 1–64 chars of a-z, 0-9, '-', '_', starting with a letter or digit",
            ));
        }
        tokio::fs::create_dir_all(self.prompts_dir()).await?;
        self.write_doc(
            &self.prompts_dir().join(format!("{}.md", meta.id)),
            meta,
            body,
        )
        .await
    }

    pub async fn delete_prompt(&self, id: &str) -> Result<(), AppError> {
        let path = self.prompts_dir().join(format!("{id}.md"));
        match tokio::fs::remove_file(&path).await {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                Err(AppError::not_found("prompt"))
            }
            other => other.map_err(Into::into),
        }
    }

    // ---- settings

    /// Open the sealed keys in a settings block. A file written before keys were sealed holds
    /// them in the clear and still loads as it is; the next save seals them.
    fn unseal(&self, settings: &mut Settings) -> Result<(), AppError> {
        use crate::secrets::Key;
        let sealed = settings.llm_key.get().is_some_and(Key::is_sealed)
            || settings
                .providers
                .iter()
                .any(|p| p.key.get().is_some_and(Key::is_sealed));
        if !sealed {
            return Ok(());
        }
        let cipher = self.cipher()?.ok_or_else(|| {
            AppError::internal(
                "settings.md holds sealed keys, but this data directory names no age identity to open them",
            )
        })?;
        if let Some(value) = settings
            .llm_key
            .get()
            .filter(|v| Key::is_sealed(v))
            .map(str::to_string)
        {
            settings.llm_key =
                crate::config::Secret(Some(cipher.open(&value).map_err(AppError::internal)?));
        }
        for preset in &mut settings.providers {
            if let Some(value) = preset
                .key
                .get()
                .filter(|v| Key::is_sealed(v))
                .map(str::to_string)
            {
                preset.key =
                    crate::config::Secret(Some(cipher.open(&value).map_err(AppError::internal)?));
            }
        }
        Ok(())
    }

    pub async fn load_settings(&self, default: Settings) -> Result<Settings, AppError> {
        match tokio::fs::read_to_string(self.settings_path()).await {
            Ok(src) => {
                let mut settings: Settings = from_meta(&src)?;
                self.unseal(&mut settings)?;
                settings.normalize();
                Ok(settings)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                self.save_settings(&default).await?;
                Ok(default)
            }
            Err(e) => Err(e.into()),
        }
    }

    pub async fn save_settings(&self, settings: &Settings) -> Result<(), AppError> {
        // Keep whatever free-form notes live below the frontmatter.
        let body = tokio::fs::read_to_string(self.settings_path())
            .await
            .map(|src| doc::split(&src).body)
            .unwrap_or_else(|_| SETTINGS_NOTE.to_string());
        let mut meta = serde_json::to_value(settings)?
            .as_object()
            .cloned()
            .ok_or_else(|| AppError::internal("metadata is not an object"))?;
        // `Settings` serializes without its key wherever it goes; the file is where it lives,
        // sealed to the service's age identity so that this file on its own is not a credential.
        let cipher = self.cipher()?;
        if let Some(key) = settings.llm_key.get() {
            let mut with_key = Map::new();
            for (name, value) in &meta {
                with_key.insert(name.clone(), value.clone());
                if name == "llm_url" {
                    with_key.insert("llm_key".into(), json!(Self::seal_key(&cipher, key)?));
                }
            }
            meta = with_key;
        }
        // A named provider's key is dropped by serialization just like the main one, so
        // without this it would live only in memory: the first restart would leave every
        // preset pointing at an endpoint it can no longer authenticate to, with nothing on
        // screen saying the key had gone. The file is 0600 and already holds `llm_key`.
        if let Some(Value::Array(rows)) = meta.get_mut("providers") {
            for (row, preset) in rows.iter_mut().zip(&settings.providers) {
                if let (Some(obj), Some(key)) = (row.as_object_mut(), preset.key.get()) {
                    obj.insert("key".into(), json!(Self::seal_key(&cipher, key)?));
                }
            }
        }
        let path = self.settings_path();
        self.write_meta(&path, &meta, &body).await?;
        // The file may hold a key: nobody else on the machine needs to read it.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            tokio::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).await?;
        }
        Ok(())
    }
}

async fn file_title(path: &Path) -> String {
    let mut buf = String::new();
    if let Ok(file) = tokio::fs::File::open(path).await {
        let _ = file.take(2048).read_to_string(&mut buf).await;
    }
    let line = buf
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or_default()
        .trim_start_matches('#')
        .trim();
    line.chars().take(100).collect()
}

pub(crate) async fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), AppError> {
    let tmp = path.with_extension("tmp");
    tokio::fs::write(&tmp, bytes).await?;
    tokio::fs::rename(&tmp, path).await?;
    Ok(())
}

pub(crate) fn from_meta<T: DeserializeOwned>(src: &str) -> Result<T, AppError> {
    serde_json::from_value(Value::Object(doc::split(src).meta))
        .map_err(|e| AppError::internal(format!("corrupt metadata: {e}")))
}

/// Accept only plain relative paths made of normal components.
pub fn sanitize_rel(input: &str) -> Result<PathBuf, AppError> {
    let input = input.replace('\\', "/");
    if input.starts_with('/') {
        return Err(AppError::bad_request(
            "path must be relative to the chat's folder",
        ));
    }
    let mut out = PathBuf::new();
    for raw in input.split('/') {
        if raw.is_empty() || raw == "." {
            continue;
        }
        // Dot-names are files like any other here: `.dockerignore`, `.gitignore`, `.env`.
        if raw == ".." || raw.contains(':') || raw.chars().any(char::is_control) {
            return Err(AppError::bad_request(format!(
                "invalid path segment {raw:?}"
            )));
        }
        out.push(raw);
    }
    if out.components().any(|c| !matches!(c, Component::Normal(_))) {
        return Err(AppError::bad_request("invalid path"));
    }
    if out.as_os_str().is_empty() {
        return Err(AppError::bad_request("path is empty"));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{ProviderPreset, Secret};

    async fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().to_path_buf());
        store.init().await.unwrap();
        (dir, store)
    }

    #[tokio::test]
    async fn seeds_prompts_and_keeps_them_sorted() {
        let (_dir, store) = store().await;
        let ids: Vec<String> = store
            .list_prompts()
            .await
            .into_iter()
            .map(|p| p.id)
            .collect();
        assert_eq!(ids, vec!["default", "ops"]);
        let ops = store.read_prompt("ops").await.unwrap();
        assert!(ops.body.contains("operations engineer"));
        // A second init must not duplicate or overwrite anything.
        store.init().await.unwrap();
        assert_eq!(store.list_prompts().await.len(), 2);
    }

    #[test]
    fn a_queued_record_naming_a_removed_delivery_mode_still_loads() {
        // State files on disk predate the two-verb delivery. A record that fails to
        // read is not a cosmetic problem: load_thread propagates the error, and the
        // whole thread stops opening.
        for old in ["step", "turn", "queue"] {
            let q: Queued = serde_json::from_str(&format!(
                r#"{{"id":"q1","ts":"2026-11-30T10:00:00.000Z","text":"x","when":"{old}"}}"#
            ))
            .unwrap_or_else(|e| panic!("{old}: {e}"));
            assert_eq!(q.when, Delivery::Queue, "{old} must still load");
        }
    }

    #[tokio::test]
    async fn thread_state_round_trips_with_queue() {
        let (_dir, store) = store().await;
        let chat = store.create_chat("Incidents", "ops").await.unwrap();
        let now = ids::now_rfc3339();
        let meta = ThreadMeta {
            id: ids::ulid(),
            chat: chat.id.clone(),
            title: "Disk full".into(),
            status: RUNNING.into(),
            created: now.clone(),
            updated: now,
            digest_upto: 0,
            last_error: None,
            provider: None,
        };
        store.create_thread(&meta, "NONCE12345").await.unwrap();

        let queue = vec![Queued {
            when: Delivery::Queue,
            id: "q1".into(),
            ts: ids::now_rfc3339(),
            text: "also check mem".into(),
            job: None,
            attachments: Vec::new(),
        }];
        store.write_thread_state(&meta, &queue).await.unwrap();

        let (back, back_queue) = store.read_thread_state(&chat.id, &meta.id).await.unwrap();
        assert_eq!(back.title, "Disk full");
        assert_eq!(back.status, RUNNING);
        assert_eq!(back_queue.len(), 1);
        assert_eq!(back_queue[0].text, "also check mem");

        let (nonce, blocks) = store.read_transcript(&chat.id, &meta.id).await.unwrap();
        assert_eq!(nonce, "NONCE12345");
        assert!(blocks.is_empty());
        let listed = store.list_threads(&chat.id).await;
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, meta.id);
    }

    #[tokio::test]
    async fn memory_paths_cannot_escape_the_folder() {
        let (_dir, store) = store().await;
        let chat = store.create_chat("c", "default").await.unwrap();
        store
            .write_memory(&chat.id, "notes/disk.md", "# Disk\nfull")
            .await
            .unwrap();
        assert_eq!(
            store.read_memory(&chat.id, "notes/disk.md").await.unwrap(),
            "# Disk\nfull"
        );

        let files = store.list_memory(&chat.id).await.unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, "notes/disk.md");
        assert_eq!(files[0].title, "Disk");

        for bad in ["../keys", "/etc/passwd", "a/../../b", ".hidden", "C:/x", ""] {
            assert!(
                store.read_memory(&chat.id, bad).await.is_err(),
                "{bad:?} must be rejected"
            );
        }
        store
            .delete_memory(&chat.id, "notes/disk.md")
            .await
            .unwrap();
        assert!(store.read_memory(&chat.id, "notes/disk.md").await.is_err());
    }

    #[tokio::test]
    async fn a_memory_path_may_come_as_the_search_hands_it_out() {
        let (_dir, store) = store().await;
        let chat = store.create_chat("c", "default").await.unwrap();
        store
            .write_memory(&chat.id, "notes/a.md", "one")
            .await
            .unwrap();
        assert_eq!(
            store
                .read_memory(&chat.id, "memory/notes/a.md")
                .await
                .unwrap(),
            "one"
        );
        assert_eq!(
            store.read_memory(&chat.id, "notes/a.md").await.unwrap(),
            "one"
        );
        assert!(
            store
                .read_memory(&chat.id, "memory/../chat.md")
                .await
                .is_err(),
            "the prefix is stripped, the rest is still confined"
        );
    }

    #[test]
    fn a_relative_root_becomes_absolute() {
        // The engine will not mount a relative folder, and `--data-dir data` is the norm.
        let store = Store::new(PathBuf::from("data"));
        assert!(store.root.is_absolute(), "{}", store.root.display());
        assert!(store.workspace_dir("c").is_absolute());
        let same = Store::new(PathBuf::from("/srv/chat/data"));
        assert_eq!(same.root, PathBuf::from("/srv/chat/data"));
    }

    #[tokio::test]
    async fn settings_persist_and_normalize() {
        let (_dir, store) = store().await;
        let settings = Settings {
            context: 8_192,
            max_tokens: 99_999, // above the window
            ..Settings::default()
        };
        store.save_settings(&settings).await.unwrap();
        let back = store.load_settings(Settings::default()).await.unwrap();
        assert_eq!(back.context, 8_192);
        assert!(back.max_tokens < back.context);
    }

    /// A restart must not quietly disarm a named provider. Preset keys are skipped by
    /// serialization, so they used to live only in memory: after a restart the preset still
    /// pointed at its endpoint but could no longer authenticate to it, and nothing on screen
    /// said the key had gone.
    #[tokio::test]
    async fn a_named_providers_key_survives_a_restart() {
        let (_dir, store) = store().await;
        let settings = Settings {
            llm_url: "http://192.168.0.10:8080/v1".into(),
            model: "qwen".into(),
            providers: vec![ProviderPreset {
                name: "local".into(),
                url: "http://192.168.0.10:8080/v1".into(),
                key: Secret(Some("sk-local-3348".into())),
                model: "qwen".into(),
                vision: true,
                context: Some(262_144),
                max_tokens: Some(32_768),
            }],
            ..Settings::default()
        };
        store.save_settings(&settings).await.unwrap();

        let back = store.load_settings(Settings::default()).await.unwrap();
        assert_eq!(back.providers[0].context, Some(262_144));
        assert_eq!(
            back.providers[0].key.get(),
            Some("sk-local-3348"),
            "the preset must still be able to reach its own server"
        );
        // In the file, which is 0600 — and still not in any serialization of the struct.
        assert!(
            !serde_json::to_string(&back).unwrap().contains("3348"),
            "the key must not leak into the API"
        );
    }

    /// Whoever can read the data directory can read `settings.md`: a backup, a copied disk,
    /// a notebook handed to support. The keys in it are sealed to the service's age identity,
    /// so that file on its own is not a credential.
    #[tokio::test]
    async fn settings_keys_are_sealed_and_still_open() {
        let dir = tempfile::tempdir().unwrap();
        let store =
            Store::new(dir.path().to_path_buf()).with_secrets_path(dir.path().join("secrets.key"));
        store.init().await.unwrap();
        let mut settings = Settings {
            llm_key: Secret(Some("sk-service-secret".into())),
            ..Default::default()
        };
        settings.providers.push(ProviderPreset {
            name: "one".into(),
            url: "https://one.example/v1".into(),
            key: Secret(Some("sk-preset-secret".into())),
            model: "m".into(),
            vision: false,
            context: None,
            max_tokens: None,
        });
        store.save_settings(&settings).await.unwrap();

        let raw = std::fs::read_to_string(store.settings_path()).unwrap();
        assert!(
            !raw.contains("sk-service-secret"),
            "the main key is in the clear"
        );
        assert!(
            !raw.contains("sk-preset-secret"),
            "a preset key is in the clear"
        );
        assert!(
            raw.contains("BEGIN AGE ENCRYPTED FILE"),
            "the keys were not sealed"
        );

        let reopened = store.load_settings(Settings::default()).await.unwrap();
        assert_eq!(reopened.llm_key.get(), Some("sk-service-secret"));
        assert_eq!(reopened.providers[0].key.get(), Some("sk-preset-secret"));
    }

    /// An install written before keys were sealed holds them in the clear. It has to open — a
    /// service that cannot read its own settings does not start at all — and the next save
    /// seals it, so the upgrade fixes the file instead of leaving the operator to notice.
    #[tokio::test]
    async fn a_settings_file_written_in_the_clear_still_opens_and_gets_sealed() {
        let dir = tempfile::tempdir().unwrap();
        // Written by a build with no identity to seal to.
        let plain = Store::new(dir.path().to_path_buf());
        plain.init().await.unwrap();
        let settings = Settings {
            llm_key: Secret(Some("sk-old-plain".into())),
            ..Default::default()
        };
        plain.save_settings(&settings).await.unwrap();
        assert!(
            std::fs::read_to_string(plain.settings_path())
                .unwrap()
                .contains("sk-old-plain")
        );

        // The same directory, now with the identity configured.
        let sealed =
            Store::new(dir.path().to_path_buf()).with_secrets_path(dir.path().join("secrets.key"));
        let loaded = sealed.load_settings(Settings::default()).await.unwrap();
        assert_eq!(
            loaded.llm_key.get(),
            Some("sk-old-plain"),
            "an old file must still open"
        );

        sealed.save_settings(&loaded).await.unwrap();
        let raw = std::fs::read_to_string(sealed.settings_path()).unwrap();
        assert!(
            !raw.contains("sk-old-plain"),
            "the rewrite left it in the clear"
        );
        assert!(raw.contains("BEGIN AGE ENCRYPTED FILE"));
    }

    #[tokio::test]
    async fn settings_keep_their_key_in_the_file_and_nowhere_else() {
        let (dir, store) = store().await;
        let settings = Settings {
            temperature: 0.6,
            llm_key: Secret(Some("sk-router-4f2b50".into())),
            ..Settings::default()
        };
        store.save_settings(&settings).await.unwrap();

        let file = tokio::fs::read_to_string(store.settings_path())
            .await
            .unwrap();
        assert!(
            file.contains("\nllm_key: sk-router-4f2b50\n"),
            "the key is in the file:\n{file}"
        );
        assert!(
            file.contains("\ntemperature: 0.6\n"),
            "no f32 tail in the file:\n{file}"
        );
        assert!(
            !file.contains("llm_key_hint"),
            "the hint is for the API only:\n{file}"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = tokio::fs::metadata(store.settings_path())
                .await
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600, "owner-only");
        }

        // Every serialization of the settings leaves the key out.
        let json = serde_json::to_string(&settings).unwrap();
        assert!(!json.contains("4f2b50"), "not in JSON: {json}");
        assert!(
            !format!("{settings:?}").contains("4f2b50"),
            "not in debug output"
        );
        assert_eq!(settings.llm_key.hint().as_deref(), Some("…2b50"));

        let back = store.load_settings(Settings::default()).await.unwrap();
        assert_eq!(back.llm_key.get(), Some("sk-router-4f2b50"));

        // Without a key the line is gone; a file written by hand is read just the same.
        let mut none = back.clone();
        none.llm_key = Secret::default();
        store.save_settings(&none).await.unwrap();
        let file = tokio::fs::read_to_string(store.settings_path())
            .await
            .unwrap();
        assert!(!file.contains("llm_key"), "{file}");
        assert_eq!(
            store
                .load_settings(Settings::default())
                .await
                .unwrap()
                .llm_key
                .get(),
            None
        );
        let path = dir.path().join("settings.md");
        let hand = file.replace(
            "model: mock:chat\n",
            "model: mock:chat\nllm_key: typed-by-hand\n",
        );
        tokio::fs::write(&path, hand).await.unwrap();
        assert_eq!(
            store
                .load_settings(Settings::default())
                .await
                .unwrap()
                .llm_key
                .get(),
            Some("typed-by-hand")
        );
    }

    #[tokio::test]
    async fn trash_keeps_the_files() {
        let (dir, store) = store().await;
        let chat = store.create_chat("gone soon", "default").await.unwrap();
        let path = store.chat_dir(&chat.id);
        store.trash(&path).await.unwrap();
        assert!(!path.exists());
        let trashed = std::fs::read_dir(dir.path().join("trash")).unwrap().count();
        assert_eq!(trashed, 1);
    }

    #[tokio::test]
    async fn a_chat_round_trips_with_its_policy_and_its_description() {
        let (_dir, store) = store().await;
        let chat = store
            .create_chat_with("OPS", "ops", MODE_ACT, vec!["memory".into(), "web".into()])
            .await
            .unwrap();
        let read = store.read_chat_meta(&chat.id).await.unwrap();
        assert_eq!(
            (
                read.title.as_str(),
                read.mode.as_str(),
                read.prompt.as_str()
            ),
            ("OPS", MODE_ACT, "ops")
        );
        assert_eq!(read.categories, vec!["memory", "web"]);

        let mut changed = read.clone();
        changed.title = "Renamed".into();
        store.write_chat(&changed, "house rules").await.unwrap();
        let (meta, description) = store.read_chat(&chat.id).await.unwrap();
        assert_eq!(meta.title, "Renamed");
        assert_eq!(description, "house rules");
        assert!(store.list_chats().await.iter().any(|c| c.id == chat.id));
        assert!(
            store
                .read_chat_meta("01M8RVHNQA1QYYNERHG1329049")
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn threads_are_created_listed_and_their_digest_kept() {
        let (_dir, store) = store().await;
        let chat = store.create_chat("c", "default").await.unwrap();
        let meta = ThreadMeta {
            id: crate::ids::ulid(),
            chat: chat.id.clone(),
            title: "Ops".into(),
            status: IDLE.into(),
            created: crate::ids::now_rfc3339(),
            updated: crate::ids::now_rfc3339(),
            digest_upto: 0,
            last_error: None,
            provider: None,
        };
        store.create_thread(&meta, "nonce").await.unwrap();
        let listed = store.list_threads(&chat.id).await;
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].title, "Ops");
        assert_eq!(listed[0].chat, chat.id);
        assert!(
            store
                .list_threads("01M8RVHNQA1QYYNERHG1329049")
                .await
                .is_empty()
        );

        assert_eq!(store.read_digest(&chat.id, &meta.id).await, None);
        store
            .write_digest(
                &chat.id,
                &meta.id,
                "# So far
Nothing yet.",
            )
            .await
            .unwrap();
        assert_eq!(
            store.read_digest(&chat.id, &meta.id).await.as_deref(),
            Some(
                "# So far
Nothing yet.\n"
            )
        );
        store
            .write_digest(
                &chat.id,
                &meta.id,
                "# So far
Everything.",
            )
            .await
            .unwrap();
        assert!(
            store
                .read_digest(&chat.id, &meta.id)
                .await
                .unwrap()
                .contains("Everything.")
        );
    }

    #[tokio::test]
    async fn a_prompt_can_be_written_read_changed_and_deleted() {
        let (_dir, store) = store().await;
        for (id, ok) in [
            ("default", true),
            ("ops-2", true),
            ("a_b", true),
            ("", false),
            ("Upper", false),
            ("-lead", false),
            ("with space", false),
            ("точка", false),
        ] {
            assert_eq!(Store::valid_prompt_id(id), ok, "{id}");
        }
        assert!(!Store::valid_prompt_id(&"a".repeat(65)));

        let meta = PromptMeta {
            id: "runbook".into(),
            title: "Runbook".into(),
            description: "for incidents".into(),
            updated: crate::ids::now_rfc3339(),
        };
        store.write_prompt(&meta, "You are on call.").await.unwrap();
        let read = store.read_prompt("runbook").await.unwrap();
        // The file keeps a final newline.
        assert_eq!(read.body, "You are on call.\n");
        assert_eq!(read.meta.title, "Runbook");
        store
            .write_prompt(&meta, "You are still on call.")
            .await
            .unwrap();
        assert_eq!(
            store.read_prompt("runbook").await.unwrap().body,
            "You are still on call.\n"
        );
        assert!(store.list_prompts().await.iter().any(|p| p.id == "runbook"));
        store.delete_prompt("runbook").await.unwrap();
        assert!(store.read_prompt("runbook").await.is_err());
        assert!(store.delete_prompt("runbook").await.is_err());
    }

    #[tokio::test]
    async fn memory_files_are_written_read_listed_and_deleted() {
        let (_dir, store) = store().await;
        let chat = store.create_chat("c", "default").await.unwrap();
        store
            .write_memory(
                &chat.id,
                "notes/edge.md",
                "# Edge
port 7878
",
            )
            .await
            .unwrap();
        store
            .write_memory(
                &chat.id,
                "db.md",
                "# Databases
5432
",
            )
            .await
            .unwrap();
        let files = store.list_memory(&chat.id).await.unwrap();
        assert_eq!(files.len(), 2);
        let edge = files.iter().find(|f| f.path == "notes/edge.md").unwrap();
        assert_eq!(edge.title, "Edge");
        assert_eq!(
            store.read_memory(&chat.id, "notes/edge.md").await.unwrap(),
            "# Edge
port 7878
"
        );
        store.delete_memory(&chat.id, "db.md").await.unwrap();
        assert_eq!(store.list_memory(&chat.id).await.unwrap().len(), 1);
        assert!(store.delete_memory(&chat.id, "db.md").await.is_err());
    }
}
