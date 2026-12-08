//! Threads: reading the transcript, posting, stopping, exporting.

use std::sync::Arc;

use axum::{
    Json,
    extract::{Path, Query, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    engine::{App, Posted, ThreadHandle, compact_now, context_report},
    error::{ApiResult, AppError},
    ids,
    store::{IDLE, ThreadMeta},
    transcript::{Block, Kind},
};

#[derive(Deserialize, Default)]
pub struct Page {
    pub before: Option<u64>,
    pub limit: Option<u64>,
}

/// A page of blocks ending at `before` (exclusive), newest last.
fn page(handle: &ThreadHandle, q: &Page) -> Value {
    let blocks = handle.blocks();
    let limit = q.limit.unwrap_or(60).clamp(1, 500) as usize;
    let end = q.before.map_or(blocks.len(), |before| {
        blocks.partition_point(|b| b.seq < before)
    });
    let start = end.saturating_sub(limit);
    json!({
        "meta": handle.meta_api(),
        "blocks": blocks[start..end].iter().map(Block::to_api).collect::<Vec<_>>(),
        "total": blocks.len(),
        "has_more": start > 0,
    })
}

pub async fn get(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    Query(q): Query<Page>,
) -> ApiResult<Json<Value>> {
    let handle = app.thread(&id).await?;
    Ok(Json(page(&handle, &q)))
}

/// Older blocks, for scrolling up in a long thread.
pub async fn blocks(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    Query(q): Query<Page>,
) -> ApiResult<Json<Value>> {
    let handle = app.thread(&id).await?;
    Ok(Json(page(&handle, &q)))
}

#[derive(Deserialize)]
pub struct NewMessage {
    #[serde(default)]
    pub text: String,
    /// Files already in the chat's workspace under `attachments/`.
    #[serde(default)]
    pub attachments: Vec<String>,
    /// `step` (default), `turn` (when the agent is free), or `interrupt` (cut the turn).
    #[serde(default)]
    pub when: crate::store::Delivery,
}

pub async fn post_message(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    Json(body): Json<NewMessage>,
) -> ApiResult<(StatusCode, Json<Posted>)> {
    let handle = app.thread(&id).await?;
    let posted = app
        .post_message_with(&handle, body.text, body.attachments, body.when)
        .await?;
    Ok((StatusCode::ACCEPTED, Json(posted)))
}

#[derive(Deserialize)]
pub struct Answer {
    pub question: String,
    pub choice: String,
    /// Present only in the service-worker call. The UI route uses the ordinary access key.
    #[serde(default)]
    pub token: Option<String>,
}

pub async fn answer_question(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    Json(body): Json<Answer>,
) -> ApiResult<Json<Value>> {
    let handle = app.thread(&id).await?;
    Ok(Json(
        app.answer_question(handle, &body.question, &body.choice, None)
            .await?,
    ))
}

/// The one API route that does not require an access key. It authorizes exactly one pending
/// question with its one-time token, and never accepts a command or a new question.
pub async fn answer_question_from_push(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    Json(body): Json<Answer>,
) -> ApiResult<Json<Value>> {
    let handle = app.thread(&id).await?;
    Ok(Json(
        app.answer_question(
            handle,
            &body.question,
            &body.choice,
            Some(body.token.as_deref().unwrap_or_default()),
        )
        .await?,
    ))
}

pub async fn stop(State(app): State<Arc<App>>, Path(id): Path<String>) -> StatusCode {
    match app.thread(&id).await {
        Ok(handle) => app.stop(&handle),
        Err(_) => return StatusCode::NOT_FOUND,
    }
    StatusCode::ACCEPTED
}

/// After a failed or stopped turn: ask the model to try again, going through the
/// normal queue so the transcript stays honest about what happened.
pub async fn retry(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
) -> ApiResult<(StatusCode, Json<Posted>)> {
    let handle = app.thread(&id).await?;
    let posted = app
        .post_message(&handle, "Please try again.".into())
        .await?;
    Ok((StatusCode::ACCEPTED, Json(posted)))
}

pub async fn cancel_queued(
    State(app): State<Arc<App>>,
    Path((id, qid)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    let handle = app.thread(&id).await?;
    app.cancel_queued(&handle, &qid).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub struct ThreadPatch {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    /// Which named provider this thread should talk to. An empty string puts it back on the
    /// service default; absent leaves the choice as it is.
    #[serde(default)]
    pub provider: Option<String>,
}

pub async fn patch(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    Json(body): Json<ThreadPatch>,
) -> ApiResult<Json<Value>> {
    let handle = app.thread(&id).await?;
    app.patch_thread(&handle, body.title, body.status, body.provider)
        .await?;
    Ok(Json(handle.meta_api()))
}

pub async fn remove(State(app): State<Arc<App>>, Path(id): Path<String>) -> ApiResult<StatusCode> {
    let handle = app.thread(&id).await?;
    app.delete_thread(handle).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The rolling summary of everything that fell out of the context window.
pub async fn digest(State(app): State<Arc<App>>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let handle = app.thread(&id).await?;
    let meta = handle.meta();
    let text = app
        .store
        .read_digest(&meta.chat, &meta.id)
        .await
        .unwrap_or_default();
    Ok(Json(json!({ "upto": meta.digest_upto, "text": text })))
}

/// What the next prompt will hold, piece by piece: the readout under the composer.
pub async fn context(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    Ok(Json(context_report(&app, &id).await?))
}

/// Fold the oldest turns into the digest now, instead of waiting for the window to run out.
/// Only while the thread is idle: a fold moves the digest pointer, and a running turn is
/// reading it — the same reason two turns of one thread never run at once.
pub async fn compact(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let h = app.thread(&id).await?;
    if h.status() != IDLE {
        return Err(AppError::conflict("thread is running; stop it first"));
    }
    Ok(Json(compact_now(&app, &h).await?))
}

/// A clean, human-oriented rendering of the thread.
pub async fn export(State(app): State<Arc<App>>, Path(id): Path<String>) -> ApiResult<Response> {
    let handle = app.thread(&id).await?;
    let meta = handle.meta();
    let chat_title = app
        .store
        .read_chat_meta(&meta.chat)
        .await
        .map(|c| c.title)
        .unwrap_or_default();
    let body = export_markdown(&meta, &chat_title, &handle.blocks());
    let file = format!(
        "{}.md",
        if meta.title.is_empty() {
            meta.id.clone()
        } else {
            meta.title
        }
    );
    Ok((
        [
            (
                header::CONTENT_TYPE,
                "text/markdown; charset=utf-8".to_string(),
            ),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{}\"", file.replace('"', "")),
            ),
        ],
        body,
    )
        .into_response())
}

fn clock(ts: &str) -> &str {
    ts.get(..19).unwrap_or(ts)
}

fn export_markdown(meta: &ThreadMeta, chat_title: &str, blocks: &[Block]) -> String {
    let title = if meta.title.is_empty() {
        "(untitled thread)"
    } else {
        &meta.title
    };
    let mut out = format!(
        "# {title}\n\n_Chat: {chat_title} · created {} · exported {}_\n",
        meta.created,
        ids::now_rfc3339()
    );
    for b in blocks {
        match b.kind {
            Kind::User => {
                out.push_str(&format!(
                    "\n---\n\n### User · {}\n\n{}\n",
                    clock(&b.ts),
                    b.text
                ));
            }
            Kind::System => {
                let code = b
                    .attrs
                    .get("code")
                    .and_then(Value::as_str)
                    .unwrap_or("notice");
                out.push_str(&format!("\n> ⚙ **{code}** — {}\n", b.text));
            }
            Kind::Assistant => {
                let model = b.attrs.get("model").and_then(Value::as_str).unwrap_or("");
                out.push_str(&format!(
                    "\n---\n\n### Assistant · {clock} · {model}\n\n",
                    clock = clock(&b.ts)
                ));
                let thinking = b.thinking();
                if !thinking.is_empty() {
                    out.push_str(&format!(
                        "<details>\n<summary>Thinking</summary>\n\n{thinking}\n\n</details>\n\n"
                    ));
                }
                let text = b.text();
                if !text.is_empty() {
                    out.push_str(&text);
                    out.push_str("\n\n");
                }
                for (call, args) in b.tool_calls() {
                    out.push_str(&format!(
                        "→ **{}** `{}`\n\n",
                        call.name,
                        args.replace('`', "'")
                    ));
                }
            }
            Kind::Tool => {
                let ok = b.attrs.get("ok").and_then(Value::as_bool).unwrap_or(false);
                let ms = b.attrs.get("ms").and_then(Value::as_u64).unwrap_or(0);
                let name = b.call.as_ref().map(|c| c.name.as_str()).unwrap_or("?");
                let status = if ok { "ok" } else { "error" };
                // Four backticks: tool output often contains fenced code itself.
                out.push_str(&format!(
                    "**{name}** · {status} · {ms} ms\n\n````text\n{}\n````\n",
                    b.output
                ));
            }
        }
    }
    out
}
