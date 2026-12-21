use super::*;
/// With a secret in the chat, text is held back on its way to the page and the file
/// and let through at the end of a part. Memory must end up with the text once,
/// whole, or the model sees its own tool calls mangled on the next step.
#[tokio::test]
async fn masking_keeps_the_stream_whole_in_memory() {
    let dir = tempfile::tempdir().unwrap();
    let app = App::for_tests_with_key(dir.path(), Some(dir.path().join("secrets.key"))).await;
    let chat = app
        .store
        .create_chat_with("s", "default", crate::store::MODE_ACT, vec![])
        .await
        .unwrap();
    app.secrets(&chat.id)
        .await
        .unwrap()
        .write("api_token", b"u1nLagHKTwb44fCTLepvjq3pf8X0", None, false)
        .await
        .unwrap();
    app.secrets_changed(&chat.id).await;
    let h = app.create_thread(&chat.id, None).await.unwrap();
    app.post_message(&h, "check the token please".to_string())
        .await
        .unwrap();
    assert!(wait_until(Duration::from_secs(30), || answered(&h, 1)).await);

    let blocks = h.blocks();
    let steps: Vec<&Block> = blocks
        .iter()
        .filter(|b| b.kind == Kind::Assistant)
        .collect();
    assert_eq!(steps.len(), 3, "the mock's three steps");
    for (b, expected) in steps.iter().zip([
        "Let me look at the chat memory first.",
        "Saving a short note to memory.",
        llm::FINAL_ANSWER,
    ]) {
        let text: String = b
            .parts
            .iter()
            .filter(|p| p.kind == PartKind::Text)
            .map(|p| p.text.as_str())
            .collect();
        assert_eq!(text.trim(), expected.trim(), "each text once and whole");
    }
    // Tool calls, too, are streamed as parts: the first asks for the memory list
    // with `{}`, the second writes a note with a path.
    let args: Vec<String> = steps
        .iter()
        .map(|b| {
            b.parts
                .iter()
                .find(|p| p.kind == PartKind::Tool)
                .map(|p| p.text.clone())
                .unwrap_or_default()
        })
        .collect();
    assert_eq!(args.len(), 3);
    assert_eq!(args[0].trim(), "{}", "once and whole: {:?}", args[0]);
    let note = transcript::parse_args(&args[1]);
    assert!(
        note.get("path")
            .and_then(Value::as_str)
            .is_some_and(|p| p.starts_with("notes/mock-")),
        "once and whole: {:?}",
        args[1]
    );
    // And what the file keeps is the same text.
    let (_, disk) = app.store.read_transcript(&chat.id, &h.id).await.unwrap();
    let final_disk = disk
        .iter()
        .rfind(|b| b.kind == Kind::Assistant)
        .map(|b| b.text())
        .unwrap_or_default();
    assert_eq!(final_disk.trim(), llm::FINAL_ANSWER.trim());
}

#[tokio::test]
async fn the_wire_log_pairs_each_assistant_with_its_tools_and_is_append_only() {
    let dir = tempfile::tempdir().unwrap();
    let app = App::for_tests(dir.path()).await;
    let chat = app
        .store
        .create_chat_with("Incidents", "ops", crate::store::MODE_ACT, vec![])
        .await
        .unwrap();
    let h = app.create_thread(&chat.id, None).await.unwrap();
    app.post_message(&h, "Check disk on prod-1".into())
        .await
        .unwrap();
    assert!(wait_until(Duration::from_secs(30), || answered(&h, 1)).await);

    let wire_path = app
        .store
        .thread_dir_path(&chat.id, &h.id)
        .join("wire.jsonl");
    let (lines, partial) = crate::wire::read(&wire_path).await.unwrap().unwrap();
    assert!(!partial);
    let entries: Vec<crate::wire::WireEntry> = lines
        .iter()
        .filter_map(|l| {
            let msg = match l.msg["role"].as_str()? {
                "user" => Msg::User(l.msg["content"].as_str()?.into()),
                "assistant" => Msg::Assistant {
                    content: l.msg["content"].as_str().unwrap_or("").into(),
                    reasoning: None,
                    tool_calls: vec![],
                },
                "tool" => Msg::Tool {
                    call_id: l.msg["tool_call_id"].as_str()?.into(),
                    content: l.msg["content"].as_str()?.into(),
                },
                _ => return None,
            };
            Some(crate::wire::WireEntry {
                w: l.w,
                seq: l.seq,
                msg,
            })
        })
        .collect();
    // Strictly increasing w, in block order.
    for pair in entries.windows(2) {
        assert!(
            pair[0].w < pair[1].w,
            "w must increase: {:?}",
            (pair[0].w, pair[1].w)
        );
        assert!(pair[0].seq < pair[1].seq, "entries must be in block order");
    }
    // Every assistant with tool calls is followed by one tool entry per call before
    // the next user entry.
    let blocks = h.blocks();
    for (i, b) in blocks.iter().enumerate() {
        if b.kind != Kind::Assistant {
            continue;
        }
        let n = b.tool_calls().len();
        if n == 0 {
            continue;
        }
        let following: Vec<&Block> = blocks[i + 1..]
            .iter()
            .take_while(|x| x.kind == Kind::Tool)
            .collect();
        assert_eq!(
            following.len(),
            n,
            "assistant #{} has {} calls but {} results follow",
            b.seq,
            n,
            following.len()
        );
    }
    // In memory equals on disk.
    let inner = h.lock();
    assert_eq!(inner.wire.len(), entries.len());
    for (a, b) in inner.wire.iter().zip(entries.iter()) {
        assert_eq!((a.w, a.seq), (b.w, b.seq));
    }
}
