//! An ordinary thread and its week: the TTL to the millisecond, in every zone and under
//! every setting of the switch; what keeps a thread here; and the sweep's promises — cold
//! threads go without one being loaded, a thread somebody holds is left alone, a thread that
//! changed since the listing stays, and nothing is moved or said twice.

use super::super::retention::{Kept, still_quiet, sweep_at};
use super::*;
use crate::config::ThreadRetention::{Apply, Off, Report};
use crate::store::{ChatMeta, IDLE, ThreadMeta};
use std::path::PathBuf;
use time::Duration;
use time::format_description::well_known::Rfc3339;

/// A fixed clock: noon, UTC, on 2027-01-15.
fn now() -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(1_800_000_000)
        .unwrap()
        .replace_time(time::Time::from_hms(12, 0, 0).unwrap())
}

fn stamp(at: OffsetDateTime) -> String {
    at.format(&Rfc3339).unwrap()
}

/// The moment a week before `now`.
fn a_week_ago() -> OffsetDateTime {
    now() - Duration::hours(168)
}

/// A fresh service on an empty data dir, and a chat in it.
async fn bed() -> (tempfile::TempDir, Arc<App>, ChatMeta) {
    let dir = tempfile::tempdir().unwrap();
    let app = App::for_tests(dir.path()).await;
    let chat = app
        .store
        .create_chat_with("c", "default", crate::store::MODE_ACT, vec![])
        .await
        .unwrap();
    (dir, app, chat)
}

/// The sweep's last look, at a record the listing made and a handle, as the sweep takes them.
async fn look(
    app: &Arc<App>,
    chat: &str,
    meta: &ThreadMeta,
    h: Option<Arc<ThreadHandle>>,
) -> Result<(), Kept> {
    still_quiet(app, chat, meta, now(), h.as_deref()).await
}

/// A thread in `chat` whose last activity was `updated`.
async fn quiet_thread(app: &Arc<App>, chat: &str, updated: OffsetDateTime) -> String {
    let h = app
        .create_thread(chat, Some("Quiet".to_string()))
        .await
        .unwrap();
    h.lock().meta.updated = stamp(updated);
    h.persist(&app.store).await;
    h.id.clone()
}

/// The same, made by an injection: marked so, and on three days.
async fn job_made_thread(app: &Arc<App>, chat: &str, updated: OffsetDateTime) -> String {
    let h = app
        .create_thread_with_origin(
            chat,
            Some("Made by a job".to_string()),
            Some("01MAKER".to_string()),
        )
        .await
        .unwrap();
    h.lock().meta.updated = stamp(updated);
    h.persist(&app.store).await;
    h.id.clone()
}

fn thread_dir(app: &App, chat: &str, id: &str) -> PathBuf {
    app.store.thread_dir_path(chat, id)
}

fn artifacts_dir(app: &App, chat: &str, id: &str) -> PathBuf {
    app.store.chat_dir(chat).join("artifacts").join(id)
}

#[tokio::test]
async fn an_ordinary_thread_goes_at_a_week_of_quiet_to_the_millisecond() {
    let (_dir, app, chat) = bed().await;
    let inside = quiet_thread(&app, &chat.id, a_week_ago() + Duration::milliseconds(1)).await;
    let exact = quiet_thread(&app, &chat.id, a_week_ago()).await;
    let past = quiet_thread(&app, &chat.id, a_week_ago() - Duration::milliseconds(1)).await;

    let sweep = sweep_at(&app, Apply, now()).await;
    assert_eq!(sweep.seen, 3);
    assert_eq!(sweep.due, [0, 2]);
    assert_eq!(sweep.moved, 2);
    assert!(
        thread_dir(&app, &chat.id, &inside).exists(),
        "a week less a millisecond is not a week"
    );
    assert!(
        !thread_dir(&app, &chat.id, &exact).exists(),
        "a week, exactly, is"
    );
    assert!(!thread_dir(&app, &chat.id, &past).exists());
    assert_eq!(app.store.list_threads(&chat.id).await.len(), 1);
    assert_eq!(app.store.trash_stats().await.0, 2);
}

#[tokio::test]
async fn a_job_made_thread_goes_at_three_days_whatever_the_switch() {
    for mode in [Off, Report, Apply] {
        let (_dir, app, chat) = bed().await;
        let three_days = now() - Duration::hours(72);
        let inside = job_made_thread(&app, &chat.id, three_days + Duration::milliseconds(1)).await;
        let exact = job_made_thread(&app, &chat.id, three_days).await;
        let past = job_made_thread(&app, &chat.id, three_days - Duration::milliseconds(1)).await;

        let sweep = sweep_at(&app, mode, now()).await;
        assert_eq!(sweep.due, [2, 0], "{mode:?}");
        assert_eq!(sweep.moved, 2, "{mode:?}: the switch is not about these");
        assert!(thread_dir(&app, &chat.id, &inside).exists(), "{mode:?}");
        assert!(!thread_dir(&app, &chat.id, &exact).exists(), "{mode:?}");
        assert!(!thread_dir(&app, &chat.id, &past).exists(), "{mode:?}");
    }
}

#[tokio::test]
async fn the_same_moment_written_in_another_zone_is_the_same_moment() {
    assert_eq!(
        stamp(now()),
        "2027-01-15T12:00:00Z",
        "the clock this test is written against"
    );
    let (_dir, app, chat) = bed().await;
    // 2027-01-08T12:00:00Z in Kolkata; a millisecond less old in Tokyo; a millisecond more
    // old in Los Angeles.
    let inside = quiet_thread(&app, &chat.id, now()).await;
    let exact = quiet_thread(&app, &chat.id, now()).await;
    let past = quiet_thread(&app, &chat.id, now()).await;
    for (id, written) in [
        (&inside, "2027-01-08T21:00:00.001+09:00"),
        (&exact, "2027-01-08T17:30:00+05:30"),
        (&past, "2027-01-08T04:59:59.999-07:00"),
    ] {
        let h = app.peek(id).unwrap();
        h.lock().meta.updated = written.into();
        h.persist(&app.store).await;
        drop(h);
    }

    let sweep = sweep_at(&app, Apply, now()).await;
    assert!(sweep.unclear.is_empty(), "each of them is a date");
    assert_eq!(sweep.due, [0, 2]);
    assert_eq!(sweep.moved, 2);
    assert!(thread_dir(&app, &chat.id, &inside).exists());
    assert!(!thread_dir(&app, &chat.id, &exact).exists());
    assert!(!thread_dir(&app, &chat.id, &past).exists());
}

#[tokio::test]
async fn off_leaves_ordinary_threads_altogether() {
    let (_dir, app, chat) = bed().await;
    let old = quiet_thread(&app, &chat.id, now() - Duration::days(30)).await;
    let sweep = sweep_at(&app, Off, now()).await;
    assert_eq!(sweep.seen, 1, "listed, and no more than that");
    assert_eq!(sweep.due, [0, 0]);
    assert_eq!(sweep.would_move, 0);
    assert_eq!(sweep.moved, 0);
    assert!(thread_dir(&app, &chat.id, &old).exists());
}

#[tokio::test]
async fn report_counts_what_apply_then_moves() {
    let (_dir, app, chat) = bed().await;
    let mut due = Vec::new();
    for hours in 0..3 {
        due.push(
            quiet_thread(
                &app,
                &chat.id,
                now() - Duration::hours(200) - Duration::hours(hours),
            )
            .await,
        );
    }
    let young = quiet_thread(&app, &chat.id, now() - Duration::hours(100)).await;

    let sweep = sweep_at(&app, Report, now()).await;
    assert_eq!(sweep.due, [0, 3]);
    assert_eq!(sweep.would_move, 3);
    assert_eq!(sweep.moved, 0);
    assert!(sweep.kept.is_empty());
    assert_eq!(sweep.chats.get(&chat.id), Some(&[0, 3]));
    for id in &due {
        assert!(
            thread_dir(&app, &chat.id, id).exists(),
            "report moves nothing"
        );
    }

    let sweep = sweep_at(&app, Apply, now()).await;
    assert_eq!(sweep.moved, 3, "all of the backlog, on the first pass");
    for id in &due {
        assert!(!thread_dir(&app, &chat.id, id).exists());
    }
    assert!(thread_dir(&app, &chat.id, &young).exists());
    assert_eq!(app.store.trash_stats().await.0, 3);
}

#[tokio::test]
async fn a_closed_thread_ages_like_an_open_one() {
    let (_dir, app, chat) = bed().await;
    let h = app
        .create_thread(&chat.id, Some("Done with".to_string()))
        .await
        .unwrap();
    app.patch_thread(&h, None, Some(crate::store::CLOSED.to_string()), None)
        .await
        .unwrap();
    let id = h.id.clone();
    h.lock().meta.updated = stamp(now() - Duration::hours(169));
    h.persist(&app.store).await;
    drop(h);

    let sweep = sweep_at(&app, Apply, now()).await;
    assert_eq!(sweep.due, [0, 1], "closing a thread is not keeping it");
    assert_eq!(sweep.moved, 1);
    assert!(!thread_dir(&app, &chat.id, &id).exists());
}

#[tokio::test]
async fn a_thread_older_than_the_marker_is_an_ordinary_thread() {
    let (dir, app, chat) = bed().await;
    // Made by an injection before the marker existed: created long ago, last active a week
    // ago. Nothing says so any more, so nothing gets the three days.
    let id = quiet_thread(&app, &chat.id, now() - Duration::days(8)).await;
    let (mut meta, queue) = app.store.read_thread_state(&chat.id, &id).await.unwrap();
    meta.created = stamp(now() - Duration::days(400));
    app.store.write_thread_state(&meta, &queue).await.unwrap();
    drop(app);
    let app = App::for_tests(dir.path()).await;

    let sweep = sweep_at(&app, Report, now()).await;
    assert_eq!(
        sweep.due,
        [0, 1],
        "eight quiet days: over the week, under nothing else"
    );
    assert_eq!(sweep.would_move, 1);
    assert!(thread_dir(&app, &chat.id, &id).exists());
}

#[tokio::test]
async fn a_stamp_that_cannot_be_read_a_future_stamp_and_an_unknown_status_keep_a_thread() {
    let (dir, app, chat) = bed().await;
    let bad = quiet_thread(&app, &chat.id, now() - Duration::days(30)).await;
    let future = quiet_thread(&app, &chat.id, now() - Duration::days(30)).await;
    let unknown = quiet_thread(&app, &chat.id, now() - Duration::days(30)).await;
    for (id, what) in [(&bad, "date"), (&future, "date"), (&unknown, "status")] {
        let (mut meta, queue) = app.store.read_thread_state(&chat.id, id).await.unwrap();
        match what {
            "date" if id == &bad => meta.updated = "yesterday, maybe".into(),
            "date" => meta.updated = stamp(now() + Duration::hours(1)),
            _ => meta.status = "archived".into(),
        }
        app.store.write_thread_state(&meta, &queue).await.unwrap();
    }
    drop(app);
    let app = App::for_tests(dir.path()).await;

    let mut bus = app.bus.subscribe();
    let sweep = sweep_at(&app, Apply, now()).await;
    assert_eq!(sweep.seen, 3);
    assert_eq!(sweep.moved, 0, "a record that cannot say is not moved");
    assert_eq!(sweep.unclear.get("date"), Some(&2));
    assert_eq!(sweep.unclear.get("status"), Some(&1));
    for id in [&bad, &future, &unknown] {
        assert!(thread_dir(&app, &chat.id, id).exists());
    }
    no_deletion_on_bus(&mut bus);
}

#[tokio::test]
async fn a_record_that_names_another_thread_than_its_folder_is_not_swept() {
    let (dir, app, chat) = bed().await;
    let id = quiet_thread(&app, &chat.id, now() - Duration::days(30)).await;
    let (_meta, _queue) = app.store.read_thread_state(&chat.id, &id).await.unwrap();
    let stranger = ids::ulid();
    let state_file = thread_dir(&app, &chat.id, &id).join("state.md");
    let text = tokio::fs::read_to_string(&state_file).await.unwrap();
    assert!(text.contains(&format!("id: {id}")));
    tokio::fs::write(
        &state_file,
        text.replace(&format!("id: {id}"), &format!("id: {stranger}")),
    )
    .await
    .unwrap();
    drop(app);
    let app = App::for_tests(dir.path()).await;

    let sweep = sweep_at(&app, Apply, now()).await;
    assert_eq!(
        sweep.seen, 0,
        "the listing leaves it out: which thread it is, it cannot say"
    );
    assert_eq!(sweep.moved, 0);
    assert!(thread_dir(&app, &chat.id, &id).exists());
    assert!(!thread_dir(&app, &chat.id, &stranger).exists());
}
#[tokio::test]
async fn forty_cold_threads_go_without_one_being_loaded() {
    let (dir, app, chat) = bed().await;
    let mut ids = Vec::new();
    for hours in 0..40 {
        ids.push(
            quiet_thread(
                &app,
                &chat.id,
                now() - Duration::hours(200) - Duration::hours(hours),
            )
            .await,
        );
    }
    // A transcript no reader would accept as it is: the sweep reads no transcript, so it goes
    // unread and unrepaired, exactly as written.
    tokio::fs::write(
        thread_dir(&app, &chat.id, &ids[0]).join("thread.md"),
        "not a transcript",
    )
    .await
    .unwrap();
    let upload = app
        .store
        .workspace_dir(&chat.id)
        .join("attachments/shared.txt");
    std::fs::create_dir_all(upload.parent().unwrap()).unwrap();
    std::fs::write(&upload, "keep upload").unwrap();
    app.store
        .write_memory(&chat.id, "note.md", "keep memory")
        .await
        .unwrap();
    let chat_file = app.store.chat_dir(&chat.id).join("chat.md");
    let before = std::fs::read(&chat_file).unwrap();
    drop(app);
    let app = App::for_tests(dir.path()).await;
    assert!(
        app.threads
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty()
    );

    let sweep = sweep_at(&app, Apply, now()).await;
    assert_eq!(sweep.due, [0, 40]);
    assert_eq!(sweep.moved, 40);
    assert!(
        app.threads
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty(),
        "and nothing was loaded to do it"
    );
    assert!(
        app.chat_of
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty()
    );
    assert!(app.store.list_threads(&chat.id).await.is_empty());
    assert_eq!(std::fs::read(chat_file).unwrap(), before);
    assert_eq!(std::fs::read_to_string(upload).unwrap(), "keep upload");
    assert_eq!(
        app.store.read_memory(&chat.id, "note.md").await.unwrap(),
        "keep memory"
    );
    let gone = app.thread(&ids[0]).await.err().expect("the thread is gone");
    assert_eq!(gone.status, axum::http::StatusCode::NOT_FOUND);
    let trashed: Vec<_> = std::fs::read_dir(dir.path().join("trash"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().ends_with(&format!("-{}", ids[0])))
        })
        .collect();
    assert_eq!(trashed.len(), 1);
    assert_eq!(
        std::fs::read_to_string(trashed[0].join("thread.md")).unwrap(),
        "not a transcript"
    );

    // The folder still works: the next thread is made in it.
    let next = app
        .create_thread(&chat.id, Some("Next".to_string()))
        .await
        .unwrap();
    assert!(thread_dir(&app, &chat.id, &next.id).exists());
    assert_eq!(app.store.list_threads(&chat.id).await.len(), 1);
}

#[tokio::test]
async fn what_holds_a_thread_keeps_it_until_released() {
    let (_dir, app, chat) = bed().await;
    let id = quiet_thread(&app, &chat.id, now() - Duration::hours(200)).await;

    // A fold in progress: said on the thread itself, by a handle nobody else holds.
    app.peek(&id).unwrap().lock().phase = Some("compacting".to_string());
    let sweep = sweep_at(&app, Apply, now()).await;
    assert_eq!(sweep.moved, 0);
    assert_eq!(sweep.kept.get(&Kept::Busy), Some(&1));
    app.peek(&id).unwrap().lock().phase = None;

    // A load in flight.
    let loading = app.loading.lock().await;
    let sweep = sweep_at(&app, Apply, now()).await;
    assert_eq!(sweep.moved, 0);
    assert_eq!(sweep.kept.get(&Kept::Contended), Some(&1));
    drop(loading);

    // An emptying of the trash, a chat deletion, another move.
    let moves = app.moves.write().await;
    let sweep = sweep_at(&app, Apply, now()).await;
    assert_eq!(sweep.moved, 0);
    assert_eq!(sweep.kept.get(&Kept::Contended), Some(&1));
    drop(moves);

    let sweep = sweep_at(&app, Apply, now()).await;
    assert_eq!(sweep.moved, 1, "nothing holding it any more, it goes");
    assert!(!thread_dir(&app, &chat.id, &id).exists());
}

#[tokio::test]
async fn a_disabled_job_and_one_writing_elsewhere_still_keep_their_thread() {
    let (_dir, app, chat) = bed().await;
    let owner = quiet_thread(&app, &chat.id, now() - Duration::hours(200)).await;
    let job = app
        .create_job(JobPatch {
            thread: Some(owner.clone()),
            prompt: Some("poem".to_string()),
            schedule: Some("0 6 * * *".to_string()),
            target: Some(jobs::TARGET_NEW_THREAD.to_string()),
            enabled: Some(false),
            ..Default::default()
        })
        .await
        .unwrap();
    let sweep = sweep_at(&app, Apply, now()).await;
    assert_eq!(sweep.due, [0, 1]);
    assert_eq!(
        sweep.moved, 0,
        "disabled, and writing nowhere near it: still its thread"
    );
    assert_eq!(sweep.kept.get(&Kept::OwnsJob), Some(&1));
    assert!(thread_dir(&app, &chat.id, &owner).exists());

    app.delete_job(job["id"].as_str().unwrap()).await.unwrap();
    let sweep = sweep_at(&app, Apply, now()).await;
    assert_eq!(sweep.moved, 1, "the last job gone, the week applies");
}

#[tokio::test]
async fn a_job_moved_to_another_thread_moves_its_protection() {
    let (_dir, app, chat) = bed().await;
    let first = quiet_thread(&app, &chat.id, now() - Duration::hours(200)).await;
    let second = quiet_thread(&app, &chat.id, now() - Duration::hours(200)).await;
    let job = app
        .create_job(JobPatch {
            thread: Some(first.clone()),
            prompt: Some("poem".to_string()),
            schedule: Some("0 6 * * *".to_string()),
            ..Default::default()
        })
        .await
        .unwrap();
    let id = job["id"].as_str().unwrap().to_string();
    let (stale, body) = app.job_store.read(&id).await.unwrap();
    app.update_job(
        &id,
        JobPatch {
            thread: Some(second.clone()),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    let sweep = sweep_at(&app, Apply, now()).await;
    assert_eq!(
        sweep.moved, 1,
        "the thread the job left is an ordinary one again"
    );
    assert!(!thread_dir(&app, &chat.id, &first).exists());
    assert!(thread_dir(&app, &chat.id, &second).exists());
    assert_eq!(sweep.kept.get(&Kept::OwnsJob), Some(&1));
    assert!(
        app.save_job(stale, &body).await.is_err(),
        "a late run cannot undo the reassignment"
    );
    assert_eq!(app.job_store.read(&id).await.unwrap().0.thread, second);
    assert_eq!(
        app.jobs
            .read()
            .await
            .iter()
            .find(|j| j.id == id)
            .unwrap()
            .thread,
        second
    );
}

#[tokio::test]
async fn a_job_aimed_at_a_thread_between_the_listing_and_the_move_keeps_it() {
    let (_dir, app, chat) = bed().await;
    let id = quiet_thread(&app, &chat.id, now() - Duration::hours(200)).await;
    // The move is held off just after the listing; meanwhile a job comes to name the thread.
    let loading = app.loading.lock().await;
    assert_eq!(
        sweep_at(&app, Apply, now())
            .await
            .kept
            .get(&Kept::Contended),
        Some(&1)
    );
    let job = app
        .create_job(JobPatch {
            thread: Some(id.clone()),
            prompt: Some("poem".to_string()),
            schedule: Some("0 6 * * *".to_string()),
            ..Default::default()
        })
        .await
        .unwrap();
    drop(loading);

    let mut bus = app.bus.subscribe();
    let sweep = sweep_at(&app, Apply, now()).await;
    assert_eq!(sweep.moved, 0, "the last look reads the jobs again");
    assert_eq!(sweep.kept.get(&Kept::OwnsJob), Some(&1));
    assert!(thread_dir(&app, &chat.id, &id).exists());
    assert_eq!(
        app.jobs
            .read()
            .await
            .iter()
            .filter(|j| j.thread == id)
            .count(),
        1
    );
    no_deletion_on_bus(&mut bus);

    app.delete_job(job["id"].as_str().unwrap()).await.unwrap();
    assert_eq!(sweep_at(&app, Apply, now()).await.moved, 1);
}

#[tokio::test]
async fn the_last_look_sees_what_changed_since_the_listing() {
    let (_dir, app, chat) = bed().await;
    let id = quiet_thread(&app, &chat.id, now() - Duration::hours(200)).await;
    // The listing, as the sweep made it; and the owners as they were then.
    let (listed, _) = app.store.thread_states(&chat.id).await.remove(0);
    // Nothing happened: it goes.
    assert_eq!(look(&app, &chat.id, &listed, None).await, Ok(()));
    assert_eq!(look(&app, &chat.id, &listed, app.peek(&id)).await, Ok(()));

    // A rename: a new record, and its week starts over at a clock that is not this test's.
    let h = app.peek(&id).unwrap();
    app.patch_thread(&h, Some("Renamed meanwhile".to_string()), None, None)
        .await
        .unwrap();
    assert_eq!(
        look(&app, &chat.id, &listed, None).await,
        Err(Kept::Changed),
        "not the record the listing saw"
    );
    // Keep the test independent of wall-clock patch timestamps.
    h.lock().meta.updated = stamp(a_week_ago());
    h.persist(&app.store).await;
    let (listed, _) = app.store.thread_states(&chat.id).await.remove(0);
    assert_eq!(look(&app, &chat.id, &listed, app.peek(&id)).await, Ok(()));

    // Closed, then reopened: each is activity.
    app.patch_thread(&h, None, Some(crate::store::CLOSED.to_string()), None)
        .await
        .unwrap();
    assert_eq!(
        look(&app, &chat.id, &listed, None).await,
        Err(Kept::Changed)
    );
    let (listed, _) = app.store.thread_states(&chat.id).await.remove(0);
    app.patch_thread(&h, None, Some(IDLE.to_string()), None)
        .await
        .unwrap();
    assert_eq!(
        look(&app, &chat.id, &listed, None).await,
        Err(Kept::Changed)
    );
    let (listed, _) = app.store.thread_states(&chat.id).await.remove(0);

    // A message waiting to be sent, as a post leaves it.
    {
        let mut inner = h.lock();
        inner.meta.updated = stamp(now());
        inner.queue.push_back(crate::store::Queued {
            id: "m1".to_string(),
            ts: ids::now_rfc3339(),
            text: "kept".to_string(),
            when: crate::store::Delivery::Queue,
            job: None,
            attachments: vec![],
        });
    }
    h.persist(&app.store).await;
    assert_eq!(
        look(&app, &chat.id, &listed, app.peek(&id)).await,
        Err(Kept::Changed)
    );
    drop(h);
    let h = app.peek(&id).unwrap();
    h.lock().queue.clear();
    h.lock().meta.updated = stamp(now() - Duration::hours(200));
    h.persist(&app.store).await;
    let (listed, _) = app.store.thread_states(&chat.id).await.remove(0);

    // A job come to name it: kept, though the listing's owners knew nothing of it.
    let job = app
        .create_job(JobPatch {
            thread: Some(id.clone()),
            prompt: Some("poem".to_string()),
            schedule: Some("0 6 * * *".to_string()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(
        look(&app, &chat.id, &listed, None).await,
        Err(Kept::OwnsJob)
    );
    app.delete_job(job["id"].as_str().unwrap()).await.unwrap();
    assert_eq!(look(&app, &chat.id, &listed, app.peek(&id)).await, Ok(()));
    drop(h);

    // Deleted by hand: gone, and gone for the sweep too.
    app.delete_thread(app.peek(&id).unwrap()).await.unwrap();
    assert_eq!(
        look(&app, &chat.id, &listed, None).await,
        Err(Kept::Changed)
    );
    assert_eq!(app.store.trash_stats().await.0, 1, "once");
}

#[tokio::test]
async fn a_chat_deleted_between_the_listing_and_the_move_is_not_swept_again() {
    let (_dir, app, chat) = bed().await;
    let first = quiet_thread(&app, &chat.id, now() - Duration::hours(200)).await;
    let second = quiet_thread(&app, &chat.id, now() - Duration::hours(200)).await;
    let mut bus = app.bus.subscribe();
    let loading = app.loading.lock().await;
    let held = sweep_at(&app, Apply, now()).await;
    assert_eq!(held.kept.get(&Kept::Contended), Some(&2));
    app.delete_chat(&chat.id).await.unwrap();
    drop(loading);

    let sweep = sweep_at(&app, Apply, now()).await;
    assert_eq!(sweep.seen, 0, "the chat is gone, and its threads with it");
    assert_eq!(sweep.moved, 0);
    let said = bus_events(&mut bus);
    let deleted: Vec<_> = said
        .iter()
        .filter(|e| e["type"] == "thread_deleted")
        .map(|e| e["data"]["id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(deleted.len(), 2, "each thread, once");
    assert!(deleted.contains(&first) && deleted.contains(&second));
    assert_eq!(
        said.iter().filter(|e| e["type"] == "chat_deleted").count(),
        1
    );
    let (trashed, _) = app.store.trash_stats().await;
    assert_eq!(trashed, 3, "each thread once, and the folder once: no more");
}

#[tokio::test]
async fn artifacts_without_a_thread_are_listed_and_left_alone() {
    let (_dir, app, chat) = bed().await;
    let id = quiet_thread(&app, &chat.id, now() - Duration::hours(200)).await;
    tokio::fs::create_dir_all(artifacts_dir(&app, &chat.id, &id))
        .await
        .unwrap();
    assert_eq!(sweep_at(&app, Apply, now()).await.moved, 1);

    // What a half-finished move leaves: the thread is in the trash, its artifacts are not.
    let leftover = artifacts_dir(&app, &chat.id, &id);
    tokio::fs::create_dir_all(&leftover).await.unwrap();
    tokio::fs::write(leftover.join("report.txt"), "kept")
        .await
        .unwrap();
    let sweep = sweep_at(&app, Apply, now()).await;
    assert_eq!(sweep.moved, 0);
    assert_eq!(sweep.artifact_leftovers, 1, "found again, and named");
    assert_eq!(
        tokio::fs::read_to_string(leftover.join("report.txt"))
            .await
            .unwrap(),
        "kept",
        "never touched: whether to move it is for a person to say"
    );
}

#[tokio::test]
async fn a_thread_goes_even_if_its_artifacts_will_not_follow() {
    let (_dir, app, chat) = bed().await;
    let id = quiet_thread(&app, &chat.id, now() - Duration::hours(200)).await;
    let leftover = artifacts_dir(&app, &chat.id, &id);
    tokio::fs::create_dir_all(&leftover).await.unwrap();
    tokio::fs::write(leftover.join("report.txt"), "kept")
        .await
        .unwrap();
    // The artifacts folder cannot be written to, so nothing leaves it.
    let root = app.store.chat_dir(&chat.id).join("artifacts");
    let original = tokio::fs::metadata(&root).await.unwrap().permissions();
    let mut perms = original.clone();
    perms.set_readonly(true);
    tokio::fs::set_permissions(&root, perms).await.unwrap();
    if std::fs::File::create(root.join("probe")).is_ok() {
        // Root is stopped by no permission bit: the rename would not fail, and neither may this.
        std::fs::set_permissions(&root, original).unwrap();
        std::fs::remove_file(root.join("probe")).unwrap();
        return;
    }

    let mut bus = app.bus.subscribe();
    let sweep = sweep_at(&app, Apply, now()).await;
    assert_eq!(sweep.moved, 1, "the transcript move is the commit: it went");
    assert_eq!(sweep.kept.get(&Kept::Failed), None, "and is no failure");
    assert_eq!(sweep.artifact_leftovers, 1);
    assert!(!thread_dir(&app, &chat.id, &id).exists());
    assert!(leftover.exists(), "not rolled back, and not taken along");
    let deleted = deleted_on_bus(&mut bus);
    assert_eq!(deleted["data"]["id"], json!(id));
    assert_eq!(
        app.thread(&id)
            .await
            .err()
            .expect("the thread is gone")
            .status,
        axum::http::StatusCode::NOT_FOUND
    );

    // The next pass finds the leftovers again, and moves nothing.
    let again = sweep_at(&app, Apply, now()).await;
    assert_eq!(again.moved, 0);
    assert_eq!(again.artifact_leftovers, 1);
    no_deletion_on_bus(&mut bus);

    std::fs::set_permissions(&root, original).unwrap();
}

#[tokio::test]
async fn after_a_restart_a_moved_thread_stays_moved_and_a_restored_one_stays() {
    let (dir, app, chat) = bed().await;
    let id = quiet_thread(&app, &chat.id, now() - Duration::hours(200)).await;
    drop(app);
    let app = App::for_tests(dir.path()).await;
    assert_eq!(sweep_at(&app, Apply, now()).await.moved, 1);
    drop(app);

    let app = App::for_tests(dir.path()).await;
    assert_eq!(
        app.thread(&id)
            .await
            .err()
            .expect("the thread is gone")
            .status,
        axum::http::StatusCode::NOT_FOUND,
        "nothing is revived by a restart"
    );
    assert!(app.store.list_threads(&chat.id).await.is_empty());

    // Restored by hand: back in its folder, its record saying it was active just now.
    let trashed = std::fs::read_dir(dir.path().join("trash"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().ends_with(&format!("-{id}")))
        })
        .expect("the thread is in the trash");
    std::fs::rename(&trashed, thread_dir(&app, &chat.id, &id)).unwrap();
    let (mut meta, queue) = app.store.read_thread_state(&chat.id, &id).await.unwrap();
    meta.updated = stamp(OffsetDateTime::now_utc());
    app.store.write_thread_state(&meta, &queue).await.unwrap();
    drop(app);
    let app = App::for_tests(dir.path()).await;

    let sweep = sweep_at(&app, Apply, OffsetDateTime::now_utc() + Duration::hours(1)).await;
    assert_eq!(sweep.moved, 0, "a restored thread starts its week over");
    assert!(thread_dir(&app, &chat.id, &id).exists());
    assert_eq!(app.store.list_threads(&chat.id).await.len(), 1);
}
