//! Server-sent events: one stream per thread for the fast stuff (deltas), and one
//! service-wide stream for everything else. Subscribing never blocks the work: the
//! turn runs whether or not anyone is watching.

use std::{convert::Infallible, sync::Arc, time::Duration};

use axum::{
    extract::{Path, State},
    response::sse::{Event as SseEvent, KeepAlive, Sse},
};
use futures::StreamExt;
use futures::{Stream, future::ready, stream};
use tokio_stream::wrappers::{BroadcastStream, errors::BroadcastStreamRecvError};

use crate::{
    engine::{App, Event},
    error::ApiResult,
};

const KEEP_ALIVE: Duration = Duration::from_secs(15);
const RESYNC: &str = r#"{"type":"resync"}"#;

fn encode(ev: &Event) -> Result<SseEvent, Infallible> {
    Ok(SseEvent::default()
        .id(ev.n.to_string())
        .data(serde_json::to_string(ev).unwrap_or_default()))
}

pub async fn thread(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
) -> ApiResult<Sse<impl Stream<Item = Result<SseEvent, Infallible>> + Send>> {
    let handle = app.thread(&id).await?;
    // Subscribe first, then snapshot: whatever arrives after the snapshot's counter
    // is replayed live, so nothing is missed and nothing is sent twice.
    let rx = handle.subscribe();
    let (snapshot, n0) = handle.snapshot();
    let live = BroadcastStream::new(rx).filter_map(move |item| match item {
        Ok(ev) if ev.n > n0 => ready(Some(encode(&ev))),
        Ok(_) => ready(None),
        Err(BroadcastStreamRecvError::Lagged(_)) => {
            ready(Some(Ok(SseEvent::default().data(RESYNC))))
        }
    });
    let first = stream::once(async move { encode(&Event::new(n0, "snapshot", snapshot)) });
    Ok(Sse::new(first.chain(live)).keep_alive(KeepAlive::new().interval(KEEP_ALIVE).text("ping")))
}

pub async fn events(
    State(app): State<Arc<App>>,
) -> Sse<impl Stream<Item = Result<SseEvent, Infallible>> + Send> {
    let rx = app.bus.subscribe();
    let live = BroadcastStream::new(rx).filter_map(|item| match item {
        Ok(value) => ready(Some(Ok(SseEvent::default().data(value.to_string())))),
        Err(BroadcastStreamRecvError::Lagged(_)) => {
            ready(Some(Ok(SseEvent::default().data(RESYNC))))
        }
    });
    // A connection opens with a resync, including the very first one. The client cannot close
    // this gap itself: its bootstrap fetch and this stream are two requests, so an event published
    // between them is already gone, and everything published while a browser was disconnected was
    // lost in silence — a screen that looked live and was a snapshot of some earlier minute.
    let first = stream::once(async { Ok(SseEvent::default().data(RESYNC)) });
    Sse::new(first.chain(live)).keep_alive(KeepAlive::new().interval(KEEP_ALIVE).text("ping"))
}
