//! Retention of the threads a job opened: three quiet days, in every mode — and what keeps
//! one here. Ordinary threads, with their week and their switch, are in `sweep.rs`.

use super::super::retention::{Kept, sweep_at};
use super::delivery::{fresh_job, threads_in};
use super::*;
use crate::config::ThreadRetention;
use crate::engine::testkit::*;
use crate::store::{IDLE, RUNNING};
use std::time::Instant;
use time::format_description::well_known::Rfc3339;

/// The switch's default: ordinary threads are counted, not moved. A job's own thread goes.
const MODE: ThreadRetention = ThreadRetention::Report;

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
/// before it starts, and not while a turn is in flight. And until nobody but the engine's
/// own map holds the thread: a turn lets go of its handle a moment after its gate.
async fn settled(app: &Arc<App>, thread_id: &str) {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let alone = app
            .threads
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(thread_id)
            .map(Arc::strong_count)
            == Some(1);
        let resting = alone
            && app.peek(thread_id).is_some_and(|h| {
                h.status() == IDLE && h.queue().is_empty() && h.gate.try_lock().is_ok()
            });
        if resting {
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
    drop(owner);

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
    let sweep = sweep_at(&app, MODE, three_days_out()).await;
    assert_eq!(sweep.moved, 1);
    assert_eq!(sweep.due, [1, 0], "one job-made thread was due");

    let metas = app.store.list_threads(&chat.id).await;
    assert_eq!(metas.len(), 1, "only the owner remains");
    assert!(!app.store.thread_dir_path(&chat.id, &auto.id).exists());
    assert!(!artifacts.exists(), "the artifacts went with it");
    let (trashed, _) = app.store.trash_stats().await;
    assert!(trashed >= 2, "thread and artifacts, in the trash");

    let deleted = deleted_on_bus(&mut bus);
    assert_eq!(deleted["data"]["id"], json!(auto.id));
    assert_eq!(deleted["data"]["chat"], json!(chat.id));

    // Again, as a repeated tick: nothing is there to move twice, and nothing is said twice.
    let again = sweep_at(&app, MODE, three_days_out()).await;
    assert_eq!(again.moved, 0);
    assert_eq!(again.seen, 1, "the owner alone is listed");
    assert_eq!(again.artifact_leftovers, 0);
    no_deletion_on_bus(&mut bus);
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
    let sweep = sweep_at(&app, MODE, now).await;
    assert_eq!(sweep.moved, 0);
    assert_eq!(sweep.due, [0, 0]);
    assert_eq!(app.store.list_threads(&chat.id).await.len(), 2);
}

#[tokio::test]
async fn a_thread_no_job_made_stays_at_three_days() {
    let (_dir, app, chat, owner) = script_bed().await;
    let manual = app
        .create_thread(&chat.id, Some("Manual".to_string()))
        .await
        .unwrap();
    assert!(manual.meta().created_by_job.is_none());
    let id = manual.id.clone();
    drop((manual, owner));
    let sweep = sweep_at(&app, ThreadRetention::Apply, three_days_out()).await;
    assert_eq!(
        sweep.moved, 0,
        "three days is an injection thread's term, not a manual one's"
    );
    assert_eq!(sweep.due, [0, 0]);
    assert!(app.store.thread_dir_path(&chat.id, &id).exists());
}

#[tokio::test]
async fn a_thread_no_job_made_goes_at_seven_days() {
    let (_dir, app, chat, owner) = script_bed().await;
    let manual = app
        .create_thread(&chat.id, Some("Manual".to_string()))
        .await
        .unwrap();
    let id = manual.id.clone();
    drop((manual, owner));
    let now = OffsetDateTime::now_utc() + time::Duration::hours(7 * 24 + 1);
    let sweep = sweep_at(&app, ThreadRetention::Apply, now).await;
    assert_eq!(
        sweep.moved, 2,
        "the manual thread and the bed's own, both a week quiet"
    );
    assert_eq!(sweep.due, [0, 2]);
    assert!(!app.store.thread_dir_path(&chat.id, &id).exists());
    assert!(app.store.list_threads(&chat.id).await.is_empty());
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
    let sweep = sweep_at(&app, MODE, three_days_out()).await;
    assert_eq!(sweep.moved, 0, "deleting it would break the job's delivery");
    assert_eq!(sweep.kept.get(&Kept::OwnsJob), Some(&1));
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
    let auto = auto_thread(&app, &chat.id, &owner.id).await;
    app.create_job(JobPatch {
        thread: Some(auto.id.clone()),
        prompt: Some("poem".to_string()),
        schedule: Some("0 6 * * *".to_string()),
        ..Default::default()
    })
    .await
    .unwrap();
    let poem = app.jobs.read().await.last().unwrap().id.clone();
    app.delete_job(&poem).await.unwrap();
    let sweep = sweep_at(&app, MODE, three_days_out()).await;
    assert_eq!(sweep.moved, 1, "the marker outlives the job");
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
    let h = app.thread(&auto.id).await.unwrap();
    h.set_status(RUNNING);
    h.persist(&app.store).await;
    drop(h);
    let sweep = sweep_at(&app, MODE, three_days_out()).await;
    assert_eq!(sweep.moved, 0);
    assert_eq!(
        sweep.due,
        [0, 0],
        "a running thread is work, not a candidate"
    );
    let h = app.thread(&auto.id).await.unwrap();
    assert_eq!(h.status(), RUNNING, "the running turn was left alone");
    h.set_status(IDLE);
    h.persist(&app.store).await;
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
    let h = app.thread(&auto.id).await.unwrap();
    h.set_pending_for_tests(Some(crate::store::PendingQuestion {
        id: "q1".to_string(),
        question: "Which report?".to_string(),
        choices: vec![],
        expires: ids::now_rfc3339(),
        action_token: String::new(),
    }));
    h.persist(&app.store).await;
    drop(h);
    let sweep = sweep_at(&app, MODE, three_days_out()).await;
    assert_eq!(sweep.moved, 0, "an open question keeps it");
    assert_eq!(sweep.due, [0, 0]);

    let h = app.thread(&auto.id).await.unwrap();
    h.set_pending_for_tests(None);
    h.lock().queue.push_back(crate::store::Queued {
        id: "m1".to_string(),
        ts: ids::now_rfc3339(),
        text: "still here".to_string(),
        when: crate::store::Delivery::Queue,
        job: None,
        attachments: vec![],
    });
    h.persist(&app.store).await;
    drop(h);
    let sweep = sweep_at(&app, MODE, three_days_out()).await;
    assert_eq!(sweep.moved, 0, "undelivered work keeps it");

    // Answered and delivered, it is a thread like any other.
    let h = app.thread(&auto.id).await.unwrap();
    h.lock().queue.clear();
    h.persist(&app.store).await;
    drop(h);
    let sweep = sweep_at(&app, MODE, three_days_out()).await;
    assert_eq!(sweep.moved, 1);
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
    let h = app.thread(&auto.id).await.unwrap();
    h.lock().phase = Some("compacting".to_string());
    drop(h);
    let sweep = sweep_at(&app, MODE, three_days_out()).await;
    assert_eq!(sweep.moved, 0, "a fold in progress keeps it");
    assert_eq!(sweep.kept.get(&Kept::Busy), Some(&1));
    assert!(app.store.thread_dir_path(&chat.id, &auto.id).exists());
    app.thread(&auto.id).await.unwrap().lock().phase = None;
}

#[tokio::test]
async fn a_thread_a_request_holds_stays() {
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
    // As a request in flight would hold it: the handle, and nothing else.
    let held = app.thread(&auto.id).await.unwrap();
    let sweep = sweep_at(&app, MODE, three_days_out()).await;
    assert_eq!(
        sweep.moved, 0,
        "a thread somebody is writing to is not moved under them"
    );
    assert_eq!(sweep.kept.get(&Kept::InUse), Some(&1));
    drop(held);
    let sweep = sweep_at(&app, MODE, three_days_out()).await;
    assert_eq!(sweep.moved, 1, "released, it goes on the next pass");
}

#[tokio::test]
async fn a_thread_with_its_page_open_stays() {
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
    // The thread's own stream: a receiver, and no handle — the page is open on it.
    let page = app.thread(&auto.id).await.unwrap().subscribe();
    let sweep = sweep_at(&app, MODE, three_days_out()).await;
    assert_eq!(
        sweep.moved, 0,
        "an open page keeps the thread it is open on"
    );
    assert_eq!(sweep.kept.get(&Kept::InUse), Some(&1));
    drop(page);
    let sweep = sweep_at(&app, MODE, three_days_out()).await;
    assert_eq!(sweep.moved, 1, "closed, it goes on the next pass");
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
    let h = app.thread(&auto.id).await.unwrap();
    // Age the thread on disk and in memory, the way three days would have.
    let old = (OffsetDateTime::now_utc() - time::Duration::hours(73))
        .format(&Rfc3339)
        .unwrap();
    h.lock().meta.updated = old;
    h.persist(&app.store).await;
    app.patch_thread(&h, Some("Renamed by hand".to_string()), None, None)
        .await
        .unwrap();
    drop(h);
    // One hour short of the TTL: it would have gone an hour ago, had no one renamed it.
    let now = OffsetDateTime::now_utc() + time::Duration::hours(71);
    let sweep = sweep_at(&app, MODE, now).await;
    assert_eq!(
        sweep.moved, 0,
        "last activity is the rename, not the injection"
    );
    assert_eq!(sweep.due, [0, 0]);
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
    drop(owner);
    let sweep = sweep_at(&app, MODE, three_days_out()).await;
    assert_eq!(sweep.moved, 1, "the first went, the second stayed");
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
    let h = app.thread(&auto.id).await.unwrap();
    h.lock().meta.updated = "not a stamp".to_string();
    h.persist(&app.store).await;
    drop(h);
    let mut bus = app.bus.subscribe();
    let sweep = sweep_at(&app, MODE, three_days_out()).await;
    assert_eq!(
        sweep.moved, 0,
        "a stamp it cannot read is a stamp it cannot age"
    );
    assert_eq!(sweep.unclear.get("date"), Some(&1), "and said so");
    assert!(app.store.thread_dir_path(&chat.id, &auto.id).exists());
    no_deletion_on_bus(&mut bus);
}

#[tokio::test]
async fn a_failed_trash_move_leaves_the_thread_loaded_and_idle() {
    let (dir, app, chat, owner) = script_bed().await;
    let id = fresh_job(
        &app,
        &owner.id,
        "-- Watcher\ninject{ text = \"ok\" }\nreturn \"ok\"",
        true,
    )
    .await;
    app.run_job_now(&id).await.unwrap();
    let auto = auto_thread(&app, &chat.id, &owner.id).await;

    // The trash cannot even be entered: a file sits where its directory should be.
    let trash = dir.path().join("trash");
    std::fs::remove_dir_all(&trash).unwrap();
    std::fs::write(&trash, "not a directory").unwrap();
    let mut bus = app.bus.subscribe();

    let sweep = sweep_at(&app, MODE, three_days_out()).await;
    assert_eq!(sweep.moved, 0);
    assert_eq!(sweep.kept.get(&Kept::Failed), Some(&1));
    let h = app
        .thread(&auto.id)
        .await
        .expect("the surviving thread can still be addressed");
    assert_eq!(h.status(), IDLE, "nothing changed its status");
    assert!(app.store.thread_dir_path(&chat.id, &auto.id).exists());
    no_deletion_on_bus(&mut bus);

    drop(h);
    std::fs::remove_file(&trash).unwrap();
    let sweep = sweep_at(&app, MODE, three_days_out()).await;
    assert_eq!(
        sweep.moved, 1,
        "an hour later, with the trash back, it goes"
    );
}

#[tokio::test]
async fn an_unreadable_job_file_stops_every_move() {
    let (dir, app, chat, owner) = script_bed().await;
    let id = fresh_job(
        &app,
        &owner.id,
        "-- Watcher\ninject{ text = \"ok\" }\nreturn \"ok\"",
        true,
    )
    .await;
    app.run_job_now(&id).await.unwrap();
    let auto = auto_thread(&app, &chat.id, &owner.id).await;

    // A job file that will not parse may name any thread at all.
    let broken = dir.path().join("jobs").join("broken.md");
    std::fs::write(&broken, "---\nnot: [valid\n").unwrap();
    let sweep = sweep_at(&app, MODE, three_days_out()).await;
    assert_eq!(sweep.unreadable_jobs, vec!["broken.md".to_string()]);
    assert_eq!(
        sweep.moved, 0,
        "the unreadable file may be this very thread's owner"
    );
    assert_eq!(
        sweep.would_move, 1,
        "counted, as the sweep would have moved it"
    );
    assert!(app.store.thread_dir_path(&chat.id, &auto.id).exists());

    std::fs::remove_file(&broken).unwrap();
    let sweep = sweep_at(&app, MODE, three_days_out()).await;
    assert!(sweep.unreadable_jobs.is_empty());
    assert_eq!(sweep.moved, 1, "readable again, the next pass moves it");
}

#[tokio::test]
async fn a_late_run_result_does_not_bring_back_a_deleted_job() {
    let (_dir, app, _chat, owner) = script_bed().await;
    let id = fresh_job(
        &app,
        &owner.id,
        "-- Watcher\ninject{ text = \"ok\" }\nreturn \"ok\"",
        true,
    )
    .await;
    app.run_job_now(&id).await.unwrap();
    let (job, body) = record(&app, &id).await;
    app.delete_job(&id).await.unwrap();
    // The run's last write, landing after the delete: refused, and nothing comes back.
    assert!(app.save_job(job, &body).await.is_err());
    assert!(app.job_store.read(&id).await.is_err(), "no file came back");
    assert!(!app.jobs.read().await.iter().any(|known| known.id == id));
}
