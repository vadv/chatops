//! Turn engine. A turn is a detached tokio task: HTTP clients only subscribe to its
//! events and may come and go while the work continues. The transcript file is the
//! source of truth; in-memory state and the event stream are projections of it.
//!
//! A user message is *queued* first and enters the transcript the moment the model is
//! about to see it — right away when the thread is idle, or at the next step boundary
//! while a turn is running. That keeps the transcript a clean conversation that can be
//! replayed into a model context as is.

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, RwLock},
    time::{Duration, Instant},
};

use futures::{StreamExt, future::join_all};
use serde::Serialize;
use serde_json::{Value, json};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use tokio::sync::{Mutex as AsyncMutex, Notify, RwLock as AsyncRwLock, broadcast};
use tokio_util::sync::CancellationToken;

use crate::{
    auth::Keys,
    config::Config,
    context,
    cron::{self, Schedule},
    error::AppError,
    ids,
    jobs::{self, Job, JobPatch, Jobs},
    llm::{
        self, ChatModel, CompletionRequest, HttpProvider, LlmError, MockProvider, Msg, StreamItem,
        ToolCall, Usage,
    },
    providers::{Provider, ProviderConfig, ProviderStore, Resolved},
    sandbox::{self, Extras, Inject, InjectArgs, Injected},
    store::{CLOSED, IDLE, JobRef, MemFile, Queued, RUNNING, Store, ThreadMeta},
    tools::{self, Registry, ToolCtx},
    transcript::{self, Block, Call, Kind, Part, PartKind, Writer},
};

mod events;
#[cfg(test)]
pub(crate) mod testkit;

pub use events::{Bus, Event};
mod scheduler;
mod secrets;
mod stream;
mod thread;
mod threads;
mod turn;

pub use thread::ThreadHandle;
pub(super) use thread::{Inner, StopReason, emit, emit_status};
pub use turn::{context_report, human_len};

/// Events buffered per subscriber before it is told to resync.
const EVENT_CAPACITY: usize = 16_384;
const MAX_MESSAGE: usize = 256 * 1024;
/// Transcript text handed to the model in one digest update.
const COMPACT_SLICE: usize = 24_000;
const MAX_COMPACT_ROUNDS: usize = 4;

const FALLBACK_PROMPT: &str = "You are a helpful assistant.";

/// Appended to the chat's own system prompt. Explains the parts of the context the
/// service assembles, and how to reach the rest through tools.
/// Nothing in here may vary from call to call: this block is the head of the cached prefix
/// of every request, so one changing byte makes the server re-read the whole prompt. The
/// wall clock belongs at the end of the request instead, where it costs a few tokens.
const RUNTIME: &str = "\
## Runtime

Chat `{chat_id}` — {chat_title}. Thread `{thread_id}` — {thread_title}.

{mode}

This thread can grow without limit. Its full transcript is kept on disk, but only part \
of it is in your context:

- **Thread digest** (below): a running summary of the older part of this conversation. \
Treat it as your memory of what already happened — facts, decisions, open questions.
- Recent turns follow the digest verbatim.
- Anything else can be retrieved with `thread_search` / `thread_read`. Look there before \
asking the user to repeat themselves.

**Chat memory** is a folder of markdown files shared by every thread of this chat, \
including future ones. Its index is below. Keep it lean and factual:

- `memory_write` anything that must outlive this thread: environment facts, decisions, \
gotchas, where things live (never secrets themselves), runbooks.
- `memory_read` pulls a note's details on demand instead of loading everything.
- To find something, search rather than list: `workspace_search` ranks every text file of the \
workspace (notes, logs, configs) by meaning — give it formulations, in the language of the \
notes and in yours; `workspace_grep` is for exact strings.
- Prefer editing an existing note over creating a near-duplicate.
";

const COMPACT_PROMPT: &str = "\
You maintain the running digest of a very long conversation. You get the current digest \
followed by a chunk of older transcript. Write the NEW digest that replaces the old one: \
carry forward everything still relevant from the old digest and fold in the new chunk.

Rules:
- Plain markdown, at most ~600 words, no preamble.
- Keep: established facts, decisions and why they were made, user preferences and \
constraints, errors hit and how they were resolved, exact identifiers (hosts, paths, \
versions, commands), open questions and TODOs.
- Drop: chatter, superseded details, anything the user can trivially re-ask.
- Write in the user's language.
";

/// What `POST /messages` returns.
#[derive(Serialize)]
pub struct Posted {
    /// The message waits for the running turn to reach its next step.
    pub queued: bool,
    pub id: String,
}

pub struct App {
    pub cfg: Config,
    pub store: Store,
    pub keys: Keys,
    /// This data directory's id, stamped on every docker object, which is what
    /// tells a sweep what it is allowed to remove.
    install: String,
    /// The model providers, as they were last read from or written to `providers.age`.
    pub(super) providers: AsyncRwLock<ProviderConfig>,
    /// Reads and writes `providers.age`; one writer at a time, in there.
    pub(super) provider_store: ProviderStore,
    pub tools: Registry,
    pub bus: Bus,
    /// Live thread handles; a thread is loaded on first use and stays resident.
    pub(super) threads: Mutex<HashMap<String, Arc<ThreadHandle>>>,
    /// thread id → chat id for every thread on disk.
    pub(super) chat_of: RwLock<HashMap<String, String>>,
    /// Serializes loads so a thread never gets two handles (and two writers).
    pub(super) loading: AsyncMutex<()>,
    /// One HTTP client for the process. There is no per-provider TLS, proxy or timeout to
    /// configure, and a cache keyed by URL hands two threads on two providers a brand new
    /// client on every single call.
    pub(super) client: reqwest::Client,
    /// Scheduled injections, in memory; each is also a file under data/jobs/.
    pub(super) jobs: AsyncRwLock<Vec<Job>>,
    pub job_store: Jobs,
    /// Wakes the scheduler as soon as a job is added or changed.
    pub(super) jobs_changed: Notify,
    /// The scripts running right now, by job: one at a time each.
    pub(super) running_jobs: Mutex<HashSet<String>>,
    /// The Docker Engine, connected on first use.
    pub(super) engine: AsyncRwLock<Option<Arc<crate::docker::Engine>>>,
    /// One maker of a chat's workspace container at a time.
    pub(super) hands: Mutex<HashMap<String, Arc<AsyncMutex<()>>>>,
    /// The identity every secret is sealed with; none when its file could not be read.
    pub(super) key: Option<Arc<crate::secrets::Key>>,
    pub(super) key_error: Option<String>,
    /// Per chat: the search index over its workspace, opened on first search.
    pub(super) indexes: Mutex<HashMap<String, Arc<crate::search::ChatIndex>>>,
    /// Per chat: how often its secrets changed, and the masker built at that count.
    pub(super) secrets_count: Mutex<HashMap<String, u64>>,
    pub(super) maskers: Mutex<HashMap<String, (u64, Arc<crate::secrets::Masker>)>>,
    /// The shells the service keeps for its pages, open until closed or the chat is.
    pub shells: crate::shells::Shells,
    /// DeepSeek for the agent: search, pages, research, eyes. One client, one memory.
    pub(super) web: Arc<crate::web::Web>,
}

/// The provider that answers in tests: no server, no key, no network.
#[cfg(test)]
fn mock_provider() -> Provider {
    Provider {
        name: "mock".into(),
        base_url: String::new(),
        api_key: Default::default(),
        model: "mock:chat".into(),
        context_window: 32_768,
        max_output_tokens: 8_192,
        temperature: 0.6,
        extra_body: Default::default(),
        images: false,
        mock: true,
    }
}

impl App {
    /// The data directory's id, made the first time the folder is used and kept
    /// from then on. An id rather than a path, because a path is not a safe basis for
    /// a deletion: `--data-dir data` means a different folder per working directory,
    /// a renamed or unmounted folder reads as gone, and a label written by a service
    /// reached over `tcp://` names a path on that other machine.
    fn install_id(path: &std::path::Path) -> String {
        if let Ok(read) = std::fs::read_to_string(path) {
            let id = read.trim().to_string();
            if !id.is_empty() {
                return id;
            }
        }
        let id = crate::ids::random(12);
        if let Err(error) = std::fs::write(path, format!("{id}\n")) {
            // Nothing is lost: this run's objects simply carry an id no later run
            // will claim, so they are kept rather than guessed about.
            tracing::warn!(%error, path = %path.display(), "install id could not be written");
        }
        id
    }

    pub fn new(cfg: Config, store: Store, keys: Keys, providers: ProviderConfig) -> Arc<Self> {
        let job_store = Jobs::new(&cfg.data_dir);
        // The secrets key is read once, at startup: what it opens is what the service has.
        // In the data directory unless another file is named: the directory carries everything,
        // and moves to another machine whole.
        let key_path = cfg.secrets_path();
        let (key, key_error) = match crate::secrets::Key::load(&key_path) {
            Ok(key) => {
                tracing::info!(key = %key_path.display(), public = %key.public(), "secrets are sealed with this key");
                (Some(Arc::new(key)), None)
            }
            Err(error) => (None, Some(error)),
        };
        let provider_store = ProviderStore::new(cfg.providers_path(), cfg.secrets_path());
        let install = Self::install_id(&cfg.install_path());
        Arc::new(Self {
            cfg,
            install,
            store,
            keys,
            provider_store,
            providers: AsyncRwLock::new(providers),
            tools: tools::build(),
            bus: Bus::new(1024),
            threads: Mutex::new(HashMap::new()),
            chat_of: RwLock::new(HashMap::new()),
            loading: AsyncMutex::new(()),
            client: reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(5))
                .build()
                .expect("a client with only a connect timeout builds"),
            jobs: AsyncRwLock::new(Vec::new()),
            job_store,
            jobs_changed: Notify::new(),
            running_jobs: Mutex::new(HashSet::new()),
            engine: AsyncRwLock::new(None),
            hands: Mutex::new(HashMap::new()),
            key,
            key_error,
            indexes: Mutex::new(HashMap::new()),
            secrets_count: Mutex::new(HashMap::new()),
            maskers: Mutex::new(HashMap::new()),
            shells: crate::shells::Shells::default(),
            web: Arc::new(crate::web::Web::new()),
        })
    }

    /// The search index of a chat's workspace, beside it — a cache the files can rebuild.
    pub async fn search_index(&self, chat: &str) -> Result<Arc<crate::search::ChatIndex>, String> {
        if let Some(index) = self
            .indexes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(chat)
        {
            return Ok(index.clone());
        }
        let root = self.store.workspace_dir(chat);
        let dir = self.store.chat_dir(chat).join("index");
        let index = Arc::new(crate::search::ChatIndex::open(&dir, &root)?);
        self.indexes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(chat.to_string(), index.clone());
        Ok(index)
    }

    /// Whether secrets work in this service, and with which key.
    pub fn secrets_status(&self) -> Value {
        match &self.key {
            Some(key) => json!({ "ok": true, "public": key.public() }),
            None => {
                json!({ "ok": false, "error": self.key_error.clone().unwrap_or_else(|| "no key: the data directory's secrets.key could not be read".into()) })
            }
        }
    }

    /// The Docker Engine over its API, connected on first use. A failed connection is not
    /// kept: the next call tries again.
    pub async fn engine(&self) -> Result<Arc<crate::docker::Engine>, String> {
        if let Some(engine) = self.engine.read().await.clone() {
            return Ok(engine);
        }
        let engine = Arc::new(
            crate::docker::Engine::connect(
                &self.cfg.docker_host(),
                &self.store.root,
                &self.install,
            )
            .await?,
        );
        *self.engine.write().await = Some(engine.clone());
        Ok(engine)
    }

    /// Whether the engine answers, for the page: version and host, or why not.
    pub async fn docker_status(&self) -> Value {
        match tokio::time::timeout(Duration::from_secs(3), self.engine()).await {
            Ok(Ok(engine)) => {
                json!({ "ok": true, "version": engine.version().await.ok(), "host": engine.host() })
            }
            Ok(Err(error)) => json!({ "ok": false, "error": error }),
            Err(_) => json!({ "ok": false, "error": "the engine did not answer in time" }),
        }
    }

    /// The containers of a chat, as the engine sees them right now.
    pub async fn containers(&self, chat: &str) -> Result<Vec<crate::docker::Container>, String> {
        self.engine().await?.list(chat).await
    }

    pub(crate) async fn hands_lock(&self, chat: &str) -> Arc<AsyncMutex<()>> {
        self.hands
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(chat.to_string())
            .or_insert_with(|| Arc::new(AsyncMutex::new(())))
            .clone()
    }

    /// Watch what happens to the containers of every chat and tell the page.
    pub fn start_container_events(self: &Arc<Self>) {
        let app = self.clone();
        tokio::spawn(async move {
            loop {
                let engine = match tokio::time::timeout(Duration::from_secs(5), app.engine()).await
                {
                    Ok(Ok(engine)) => engine,
                    _ => {
                        tokio::time::sleep(Duration::from_secs(5)).await;
                        continue;
                    }
                };
                let mut events = engine.events();
                while let Some(event) = events.next().await {
                    match event {
                        Ok(event) => app.bus.send(json!({ "type": "containers", "data": event })),
                        Err(_) => break,
                    }
                }
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        });
    }

    /// Once at startup, away from the request path: take away what this install made
    /// for a chat it no longer has. It keeps trying until it gets one complete look.
    /// A momentary docker outage or an unreadable store is a reason to wait, not a
    /// reason to delete, and giving up until the next restart would leave leftovers
    /// running for days.
    pub fn start_docker_sweep(self: &Arc<Self>) {
        let app = self.clone();
        tokio::spawn(async move {
            let mut wait = Duration::from_secs(5);
            let mut tries = 0;
            loop {
                tries += 1;
                match app.sweep_docker_once().await {
                    Ok(leftovers) => {
                        if let Some(reason) = leftovers.declined {
                            // Loud, and it stops retrying: a store that cannot say
                            // what chats it has is not a store to delete things for,
                            // and looking again in a minute changes nothing.
                            tracing::warn!("docker sweep declined to remove anything: {reason}");
                        } else if leftovers.removed.is_empty() {
                            tracing::info!("docker sweep: no chat left objects behind it");
                        } else {
                            tracing::info!(
                                removed = ?leftovers.removed,
                                "docker sweep removed what no chat claims"
                            );
                        }
                        if !leftovers.refused.is_empty() {
                            tracing::warn!(
                                refused = ?leftovers.refused,
                                "docker sweep could not remove these"
                            );
                        }
                        return;
                    }
                    Err(error) => {
                        // Warn again every hour: a sweep wedged by one unreadable
                        // record should stay visible without logging every retry.
                        if tries == 1 || tries % 12 == 0 {
                            tracing::warn!(
                                %error,
                                tries,
                                "docker sweep saw too little to decide; it will look again"
                            );
                        } else {
                            tracing::debug!(%error, tries, "docker sweep still waiting");
                        }
                    }
                }
                tokio::time::sleep(wait).await;
                wait = (wait * 2).min(Duration::from_secs(10 * 60));
            }
        });
    }

    /// One honest attempt. `Err` means it saw too little to decide anything, which is
    /// the only outcome that makes retrying the right answer.
    async fn sweep_docker_once(&self) -> Result<crate::docker::Leftovers, String> {
        let engine = match tokio::time::timeout(Duration::from_secs(10), self.engine()).await {
            Ok(Ok(engine)) => engine,
            Ok(Err(error)) => return Err(error),
            Err(_) => return Err("the engine did not answer within ten seconds".to_string()),
        };
        // Not awaited here: the sweep reads it only after the engine has been
        // listed, and that order is what keeps a chat created a moment ago from
        // looking like a leftover.
        engine.sweep(self.store.chat_ids()).await
    }

    /// A service over a temporary directory, wired to the mock provider.
    #[cfg(test)]
    pub async fn for_tests(dir: &std::path::Path) -> Arc<Self> {
        Self::for_tests_with_key(dir, None).await
    }

    /// The same, with secrets sealed to the key at `key` (made there when missing).
    #[cfg(test)]
    pub async fn for_tests_with_key(
        dir: &std::path::Path,
        key: Option<std::path::PathBuf>,
    ) -> Arc<Self> {
        // Same rule as the real service: the provider file is sealed to this identity, and the
        // store has to know the path before the file is first read.
        let store = Store::new(dir.to_path_buf());
        store.init().await.unwrap();
        let keys = Keys::load(&store.keys_path(), vec![]).unwrap();
        let cfg = Config {
            data_dir: dir.to_path_buf(),
            listen: "127.0.0.1:0".into(),
            keys: None,
            docker_host: None,
            secrets_key: key,
        };
        let mut providers = ProviderStore::new(cfg.providers_path(), cfg.secrets_path())
            .load()
            .await
            .unwrap();
        if providers.providers.is_empty() {
            // A test directory with nothing in it still has to answer. A test that wants a
            // server of its own writes one into the store before it opens the app.
            providers.default = Some("mock".into());
            providers.providers.push(mock_provider());
        }
        let app = App::new(cfg, store, keys, providers);
        app.init().await.unwrap();
        app
    }

    /// Index every thread and park the ones that were running when the process died.
    pub async fn init(self: &Arc<Self>) -> Result<(), AppError> {
        let mut resume = Vec::new();
        for chat in self.store.list_chats().await {
            for (meta, pending) in self.store.thread_states(&chat.id).await {
                self.chat_of
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(meta.id.clone(), chat.id.clone());
                // A thread that was mid-turn needs recovering, and so does an idle one still
                // holding accepted messages: the first message is persisted before any turn
                // marks the thread running, so dying in between leaves work in an idle thread
                // that status-based recovery would walk straight past.
                if meta.status == RUNNING || pending > 0 {
                    resume.push((meta.id.clone(), chat.id.clone()));
                }
            }
        }
        for (thread_id, chat_id) in resume {
            match self.load_thread(&chat_id, &thread_id).await {
                Ok(h) => {
                    h.set_status(IDLE);
                    h.persist(&self.store).await;
                    // Undelivered messages were explicitly asked for: finish that work.
                    if !h.queue().is_empty() {
                        turn::kick(self.clone(), h);
                    }
                }
                Err(e) => {
                    tracing::error!(thread = %thread_id, error = %e.message, "cannot recover thread")
                }
            }
        }
        self.job_store.init().await?;
        *self.jobs.write().await = self.job_store.list().await;
        Ok(())
    }

    pub async fn providers(&self) -> ProviderConfig {
        self.providers.read().await.clone()
    }

    /// The provider list as the API and the browsers may see it: everything about each server
    /// except its key, of which only a hint travels.
    pub async fn providers_api(&self) -> Value {
        let config = self.providers().await;
        json!({
            "default": config.default,
            "providers": config
                .providers
                .iter()
                .map(Provider::public_json)
                .collect::<Vec<_>>(),
        })
    }

    /// Replace the provider config. The file is written first and the in-memory copy follows
    /// only once the file agrees, so a refused or failed write leaves the service running what
    /// it was already running.
    pub async fn save_providers(&self, config: ProviderConfig) -> Result<(), AppError> {
        self.provider_store.save(&config).await?;
        *self.providers.write().await = config.clone();
        self.bus
            .send(json!({ "type": "providers", "data": self.providers_api().await }));
        Ok(())
    }

    /// Which model answers a thread, looked up by id. A running tool knows only the id, and it
    /// has to use the server the turn itself is talking to: an image handed to another provider
    /// is a credential sent to a host nobody asked for it to go to.
    pub async fn resolve_thread(&self, id: &str) -> Resolved {
        let wanted = self.peek(id).and_then(|h| h.meta().provider);
        self.resolve(wanted.as_deref()).await
    }

    /// Which model answers a thread naming `provider`, and what the operator has to be told
    /// about it: a thread naming a server that has gone answers from the default and says so;
    /// with nothing to answer from, the refusal names the file to fix.
    pub async fn resolve(&self, provider: Option<&str>) -> Resolved {
        self.providers.read().await.resolve(provider)
    }

    /// The model backend for one provider.
    pub fn model(&self, provider: &Provider) -> Box<dyn ChatModel> {
        if provider.mock {
            return Box::new(MockProvider);
        }
        Box::new(HttpProvider::new(
            provider.base_url.clone(),
            provider.api_key.get().map(str::to_string),
            self.client.clone(),
        ))
    }

    // ---------------------------------------------------------------------------------
    // Threads

    pub fn peek(&self, id: &str) -> Option<Arc<ThreadHandle>> {
        self.threads
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .cloned()
    }

    pub fn memory_changed(&self, chat_id: &str) {
        self.bus
            .send(json!({ "type": "memory", "data": { "chat": chat_id } }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::testkit::*;

    /// A server row for tests. A `base_url` of "mock" is the built-in model: no key, no
    /// network, and it answers whatever a test wants to read back.
    fn provider(name: &str, base_url: &str, model: &str) -> Provider {
        Provider {
            name: name.into(),
            base_url: base_url.into(),
            api_key: Default::default(),
            model: model.into(),
            context_window: 100_000,
            max_output_tokens: 4_096,
            temperature: 1.0,
            extra_body: Default::default(),
            images: false,
            mock: base_url == "mock",
        }
    }

    #[tokio::test]
    async fn closed_thread_refuses_messages_until_reopened() {
        let dir = tempfile::tempdir().unwrap();
        let app = App::for_tests(dir.path()).await;
        let chat = app
            .store
            .create_chat_with("c", "default", crate::store::MODE_ACT, vec![])
            .await
            .unwrap();
        let h = app.create_thread(&chat.id, None).await.unwrap();
        app.patch_thread(&h, Some("renamed".into()), Some("closed".into()), None)
            .await
            .unwrap();
        assert!(app.post_message(&h, "nope".into()).await.is_err());
        assert_eq!(h.meta().title, "renamed");
        app.patch_thread(&h, None, Some("idle".into()), None)
            .await
            .unwrap();
        assert!(app.post_message(&h, "back".into()).await.is_ok());
    }

    /// Which server a thread talks to is the operator's choice for that thread, so it has to
    /// outlive the turn and the process. A name that is not a known server is refused on the
    /// spot rather than accepted and then silently ignored every turn.
    #[tokio::test]
    async fn a_thread_keeps_its_provider_after_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let thread_id = {
            let app = App::for_tests(dir.path()).await;
            let chat = app
                .store
                .create_chat_with("Ops", "default", crate::store::MODE_PLAN, vec![])
                .await
                .unwrap();
            let mut providers = app.providers().await;
            providers
                .providers
                .push(provider("second", "http://other.example/v1", "m2"));
            app.save_providers(providers).await.unwrap();

            let h = app.create_thread(&chat.id, None).await.unwrap();
            app.patch_thread(&h, None, None, Some("second".into()))
                .await
                .unwrap();
            assert_eq!(h.meta().provider.as_deref(), Some("second"));
            assert!(
                app.patch_thread(&h, None, None, Some("ghost".into()))
                    .await
                    .is_err(),
                "an unknown provider must be refused, not stored"
            );

            // Back to the service default.
            app.patch_thread(&h, None, None, Some("".into()))
                .await
                .unwrap();
            assert_eq!(h.meta().provider, None);
            app.patch_thread(&h, None, None, Some("second".into()))
                .await
                .unwrap();
            h.id.clone()
        };

        let app = App::for_tests(dir.path()).await;
        let h = app.thread(&thread_id).await.unwrap();
        assert_eq!(
            h.meta().provider.as_deref(),
            Some("second"),
            "the choice survives the restart"
        );
    }

    /// Which server a thread asks decides its model, its eyes and its window. A server the
    /// thread named that no longer exists is reported, not quietly swapped for another.
    #[tokio::test]
    async fn a_threads_provider_decides_the_endpoint_and_the_window() {
        let dir = tempfile::tempdir().unwrap();
        let app = App::for_tests(dir.path()).await;
        let chat = app
            .store
            .create_chat_with("Ops", "default", crate::store::MODE_PLAN, vec![])
            .await
            .unwrap();
        let mut providers = app.providers().await;
        let mut small = provider("small", "mock", "tiny");
        small.images = true;
        small.context_window = 8_192;
        small.max_output_tokens = 1_024;
        providers.providers.push(small);
        app.save_providers(providers).await.unwrap();
        let default_model = app
            .providers()
            .await
            .default_provider()
            .unwrap()
            .model
            .clone();

        let h = app.create_thread(&chat.id, None).await.unwrap();
        let Resolved::Found {
            provider: follow,
            note,
        } = app.resolve(None).await
        else {
            panic!("the default provider must answer");
        };
        assert_eq!(follow.model, default_model, "no choice means the default");
        assert!(note.is_none());

        app.patch_thread(&h, None, None, Some("small".into()))
            .await
            .unwrap();
        let Resolved::Found {
            provider: own,
            note,
        } = app.resolve(h.meta().provider.as_deref()).await
        else {
            panic!("a configured provider must answer");
        };
        assert_eq!(own.model, "tiny", "the thread asks its own server");
        assert!(own.images, "and its eyes");
        assert_eq!(own.context_window, 8_192, "with that server's window");
        assert_eq!(own.max_output_tokens, 1_024);
        assert_eq!(own.prompt_budget(), 8_192 - 1_024 - 512);
        assert!(note.is_none());

        // The server is removed from under the thread.
        let mut cleared = app.providers().await;
        cleared.providers.retain(|p| p.name != "small");
        app.save_providers(cleared).await.unwrap();
        let Resolved::Found {
            provider: back,
            note,
        } = app.resolve(Some("small")).await
        else {
            panic!("the default must take over");
        };
        let said = note.expect("a vanished provider must be reported, not swapped silently");
        assert!(said.contains("small"), "{said}");
        assert_eq!(
            back.model, default_model,
            "and it falls back to the default"
        );
    }

    /// A message carries what the operator attached — only files that are really under
    /// the chat's attachments/ — and the block keeps them.
    #[tokio::test]
    async fn a_message_can_carry_attachments() {
        let dir = tempfile::tempdir().unwrap();
        let app = App::for_tests(dir.path()).await;
        let chat = app
            .store
            .create_chat_with("shots", "default", crate::store::MODE_PLAN, vec![])
            .await
            .unwrap();
        let h = app.create_thread(&chat.id, None).await.unwrap();
        let ws = app.store.workspace(&chat.id);
        tokio::fs::create_dir_all(ws.root().join("attachments"))
            .await
            .unwrap();
        tokio::fs::write(
            ws.root().join("attachments/shot.png"),
            [0x89, b'P', b'N', b'G'],
        )
        .await
        .unwrap();

        for (attached, why) in [
            (
                vec!["memory/../secret.md".to_string()],
                "outside attachments",
            ),
            (vec!["attachments/missing.png".to_string()], "not there"),
            (vec!["Dockerfile".to_string()], "elsewhere in the workspace"),
            (vec!["/etc/passwd".to_string()], "an absolute path"),
        ] {
            let Err(err) = app
                .post_message_with(&h, "look".into(), attached, crate::store::Delivery::Queue)
                .await
            else {
                panic!("{why}: accepted");
            };
            assert!(err.message.contains("attachment"), "{why}: {}", err.message);
        }

        let posted = app
            .post_message_with(
                &h,
                "look at this".into(),
                vec!["attachments/shot.png".to_string(), " ".to_string()],
                crate::store::Delivery::Queue,
            )
            .await
            .unwrap();
        assert!(!posted.queued);
        assert!(
            wait_until(Duration::from_secs(30), || answered(&h, 1)).await,
            "the turn ends"
        );
        let blocks = h.blocks();
        let user = blocks.iter().find(|b| b.kind == Kind::User).unwrap();
        assert_eq!(user.attrs["attachments"], json!(["attachments/shot.png"]));
        assert_eq!(user.text, "look at this");
        // An empty message with nothing attached is still nothing.
        assert!(
            app.post_message_with(&h, "  ".into(), vec![], crate::store::Delivery::Queue)
                .await
                .is_err()
        );
    }

    // ---- scripts by schedule
}
