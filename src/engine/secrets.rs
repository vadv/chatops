//! Secrets of a chat and of the service, the masker that keeps their values out of
//! everything the model writes, and the refresh of containers when one changes.

use std::sync::Arc;

use serde_json::json;

use super::App;

impl App {
    /// One chat's secrets, when a key was given at startup.
    pub async fn secrets(&self, chat: &str) -> Result<crate::secrets::Store, String> {
        match &self.key {
            Some(key) => Ok(crate::secrets::Store::new(
                self.store.chat_dir(chat).join(crate::secrets::DIR),
                key.clone(),
            )),
            None => Err(self.secrets_status()["error"]
                .as_str()
                .unwrap_or_default()
                .to_string()),
        }
    }

    pub fn web(&self) -> Arc<crate::web::Web> {
        self.web.clone()
    }

    /// A shared secret's value, for the service's own calls to a provider. Never shown.
    pub async fn shared_secret(&self, name: &str) -> Result<Vec<u8>, String> {
        self.shared_secrets()
            .await?
            .read(name)
            .await
            .map(|s| s.value)
    }

    /// A secret as the agent meets it in a chat: the chat's own by that name, else the
    /// shared one.
    pub async fn secret_anywhere(
        &self,
        chat: &str,
        name: &str,
    ) -> Result<crate::secrets::Secret, String> {
        match self.secrets(chat).await?.read(name).await {
            Ok(secret) => Ok(secret),
            Err(e) if e.starts_with("no secret") => self.shared_secrets().await?.read(name).await,
            Err(e) => Err(e),
        }
    }

    /// The service's own secrets, shared by every chat: the keys of the providers it
    /// calls on the agent's behalf. The same files and the same key as a chat's, in one
    /// folder under the data directory. The agent meets them in every chat as its own.
    pub async fn shared_secrets(&self) -> Result<crate::secrets::Store, String> {
        match &self.key {
            Some(key) => Ok(crate::secrets::Store::new(
                self.store.root.join(crate::secrets::DIR),
                key.clone(),
            )),
            None => Err(self.secrets_status()["error"]
                .as_str()
                .unwrap_or_default()
                .to_string()),
        }
    }

    /// What the chat's secrets look like on the way out: built once per secrets version.
    /// The shared ones are masked everywhere, so they are in every chat's masker.
    pub async fn masker(&self, chat: &str) -> Arc<crate::secrets::Masker> {
        let count = self.secrets_count(chat);
        if let Some((at, masker)) = self
            .maskers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(chat)
            && *at == count
        {
            return masker.clone();
        }
        let mut all: Vec<crate::secrets::Secret> = Vec::new();
        for store in [self.shared_secrets().await, self.secrets(chat).await]
            .into_iter()
            .flatten()
        {
            all.extend(store.all().await.unwrap_or_default());
        }
        let masker = Arc::new(crate::secrets::Masker::new(&all));
        self.maskers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(chat.to_string(), (count, masker.clone()));
        masker
    }

    /// The chat's masker as the secrets stand now, without touching the cache. For load
    /// time: a masker cached here would be stale the moment the first turn adds a secret,
    /// and nothing bumps the count for a load.
    pub async fn fresh_masker(&self, chat: &str) -> Arc<crate::secrets::Masker> {
        let mut all: Vec<crate::secrets::Secret> = Vec::new();
        for store in [self.shared_secrets().await, self.secrets(chat).await]
            .into_iter()
            .flatten()
        {
            all.extend(store.all().await.unwrap_or_default());
        }
        Arc::new(crate::secrets::Masker::new(&all))
    }

    fn secrets_count(&self, chat: &str) -> u64 {
        self.secrets_count
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(chat)
            .copied()
            .unwrap_or(0)
    }

    /// After a shared secret changed: every chat's masker is stale, and every container
    /// that holds secrets gets the new values — a shared secret is in all of them.
    pub async fn shared_secrets_changed(&self) {
        let touched: Vec<String> = self
            .maskers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .cloned()
            .collect();
        for chat in touched {
            *self
                .secrets_count
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .entry(chat)
                .or_insert(0) += 1;
        }
        self.bus
            .send(json!({ "type": "secrets", "data": { "chat": null, "shared": true } }));
        for chat in self.store.list_chats().await {
            self.secrets_changed(&chat.id).await;
        }
    }

    /// After a secret changed: the page hears of it, and containers that hold it get the
    /// new value — the chat's own and the shared ones together, as a container has them.
    pub async fn secrets_changed(&self, chat: &str) {
        *self
            .secrets_count
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(chat.to_string())
            .or_insert(0) += 1;
        self.bus
            .send(json!({ "type": "secrets", "data": { "chat": chat } }));
        // Shared first, the chat's own after: by name, the chat's wins.
        let mut by_name: Vec<(String, crate::secrets::Secret)> = Vec::new();
        for store in [self.shared_secrets().await, self.secrets(chat).await]
            .into_iter()
            .flatten()
        {
            for secret in store.all().await.unwrap_or_default() {
                let name = secret.meta.name.clone();
                by_name.retain(|(n, _)| n != &name);
                by_name.push((name, secret));
            }
        }
        let Ok(engine) = self.engine().await else {
            return;
        };
        let Ok(containers) = engine.list(chat).await else {
            return;
        };
        for container in &containers {
            for (_, secret) in by_name.iter().filter(|(name, _)| {
                container.workspace || container.secrets.iter().any(|n| n == name)
            }) {
                let _ = engine
                    .put_file(
                        &crate::docker::container_name(chat, &container.name),
                        &format!("{}/{}", crate::docker::SECRETS_DIR, secret.meta.name),
                        &secret.value,
                        crate::docker::SECRET_MODE,
                        // The agent reads its secrets itself: they belong to the
                        // workspace's owner when the container is its own.
                        if container.role == crate::docker::ROLE_WORKSPACE {
                            crate::docker::file_owner(&self.store.workspace_dir(chat))
                        } else {
                            None
                        },
                    )
                    .await;
            }
        }
    }
}
