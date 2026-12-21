//! Threads a job opened on its own: they speak for a moment and are done. After three
//! quiet days they go to the trash the way a manual delete moves one — never before,
//! never if anything still depends on them.

use super::*;
use time::format_description::well_known::Rfc3339;

/// How long an injection thread must stay quiet before it may go: three days.
const INJECTION_THREAD_TTL_SECONDS: i64 = 3 * 24 * 60 * 60;
/// How often the sweep looks. Whether anything is due is the thread's own answer.
const RETENTION_SWEEP_SECONDS: u64 = 60 * 60;

impl App {
    /// The sweep on its own task: right after start-up, then every hour. It never blocks
    /// the due-job loop; one stubborn thread is logged and skipped, not fatal, and the
    /// next sweep tries again.
    pub(super) fn start_retention(self: &Arc<Self>) {
        let app = self.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(RETENTION_SWEEP_SECONDS));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tick.tick().await;
                let swept =
                    trash_expired_injection_threads_at(&app, OffsetDateTime::now_utc()).await;
                if swept > 0 {
                    tracing::info!(swept, "retired injection threads that had gone quiet");
                }
            }
        });
    }
}

/// Every injection thread quiet for the whole TTL at `now`, moved to the trash. Returns
/// how many went. The clock is a parameter so tests decide the hour, not the machine.
pub(super) async fn trash_expired_injection_threads_at(
    app: &Arc<App>,
    now: OffsetDateTime,
) -> usize {
    let ttl = time::Duration::seconds(INJECTION_THREAD_TTL_SECONDS);
    let mut swept = 0;
    for chat in app.store.list_chats().await {
        for meta in app.store.list_threads(&chat.id).await {
            if !quiet_enough(&meta, now, ttl) || is_job_owner(app, &meta.id).await {
                continue;
            }
            match retire(app, &meta.id, now).await {
                Ok(true) => swept += 1,
                Ok(false) => {}
                Err(e) => tracing::warn!(
                    thread = %meta.id,
                    error = %e,
                    "could not retire an injection thread; the next sweep will try again"
                ),
            }
        }
    }
    swept
}

/// The first look, from the store's listing: marked by a job, quiet for the whole TTL,
/// and not running. The live state decides the rest, under the thread's gate.
fn quiet_enough(meta: &ThreadMeta, now: OffsetDateTime, ttl: time::Duration) -> bool {
    if meta.created_by_job.is_none() {
        return false;
    }
    let Ok(updated) = OffsetDateTime::parse(&meta.updated, &Rfc3339) else {
        return false;
    };
    updated <= now - ttl && meta.status != RUNNING
}

/// Whether any job still counts on this thread as its own: a thread that owns a job is
/// that job's delivery, its tools' context and its notifications, so it stays.
async fn is_job_owner(app: &App, thread_id: &str) -> bool {
    app.jobs
        .read()
        .await
        .iter()
        .any(|job| job.thread == thread_id)
}

/// One candidate, race-safe: load it, take its gate without waiting, re-read everything
/// that could have changed since the listing, and only then move it. A thread that
/// became ineligible stays — and a turn that started in the meantime is not cancelled.
pub(super) async fn retire(
    app: &Arc<App>,
    thread_id: &str,
    now: OffsetDateTime,
) -> Result<bool, AppError> {
    let h = app.thread(thread_id).await?;
    // The gate without waiting: a thread mid-turn, mid-compact or mid-delete stays.
    let Ok(_permit) = h.gate.try_lock() else {
        return Ok(false);
    };
    let ttl = time::Duration::seconds(INJECTION_THREAD_TTL_SECONDS);
    if is_job_owner(app, thread_id).await {
        return Ok(false);
    }
    let previous_status = {
        // The last check and closing are one atomic state change: after this lock a new
        // message or injection is refused instead of slipping into a thread being retired.
        let mut inner = h.lock();
        if inner.meta.status == RUNNING
            || inner.meta.waiting_for_user.is_some()
            || inner.phase.as_deref() == Some("compacting")
            || !inner.queue.is_empty()
            || !quiet_enough(&inner.meta, now, ttl)
        {
            return Ok(false);
        }
        let previous = inner.meta.status.clone();
        inner.meta.status = CLOSED.into();
        emit_status(&mut inner);
        previous
    };
    if let Err(error) = app.trash_thread(&h).await {
        // The move failed before anything left the maps; make the survivor usable again.
        h.set_status(&previous_status);
        return Err(error);
    }
    Ok(true)
}
