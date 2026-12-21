use super::tools::{in_seconds, in_words};
use crate::tools::ToolCtx;
use crate::{
    engine::App,
    store::{ChatMeta, ToolPolicy},
};
use serde_json::{Value, json};
use std::sync::Arc;

/// A chat in act mode with a thread, and a way to call the tools as the model would.
async fn bed() -> (tempfile::TempDir, Arc<App>, ChatMeta, String) {
    let dir = tempfile::tempdir().unwrap();
    let app = crate::engine::App::for_tests(dir.path()).await;
    let chat = app
        .store
        .create_chat_with("c", "default", crate::store::MODE_ACT, vec![])
        .await
        .unwrap();
    let thread = app
        .create_thread(&chat.id, Some("Ops".to_string()))
        .await
        .unwrap();
    let id = thread.id.clone();
    (dir, app, chat, id)
}

async fn tool(
    app: &Arc<App>,
    chat: &ChatMeta,
    thread: &str,
    name: &str,
    args: Value,
) -> Result<String, String> {
    app.tools
        .call(
            ToolCtx {
                app: app.clone(),
                chat_id: chat.id.clone(),
                thread_id: thread.to_string(),
                cancel: Default::default(),
                out: Default::default(),
            },
            &ToolPolicy::of(chat),
            name,
            args,
        )
        .await
}

async fn jobs_of(app: &Arc<App>) -> Vec<Value> {
    app.jobs_api().await
}

#[tokio::test]
async fn a_reminder_is_a_once_injection_for_this_thread() {
    let (_dir, app, chat, thread) = bed().await;
    let said = tool(
        &app,
        &chat,
        &thread,
        "remind",
        json!({ "text": "check the certs", "after": "20m" }),
    )
    .await
    .unwrap();
    assert!(
        said.starts_with("Reminder set for ")
            && said.contains("— in 20 minutes. It is in Injections as “check the certs”"),
        "{said}"
    );
    let jobs = jobs_of(&app).await;
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0]["kind"], "message");
    assert_eq!(jobs[0]["if_busy"], "queue");
    assert_eq!(jobs[0]["thread"], thread);
    assert!(jobs[0]["schedule"].as_str().unwrap().starts_with("once 20"));

    for (args, words) in [
        (
            json!({ "text": "x", "after": "30s" }),
            "nothing under a minute",
        ),
        (
            json!({ "text": "x", "after": "soon" }),
            "`after` is a time from now",
        ),
        (
            json!({ "text": "x", "after": "20m", "at": "2999-01-01T00:00:00Z" }),
            "one of `after` and `at`",
        ),
        (json!({ "text": "x" }), "say when"),
        (
            json!({ "text": "x", "at": "2020-01-01T00:00:00Z" }),
            "in the past",
        ),
        (json!({ "text": "x", "at": "tomorrow" }), "RFC 3339"),
        (json!({ "after": "20m" }), "`text` is required"),
    ] {
        let err = tool(&app, &chat, &thread, "remind", args)
            .await
            .unwrap_err();
        assert!(err.contains(words), "{err}");
    }
    assert_eq!(in_seconds("1h30m"), Ok(5_400));
    assert_eq!(in_seconds("2d"), Ok(172_800));
    assert_eq!(in_words(1_200), "20 minutes");
    assert_eq!(in_words(3_600), "1 hour");
}

#[tokio::test]
async fn schedule_makes_a_message_or_a_script_and_a_dry_run_schedules_nothing() {
    let (_dir, app, chat, thread) = bed().await;
    let said = tool(
        &app,
        &chat,
        &thread,
        "schedule",
        json!({ "schedule": "every 30m", "text": "look in on the edge" }),
    )
    .await
    .unwrap();
    assert!(
        said.starts_with("Scheduled “look in on the edge” (message): Every 30 minutes"),
        "{said}"
    );
    assert_eq!(jobs_of(&app).await[0]["if_busy"], "skip");

    // A dry run shows what the script would do, and makes nothing.
    let said = tool(
        &app,
        &chat,
        &thread,
        "schedule",
        json!({ "schedule": "every 1h", "script": "-- Watch the edge\ninject{ text = 'would wake' } return 'ran'", "dry_run": true }),
    )
    .await
    .unwrap();
    assert!(
        said.starts_with("Dry run of the script — it ran to the end."),
        "{said}"
    );
    assert!(
        said.contains("dry run: not injected") && said.contains("→ inject: dry run"),
        "{said}"
    );
    assert_eq!(jobs_of(&app).await.len(), 1);

    let said = tool(
        &app,
        &chat,
        &thread,
        "schedule",
        json!({ "schedule": "every 1h", "script": "-- Watch the edge\ninject{ text = 'would wake' } return 'ran'", "if_busy": "queue" }),
    )
    .await
    .unwrap();
    assert!(
        said.starts_with("Scheduled “Watch the edge” (script)"),
        "{said}"
    );
    let jobs = jobs_of(&app).await;
    assert_eq!(jobs.len(), 2);
    assert_eq!(
        (jobs[1]["kind"].clone(), jobs[1]["if_busy"].clone()),
        (json!("script"), json!("queue"))
    );

    for (args, words) in [
        (json!({ "schedule": "every 1h" }), "say what to schedule"),
        (
            json!({ "schedule": "every 1h", "text": "a", "script": "return 1" }),
            "not both",
        ),
        (
            json!({ "schedule": "every 1h", "script": "return +" }),
            "does not parse",
        ),
        (
            json!({ "schedule": "every 30s", "text": "a" }),
            "use m, h, d or w",
        ),
        (
            json!({ "schedule": "once 2020-01-01T00:00:00Z", "text": "a" }),
            "in the past",
        ),
    ] {
        let err = tool(&app, &chat, &thread, "schedule", args)
            .await
            .unwrap_err();
        assert!(err.contains(words), "{err}");
    }
}

#[tokio::test]
async fn the_list_shows_all_and_cancelling_stays_within_the_chat() {
    let (_dir, app, chat, thread) = bed().await;
    let theirs = app
        .store
        .create_chat_with("d", "default", crate::store::MODE_ACT, vec![])
        .await
        .unwrap();
    let their_thread = app.create_thread(&theirs.id, None).await.unwrap();
    tool(
        &app,
        &chat,
        &thread,
        "schedule",
        json!({ "schedule": "every 1h", "text": "mine", "name": "Sweep" }),
    )
    .await
    .unwrap();
    tool(
        &app,
        &theirs,
        &their_thread.id,
        "schedule",
        json!({ "schedule": "every 1h", "text": "theirs", "name": "Guard" }),
    )
    .await
    .unwrap();

    let listed = tool(&app, &chat, &thread, "schedule_list", json!({}))
        .await
        .unwrap();
    assert!(listed.starts_with("2 injections:\n"), "{listed}");
    assert!(
        listed.contains("Sweep (") && listed.contains("Guard (") && listed.contains("c › Ops"),
        "{listed}"
    );

    // Another chat's injection is not mine to cancel.
    let err = tool(
        &app,
        &chat,
        &thread,
        "schedule_cancel",
        json!({ "name": "Guard" }),
    )
    .await
    .unwrap_err();
    assert!(err.contains("belongs to chat “d”"), "{err}");
    let said = tool(
        &app,
        &chat,
        &thread,
        "schedule_cancel",
        json!({ "name": "Sweep" }),
    )
    .await
    .unwrap();
    assert!(said.starts_with("Cancelled “Sweep”"), "{said}");
    assert_eq!(jobs_of(&app).await.len(), 1);
    let err = tool(
        &app,
        &chat,
        &thread,
        "schedule_cancel",
        json!({ "name": "Sweep" }),
    )
    .await
    .unwrap_err();
    assert!(err.contains("no injection of that name"), "{err}");
    let err = tool(&app, &chat, &thread, "schedule_cancel", json!({}))
        .await
        .unwrap_err();
    assert!(err.contains("one of `id` and `name`"), "{err}");
}

#[tokio::test]
async fn plan_mode_has_no_scheduling() {
    let (_dir, app, mut chat, thread) = bed().await;
    chat.mode = crate::store::MODE_PLAN.to_string();
    let err = tool(
        &app,
        &chat,
        &thread,
        "remind",
        json!({ "text": "x", "after": "20m" }),
    )
    .await
    .unwrap_err();
    assert!(
        err.contains("`remind` is not available in this chat while it is in plan mode"),
        "{err}"
    );
    assert!(jobs_of(&app).await.is_empty());
}
