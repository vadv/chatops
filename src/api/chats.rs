//! Chats, their persistent memory, and thread creation.

use std::sync::Arc;

use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    engine::App,
    error::{ApiResult, AppError},
    ids,
    store::{self, ChatMeta},
};

pub async fn list(State(app): State<Arc<App>>) -> Json<Value> {
    Json(json!({ "chats": app.store.list_chats().await }))
}

#[derive(Deserialize, Default)]
pub struct ChatPatch {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub prompt: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    /// `plan` (read-only) or `act`.
    #[serde(default)]
    pub mode: Option<String>,
    /// Tool categories the chat may use.
    #[serde(default)]
    pub categories: Option<Vec<String>>,
}

fn check_policy(app: &App, mode: &str, categories: &[String]) -> Result<(), AppError> {
    if !store::valid_mode(mode) {
        return Err(AppError::bad_request("mode must be `plan` or `act`"));
    }
    for category in categories {
        if !app.tools.known_category(category) {
            return Err(AppError::bad_request(format!(
                "unknown tool category `{category}`"
            )));
        }
    }
    Ok(())
}

async fn require_prompt(app: &App, id: &str) -> Result<(), AppError> {
    match app.store.read_prompt(id).await {
        Ok(_) => Ok(()),
        Err(_) => Err(AppError::bad_request(format!("unknown prompt `{id}`"))),
    }
}

pub async fn create(
    State(app): State<Arc<App>>,
    Json(body): Json<ChatPatch>,
) -> ApiResult<(StatusCode, Json<ChatMeta>)> {
    let prompt = body.prompt.as_deref().unwrap_or("default").to_string();
    require_prompt(&app, &prompt).await?;
    let title = body
        .title
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .unwrap_or("New chat");
    // A new chat starts in plan mode, with every category there is now — recorded
    // explicitly, so categories added later are not granted behind the user's back.
    let mode = body.mode.as_deref().unwrap_or(store::MODE_PLAN).to_string();
    let categories = body.categories.clone().unwrap_or_else(|| {
        app.tools
            .categories()
            .into_iter()
            .map(str::to_string)
            .collect()
    });
    check_policy(&app, &mode, &categories)?;
    let meta = app
        .store
        .create_chat_with(title, &prompt, &mode, categories)
        .await?;
    app.bus.send(json!({ "type": "chat", "data": meta }));
    Ok((StatusCode::CREATED, Json(meta)))
}

pub async fn get(State(app): State<Arc<App>>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    if !ids::is_ulid(&id) {
        return Err(AppError::not_found("chat"));
    }
    let (meta, description) = app.store.read_chat(&id).await?;
    let threads = app.thread_metas(&id).await;
    let memory = app.store.list_memory(&id).await?;
    Ok(Json(json!({
        "id": meta.id,
        "title": meta.title,
        "prompt": meta.prompt,
        "created": meta.created,
        "updated": meta.updated,
        "description": description,
        "threads": threads.iter().map(crate::store::ThreadMeta::public_json).collect::<Vec<_>>(),
        "memory": memory,
    })))
}

pub async fn patch(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    Json(body): Json<ChatPatch>,
) -> ApiResult<Json<ChatMeta>> {
    let (mut meta, mut description) = app.store.read_chat(&id).await?;
    if let Some(t) = body.title {
        meta.title = t.trim().to_string();
    }
    if let Some(p) = body.prompt {
        require_prompt(&app, &p).await?;
        meta.prompt = p;
    }
    if let Some(d) = body.description {
        description = d;
    }
    if body.mode.is_some() || body.categories.is_some() {
        let mode = body.mode.clone().unwrap_or_else(|| meta.mode.clone());
        let categories = body
            .categories
            .clone()
            .unwrap_or_else(|| meta.categories.clone());
        check_policy(&app, &mode, &categories)?;
        meta.mode = mode;
        meta.categories = categories;
    }
    meta.updated = ids::now_rfc3339();
    app.store.write_chat(&meta, &description).await?;
    app.bus.send(json!({ "type": "chat", "data": meta }));
    Ok(Json(meta))
}

pub async fn remove(State(app): State<Arc<App>>, Path(id): Path<String>) -> ApiResult<StatusCode> {
    app.delete_chat(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}

// ---------------------------------------------------------------------------------------
// Memory

#[derive(Deserialize, Default)]
pub struct MemoryQuery {
    #[serde(default)]
    pub path: Option<String>,
}

impl MemoryQuery {
    fn file(&self) -> Option<&str> {
        self.path
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
    }
}

fn need_path(q: &MemoryQuery) -> Result<&str, AppError> {
    q.file()
        .ok_or_else(|| AppError::bad_request("query parameter `path` is required"))
}

/// Without `path`: the file list. With `path`: that file's content.
pub async fn memory_get(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    Query(q): Query<MemoryQuery>,
) -> ApiResult<Json<Value>> {
    match q.file() {
        None => Ok(Json(json!({ "files": app.store.list_memory(&id).await? }))),
        Some(path) => {
            let content = app.store.read_memory(&id, path).await?;
            Ok(Json(json!({ "path": path, "content": content })))
        }
    }
}

/// The request body is the raw file content (`text/plain`).
pub async fn memory_put(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    Query(q): Query<MemoryQuery>,
    content: String,
) -> ApiResult<Json<Value>> {
    let path = need_path(&q)?;
    app.store.write_memory(&id, path, &content).await?;
    app.memory_changed(&id);
    Ok(Json(json!({ "path": path, "size": content.len() })))
}

pub async fn memory_delete(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    Query(q): Query<MemoryQuery>,
) -> ApiResult<StatusCode> {
    let path = need_path(&q)?;
    app.store.delete_memory(&id, path).await?;
    app.memory_changed(&id);
    Ok(StatusCode::NO_CONTENT)
}

// ---------------------------------------------------------------------------------------
// Threads live under their chat

#[derive(Deserialize, Default)]
pub struct NewThread {
    #[serde(default)]
    pub title: Option<String>,
}

pub async fn create_thread(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    Json(body): Json<NewThread>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let handle = app.create_thread(&id, body.title).await?;
    Ok((StatusCode::CREATED, Json(handle.meta_api())))
}
