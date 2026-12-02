//! Scheduled injections: a message put into a thread on a schedule.

use std::sync::Arc;

use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use serde::Deserialize;
use serde_json::{Value, json};
use time::OffsetDateTime;

use crate::{engine::App, error::ApiResult, jobs::JobPatch};

#[derive(Deserialize, Default)]
pub struct DescribeQuery {
    #[serde(default)]
    pub schedule: String,
}

pub async fn list(State(app): State<Arc<App>>) -> Json<Value> {
    Json(json!({ "jobs": app.jobs_api().await }))
}

/// What a schedule means and when it fires — for a schedule that is only being typed.
pub async fn describe(Query(q): Query<DescribeQuery>) -> Json<Value> {
    match crate::cron::describe(&q.schedule, OffsetDateTime::now_utc()) {
        Ok(d) => Json(
            json!({ "ok": true, "text": d.text, "next": d.next, "upcoming": d.upcoming, "error": null }),
        ),
        Err(e) => {
            Json(json!({ "ok": false, "text": q.schedule, "next": [], "upcoming": [], "error": e }))
        }
    }
}

pub async fn create(
    State(app): State<Arc<App>>,
    Json(patch): Json<JobPatch>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    Ok((StatusCode::CREATED, Json(app.create_job(patch).await?)))
}

/// A script tried: it runs now as it would on a schedule, but nothing is injected and
/// nothing is kept.
pub async fn dry_run(
    State(app): State<Arc<App>>,
    Json(patch): Json<JobPatch>,
) -> ApiResult<Json<Value>> {
    let thread = patch
        .thread
        .as_deref()
        .ok_or_else(|| crate::error::AppError::bad_request("field `thread` is required"))?;
    let code = patch
        .prompt
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .ok_or_else(|| {
            crate::error::AppError::bad_request("field `prompt` is required: the Lua script")
        })?;
    Ok(Json(app.dry_run(thread, code).await?))
}

pub async fn get(State(app): State<Arc<App>>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let (job, prompt) = app.job_store.read(&id).await?;
    Ok(Json(app.job_api(&job, &prompt).await))
}

pub async fn update(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    Json(patch): Json<JobPatch>,
) -> ApiResult<Json<Value>> {
    Ok(Json(app.update_job(&id, patch).await?))
}

pub async fn remove(State(app): State<Arc<App>>, Path(id): Path<String>) -> ApiResult<StatusCode> {
    app.delete_job(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn run(State(app): State<Arc<App>>, Path(id): Path<String>) -> Json<Value> {
    match app.run_job_now(&id).await {
        Ok(job) => Json(job),
        Err(e) => Json(json!({ "error": { "message": e.message } })),
    }
}
