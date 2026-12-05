//! Per-browser Web Push configuration. Every route sits behind the same access key as the rest
//! of the admin API; the browser never receives the VAPID private key or another subscription.
use std::sync::Arc;

use axum::{Json, extract::State, http::StatusCode};
use serde::Deserialize;
use serde_json::Value;

use crate::{
    engine::App,
    error::ApiResult,
    notifications::{NotificationEvents, Subscription},
};

pub async fn config(State(app): State<Arc<App>>) -> Json<Value> {
    Json(app.notifications.public_json().await)
}

pub async fn configure(
    State(app): State<Arc<App>>,
    Json(events): Json<NotificationEvents>,
) -> ApiResult<StatusCode> {
    app.notifications.set_events(events).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn subscribe(
    State(app): State<Arc<App>>,
    Json(subscription): Json<Subscription>,
) -> ApiResult<StatusCode> {
    app.notifications.subscribe(subscription).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub struct Endpoint {
    pub endpoint: String,
}

pub async fn unsubscribe(
    State(app): State<Arc<App>>,
    Json(endpoint): Json<Endpoint>,
) -> ApiResult<StatusCode> {
    app.notifications.unsubscribe(&endpoint.endpoint).await?;
    Ok(StatusCode::NO_CONTENT)
}
