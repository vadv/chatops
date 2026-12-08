//! Where the models come from: one encrypted file, one entry per model server.
//!
//! Everything about models — endpoints, keys, windows, sampling — lives in a single file,
//! `<data>/providers.age`, and the file is armored ciphertext from first byte to last. There is
//! no plaintext form and no reader for one: a config that can be half-secret is a config where
//! somebody has to keep remembering which of nine fields may be written in the open, and that
//! bookkeeping is where credentials leak from.
//!
//! The consequence is that the admin UI is the only sane way in. Hand-editing a file you cannot
//! read is not editing, so the checks below are strict and refuse rather than clamp: a silently
//! corrected number looks like the operator's own choice.

use crate::config::Secret;
use crate::error::AppError;
use crate::secrets::Key;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use tokio::sync::Mutex;

/// Below this the window is a demo and every real prompt overflows it.
pub const MIN_CONTEXT: usize = 2_048;
/// Above this the number is a typo or a marketing figure, not a server's allocation.
pub const MAX_CONTEXT: usize = 10_000_000;
pub const MIN_REPLY: usize = 64;
/// A reply capped at the window's edge is a guaranteed rejection: the prompt has to fit too.
pub const REPLY_HEADROOM: usize = 256;

fn default_temperature() -> f32 {
    0.6
}

/// One model server, addressed concretely: an OpenAI-compatible endpoint, one model on it, and
/// the limits that server actually honours. The window belongs here, not to the service: a
/// thread pointed at a 262k box must not be told it has a million.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Provider {
    pub name: String,
    /// OpenAI-compatible base URL, e.g. `http://192.168.0.10:8080/v1`.
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub api_key: Secret,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub context_window: usize,
    #[serde(default)]
    pub max_output_tokens: usize,
    #[serde(default = "default_temperature")]
    pub temperature: f32,
    /// Extra request-body fields (top_p, top_k, reasoning_effort, …). A `null` removes one.
    #[serde(default)]
    pub extra_body: BTreeMap<String, Value>,
    /// This model has eyes: attached images go to it rather than to the web vision service.
    #[serde(default)]
    pub images: bool,
    /// The built-in demo provider: no endpoint, no key, no model name needed. Tests and a
    /// machine with nothing configured use it, and it cannot collide with a real URL.
    #[serde(default)]
    pub mock: bool,
}

impl Provider {
    /// Tokens the prompt may use: the window minus what a reply needs, minus a margin, with a
    /// floor so a tiny window still gets a usable prompt.
    #[must_use]
    pub fn prompt_budget(&self) -> usize {
        self.context_window
            .saturating_sub(self.max_output_tokens)
            .saturating_sub(512)
            .max(512)
    }

    /// Refuse a row that cannot answer. The mock row is exempt from the network requirements
    /// because it has no server to reach.
    pub fn validate(&self) -> Result<(), String> {
        if self.name.is_empty() {
            return Err("a provider needs a name: an unnamed one cannot be picked".into());
        }
        if !(0.0..=2.0).contains(&self.temperature) {
            return Err(format!(
                "provider `{}`: temperature {} is outside 0…2",
                self.name, self.temperature
            ));
        }
        if self.mock {
            return Ok(());
        }
        if self.base_url.is_empty() {
            return Err(format!("provider `{}` has no URL to connect to", self.name));
        }
        if !(self.base_url.starts_with("http://") || self.base_url.starts_with("https://")) {
            return Err(format!(
                "provider `{}` has a URL that is not http(s): {}",
                self.name, self.base_url
            ));
        }
        if self.model.is_empty() {
            return Err(format!("provider `{}` has no model", self.name));
        }
        if self.context_window < MIN_CONTEXT || self.context_window > MAX_CONTEXT {
            return Err(format!(
                "provider `{}`: a context window of {} is outside {MIN_CONTEXT}…{MAX_CONTEXT} \
                 tokens — check what the server actually allocates",
                self.name, self.context_window
            ));
        }
        if self.max_output_tokens < MIN_REPLY
            || self.max_output_tokens > self.context_window.saturating_sub(REPLY_HEADROOM)
        {
            return Err(format!(
                "provider `{}`: a reply cap of {} does not fit a {}-token window (it must sit \
                 between {MIN_REPLY} and {})",
                self.name,
                self.max_output_tokens,
                self.context_window,
                self.context_window.saturating_sub(REPLY_HEADROOM)
            ));
        }
        Ok(())
    }

    pub fn key_hint(&self) -> Option<String> {
        self.api_key.hint()
    }

    /// What this provider looks like outside the process: everything except the key. This is
    /// the only exit for a provider, so "never a key" is decided here once.
    pub fn public_json(&self) -> Value {
        json!({
            "name": self.name,
            "base_url": self.base_url,
            "model": self.model,
            "context_window": self.context_window,
            "max_output_tokens": self.max_output_tokens,
            // An f32 says 0.6000000238418579 for what the operator typed as 0.6; a form
            // field must show the number they wrote.
            "temperature": crate::config::round2(self.temperature),
            "extra_body": self.extra_body,
            "images": self.images,
            "mock": self.mock,
            "key_hint": self.key_hint(),
        })
    }
}

/// What answering a thread comes down to.
#[derive(Clone, Debug, PartialEq)]
pub enum Resolved {
    /// Ask this provider — the one this thread names, and only it. A thread whose server was
    /// deleted does not answer from somewhere else; it refuses. There is no `note` to carry
    /// "we ended up somewhere else" because that cannot happen.
    Found { provider: Provider },
    /// Nothing can answer. The text is for the transcript, not a log line: it says what to do.
    Unresolved(String),
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ProviderConfig {
    /// The provider the new-thread form preselects. Nothing in the execution path reads it:
    /// a turn answers from `ThreadMeta.provider` and from nothing else.
    #[serde(default, deserialize_with = "stored_default")]
    pub default: String,
    #[serde(default)]
    pub providers: Vec<Provider>,
}

/// A stored `"default": null` — what every `providers.json` written before `default` became
/// a plain `String` holds — reads as "nothing preselected" instead of failing the load of the
/// whole model config, which would stop the service at boot over a cosmetic field.
fn stored_default<'de, D>(d: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Option::<String>::deserialize(d)?.unwrap_or_default())
}

impl ProviderConfig {
    pub fn find(&self, name: &str) -> Option<&Provider> {
        self.providers.iter().find(|p| p.name == name)
    }

    /// The names a thread may ask for.
    #[must_use]
    pub fn names(&self) -> Vec<String> {
        self.providers.iter().map(|p| p.name.clone()).collect()
    }

    /// The stored row serving an endpoint, whichever label it carries today. A key belongs to
    /// a server, so this is how a renamed row keeps the credential it was saved with.
    #[must_use]
    pub fn find_by_url(&self, base_url: &str) -> Option<&Provider> {
        self.providers.iter().find(|p| p.base_url == base_url)
    }


    /// The provider the new-thread form preselects, or `None` when nothing is preselected.
    /// Read when a thread is created — never while one runs.
    #[must_use]
    pub fn default_provider(&self) -> Option<&Provider> {
        self.find(&self.default)
    }

    /// Which provider answers a thread: exactly the one its `ThreadMeta.provider` names.
    /// No default, no fallback. A name that is gone is an error the operator fixes; asking
    /// a different server on their behalf is how a thread ends up answering from somewhere
    /// nobody chose.
    pub fn resolve(&self, wanted: &str) -> Resolved {
        if let Some(provider) = self.find(wanted) {
            return Resolved::Found {
                provider: provider.clone(),
            };
        }
        if wanted.is_empty() {
            return Resolved::Unresolved(if self.providers.is_empty() {
                "No provider is configured. Add one under Admin → Model before running a turn."
                    .to_string()
            } else {
                "This thread has no provider chosen. Pick one for it in the composer."
                    .to_string()
            });
        }
        Resolved::Unresolved(format!(
            "Provider `{wanted}` no longer exists; choose another for this thread."
        ))
    }

    /// Trim in place, then refuse anything unusable. Never clamp: a number the operator typed
    /// and the service quietly rewrote is a number nobody will question later.
    pub fn validate(&mut self) -> Result<(), String> {
        for p in &mut self.providers {
            p.name = p.name.trim().to_string();
            p.base_url = p.base_url.trim().trim_end_matches('/').to_string();
            p.model = p.model.trim().to_string();
        }
        self.default = self.default.trim().to_string();

        let mut seen: HashSet<&str> = HashSet::new();
        for p in &self.providers {
            p.validate()?;
            // Both the default and a thread's choice resolve by name, so a duplicate makes
            // "which server did this thread ask" unanswerable.
            if !seen.insert(p.name.as_str()) {
                return Err(format!("provider `{}` is listed twice", p.name));
            }
        }
        let d = self.default.as_str();
        if !d.is_empty() && !self.providers.iter().any(|p| p.name == d) {
            return Err(format!(
                "the default provider `{d}` is not in the list — a dangling default looks like a \
                 working config and answers from nowhere"
            ));
        }
        Ok(())
    }
}

/// Reads and writes `<data>/providers.age`.
pub struct ProviderStore {
    path: PathBuf,
    identity: PathBuf,
    /// One write at a time, across the whole read-merge-validate-encrypt-publish sequence:
    /// a replacement PUT that read the file before another finished would publish the older
    /// list and lose the newer one without either caller noticing.
    writing: Mutex<()>,
}

impl ProviderStore {
    pub fn new(path: PathBuf, identity: PathBuf) -> Self {
        Self {
            path,
            identity,
            writing: Mutex::new(()),
        }
    }

    /// Where the file is. Only tests ask; the store names the path itself in every error it
    /// produces, so production code has no reason to reach for it.
    #[cfg(test)]
    #[must_use]
    pub fn path(&self) -> &std::path::Path {
        &self.path
    }

    /// The saved config. No file is a fresh install and yields an empty config; a file that
    /// exists and cannot be opened is an error, never an empty config. Starting empty over an
    /// unreadable file would let the next save overwrite the only copy that can still be
    /// recovered.
    pub async fn load(&self) -> Result<ProviderConfig, AppError> {
        let raw = match tokio::fs::read_to_string(&self.path).await {
            Ok(raw) => raw,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(ProviderConfig::default());
            }
            Err(e) => return Err(AppError::internal(format!("{}: {e}", self.path.display()))),
        };
        // `Key::load` generates an identity when the file is absent. That is right on a first
        // start and exactly wrong here: inventing a fresh identity over a file we cannot read
        // produces a decryption failure that blames the wrong thing.
        if !self.identity.exists() {
            return Err(AppError::internal(format!(
                "{} holds the model settings, but the identity that opens them, {}, is missing",
                self.path.display(),
                self.identity.display()
            )));
        }
        let key = Key::load(&self.identity)
            .map_err(|e| AppError::internal(format!("{}: {e}", self.identity.display())))?;
        let json = key.open(&raw).map_err(|e| {
            AppError::internal(format!(
                "{} cannot be opened with {}: it was written by another install, or the identity \
                 has been replaced. {e}",
                self.path.display(),
                self.identity.display()
            ))
        })?;
        let mut config: ProviderConfig = serde_json::from_str(&json).map_err(|e| {
            AppError::internal(format!(
                "{} holds something that is not a provider config: {e}",
                self.path.display()
            ))
        })?;
        config.validate().map_err(|e| {
            AppError::internal(format!(
                "{} holds an unusable provider config: {e}",
                self.path.display()
            ))
        })?;
        Ok(config)
    }

    pub async fn save(&self, config: &ProviderConfig) -> Result<(), AppError> {
        let _guard = self.writing.lock().await;
        let mut config = config.clone();
        // What we refuse to accept we also refuse to write: a file the next boot could not open
        // is a failure the operator cannot see until the worst moment.
        config.validate().map_err(AppError::bad_request)?;
        let key = Key::load(&self.identity)
            .map_err(|e| AppError::internal(format!("{}: {e}", self.identity.display())))?;
        let json = serde_json::to_string_pretty(&config)?;
        let sealed = key
            .seal(&json)
            .map_err(|e| AppError::internal(format!("cannot seal the model settings: {e}")))?;

        // Unique, in the same directory, and 0600 before it becomes the real name: a fixed
        // `.tmp` name lets two writers clobber each other's bytes, and a file that is briefly
        // world-readable is a file somebody can read.
        let unique = format!(
            ".providers.age.{}.{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.subsec_nanos())
                .unwrap_or(0)
        );
        let tmp = self.path.with_file_name(unique);
        let written = async {
            tokio::fs::write(&tmp, sealed.as_bytes()).await?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                tokio::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600)).await?;
            }
            tokio::fs::rename(&tmp, &self.path).await?;
            Ok::<(), AppError>(())
        }
        .await;
        if written.is_err() {
            tokio::fs::remove_file(&tmp).await.ok();
        }
        written
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Secret;

    fn provider(name: &str) -> Provider {
        Provider {
            name: name.into(),
            base_url: "http://one.example/v1".into(),
            api_key: Secret(Some("sk-secret-4f2b".into())),
            model: "m-one".into(),
            context_window: 262_144,
            max_output_tokens: 32_768,
            temperature: 0.6,
            extra_body: BTreeMap::new(),
            images: true,
            mock: false,
        }
    }

    fn config() -> ProviderConfig {
        ProviderConfig {
            default: "one".into(),
            providers: vec![provider("one")],
        }
    }

    /// Nothing in the execution path asks the form's preselection: a thread that names no
    /// provider is not answered by whichever server the config happens to prefer.
    #[test]
    fn a_thread_that_names_nothing_is_refused() {
        let Resolved::Unresolved(why) = config().resolve("") else {
            panic!("an unchosen provider must refuse");
        };
        assert!(why.contains("no provider chosen"), "{why}");
    }

    /// A fresh install has nothing configured and must still start; what it must not do is
    /// invent an answer or spend a call.
    #[test]
    fn nothing_configured_refuses_with_instructions() {
        let empty = ProviderConfig::default();
        let Resolved::Unresolved(why) = empty.resolve("") else {
            panic!("an empty config must refuse");
        };
        assert!(why.contains("No provider is configured"), "{why}");
    }

    /// `default` is a value in the new-thread form. Clearing it changes what the next thread
    /// starts with and changes nothing about who answers one that exists.
    #[test]
    fn the_form_default_answers_no_thread() {
        let mut c = config();
        c.default = String::new();
        assert!(c.default_provider().is_none(), "nothing is preselected");
        let Resolved::Unresolved(why) = c.resolve("") else {
            panic!("nothing is chosen, so nothing answers");
        };
        assert!(why.contains("no provider chosen"), "{why}");
    }

    /// The server a thread named is gone: the thread stops, it does not start asking someone
    /// else. The refusal names the thread's provider so the operator knows what to pick.
    #[test]
    fn a_deleted_provider_refuses_and_names_it() {
        let Resolved::Unresolved(why) = config().resolve("vanished") else {
            panic!("nothing may answer in its place");
        };
        assert!(why.contains("vanished"), "{why}");
        assert!(why.contains("no longer exists"), "{why}");
    }

    /// The refusal does not depend on whether a form default exists: with one and without one,
    /// a thread naming a gone server gets the same error.
    #[test]
    fn a_deleted_provider_refuses_without_a_form_default_too() {
        let mut c = config();
        c.default = String::new();
        let Resolved::Unresolved(why) = c.resolve("vanished") else {
            panic!("there is nothing to fall back to, by design");
        };
        assert!(why.contains("vanished"), "{why}");
    }
    #[test]
    fn a_mock_provider_needs_no_url_no_key_and_no_model() {
        let mut c = ProviderConfig {
            default: "dev".into(),
            providers: vec![Provider {
                name: "dev".into(),
                mock: true,
                ..Default::default()
            }],
        };
        c.validate().unwrap();
    }

    #[test]
    fn validation_refuses_what_a_clamp_used_to_silently_rewrite() {
        let cases: Vec<(Provider, &str)> = vec![
            (
                Provider {
                    name: "".into(),
                    ..provider("x")
                },
                "needs a name",
            ),
            (
                Provider {
                    base_url: "".into(),
                    ..provider("x")
                },
                "no URL",
            ),
            (
                Provider {
                    base_url: "ftp://x/v1".into(),
                    ..provider("x")
                },
                "not http(s)",
            ),
            (
                Provider {
                    model: "".into(),
                    ..provider("x")
                },
                "no model",
            ),
            (
                Provider {
                    context_window: 128,
                    ..provider("x")
                },
                "context window",
            ),
            (
                Provider {
                    context_window: 20_000_000,
                    ..provider("x")
                },
                "context window",
            ),
            (
                Provider {
                    max_output_tokens: 262_144,
                    ..provider("x")
                },
                "reply cap",
            ),
            (
                Provider {
                    temperature: 7.0,
                    ..provider("x")
                },
                "temperature",
            ),
        ];
        for (p, want) in cases {
            let mut c = ProviderConfig {
                default: String::new(),
                providers: vec![p],
            };
            let err = c.validate().expect_err("must refuse");
            assert!(err.contains(want), "expected {want:?}, got: {err}");
        }
    }

    #[test]
    fn duplicate_names_and_a_dangling_default_are_refused() {
        let mut c = ProviderConfig {
            default: String::new(),
            providers: vec![provider("one"), provider("one")],
        };
        assert!(c.validate().unwrap_err().contains("listed twice"));

        let mut c = config();
        c.default = "ghost".into();
        let err = c.validate().unwrap_err();
        assert!(err.contains("ghost") && err.contains("dangling"), "{err}");
    }

    #[test]
    fn the_public_shape_carries_a_hint_and_never_the_key() {
        let v = provider("one").public_json();
        assert_eq!(v["key_hint"], json!("…4f2b"));
        assert!(v.get("api_key").is_none());
        assert!(
            !v.to_string().contains("sk-secret"),
            "the key left the process: {v}"
        );
    }

    #[tokio::test]
    async fn the_file_is_ciphertext_and_only_the_identity_opens_it() {
        let dir = tempfile::tempdir().unwrap();
        let store = ProviderStore::new(
            dir.path().join("providers.age"),
            dir.path().join("secrets.key"),
        );

        // No file is a fresh install, not an error.
        assert_eq!(store.load().await.unwrap(), ProviderConfig::default());

        store.save(&config()).await.unwrap();
        let raw = std::fs::read_to_string(store.path()).unwrap();
        assert!(raw.contains("BEGIN AGE ENCRYPTED FILE"), "not sealed");
        assert!(!raw.contains("sk-secret"), "the key is in the clear");
        assert!(!raw.contains("one.example"), "even the URL is sealed");

        let back = store.load().await.unwrap();
        assert_eq!(back, config());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(store.path())
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600, "the file is readable by others");
        }
    }

    /// A file from another install must fail loudly. Starting empty instead would let the next
    /// save overwrite the only copy that can still be recovered.
    #[tokio::test]
    async fn a_file_sealed_to_another_identity_fails_startup() {
        let here = tempfile::tempdir().unwrap();
        let there = tempfile::tempdir().unwrap();
        let mine = ProviderStore::new(
            here.path().join("providers.age"),
            here.path().join("secrets.key"),
        );
        mine.save(&config()).await.unwrap();

        let foreign =
            ProviderStore::new(mine.path().to_path_buf(), there.path().join("secrets.key"));
        let err = foreign.load().await.expect_err("must not start empty");
        let msg = err.to_string();
        assert!(
            msg.contains("providers.age") && msg.contains("secrets.key"),
            "the message has to name both files: {msg}"
        );
    }

    #[tokio::test]
    async fn a_missing_identity_names_both_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("providers.age");
        std::fs::write(&path, "-----BEGIN AGE ENCRYPTED FILE-----\nnope\n").unwrap();
        let store = ProviderStore::new(path, dir.path().join("secrets.key"));
        let err = store.load().await.expect_err("must not invent an identity");
        assert!(err.to_string().contains("identity"), "{err}");
    }

    /// A file that is not armored age at all is a broken file, not an empty config. Booting an
    /// empty one would let the next save overwrite the only copy that can still be recovered.
    #[tokio::test]
    async fn a_file_that_is_not_armor_fails_startup_naming_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("providers.age");
        std::fs::write(&path, "llm_url: https://home.example/v1\n").unwrap();
        Key::load(&dir.path().join("secrets.key")).unwrap();
        let store = ProviderStore::new(path, dir.path().join("secrets.key"));

        let err = store
            .load()
            .await
            .expect_err("garbage must not read as empty");
        assert!(err.to_string().contains("providers.age"), "{err}");
    }

    /// Armor that opens onto something that is not the config, and a config that is valid JSON
    /// and still unusable, both stop startup. A provider silently dropped here is a thread that
    /// answers from somewhere the operator never chose.
    #[tokio::test]
    async fn armor_holding_nonsense_or_an_unusable_config_fails_startup() {
        let dir = tempfile::tempdir().unwrap();
        let identity = dir.path().join("secrets.key");
        let key = Key::load(&identity).unwrap();
        let path = dir.path().join("providers.age");
        let store = ProviderStore::new(path.clone(), identity);

        std::fs::write(&path, key.seal("not json at all").unwrap()).unwrap();
        let err = store
            .load()
            .await
            .expect_err("a body that is not the config must fail");
        assert!(err.to_string().contains("providers.age"), "{err}");

        std::fs::write(
            &path,
            key.seal(r#"{"default":"gone","providers":[]}"#).unwrap(),
        )
        .unwrap();
        let err = store
            .load()
            .await
            .expect_err("a default naming no provider must fail");
        assert!(err.to_string().contains("gone"), "{err}");
    }

    /// Concurrent saves must publish one whole config — not a mix of two, not a half-written
    /// file. Each writer holds the lock across seal-and-rename and renames a uniquely named
    /// temporary file, so nothing is left sitting outside the 0600 name it was meant to have.
    #[tokio::test]
    async fn concurrent_saves_publish_one_whole_config() {
        let dir = tempfile::tempdir().unwrap();
        let store = std::sync::Arc::new(ProviderStore::new(
            dir.path().join("providers.age"),
            dir.path().join("secrets.key"),
        ));
        let wanted: Vec<ProviderConfig> = (0..8u8)
            .map(|i| ProviderConfig {
                default: format!("p{i}"),
                providers: vec![provider(&format!("p{i}"))],
            })
            .collect();

        let writers = wanted.iter().map(|c| {
            let store = store.clone();
            let c = c.clone();
            tokio::spawn(async move { store.save(&c).await })
        });
        for w in writers {
            w.await.unwrap().unwrap();
        }

        let back = store.load().await.unwrap();
        assert!(
            wanted.contains(&back),
            "the file holds a config nobody wrote: {back:?}"
        );
        let strays: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with(".providers.age.")
            })
            .collect();
        assert!(strays.is_empty(), "temporary files left behind: {strays:?}");
    }
}
