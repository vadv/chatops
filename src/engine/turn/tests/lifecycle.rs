use super::*;
#[tokio::test]
async fn turn_runs_detached_and_leaves_a_replayable_transcript() {
    let dir = tempfile::tempdir().unwrap();
    let app = App::for_tests(dir.path()).await;
    let chat = app
        .store
        .create_chat_with("Incidents", "ops", crate::store::MODE_ACT, vec![])
        .await
        .unwrap();
    let h = app.create_thread(&chat.id, None).await.unwrap();
    let mut events = h.subscribe();

    // The caller returns at once; nobody waits for the turn.
    app.post_message(&h, "  Check disk on prod-1  ".into())
        .await
        .unwrap();
    assert!(
        wait_until(Duration::from_secs(30), || answered(&h, 1)).await,
        "turn should finish"
    );

    let blocks = h.blocks();
    let kinds: Vec<&str> = blocks.iter().map(|b| b.kind.label()).collect();
    assert_eq!(
        kinds,
        vec![
            "user",
            "assistant",
            "tool",
            "assistant",
            "tool",
            "assistant"
        ]
    );
    assert_eq!(blocks[0].text, "Check disk on prod-1");
    assert_eq!(blocks[1].tool_calls()[0].0.name, "memory_list");
    assert_eq!(blocks[3].tool_calls()[0].0.name, "memory_write");
    assert!(blocks[5].text().contains("mock provider"));
    assert!(blocks.iter().all(|b| b.complete));
    assert_eq!(
        h.meta().title,
        "Check disk on prod-1",
        "title derives from the first message"
    );

    // The tool had a real side effect in the chat's memory.
    let files = app.store.list_memory(&chat.id).await.unwrap();
    assert_eq!(files.len(), 1);
    assert!(files[0].path.starts_with("notes/mock-"));

    // What is on disk parses back to the same thread.
    let (_, disk) = app.store.read_transcript(&chat.id, &h.id).await.unwrap();
    assert_eq!(disk.len(), 6);
    assert!(
        disk[1].thinking().contains("prod-1"),
        "reasoning is persisted"
    );
    assert!(
        disk[1].parts[0].ms.is_some(),
        "how long the model thought is persisted"
    );
    assert_eq!(
        disk[2].call.as_ref().unwrap().id,
        disk[1].tool_calls()[0].0.id
    );
    assert_eq!(disk[5].stop(), Some("stop"));

    // A subscriber saw the whole thing stream by.
    let mut seen: Vec<&'static str> = Vec::new();
    while let Ok(ev) = events.try_recv() {
        seen.push(ev.kind);
    }
    for kind in [
        "status",
        "phase",
        "block_start",
        "part_start",
        "delta",
        "part_end",
        "block_end",
    ] {
        assert!(seen.contains(&kind), "missing `{kind}` event");
    }
    assert!(seen.iter().filter(|k| **k == "delta").count() > 20);
}

#[tokio::test]
async fn message_posted_during_a_turn_is_delivered_at_the_next_step_boundary() {
    let dir = tempfile::tempdir().unwrap();
    let app = App::for_tests(dir.path()).await;
    let chat = app
        .store
        .create_chat_with("c", "default", crate::store::MODE_ACT, vec![])
        .await
        .unwrap();
    let h = app.create_thread(&chat.id, None).await.unwrap();

    app.post_message(&h, "first question".into()).await.unwrap();
    assert!(
        wait_until(Duration::from_secs(30), || h
            .blocks()
            .iter()
            .any(|b| b.kind == Kind::Assistant && !b.complete))
        .await
    );
    let second = app
        .post_message(&h, "second question".into())
        .await
        .unwrap();
    assert!(second.queued, "a turn is running, so the message waits");
    assert_eq!(h.queue().len(), 1);
    assert!(
        !h.blocks().iter().any(|b| b.text() == "second question"),
        "not in the transcript yet"
    );

    assert!(wait_until(Duration::from_secs(60), || answered(&h, 1)).await);
    let blocks = h.blocks();
    let users: Vec<usize> = blocks
        .iter()
        .enumerate()
        .filter(|(_, b)| b.kind == Kind::User)
        .map(|(i, _)| i)
        .collect();
    assert_eq!(users.len(), 2);
    // It entered mid-turn: after the first tool result, never between a call and its result.
    let first_tool = blocks.iter().position(|b| b.kind == Kind::Tool).unwrap();
    assert!(
        users[1] > first_tool,
        "the queued message is delivered at a step boundary"
    );
    for (i, b) in blocks.iter().enumerate() {
        if b.kind == Kind::Assistant && !b.tool_calls().is_empty() {
            assert_eq!(
                blocks[i + 1].kind,
                Kind::Tool,
                "block {} is followed by {:?}",
                b.seq,
                blocks[i + 1].kind
            );
        }
    }
    assert!(
        is_final(blocks.last().unwrap()),
        "the thread ends with a final answer"
    );
    assert!(h.queue().is_empty());
}

/// Queued messages enter in arrival order whatever their delivery class. Fails the moment a
/// rule about *which* message goes first comes back.
#[tokio::test]
async fn queued_messages_enter_the_transcript_in_the_order_they_were_sent() {
    let dir = tempfile::tempdir().unwrap();
    let app = App::for_tests(dir.path()).await;
    let chat = app
        .store
        .create_chat_with("c", "default", crate::store::MODE_ACT, vec![])
        .await
        .unwrap();
    let h = app.create_thread(&chat.id, None).await.unwrap();

    app.post_message(&h, "first question".into()).await.unwrap();
    assert!(
        wait_until(Duration::from_secs(30), || h
            .blocks()
            .iter()
            .any(|b| b.kind == Kind::Assistant && !b.complete))
        .await
    );
    for text in ["alpha", "bravo", "charlie"] {
        app.post_message(&h, text.into()).await.unwrap();
    }
    assert_eq!(h.queue().len(), 3, "all three wait behind the running turn");

    assert!(
        wait_until(Duration::from_secs(90), || {
            let blocks = h.blocks();
            ["alpha", "bravo", "charlie"].iter().all(|t| {
                blocks
                    .iter()
                    .any(|b| b.kind == Kind::User && b.text() == *t)
            })
        })
        .await,
        "every queued message eventually enters"
    );
    let blocks = h.blocks();
    let at = |t: &str| {
        blocks
            .iter()
            .position(|b| b.kind == Kind::User && b.text() == t)
            .unwrap_or(usize::MAX)
    };
    let (a, b, c) = (at("alpha"), at("bravo"), at("charlie"));
    assert!(
        a < b && b < c,
        "the transcript keeps the order they were typed in, got {a} {b} {c}"
    );
    assert!(h.queue().is_empty());
}

#[tokio::test]
async fn plan_mode_leaves_the_model_read_only() {
    let dir = tempfile::tempdir().unwrap();
    let app = App::for_tests(dir.path()).await;
    let chat = app.store.create_chat("c", "default").await.unwrap();
    assert_eq!(chat.mode, crate::store::MODE_PLAN);
    let h = app.create_thread(&chat.id, None).await.unwrap();

    app.post_message(&h, "plan something".into()).await.unwrap();
    assert!(wait_until(Duration::from_secs(30), || answered(&h, 1)).await);

    // Only read-only tools were offered, so the mock never got to its write step.
    let blocks = h.blocks();
    let called: Vec<String> = blocks
        .iter()
        .filter(|b| b.kind == Kind::Assistant)
        .flat_map(|b| b.tool_calls())
        .map(|(call, _)| call.name)
        .collect();
    assert_eq!(called, vec!["memory_list".to_string()]);
    assert!(
        app.store.list_memory(&chat.id).await.unwrap().is_empty(),
        "plan mode wrote nothing"
    );

    // Switching the chat is all it takes: the next turn may write.
    let mut meta = chat.clone();
    meta.mode = crate::store::MODE_ACT.into();
    app.store.write_chat(&meta, "").await.unwrap();
    let h = app.thread(&h.id).await.unwrap();
    app.post_message(&h, "now do it".into()).await.unwrap();
    assert!(wait_until(Duration::from_secs(30), || answered(&h, 2)).await);
    assert_eq!(app.store.list_memory(&chat.id).await.unwrap().len(), 1);
}
