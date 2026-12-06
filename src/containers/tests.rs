use super::*;
use crate::engine::App;

#[test]
fn a_one_off_build_never_touches_the_workspaces_own_dockerfile() {
    assert_eq!(
        build_dockerfile(None, "tools", true),
        "build/tools.Dockerfile"
    );
    assert_eq!(build_dockerfile(None, "workspace", false), "Dockerfile");
    assert_eq!(
        build_dockerfile(Some("build/x.Dockerfile"), "tools", true),
        "build/x.Dockerfile"
    );
}

#[test]
fn a_foreign_platform_build_failure_names_the_emulation_not_the_registry() {
    let hinted = platform_hint(
        "failed to resolve source metadata for docker.io/library/debian:bookworm-slim: no active sessions",
        Some("FROM --platform=linux/arm64 debian:bookworm-slim\n"),
    );
    assert!(
        hinted.contains("tonistiigi/binfmt --install arm64"),
        "{hinted}"
    );
    assert!(hinted.contains("not a registry problem"));
    assert_eq!(
        platform_hint("no active sessions", None),
        "no active sessions"
    );
}

use crate::{ids, store, tools::ToolCtx};
use serde_json::json;
use tokio_util::sync::CancellationToken;

/// The service's shared secrets: the agent meets them in every chat as its own, the
/// operator's word on them stands, and their values are masked like any other.
#[tokio::test]
async fn shared_secrets_are_everywhere_and_the_operators() {
    let dir = tempfile::tempdir().unwrap();
    let app = App::for_tests_with_key(dir.path(), Some(dir.path().join("secrets.key"))).await;
    app.shared_secrets()
        .await
        .unwrap()
        .write(
            "DEEPSEEK_API_KEY",
            b"sk-shared-value-42",
            Some("the search provider"),
            false,
        )
        .await
        .unwrap();
    let chat = app
        .store
        .create_chat_with("one", "default", store::MODE_ACT, vec!["secrets".into()])
        .await
        .unwrap();
    let other = app
        .store
        .create_chat_with("two", "default", store::MODE_ACT, vec!["secrets".into()])
        .await
        .unwrap();
    let policy = store::ToolPolicy::of(&chat);
    let ctx = ToolCtx {
        app: app.clone(),
        chat_id: chat.id.clone(),
        thread_id: ids::ulid(),
        cancel: CancellationToken::new(),
        out: Default::default(),
    };
    let call = |name: &'static str, args: Value| {
        let app = app.clone();
        let ctx = ctx.clone();
        let policy = policy.clone();
        async move { app.tools.call(ctx, &policy, name, args).await }
    };

    // Listed in a chat that has none of its own, as shared.
    let listed = call("secret_list", json!({})).await.unwrap();
    assert!(
        listed.contains("DEEPSEEK_API_KEY\tthe search provider  (shared)"),
        "{listed}"
    );
    assert!(!listed.contains("sk-shared"), "never a value: {listed}");
    // Read like the chat's own.
    let value = call("secret_read", json!({ "name": "DEEPSEEK_API_KEY" }))
        .await
        .unwrap();
    assert_eq!(value, "sk-shared-value-42");
    // The operator's: not replaced from a chat.
    let err = call(
        "secret_put",
        json!({ "name": "DEEPSEEK_API_KEY", "value": "mine" }),
    )
    .await
    .unwrap_err();
    assert!(err.contains("shared secret"), "{err}");
    assert_eq!(
        app.shared_secret("DEEPSEEK_API_KEY").await.unwrap(),
        b"sk-shared-value-42"
    );

    // A chat's own secret by the same name wins in that chat, and nowhere else.
    app.secrets(&chat.id)
        .await
        .unwrap()
        .write("DEEPSEEK_API_KEY", b"chat-own", Some("chat"), false)
        .await
        .unwrap();
    let value = call("secret_read", json!({ "name": "DEEPSEEK_API_KEY" }))
        .await
        .unwrap();
    assert_eq!(value, "chat-own");
    assert_eq!(
        app.secret_anywhere(&other.id, "DEEPSEEK_API_KEY")
            .await
            .unwrap()
            .value,
        b"sk-shared-value-42"
    );

    // Masked on the way out of every chat, the chat's own value too.
    let masked = app
        .masker(&other.id)
        .await
        .text("key sk-shared-value-42 here");
    assert!(
        masked.contains("‹secret:DEEPSEEK_API_KEY›") && !masked.contains("sk-shared"),
        "{masked}"
    );
    let both = app
        .masker(&chat.id)
        .await
        .text("one sk-shared-value-42 two chat-own");
    assert!(
        !both.contains("sk-shared") && !both.contains("chat-own"),
        "{both}"
    );
}

/// The hands as the model uses them, against a real engine. Off unless
/// `CHAT_DOCKER_TEST=1`: the first command builds the workspace image, which takes
/// a couple of minutes and the internet.
#[tokio::test]
async fn the_hands_work_against_a_real_engine() {
    if std::env::var("CHAT_DOCKER_TEST").is_err() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let app = App::for_tests_with_key(dir.path(), Some(dir.path().join("secrets.key"))).await;
    assert!(
        app.secrets_status()["ok"] == true,
        "{:?}",
        app.secrets_status()
    );
    let chat = app
        .store
        .create_chat_with(
            "hands",
            "default",
            store::MODE_ACT,
            vec!["workspace".into(), "docker".into(), "secrets".into()],
        )
        .await
        .unwrap();
    // Whatever this test does to the engine afterwards, and however it ends, the
    // chat's containers, image, network and volumes are forgotten when it returns.
    let _forget = crate::docker::ForgetChat::new(&app.cfg.docker_host(), &chat.id);
    let policy = store::ToolPolicy::of(&chat);
    let ctx = ToolCtx {
        app: app.clone(),
        chat_id: chat.id.clone(),
        thread_id: ids::ulid(),
        cancel: CancellationToken::new(),
        out: Default::default(),
    };
    let call = |name: &'static str, args: Value| {
        let app = app.clone();
        let ctx = ctx.clone();
        let policy = policy.clone();
        async move { app.tools.call(ctx, &policy, name, args).await }
    };

    // ---- files: a note written through the workspace is memory
    assert!(
        call(
            "workspace_write",
            json!({ "path": "memory/plan.md", "content": "# Plan\n" })
        )
        .await
        .unwrap()
        .contains("Wrote")
    );
    assert!(
        call("workspace_read", json!({ "path": "memory/plan.md" }))
            .await
            .unwrap()
            .contains("# Plan")
    );
    assert_eq!(app.store.list_memory(&chat.id).await.unwrap().len(), 1);
    let listed = call("workspace_list", json!({})).await.unwrap();
    assert!(
        listed.contains("memory/plan.md")
            && listed.contains("Dockerfile")
            && listed.contains("memory/"),
        "{listed}"
    );
    let err = call("workspace_write", json!({ "path": "../x", "content": "x" }))
        .await
        .unwrap_err();
    assert!(!err.is_empty());
    let err = call(
        "workspace_write",
        json!({ "path": "memory/plan.md", "content": "x" }),
    )
    .await
    .unwrap_err();
    assert!(err.contains("overwrite=true"), "{err}");

    // ---- the agent's own container, built and started by the first command
    let out = call("container_exec", json!({ "name": "workspace", "command": "cat /workspace/memory/plan.md; whoami; test -w /workspace && echo writable" })).await.unwrap();
    assert!(
        out.contains("exit code 0") && out.contains("# Plan") && out.contains("writable"),
        "{out}"
    );
    // Not root: the workspace's owner, so writes from inside and outside agree.
    let (uid, gid) = docker::file_owner(&app.store.workspace_dir(&chat.id)).unwrap();
    let ids = call(
        "container_exec",
        json!({ "name": "workspace", "command": "id -u; id -g" }),
    )
    .await
    .unwrap();
    assert!(ids.contains(&format!("{uid}")), "uid {uid} in {ids}");
    assert!(ids.contains(&format!("{gid}")), "gid {gid} in {ids}");
    let written = call(
        "container_exec",
        json!({ "name": "workspace", "command": "echo from-inside > /workspace/inside.txt" }),
    )
    .await
    .unwrap();
    assert!(written.contains("exit code 0"), "{written}");
    assert!(
        call("workspace_read", json!({ "path": "inside.txt" }))
            .await
            .unwrap()
            .contains("from-inside")
    );
    // The agent's own container may reach out: installing is its whole point.
    let out = call("container_exec", json!({ "name": "workspace", "command": "curl -fsS -m 8 -o /dev/null http://1.1.1.1/ && echo online || echo offline" })).await.unwrap();
    assert!(out.contains("online"), "{out}");

    // ---- a script with quotes and dollars: nothing to escape
    let out = call("container_exec", json!({ "name": "workspace", "script": "set -e\nwho=\"world 'x'\"\necho \"hi $who\"\necho $((6*7))" })).await.unwrap();
    assert!(
        out.contains("exit code 0") && out.contains("hi world 'x'\n42"),
        "{out}"
    );
    let err = call(
        "container_exec",
        json!({ "name": "workspace", "path": "relative.sh" }),
    )
    .await
    .unwrap_err();
    assert!(err.contains("absolute"), "{err}");

    // ---- files in and out of the container without a shell
    call("container_write", json!({ "name": "workspace", "path": "/opt/chat/hello.sh", "content": "#!/bin/sh\necho hello-from-file\n", "executable": true })).await.unwrap();
    let read = call(
        "container_read",
        json!({ "name": "workspace", "path": "/opt/chat/hello.sh" }),
    )
    .await
    .unwrap();
    assert!(read.contains("hello-from-file"), "{read}");
    let out = call(
        "container_exec",
        json!({ "name": "workspace", "path": "/opt/chat/hello.sh" }),
    )
    .await
    .unwrap();
    assert!(
        out.contains("exit code 0") && out.contains("hello-from-file"),
        "{out}"
    );
    // The same idea with bytes the model never types: a file from the chat's own
    // workspace, put into the container whole.
    call(
        "workspace_write",
        // No trailing newline: the harness trims a tool's string arguments, so a
        // `\n` here would never reach the file and the size below would be a puzzle.
        json!({ "path": "attachments/dump.sql", "content": "select 1;" }),
    )
    .await
    .unwrap();
    let copied = call(
        "container_write",
        json!({
            "name": "workspace", "path": "/opt/chat/dump.sql", "from": "attachments/dump.sql"
        }),
    )
    .await
    .unwrap();
    // The copy carries exactly the bytes the workspace holds.
    assert!(
        copied.contains(&format!("{} bytes", "select 1;".len())),
        "{copied}"
    );
    let out = call(
        "container_exec",
        json!({ "name": "workspace", "command": "cat /opt/chat/dump.sql" }),
    )
    .await
    .unwrap();
    assert!(out.contains("select 1;"), "{out}");
    let err = call(
        "container_read",
        json!({ "name": "workspace", "path": "/opt/chat/nope" }),
    )
    .await
    .unwrap_err();
    assert!(err.contains("no `/opt/chat/nope`"), "{err}");

    // ---- root with the engine's capabilities: a package goes in on the spot
    let out = call("container_exec", json!({ "name": "workspace", "script": "sudo -n apt-get update -qq && sudo -n apt-get install -y -qq tree >/dev/null && tree -L 1 /workspace | head -3", "timeout_s": 300 })).await.unwrap();
    assert!(
        out.contains("exit code 0") && out.contains("/workspace"),
        "{out}"
    );

    // ---- a service with a volume, a port and the folder, reached by name
    let out = call(
        "container_run",
        json!({
            "name": "srv", "image": "alpine:3",
            "command": "while true; do echo tick; sleep 1; done",
            "volumes": { "data": "/data" }, "ports": [80], "workspace": true,
        }),
    )
    .await
    .unwrap();
    assert!(
        out.contains("running") && out.contains("127.0.0.1:"),
        "{out}"
    );
    let out = call("container_exec", json!({ "name": "srv", "command": "echo kept > /data/f && ls /workspace | grep -c Dockerfile" })).await.unwrap();
    assert!(
        out.contains("exit code 0") && out.trim_end().ends_with("1"),
        "{out}"
    );
    let out = call(
        "container_exec",
        json!({ "name": "workspace", "command": "getent hosts srv | cut -d' ' -f1" }),
    )
    .await
    .unwrap();
    assert!(
        out.contains("exit code 0") && out.lines().nth(1).is_some_and(|l| l.contains('.')),
        "the service answers to its name: {out}"
    );
    // Internet is on unless the agent says otherwise, and off when it does. A
    // container with none sits on an internal network — no default route at all, so
    // a host that NATs everything outbound cannot leak it either. (A published
    // service lives on the publishable network; a host that NATs everything can
    // still carry it out.)
    let probe = "wget -qO- -T 3 http://1.1.1.1/ >/dev/null 2>&1 && echo online || echo offline";
    call(
        "container_run",
        json!({ "name": "isolated", "image": "alpine:3", "command": "sleep 120", "internet": false }),
    )
    .await
    .unwrap();
    let out = call(
        "container_exec",
        json!({ "name": "isolated", "command": probe }),
    )
    .await
    .unwrap();
    assert!(out.contains("offline"), "refused internet, got: {out}");
    call(
        "container_run",
        json!({ "name": "defaulted", "image": "alpine:3", "command": "sleep 120" }),
    )
    .await
    .unwrap();
    let out = call(
        "container_exec",
        json!({ "name": "defaulted", "command": probe }),
    )
    .await
    .unwrap();
    assert!(
        out.contains("online"),
        "internet is what an agent gets for asking nothing: {out}"
    );

    // ---- listing, logs, lifecycle
    let list = call("container_list", json!({})).await.unwrap();
    assert!(
        list.contains("workspace\trunning")
            && list.contains("srv\trunning")
            && list.contains("ports → 127.0.0.1:"),
        "{list}"
    );
    tokio::time::sleep(Duration::from_millis(1_200)).await;
    assert!(
        call("container_logs", json!({ "name": "srv", "tail": 5 }))
            .await
            .unwrap()
            .contains("tick")
    );
    assert!(
        call("container_stop", json!({ "name": "srv" }))
            .await
            .unwrap()
            .contains("stopped")
    );
    // A busy engine can show the new state a beat later: wait for it, on either
    // side of a stop and a start, instead of reading once and hoping.
    async fn wait_state<F, Fut>(call: &F, what: &str)
    where
        F: Fn(&'static str, Value) -> Fut,
        Fut: std::future::Future<Output = Result<String, String>>,
    {
        let mut shown = String::new();
        for _ in 0..50 {
            shown = call("container_list", json!({})).await.unwrap();
            if shown.contains(what) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("never saw {what}: {shown}");
    }
    wait_state(&call, "srv\texited").await;
    call("container_start", json!({ "name": "srv" }))
        .await
        .unwrap();
    wait_state(&call, "srv\trunning").await;
    call("container_remove", json!({ "name": "srv" }))
        .await
        .unwrap();
    let list = call("container_list", json!({})).await.unwrap();
    assert!(
        list.contains("workspace") && !list.contains("srv"),
        "{list}"
    );
    let err = call(
        "container_exec",
        json!({ "name": "srv", "command": "true" }),
    )
    .await
    .unwrap_err();
    assert!(err.contains("no container `srv`"), "{err}");
    let err = call(
        "container_run",
        json!({ "name": "Bad Name", "image": "alpine:3" }),
    )
    .await
    .unwrap_err();
    assert!(err.contains("1–40 characters"), "{err}");

    // ---- a bare public name is public: nothing of the chat's is called alpine
    call(
        "container_run",
        json!({ "name": "bare", "image": "alpine", "command": "sleep 60" }),
    )
    .await
    .unwrap();
    let out = call(
        "container_exec",
        json!({ "name": "bare", "command": "cat /etc/os-release" }),
    )
    .await
    .unwrap();
    assert!(
        out.contains("Alpine"),
        "the public alpine, not a tag of this chat: {out}"
    );
    call("container_remove", json!({ "name": "bare" }))
        .await
        .unwrap();

    // ---- a build of the chat's own, then a container from it
    let out = call(
        "container_build",
        json!({ "tag": "tools", "content": "FROM alpine:3\nRUN echo handmade > /marker\n" }),
    )
    .await
    .unwrap();
    assert!(
        out.contains("Built `chat-") && out.contains("handmade") || out.contains("Built `chat-"),
        "{out}"
    );
    call(
        "container_run",
        json!({ "name": "built", "image": "tools", "command": "sleep 60" }),
    )
    .await
    .unwrap();
    let out = call(
        "container_exec",
        json!({ "name": "built", "command": "cat /marker" }),
    )
    .await
    .unwrap();
    assert!(out.contains("handmade"), "{out}");

    // ---- secrets: made by the service, seen once by the model, plain in the container
    let out = call(
        "secret_generate",
        json!({ "name": "db_password", "kind": "password", "description": "postgres" }),
    )
    .await
    .unwrap();
    assert!(out.contains("Made a password named `db_password`"), "{out}");
    let list = call("secret_list", json!({})).await.unwrap();
    assert!(list.contains("db_password\tpostgres"), "{list}");
    let value = call("secret_read", json!({ "name": "db_password" }))
        .await
        .unwrap();
    assert_eq!(value.len(), 24, "the value itself, once: {value}");
    // A key a command made goes into the store without passing through the model.
    call("container_exec", json!({ "name": "workspace", "script": "umask 077; mkdir -p /tmp/k && ssh-keygen -q -t ed25519 -N '' -f /workspace/.tmp_key </dev/null; rm -f /workspace/.tmp_key.pub" })).await.unwrap();
    let out = call(
        "secret_put",
        json!({ "name": "deploy_key", "path": ".tmp_key", "description": "ed25519" }),
    )
    .await
    .unwrap();
    assert!(
        out.contains("taken from `.tmp_key`") && out.contains("/run/secrets/deploy_key"),
        "{out}"
    );
    assert!(
        call("workspace_read", json!({ "path": ".tmp_key" }))
            .await
            .unwrap_err()
            .contains("no `"),
        "the key is gone from the workspace"
    );
    // On disk there is nothing plain.
    let sealed = std::fs::read_to_string(
        dir.path()
            .join("chats")
            .join(&chat.id)
            .join("secrets/deploy_key.md"),
    )
    .unwrap();
    assert!(
        sealed.contains("BEGIN AGE ENCRYPTED FILE") && !sealed.contains("PRIVATE KEY"),
        "{sealed}"
    );
    // And in the container: plain, readable, the right key.
    let out = call("container_exec", json!({ "name": "workspace", "script": "test $(wc -c < /run/secrets/db_password) -eq 24 && stat -c %a /run/secrets/deploy_key && ssh-keygen -l -f /run/secrets/deploy_key >/dev/null && echo key-ok" })).await.unwrap();
    assert!(
        out.contains("exit code 0") && out.contains("600") && out.contains("key-ok"),
        "{out}"
    );
    // A service gets the ones it is named, not the others.
    call("container_run", json!({ "name": "sec", "image": "alpine:3", "command": "sleep 60", "secrets": ["db_password"] })).await.unwrap();
    let out = call(
        "container_exec",
        json!({ "name": "sec", "command": "ls /run/secrets" }),
    )
    .await
    .unwrap();
    assert!(
        out.contains("db_password") && !out.contains("deploy_key"),
        "{out}"
    );
    let err = call(
        "container_run",
        json!({ "name": "nope", "image": "alpine:3", "secrets": ["not-there"] }),
    )
    .await
    .unwrap_err();
    assert!(err.contains("no secret `not-there`"), "{err}");
    // What the transcript keeps is a mask; the model got the value.
    let masker = app.masker(&chat.id).await;
    assert_eq!(
        masker.text(&format!("PGPASSWORD={value}")),
        "PGPASSWORD=‹secret:db_password›"
    );
    assert_eq!(masker.text("deploy_key only"), "deploy_key only");

    // ---- plan mode never runs a thing
    let plan = store::ToolPolicy {
        mode: store::MODE_PLAN.into(),
        categories: vec![],
    };
    let err = app
        .tools
        .call(
            ctx.clone(),
            &plan,
            "container_exec",
            json!({ "name": "workspace", "command": "true" }),
        )
        .await
        .unwrap_err();
    assert!(err.contains("plan mode"), "{err}");
    let err = app
        .tools
        .call(
            ctx.clone(),
            &plan,
            "secret_read",
            json!({ "name": "db_password" }),
        )
        .await
        .unwrap_err();
    assert!(err.contains("plan mode"), "{err}");
    assert!(
        app.tools
            .call(ctx.clone(), &plan, "secret_list", json!({}))
            .await
            .unwrap()
            .contains("db_password")
    );

    // ---- deleting the chat takes everything with it
    app.delete_chat(&chat.id).await.unwrap();
    let engine = app.engine().await.unwrap();
    assert!(engine.list(&chat.id).await.unwrap().is_empty());
    assert!(engine.images(&chat.id).await.unwrap().is_empty());
    assert!(
        dir.path()
            .join("trash")
            .read_dir()
            .map(|mut d| d.next().is_some())
            .unwrap_or(false),
        "the files went to the trash"
    );
}

#[tokio::test]
async fn container_write_wants_exactly_one_of_text_and_a_workspace_file() {
    let dir = tempfile::tempdir().unwrap();
    let app = App::for_tests_with_key(dir.path(), Some(dir.path().join("secrets.key"))).await;
    let chat = app
        .store
        .create_chat_with(
            "copy",
            "default",
            store::MODE_ACT,
            vec!["workspace".into(), "docker".into()],
        )
        .await
        .unwrap();
    let policy = store::ToolPolicy::of(&chat);
    let ctx = ToolCtx {
        app: app.clone(),
        chat_id: chat.id.clone(),
        thread_id: ids::ulid(),
        cancel: CancellationToken::new(),
        out: Default::default(),
    };
    let call = |args: Value| {
        let app = app.clone();
        let ctx = ctx.clone();
        let policy = policy.clone();
        async move { app.tools.call(ctx, &policy, "container_write", args).await }
    };

    // Each refusal names the other half, because the model has to pick one.
    let neither = call(json!({ "name": "db", "path": "/tmp/x" }))
        .await
        .unwrap_err();
    assert!(
        neither.contains("`content`") && neither.contains("`from`"),
        "{neither}"
    );
    let both = call(json!({
        "name": "db", "path": "/tmp/x", "content": "a", "from": "attachments/a.sql"
    }))
    .await
    .unwrap_err();
    assert!(both.contains("not both"), "{both}");

    // A workspace file the chat does not have is named, not guessed at.
    let missing = call(json!({
        "name": "db", "path": "/tmp/x", "from": "attachments/nope.sql"
    }))
    .await
    .unwrap_err();
    assert!(missing.contains("nope.sql"), "{missing}");

    // Text past the inline cap is pointed at the workspace, not refused flat.
    let big = call(json!({
        "name": "db", "path": "/tmp/x",
        "content": "x".repeat(crate::workspace::MAX_WRITE + 1)
    }))
    .await
    .unwrap_err();
    assert!(big.contains("`from`"), "{big}");
}

#[tokio::test]
async fn a_secret_taken_from_a_file_stays_until_the_store_has_it() {
    let dir = tempfile::tempdir().unwrap();
    let app = App::for_tests_with_key(dir.path(), Some(dir.path().join("secrets.key"))).await;
    let chat = app
        .store
        .create_chat_with("one", "default", store::MODE_ACT, vec!["secrets".into()])
        .await
        .unwrap();
    let policy = store::ToolPolicy::of(&chat);
    let ctx = ToolCtx {
        app: app.clone(),
        chat_id: chat.id.clone(),
        thread_id: ids::ulid(),
        cancel: CancellationToken::new(),
        out: Default::default(),
    };
    let call = |name: &'static str, args: Value| {
        let app = app.clone();
        let ctx = ctx.clone();
        let policy = policy.clone();
        async move { app.tools.call(ctx, &policy, name, args).await }
    };

    // The store refuses an empty secret. The source file must survive that refusal: it is the
    // only copy of a key a command may have just generated.
    let key = app.store.workspace_dir(&chat.id).join("fresh.pem");
    tokio::fs::write(&key, b"").await.unwrap();
    let err = call(
        "secret_put",
        json!({ "name": "fresh", "path": "fresh.pem" }),
    )
    .await
    .unwrap_err();
    assert!(err.contains("empty"), "{err}");
    assert!(
        key.is_file(),
        "a refused secret left the source file behind"
    );

    // The success path moves it to the trash rather than unlinking it.
    tokio::fs::write(&key, b"generated-key-bytes")
        .await
        .unwrap();
    let saved = call(
        "secret_put",
        json!({ "name": "fresh", "path": "fresh.pem" }),
    )
    .await
    .unwrap();
    assert!(saved.contains("in the trash now"), "{saved}");
    assert!(!key.exists(), "the source leaves the workspace");
    let trashed = tokio::fs::read_dir(dir.path().join("trash"))
        .await
        .unwrap()
        .next_entry()
        .await
        .unwrap()
        .unwrap();
    assert!(
        trashed.file_name().to_string_lossy().ends_with("fresh.pem"),
        "{:?}",
        trashed.file_name()
    );
}

#[tokio::test]
async fn what_a_tool_writes_arrives_as_it_was_given() {
    let dir = tempfile::tempdir().unwrap();
    let app = App::for_tests_with_key(dir.path(), Some(dir.path().join("secrets.key"))).await;
    let chat = app
        .store
        .create_chat_with(
            "one",
            "default",
            store::MODE_ACT,
            vec!["workspace".into(), "secrets".into()],
        )
        .await
        .unwrap();
    let policy = store::ToolPolicy::of(&chat);
    let ctx = ToolCtx {
        app: app.clone(),
        chat_id: chat.id.clone(),
        thread_id: ids::ulid(),
        cancel: CancellationToken::new(),
        out: Default::default(),
    };
    let call = |name: &'static str, args: Value| {
        let app = app.clone();
        let ctx = ctx.clone();
        let policy = policy.clone();
        async move { app.tools.call(ctx, &policy, name, args).await }
    };

    // A file's body is not a name: the whitespace at both ends is the content.
    call(
        "workspace_write",
        json!({ "path": "keep.txt", "content": "  first  \n\n" }),
    )
    .await
    .unwrap();
    let read = app
        .store
        .workspace(&chat.id)
        .bytes("keep.txt")
        .await
        .unwrap()
        .1;
    assert_eq!(String::from_utf8(read).unwrap(), "  first  \n\n");

    // And a secret value is bytes the operator chose, spaces included.
    call(
        "secret_put",
        json!({ "name": "kept", "value": "  a secret  " }),
    )
    .await
    .unwrap();
    let secret = call("secret_read", json!({ "name": "kept" }))
        .await
        .unwrap();
    assert_eq!(secret, "  a secret  ");
}
