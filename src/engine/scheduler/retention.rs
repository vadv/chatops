//! Retire quiet threads by moving their directories, without loading or repairing transcripts.
//! Job-made threads always age out; ordinary threads are report-only until explicitly enabled.

use super::*;
use crate::config::ThreadRetention;
use std::collections::BTreeMap;
use time::format_description::well_known::Rfc3339;
use tokio::fs;

const INJECTION_TTL: time::Duration = time::Duration::days(3);
const ORDINARY_TTL: time::Duration = time::Duration::days(7);

impl App {
    pub(super) fn start_retention(self: &Arc<Self>) {
        let app = self.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(60 * 60));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tick.tick().await;
                sweep_at(
                    &app,
                    app.cfg.ordinary_thread_retention,
                    OffsetDateTime::now_utc(),
                )
                .await;
            }
        });
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    JobMade,
    Ordinary,
}

/// A malformed record is not an idle thread. Use the same clock for both checks.
fn due(
    meta: &ThreadMeta,
    pending: usize,
    now: OffsetDateTime,
) -> Result<Option<Class>, &'static str> {
    match meta.status.as_str() {
        RUNNING => return Ok(None),
        IDLE | CLOSED => {}
        _ => return Err("status"),
    }
    if pending != 0 || meta.waiting_for_user.is_some() {
        return Ok(None);
    }
    let updated = OffsetDateTime::parse(&meta.updated, &Rfc3339).map_err(|_| "date")?;
    if updated > now {
        return Err("date");
    }
    let (class, ttl) = if meta.created_by_job.is_some() {
        (Class::JobMade, INJECTION_TTL)
    } else {
        (Class::Ordinary, ORDINARY_TTL)
    };
    Ok((updated <= now - ttl).then_some(class))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Kept {
    OwnsJob,
    Busy,
    InUse,
    Contended,
    Changed,
    Unreadable,
    Failed,
}

#[derive(Default, Debug)]
pub(super) struct Sweep {
    pub seen: usize,
    /// Counts in Class order: job-made, ordinary. These precede the live checks.
    pub due: [usize; 2],
    pub chats: BTreeMap<String, [usize; 2]>,
    pub unclear: BTreeMap<&'static str, usize>,
    pub kept: BTreeMap<Kept, usize>,
    pub would_move: usize,
    pub unreadable_jobs: Vec<String>,
    pub moved: usize,
    pub artifact_leftovers: usize,
}

pub(super) async fn sweep_at(app: &Arc<App>, mode: ThreadRetention, now: OffsetDateTime) -> Sweep {
    let started = std::time::Instant::now();
    let (stored, unreadable_jobs) = app.job_store.list_checked().await;
    let mut out = Sweep {
        unreadable_jobs,
        ..Default::default()
    };
    let complete = out.unreadable_jobs.is_empty();
    if !complete {
        tracing::warn!(
            count = out.unreadable_jobs.len(),
            "incomplete job list; skipping all thread moves"
        );
    }
    let mut owners: HashSet<String> = stored.into_iter().map(|j| j.thread).collect();
    owners.extend(app.jobs.read().await.iter().map(|j| j.thread.clone()));

    for chat in app.store.list_chats().await {
        let root = app.store.chat_dir(&chat.id);
        if !ids::is_ulid(&chat.id) || !fs::symlink_metadata(&root).await.is_ok_and(|m| m.is_dir()) {
            continue;
        }
        for (meta, pending) in app.store.thread_states(&chat.id).await {
            out.seen += 1;
            if meta.created_by_job.is_none() && mode == ThreadRetention::Off {
                continue;
            }
            let class = match due(&meta, pending, now) {
                Ok(None) => continue,
                Err(reason) => {
                    *out.unclear.entry(reason).or_default() += 1;
                    tracing::warn!(thread = %meta.id, reason, "invalid thread state; skipping retention");
                    continue;
                }
                Ok(Some(class)) => class,
            };
            out.due[class as usize] += 1;
            out.chats.entry(chat.id.clone()).or_default()[class as usize] += 1;
            let apply = complete && (class == Class::JobMade || mode == ThreadRetention::Apply);
            let result = if owners.contains(&meta.id) {
                Err(Kept::OwnsJob)
            } else if apply {
                retire(app, &chat.id, &meta, now).await
            } else {
                // A report is advisory: never take a handle out of circulation just to count it.
                let h = app.peek(&meta.id);
                if h.as_ref().is_some_and(|h| Arc::strong_count(h) > 2) {
                    Err(Kept::InUse)
                } else {
                    still_quiet(app, &chat.id, &meta, now, h.as_deref()).await
                }
            };
            match result {
                Ok(()) if apply => out.moved += 1,
                Ok(()) => out.would_move += 1,
                Err(reason) => *out.kept.entry(reason).or_default() += 1,
            }
        }
        out.artifact_leftovers += orphan_artifacts(app, &chat.id).await;
    }
    let stamp = |at: OffsetDateTime| at.format(&Rfc3339).unwrap_or_default();
    tracing::info!(
        ?mode, now = %stamp(now),
        job_cutoff = %stamp(now - INJECTION_TTL), ordinary_cutoff = %stamp(now - ORDINARY_TTL),
        seen = out.seen, due_job_made = out.due[0], due_ordinary = out.due[1],
        due_per_chat = ?out.chats, unclear = ?out.unclear, kept = ?out.kept,
        would_move = out.would_move, moved = out.moved, artifact_leftovers = out.artifact_leftovers,
        ms = started.elapsed().as_millis() as u64, "retention sweep"
    );
    out
}

/// A failed second rename or an unreadable state can both leave an unclaimed directory.
/// Report it; neither case authorizes deleting it.
async fn orphan_artifacts(app: &App, chat_id: &str) -> usize {
    let root = app.store.chat_dir(chat_id).join("artifacts");
    if !fs::symlink_metadata(&root).await.is_ok_and(|m| m.is_dir()) {
        return 0;
    }
    let Ok(mut rd) = fs::read_dir(root).await else {
        return 0;
    };
    let mut count = 0;
    while let Ok(Some(entry)) = rd.next_entry().await {
        let Some(id) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if ids::is_ulid(&id)
            && !app.thread_in_chat(chat_id, &id)
            && entry.file_type().await.is_ok_and(|t| t.is_dir())
        {
            tracing::warn!(chat = %chat_id, thread = %id, "orphan artifacts left in place");
            count += 1;
        }
    }
    count
}

async fn retire(
    app: &Arc<App>,
    chat: &str,
    meta: &ThreadMeta,
    now: OffsetDateTime,
) -> Result<(), Kept> {
    let _moves = app.moves.try_write().map_err(|_| Kept::Contended)?;
    let _loading = app.loading.try_lock().map_err(|_| Kept::Contended)?;
    if !app.thread_in_chat(chat, &meta.id) {
        return Err(Kept::Changed);
    }
    // An outstanding Arc can still post or reopen without the turn gate. Check uniqueness
    // and take the handle under the same lock: peek misses, and a cold load waits for us.
    let h = {
        let mut threads = app.threads.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(slot) = threads.get_mut(&meta.id) {
            Arc::get_mut(slot).ok_or(Kept::InUse)?;
        }
        threads.remove(&meta.id)
    };
    let result = match still_quiet(app, chat, meta, now, h.as_deref()).await {
        Err(reason) => Err(reason),
        Ok(()) => app.trash_thread_dir(chat, &meta.id).await.map_err(|error| {
            tracing::warn!(thread = %meta.id, %error, "thread move failed; will retry next sweep");
            Kept::Failed
        }),
    };
    if result.is_err()
        && let Some(h) = h
    {
        app.threads
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(h.id.clone(), h);
    }
    result
}

fn same_record(current: &ThreadMeta, listed: &ThreadMeta) -> bool {
    current.id == listed.id
        && current.chat == listed.chat
        && current.status == listed.status
        && current.updated == listed.updated
        && current.created_by_job == listed.created_by_job
}

pub(super) async fn still_quiet(
    app: &App,
    chat: &str,
    meta: &ThreadMeta,
    now: OffsetDateTime,
    h: Option<&ThreadHandle>,
) -> Result<(), Kept> {
    if meta.chat != chat || !ids::is_ulid(&meta.id) || !app.thread_in_chat(chat, &meta.id) {
        return Err(Kept::Changed);
    }
    if app.jobs.read().await.iter().any(|j| j.thread == meta.id) {
        return Err(Kept::OwnsJob);
    }
    let dir = app.store.thread_dir_path(chat, &meta.id);
    if !fs::symlink_metadata(dir.parent().unwrap())
        .await
        .is_ok_and(|m| m.is_dir())
        || !fs::symlink_metadata(&dir).await.is_ok_and(|m| m.is_dir())
    {
        return Err(Kept::Unreadable);
    }
    for file in ["thread.md", "state.md"] {
        if !fs::symlink_metadata(dir.join(file))
            .await
            .is_ok_and(|m| m.is_file())
        {
            return Err(Kept::Unreadable);
        }
    }
    let (disk, queue) = app
        .store
        .read_thread_state(chat, &meta.id)
        .await
        .map_err(|_| Kept::Unreadable)?;
    if !same_record(&disk, meta) || !matches!(due(&disk, queue.len(), now), Ok(Some(_))) {
        return Err(Kept::Changed);
    }
    let Some(h) = h else { return Ok(()) };
    let _gate = h.gate.try_lock().map_err(|_| Kept::Busy)?;
    let inner = h.lock();
    if !same_record(&inner.meta, meta) {
        return Err(Kept::Changed);
    }
    if !inner.queue.is_empty()
        || inner.meta.waiting_for_user.is_some()
        || inner.phase.as_deref() == Some("compacting")
        || inner.compact_requested
    {
        return Err(Kept::Busy);
    }
    if inner.poisoned {
        return Err(Kept::Unreadable);
    }
    // SSE owns a receiver, not a handle, once its initial snapshot has been sent.
    if inner.tx.receiver_count() > 0 {
        return Err(Kept::InUse);
    }
    Ok(())
}
