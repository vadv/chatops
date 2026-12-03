//! Startup configuration (CLI/env) and runtime settings persisted in `settings.md`.

use std::{collections::BTreeMap, fmt, path::PathBuf};

use clap::Parser;
use serde::{Deserialize, Serialize, Serializer};
use serde_json::Value;

#[derive(Parser, Debug, Clone)]
#[command(
    name = "chat",
    version,
    about = "Background-first LLM chat for ops, stored in plain markdown"
)]
pub struct Config {
    /// Where chats, prompts, keys and settings live
    #[arg(long, env = "CHAT_DATA_DIR", default_value = "data")]
    pub data_dir: PathBuf,

    /// Address to listen on
    #[arg(long, env = "CHAT_LISTEN", default_value = "127.0.0.1:7878")]
    pub listen: String,

    /// Extra access keys (comma-separated) besides <data>/keys
    #[arg(long, env = "CHAT_KEYS")]
    pub keys: Option<String>,

    /// LLM endpoint for the first start: an OpenAI-compatible base URL, or "mock"
    #[arg(long, env = "CHAT_LLM_URL")]
    pub llm_url: Option<String>,

    /// API key for the model server, used for as long as the settings hold none
    #[arg(long, env = "CHAT_LLM_KEY", hide_env_values = true)]
    pub llm_key: Option<String>,

    /// Docker Engine to reach: `unix:///var/run/docker.sock` (the default), or `tcp://…`
    #[arg(long, env = "CHAT_DOCKER_HOST")]
    pub docker_host: Option<String>,

    /// The file holding the age identity that seals the chats' secrets; made if missing.
    /// `<data>/secrets.key` unless named, so the data directory carries everything.
    #[arg(long, env = "CHAT_SECRETS_KEY")]
    pub secrets_key: Option<PathBuf>,
}

impl Config {
    /// Where the Docker Engine is: the flag, then `DOCKER_HOST`, then the usual socket.
    pub fn docker_host(&self) -> String {
        self.docker_host
            .clone()
            .or_else(|| std::env::var("DOCKER_HOST").ok().filter(|h| !h.is_empty()))
            .unwrap_or_else(|| "unix:///var/run/docker.sock".to_string())
    }
    /// Where the service's age identity lives: the file that seals chat secrets and the model
    /// servers' keys held in `settings.md`.
    pub fn secrets_path(&self) -> std::path::PathBuf {
        Self::absolute(
            self.secrets_key
                .clone()
                .unwrap_or_else(|| self.data_dir.join("secrets.key")),
        )
    }

    /// Absolute, so a service started with `--data-dir data` finds the same file whatever the
    /// working directory ends up being.
    fn absolute(path: std::path::PathBuf) -> std::path::PathBuf {
        std::path::absolute(&path).unwrap_or(path)
    }

    pub fn extra_keys(&self) -> Vec<String> {
        self.keys
            .iter()
            .flat_map(|s| s.split(','))
            .map(str::trim)
            .filter(|k| !k.is_empty())
            .map(str::to_string)
            .collect()
    }
}

/// A stored secret. Debug output tells how long it is, never what it is.
#[derive(Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Secret(pub Option<String>);

impl Secret {
    pub fn get(&self) -> Option<&str> {
        self.0.as_deref()
    }

    /// The last characters of the key: enough to tell which one is stored.
    pub fn hint(&self) -> Option<String> {
        self.0.as_ref().map(|key| {
            let tail: String = key.chars().rev().take(4).collect();
            format!("…{}", tail.chars().rev().collect::<String>())
        })
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0 {
            Some(key) => write!(f, "Secret({} chars)", key.chars().count()),
            None => f.write_str("Secret(none)"),
        }
    }
}

/// A temperature as it goes over the wire: `0.6`, not the f32 behind it.
pub fn round2(value: f32) -> f64 {
    (f64::from(value) * 100.0).round() / 100.0
}

fn serialize_temperature<S: Serializer>(value: &f32, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_f64(round2(*value))
}

/// One named model server to switch between without retyping anything. The key lives
/// in the settings file like `llm_key` and never reaches a browser.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct ProviderPreset {
    pub name: String,
    /// OpenAI-compatible base URL, or `mock`.
    #[serde(default)]
    pub url: String,
    #[serde(default, skip_serializing)]
    pub key: Secret,
    #[serde(default)]
    pub model: String,
    /// This model has eyes of its own.
    #[serde(default)]
    pub vision: bool,
    /// Context window this server actually allocates. `None` means the preset does not
    /// know it, and a switch then leaves the operator's number alone rather than making
    /// one up: a window the server will not honour is worse than no window at all.
    #[serde(default)]
    pub context: Option<usize>,
    /// Upper bound for one reply on this server.
    #[serde(default)]
    pub max_tokens: Option<usize>,
}

/// Runtime settings, editable from the admin UI and stored in `<data>/settings.md`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Settings {
    /// OpenAI-compatible base URL, or `mock` for the built-in demo provider.
    pub llm_url: String,
    /// The model server's key, when it needs one. Kept in the file and serialized nowhere
    /// else: the API shows `llm_key_hint` instead (see `App::settings_api`).
    #[serde(default, skip_serializing)]
    pub llm_key: Secret,
    pub model: String,
    /// Context window the model server actually allocates, in tokens.
    pub context: usize,
    /// Upper bound for one model reply, in tokens.
    pub max_tokens: usize,
    #[serde(serialize_with = "serialize_temperature")]
    pub temperature: f32,
    /// Extra request-body fields for the model server (top_p, think, reasoning_effort, ...).
    /// A `null` value removes the field instead.
    #[serde(default)]
    pub params: BTreeMap<String, Value>,
    /// Named model servers, saved in the admin UI and switched between from the sidebar.
    #[serde(default)]
    pub providers: Vec<ProviderPreset>,
    /// The model looks at images itself: `image_describe` goes to it instead of DeepSeek.
    #[serde(default)]
    pub vision: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            llm_url: "mock".into(),
            llm_key: Secret::default(),
            model: "mock:chat".into(),
            context: 32_768,
            max_tokens: 8_192,
            temperature: 0.6,
            params: BTreeMap::new(),
            providers: Vec::new(),
            vision: false,
        }
    }
}

impl Settings {
    /// Clamp values into sane ranges and keep `max_tokens` below the window.
    pub fn normalize(&mut self) {
        self.llm_url = self.llm_url.trim().trim_end_matches('/').to_string();
        self.model = self.model.trim().to_string();
        self.context = self.context.clamp(2_048, 10_000_000);
        self.max_tokens = self
            .max_tokens
            .clamp(64, self.context.saturating_sub(256).max(64));
        self.temperature = self.temperature.clamp(0.0, 2.0);
        for p in &mut self.providers {
            p.name = p.name.trim().to_string();
            p.url = p.url.trim().trim_end_matches('/').to_string();
            p.model = p.model.trim().to_string();
        }
        // A nameless preset cannot be switched to: it only clutters the menu.
        self.providers.retain(|p| !p.name.is_empty());
    }

    pub fn is_mock(&self) -> bool {
        self.llm_url == "mock"
    }

    /// Tokens left for the prompt once the reply and a safety margin are reserved.
    pub fn prompt_budget(&self) -> usize {
        self.context
            .saturating_sub(self.max_tokens)
            .saturating_sub(512)
            .max(512)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_secret_shows_only_its_tail_and_never_its_value() {
        let secret = Secret(Some("sk-123456789".into()));
        assert_eq!(secret.hint().as_deref(), Some("…6789"));
        assert_eq!(format!("{secret:?}"), "Secret(12 chars)");
        assert_eq!(secret.get(), Some("sk-123456789"));
        // A short one is not cut in two.
        assert_eq!(Secret(Some("ab".into())).hint().as_deref(), Some("…ab"));
        assert_eq!(Secret(None).hint(), None);
        assert_eq!(format!("{:?}", Secret(None)), "Secret(none)");
    }

    #[test]
    fn a_temperature_is_two_decimals_on_the_wire() {
        assert_eq!(round2(0.666), 0.67);
        assert_eq!(round2(1.0), 1.0);
        assert_eq!(round2(0.0), 0.0);
        let settings = Settings {
            temperature: 0.666,
            ..Default::default()
        };
        let body = serde_json::to_value(settings).unwrap();
        assert_eq!(body["temperature"], 0.67);
    }

    #[test]
    fn settings_normalize_trims_and_clamps_and_the_budget_leaves_room() {
        let mut settings = Settings {
            llm_url: " http://127.0.0.1:11434/v1/ ".into(),
            model: " glm ".into(),
            context: 10,
            max_tokens: 100_000,
            temperature: 9.0,
            ..Default::default()
        };
        settings.normalize();
        assert_eq!(settings.llm_url, "http://127.0.0.1:11434/v1");
        assert_eq!(settings.model, "glm");
        assert_eq!(settings.context, 2_048);
        assert!(settings.max_tokens <= settings.context);
        assert_eq!(settings.temperature, 2.0);
        assert!(settings.prompt_budget() >= 512);

        let mut settings = Settings {
            llm_url: "http://127.0.0.1:11434/v1".into(),
            context: 100_000,
            max_tokens: 8_000,
            ..Default::default()
        };
        settings.normalize();
        assert_eq!(settings.prompt_budget(), 100_000 - 8_000 - 512);
        let mock = Settings {
            llm_url: "mock".into(),
            ..Default::default()
        };
        assert!(mock.is_mock());
        assert!(!settings.is_mock());
    }
}
