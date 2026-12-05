//! Access keys. Every key grants full access; HTML is public, the API is not.

use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, RwLock},
};

use axum::{
    extract::{Query, Request, State},
    http::header,
    middleware::Next,
    response::{IntoResponse, Response},
};
use std::collections::HashMap;

use crate::{engine::App, error::AppError, ids};

const HEADER: &str = "# Access keys, one per line. Every key grants full access.\n";

pub struct Keys {
    path: PathBuf,
    file_keys: RwLock<Vec<String>>,
    env_keys: Vec<String>,
    first_run: Mutex<Option<String>>,
}

impl Keys {
    /// Load keys from `<data>/keys`, generating one on the very first start.
    pub fn load(path: &Path, extra: Vec<String>) -> std::io::Result<Self> {
        let mut file_keys = Vec::new();
        let mut first_run = None;

        if path.exists() {
            for line in fs::read_to_string(path)?.lines() {
                let l = line.trim();
                if !l.is_empty() && !l.starts_with('#') {
                    file_keys.push(l.to_string());
                }
            }
        } else {
            if let Some(dir) = path.parent() {
                fs::create_dir_all(dir)?;
            }
            let key = ids::new_key();
            fs::write(path, format!("{HEADER}{key}\n"))?;
            file_keys.push(key.clone());
            first_run = Some(key);
        }

        Ok(Self {
            path: path.to_path_buf(),
            file_keys: RwLock::new(file_keys),
            env_keys: extra,
            first_run: Mutex::new(first_run),
        })
    }

    /// The key generated on first start, to show it to the operator once.
    pub fn first_run_key(&self) -> Option<String> {
        self.first_run
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn verify(&self, presented: &str) -> bool {
        if presented.is_empty() {
            return false;
        }
        let file = self.file_keys.read().unwrap_or_else(|e| e.into_inner());
        file.iter()
            .chain(self.env_keys.iter())
            .any(|k| ct_eq(k, presented))
    }

    /// Keys stored in the file and keys that come from the environment.
    pub fn list(&self) -> (Vec<String>, Vec<String>) {
        (
            self.file_keys
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone(),
            self.env_keys.clone(),
        )
    }

    pub fn add(&self, key: Option<String>) -> Result<String, AppError> {
        let key = key
            .map(|k| k.trim().to_string())
            .filter(|k| !k.is_empty())
            .unwrap_or_else(ids::new_key);
        if key.len() < 8 || !key.chars().all(|c| c.is_ascii_graphic()) {
            return Err(AppError::bad_request(
                "key must be 8+ printable ASCII characters",
            ));
        }
        let mut file = self.file_keys.write().unwrap_or_else(|e| e.into_inner());
        if file.iter().any(|k| k == &key) {
            return Err(AppError::conflict("key already exists"));
        }
        file.push(key.clone());
        self.persist(&file)?;
        Ok(key)
    }

    pub fn remove(&self, key: &str) -> Result<(), AppError> {
        if self.env_keys.iter().any(|k| k == key) {
            return Err(AppError::bad_request("this key comes from CHAT_KEYS"));
        }
        let mut file = self.file_keys.write().unwrap_or_else(|e| e.into_inner());
        let Some(i) = file.iter().position(|k| k == key) else {
            return Err(AppError::not_found("key"));
        };
        if file.len() == 1 && self.env_keys.is_empty() {
            return Err(AppError::conflict("cannot remove the last access key"));
        }
        file.remove(i);
        self.persist(&file)?;
        Ok(())
    }

    fn persist(&self, keys: &[String]) -> Result<(), AppError> {
        let mut out = String::from(HEADER);
        for k in keys {
            out.push_str(k);
            out.push('\n');
        }
        let tmp = self.path.with_extension("tmp");
        fs::write(&tmp, out)?;
        fs::rename(&tmp, &self.path)?;
        Ok(())
    }
}

pub(crate) fn ct_eq(a: &str, b: &str) -> bool {
    // Length leaks are fine here; compare bytes without early exit.
    let (a, b) = (a.as_bytes(), b.as_bytes());
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// The key presented by a client: bearer header, `X-Api-Key`, or `?key=` (handy for SSE in a browser).
pub fn presented(req: &Request) -> Option<String> {
    if let Some(h) = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        && let Some(k) = h.strip_prefix("Bearer ")
    {
        return Some(k.trim().to_string());
    }
    if let Some(h) = req.headers().get("x-api-key").and_then(|v| v.to_str().ok()) {
        return Some(h.trim().to_string());
    }
    let map: HashMap<String, String> = Query::try_from_uri(req.uri()).ok()?.0;
    map.get("key").cloned()
}

pub async fn require_key(State(app): State<Arc<App>>, req: Request, next: Next) -> Response {
    let ok = presented(&req).is_some_and(|k| app.keys.verify(&k));
    if ok {
        return next.run(req).await;
    }
    AppError::unauthorized().into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verify_accepts_any_configured_key_and_rejects_others() {
        let dir = tempfile::tempdir().unwrap();
        let keys = Keys::load(&dir.path().join("keys"), vec!["env-key-123456".into()]).unwrap();
        let generated = keys.first_run_key().expect("first run generates a key");
        assert!(keys.verify(&generated));
        assert!(keys.verify("env-key-123456"));
        assert!(!keys.verify("nope"));
        assert!(!keys.verify(""));
        // Second load: nothing generated, same keys.
        let again = Keys::load(&dir.path().join("keys"), vec![]).unwrap();
        assert!(again.first_run_key().is_none());
        assert!(again.verify(&generated));
    }

    #[test]
    fn remove_never_leaves_the_service_keyless() {
        let dir = tempfile::tempdir().unwrap();
        let keys = Keys::load(&dir.path().join("keys"), vec![]).unwrap();
        let only = keys.list().0[0].clone();
        assert!(keys.remove(&only).is_err());
        let second = keys.add(Some("another-key-xyz".into())).unwrap();
        assert!(keys.remove(&only).is_ok());
        assert!(keys.verify(&second));
        assert!(keys.remove(&second).is_err());
    }
}
