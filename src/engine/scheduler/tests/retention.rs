//! Retention: the threads a job opened go to the trash once they have been quiet for
//! three days — and nothing else goes, whatever its age or state.

use super::super::retention::{retire, trash_expired_injection_threads_at};
use super::delivery::{fresh_job, threads_in};
use super::*;
use crate::engine::testkit::*;
use crate::store::{IDLE, RUNNING};
use std::time::Instant;
use time::format_description::well_known::Rfc3339;

/// A clock three days and an hour out: anything quiet since it was made is due.
fn three_days_out() -> OffsetDateTime {
    OffsetDateTime::now_utc() + time::Duration::hours(73)
}

/// The auto-created thread in `chat` that is not the owner's, once its turn has settled.
async fn auto_thread(app: &Arc<App>, chat: &str, owner: &str) -> crate::store::ThreadMeta {
    let metas = threads_in(app, chat, 2).await;
    let meta = metas
        .into_iter()
        .find(|m| m.id != owner)
        .expect("the job opened a thread");
    settled(app, &meta.id).await;
    meta
}

/// Wait until the injected work has fully run: the queue drained, the thread idle, and
/// the gate free. A kick holds the gate from the moment it wakes until the last turn
/// returns, so all three at once can only be true after the injection is done — not
/// before it starts, and not while a turn is in flight.
async fn settled(app: &Arc<App>, thread_id: &str) {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(h) = app.peek(thread_id)
            && h.status() == IDLE
            && h.queue().is_empty()
            && h.gate.try_lock().is_ok()
        {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the thread never settled out of its injection"
        );
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
}

#[tokio::test]
async fn an_idle_injection_thread_older_than_three_days_goes_to_the_trash() {
    let (_dir, app, chat, owner) = script_bed().await;
    let id = fresh_job(
        &app,
        &owner.id,
        "-- Watcher\ninject{ text = \"all quiet\" }\nreturn \"ok\"",
        true,
    )
    .await;
    app.run_job_now(&id).await.unwrap();
    let auto = auto_thread(&app, &chat.id, &owner.id).await;

    // Artifacts live outside the thread dir; they must go with it.
    let artifacts = app
        .store
        .chat_dir(&chat.id)
        .join("artifacts")
        .join(&auto.id);
    tokio::fs::create_dir_all(&artifacts).await.unwrap();
    tokio::fs::write(artifacts.join("report.txt"), "all quiet")
        .await
        .unwrap();

    let mut bus = app.bus.subscribe();
    let swept = trash_expired_injection_threads_at(&app, three_days_out()).await;
    assert_eq!(swept, 1);

    let metas = app.store.list_threads(&chat.id).await;
    assert_eq!(metas.len(), 1, "only the owner remains");
    assert!(!app.store.thread_dir_path(&chat.id, &auto.id).exists());
    assert!(!artifacts.exists(), "the artifacts went with it");
    let (trashed, _) = app.store.trash_stats().await;
    assert!(trashed >= 2, "thread and artifacts, in the trash");

    let deleted = loop {
        let event = tokio::time::timeout(Duration::from_secs(5), bus.recv())
            .await
            .expect("the event arrives")
            .expect("the bus is alive");
        if event["type"] == "thread_deleted" {
            break event;
        }
    };
    assert_eq!(deleted["data"]["id"], json!(auto.id));
    assert_eq!(deleted["data"]["chat"], json!(chat.id));
    assert_eq!(owner.status(), IDLE, "the owner is untouched");
}

#[tokio::test]
async fn a_young_injection_thread_stays() {
    let (_dir, app, chat, owner) = script_bed().await;
    let id = fresh_job(
        &app,
        &owner.id,
        "-- Watcher\ninject{ text = \"ok\" }\nreturn \"ok\"",
        true,
    )
    .await;
    app.run_job_now(&id).await.unwrap();
    let _auto = auto_thread(&app, &chat.id, &owner.id).await;
    // Twenty-three hours out, the thread is still a day short of the TTL.
    let now = OffsetDateTime::now_utc() + time::Duration::hours(23);
    let swept = trash_expired_injection_threads_at(&app, now).await;
    assert_eq!(swept, 0);
    assert_eq!(app.store.list_threads(&chat.id).await.len(), 2);
}

#[tokio::test]
async fn threads_no_job_made_are_never_swept() {
    let (_dir, app, chat, _owner) = script_bed().await;
    let manual = app
        .create_thread(&chat.id, Some("Manual".to_string()))
        .await
        .unwrap();
    assert!(manual.meta().created_by_job.is_none());
    let swept = trash_expired_injection_threads_at(&app, three_days_out()).await;
    assert_eq!(swept, 0, "the first sweep deletes nothing unmarked");
    assert_eq!(app.store.list_threads(&chat.id).await.len(), 2);
}

#[tokio::test]
async fn a_thread_that_owns_a_job_stays() {
    let (_dir, app, chat, owner) = script_bed().await;
    let id = fresh_job(
        &app,
        &owner.id,
        "-- Watcher\ninject{ text = \"ok\" }\nreturn \"ok\"",
        true,
    )
    .await;
    app.run_job_now(&id).await.unwrap();
    let auto = auto_thread(&app, &chat.id, &owner.id).await;
    // The user made the auto thread the owner of a job of its own.
    app.create_job(JobPatch {
        thread: Some(auto.id.clone()),
        prompt: Some("poem".to_string()),
        schedule: Some("0 6 * * *".to_string()),
        ..Default::default()
    })
    .await
    .unwrap();
    let swept = trash_expired_injection_threads_at(&app, three_days_out()).await;
    assert_eq!(swept, 0, "deleting it would break the job's delivery");
    assert_eq!(app.store.list_threads(&chat.id).await.len(), 2);
    let _ = id;
}

#[tokio::test]
async fn deleting_the_job_does_not_cancel_retention() {
    let (_dir, app, chat, owner) = script_bed().await;
    let id = fresh_job(
        &app,
        &owner.id,
        "-- Watcher\ninject{ text = \"ok\" }\nreturn \"ok\"",
        true,
    )
    .await;
    app.run_job_now(&id).await.unwrap();
    let _auto = auto_thread(&app, &chat.id, &owner.id).await;
    app.delete_job(&id).await.unwrap();
    let swept = trash_expired_injection_threads_at(&app, three_days_out()).await;
    assert_eq!(swept, 1, "the marker outlives the job");
    assert_eq!(app.store.list_threads(&chat.id).await.len(), 1);
}

#[tokio::test]
async fn a_running_thread_stays_and_its_turn_is_not_cancelled() {
    let (_dir, app, chat, owner) = script_bed().await;
    let id = fresh_job(
        &app,
        &owner.id,
        "-- Watcher\ninject{ text = \"ok\" }\nreturn \"ok\"",
        true,
    )
    .await;
    app.run_job_now(&id).await.unwrap();
    let auto = auto_thread(&app, &chat.id, &owner.id).await;
    let h = app.peek(&auto.id).expect("loaded");
    h.set_status(RUNNING);
    let swept = trash_expired_injection_threads_at(&app, three_days_out()).await;
    assert_eq!(swept, 0);
    assert_eq!(h.status(), RUNNING, "the running turn was left alone");
    h.set_status(IDLE);
}

#[tokio::test]
async fn a_thread_waiting_or_queued_stays() {
    let (_dir, app, chat, owner) = script_bed().await;
    let id = fresh_job(
        &app,
        &owner.id,
        "-- Watcher\ninject{ text = \"ok\" }\nreturn \"ok\"",
        true,
    )
    .await;
    app.run_job_now(&id).await.unwrap();
    let auto = auto_thread(&app, &chat.id, &owner.id).await;
    let h = app.peek(&auto.id).expect("loaded");
    h.set_pending_for_tests(Some(crate::store::PendingQuestion {
        id: "q1".to_string(),
        question: "Which report?".to_string(),
        choices: vec![],
        expires: ids::now_rfc3339(),
        action_token: String::new(),
    }));
    let swept = trash_expired_injection_threads_at(&app, three_days_out()).await;
    assert_eq!(swept, 0, "an open question keeps it");
    h.set_pending_for_tests(None);
    h.lock().queue.push_back(crate::store::Queued {
        id: "m1".to_string(),
        ts: ids::now_rfc3339(),
        text: "still here".to_string(),
        when: crate::store::Delivery::Queue,
        job: None,
        attachments: vec![],
    });
    let swept = trash_expired_injection_threads_at(&app, three_days_out()).await;
    assert_eq!(swept, 0, "undelivered work keeps it");
}

#[tokio::test]
async fn a_compacting_thread_stays() {
    let (_dir, app, chat, owner) = script_bed().await;
    let id = fresh_job(
        &app,
        &owner.id,
        "-- Watcher\ninject{ text = \"ok\" }\nreturn \"ok\"",
        true,
    )
    .await;
    app.run_job_now(&id).await.unwrap();
    let auto = auto_thread(&app, &chat.id, &owner.id).await;
    let h = app.peek(&auto.id).expect("loaded");
    h.lock().phase = Some("compacting".to_string());
    let swept = trash_expired_injection_threads_at(&app, three_days_out()).await;
    assert_eq!(swept, 0, "a fold in progress keeps it");
}

#[tokio::test]
async fn a_rename_postpones_the_sweep() {
    let (_dir, app, chat, owner) = script_bed().await;
    let id = fresh_job(
        &app,
        &owner.id,
        "-- Watcher\ninject{ text = \"ok\" }\nreturn \"ok\"",
        true,
    )
    .await;
    app.run_job_now(&id).await.unwrap();
    let auto = auto_thread(&app, &chat.id, &owner.id).await;
    let h = app.peek(&auto.id).expect("loaded");
    // Age the thread on disk and in memory, the way three days would have.
    let old = (OffsetDateTime::now_utc() - time::Duration::hours(73))
        .format(&Rfc3339)
        .unwrap();
    h.lock().meta.updated = old;
    h.persist(&app.store).await;
    app.patch_thread(&h, Some("Renamed by hand".to_string()), None, None)
        .await
        .unwrap();
    // One hour short of the TTL: it would have gone an hour ago, had no one renamed it.
    let now = OffsetDateTime::now_utc() + time::Duration::hours(71);
    let swept = trash_expired_injection_threads_at(&app, now).await;
    assert_eq!(swept, 0, "last activity is the rename, not the injection");
    assert_eq!(app.store.list_threads(&chat.id).await.len(), 2);
}

#[tokio::test]
async fn the_sweep_continues_past_a_thread_that_is_no_longer_due() {
    let (_dir, app, chat, owner) = script_bed().await;
    let id = fresh_job(
        &app,
        &owner.id,
        "-- Watcher\ninject{ text = \"one\" }\nreturn \"ok\"",
        true,
    )
    .await;
    app.run_job_now(&id).await.unwrap();
    let first = auto_thread(&app, &chat.id, &owner.id).await;
    let id2 = fresh_job(
        &app,
        &owner.id,
        "-- Watcher two\ninject{ text = \"two\" }\nreturn \"ok\"",
        true,
    )
    .await;
    app.run_job_now(&id2).await.unwrap();
    let second = auto_thread(&app, &chat.id, &owner.id).await;
    assert_ne!(first.id, second.id);
    // The second one became the owner of a job meanwhile: one candidate's change of
    // fortune must not cancel the other's retirement.
    app.create_job(JobPatch {
        thread: Some(second.id.clone()),
        prompt: Some("poem".to_string()),
        schedule: Some("0 6 * * *".to_string()),
        ..Default::default()
    })
    .await
    .unwrap();
    let swept = trash_expired_injection_threads_at(&app, three_days_out()).await;
    assert_eq!(swept, 1, "the first went, the second stayed");
    let metas = app.store.list_threads(&chat.id).await;
    assert_eq!(metas.len(), 2);
    assert!(metas.iter().any(|m| m.id == second.id));
    assert!(!metas.iter().any(|m| m.id == first.id));
}

#[tokio::test]
async fn an_unparseable_stamp_never_expires() {
    let (_dir, app, chat, owner) = script_bed().await;
    let id = fresh_job(
        &app,
        &owner.id,
        "-- Watcher\ninject{ text = \"ok\" }\nreturn \"ok\"",
        true,
    )
    .await;
    app.run_job_now(&id).await.unwrap();
    let auto = auto_thread(&app, &chat.id, &owner.id).await;
    let h = app.peek(&auto.id).expect("loaded");
    {
        let mut inner = h.lock();
        inner.meta.updated = "not a stamp".to_string();
    }
    let swept = trash_expired_injection_threads_at(&app, three_days_out()).await;
    assert_eq!(swept, 0, "a stamp it cannot read is a stamp it cannot age");
}

#[tokio::test]
async fn a_failed_trash_move_leaves_the_thread_loaded_and_idle() {
    let (_dir, app, chat, owner) = script_bed().await;
    let id = fresh_job(
        &app,
        &owner.id,
        "-- Watcher\ninject{ text = \"ok\" }\nreturn \"ok\"",
        true,
    )
    .await;
    app.run_job_now(&id).await.unwrap();
    let auto = auto_thread(&app, &chat.id, &owner.id).await;
    let h = app.peek(&auto.id).expect("loaded");

    // Force Store::trash's rename to fail after the live handle and gate are available.
    let source = app.store.thread_dir_path(&chat.id, &auto.id);
    let beside = source.with_file_name(format!("{}-missing", auto.id));
    tokio::fs::rename(&source, &beside).await.unwrap();
    let mut bus = app.bus.subscribe();

    let error = retire(&app, &auto.id, three_days_out())
        .await
        .expect_err("the missing source cannot be moved to trash");
    assert!(!error.message.is_empty());
    assert_eq!(h.status(), IDLE, "the failed deletion is rolled back");
    assert!(app.peek(&auto.id).is_some(), "the live map kept it");
    assert!(
        app.thread(&auto.id).await.is_ok(),
        "the surviving thread can still be addressed"
    );
    assert!(
        bus.try_recv().is_err(),
        "a failed move must not announce thread_deleted"
    );
}
