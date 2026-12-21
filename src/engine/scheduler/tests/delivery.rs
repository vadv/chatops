//! Where a job's words actually land: its own thread for the legacy target, a fresh
//! thread per delivery for `new_thread` — and the owner thread left out of it.

use super::*;
use crate::engine::testkit::*;
use std::time::Instant;

/// Wait until `chat` holds at least `count` threads, and give them back.
pub(super) async fn threads_in(
    app: &Arc<App>,
    chat: &str,
    count: usize,
) -> Vec<crate::store::ThreadMeta> {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let metas = app.store.list_threads(chat).await;
        if metas.len() >= count || Instant::now() > deadline {
            return metas;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
}

/// The loaded thread in `chat` that is not the owner's.
pub(super) async fn fresh_thread(app: &Arc<App>, chat: &str, owner: &str) -> Arc<ThreadHandle> {
    let metas = threads_in(app, chat, 2).await;
    let id = metas
        .iter()
        .find(|m| m.id != owner)
        .map(|m| m.id.clone())
        .expect("a fresh thread appeared");
    app.peek(&id).expect("the fresh thread is loaded")
}

/// A job whose deliveries open a fresh thread instead of using the owner.
pub(super) async fn fresh_job(app: &Arc<App>, owner: &str, body: &str, script: bool) -> String {
    app.create_job(JobPatch {
        thread: Some(owner.to_string()),
        kind: script.then(|| jobs::KIND_SCRIPT.to_string()),
        prompt: Some(body.to_string()),
        schedule: Some("every 1h".to_string()),
        target: Some(jobs::TARGET_NEW_THREAD.to_string()),
        ..Default::default()
    })
    .await
    .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string()
}

#[tokio::test]
async fn a_fresh_message_job_delivers_to_a_new_thread_and_leaves_its_owner_alone() {
    let (_dir, app, chat, owner) = script_bed().await;
    let id = fresh_job(&app, &owner.id, "Watch the edge proxies", false).await;
    let run = app.run_job_now(&id).await.unwrap();
    assert_eq!(run["last_status"], "injected");

    let fresh = fresh_thread(&app, &chat.id, &owner.id).await;
    assert_eq!(
        fresh.meta().title,
        "Watch the edge proxies",
        "named after the job"
    );
    assert_eq!(fresh.meta().chat, chat.id);
    assert_eq!(
        fresh.meta_api()["created_by_job"],
        json!(id),
        "the marker says which job made it"
    );
    let block = message_from(&fresh, "Watch the edge proxies", Duration::from_secs(30))
        .await
        .expect("the fresh thread heard");
    assert_eq!(block.text, "Watch the edge proxies");
    assert_eq!(block.attrs["job"], json!(id), "the block names the job");
    assert_eq!(block.attrs["job_name"], "Watch the edge proxies");
    assert!(
        owner
            .blocks()
            .iter()
            .all(|b| b.attrs.get("job_name").is_none()),
        "the owner heard nothing"
    );
    assert_eq!(owner.status(), IDLE);
}

#[tokio::test]
async fn two_injects_without_a_thread_open_two_threads() {
    let (_dir, app, chat, owner) = script_bed().await;
    let id = fresh_job(
        &app,
        &owner.id,
        "-- Twin\ninject{ text = \"first\" }\ninject{ text = \"second\" }\nreturn \"ok\"",
        true,
    )
    .await;
    let run = app.run_job_now(&id).await.unwrap();
    assert_eq!(run["last_status"], "injected");

    let metas = threads_in(&app, &chat.id, 3).await;
    assert_eq!(metas.len(), 3, "the owner and two fresh threads");
    let fresh: Vec<&crate::store::ThreadMeta> = metas.iter().filter(|m| m.id != owner.id).collect();
    assert_ne!(fresh[0].id, fresh[1].id, "one injection, one thread each");
    for (title, text) in [("first", "first"), ("second", "second")] {
        let named = metas
            .iter()
            .find(|m| m.title == title)
            .expect("named by its text");
        let h = app.peek(&named.id).unwrap();
        let block = message_from(&h, "Twin", Duration::from_secs(30))
            .await
            .expect("heard");
        assert_eq!(block.text, text);
    }
}

#[tokio::test]
async fn a_run_that_injects_nothing_opens_no_thread() {
    let (_dir, app, chat, owner) = script_bed().await;
    let id = fresh_job(
        &app,
        &owner.id,
        "-- Ticker\nstate.n = (state.n or 0) + 1\nreturn \"run \" .. state.n",
        true,
    )
    .await;
    let run = app.run_job_now(&id).await.unwrap();
    assert_eq!(run["last_status"], "ran");
    let metas = app.store.list_threads(&chat.id).await;
    assert_eq!(metas.len(), 1, "only the owner exists");
    let (job, _) = record(&app, &id).await;
    assert_eq!(job.state, json!({ "n": 1 }), "the memory still moved");
}

#[tokio::test]
async fn a_fresh_injection_can_name_another_chat() {
    let (_dir, app, chat, owner) = script_bed().await;
    let other = app
        .store
        .create_chat_with("d", "default", crate::store::MODE_ACT, vec![])
        .await
        .unwrap();
    let id = fresh_job(
        &app,
        &owner.id,
        &format!(
            "-- Elsewhere\ninject{{ chat = \"{}\", text = \"over there\" }}\nreturn \"ok\"",
            other.id
        ),
        true,
    )
    .await;
    let run = app.run_job_now(&id).await.unwrap();
    assert_eq!(run["last_status"], "injected");

    let metas = threads_in(&app, &other.id, 1).await;
    assert_eq!(metas.len(), 1);
    let fresh = app.peek(&metas[0].id).unwrap();
    assert_eq!(fresh.meta().chat, other.id);
    let block = message_from(&fresh, "Elsewhere", Duration::from_secs(30))
        .await
        .expect("the other chat heard");
    assert_eq!(block.text, "over there");
    let home = app.store.list_threads(&chat.id).await;
    assert_eq!(home.len(), 1, "the owner's chat gained nothing");
}

#[tokio::test]
async fn a_fresh_job_with_an_explicit_thread_uses_the_old_rules() {
    let (_dir, app, chat, owner) = script_bed().await;
    let theirs = app
        .create_thread(&chat.id, Some("Theirs".to_string()))
        .await
        .unwrap();
    let elsewhere = app
        .store
        .create_chat_with("d", "default", crate::store::MODE_ACT, vec![])
        .await
        .unwrap();
    let foreign = app
        .create_thread(&elsewhere.id, Some("Foreign".to_string()))
        .await
        .unwrap();
    let id = fresh_job(
        &app,
        &owner.id,
        &format!(
            "-- Old rules\nlocal a = inject{{ thread = \"{}\", text = \"to theirs\" }}\nlocal b = inject{{ thread = \"{}\", chat = \"{}\", text = \"wrong chat\" }}\nreturn a .. \" | \" .. b",
            theirs.id,
            foreign.id,
            chat.id
        ),
        true,
    )
    .await;
    let run = app.run_job_now(&id).await.unwrap();
    assert_eq!(run["last_status"], "injected");
    let out = run["last_output"].as_str().unwrap();
    assert!(
        out.contains("queued | thread `") && out.contains("` is not in chat `"),
        "{out}"
    );
    let block = message_from(&theirs, "Old rules", Duration::from_secs(30))
        .await
        .expect("the named thread heard");
    assert_eq!(block.text, "to theirs");
    let metas = app.store.list_threads(&chat.id).await;
    assert_eq!(metas.len(), 2, "no fresh thread was opened");
}

#[tokio::test]
async fn empty_text_is_an_error_and_opens_no_thread() {
    let (_dir, app, chat, owner) = script_bed().await;
    let id = fresh_job(
        &app,
        &owner.id,
        "-- Empty\nreturn inject{ text = \"   \" }",
        true,
    )
    .await;
    let run = app.run_job_now(&id).await.unwrap();
    assert_eq!(run["last_status"], "failed");
    assert!(
        run["last_output"]
            .as_str()
            .unwrap()
            .contains("`text` is empty"),
        "{run}"
    );
    let metas = app.store.list_threads(&chat.id).await;
    assert_eq!(metas.len(), 1, "nothing was opened");
}

#[tokio::test]
async fn an_explicit_title_names_the_fresh_thread() {
    let (_dir, app, chat, owner) = script_bed().await;
    let id = fresh_job(
        &app,
        &owner.id,
        "-- Named\ninject{ text = \"incident 42 started\", title = \"PagerDuty · incident 42\" }\ninject{ text = \"another body\", title = \"   \" }\nreturn \"ok\"",
        true,
    )
    .await;
    let run = app.run_job_now(&id).await.unwrap();
    assert_eq!(run["last_status"], "injected");
    let metas = threads_in(&app, &chat.id, 3).await;
    let titled = metas
        .iter()
        .find(|m| m.title == "PagerDuty · incident 42")
        .expect("the explicit title wins");
    let h = app.peek(&titled.id).unwrap();
    let block = message_from(&h, "Named", Duration::from_secs(30))
        .await
        .expect("heard");
    assert_eq!(block.text, "incident 42 started");
    // A title of nothing but spaces is no title: the text names it instead.
    assert!(
        metas.iter().any(|m| m.title == "another body"),
        "{:?}",
        metas.iter().map(|m| &m.title).collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn a_fresh_thread_is_named_by_its_first_line_when_no_title_is_given() {
    let (_dir, app, chat, owner) = script_bed().await;
    let long =
        "Watch the edge proxies for certificate expiry and report everything you find before dawn";
    let id = fresh_job(
        &app,
        &owner.id,
        &format!(
            "-- Long\ninject{{ text = \"First line of the report\\nsecond line\" }}\ninject{{ text = \"{long}\" }}\nreturn \"ok\""
        ),
        true,
    )
    .await;
    let run = app.run_job_now(&id).await.unwrap();
    assert_eq!(run["last_status"], "injected");
    let metas = threads_in(&app, &chat.id, 3).await;
    assert!(
        metas.iter().any(|m| m.title == "First line of the report"),
        "the first line, whole: {:?}",
        metas.iter().map(|m| &m.title).collect::<Vec<_>>()
    );
    let cut = metas
        .iter()
        .find(|m| m.title == jobs::name_from(long))
        .expect("cut at a word");
    assert!(cut.title.ends_with('…'), "and says so");
    assert!(cut.title.chars().count() <= 49);
}

#[tokio::test]
async fn a_dry_run_of_a_fresh_job_creates_no_thread() {
    let (_dir, app, chat, owner) = script_bed().await;
    let id = fresh_job(
        &app,
        &owner.id,
        "-- Would\ninject{ text = \"would wake\", title = \"x\" }\nreturn \"ok\"",
        true,
    )
    .await;
    let dry = app
        .dry_run(
            &owner.id,
            "local a = inject{ text = \"would wake\", title = \"x\" } state.kept = true return a .. \" | kept\"",
        )
        .await
        .unwrap();
    assert_eq!(dry["ok"], true);
    assert_eq!(dry["injected"], 0);
    assert_eq!(dry["output"], "dry run: not injected | kept");
    let metas = app.store.list_threads(&chat.id).await;
    assert_eq!(metas.len(), 1, "no thread was opened");
    let (job, _) = record(&app, &id).await;
    assert_eq!(
        (job.runs, job.last_status.clone(), job.state),
        (0, None, json!(null)),
        "the job was untouched"
    );
}

#[tokio::test]
async fn the_injection_limit_still_holds_for_fresh_threads() {
    let (_dir, app, chat, owner) = script_bed().await;
    let id = fresh_job(
        &app,
        &owner.id,
        "-- Many\nfor i = 1, 11 do\ninject{ text = \"t\" .. i }\nend\nreturn \"done\"",
        true,
    )
    .await;
    let run = app.run_job_now(&id).await.unwrap();
    assert_eq!(run["last_status"], "failed");
    assert!(
        run["last_output"]
            .as_str()
            .unwrap()
            .contains("the script injected 10 times"),
        "{run}"
    );
    let metas = app.store.list_threads(&chat.id).await;
    assert_eq!(metas.len(), 11, "ten were opened, the eleventh refused");
}

#[tokio::test]
async fn a_failing_fresh_job_notices_in_a_new_thread_and_its_owner_is_untouched() {
    let (_dir, app, chat, owner) = script_bed().await;
    let id = fresh_job(&app, &owner.id, "-- Watcher\nerror(\"boom\")", true).await;
    for _ in 1..=2 {
        app.run_job_now(&id).await.unwrap();
    }
    let metas = app.store.list_threads(&chat.id).await;
    assert_eq!(metas.len(), 1, "two failures say nothing yet");
    app.run_job_now(&id).await.unwrap();
    let (job, _) = record(&app, &id).await;
    assert_eq!(job.failures, 3);

    let metas = threads_in(&app, &chat.id, 2).await;
    assert_eq!(metas.len(), 2);
    let notice = metas
        .iter()
        .find(|m| m.id != owner.id)
        .expect("a notice thread");
    assert_eq!(notice.title, "Watcher · script failed");
    let h = app.peek(&notice.id).unwrap();
    let block = message_from(&h, "Watcher", Duration::from_secs(30))
        .await
        .expect("the fresh thread heard of the failures");
    assert!(
        block
            .text
            .starts_with("The script “Watcher” failed 3 times in a row."),
        "{}",
        block.text
    );
    assert!(
        owner
            .blocks()
            .iter()
            .all(|b| b.attrs.get("job_name").is_none()),
        "the owner heard nothing"
    );
}
