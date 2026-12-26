use super::*;
#[tokio::test]
async fn an_interrupt_message_cuts_the_turn_and_takes_the_floor() {
    let dir = tempfile::tempdir().unwrap();
    let app = App::for_tests(dir.path()).await;
    let chat = app
        .store
        .create_chat_with("c", "default", crate::store::MODE_ACT, vec![])
        .await
        .unwrap();
    let h = app.create_thread(&chat.id, None).await.unwrap();

    app.post_message(&h, "long running please".into())
        .await
        .unwrap();
    assert!(
        wait_until(Duration::from_secs(30), || h
            .blocks()
            .iter()
            .any(|b| b.kind == Kind::Assistant && !b.complete))
        .await
    );
    app.post_message_with(
        &h,
        "take over now".into(),
        Vec::new(),
        crate::store::Delivery::Interrupt,
    )
    .await
    .unwrap();

    // The running turn is stopped, and the interrupting message starts its own turn
    // right after the stop — without waiting for any step or turn boundary.
    assert!(
        wait_until(Duration::from_secs(60), || h
            .blocks()
            .iter()
            .any(|b| b.text() == "take over now"))
        .await
    );
    assert!(
        wait_until(Duration::from_secs(60), || is_final(
            &h.blocks().last().unwrap().clone()
        ))
        .await
    );
    let blocks = h.blocks();
    let cut = blocks
        .iter()
        .position(|b| b.kind == Kind::System && b.attrs["code"].as_str() == Some("cut"))
        .expect("the first turn was cut short");
    assert!(
        !blocks
            .iter()
            .any(|b| b.kind == Kind::System && b.attrs["code"].as_str() == Some("stopped")),
        "an interrupt is not the operator pressing Stop, and must not be recorded as one"
    );
    let takeover = blocks
        .iter()
        .position(|b| b.text() == "take over now")
        .unwrap();
    assert!(
        takeover > cut,
        "the interrupt lands right after the cut it caused"
    );
    assert!(h.queue().is_empty());
}

#[tokio::test]
async fn stop_interrupts_a_running_turn_and_leaves_the_file_consistent() {
    let dir = tempfile::tempdir().unwrap();
    let app = App::for_tests(dir.path()).await;
    let chat = app
        .store
        .create_chat_with("c", "default", crate::store::MODE_ACT, vec![])
        .await
        .unwrap();
    let h = app.create_thread(&chat.id, None).await.unwrap();

    app.post_message(&h, "long running please".into())
        .await
        .unwrap();
    assert!(
        wait_until(Duration::from_secs(30), || h
            .blocks()
            .iter()
            .any(|b| b.kind == Kind::Assistant && !b.complete))
        .await
    );
    app.stop(&h);
    assert!(wait_until(Duration::from_secs(10), || h.lock().meta.status == IDLE).await);

    let blocks = h.blocks();
    let last = blocks.last().unwrap();
    assert_eq!(
        (last.kind, last.attrs["code"].as_str()),
        (Kind::System, Some("stopped"))
    );
    assert_eq!(blocks[1].stop(), Some("stopped"));
    assert!(blocks.iter().all(|b| b.complete));
    let (_, disk) = app.store.read_transcript(&chat.id, &h.id).await.unwrap();
    assert_eq!(disk.len(), blocks.len());
}

/// §7.3 regression: a stopped turn must close its assistant on the wire, not only in memory.
/// Subscribers receive the assistant's `block_end` carrying `complete=true` and `stop=stopped`,
/// ordered before the terminal notice, so the UI never keeps a historical step looking like
/// current work.
#[tokio::test]
async fn stop_publishes_the_final_block_end_before_the_terminal_notice() {
    let dir = tempfile::tempdir().unwrap();
    let app = App::for_tests(dir.path()).await;
    let chat = app
        .store
        .create_chat_with("c", "default", crate::store::MODE_ACT, vec![])
        .await
        .unwrap();
    let h = app.create_thread(&chat.id, None).await.unwrap();
    let mut events = h.subscribe();

    app.post_message(&h, "long running please".into())
        .await
        .unwrap();
    assert!(
        wait_until(Duration::from_secs(30), || h
            .blocks()
            .iter()
            .any(|b| b.kind == Kind::Assistant && !b.complete))
        .await
    );

    app.stop(&h);
    assert!(wait_until(Duration::from_secs(10), || h.lock().meta.status == IDLE).await);

    let mut assistant_end: Option<(u64, Value)> = None;
    let mut notice: Option<u64> = None;
    while let Ok(ev) = events.try_recv() {
        match ev.kind {
            "block_end" if ev.data["kind"] == "assistant" => {
                assistant_end = Some((ev.n, ev.data.clone()))
            }
            "block_start" if ev.data["kind"] == "system" => notice = Some(ev.n),
            _ => {}
        }
    }
    let (end_n, end) = assistant_end.expect("the stopped assistant was closed on the wire");
    assert_eq!(
        end["complete"],
        json!(true),
        "block_end carries the finished block"
    );
    assert_eq!(
        end["stop"],
        json!("stopped"),
        "the close says why the turn ended"
    );
    let notice_n = notice.expect("the terminal notice follows the close");
    assert!(
        end_n < notice_n,
        "the assistant closes before the notice explaining the stop"
    );

    let blocks = h.blocks();
    assert!(blocks.iter().all(|b| b.complete));
    let (_, disk) = app.store.read_transcript(&chat.id, &h.id).await.unwrap();
    assert_eq!(disk.len(), blocks.len());
}

#[tokio::test]
async fn a_finished_turn_pushes_once_but_an_operator_stop_does_not() {
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    use web_push_native::jwt_simple::algorithms::{ECDSAP256PublicKeyLike, ES256KeyPair};
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::method};

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(201))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let app = App::for_tests(dir.path()).await;
    let pair = ES256KeyPair::generate();
    app.notifications
        .subscribe(crate::notifications::Subscription {
            endpoint: format!("{}/push", server.uri()),
            keys: crate::notifications::SubscriptionKeys {
                p256dh: URL_SAFE_NO_PAD
                    .encode(pair.public_key().public_key().to_bytes_uncompressed()),
                auth: URL_SAFE_NO_PAD.encode([3u8; 16]),
            },
            created: String::new(),
        })
        .await
        .unwrap();
    let chat = app.store.create_chat("c", "default").await.unwrap();
    let h = app
        .create_thread(&chat.id, Some("Deploy".into()))
        .await
        .unwrap();

    app.post_message(&h, "hello".into()).await.unwrap();
    assert!(wait_until(Duration::from_secs(30), || answered(&h, 1)).await);
    for _ in 0..100 {
        if !server.received_requests().await.unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(server.received_requests().await.unwrap().len(), 1);

    app.post_message(&h, "long running please".into())
        .await
        .unwrap();
    assert!(
        wait_until(Duration::from_secs(30), || {
            h.blocks()
                .iter()
                .any(|b| b.kind == Kind::Assistant && !b.complete)
        })
        .await
    );
    app.stop(&h);
    assert!(wait_until(Duration::from_secs(10), || h.status() == IDLE).await);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        server.received_requests().await.unwrap().len(),
        1,
        "the operator already knows about their own Stop"
    );

    app.post_message(&h, "wait for user".into()).await.unwrap();
    assert!(
        wait_until(Duration::from_secs(30), || {
            h.meta().waiting_for_user.is_some()
        })
        .await
    );
    assert_eq!(
        h.meta()
            .waiting_for_user
            .as_ref()
            .map(|pending| pending.question.as_str()),
        Some("Which environment should I use?")
    );
    assert_eq!(
        h.status(),
        IDLE,
        "waiting is an idle thread, not a new run state"
    );
    for _ in 0..100 {
        if server.received_requests().await.unwrap().len() == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        server.received_requests().await.unwrap().len(),
        2,
        "the explicit wait_for_user call notified once, without another model step"
    );

    app.post_message(&h, "use staging".into()).await.unwrap();
    assert!(wait_until(Duration::from_secs(30), || answered(&h, 2)).await);
    assert_eq!(
        h.meta().waiting_for_user,
        None,
        "the answer clears the question"
    );

    // The explicit agent tool is independent of routine completion spam: with Finished off,
    // notify(message) still goes out, and the final answer does not add another push.
    for _ in 0..100 {
        if server.received_requests().await.unwrap().len() == 4 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        server.received_requests().await.unwrap().len(),
        4,
        "the typed answer replaced its question and then reported the finished turn"
    );
    app.notifications
        .set_events(crate::notifications::NotificationEvents {
            finished: false,
            ..Default::default()
        })
        .await
        .unwrap();
    app.post_message(&h, "notify user".into()).await.unwrap();
    assert!(wait_until(Duration::from_secs(30), || answered(&h, 3)).await);
    for _ in 0..100 {
        if server.received_requests().await.unwrap().len() == 5 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        server.received_requests().await.unwrap().len(),
        5,
        "Agent message is on; the disabled Finished event stayed silent"
    );
}

#[tokio::test]
async fn an_interrupted_turn_with_open_tool_calls_gets_placeholders_before_the_notice() {
    let dir = tempfile::tempdir().unwrap();
    let app = App::for_tests(dir.path()).await;
    let chat = app
        .store
        .create_chat_with("Incidents", "ops", crate::store::MODE_ACT, vec![])
        .await
        .unwrap();
    for (stop, notice) in [
        ("stopped", "cut"),
        ("stopped", "stopped"),
        ("error", "error"),
    ] {
        let h = app.create_thread(&chat.id, None).await.unwrap();
        let ts = ids::now_rfc3339();
        deliver::append_block(&app, &h, Block::user(1, &ts, "first"))
            .await
            .unwrap();
        // Exactly what stream_step seals if the stream ends halfway through the second call.
        {
            let mut w = h.writer.lock().await;
            w.begin(&Block::assistant(2, &ts, "mock"));
            for (id, args) in [("c1", "{}"), ("c2", "{\"path\":")] {
                w.part_begin("call", Some(&json!({ "id": id, "name": "memory_list" })));
                w.push(args);
                w.part_end("call", None);
            }
            w.end(Some(&json!({ "stop": stop })));
            w.sync().await.unwrap();
        }
        let (_, blocks) = app.store.read_transcript(&chat.id, &h.id).await.unwrap();
        h.lock().blocks = blocks;
        if stop == "error" {
            calls::finish_abandoned(&app, &h, "the model request failed")
                .await
                .unwrap();
        } else {
            if notice == "cut" {
                h.request_stop(StopReason::Interrupt);
            }
            assert!(matches!(stop_outcome(&app, &h).await, Outcome::Stopped(_)));
        }
        let blocks = h.blocks();
        assert_eq!(
            blocks.len(),
            if stop == "error" { 4 } else { 5 },
            "{notice}"
        );
        for (block, id) in blocks[2..4].iter().zip(["c1", "c2"]) {
            assert_eq!(block.kind, Kind::Tool);
            assert_eq!(block.call.as_ref().unwrap().id, id);
            assert_eq!(block.attrs["code"], "abandoned");
            assert_eq!(block.attrs["ok"], false);
        }
        if stop != "error" {
            assert_eq!(blocks[4].attrs["code"], notice);
        }
        deliver::append_block(&app, &h, Block::user(h.next_seq(), &ts, "next"))
            .await
            .unwrap();
        let path = app
            .store
            .thread_dir_path(&chat.id, &h.id)
            .join("wire.jsonl");
        let before = std::fs::read(&path).unwrap();
        let loaded = app.load_thread(&chat.id, &h.id).await.unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), before);
        let inner = loaded.lock();
        assert_eq!(inner.wire.len(), inner.blocks.len());
        assert!(
            matches!(&inner.wire[1].msg, Msg::Assistant { tool_calls, .. } if tool_calls.len() == 2)
        );
        for (entry, id) in inner.wire[2..4].iter().zip(["c1", "c2"]) {
            assert!(matches!(&entry.msg, Msg::Tool { call_id, .. } if call_id == id));
        }
    }
}

// Must 1 regression: `finish_abandoned` used to deadlock on `next_seq` under the lock.
#[tokio::test(flavor = "multi_thread")]
async fn finish_abandoned_does_not_deadlock_and_pairs_the_assistant() {
    let dir = tempfile::tempdir().unwrap();
    let app = App::for_tests(dir.path()).await;
    let chat = app
        .store
        .create_chat_with("Incidents", "ops", crate::store::MODE_ACT, vec![])
        .await
        .unwrap();
    let h = app.create_thread(&chat.id, None).await.unwrap();
    // Seal an assistant with one tool call by hand, the way `stream_step` would.
    {
        let mut inner = h.lock();
        let mut b = Block::assistant(2, ids::now_rfc3339(), "mock");
        b.parts.push(transcript::Part {
            kind: transcript::PartKind::Tool,
            text: "{}".into(),
            call: Some(transcript::Call {
                id: "c1".into(),
                name: "memory_list".into(),
            }),
            ms: None,
        });
        b.complete = true;
        b.attrs.insert("stop".into(), json!("tool_calls"));
        inner.blocks.push(b);
    }
    tokio::time::timeout(
        Duration::from_secs(5),
        calls::finish_abandoned(&app, &h, "test"),
    )
    .await
    .expect("finish_abandoned must not deadlock")
    .unwrap();
    let blocks = h.blocks();
    assert_eq!(blocks.len(), 2, "assistant + one placeholder");
    assert_eq!(blocks[1].kind, Kind::Tool);
    assert_eq!(blocks[1].call.as_ref().unwrap().id, "c1");
    assert_eq!(blocks[1].attrs["ok"], json!(false));
    // Wire log: assistant then its tool, paired.
    let inner = h.lock();
    let roles: Vec<&str> = inner
        .wire
        .iter()
        .map(|e| match &e.msg {
            Msg::Assistant { .. } => "assistant",
            Msg::Tool { .. } => "tool",
            Msg::User(_) => "user",
            Msg::System(_) => "system",
        })
        .collect();
    assert_eq!(roles, ["assistant", "tool"]);
}

#[tokio::test]
async fn interrupting_a_tool_that_ignores_cancel_does_not_hang_on_live_output() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let dir = tempfile::tempdir().unwrap();
    let mut app = App::for_tests(dir.path()).await;
    let started = Arc::new(AtomicBool::new(false));
    let tool_started = started.clone();
    Arc::get_mut(&mut app).unwrap().tools.register(
        tools::ToolSpec::new("test_never_finishes", "test", true, "hangs", json!({})).always(),
        move |ctx, _| {
            let tool_started = tool_started.clone();
            async move {
                tool_started.store(true, Ordering::SeqCst);
                // Hold the ToolCtx (and its live-output sender) across an await that never
                // resolves and never observes `cancel`, like a stuck HTTP request.
                std::future::pending::<()>().await;
                drop(ctx);
                Ok(String::new())
            }
        },
    );

    let chat = app
        .store
        .create_chat_with("c", "default", crate::store::MODE_ACT, vec![])
        .await
        .unwrap();
    let h = app.create_thread(&chat.id, None).await.unwrap();
    let ts = ids::now_rfc3339();
    {
        let mut w = h.writer.lock().await;
        w.begin(&Block::assistant(1, &ts, ""));
        w.part_begin(
            "call",
            Some(&json!({ "id": "c1", "name": "test_never_finishes" })),
        );
        w.push("{}");
        w.part_end("call", None);
        w.end(Some(&json!({ "stop": "tool_calls" })));
        w.sync().await.unwrap();
    }
    let calls: Vec<ToolCall> = {
        let (_, blocks) = app.store.read_transcript(&chat.id, &h.id).await.unwrap();
        let calls = blocks[0]
            .tool_calls()
            .into_iter()
            .map(|(c, args)| ToolCall {
                id: c.id,
                name: c.name,
                args,
            })
            .collect();
        h.lock().blocks = blocks;
        calls
    };

    let cancel = CancellationToken::new();
    let task = tokio::spawn({
        let app = app.clone();
        let h = h.clone();
        let cancel = cancel.clone();
        async move { run_tools(&app, &h, calls, &cancel).await }
    });

    assert!(
        wait_until(Duration::from_secs(5), || started.load(Ordering::SeqCst)).await,
        "the tool never started"
    );
    cancel.cancel();

    tokio::time::timeout(Duration::from_secs(10), task)
        .await
        .expect("run_tools hung waiting for live-output forwarders after cancel")
        .unwrap()
        .unwrap();
    let blocks = h.blocks();
    assert_eq!(blocks.len(), 2, "assistant + cancelled tool result");
    assert_eq!(blocks[1].kind, Kind::Tool);
    assert!(blocks[1].complete);
    assert_eq!(blocks[1].output, "cancelled");
}
