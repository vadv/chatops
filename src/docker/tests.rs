use super::*;

/// An install id of our own. The real service has a different one, so its sweep
/// cannot see anything these tests make — which is what makes it safe to run them
/// against a shared engine.
const TEST_INSTALL: &str = "chat-docker-test";

#[test]
fn the_dockerfile_and_the_dockerignore_travel_even_when_excluded() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("ctx");
    std::fs::create_dir_all(root.join("build")).unwrap();
    std::fs::write(root.join("Dockerfile"), "FROM alpine\n").unwrap();
    std::fs::write(root.join("build/probe.Dockerfile"), "FROM alpine\n").unwrap();
    // A `*` rule leaves out even the file the build was asked for, and the rules file.
    std::fs::write(root.join(".dockerignore"), "*\n").unwrap();
    let bytes = context_tarball(&root, &[], "build/probe.Dockerfile").unwrap();
    let mut archive = tar::Archive::new(bytes.as_slice());
    let mut names = Vec::new();
    let mut ignore = String::new();
    for entry in archive.entries().unwrap() {
        let mut entry = entry.unwrap();
        let name = entry.path().unwrap().to_string_lossy().to_string();
        if name == ".dockerignore" {
            std::io::Read::read_to_string(&mut entry, &mut ignore).unwrap();
        }
        names.push(name);
    }
    assert!(
        names.contains(&"build/probe.Dockerfile".to_string()),
        "{names:?}"
    );
    assert!(ignore.contains("!build/probe.Dockerfile"), "{ignore}");
}

#[test]
fn names_are_lowercased_and_scoped_to_the_chat() {
    assert_eq!(
        container_name("01M8QX50GF1KXW6Q119D55ZDAT", "pg"),
        "chat-01m8qx50gf1kxw6q119d55zdat-pg"
    );
    assert_eq!(
        image_tag("01M8QX50GF1KXW6Q119D55ZDAT", "tools"),
        "chat-01m8qx50gf1kxw6q119d55zdat:tools"
    );
    assert_eq!(
        network("01M8QX50GF1KXW6Q119D55ZDAT"),
        "chat-01m8qx50gf1kxw6q119d55zdat"
    );
    assert_eq!(
        egress_network("01M8QX50GF1KXW6Q119D55ZDAT"),
        "chat-01m8qx50gf1kxw6q119d55zdat-egress"
    );
    assert_eq!(
        volume_name("01M8QX50GF1KXW6Q119D55ZDAT", "data"),
        "chat-01m8qx50gf1kxw6q119d55zdat-data"
    );
}

#[test]
fn names_reject_what_the_engine_would_mangle() {
    for good in ["pg", "postgres-17", "a", "x-y-z"] {
        assert!(valid_name(good), "{good}");
    }
    for bad in ["", "-pg", "Postgres", "pg_", "a b", "a/b", &"a".repeat(41)] {
        assert!(!valid_name(bad), "{bad:?}");
    }
    assert!(valid_tag("tools") && valid_tag("v1.2_beta"));
    assert!(!valid_tag("Tool Box") && !valid_tag(""));
    assert!(valid_image("postgres:17") && valid_image("ghcr.io/owner/img@sha256:abc"));
    assert!(!valid_image("") && !valid_image("a b"));
}

#[test]
fn tail_keeps_both_ends_and_counts_the_middle() {
    let mut tail = Tail::new(20);
    tail.push(b"0123456789");
    assert_eq!(tail.finish(), "0123456789");

    let mut tail = Tail::new(20);
    for i in 0..10 {
        tail.push(format!("{i:04}").as_bytes());
    }
    let out = tail.finish();
    assert!(out.starts_with("0000"), "{out}");
    assert!(out.ends_with("0009"), "{out}");
    assert!(out.contains("bytes skipped"), "{out}");
}

#[test]
fn secrets_archive_is_a_directory_of_plain_files() {
    let bytes = secrets_archive(
        &[
            ("pg_password".into(), b"s3cret".to_vec()),
            ("vpn.conf".into(), b"k=".to_vec()),
        ],
        None,
    )
    .unwrap();
    let mut archive = tar::Archive::new(bytes.as_slice());
    let mut names = Vec::new();
    for entry in archive.entries().unwrap() {
        let entry = entry.unwrap();
        names.push((
            entry.path().unwrap().to_string_lossy().into_owned(),
            entry.header().mode().unwrap(),
        ));
    }
    assert_eq!(
        names,
        vec![
            ("secrets".into(), 0o755),
            ("secrets/pg_password".into(), 0o600),
            ("secrets/vpn.conf".into(), 0o600)
        ]
    );
    assert!(secrets_archive(&[("../x".into(), vec![])], None).is_err());
    assert!(secrets_archive(&[(".ssh".into(), vec![])], None).is_err());
}

/// An image the engine does not have yet is pulled — the common case for the agent,
/// which names whatever image it likes. Off unless `CHAT_DOCKER_TEST=1`.
#[tokio::test]
async fn an_absent_image_is_pulled() {
    if std::env::var("CHAT_DOCKER_TEST").is_err() {
        return;
    }
    const CHAT: &str = "01CHATTEST000000000000001";
    // An install id of our own, so the real service's sweep cannot see these objects.
    let dir = tempfile::tempdir().unwrap();
    let engine = Engine::connect("unix:///var/run/docker.sock", dir.path(), TEST_INSTALL)
        .await
        .unwrap();
    let _forget = ForgetChat::new("unix:///var/run/docker.sock", CHAT);
    engine.remove_chat(CHAT).await;
    let container = engine
        .run(
            CHAT,
            RunSpec {
                name: "pulled".into(),
                role: ROLE_SERVICE,
                image: std::env::var("CHAT_TEST_PULL_IMAGE")
                    .unwrap_or_else(|_| "busybox:1.37".into()),
                command: Some("sleep 30".into()),
                env: vec![],
                ports: vec![],
                workspace: None,
                secrets: vec![],
                volumes: vec![],
                internet: false,
                net_admin: false,
                devices: vec![],
                thread: None,
            },
            false,
        )
        .await;
    match container {
        Ok(c) => assert_eq!(c.state, "running", "{c:?}"),
        Err(e) => panic!("pulling busybox:1.37 failed: {e}"),
    }
    engine.remove_chat(CHAT).await;
}

/// Everything above, against a real engine. Off unless `CHAT_DOCKER_TEST=1`: it
/// needs Docker on this machine and the public image `alpine:3`.
/// A cold base image (an old tag, never built on this host) is the case Docker 28's
/// BuildKit cannot do over the API: "no active sessions". The CLI fallback must
/// carry it. Off unless CHAT_TEST_BUILD_BASE names such a base; a real engine.
#[tokio::test]
async fn a_cold_base_builds_through_the_cli_fallback() {
    let Ok(base) = std::env::var("CHAT_TEST_BUILD_BASE") else {
        return;
    };
    let host =
        std::env::var("DOCKER_HOST").unwrap_or_else(|_| "unix:///var/run/docker.sock".into());
    let data_dir = tempfile::tempdir().unwrap();
    let engine = Engine::connect(&host, data_dir.path(), TEST_INSTALL)
        .await
        .unwrap();
    let chat = crate::ids::ulid();
    let _forget = ForgetChat::new(&host, &chat);
    let dir = tempfile::tempdir().unwrap();
    let context = dir.path().join("ctx");
    std::fs::create_dir_all(&context).unwrap();
    std::fs::write(
        context.join("Dockerfile"),
        format!("FROM {base}\nRUN echo cold-ok\n"),
    )
    .unwrap();
    let log = engine
        .build(&chat, "cold", &context, "Dockerfile", &mut |_| {})
        .await
        .unwrap();
    assert!(!log.is_empty());
    let _ = engine.remove_image(&image_tag(&chat, "cold")).await;
}

#[tokio::test]
async fn a_real_engine_builds_runs_executes_and_forgets() {
    use crate::ids;
    if std::env::var("CHAT_DOCKER_TEST").is_err() {
        return;
    }
    const CHAT: &str = "01CHATTEST000000000000000";
    async fn run(
        engine: &Engine,
        container: &str,
        command: &str,
    ) -> (Result<ExecOutcome, String>, String) {
        let mut heard = String::new();
        let out = engine
            .exec(
                container,
                Exec::Line(command),
                ExecOptions {
                    user: None,
                    grep: None,
                    tail: None,
                    env: &[],
                    workdir: None,
                    limit: Duration::from_secs(20),
                    cancel: &CancellationToken::new(),
                    on_output: &mut |piece| heard.push_str(&piece),
                },
            )
            .await;
        (out, heard)
    }
    /// `pattern` is a regex that does not match the shell that runs the check itself.
    async fn run_with(
        engine: &Engine,
        container: &str,
        what: Exec<'_>,
    ) -> (Result<ExecOutcome, String>, String) {
        let mut heard = String::new();
        let out = engine
            .exec(
                container,
                what,
                ExecOptions {
                    user: None,
                    grep: None,
                    tail: None,
                    env: &[],
                    workdir: None,
                    limit: Duration::from_secs(20),
                    cancel: &CancellationToken::new(),
                    on_output: &mut |piece| heard.push_str(&piece),
                },
            )
            .await;
        (out, heard)
    }
    async fn gone(engine: &Engine, container: &str, pattern: &str) -> bool {
        let (out, _) = run(
            engine,
            container,
            &format!("pgrep -f '{pattern}' >/dev/null && echo still-alive || echo gone"),
        )
        .await;
        out.unwrap().output.contains("gone")
    }

    let host =
        std::env::var("CHAT_DOCKER_HOST").unwrap_or_else(|_| "unix:///var/run/docker.sock".into());
    let data_dir = tempfile::tempdir().unwrap();
    let engine = Engine::connect(&host, data_dir.path(), TEST_INSTALL)
        .await
        .unwrap();
    let _forget = ForgetChat::new(&host, CHAT);
    assert!(!engine.version().await.unwrap().is_empty());
    engine.remove_chat(CHAT).await;

    let dir = tempfile::tempdir().unwrap();
    let workspace = dir.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("from-host.txt"), "hello\n").unwrap();
    let plain = |name: &'static str| RunSpec {
        name: name.into(),
        role: ROLE_SERVICE,
        image: "alpine:3".into(),
        command: None,
        env: vec![],
        ports: vec![],
        workspace: None,
        secrets: vec![],
        volumes: vec![],
        internet: false,
        net_admin: false,
        devices: vec![],
        thread: None,
    };

    // ---- run with the workspace, a secret, a port and the internet
    let mut first = plain("probe");
    first.command = Some("sleep 300".into());
    first.env = vec![("WHO".into(), "probe".into())];
    first.ports = vec![80];
    first.workspace = Some(workspace.clone());
    first.secrets = vec![("token.txt".into(), b"abc".to_vec())];
    first.internet = true;
    let container = engine.run(CHAT, first.clone(), false).await.unwrap();
    assert_eq!(container.state, "running", "{container:?}");
    assert_eq!(container.secrets, vec!["token.txt"]);
    assert!(container.workspace && container.internet, "{container:?}");
    assert_eq!(
        container.ports.len(),
        1,
        "published on localhost: {container:?}"
    );
    let full = container_name(CHAT, "probe");

    // ---- the same name twice is refused; replace recreates
    let again = engine.run(CHAT, plain("probe"), false).await;
    assert!(again.unwrap_err().contains("replace=true"));
    engine.run(CHAT, first, true).await.unwrap();
    assert_eq!(engine.list(CHAT).await.unwrap().len(), 1);

    // ---- secrets and the workspace are plain files inside
    let (out, heard) = run(&engine, &full, "cat /run/secrets/token.txt; echo; cat /workspace/from-host.txt; echo $WHO; cat /tmp/.chat-exec-*.pid >/dev/null && echo pidfile-there").await;
    let out = out.unwrap();
    assert_eq!(out.exit_code, Some(0), "{}", out.output);
    assert_eq!(out.output, "abc\nhello\nprobe\npidfile-there\n");
    assert!(
        heard == out.output,
        "every chunk reaches the listener as it comes: {heard:?}"
    );

    let (out, _) = run(
        &engine,
        &full,
        "echo from-container > /workspace/written.txt && test -w /workspace && echo writable",
    )
    .await;
    assert!(out.unwrap().output.contains("writable"));
    assert_eq!(
        std::fs::read_to_string(workspace.join("written.txt")).unwrap(),
        "from-container\n"
    );

    let (out, _) = run(
        &engine,
        &full,
        "ip route; wget -qO- -T 5 http://1.1.1.1/ >/dev/null 2>&1 && echo online || echo offline",
    )
    .await;
    let out = out.unwrap();
    assert!(
        out.output.contains("online"),
        "internet was asked for:\n{}",
        out.output
    );

    // ---- a script on stdin: quotes, dollars and backslashes travel exactly as written
    let (out, _) = run_with(&engine, &full, Exec::Script("set -e\nname=\"world 'quoted' \\\"x\\\"\"\necho \"hello $name\"\nprintf '%s\\n' 'a  b' \"c    d\"\n")).await;
    let out = out.unwrap();
    assert_eq!(out.output, "hello world 'quoted' \"x\"\na  b\nc    d\n");

    // ---- a script by path, put there without a shell; and files read back
    engine
        .put_file(
            &full,
            "/opt/chat/probe.sh",
            b"#!/bin/sh\necho from-file $((6*7))\n",
            0o755,
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        engine
            .get_file(&full, "/opt/chat/probe.sh")
            .await
            .unwrap()
            .unwrap(),
        b"#!/bin/sh\necho from-file $((6*7))\n"
    );
    let (out, _) = run_with(&engine, &full, Exec::File("/opt/chat/probe.sh")).await;
    assert_eq!(out.unwrap().output, "from-file 42\n");
    assert!(engine.get_file(&full, "/nope").await.unwrap().is_none());
    assert!(
        engine
            .put_file(&full, "relative/x", b"x", 0o644, None)
            .await
            .is_err()
    );
    assert!(
        engine
            .put_file(&full, "/../x", b"x", 0o644, None)
            .await
            .is_err()
    );
    let (out, _) = run_with(&engine, &full, Exec::File("/no/such/script.sh")).await;
    assert!(out.unwrap().exit_code != Some(0));

    // ---- a command that overruns its limit is killed; so is a cancelled one
    let out = engine
        .exec(
            &full,
            Exec::Line("sleep 310"),
            ExecOptions {
                user: None,
                grep: None,
                tail: None,
                env: &[],
                workdir: None,
                limit: Duration::from_millis(800),
                cancel: &CancellationToken::new(),
                on_output: &mut |_: String| {},
            },
        )
        .await
        .unwrap();
    assert!(out.cut_short, "{out:?}");
    let cancel = CancellationToken::new();
    let killer = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(500)).await;
        killer.cancel();
    });
    let out = engine
        .exec(
            &full,
            Exec::Line("sleep 400"),
            ExecOptions {
                user: None,
                grep: None,
                tail: None,
                env: &[],
                workdir: None,
                limit: Duration::from_secs(30),
                cancel: &cancel,
                on_output: &mut |_: String| {},
            },
        )
        .await;
    assert_eq!(out.unwrap_err(), "cancelled");
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert!(
        gone(&engine, &full, "sleep 31[0]").await,
        "the sleeper was killed"
    );
    assert!(
        gone(&engine, &full, "sleep 40[0]").await,
        "the cancelled sleeper was killed"
    );

    // ---- nothing outside the chat can be addressed
    let out = engine
        .exec(
            "definitely-not-a-container",
            Exec::Line("true"),
            ExecOptions {
                user: None,
                grep: None,
                tail: None,
                env: &[],
                workdir: None,
                limit: Duration::from_secs(5),
                cancel: &CancellationToken::new(),
                on_output: &mut |_: String| {},
            },
        )
        .await;
    assert!(out.unwrap_err().contains("engine answered"));

    // ---- events flow (the stream is lazy: it must be polled to be subscribed)
    let (tx, mut rx) = tokio::sync::mpsc::channel(16);
    let mut events = engine.events();
    tokio::spawn(async move {
        while let Some(event) = events.next().await {
            if tx.send(event).await.is_err() {
                break;
            }
        }
    });
    tokio::time::sleep(Duration::from_millis(400)).await;
    run(&engine, &full, "true").await.0.unwrap();
    let event = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(
        (event.chat.as_str(), event.name.as_str()),
        (CHAT, "probe"),
        "{event:?}"
    );

    // ---- lifecycle
    engine.stop(CHAT, "probe").await.unwrap();
    assert_eq!(
        engine.find(CHAT, "probe").await.unwrap().unwrap().state,
        "exited"
    );
    engine.start(CHAT, "probe").await.unwrap();
    assert_eq!(
        engine.find(CHAT, "probe").await.unwrap().unwrap().state,
        "running"
    );
    engine.remove(CHAT, "probe").await.unwrap();
    assert!(
        engine.list(CHAT).await.unwrap().is_empty(),
        "only the chat's own containers"
    );
    assert!(engine.remove(CHAT, "not-there").await.is_err());

    // ---- build an image of the chat's own, then run it
    let context = dir.path().join("context");
    std::fs::create_dir_all(&context).unwrap();
    std::fs::write(context.join("Dockerfile"), "FROM alpine:3\nARG CHAT_UID\nRUN echo built-ok > /marker && echo uid=$CHAT_UID >> /marker\n").unwrap();
    std::fs::write(context.join(".dockerignore"), "skipme\n").unwrap();
    std::fs::write(context.join("skipme"), "x").unwrap();
    let mut heard = String::new();
    let tail = engine
        .build(CHAT, "tools", &context, "Dockerfile", &mut |line| {
            heard.push_str(&line)
        })
        .await
        .unwrap();
    assert!(heard.contains("RUN"), "the build talks as it goes: {heard}");
    assert!(!tail.is_empty());
    let images = engine.images(CHAT).await.unwrap();
    assert_eq!(
        images.iter().map(|i| i.tag.as_str()).collect::<Vec<_>>(),
        vec![image_tag(CHAT, "tools")]
    );

    let missing = engine
        .run(
            CHAT,
            RunSpec {
                image: image_tag(CHAT, "never-built"),
                ..plain("x")
            },
            false,
        )
        .await;
    assert!(
        missing.unwrap_err().contains("not built"),
        "an image of the chat is never pulled"
    );

    let mut built = plain("built");
    built.image = image_tag(CHAT, "tools");
    built.command = Some("sleep 60".into());
    built.thread = Some("t1".into());
    let built = engine.run(CHAT, built, false).await.unwrap();
    assert_eq!(built.thread.as_deref(), Some("t1"));
    let (out, _) = run(&engine, &container_name(CHAT, "built"), "cat /marker").await;
    let out = out.unwrap();
    assert!(out.output.starts_with("built-ok"), "{}", out.output);
    assert!(
        out.output.contains("uid="),
        "build args passed: {}",
        out.output
    );
    assert!(engine.logs(CHAT, "built", 10).await.unwrap().is_empty());

    // ---- the whole chat forgotten
    let removed = engine.remove_chat(CHAT).await;
    assert!(
        removed.iter().any(|r| r.starts_with("container built")),
        "{removed:?}"
    );
    assert!(
        removed.iter().any(|r| r.starts_with("network ")),
        "{removed:?}"
    );
    assert!(
        removed.iter().any(|r| r.starts_with("image ")),
        "{removed:?}"
    );
    assert!(engine.list(CHAT).await.unwrap().is_empty());
    assert!(engine.images(CHAT).await.unwrap().is_empty());
    let _ = ids::random(2);
}

#[test]
fn build_progress_becomes_readable_lines() {
    // A BuildKit status message, as the engine sends it: steps, their output, errors.
    let status = match BuildInfoAux::BuildKit(Default::default()) {
        BuildInfoAux::BuildKit(status) => status,
        _ => unreachable!(),
    };
    let step = |digest: &str, name: &str, cached: bool| {
        let mut vertex = status.vertexes.first().cloned().unwrap_or_default();
        vertex.digest = digest.into();
        vertex.name = name.into();
        vertex.cached = cached;
        vertex.started = Some(Default::default());
        vertex
    };
    let mut first = status.clone();
    first.vertexes = vec![
        step("sha:a", "[1/2] RUN echo built-ok > /marker", false),
        step("sha:b", "[internal] load metadata", true),
    ];
    let mut said = HashSet::new();
    assert_eq!(
        build_lines(
            BuildInfo {
                aux: Some(BuildInfoAux::BuildKit(first)),
                stream: None,
                ..Default::default()
            },
            &mut said
        ),
        vec![
            "[1/2] RUN echo built-ok > /marker".to_string(),
            "[internal] load metadata (cached)".to_string()
        ]
    );
    // The same step again says nothing new; its output and an error do.
    let mut second = status.clone();
    second.vertexes = vec![step("sha:a", "[1/2] RUN echo built-ok > /marker", false)];
    second.logs = vec![{
        let mut log = second.logs.first().cloned().unwrap_or_default();
        log.msg = b"built-ok\n".to_vec();
        log
    }];
    assert_eq!(
        build_lines(
            BuildInfo {
                aux: Some(BuildInfoAux::BuildKit(second)),
                stream: None,
                ..Default::default()
            },
            &mut said
        ),
        vec!["built-ok\n".to_string()]
    );
    let mut third = status.clone();
    let mut failed = step("sha:a", "[2/2] RUN false", false);
    failed.error = "process /bin/sh did not complete successfully: exit code: 1".into();
    third.vertexes = vec![failed];
    let lines = build_lines(
        BuildInfo {
            aux: Some(BuildInfoAux::BuildKit(third)),
            stream: Some("naming to chat-x:tools\n".into()),
            ..Default::default()
        },
        &mut said,
    );
    assert_eq!(
        lines,
        vec![
            "ERROR [2/2] RUN false: process /bin/sh did not complete successfully: exit code: 1"
                .to_string(),
            "naming to chat-x:tools\n".to_string()
        ]
    );
}

#[test]
fn context_tarball_honours_dockerignore_and_keeps_symlinks_as_links() {
    let dir = tempfile::tempdir().unwrap();
    // The context is one directory inside the temporary one; the rest is outside it.
    let root = dir.path().join("ctx");
    std::fs::create_dir_all(root.join("scripts/nested")).unwrap();
    std::fs::write(root.join("Dockerfile"), "FROM alpine\n").unwrap();
    std::fs::write(root.join(".dockerignore"), "memory\n*.log\n").unwrap();
    std::fs::write(root.join("app.log"), "noise").unwrap();
    std::fs::write(root.join("scripts/nested/run.sh"), "#!/bin/sh\n").unwrap();
    std::fs::create_dir_all(root.join("memory")).unwrap();
    std::fs::write(root.join("memory/notes.md"), "private notes").unwrap();
    std::fs::write(dir.path().join("outside.txt"), "not in the context").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("../../outside.txt", root.join("scripts/link")).unwrap();

    let bytes = context_tarball(&root, &[], "Dockerfile").unwrap();
    let mut archive = tar::Archive::new(bytes.as_slice());
    let mut names = Vec::new();
    for entry in archive.entries().unwrap() {
        let entry = entry.unwrap();
        names.push(format!("{:?}", entry.header().entry_type()));
        names.push(entry.path().unwrap().to_string_lossy().into_owned());
    }
    let joined = names.join(" ");
    assert!(
        joined.contains("Dockerfile") && joined.contains(".dockerignore"),
        "{joined}"
    );
    assert!(joined.contains("scripts/nested/run.sh"), "{joined}");
    assert!(
        !joined.contains("app.log") && !joined.contains("memory"),
        "ignored files stay out: {joined}"
    );
    assert!(
        !joined.contains("outside.txt"),
        "nothing is read from outside: {joined}"
    );
    #[cfg(unix)]
    assert!(
        joined.contains("Symlink") && joined.contains("scripts/link"),
        "{joined}"
    );
}

#[test]
fn a_tag_carried_under_another_chats_name_is_not_ours_to_remove() {
    let a = "01CHATAAAAAAAAAAAAAAAAAA";
    let b = "01CHATBBBBBBBBBBBBBBBBBB";
    assert!(owns_tag(a, &image_tag(a, "tools")));
    assert!(
        !owns_tag(a, &image_tag(b, "tools")),
        "a retagged image belongs to the chat whose name it now carries"
    );
    assert!(
        !owns_tag(a, "ubuntu:24.04"),
        "an upstream image is nobody's chat tag"
    );
    assert!(
        !owns_tag(a, &format!("chat-{}x:tools", slug(a))),
        "the colon closes the name, so a longer one cannot be mistaken for it"
    );
}

#[test]
fn an_object_is_removed_only_when_its_chat_was_deleted_here() {
    use std::collections::HashSet;
    let tagged = |install: &str, folder: &str, chat: &str| {
        HashMap::from([
            (LABEL_INSTALL.to_string(), install.to_string()),
            (LABEL_DATA.to_string(), folder.to_string()),
            (LABEL_CHAT.to_string(), chat.to_string()),
        ])
    };
    let one = |id: &str| HashSet::from([id.to_string()]);
    let nobody: HashSet<String> = HashSet::new();

    // The tombstone is what grants removal.
    assert!(
        sweep::left_over(
            &tagged("us", "/var/chat", "deleted"),
            "us",
            "/var/chat",
            &nobody,
            &one("deleted")
        ),
        "a chat deleted here, whose docker the delete never reached, is left over"
    );

    // Everything below must survive, and each one used to be deleted by an earlier
    // reading of this rule.
    assert!(
        !sweep::left_over(
            &tagged("us", "/var/chat", "alive"),
            "us",
            "/var/chat",
            &one("alive"),
            &nobody
        ),
        "a chat the store has keeps everything"
    );
    assert!(
        !sweep::left_over(
            &tagged("us", "/var/chat", "gone"),
            "us",
            "/var/chat",
            &one("gone"),
            &one("gone")
        ),
        "a live record outweighs a tombstone: a restored chat is a chat"
    );
    assert!(
        !sweep::left_over(
            &tagged("us", "/var/chat", "unmentioned"),
            "us",
            "/var/chat",
            &one("someone-else"),
            &nobody
        ),
        "not being mentioned is not a deletion. This is the shape of a chats folder \
         restored from an older backup, and of a second store that shares one tcp:// \
         daemon and simply does not know this chat"
    );
    assert!(
        !sweep::left_over(
            &tagged("neighbour", "/var/chat", "deleted"),
            "us",
            "/var/chat",
            &nobody,
            &one("deleted")
        ),
        "another install's objects are not ours, tombstone or not"
    );
    assert!(
        !sweep::left_over(
            &tagged("us", "/srv/backup-of-us", "deleted"),
            "us",
            "/var/chat",
            &nobody,
            &one("deleted")
        ),
        "a copy of our folder carries our id but is a different folder, so it is not ours"
    );
    assert!(
        !sweep::left_over(
            &tagged("us", "/no/such/folder", "deleted"),
            "us",
            "/var/chat",
            &nobody,
            &one("deleted")
        ),
        "an object naming a folder we cannot see is not ours either"
    );
    assert!(
        !sweep::left_over(&HashMap::new(), "us", "/var/chat", &nobody, &nobody),
        "an object that named neither mark is nobody's to judge"
    );
    assert!(
        !sweep::left_over(
            &tagged("us", "/var/chat", "deleted"),
            "",
            "/var/chat",
            &nobody,
            &one("deleted")
        ),
        "and a run that could not write its own id removes nothing at all"
    );
    assert!(
        !sweep::left_over(
            &HashMap::from([
                (LABEL_INSTALL.to_string(), "us".to_string()),
                (LABEL_DATA.to_string(), "/var/chat".to_string()),
            ]),
            "us",
            "/var/chat",
            &nobody,
            &nobody
        ),
        "an object with no chat id is kept: there is no deletion to tie it to"
    );
}

#[tokio::test]
async fn a_sweep_clears_a_deleted_chat_whose_delete_never_reached_docker() {
    if std::env::var("CHAT_DOCKER_TEST").is_err() {
        return;
    }
    use std::collections::HashSet;
    let host =
        std::env::var("DOCKER_HOST").unwrap_or_else(|_| "unix:///var/run/docker.sock".into());
    let dir = tempfile::tempdir().unwrap();
    let engine = Engine::connect(&host, dir.path(), "sweep-test")
        .await
        .unwrap();

    // One volume for a chat deleted here whose docker the delete never reached — the
    // store has a tombstone and no record — and one for a chat the store still has.
    let gone = crate::ids::ulid();
    let kept = crate::ids::ulid();
    let gone_volume = engine.ensure_volume(&gone, "keep").await.unwrap();
    let kept_volume = engine.ensure_volume(&kept, "keep").await.unwrap();

    let _gone = ForgetChat::new(&host, &gone);
    let _kept = ForgetChat::new(&host, &kept);
    let live: HashSet<String> = [kept.clone()].into_iter().collect();
    let deleted: HashSet<String> = [gone.clone()].into_iter().collect();
    let swept = engine.sweep(async { Ok((live, deleted)) }).await.unwrap();
    assert!(
        swept.removed.contains(&format!("volume {gone_volume}")),
        "the unclaimed volume went: {swept:?}"
    );
    assert!(swept.refused.is_empty(), "nothing was refused: {swept:?}");
    // Not merely absent from a list of messages: still there in the engine.
    assert!(
        engine.docker.inspect_volume(&kept_volume).await.is_ok(),
        "a chat the store has lost nothing"
    );
}

#[tokio::test]
async fn a_sweep_never_touches_an_install_that_only_looks_like_ours() {
    if std::env::var("CHAT_DOCKER_TEST").is_err() {
        return;
    }
    use std::collections::HashSet;
    let host =
        std::env::var("DOCKER_HOST").unwrap_or_else(|_| "unix:///var/run/docker.sock".into());
    let ours = tempfile::tempdir().unwrap();
    let theirs = tempfile::tempdir().unwrap();
    let engine = Engine::connect(&host, ours.path(), "sweep-us")
        .await
        .unwrap();
    let neighbour = Engine::connect(&host, theirs.path(), "sweep-us")
        .await
        .unwrap();

    // The neighbour carries OUR install id — which is exactly what a copy or a
    // restore of a data folder does — in a folder of its own. Only the folder tells
    // these apart, and only the id tells a moved folder from a stranger, so both are
    // needed before anything may go. Both made their volume for a chat neither store
    // has, so an over-eager sweep would happily take both.
    let our_chat = crate::ids::ulid();
    let their_chat = crate::ids::ulid();
    let our_volume = engine.ensure_volume(&our_chat, "keep").await.unwrap();
    let their_volume = neighbour.ensure_volume(&their_chat, "keep").await.unwrap();
    let their_network = network(&their_chat);
    neighbour.ensure_network(&their_chat, false).await.unwrap();

    let _ours = ForgetChat::new(&host, &our_chat);
    let _theirs = ForgetChat::new(&host, &their_chat);
    // Both chats are tombstoned, so nothing but ownership separates them: this is the
    // copy-of-a-data-folder case, where the stranger carries our id and only the
    // folder gives it away.
    let deleted: HashSet<String> = [our_chat.clone(), their_chat.clone()].into_iter().collect();
    let live: HashSet<String> = HashSet::new();
    let swept = engine.sweep(async { Ok((live, deleted)) }).await.unwrap();
    assert!(
        swept.removed.contains(&format!("volume {our_volume}")),
        "our own unclaimed volume went: {swept:?}"
    );
    assert!(
        !swept
            .removed
            .iter()
            .any(|what| what.contains(&slug(&their_chat))),
        "a neighbour's objects are never ours: {swept:?}"
    );
    assert!(
        neighbour.docker.inspect_volume(&their_volume).await.is_ok(),
        "the neighbour's volume is still in the engine"
    );
    assert!(
        neighbour
            .docker
            .inspect_network(&their_network, None)
            .await
            .is_ok(),
        "the neighbour's network is still in the engine"
    );
}

#[tokio::test]
async fn a_test_that_fails_in_the_middle_still_forgets_its_chat() {
    if std::env::var("CHAT_DOCKER_TEST").is_err() {
        return;
    }
    let host =
        std::env::var("DOCKER_HOST").unwrap_or_else(|_| "unix:///var/run/docker.sock".into());
    let dir = tempfile::tempdir().unwrap();
    let chat = crate::ids::ulid();
    let engine = Engine::connect(&host, dir.path(), TEST_INSTALL)
        .await
        .unwrap();
    let volume = engine.ensure_volume(&chat, "keep").await.unwrap();

    // This is the whole reason the guard exists. Before it, a test that failed an
    // assertion in the middle never reached its cleanup line, and the containers it
    // had already made stayed on the engine with `restart=unless-stopped`, so Docker
    // started them again forever.
    let outcome = futures::FutureExt::catch_unwind(std::panic::AssertUnwindSafe(async {
        let _forget = ForgetChat::new(&host, &chat);
        panic!("the test failed before it could clean up");
    }))
    .await;
    assert!(outcome.is_err(), "the body was meant to panic");
    assert!(
        engine.docker.inspect_volume(&volume).await.is_err(),
        "the guard forgot the chat on the way out"
    );
}

#[tokio::test]
async fn an_unmentioned_chat_survives_and_a_deleted_one_does_not() {
    if std::env::var("CHAT_DOCKER_TEST").is_err() {
        return;
    }
    use std::collections::HashSet;
    let host =
        std::env::var("DOCKER_HOST").unwrap_or_else(|_| "unix:///var/run/docker.sock".into());
    let dir = tempfile::tempdir().unwrap();
    let engine = Engine::connect(&host, dir.path(), "sweep-tombstone")
        .await
        .unwrap();
    let deleted_chat = crate::ids::ulid();
    let unmentioned = crate::ids::ulid();
    let deleted_volume = engine.ensure_volume(&deleted_chat, "keep").await.unwrap();
    let unmentioned_volume = engine.ensure_volume(&unmentioned, "keep").await.unwrap();
    let _deleted = ForgetChat::new(&host, &deleted_chat);
    let _unmentioned = ForgetChat::new(&host, &unmentioned);

    // The store has no chats left and one tombstone. Two things have to hold at once:
    // the empty store must not stop the cleanup of the chat that really was deleted —
    // deleting your last chat while docker was down used to leave its containers
    // forever — and a chat that is merely unmentioned must survive, because that is
    // exactly what a chats folder restored from an older backup, or a second store
    // sharing one tcp:// daemon, looks like from here.
    let deleted: HashSet<String> = [deleted_chat.clone()].into_iter().collect();
    let live: HashSet<String> = HashSet::new();
    let swept = engine.sweep(async { Ok((live, deleted)) }).await.unwrap();
    assert!(
        swept.removed.contains(&format!("volume {deleted_volume}")),
        "the tombstoned chat's volume went: {swept:?}"
    );
    assert!(
        engine
            .docker
            .inspect_volume(&unmentioned_volume)
            .await
            .is_ok(),
        "an unmentioned chat kept everything"
    );
}
