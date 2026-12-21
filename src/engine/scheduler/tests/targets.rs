//! The job's `target` field: what it accepts, what it refuses, and what an update
//! must not quietly reset.

use super::*;
use crate::engine::testkit::*;

#[tokio::test]
async fn an_unknown_target_is_refused_and_nothing_is_written() {
    let (_dir, app, chat, owner) = script_bed().await;
    let err = app
        .create_job(JobPatch {
            thread: Some(owner.id.clone()),
            prompt: Some("poem".into()),
            target: Some("poem".into()),
            schedule: Some("0 6 * * *".into()),
            ..Default::default()
        })
        .await
        .expect_err("a made-up target is refused");
    assert!(err.to_string().contains("target"), "{err}");
    assert!(app.jobs.read().await.is_empty(), "nothing was written");
    assert_eq!(app.store.list_threads(&chat.id).await.len(), 1);
}

#[tokio::test]
async fn a_target_change_keeps_the_schedule_and_its_memory() {
    let (_dir, app, _chat, owner) = script_bed().await;
    let code = "-- T\nstate.n = 1 return \"ok\"";
    let id = make_script(&app, &owner.id, code, "0 6 * * *").await;
    let (job, _) = record(&app, &id).await;
    pull_due(&app, 0).await;
    app.run_due_jobs().await;
    let ran = wait_status(&app, &id, |s| s == "ran").await;
    assert_eq!(ran.runs, 1, "it ran once before the change");

    let updated = app
        .update_job(
            &id,
            JobPatch {
                target: Some(jobs::TARGET_NEW_THREAD.to_string()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(updated["target"], jobs::TARGET_NEW_THREAD);
    assert_eq!(updated["thread"], owner.id, "the owner stays the owner");
    assert_eq!(updated["chat"], job.chat, "and the chat it belongs to");
    assert_eq!(
        updated["schedule"], job.schedule,
        "the schedule is untouched"
    );
    assert_eq!(updated["next_run"], json!(ran.next_run));
    assert_eq!(updated["state"], ran.state, "the memory survives");
    assert_eq!(updated["runs"], ran.runs);
    assert_eq!(updated["enabled"], job.enabled);
    assert_eq!(updated["kind"], jobs::KIND_SCRIPT);
    assert_eq!(updated["prompt"], code);
}

#[tokio::test]
async fn an_unknown_target_on_update_is_refused_and_nothing_changes() {
    let (_dir, app, _chat, owner) = script_bed().await;
    let id = make_script(&app, &owner.id, "-- T return \"ok\"", "0 6 * * *").await;
    let (job, _) = record(&app, &id).await;
    let err = app
        .update_job(
            &id,
            JobPatch {
                target: Some("poem".into()),
                ..Default::default()
            },
        )
        .await
        .expect_err("refused");
    assert!(err.to_string().contains("target"), "{err}");
    let (again, _) = record(&app, &id).await;
    assert_eq!(
        again.target,
        jobs::TARGET_THREAD,
        "the job kept its old target"
    );
    assert_eq!(again.updated, job.updated);
}
