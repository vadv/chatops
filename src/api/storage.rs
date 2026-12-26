//! What is costing disk: the trash and the files the operator dragged into chats.
//!
//! Deleting happens only when a route asks for it; the service never drops anything by itself.

use std::sync::Arc;

use axum::{Json, extract::Path, extract::State};
use serde_json::{Value, json};

use crate::{engine::App, error::ApiResult, ids};

pub async fn get(State(app): State<Arc<App>>) -> ApiResult<Json<Value>> {
    let (trash_items, trash_bytes) = app.store.trash_stats().await;
    let mut chats = Vec::new();
    for chat in app.store.list_chats().await {
        let (items, bytes) = app.store.chat_attachments_stats(&chat.id).await;
        if items > 0 {
            chats.push(
                json!({ "id": chat.id, "title": chat.title, "items": items, "bytes": bytes }),
            );
        }
    }
    chats.sort_by_key(|c| std::cmp::Reverse(c["bytes"].as_u64().unwrap_or(0)));
    Ok(Json(json!({
        "trash": { "items": trash_items, "bytes": trash_bytes },
        "chats": chats,
    })))
}

pub async fn empty_trash(State(app): State<Arc<App>>) -> ApiResult<Json<Value>> {
    // With the sweep's moves locked out: nothing lands in the trash midway, to be counted by
    // one call and deleted by the other.
    let _moves = app.moves.read().await;
    let removed = app.store.empty_trash().await?;
    Ok(Json(json!({ "removed": removed })))
}

pub async fn delete_attachments(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    if !ids::is_ulid(&id) {
        return Err(crate::error::AppError::not_found("chat"));
    }
    app.store.read_chat_meta(&id).await?;
    let removed = app.store.delete_chat_attachments(&id).await?;
    Ok(Json(json!({ "removed": removed })))
}
