//! Secrets for the page: a chat's own, and the service's shared ones — list, create,
//! change, look at, remove, generate. The two scopes share every operation; what differs
//! is where the store is and who hears of a change.

use std::sync::Arc;

use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    engine::App,
    error::{ApiResult, AppError},
    ids,
    secrets::{self, Kind, Store},
};

/// What a change touches: one chat, or every chat through the shared store.
enum Scope {
    Chat(String),
    Shared,
}

impl Scope {
    async fn store(&self, app: &App) -> Result<Store, AppError> {
        match self {
            Scope::Chat(id) => {
                if !ids::is_ulid(id) {
                    return Err(AppError::not_found("chat"));
                }
                app.store.read_chat_meta(id).await?;
                app.secrets(id).await
            }
            Scope::Shared => app.shared_secrets().await,
        }
        .map_err(|e| AppError::internal(format!("Secrets are off: {e}")))
    }

    async fn changed(&self, app: &App) {
        match self {
            Scope::Chat(id) => app.secrets_changed(id).await,
            Scope::Shared => app.shared_secrets_changed().await,
        }
    }
}

fn not_found(e: String) -> AppError {
    if e.starts_with("no secret") || e.starts_with("no `") {
        AppError::not_found("secret")
    } else {
        AppError::bad_request(e)
    }
}

/// Names and descriptions — never values — and whether secrets work at all. A chat's
/// list carries the shared ones apart: the agent meets them in every chat.
pub async fn list(State(app): State<Arc<App>>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let store = Scope::Chat(id).store(&app).await?;
    let secrets = store.list().await.map_err(AppError::internal)?;
    // Shared secrets are listed beside the chat's own; without the key there are none to show.
    let shared = match app.shared_secrets().await {
        Ok(store) => store.list().await.ok(),
        Err(_) => None,
    };
    Ok(Json(
        json!({ "secrets": secrets, "shared": shared, "key": app.secrets_status() }),
    ))
}

/// The service's shared secrets, by name and description.
pub async fn shared_list(State(app): State<Arc<App>>) -> ApiResult<Json<Value>> {
    let store = Scope::Shared.store(&app).await?;
    let secrets = store.list().await.map_err(AppError::internal)?;
    Ok(Json(
        json!({ "secrets": secrets, "key": app.secrets_status() }),
    ))
}

#[derive(Deserialize)]
pub struct NewSecret {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    pub value: String,
}

pub async fn create(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    Json(body): Json<NewSecret>,
) -> ApiResult<(StatusCode, Json<secrets::Meta>)> {
    create_in(&app, Scope::Chat(id), body).await
}

pub async fn shared_create(
    State(app): State<Arc<App>>,
    Json(body): Json<NewSecret>,
) -> ApiResult<(StatusCode, Json<secrets::Meta>)> {
    create_in(&app, Scope::Shared, body).await
}

async fn create_in(
    app: &App,
    scope: Scope,
    body: NewSecret,
) -> ApiResult<(StatusCode, Json<secrets::Meta>)> {
    let store = scope.store(app).await?;
    let meta = store
        .write(
            body.name.trim(),
            body.value.as_bytes(),
            body.description.as_deref(),
            false,
        )
        .await
        .map_err(|e| {
            if e.contains("already exists") {
                AppError::conflict("a secret with this name")
            } else {
                AppError::bad_request(e)
            }
        })?;
    scope.changed(app).await;
    Ok((StatusCode::CREATED, Json(meta)))
}

#[derive(Deserialize)]
pub struct SecretPatch {
    #[serde(default)]
    pub description: Option<String>,
    /// A new value; absent keeps the old one.
    #[serde(default)]
    pub value: Option<String>,
}

pub async fn update(
    State(app): State<Arc<App>>,
    Path((id, name)): Path<(String, String)>,
    Json(body): Json<SecretPatch>,
) -> ApiResult<Json<secrets::Meta>> {
    update_in(&app, Scope::Chat(id), &name, body).await
}

pub async fn shared_update(
    State(app): State<Arc<App>>,
    Path(name): Path<String>,
    Json(body): Json<SecretPatch>,
) -> ApiResult<Json<secrets::Meta>> {
    update_in(&app, Scope::Shared, &name, body).await
}

async fn update_in(
    app: &App,
    scope: Scope,
    name: &str,
    body: SecretPatch,
) -> ApiResult<Json<secrets::Meta>> {
    let store = scope.store(app).await?;
    let meta = match body.value {
        Some(value) => store
            .write(name, value.as_bytes(), body.description.as_deref(), true)
            .await
            .map_err(not_found)?,
        None => {
            let current = store.read(name).await.map_err(not_found)?;
            store
                .write(name, &current.value, body.description.as_deref(), true)
                .await
                .map_err(not_found)?
        }
    };
    scope.changed(app).await;
    Ok(Json(meta))
}

/// The value itself, for the operator who asks for it.
pub async fn reveal(
    State(app): State<Arc<App>>,
    Path((id, name)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    reveal_in(&app, Scope::Chat(id), &name).await
}

pub async fn shared_reveal(
    State(app): State<Arc<App>>,
    Path(name): Path<String>,
) -> ApiResult<Json<Value>> {
    reveal_in(&app, Scope::Shared, &name).await
}

async fn reveal_in(app: &App, scope: Scope, name: &str) -> ApiResult<Json<Value>> {
    let store = scope.store(app).await?;
    let secret = store.read(name).await.map_err(not_found)?;
    let text = String::from_utf8(secret.value.clone()).ok();
    Ok(Json(json!({
        "name": secret.meta.name,
        "description": secret.meta.description,
        "value": text,
        // A value that is not text comes as base64, and is named as such.
        "value_base64": text.is_none().then(|| base64(&secret.value)),
    })))
}

pub async fn remove(
    State(app): State<Arc<App>>,
    Path((id, name)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    remove_in(&app, Scope::Chat(id), &name).await
}

pub async fn shared_remove(
    State(app): State<Arc<App>>,
    Path(name): Path<String>,
) -> ApiResult<StatusCode> {
    remove_in(&app, Scope::Shared, &name).await
}

async fn remove_in(app: &App, scope: Scope, name: &str) -> ApiResult<StatusCode> {
    let store = scope.store(app).await?;
    store.delete(name).await.map_err(not_found)?;
    scope.changed(app).await;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub struct Generate {
    pub name: String,
    pub kind: String,
    #[serde(default)]
    pub description: Option<String>,
}

/// Made by the service: the value is never in the browser, only the result of it.
pub async fn generate(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    Json(body): Json<Generate>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    generate_in(&app, Scope::Chat(id), body).await
}

pub async fn shared_generate(
    State(app): State<Arc<App>>,
    Json(body): Json<Generate>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    generate_in(&app, Scope::Shared, body).await
}

async fn generate_in(
    app: &App,
    scope: Scope,
    body: Generate,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let store = scope.store(app).await?;
    let kind = Kind::parse(&body.kind).map_err(AppError::bad_request)?;
    let (value, public) = kind.generate().map_err(AppError::internal)?;
    let meta = store
        .write(body.name.trim(), &value, body.description.as_deref(), false)
        .await
        .map_err(|e| {
            if e.contains("already exists") {
                AppError::conflict("a secret with this name")
            } else {
                AppError::bad_request(e)
            }
        })?;
    scope.changed(app).await;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "secret": meta, "kind": kind.name(), "public": public })),
    ))
}

fn base64(bytes: &[u8]) -> String {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        out.push(A[(n >> 18) as usize & 63] as char);
        out.push(A[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            A[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            A[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}
