use super::*;
use crate::engine::testkit::*;

#[tokio::test(flavor = "multi_thread")]
async fn a_script_job_runs_with_its_memory_and_wakes_its_thread() {
    let (_dir, app, _chat, h) = script_bed().await;
    let id = make_script(
        &app,
        &h.id,
        "-- Ticker\nstate.n = (state.n or 0) + 1\ninject{ text = \"tick \" .. state.n }\nreturn \"run \" .. state.n",
        "every 1h",
    )
    .await;
    let (job, _) = record(&app, &id).await;
    assert_eq!(job.name, "Ticker");
    assert_eq!(job.if_busy, jobs::QUEUE_IF_BUSY);
    assert_eq!(job.kind, jobs::KIND_SCRIPT);

    let run = app.run_job_now(&id).await.unwrap();
    assert_eq!(run["last_status"], "injected");
    assert!(
        run["last_output"]
            .as_str()
            .unwrap()
            .starts_with("run 1\n— calls:\n→ inject: queued"),
        "{run}"
    );
    let (job, _) = record(&app, &id).await;
    assert_eq!(job.state, json!({ "n": 1 }));
    assert_eq!((job.failures, job.runs), (0, 1));
    let block = message_from(&h, "Ticker", Duration::from_secs(30))
        .await
        .expect("the thread heard");
    assert_eq!(block.text, "tick 1");
    assert_eq!(block.attrs["job_kind"], "script");

    // The next run remembers.
    app.run_job_now(&id).await.unwrap();
    let (job, _) = record(&app, &id).await;
    assert_eq!(job.state, json!({ "n": 2 }));
    assert!(job.last_output.as_deref().unwrap().contains("run 2"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failing_script_keeps_its_memory_and_after_three_tells_its_thread() {
    let (_dir, app, _chat, h) = script_bed().await;
    let id = make_script(
        &app,
        &h.id,
        "-- Watcher\nerror(\"boom \" .. tostring(state.n))",
        "every 1h",
    )
    .await;
    let (mut job, code) = record(&app, &id).await;
    job.state = json!({ "n": 0 });
    app.job_store.write(&job, &code).await.unwrap();

    for round in 1..=2 {
        app.run_job_now(&id).await.unwrap();
        let (job, _) = record(&app, &id).await;
        assert_eq!(
            (job.failures, job.last_status.as_deref()),
            (round, Some("failed"))
        );
        // The memory never moved, so every run sees the same `n`.
        assert!(
            job.last_output.as_deref().unwrap().contains("boom 0"),
            "{job:?}"
        );
        assert_eq!(job.state, json!({ "n": 0 }), "a failed run keeps nothing");
    }
    assert!(
        message_from(&h, "Watcher", Duration::from_millis(400))
            .await
            .is_none(),
        "not yet"
    );

    // The third: the job's own thread hears that its script stopped working.
    app.run_job_now(&id).await.unwrap();
    let (job, _) = record(&app, &id).await;
    assert_eq!(job.failures, 3);
    let notice = message_from(&h, "Watcher", Duration::from_secs(30))
        .await
        .expect("told");
    assert!(
        notice
            .text
            .starts_with("The script “Watcher” failed 3 times in a row.\n\nIts last output:\n"),
        "{}",
        notice.text
    );
    assert!(notice.text.contains("boom 0"));

    // Fixed: the next good run starts the count over.
    app.update_job(
        &id,
        JobPatch {
            prompt: Some("state.n = 1 return \"fixed\"".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let (job, _) = record(&app, &id).await;
    assert_eq!((job.failures, job.state.clone()), (0, json!({ "n": 0 })));
    app.run_job_now(&id).await.unwrap();
    let (job, _) = record(&app, &id).await;
    assert_eq!((job.failures, job.state.clone()), (0, json!({ "n": 1 })));
    assert_eq!(job.last_status.as_deref(), Some("ran"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_memory_too_large_is_not_kept_and_the_run_counts_as_failed() {
    let (_dir, app, _chat, _h) = script_bed().await;
    let id = make_script(
        &app,
        &_h.id,
        "state.big = string.rep('x', 70000) return \"big\"",
        "every 1h",
    )
    .await;
    app.run_job_now(&id).await.unwrap();
    let (job, _) = record(&app, &id).await;
    assert_eq!(job.last_status.as_deref(), Some("failed"));
    assert_eq!(job.failures, 1);
    assert!(
        job.last_output
            .as_deref()
            .unwrap()
            .starts_with("the script's memory is 68 KB after this run; the most it may keep is 64"),
        "{job:?}"
    );
    assert_eq!(job.state, Value::Null);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_long_script_is_not_run_over_and_its_record_is_not_clobbered() {
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::path};
    let (_dir, app, _chat, _h) = script_bed().await;
    let server = MockServer::start().await;
    Mock::given(path("/slow"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string("slow")
                .set_delay(Duration::from_millis(600)),
        )
        .mount(&server)
        .await;
    let id = make_script(
        &app,
        &_h.id,
        &format!(
            "local r = http.request{{ url = \"{}/slow\" }} return r.text",
            server.uri()
        ),
        "every 1h",
    )
    .await;

    // The first run is still going when the second is asked for: skipped, and said.
    let app2 = app.clone();
    let id2 = id.clone();
    let first = tokio::spawn(async move { app2.run_job_now(&id2).await });
    // The first run has opened its record and is at work.
    let job = wait_status(&app, &id, |s| s == jobs::RUNNING_STATUS).await;
    assert_eq!(job.last_status.as_deref(), Some(jobs::RUNNING_STATUS));
    let second = app.run_job_now(&id).await.unwrap();
    assert_eq!(second["last_status"], "skipped");
    assert_eq!(
        second["last_output"],
        "skipped: the previous run was still going"
    );

    // Edited while it ran: the edit stays, the outcome lands beside it.
    app.update_job(
        &id,
        JobPatch {
            name: Some("Renamed while running".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let first = first.await.unwrap().unwrap();
    assert_eq!(first["last_status"], "ran");
    assert!(
        first["last_output"].as_str().unwrap().contains("slow"),
        "{first}"
    );
    let (job, _) = record(&app, &id).await;
    assert_eq!(job.name, "Renamed while running");
    assert_eq!(
        (job.runs, job.failures, job.last_status.as_deref()),
        (2, 0, Some("ran"))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_once_script_is_spent_before_it_runs() {
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::path};
    let (_dir, app, _chat, _h) = script_bed().await;
    let server = MockServer::start().await;
    Mock::given(path("/slow"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string("slow")
                .set_delay(Duration::from_millis(400)),
        )
        .mount(&server)
        .await;
    let id = make_script(
        &app,
        &_h.id,
        &format!(
            "http.request{{ url = \"{}/slow\" }} return \"once\"",
            server.uri()
        ),
        "once 2999-01-01T00:00:00Z",
    )
    .await;
    pull_due(&app, 0).await;
    app.run_due_jobs().await;
    // The schedule moved on before the script did its work: a restart now costs this
    // one run, not the next one.
    let job = wait_status(&app, &id, |s| s == jobs::RUNNING_STATUS).await;
    assert!(!job.enabled && job.next_run.is_none(), "{job:?}");
    let job = wait_status(&app, &id, |s| s != jobs::RUNNING_STATUS).await;
    assert_eq!(job.last_status.as_deref(), Some("ran"));
    assert!(!job.enabled);
}

#[tokio::test(flavor = "multi_thread")]
async fn scripts_are_checked_before_they_are_scheduled() {
    let (_dir, app, _chat, h) = script_bed().await;
    let bad = app
        .create_job(JobPatch {
            thread: Some(h.id.clone()),
            kind: Some(jobs::KIND_SCRIPT.to_string()),
            prompt: Some("local x = = 1".into()),
            schedule: Some("every 1h".into()),
            ..Default::default()
        })
        .await;
    assert!(
        bad.unwrap_err()
            .message
            .contains("the script does not parse: script:1:")
    );
    let bad = app
        .create_job(JobPatch {
            thread: Some(h.id.clone()),
            kind: Some("poem".into()),
            prompt: Some("roses are red".into()),
            schedule: Some("every 1h".into()),
            ..Default::default()
        })
        .await;
    assert!(
        bad.unwrap_err()
            .message
            .contains("`kind` must be `message` or `script`")
    );
    let bad = app
        .create_job(JobPatch {
            thread: Some(h.id.clone()),
            kind: Some(jobs::KIND_SCRIPT.to_string()),
            prompt: Some("  ".into()),
            schedule: Some("every 1h".into()),
            ..Default::default()
        })
        .await;
    assert!(bad.unwrap_err().message.contains("the Lua script"));
    // A message keeps its old default.
    let message = app
        .create_job(JobPatch {
            thread: Some(h.id.clone()),
            prompt: Some("Check the certificates".into()),
            schedule: Some("every 1h".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(message["kind"], "message");
    assert_eq!(message["if_busy"], "skip");
    // An edited script is checked too, and a bad one is refused.
    let id = make_script(&app, &h.id, "return 1", "every 1h").await;
    let bad = app
        .update_job(
            &id,
            JobPatch {
                prompt: Some("return +".into()),
                ..Default::default()
            },
        )
        .await;
    assert!(bad.unwrap_err().message.contains("does not parse"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_script_may_wake_another_chat_and_is_told_where_it_cannot() {
    let (_dir, app, _chat, _h) = script_bed().await;
    let other = app
        .store
        .create_chat_with("d", "default", crate::store::MODE_ACT, vec![])
        .await
        .unwrap();
    let theirs = app
        .create_thread(&other.id, Some("Theirs".to_string()))
        .await
        .unwrap();
    let id = make_script(
        &app,
        &_h.id,
        &format!(
            "local a = inject{{ thread = \"{}\", text = \"to theirs\" }}\nlocal b = inject{{ thread = \"01M8RVHNQA1QYYNERHG1329049\", text = \"nowhere\" }}\nlocal c = inject{{ thread = \"{}\", chat = \"01M8RJR12SK8949W10V93J134Z\", text = \"wrong chat\" }}\nreturn a .. \" | \" .. b .. \" | \" .. c",
            theirs.id, theirs.id
        ),
        "every 1h",
    )
    .await;
    let run = app.run_job_now(&id).await.unwrap();
    assert_eq!(run["last_status"], "injected");
    let out = run["last_output"].as_str().unwrap();
    assert!(
        out.contains("queued | no thread `01M8RVHNQA1QYYNERHG1329049` | thread `"),
        "{out}"
    );
    assert!(
        out.contains("` is not in chat `01M8RJR12SK8949W10V93J134Z`: it is in `"),
        "{out}"
    );
    let block = message_from(
        &theirs,
        run["name"].as_str().unwrap(),
        Duration::from_secs(30),
    )
    .await
    .expect("theirs heard");
    assert_eq!(block.text, "to theirs");
}

#[tokio::test(flavor = "multi_thread")]
async fn what_a_script_prints_of_a_secret_is_masked_in_its_record() {
    let (_dir, app, chat, _h) = script_bed().await;
    app.secrets(&chat.id)
        .await
        .unwrap()
        .write("token", b"hunter2-token", None, false)
        .await
        .unwrap();
    let id = make_script(
        &app,
        &_h.id,
        "print(tools.secret_read{ name = \"token\" }) return \"done\"",
        "every 1h",
    )
    .await;
    app.run_job_now(&id).await.unwrap();
    let (job, _) = record(&app, &id).await;
    let out = job.last_output.as_deref().unwrap();
    assert!(out.contains("‹secret:token›"), "{out}");
    assert!(!out.contains("hunter2"), "{out}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dry_run_shows_an_injection_and_does_none_of_it() {
    let (_dir, app, _chat, h) = script_bed().await;
    let dry = app
        .dry_run(
            &h.id,
            "local a = inject{ text = \"would wake\" } state.kept = true return a .. \" | kept\"",
        )
        .await
        .unwrap();
    assert_eq!(dry["ok"], true);
    assert_eq!(dry["output"], "dry run: not injected | kept");
    assert_eq!(dry["calls"], "→ inject: dry run: not injected\n");
    assert_eq!(dry["injected"], 0);
    assert!(
        h.blocks().iter().all(|b| b.attrs.get("job_name").is_none()),
        "nothing was injected"
    );
    assert_eq!(app.jobs.read().await.len(), 0, "no record was made");
    let bad = app.dry_run(&h.id, "return +").await;
    assert!(bad.unwrap_err().message.contains("does not parse"));
}
