//! Admin: bootstrap, model server, settings, keys, system prompts.

use std::sync::Arc;

use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    config::{ProviderPreset, Secret},
    engine::App,
    error::{ApiResult, AppError},
    ids,
    llm::{HttpProvider, LlmError, Provider},
    store::{Prompt, PromptMeta, Store},
};

/// The tool catalog: categories, tools, and which of them only read.
pub async fn tools(State(app): State<Arc<App>>) -> Json<Value> {
    Json(json!({ "categories": app.tools.catalog() }))
}

/// Model ids known to the server, or why they could not be fetched.
async fn probe(app: &App) -> (Vec<String>, Option<String>) {
    let settings = app.settings().await;
    match app.provider(&settings).await {
        Ok(provider) => match provider.models().await {
            Ok(models) => (models, None),
            Err(e) => (vec![], Some(e.message)),
        },
        Err(e) => (vec![], Some(e.message)),
    }
}

/// Everything the page needs on first load, in one round trip.
pub async fn bootstrap(State(app): State<Arc<App>>) -> ApiResult<Json<Value>> {
    let (models, llm_error) = probe(&app).await;
    let chats = app.store.list_chats().await;
    let threads = app.all_thread_apis().await;
    let prompts = app.store.list_prompts().await;
    Ok(Json(json!({
        "settings": app.settings_api().await,
        "chats": chats,
        "threads": threads,
        "prompts": prompts,
        "models": models,
        "llm_error": llm_error,
        "tools": app.tools.catalog(),
        "jobs": app.jobs_api().await,
        "docker": app.docker_status().await,
        "secrets": app.secrets_status(),
    })))
}

pub async fn models(State(app): State<Arc<App>>) -> Json<Value> {
    let (models, error) = probe(&app).await;
    Json(json!({ "models": models, "error": error }))
}

// ---------------------------------------------------------------------------------------
// Settings

pub async fn get_settings(State(app): State<Arc<App>>) -> Json<Value> {
    Json(app.settings_api().await)
}

/// One row of the providers list as the admin form sends it: the whole list comes at
/// once, and a row without a key keeps the stored one for the same name.
#[derive(Deserialize)]
pub struct ProviderPatch {
    pub name: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub model: String,
    /// This model has eyes of its own.
    #[serde(default)]
    pub vision: bool,
    /// A new key: empty removes the stored one, absent keeps it.
    #[serde(default)]
    pub key: Option<String>,
    /// Absent keeps the stored number, so editing a row's name never drops its window.
    #[serde(default)]
    pub context: Option<usize>,
    #[serde(default)]
    pub max_tokens: Option<usize>,
}

#[derive(Deserialize)]
pub struct SettingsPatch {
    #[serde(default)]
    pub llm_url: Option<String>,
    /// A new key for the model server: empty removes the stored one, absent keeps it.
    #[serde(default)]
    pub llm_key: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub context: Option<usize>,
    #[serde(default)]
    pub max_tokens: Option<usize>,
    #[serde(default)]
    pub temperature: Option<f32>,
    /// Replaces the extra params wholesale when present.
    #[serde(default)]
    pub params: Option<Value>,
    /// The model looks at images itself.
    #[serde(default)]
    pub vision: Option<bool>,
    /// Switches the active endpoint to this named provider. The key moves server-side
    /// only — the browser never sees it.
    #[serde(default)]
    pub use_provider: Option<String>,
    /// Replaces the providers list wholesale.
    #[serde(default)]
    pub providers: Option<Vec<ProviderPatch>>,
}

/// The key to send to `url`. One typed into the request wins; the stored one only goes
/// to the endpoint it was saved for, so probing another server never hands it the key.
async fn key_for(app: &App, patch: &SettingsPatch, url: &str) -> Option<String> {
    if let Some(key) = patch
        .llm_key
        .as_deref()
        .map(str::trim)
        .filter(|k| !k.is_empty())
    {
        return Some(key.to_string());
    }
    let settings = app.settings().await;
    (url == settings.llm_url)
        .then(|| app.llm_key(&settings))
        .flatten()
}

/// Try an endpoint as typed, before it is saved: which models does it offer?
pub async fn test_settings(
    State(app): State<Arc<App>>,
    Json(patch): Json<SettingsPatch>,
) -> Json<Value> {
    let url = patch
        .llm_url
        .as_deref()
        .unwrap_or_default()
        .trim()
        .trim_end_matches('/')
        .to_string();
    if url == "mock" {
        return Json(json!({ "models": ["mock:chat"], "error": null, "latency_ms": 0 }));
    }
    let started = std::time::Instant::now();
    let key = key_for(&app, &patch, &url).await;
    let result = match app.client_for(&url).await {
        Ok(client) => HttpProvider::new(url, key, client).models().await,
        Err(e) => Err(LlmError::new(e.message)),
    };
    let latency_ms = started.elapsed().as_millis() as u64;
    match result {
        Ok(models) => Json(json!({ "models": models, "error": null, "latency_ms": latency_ms })),
        Err(e) => Json(json!({ "models": [], "error": e.message, "latency_ms": latency_ms })),
    }
}

pub async fn put_settings(
    State(app): State<Arc<App>>,
    Json(patch): Json<SettingsPatch>,
) -> ApiResult<Json<Value>> {
    let mut settings = app.settings().await;
    if let Some(name) = patch.use_provider.as_deref() {
        let preset = settings
            .providers
            .iter()
            .find(|p| p.name == name.trim())
            .cloned()
            .ok_or_else(|| AppError::bad_request(format!("no such provider: {name}")))?;
        settings.llm_url = preset.url;
        settings.model = preset.model;
        // A preset with a key of its own takes over; one without keeps whatever the
        // operator has in place — a switch never eats a key.
        if preset.key.get().is_some() {
            settings.llm_key = preset.key;
        }
        settings.vision = preset.vision;
        // The window travels with the server it belongs to. Switching from a 1M router to
        // a 256K local model used to leave the chip promising 1M, and the context builder
        // filled towards a number the server would never accept.
        if let Some(c) = preset.context {
            settings.context = c;
        }
        if let Some(m) = preset.max_tokens {
            settings.max_tokens = m;
        }
    }
    if let Some(v) = patch.llm_url {
        settings.llm_url = v;
    }
    if let Some(key) = patch.llm_key {
        settings.llm_key = Secret(Some(key.trim().to_string()).filter(|k| !k.is_empty()));
    }
    if let Some(v) = patch.model {
        settings.model = v;
    }
    if let Some(v) = patch.vision {
        settings.vision = v;
    }
    if let Some(v) = patch.context {
        settings.context = v;
    }
    if let Some(v) = patch.max_tokens {
        settings.max_tokens = v;
    }
    if let Some(v) = patch.temperature {
        settings.temperature = v;
    }
    if let Some(Value::Object(params)) = patch.params {
        settings.params = params.into_iter().collect();
    }
    if let Some(rows) = patch.providers {
        let old = std::mem::take(&mut settings.providers);
        settings.providers = rows
            .into_iter()
            .map(|r| {
                let name = r.name.trim().to_string();
                // A key and a window belong to a server, not to a label. The browser never
                // holds the key, so a rename always arrives without one: match the previous row
                // by name, and when the name is new, the same endpoint and model is the same
                // server — its key and window stay with it.
                let stored = old.iter().find(|o| o.name == name).or_else(|| {
                    let url = r.url.trim().trim_end_matches('/');
                    let model = r.model.trim();
                    if url.is_empty() && model.is_empty() {
                        return None;
                    }
                    old.iter().find(|o| o.url == url && o.model == model)
                });
                let key = match r.key {
                    Some(k) => Secret(Some(k.trim().to_string()).filter(|k| !k.is_empty())),
                    None => stored.map(|o| o.key.clone()).unwrap_or_default(),
                };
                ProviderPreset {
                    name,
                    url: r.url,
                    key,
                    model: r.model,
                    vision: r.vision,
                    context: r.context.or_else(|| stored.and_then(|s| s.context)),
                    max_tokens: r.max_tokens.or_else(|| stored.and_then(|s| s.max_tokens)),
                }
            })
            .collect();
    }
    settings.normalize();
    if !settings.is_mock() && settings.model.is_empty() {
        return Err(AppError::bad_request(
            "model is required unless the endpoint is `mock`",
        ));
    }
    app.save_settings(settings.clone()).await?;
    Ok(Json(app.settings_api().await))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn patch(url: Option<&str>, key: Option<&str>) -> SettingsPatch {
        SettingsPatch {
            llm_url: url.map(str::to_string),
            llm_key: key.map(str::to_string),
            model: None,
            context: None,
            max_tokens: None,
            temperature: None,
            params: None,
            vision: None,
            use_provider: None,
            providers: None,
        }
    }

    #[tokio::test]
    async fn switching_providers_moves_the_key_server_side_and_shows_only_hints() {
        let dir = tempfile::tempdir().unwrap();
        let app = App::for_tests(dir.path()).await;
        let mut settings = app.settings().await;
        settings.providers = vec![
            ProviderPreset {
                name: "router".into(),
                url: "https://router.example/v1".into(),
                key: Secret(Some("sk-router-4f2b50".into())),
                model: "glm-5.3".into(),
                vision: true,
                context: None,
                max_tokens: None,
            },
            ProviderPreset {
                name: "local".into(),
                url: "http://127.0.0.1:11434/v1".into(),
                key: Secret(None),
                model: "llama3".into(),
                vision: false,
                context: None,
                max_tokens: None,
            },
        ];
        app.save_settings(settings).await.unwrap();

        // The operator has a key in place already: no switch may eat it.
        let with_key = patch(None, Some("sk-router-4f2b50"));
        let _ = put_settings(State(app.clone()), Json(with_key))
            .await
            .unwrap();

        let mut switch = patch(None, None);
        switch.use_provider = Some("local".into());
        let _ = put_settings(State(app.clone()), Json(switch))
            .await
            .unwrap();
        let saved = app.settings().await;
        assert_eq!(saved.llm_url, "http://127.0.0.1:11434/v1");
        assert_eq!(saved.model, "llama3");
        // The local preset has no key of its own: whatever is in place stays put.
        assert_eq!(app.llm_key(&saved).as_deref(), Some("sk-router-4f2b50"));
        assert!(!saved.vision);

        // Switching back keeps the key in place — it never left the file.
        let mut back = patch(None, None);
        back.use_provider = Some("router".into());
        let _ = put_settings(State(app.clone()), Json(back)).await.unwrap();
        let saved = app.settings().await;
        assert_eq!(saved.llm_url, "https://router.example/v1");
        assert_eq!(app.llm_key(&saved).as_deref(), Some("sk-router-4f2b50"));
        assert!(saved.vision, "the vision flag travels with the preset");

        let shown = app.settings_api().await.to_string();
        assert!(shown.contains(r#""key_hint":"…2b50""#), "{shown}");
        assert!(!shown.contains("sk-router-4f2b50"), "{shown}");
    }

    /// Which server is active decides how much context the agent assembles, so the
    /// window has to travel with the preset. Switching from a 1M router to a 256K local
    /// model used to leave the composer promising 1M, and the context builder filled
    /// towards a number the server would never accept.
    #[tokio::test]
    async fn rewriting_the_provider_rows_without_a_key_keeps_the_stored_one() {
        let dir = tempfile::tempdir().unwrap();
        let app = App::for_tests(dir.path()).await;
        let mut settings = app.settings().await;
        settings.providers = vec![ProviderPreset {
            name: "local".into(),
            url: "http://192.168.0.10:8080/v1".into(),
            key: Secret(Some("sk-local-3348".into())),
            model: "qwen".into(),
            vision: true,
            context: None,
            max_tokens: None,
        }];
        app.save_settings(settings).await.unwrap();

        // The operator edits the row's numbers and saves. No key in the payload.
        let mut p = patch(None, None);
        p.providers = Some(vec![ProviderPatch {
            name: "local".into(),
            url: "http://192.168.0.10:8080/v1".into(),
            model: "qwen".into(),
            vision: true,
            key: None,
            context: Some(262_144),
            max_tokens: Some(32_768),
        }]);
        let _ = put_settings(State(app.clone()), Json(p)).await.unwrap();
        let shown = app.settings_api().await;
        let preset = &shown["providers"][0];
        assert_eq!(preset["context"], 262_144);
        assert_eq!(
            preset["key_hint"],
            serde_json::json!("…3348"),
            "saving a row without a key must not eat the stored one: {shown}"
        );
    }

    /// Renaming a preset is a label change, not a new server. The browser never holds the
    /// key, so a rename always arrives without one, and matching the previous row by the new
    /// name found nothing — the save then wiped the stored key and the window with it.
    #[tokio::test]
    async fn renaming_a_provider_keeps_its_key_and_window() {
        let dir = tempfile::tempdir().unwrap();
        let app = App::for_tests(dir.path()).await;
        let mut settings = app.settings().await;
        settings.providers = vec![ProviderPreset {
            name: "old name".into(),
            url: "http://192.168.0.10:8080/v1".into(),
            key: Secret(Some("sk-local-3348".into())),
            model: "qwen".into(),
            vision: true,
            context: Some(262_144),
            max_tokens: Some(32_768),
        }];
        app.save_settings(settings).await.unwrap();

        let mut p = patch(None, None);
        p.providers = Some(vec![ProviderPatch {
            name: "new name".into(),
            url: "http://192.168.0.10:8080/v1".into(),
            model: "qwen".into(),
            vision: true,
            key: None,
            context: None,
            max_tokens: None,
        }]);
        let _ = put_settings(State(app.clone()), Json(p)).await.unwrap();

        let shown = app.settings_api().await;
        let preset = &shown["providers"][0];
        assert_eq!(preset["name"], "new name");
        assert_eq!(
            preset["key_hint"],
            serde_json::json!("…3348"),
            "a rename must not disarm the preset: {shown}"
        );
        assert_eq!(preset["context"], 262_144, "and must not drop its window");
        assert_eq!(preset["max_tokens"], 32_768);
    }

    #[tokio::test]
    async fn switching_a_provider_carries_its_window_and_never_invents_one() {
        let dir = tempfile::tempdir().unwrap();
        let app = App::for_tests(dir.path()).await;
        let mut settings = app.settings().await;
        settings.llm_url = "https://router.example/v1".into();
        settings.context = 1_048_576;
        settings.max_tokens = 131_072;
        settings.providers = vec![
            ProviderPreset {
                name: "big".into(),
                url: "https://router.example/v1".into(),
                key: Secret(None),
                model: "glm".into(),
                vision: false,
                context: None,
                max_tokens: None,
            },
            ProviderPreset {
                name: "local".into(),
                url: "http://192.168.0.10:8080/v1".into(),
                key: Secret(None),
                model: "qwen".into(),
                vision: true,
                context: Some(262_144),
                max_tokens: Some(32_768),
            },
        ];
        app.save_settings(settings).await.unwrap();

        let mut to_local = patch(None, None);
        to_local.use_provider = Some("local".into());
        let _ = put_settings(State(app.clone()), Json(to_local))
            .await
            .unwrap();
        let saved = app.settings().await;
        assert_eq!(saved.context, 262_144, "the window belongs to the server");
        assert_eq!(saved.max_tokens, 32_768);

        // Back to a preset that knows nothing about its window: the operator's numbers
        // stay where they are rather than being reset to a default nobody asked for.
        let mut to_big = patch(None, None);
        to_big.use_provider = Some("big".into());
        let _ = put_settings(State(app.clone()), Json(to_big))
            .await
            .unwrap();
        assert_eq!(
            app.settings().await.context,
            262_144,
            "a preset with no known window leaves the number alone"
        );
    }

    #[tokio::test]
    async fn the_stored_key_stays_with_its_endpoint_and_out_of_the_api() {
        let dir = tempfile::tempdir().unwrap();
        let app = App::for_tests(dir.path()).await;
        let mut settings = app.settings().await;
        settings.llm_url = "https://router.example/v1".into();
        settings.llm_key = Secret(Some("sk-router-4f2b50".into()));
        app.save_settings(settings).await.unwrap();

        let shown = app.settings_api().await.to_string();
        assert!(shown.contains(r#""llm_key_hint":"…2b50""#), "{shown}");
        assert!(
            !shown.contains("4f2b50"),
            "the key never reaches a browser: {shown}"
        );

        let same = "https://router.example/v1";
        assert_eq!(
            key_for(&app, &patch(Some(same), None), same)
                .await
                .as_deref(),
            Some("sk-router-4f2b50")
        );
        assert_eq!(
            key_for(&app, &patch(None, None), same).await.as_deref(),
            Some("sk-router-4f2b50")
        );
        assert_eq!(
            key_for(
                &app,
                &patch(Some("https://other.example/v1"), None),
                "https://other.example/v1"
            )
            .await,
            None,
            "another endpoint is probed without the stored key"
        );
        assert_eq!(
            key_for(
                &app,
                &patch(Some("https://other.example/v1"), Some(" sk-new ")),
                "https://other.example/v1"
            )
            .await
            .as_deref(),
            Some("sk-new"),
            "a typed key goes where it was typed for"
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
