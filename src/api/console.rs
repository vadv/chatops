//! Shells in the page: the service keeps them (see `shells.rs`), the page lists them,
//! opens them, closes them and attaches to them over a WebSocket. Any container with a
//! `sh` will do.

use std::sync::Arc;

use axum::{
    Json,
    extract::{
        Path, State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::StatusCode,
    response::Response,
};
use futures::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::{api::hands::engine_error, engine::App, error::ApiResult};

/// The chat's shells, oldest first.
pub async fn list(State(app): State<Arc<App>>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    app.store.read_chat_meta(&id).await?;
    Ok(Json(json!({ "shells": app.shells.list(&id) })))
}

/// Open a shell in one of the chat's containers.
pub async fn create(
    State(app): State<Arc<App>>,
    Path((id, name)): Path<(String, String)>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    app.store.read_chat_meta(&id).await?;
    let engine = app.engine().await.map_err(engine_error)?;
    // Shells an earlier run of the service left in this container are ended first; the
    // ones this run keeps — by their pidfiles — stay.
    let keep: Vec<String> = app
        .shells
        .list(&id)
        .into_iter()
        .filter(|s| s.name == name && !s.exited)
        .map(|s| crate::shells::pidfile_of(&s.id))
        .collect();
    let full = engine.resolve(&id, &name).await.map_err(engine_error)?;
    engine.sweep_shells(&full, &keep).await;
    let owner = crate::docker::file_owner(&app.store.workspace_dir(&id));
    let shell = crate::shells::open(&engine, &id, &name, owner)
        .await
        .map_err(engine_error)?;
    app.shells.insert(shell.clone());
    Ok((StatusCode::CREATED, Json(json!(shell.info()))))
}

/// Close one: the shell's stdin goes, and it exits on that.
pub async fn close(
    State(app): State<Arc<App>>,
    Path((id, sid)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    let Some(shell) = app.shells.get(&sid).filter(|s| s.chat == id) else {
        return Err(crate::error::AppError::not_found("shell"));
    };
    if let Ok(engine) = app.engine().await {
        shell.end(&engine).await;
    } else {
        shell.drop_input().await;
    }
    app.shells.remove(&sid);
    Ok(StatusCode::NO_CONTENT)
}

/// `?key=` carries the access key: a browser cannot set headers on a WebSocket.
pub async fn attach(
    State(app): State<Arc<App>>,
    Path((id, sid)): Path<(String, String)>,
    ws: WebSocketUpgrade,
) -> Response {
    ws.on_upgrade(move |socket| run(app, id, sid, socket))
}

/// One page attached to one shell: the backlog first, then the live output, while what
/// the page types goes to the shell. Leaving closes nothing.
async fn run(app: Arc<App>, chat: String, sid: String, socket: WebSocket) {
    let found = app.shells.get(&sid).filter(|s| s.chat == chat);
    let (mut sink, mut stream) = socket.split();
    let Some(shell) = found else {
        let _ = sink
            .send(Message::Text("\r\n\x1b[31mno such shell\x1b[0m\r\n".into()))
            .await;
        let _ = sink.close().await;
        return;
    };
    if let Err(error) = app.store.read_chat_meta(&chat).await {
        let _ = sink
            .send(Message::Text(
                format!("\r\n\x1b[31m{}\x1b[0m\r\n", error.message).into(),
            ))
            .await;
        let _ = sink.close().await;
        return;
    }

    // Subscribed before the backlog is read, so nothing falls between the two; a chunk
    // that lands in both is printed twice, which a reader forgives.
    let mut live = shell.subscribe();
    let backlog = shell.backlog();
    let mut rest = backlog.as_slice();
    while !rest.is_empty() {
        let take = rest.len().min(64 * 1024);
        if sink
            .send(Message::Binary(rest[..take].to_vec().into()))
            .await
            .is_err()
        {
            return;
        }
        rest = &rest[take..];
    }
    if shell.exited() {
        let _ = sink
            .send(Message::Text(
                "\r\n\x1b[90mthis shell has exited; close it and open a new one\x1b[0m\r\n".into(),
            ))
            .await;
        let _ = sink.close().await;
        return;
    }

    // The shell's output goes out as it comes, whatever the page is doing.
    let (out, mut to_page) = mpsc::channel::<Message>(64);
    tokio::spawn(async move {
        while let Some(message) = to_page.recv().await {
            if sink.send(message).await.is_err() {
                break;
            }
        }
        let _ = sink.close().await;
    });
    let page = out.clone();
    loop {
        tokio::select! {
            event = live.recv() => match event {
                Ok(event) => match event.as_ref() {
                    crate::shells::Event::Out(bytes) => {
                        if page.send(Message::Binary(bytes.clone().into())).await.is_err() {
                            break;
                        }
                    }
                    crate::shells::Event::Exited => {
                        let _ = page.send(Message::Text("\r\n\x1b[90mthe shell has exited; close it and open a new one\x1b[0m\r\n".into())).await;
                        break;
                    }
                },
                // The page was too slow: say what it missed, then carry on with what is live.
                Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                    let _ = page.send(Message::Text(format!("\r\n\x1b[90m… {skipped} chunks of output were too fast for this page …\x1b[0m\r\n").into())).await;
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            },
            message = stream.next() => match message {
                Some(Ok(Message::Binary(bytes))) => {
                    if shell.write(&bytes).await.is_err() {
                        break;
                    }
                }
                Some(Ok(Message::Text(text))) => match serde_json::from_str::<Value>(&text) {
                    Ok(value) if value["type"] == "resize" => {
                        // One TTY has one size: the last page to ask wins.
                        if let Ok(engine) = app.engine().await {
                            let _ = engine
                                .resize_session(&shell.exec, value["cols"].as_u64().unwrap_or(80) as u16, value["rows"].as_u64().unwrap_or(24) as u16)
                                .await;
                        }
                    }
                    Ok(_) => {}
                    // Anything that is not JSON is typed.
                    Err(_) => {
                        let _ = shell.write(text.as_bytes()).await;
                    }
                },
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                _ => {}
            },
        }
    }
}
