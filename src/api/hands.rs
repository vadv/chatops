//! The hands of a chat as the page drives them: its containers and the files of its
//! workspace. The model has tools for the same things; these are for the operator.

use std::sync::Arc;

use axum::{
    Json,
    extract::{Path, Query, RawQuery, State},
    http::StatusCode,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    engine::App,
    error::{ApiResult, AppError},
    ids,
    workspace::MAX_WRITE,
};

async fn need_chat(app: &App, id: &str) -> Result<(), AppError> {
    if !ids::is_ulid(id) {
        return Err(AppError::not_found("chat"));
    }
    app.store.read_chat_meta(id).await.map(|_| ())
}

pub(crate) fn engine_error(e: String) -> AppError {
    AppError::internal(format!("Docker is not reachable: {e}"))
}

fn changed(app: &App, chat: &str) {
    app.bus
        .send(json!({ "type": "containers", "data": { "chat": chat, "action": "changed" } }));
}

/// The chat's containers right now, and whether the engine is there at all.
pub async fn containers(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    need_chat(&app, &id).await?;
    let engine = app.docker_status().await;
    let list = if engine["ok"] == true {
        app.containers(&id).await.unwrap_or_default()
    } else {
        vec![]
    };
    Ok(Json(json!({ "containers": list, "engine": engine })))
}

pub async fn logs(
    State(app): State<Arc<App>>,
    Path((id, name)): Path<(String, String)>,
    Query(q): Query<LogsQuery>,
) -> ApiResult<Json<Value>> {
    need_chat(&app, &id).await?;
    let engine = app.engine().await.map_err(engine_error)?;
    let logs = engine
        .logs(&id, &name, q.tail.unwrap_or(200).clamp(1, 5000) as u32)
        .await
        .map_err(engine_error)?;
    Ok(Json(json!({ "name": name, "logs": logs })))
}

#[derive(Deserialize, Default)]
pub struct LogsQuery {
    pub tail: Option<u64>,
}

/// The engine does the work; the page only asks.
macro_rules! action {
    ($name:ident, $call:ident) => {
        pub async fn $name(
            State(app): State<Arc<App>>,
            Path((id, name)): Path<(String, String)>,
        ) -> ApiResult<StatusCode> {
            need_chat(&app, &id).await?;
            app.engine()
                .await
                .map_err(engine_error)?
                .$call(&id, &name)
                .await
                .map_err(engine_error)?;
            changed(&app, &id);
            Ok(StatusCode::NO_CONTENT)
        }
    };
}

action!(stop, stop);
action!(start, start);
action!(remove, remove);

// ---------------------------------------------------------------------------------------
// Workspace files

/// The whole listing of the chat's workspace.
pub async fn workspace(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    need_chat(&app, &id).await?;
    let ws = app.store.workspace(&id);
    let exists = ws.root().is_dir();
    let entries = if exists {
        ws.list().await.map_err(AppError::internal)?
    } else {
        vec![]
    };
    Ok(Json(json!({ "entries": entries, "exists": exists })))
}

#[derive(Deserialize, Default)]
pub struct FileQuery {
    pub path: Option<String>,
}

fn need_path(q: &FileQuery) -> Result<&str, AppError> {
    q.path
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .ok_or_else(|| AppError::bad_request("query parameter `path` is required"))
}

pub async fn file_get(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    Query(q): Query<FileQuery>,
) -> ApiResult<Json<Value>> {
    need_chat(&app, &id).await?;
    let path = need_path(&q)?;
    let ws = app.store.workspace(&id);
    let view = ws.read(path, 1, 100_000).await.map_err(|e| {
        // Not there (even through a missing folder) is a 404: the page opens a new,
        // empty file on it; anything else is a real error.
        if e.starts_with("no `") {
            AppError::not_found(format!("`{path}`"))
        } else {
            AppError::bad_request(e)
        }
    })?;
    if view.binary {
        return Ok(Json(json!({ "path": view.path, "binary": true })));
    }
    Ok(Json(
        json!({ "path": view.path, "binary": false, "content": view.text }),
    ))
}

pub async fn file_delete(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    Query(q): Query<FileQuery>,
) -> ApiResult<StatusCode> {
    need_chat(&app, &id).await?;
    let path = need_path(&q)?;
    let ws = app.store.workspace(&id);
    let (full, _) = ws
        .resolve(path, false)
        .await
        .map_err(AppError::bad_request)?;
    match tokio::fs::remove_file(&full).await {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(AppError::not_found("file"));
        }
        Err(e) => return Err(e.into()),
    }
    app.memory_changed(&id);
    Ok(StatusCode::NO_CONTENT)
}

/// The query string by hand: a formulation travels as a repeated `q`, which the
/// standard form deserializer cannot deliver as a list.
#[derive(Default)]
pub struct SearchQuery {
    queries: Vec<String>,
    path: Option<String>,
    kind: Option<String>,
    since: Option<String>,
    sort: Option<String>,
    limit: Option<u64>,
}

impl SearchQuery {
    fn parse(raw: &str) -> Result<Self, AppError> {
        let mut q = SearchQuery::default();
        for pair in raw.split('&').filter(|p| !p.is_empty()) {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            let value = percent_decode(value)?;
            match name {
                "q" => q.queries.push(value),
                "path" => q.path = Some(value),
                "kind" => q.kind = Some(value),
                "since" => q.since = Some(value),
                "sort" => q.sort = Some(value),
                "limit" => q.limit = value.parse().ok(),
                _ => {}
            }
        }
        Ok(q)
    }
}

/// `a%20b+c` → `a b c`.
fn percent_decode(text: &str) -> Result<String, AppError> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3])
                    .ok()
                    .and_then(|h| u8::from_str_radix(h, 16).ok());
                match hex {
                    Some(byte) => {
                        out.push(byte);
                        i += 3;
                        continue;
                    }
                    None => {
                        return Err(AppError::bad_request(
                            "query parameter has a broken % escape",
                        ));
                    }
                }
            }
            byte => out.push(byte),
        }
        i += 1;
    }
    String::from_utf8(out).map_err(|_| AppError::bad_request("query parameter is not UTF-8"))
}

/// Ranked search over the chat's workspace, the same the model has.
pub async fn search(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    RawQuery(raw): RawQuery,
) -> ApiResult<Json<Value>> {
    need_chat(&app, &id).await?;
    let q = SearchQuery::parse(raw.as_deref().unwrap_or_default())?;
    let since = match q.since.as_deref() {
        Some(text) => Some(crate::search::parse_since(text).map_err(AppError::bad_request)?),
        None => None,
    };
    let ask = crate::search::Ask {
        queries: q
            .queries
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .take(5)
            .collect(),
        path: q.path.filter(|p| !p.trim().is_empty()),
        kind: q.kind.filter(|k| !k.trim().is_empty()),
        since,
        recent: q.sort.as_deref() == Some("recent"),
        limit: q.limit.unwrap_or(8).clamp(1, 30) as usize,
    };
    if ask.queries.is_empty() {
        return Err(AppError::bad_request("give at least one `q`"));
    }
    let results = crate::search::run(&app, &id, ask).await;
    Ok(Json(
        serde_json::to_value(results).map_err(|e| AppError::internal(e.to_string()))?,
    ))
}

/// A file the operator attaches to the chat: raw bytes under `attachments/`, where the
/// agent is told to look. `?name=` names it; the body is the file.
pub async fn file_upload(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    Query(q): Query<UploadQuery>,
    bytes: axum::body::Bytes,
) -> ApiResult<Json<Value>> {
    need_chat(&app, &id).await?;
    let name = q
        .name
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .ok_or_else(|| AppError::bad_request("query parameter `name` is required"))?;
    // Only the file's own name: no path, no way out of the folder.
    let name = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let name: String = name.chars().filter(|c| !c.is_control()).take(120).collect();
    if name.is_empty() || name == "." || name == ".." {
        return Err(AppError::bad_request("that is not a file name"));
    }
    let ws = app.store.workspace(&id);
    ws.ensure().await.map_err(AppError::internal)?;
    let written = ws
        .write_bytes(&format!("attachments/{name}"), &bytes, true, false)
        .await
        .map_err(AppError::bad_request)?;
    app.memory_changed(&id);
    Ok(Json(json!({ "path": written.path, "size": written.size })))
}

#[derive(Deserialize, Default)]
pub struct UploadQuery {
    pub name: Option<String>,
}

/// A file's bytes as they are: to download, or to look at something that is not text.
pub async fn file_raw(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    Query(q): Query<FileQuery>,
) -> ApiResult<impl axum::response::IntoResponse> {
    need_chat(&app, &id).await?;
    let path = need_path(&q)?;
    let (_, bytes) = app
        .store
        .workspace(&id)
        .bytes(path)
        .await
        .map_err(AppError::bad_request)?;
    let mime = mime_guess::from_path(path)
        .first()
        .unwrap_or(mime_guess::mime::APPLICATION_OCTET_STREAM);
    Ok((
        [(axum::http::header::CONTENT_TYPE, mime.to_string())],
        bytes,
    ))
}

/// The request body is the whole file (`text/plain`).
pub async fn file_put(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    Query(q): Query<FileQuery>,
    content: String,
) -> ApiResult<Json<Value>> {
    need_chat(&app, &id).await?;
    let path = need_path(&q)?;
    if content.len() > MAX_WRITE {
        return Err(AppError::bad_request(format!(
            "file is over {} KiB",
            MAX_WRITE >> 10
        )));
    }
    let ws = app.store.workspace(&id);
    ws.ensure().await.map_err(AppError::internal)?;
    let written = ws
        .write(path, &content, true)
        .await
        .map_err(AppError::bad_request)?;
    app.memory_changed(&id);
    Ok(Json(
        json!({ "path": written.path, "size": written.size, "md5": written.md5 }),
    ))
}
