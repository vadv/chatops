//! What the engine's test modules share: a bed to sleep a poll on, and ways to make a
//! chat, a thread and a job. Only built for tests.

use super::*;

pub(crate) async fn wait_until(timeout: Duration, mut pred: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if pred() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    pred()
}

/// A complete assistant reply that asks for no tools and says something.
pub(crate) fn is_final(b: &Block) -> bool {
    b.kind == Kind::Assistant && b.tool_calls().is_empty() && b.complete && !b.text().is_empty()
}

/// Idle, nothing queued, the turn's gate released, and at least `count` final answers so far.
pub(crate) fn answered(h: &ThreadHandle, count: usize) -> bool {
    let settled = {
        let inner = h.lock();
        inner.meta.status == IDLE
            && inner.queue.is_empty()
            && inner.blocks.iter().filter(|b| is_final(b)).count() >= count
    };
    // The status can read idle a moment before the turn lets its gate go, and a caller that
    // needs the gate free — a fold, say — would otherwise race that release.
    settled && h.gate.try_lock().is_ok()
}

pub(crate) async fn pull_due(app: &Arc<App>, at: usize) {
    let mut jobs = app.jobs.write().await;
    jobs[at].next_run = Some("2000-01-01T00:00:00Z".into());
}

pub(crate) fn doc_nonce(header: &str) -> String {
    header
        .lines()
        .find_map(|l| l.strip_prefix("nonce: "))
        .unwrap()
        .to_string()
}

/// A chat in act mode with a thread.
pub(crate) async fn script_bed() -> (
    tempfile::TempDir,
    Arc<App>,
    crate::store::ChatMeta,
    Arc<ThreadHandle>,
) {
    let dir = tempfile::tempdir().unwrap();
    let app = App::for_tests(dir.path()).await;
    let chat = app
        .store
        .create_chat_with("c", "default", crate::store::MODE_ACT, vec![])
        .await
        .unwrap();
    let h = app
        .create_thread(&chat.id, Some("Ops".to_string()))
        .await
        .unwrap();
    (dir, app, chat, h)
}

pub(crate) async fn make_script(
    app: &Arc<App>,
    thread: &str,
    code: &str,
    schedule: &str,
) -> String {
    app.create_job(JobPatch {
        thread: Some(thread.to_string()),
        kind: Some(jobs::KIND_SCRIPT.to_string()),
        prompt: Some(code.to_string()),
        schedule: Some(schedule.to_string()),
        ..Default::default()
    })
    .await
    .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string()
}

pub(crate) async fn record(app: &Arc<App>, id: &str) -> (Job, String) {
    app.job_store.read(id).await.unwrap()
}

/// Wait until the record's status is as asked, and give it back.
pub(crate) async fn wait_status(app: &Arc<App>, id: &str, done: impl Fn(&str) -> bool) -> Job {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let (job, _) = app.job_store.read(id).await.unwrap();
        if job.last_status.as_deref().is_some_and(&done) || Instant::now() > deadline {
            return job;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

/// Wait, for so long, for a message from a job to reach the thread; give it back.
pub(crate) async fn message_from(
    h: &Arc<ThreadHandle>,
    name: &str,
    within: Duration,
) -> Option<Block> {
    let found = wait_until(within, || {
        h.blocks()
            .iter()
            .any(|b| b.kind == Kind::User && b.attrs.get("job_name").is_some_and(|n| n == name))
    })
    .await;
    found.then(|| {
        h.blocks()
            .iter()
            .filter(|b| b.kind == Kind::User && b.attrs.get("job_name").is_some_and(|n| n == name))
            .cloned()
            .next_back()
            .unwrap()
    })
}
