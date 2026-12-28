//! Startup configuration: where the data lives, where the Docker Engine is, which key seals
//! the secrets. The model servers are not here — they are providers, in their own encrypted
//! file, and the admin page is what edits them.

use std::{fmt, path::PathBuf};

use clap::Parser;
use serde::{Deserialize, Serialize};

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

    /// Docker Engine to reach: `unix:///var/run/docker.sock` (the default), or `tcp://…`
    #[arg(long, env = "CHAT_DOCKER_HOST")]
    pub docker_host: Option<String>,

    /// The file holding the age identity that seals the chats' secrets; made if missing.
    /// `<data>/secrets.key` unless named, so the data directory carries everything.
    #[arg(long, env = "CHAT_SECRETS_KEY")]
    pub secrets_key: Option<PathBuf>,

    /// What the hourly retention sweep does with ordinary threads idle for seven days: nothing,
    /// count them (the default), or move them to the trash. Threads a job opened keep their own
    /// rule (three days) in every mode. Nothing is ever destroyed, and nothing comes back on its
    /// own: `off` only stops further moves.
    #[arg(long, env = "CHAT_ORDINARY_THREAD_RETENTION", default_value = "report")]
    pub ordinary_thread_retention: ThreadRetention,

    /// Debug builds only: instead of serving, run one throwaway chat and thread through the
    /// provider the thread carries, print what happened, and exit. A distribution binary does
    /// not contain the code at all.
    #[cfg(debug_assertions)]
    #[arg(long)]
    pub dev_check: bool,

    /// With `--dev-check`: switch the thread to this provider before running its turn.
    #[cfg(debug_assertions)]
    #[arg(long, requires = "dev_check")]
    pub dev_check_provider: Option<String>,
}

/// What the retention sweep does with a thread whose time is up. The default only reports:
/// moving history to the trash has to be turned on on purpose.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum ThreadRetention {
    /// Only threads made by injections are retired, as before.
    Off,
    /// The same, and the sweep logs what it would move.
    Report,
    /// The same, and idle ordinary threads are moved to the trash.
    Apply,
}

impl Config {
    /// Where the Docker Engine is: the flag, then `DOCKER_HOST`, then the usual socket.
    pub fn docker_host(&self) -> String {
        self.docker_host
            .clone()
            .or_else(|| std::env::var("DOCKER_HOST").ok().filter(|h| !h.is_empty()))
            .unwrap_or_else(|| "unix:///var/run/docker.sock".to_string())
    }

    /// Where the model providers live: one encrypted file holding the whole model config.
    pub fn providers_path(&self) -> PathBuf {
        self.data_dir.join("providers.age")
    }

    /// Browser push subscriptions and the VAPID identity, sealed like the providers.
    pub fn notifications_path(&self) -> PathBuf {
        self.data_dir.join("notifications.age")
    }
    /// Where the service's age identity lives: the file that seals the chat secrets and the
    /// model providers.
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

/// A stored secret. Debug output tells how long it is, never what it is. It serializes inside
/// the encrypted provider file, where a key has to survive the round trip; the only place a
/// provider leaves the process (`Provider::public_json`) omits it and sends a hint instead.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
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
    fn ordinary_thread_retention_counts_by_default_and_knows_exactly_three_modes() {
        let mode = |extra: &[&str]| {
            Config::try_parse_from(std::iter::once("chat").chain(extra.iter().copied()))
                .map(|cfg| cfg.ordinary_thread_retention)
        };
        assert_eq!(mode(&[]).unwrap(), ThreadRetention::Report);
        for (word, expected) in [
            ("off", ThreadRetention::Off),
            ("report", ThreadRetention::Report),
            ("apply", ThreadRetention::Apply),
        ] {
            let arg = format!("--ordinary-thread-retention={word}");
            assert_eq!(mode(&[&arg]).unwrap(), expected);
        }
        // Anything else is refused at startup rather than read as one of the three.
        assert!(mode(&["--ordinary-thread-retention=delete"]).is_err());
    }
}
