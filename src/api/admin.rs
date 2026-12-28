//! Admin: bootstrap, model providers, access keys, system prompts.

use std::{collections::BTreeMap, sync::Arc};

use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    config::Secret,
    engine::App,
    error::{ApiResult, AppError},
    ids,
    providers::{Provider, ProviderConfig},
    store::{Prompt, PromptMeta, Store},
};

/// The tool catalog: categories, tools, and which of them only read.
pub async fn tools(State(app): State<Arc<App>>) -> Json<Value> {
    Json(json!({ "categories": app.tools.catalog() }))
}

/// Everything the page needs on first load, in one round trip. The provider list goes out as
/// it is saved; asking a server which models it runs is a deliberate action in the admin form,
/// not something every page load does to a server the operator may not be using at all.
pub async fn bootstrap(State(app): State<Arc<App>>) -> ApiResult<Json<Value>> {
    let chats = app.store.list_chats().await;
    let threads = app.all_thread_apis().await;
    let prompts = app.store.list_prompts().await;
    Ok(Json(json!({
        "providers": app.providers_api().await,
        "chats": chats,
        "threads": threads,
        "prompts": prompts,
        "tools": app.tools.catalog(),
        "jobs": app.jobs_api().await,
        "docker": app.docker_status().await,
        "secrets": app.secrets_status(),
    })))
}

// ---------------------------------------------------------------------------------------
// Providers

/// One provider as the admin form sends it. Every save carries the whole list, so a row that
/// is missing from it is a row the operator removed.
#[derive(Deserialize)]
pub struct ProviderPatch {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub base_url: String,
    /// Absent keeps the stored key — a browser that never saw one cannot send it back. An empty
    /// string is the operator saying remove it.
    pub key: Option<String>,
    /// A clone names the row it was copied from: its key is that row's. Only a row that names
    /// no key consults it.
    #[serde(default)]
    pub inherit_from: Option<String>,
    /// The name under which this row was last saved. A key belongs to a row, not to a URL:
    /// two rows may share a server and hold different keys, so only the row's own name can
    /// say which key it keeps.
    #[serde(default)]
    pub previous_name: Option<String>,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub context_window: usize,
    #[serde(default)]
    pub max_output_tokens: usize,
    #[serde(default)]
    pub temperature: Option<f32>,
    /// Replaces the extra body params wholesale when present.
    #[serde(default)]
    pub extra_body: Option<BTreeMap<String, Value>>,
    /// This model looks at images itself.
    #[serde(default)]
    pub images: bool,
    /// Trailing volatile tail + clock (prefix-cache servers). Off folds them into a per-turn head.
    #[serde(default = "crate::providers::default_true")]
    pub volatile_tail: bool,
    /// The built-in model that answers without a server.
    #[serde(default)]
    pub mock: bool,
}

#[derive(Deserialize)]
pub struct ProvidersPatch {
    /// The provider a thread with no choice of its own asks. Empty means none.
    #[serde(default)]
    pub default: Option<String>,
    pub providers: Vec<ProviderPatch>,
}

impl ProviderPatch {
    /// A form row becomes a provider, keeping the key it already holds.
    ///
    /// A key is found by the row's name, never by its URL: two rows may serve the same server
    /// with different keys. A row that names no key inherits one only from a row it identifies
    /// by name — its copy source, or itself under `previous_name` — and only while that row's
    /// URL is still the submitted one. The URL is a guard, not a lookup: a key must not be sent
    /// to a host it was never saved for. The browser never holds a key, so this is the only
    /// place one survives an edit.
    fn into_provider(self, stored: &ProviderConfig) -> Provider {
        // `validate` trims the trailing slash on save; do it here too, so a URL typed with one
        // still matches the stored row it was saved under.
        let base_url = self.base_url.trim().trim_end_matches('/').to_string();
        let name = self.name.trim().to_string();
        let api_key = match self.key {
            Some(key) => {
                let key = key.trim();
                Secret((!key.is_empty()).then(|| key.to_string()))
            }
            None => {
                let by_name = |n: &str| {
                    stored
                        .find(n)
                        .filter(|p| p.base_url == base_url)
                        .map(|p| p.api_key.clone())
                };
                self.inherit_from
                    .as_deref()
                    .map(str::trim)
                    .filter(|n| !n.is_empty())
                    .and_then(by_name)
                    .or_else(|| {
                        self.previous_name
                            .as_deref()
                            .map(str::trim)
                            .filter(|n| !n.is_empty())
                            .and_then(by_name)
                    })
                    .unwrap_or_default()
            }
        };
        Provider {
            name,
            base_url: base_url.clone(),
            api_key,
            model: self.model.trim().to_string(),
            context_window: self.context_window,
            max_output_tokens: self.max_output_tokens,
            temperature: self.temperature.unwrap_or(1.0),
            extra_body: self.extra_body.unwrap_or_default(),
            images: self.images,
            volatile_tail: self.volatile_tail,
            mock: self.mock,
        }
    }
}

pub async fn get_providers(State(app): State<Arc<App>>) -> Json<Value> {
    Json(app.providers_api().await)
}

/// Replace the whole provider config. The store validates before it writes, so a bad row is
/// refused with the reason rather than clamped into silence.
pub async fn put_providers(
    State(app): State<Arc<App>>,
    Json(patch): Json<ProvidersPatch>,
) -> ApiResult<Json<Value>> {
    let stored = app.providers().await;
    let config = ProviderConfig {
        default: patch
            .default
            .map(|d| d.trim().to_string())
            .unwrap_or_default(),
        providers: patch
            .providers
            .into_iter()
            .map(|row| row.into_provider(&stored))
            .collect(),
    };
    app.save_providers(config).await?;
    Ok(Json(app.providers_api().await))
}

/// Ask one server which models it runs, with the key that belongs to it. Both the list and the
/// server's own reason are answers the form needs, so neither is an HTTP failure.
pub async fn test_provider(
    State(app): State<Arc<App>>,
    Json(row): Json<ProviderPatch>,
) -> Json<Value> {
    let provider = row.into_provider(&app.providers().await);
    if let Err(reason) = provider.validate() {
        return Json(json!({ "models": [], "error": reason }));
    }
    if provider.mock {
        return Json(json!({ "models": ["mock:chat"], "error": Value::Null }));
    }
    match app.model(&provider).models().await {
        Ok(models) => Json(json!({ "models": models, "error": Value::Null })),
        Err(e) => Json(json!({ "models": [], "error": e.message })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(name: &str, base_url: &str, key: Option<&str>) -> ProviderPatch {
        ProviderPatch {
            name: name.into(),
            base_url: base_url.into(),
            key: key.map(str::to_string),
            inherit_from: None,
            previous_name: None,
            model: "glm-5.3".into(),
            context_window: 200_000,
            max_output_tokens: 8_192,
            temperature: None,
            extra_body: None,
            images: false,
            volatile_tail: true,
            mock: false,
        }
    }

    fn provider(name: &str, base_url: &str, key: &str) -> Provider {
        Provider {
            name: name.into(),
            base_url: base_url.into(),
            api_key: Secret(Some(key.into())),
            model: "glm-5.3".into(),
            context_window: 200_000,
            max_output_tokens: 8_192,
            temperature: 1.0,
            extra_body: BTreeMap::new(),
            images: false,
            volatile_tail: true,
            mock: false,
        }
    }

    fn stored() -> ProviderConfig {
        ProviderConfig {
            default: String::new(),
            providers: vec![provider(
                "home",
                "https://home.example/v1",
                "sk-home-4f2b50",
            )],
        }
    }

    /// A key is saved once and never shown, so an edit that does not name a new one has to keep
    /// it — identified by the row's previous name, whatever the row is called now. A row that
    /// identifies itself by nothing inherits nothing: the URL alone never names a key.
    #[test]
    fn a_row_keeps_its_key_under_its_previous_name() {
        let mut renamed = row("home-office", "https://home.example/v1", None);
        renamed.previous_name = Some("home".into());
        assert_eq!(
            renamed.into_provider(&stored()).api_key.get(),
            Some("sk-home-4f2b50")
        );

        // No previous name: a fresh row on a known URL still gets no key.
        let fresh = row("new", "https://home.example/v1", None).into_provider(&stored());
        assert_eq!(fresh.api_key.get(), None);
    }

    /// Two rows on one server with different keys: an edit of the second row must keep its own
    /// key, not take the first row's — the hint the form shows is the row's own, so using
    /// another row's key is how a correct key comes back as a 401.
    #[test]
    fn a_second_row_on_the_same_url_keeps_its_own_key() {
        let stored = ProviderConfig {
            default: String::new(),
            providers: vec![
                provider("first", "https://shared.example/v1", "sk-first-1111"),
                provider("second", "https://shared.example/v1", "sk-second-2222"),
            ],
        };
        let mut edited = row("second", "https://shared.example/v1", None);
        edited.previous_name = Some("second".into());
        assert_eq!(
            edited.into_provider(&stored).api_key.get(),
            Some("sk-second-2222")
        );
    }

    /// A clone inherits from the row it was copied from, not from the first row on its URL.
    #[test]
    fn a_clone_inherits_from_its_source_not_the_first_row_on_the_url() {
        let stored = ProviderConfig {
            default: String::new(),
            providers: vec![
                provider("first", "https://shared.example/v1", "sk-first-1111"),
                provider("second", "https://shared.example/v1", "sk-second-2222"),
            ],
        };
        let mut clone = row("second copy", "https://shared.example/v1", None);
        clone.inherit_from = Some("second".into());
        assert_eq!(
            clone.into_provider(&stored).api_key.get(),
            Some("sk-second-2222")
        );
    }

    /// A key is not sent to a host it was never saved for: naming a stored row at a different
    /// URL inherits nothing, whether the name comes from an edit or from a clone. The operator
    /// types a key for the new host instead.
    #[test]
    fn a_key_does_not_follow_its_row_to_another_host() {
        let mut renamed = row("home", "https://elsewhere.example/v1", None);
        renamed.previous_name = Some("home".into());
        assert_eq!(renamed.into_provider(&stored()).api_key.get(), None);

        let mut clone = row("home copy", "https://elsewhere.example/v1", None);
        clone.inherit_from = Some("home".into());
        assert_eq!(clone.into_provider(&stored()).api_key.get(), None);
    }

    /// A URL typed with a trailing slash still matches the stored row, so both identity fields
    /// keep their key through it — the guard compares, it must not reject on formatting.
    #[test]
    fn a_trailing_slash_still_matches_the_stored_row() {
        let stored = ProviderConfig {
            default: String::new(),
            providers: vec![provider(
                "second",
                "https://shared.example/v1",
                "sk-second-2222",
            )],
        };
        let mut renamed = row("second renamed", "https://shared.example/v1/", None);
        renamed.previous_name = Some("second".into());
        assert_eq!(
            renamed.into_provider(&stored).api_key.get(),
            Some("sk-second-2222")
        );

        let mut clone = row("second copy", "https://shared.example/v1/", None);
        clone.inherit_from = Some("second".into());
        assert_eq!(
            clone.into_provider(&stored).api_key.get(),
            Some("sk-second-2222")
        );
    }

    /// What the operator typed wins; an empty field is a removal, not a no-op.
    #[test]
    fn a_typed_key_replaces_the_stored_one_and_an_empty_one_removes_it() {
        let replaced =
            row("home", "https://home.example/v1", Some("sk-new-9e7d2c")).into_provider(&stored());
        assert_eq!(replaced.api_key.get(), Some("sk-new-9e7d2c"));

        let cleared = row("home", "https://home.example/v1", Some("")).into_provider(&stored());
        assert_eq!(cleared.api_key.get(), None);
    }

    /// The encrypted file is the only copy of a key, so everything that leaves the process has
    /// to let an operator recognise it and never copy it.
    #[tokio::test]
    async fn the_api_shows_a_hint_and_never_a_key() {
        let dir = tempfile::tempdir().unwrap();
        let app = App::for_tests(dir.path()).await;
        let mut config = app.providers().await;
        config.providers.push(provider(
            "home",
            "https://home.example/v1",
            "sk-home-4f2b50",
        ));
        config.default = "home".into();
        app.save_providers(config).await.unwrap();

        let shown = app.providers_api().await;
        assert_eq!(shown["default"], json!("home"));
        assert_eq!(shown["providers"][1]["key_hint"], json!("…2b50"));
        assert!(
            shown["providers"][1].get("api_key").is_none(),
            "the API carries a key: {}",
            shown["providers"][1]
        );
        assert!(
            !shown.to_string().contains("sk-home"),
            "a key leaked into the provider list"
        );
    }
}

// ---------------------------------------------------------------------------------------
// Keys

pub async fn list_keys(State(app): State<Arc<App>>) -> Json<Value> {
    let (file, env) = app.keys.list();
    let keys: Vec<Value> = file
        .into_iter()
        .map(|key| json!({ "key": key, "source": "file" }))
        .chain(
            env.into_iter()
                .map(|key| json!({ "key": key, "source": "env" })),
        )
        .collect();
    Json(json!({ "keys": keys }))
}

#[derive(Deserialize, Default)]
pub struct NewKey {
    #[serde(default)]
    pub key: Option<String>,
}

pub async fn add_key(
    State(app): State<Arc<App>>,
    body: Option<Json<NewKey>>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let key = app.keys.add(body.and_then(|Json(b)| b.key))?;
    Ok((StatusCode::CREATED, Json(json!({ "key": key }))))
}

pub async fn remove_key(
    State(app): State<Arc<App>>,
    Path(key): Path<String>,
) -> ApiResult<StatusCode> {
    app.keys.remove(&key)?;
    Ok(StatusCode::NO_CONTENT)
}

// ---------------------------------------------------------------------------------------
// System prompts

fn prompt_json(prompt: &Prompt) -> Value {
    json!({
        "id": prompt.meta.id,
        "title": prompt.meta.title,
        "description": prompt.meta.description,
        "updated": prompt.meta.updated,
        "body": prompt.body,
    })
}

fn announce(app: &App) {
    app.bus.send(json!({ "type": "prompts", "data": {} }));
}

pub async fn list_prompts(State(app): State<Arc<App>>) -> Json<Value> {
    Json(json!({ "prompts": app.store.list_prompts().await }))
}

pub async fn get_prompt(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let prompt = app.store.read_prompt(&id).await?;
    Ok(Json(prompt_json(&prompt)))
}

#[derive(Deserialize, Default)]
pub struct PromptBody {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub body: Option<String>,
}

pub async fn create_prompt(
    State(app): State<Arc<App>>,
    Json(b): Json<PromptBody>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let id =
        b.id.filter(|id| Store::valid_prompt_id(id))
            .ok_or_else(|| {
                AppError::bad_request("field `id` is required: 1-64 chars of a-z 0-9 - _")
            })?;
    if app.store.read_prompt(&id).await.is_ok() {
        return Err(AppError::conflict("a prompt with this id already exists"));
    }
    let prompt = Prompt {
        meta: PromptMeta {
            id: id.clone(),
            title: b.title.unwrap_or_else(|| id.clone()),
            description: b.description.unwrap_or_default(),
            updated: ids::now_rfc3339(),
        },
        body: b.body.unwrap_or_default(),
    };
    app.store.write_prompt(&prompt.meta, &prompt.body).await?;
    announce(&app);
    Ok((StatusCode::CREATED, Json(prompt_json(&prompt))))
}

pub async fn update_prompt(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    Json(b): Json<PromptBody>,
) -> ApiResult<Json<Value>> {
    let mut prompt = app.store.read_prompt(&id).await?;
    if let Some(t) = b.title {
        prompt.meta.title = t;
    }
    if let Some(d) = b.description {
        prompt.meta.description = d;
    }
    if let Some(body) = b.body {
        prompt.body = body;
    }
    prompt.meta.updated = ids::now_rfc3339();
    app.store.write_prompt(&prompt.meta, &prompt.body).await?;
    announce(&app);
    Ok(Json(prompt_json(&prompt)))
}

pub async fn delete_prompt(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    app.store.delete_prompt(&id).await?;
    announce(&app);
    Ok(StatusCode::NO_CONTENT)
}
