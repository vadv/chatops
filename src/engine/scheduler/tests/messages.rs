use super::*;
use crate::engine::testkit::*;

#[tokio::test]
async fn a_due_injection_puts_its_message_into_the_thread() {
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

    let job = app
        .create_job(JobPatch {
            thread: Some(h.id.clone()),
            prompt: Some("Check the certificates before anyone wakes up".into()),
            schedule: Some("0 6 * * *".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(
        job["name"], "Check the certificates before anyone wakes up",
        "named after its message"
    );
    assert_eq!(job["thread_title"], "Ops");
    assert!(
        job["next_run"].as_str().unwrap().contains("T06:00:00"),
        "first run tomorrow at six"
    );
    assert_eq!(job["schedule_text"], "Every day at 06:00 UTC");

    // Pull the next run into the past, as it would be after a restart.
    pull_due(&app, 0).await;
    app.run_due_jobs().await;
    assert!(wait_until(Duration::from_secs(30), || answered(&h, 1)).await);

    let blocks = h.blocks();
    assert_eq!(blocks[0].attrs["job"], job["id"]);
    assert_eq!(blocks[0].attrs["job_name"], job["name"]);
    assert_eq!(
        blocks[0].text,
        "Check the certificates before anyone wakes up"
    );

    let (stored, prompt) = app
        .job_store
        .read(job["id"].as_str().unwrap())
        .await
        .unwrap();
    assert_eq!(stored.last_status.as_deref(), Some("injected"));
    assert_eq!(stored.runs, 1);
    assert!(stored.next_run.as_deref().unwrap() > "2000");
    assert_eq!(prompt, "Check the certificates before anyone wakes up");
}

#[tokio::test]
async fn a_busy_thread_is_left_alone_unless_the_job_waits() {
    let dir = tempfile::tempdir().unwrap();
    let app = App::for_tests(dir.path()).await;
    let chat = app
        .store
        .create_chat_with("c", "default", crate::store::MODE_ACT, vec![])
        .await
        .unwrap();
    let h = app.create_thread(&chat.id, None).await.unwrap();
    let id = app
        .create_job(JobPatch {
            thread: Some(h.id.clone()),
            prompt: Some("scheduled".into()),
            schedule: Some("every 10m".into()),
            ..Default::default()
        })
        .await
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();

    app.post_message(&h, "first".into()).await.unwrap();
    assert!(wait_until(Duration::from_secs(30), || h.status() == RUNNING).await);

    // Due while the thread works, and the job skips: nothing is injected.
    pull_due(&app, 0).await;
    app.run_due_jobs().await;
    assert_eq!(
        app.job_store
            .read(&id)
            .await
            .unwrap()
            .0
            .last_status
            .as_deref(),
        Some("skipped")
    );
    assert!(h.queue().is_empty());

    // Told to wait instead, it joins the conversation at the next step.
    app.update_job(
        &id,
        JobPatch {
            if_busy: Some("queue".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    pull_due(&app, 0).await;
    app.run_due_jobs().await;
    assert_eq!(
        app.job_store
            .read(&id)
            .await
            .unwrap()
            .0
            .last_status
            .as_deref(),
        Some("injected")
    );
    // It joins the running turn at its next step, so the whole thing ends as one turn
    // with one final answer — not as a second turn.
    assert!(wait_until(Duration::from_secs(30), || answered(&h, 1)).await);
    let blocks = h.blocks();
    let at = blocks
        .iter()
        .position(|b| {
            b.kind == Kind::User && b.attrs.get("job").and_then(Value::as_str) == Some(id.as_str())
        })
        .expect("injected");
    assert_eq!(
        blocks[at - 1].kind,
        Kind::Tool,
        "delivered right after a tool result"
    );
    assert!(
        blocks[at + 1..]
            .iter()
            .any(|b| b.kind == Kind::Assistant && !b.tool_calls().is_empty()),
        "the model picked it up"
    );
}

#[tokio::test]
async fn a_one_shot_injection_switches_itself_off_after_running() {
    let dir = tempfile::tempdir().unwrap();
    let app = App::for_tests(dir.path()).await;
    let chat = app.store.create_chat("c", "default").await.unwrap();
    let h = app.create_thread(&chat.id, None).await.unwrap();
    let id = app
        .create_job(JobPatch {
            thread: Some(h.id.clone()),
            prompt: Some("once".into()),
            schedule: Some("once 2999-01-01T00:00:00Z".into()),
            ..Default::default()
        })
        .await
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    pull_due(&app, 0).await;
    app.run_due_jobs().await;
    let (job, _) = app.job_store.read(&id).await.unwrap();
    assert!(!job.enabled);
    assert!(job.next_run.is_none());
    assert!(wait_until(Duration::from_secs(30), || answered(&h, 1)).await);
}

#[tokio::test]
async fn a_bad_injection_is_refused_with_a_reason() {
    let dir = tempfile::tempdir().unwrap();
    let app = App::for_tests(dir.path()).await;
    let chat = app.store.create_chat("c", "default").await.unwrap();
    let h = app.create_thread(&chat.id, None).await.unwrap();
    let err = |r: Result<Value, AppError>| r.err().map(|e| e.message).unwrap_or_default();
    let base = JobPatch {
        thread: Some(h.id.clone()),
        prompt: Some("x".into()),
        ..Default::default()
    };
    assert!(
        err(app
            .create_job(JobPatch {
                schedule: Some("whenever".into()),
                ..base.clone()
            })
            .await)
        .contains("five fields")
    );
    assert!(
        err(app
            .create_job(JobPatch {
                schedule: Some("every 30s".into()),
                ..base.clone()
            })
            .await)
        .contains("m, h, d or w")
    );
    assert!(
        err(app
            .create_job(JobPatch {
                schedule: Some("every 0h".into()),
                ..base.clone()
            })
            .await)
        .contains("once a minute")
    );
    assert!(
        err(app
            .create_job(JobPatch {
                schedule: Some("0 6 * * *".into()),
                if_busy: Some("hope".into()),
                ..base.clone()
            })
            .await)
        .contains("skip")
    );
    assert!(
        err(app
            .create_job(JobPatch {
                schedule: Some("0 6 * * *".into()),
                thread: Some("nope".into()),
                ..base.clone()
            })
            .await)
        .contains("not found")
    );
    assert!(app.jobs_api().await.is_empty());
}
