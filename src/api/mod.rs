//! HTTP API. Everything under `/api` requires an access key; the embedded SPA is public
//! so the browser can load it and ask for the key.

mod admin;
mod chats;
mod console;
mod hands;
mod jobs;
mod notifications;
mod secrets;
mod storage;
mod streams;
mod threads;

use std::sync::Arc;

use axum::{
    Json, Router,
    extract::DefaultBodyLimit,
    http::StatusCode,
    middleware,
    routing::{delete, get, post, put},
};
use serde_json::{Value, json};

use crate::{assets, auth, engine::App};

/// An unknown `/api` path: a JSON error like every other, never an empty answer.
async fn no_route() -> (StatusCode, Json<Value>) {
    (
        StatusCode::NOT_FOUND,
        Json(json!({ "error": { "message": "no such route" } })),
    )
}

pub fn router(app: Arc<App>) -> Router {
    let api = Router::new()
        .route("/bootstrap", get(admin::bootstrap))
        .route("/tools", get(admin::tools))
        .route("/storage", get(storage::get))
        .route("/storage/trash", delete(storage::empty_trash))
        .route(
            "/notifications",
            get(notifications::config).put(notifications::configure),
        )
        .route(
            "/notifications/subscription",
            put(notifications::subscribe).delete(notifications::unsubscribe),
        )
        .route(
            "/providers",
            get(admin::get_providers).put(admin::put_providers),
        )
        .route("/providers/test", post(admin::test_provider))
        .route("/keys", get(admin::list_keys).post(admin::add_key))
        .route("/keys/{key}", delete(admin::remove_key))
        .route(
            "/prompts",
            get(admin::list_prompts).post(admin::create_prompt),
        )
        .route(
            "/prompts/{id}",
            get(admin::get_prompt)
                .put(admin::update_prompt)
                .delete(admin::delete_prompt),
        )
        .route("/chats", get(chats::list).post(chats::create))
        .route(
            "/chats/{id}",
            get(chats::get).patch(chats::patch).delete(chats::remove),
        )
        .route(
            "/chats/{id}/attachments",
            delete(storage::delete_attachments),
        )
        .route(
            "/chats/{id}/memory",
            get(chats::memory_get)
                .put(chats::memory_put)
                .delete(chats::memory_delete),
        )
        .route(
            "/chats/{id}/secrets",
            get(secrets::list).post(secrets::create),
        )
        .route("/chats/{id}/secrets/generate", post(secrets::generate))
        // The service's own secrets, shared by every chat.
        .route(
            "/secrets",
            get(secrets::shared_list).post(secrets::shared_create),
        )
        .route("/secrets/generate", post(secrets::shared_generate))
        .route(
            "/secrets/{name}",
            get(secrets::shared_reveal)
                .patch(secrets::shared_update)
                .delete(secrets::shared_remove),
        )
        .route(
            "/chats/{id}/secrets/{name}",
            get(secrets::reveal)
                .patch(secrets::update)
                .delete(secrets::remove),
        )
        .route("/chats/{id}/containers", get(hands::containers))
        .route("/chats/{id}/containers/{name}/logs", get(hands::logs))
        .route("/chats/{id}/shells", get(console::list))
        .route(
            "/chats/{id}/containers/{name}/shells",
            post(console::create),
        )
        .route("/chats/{id}/shells/{sid}", delete(console::close))
        .route("/chats/{id}/shells/{sid}/ws", get(console::attach))
        .route("/chats/{id}/containers/{name}/stop", post(hands::stop))
        .route("/chats/{id}/containers/{name}/start", post(hands::start))
        .route("/chats/{id}/containers/{name}/remove", post(hands::remove))
        .route("/chats/{id}/workspace", get(hands::workspace))
        .route("/chats/{id}/search", get(hands::search))
        .route(
            "/chats/{id}/workspace/file",
            get(hands::file_get)
                .put(hands::file_put)
                .delete(hands::file_delete),
        )
        .route("/chats/{id}/workspace/file/raw", get(hands::file_raw))
        // An upload is the one body allowed to be large, and "large" means the same
        // number the tools carry: the default 2 MiB would refuse a real file.
        .route(
            "/chats/{id}/workspace/upload",
            post(hands::file_upload).layer(DefaultBodyLimit::max(crate::workspace::MAX_ATTACHMENT)),
        )
        .route("/chats/{id}/threads", post(chats::create_thread))
        .route(
            "/threads/{id}",
            get(threads::get)
                .patch(threads::patch)
                .delete(threads::remove),
        )
        .route("/threads/{id}/blocks", get(threads::blocks))
        .route("/threads/{id}/messages", post(threads::post_message))
        .route("/threads/{id}/answer", post(threads::answer_question))
        .route("/threads/{id}/stop", post(threads::stop))
        .route("/threads/{id}/retry", post(threads::retry))
        .route("/threads/{id}/queue/{qid}", delete(threads::cancel_queued))
        .route("/threads/{id}/stream", get(streams::thread))
        .route("/threads/{id}/digest", get(threads::digest))
        .route("/threads/{id}/context", get(threads::context))
        .route("/threads/{id}/compact", post(threads::compact))
        .route("/threads/{id}/export", get(threads::export))
        .route("/jobs", get(jobs::list).post(jobs::create))
        .route("/jobs/describe", get(jobs::describe))
        .route("/jobs/dry-run", post(jobs::dry_run))
        .route(
            "/jobs/{id}",
            get(jobs::get).patch(jobs::update).delete(jobs::remove),
        )
        .route("/jobs/{id}/run", post(jobs::run))
        .route("/events", get(streams::events))
        .layer(middleware::from_fn_with_state(
            app.clone(),
            auth::require_key,
        ))
        .with_state(app.clone());
    // The service worker has no access to localStorage. This route authorizes one answer with
    // the pending question's one-time token; every other API route remains behind require_key.
    let push_answers = Router::new()
        .route(
            "/threads/{id}/answer-from-push",
            post(threads::answer_question_from_push),
        )
        .with_state(app);
    Router::new()
        .nest("/api", api.merge(push_answers).fallback(no_route))
        .fallback(assets::serve)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        body::Body,
        http::{Request, StatusCode, header},
    };
    use serde_json::{Value, json};
    use tower::ServiceExt;

    /// A service with its first-run key, as on a real start.
    async fn bed() -> (tempfile::TempDir, Arc<App>, String) {
        let dir = tempfile::tempdir().unwrap();
        let app = App::for_tests(dir.path()).await;
        let key = std::fs::read_to_string(app.store.keys_path())
            .unwrap()
            .lines()
            .find(|l| !l.trim().is_empty() && !l.starts_with('#'))
            .unwrap()
            .trim()
            .to_string();
        (dir, app, key)
    }

    async fn call(
        app: &Arc<App>,
        method: &str,
        uri: &str,
        key: Option<&str>,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut request = Request::builder().method(method).uri(uri);
        if let Some(key) = key {
            request = request.header(header::AUTHORIZATION, format!("Bearer {key}"));
        }
        let request = request
            .header(header::CONTENT_TYPE, "application/json")
            .body(match body {
                Some(value) => Body::from(value.to_string()),
                None => Body::empty(),
            })
            .unwrap();
        let response = router(app.clone()).oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    /// A browser must never have to guess whether what it shows is current: every connection to
    /// the service-wide stream opens by telling the client to refetch, because whatever the service
    /// published while that browser was away is already gone from the stream.
    #[tokio::test]
    async fn the_events_stream_opens_by_telling_the_client_to_refetch() {
        let (_dir, app, key) = bed().await;
        let request = Request::builder()
            .method("GET")
            .uri("/api/events")
            .header(header::AUTHORIZATION, format!("Bearer {key}"))
            .body(Body::empty())
            .unwrap();
        let response = router(app).oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);

        // The stream runs until the client hangs up, so read one frame and stop.
        let mut frames = response.into_body().into_data_stream();
        let first = futures::StreamExt::next(&mut frames)
            .await
            .expect("a first frame")
            .expect("no transport error");
        let text = String::from_utf8_lossy(&first);
        assert!(
            text.contains("resync"),
            "the first frame should ask the client to refetch, got: {text}"
        );
    }

    #[tokio::test]
    async fn the_api_is_closed_without_a_key_and_open_with_one() {
        let (_dir, app, key) = bed().await;
        let (status, _) = call(&app, "GET", "/api/tools", None, None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, _) = call(&app, "GET", "/api/tools", Some("wrong"), None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, body) = call(&app, "GET", "/api/tools", Some(&key), None).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body["categories"].is_array());
    }

    #[tokio::test]
    async fn an_unknown_api_path_is_a_json_404_not_the_page() {
        let (_dir, app, key) = bed().await;
        let (status, body) = call(&app, "GET", "/api/nope", Some(&key), None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(body["error"]["message"].is_string(), "{body}");
    }

    #[tokio::test]
    async fn a_chat_is_validated_before_it_is_created() {
        let (_dir, app, key) = bed().await;
        for (patch, words) in [
            (json!({ "title": "x", "mode": "yolo" }), "mode"),
            (json!({ "title": "x", "categories": ["nope"] }), "category"),
            (json!({ "title": "x", "prompt": "nope" }), "prompt"),
        ] {
            let (status, body) = call(&app, "POST", "/api/chats", Some(&key), Some(patch)).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
            let message = body["error"]["message"].as_str().unwrap_or("");
            assert!(message.contains(words), "{message}");
        }
        let (status, body) = call(
            &app,
            "POST",
            "/api/chats",
            Some(&key),
            Some(json!({ "title": "Mine" })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        assert_eq!(body["title"], "Mine");
        assert_eq!(body["mode"], "plan");
        assert!(body["id"].is_string());
    }

    #[tokio::test]
    async fn a_dry_run_needs_a_thread_and_a_script() {
        let (_dir, app, key) = bed().await;
        let (status, body) = call(
            &app,
            "POST",
            "/api/jobs/dry-run",
            Some(&key),
            Some(json!({})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap()
                .contains("`thread`")
        );
        let (status, body) = call(
            &app,
            "POST",
            "/api/jobs/dry-run",
            Some(&key),
            Some(json!({ "thread": "01M8RVHNQA1QYYNERHG1329049", "prompt": "return 1" })),
        )
        .await;
        // A thread that is not there is a 404, not a script that runs nowhere.
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    }

    #[tokio::test]
    async fn a_push_answer_needs_the_question_token_but_not_a_master_key() {
        let (_dir, app, key) = bed().await;
        let chat = app.store.create_chat("c", "default").await.unwrap();
        let h = app
            .create_thread(&chat.id, Some("VPN".into()))
            .await
            .unwrap();
        h.set_pending_for_tests(Some(crate::store::PendingQuestion {
            id: "q1".into(),
            question: "Start VPN?".into(),
            choices: vec![crate::store::QuestionChoice {
                id: "approve".into(),
                title: "Approve".into(),
            }],
            expires: crate::ids::system_time_rfc3339(
                std::time::SystemTime::now() + std::time::Duration::from_secs(3600),
            ),
            action_token: "question-secret".into(),
        }));
        for path in [
            "/api/bootstrap".to_string(),
            format!("/api/chats/{}", chat.id),
        ] {
            let (status, page) = call(&app, "GET", &path, Some(&key), None).await;
            assert_eq!(status, StatusCode::OK);
            assert!(
                page["threads"][0]["waiting_for_user"]["action_token"].is_null(),
                "{path} exposed the push credential"
            );
        }
        let uri = format!("/api/threads/{}/answer-from-push", h.id);
        let body =
            |token: &str| Some(json!({ "question": "q1", "choice": "approve", "token": token }));
        let (status, _) = call(&app, "POST", &uri, None, body("wrong")).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, _) = call(
            &app,
            "POST",
            &uri,
            None,
            Some(json!({ "question": "q1", "choice": "approve" })),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "a missing token is not a bypass"
        );
        let (status, _) = call(
            &app,
            "POST",
            &format!("/api/threads/{}/answer", h.id),
            None,
            body("question-secret"),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "the UI route still uses require_key"
        );
        let (status, response) = call(&app, "POST", &uri, None, body("question-secret")).await;
        assert_eq!(status, StatusCode::OK, "{response}");
        assert_eq!(response["answered"], true);
        assert_eq!(response["choice"], "Approve");
    }
    #[tokio::test]
    async fn storage_reports_what_the_trash_and_the_uploads_cost() {
        let (_dir, app, key) = bed().await;
        let chat = app.store.create_chat("big", "default").await.unwrap();
        let uploads = app.store.workspace_dir(&chat.id).join("attachments");
        tokio::fs::create_dir_all(&uploads).await.unwrap();
        tokio::fs::write(uploads.join("dump.sql"), vec![b'x'; 4096])
            .await
            .unwrap();
        let gone = app.store.chat_dir(&chat.id).join("old-thread");
        tokio::fs::create_dir_all(&gone).await.unwrap();
        tokio::fs::write(gone.join("thread.md"), vec![b'y'; 1024])
            .await
            .unwrap();
        app.store.trash(&gone).await.unwrap();

        let (status, page) = call(&app, "GET", "/api/storage", Some(&key), None).await;
        assert_eq!(status, StatusCode::OK, "{page}");
        assert_eq!(page["trash"]["items"], 1);
        assert_eq!(page["trash"]["bytes"], 1024);
        assert_eq!(page["chats"][0]["id"], chat.id);
        assert_eq!(page["chats"][0]["items"], 1);
        assert_eq!(page["chats"][0]["bytes"], 4096);

        let (status, done) = call(
            &app,
            "DELETE",
            &format!("/api/chats/{}/attachments", chat.id),
            Some(&key),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{done}");
        assert_eq!(done["removed"], 1);
        assert!(uploads.exists(), "the folder the uploads live in stays");

        let (status, done) = call(&app, "DELETE", "/api/storage/trash", Some(&key), None).await;
        assert_eq!(status, StatusCode::OK, "{done}");
        assert_eq!(done["removed"], 1);
        let (_, page) = call(&app, "GET", "/api/storage", Some(&key), None).await;
        assert_eq!(page["trash"]["items"], 0);
    }
}
