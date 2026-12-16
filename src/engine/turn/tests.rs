use super::*;
use crate::engine::testkit::*;

/// The system prompt is the head of every request's cached prefix: one changing second in it
/// makes the server re-read the whole prompt on every step.
#[tokio::test]
async fn the_system_prompt_carries_no_clock() {
    let dir = tempfile::tempdir().unwrap();
    let app = App::for_tests(dir.path()).await;
    let chat = app
        .store
        .create_chat_with("Incidents", "default", crate::store::MODE_PLAN, vec![])
        .await
        .unwrap();
    let h = app.create_thread(&chat.id, None).await.unwrap();

    let (stable, _digest, volatile) = system_prompt(&app, &chat, &h.meta()).await;
    let prompt = format!("{stable}\n{volatile}");
    assert!(
        !prompt.contains("Now:"),
        "the clock is back in the cached prefix"
    );
    // The clock used to be an RFC 3339 stamp, so its date is what has to be absent. A bare
    // digit-T-digit search cannot prove that: the chat and thread ids are ULIDs, base32
    // ids that regularly contain a `T` between two digits and would fail this at random.
    let now = time::OffsetDateTime::now_utc();
    let today = format!(
        "{:04}-{:02}-{:02}",
        now.year(),
        now.month() as u32,
        now.day()
    );
    assert!(
        !prompt.contains(&today),
        "today's date ({today}) sits in the cached prefix"
    );
    assert!(
        volatile.contains(&h.id),
        "the thread still says which thread it is"
    );
    // What changes between calls must not sit in the cached head.
    assert!(!stable.contains(&h.id), "thread id is in the stable head");
    assert!(
        !stable.contains("## Chat memory index"),
        "memory index is in the stable head"
    );
    assert!(volatile.contains("## Chat memory index"));
}

#[tokio::test]
async fn the_chat_note_follows_the_library_prompt_into_the_system_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let app = App::for_tests(dir.path()).await;
    let chat = app
        .store
        .create_chat_with("Incidents", "default", crate::store::MODE_PLAN, vec![])
        .await
        .unwrap();
    let h = app.create_thread(&chat.id, None).await.unwrap();

    // Nothing written about the chat: there is no section for it.
    let (plain, _, _) = system_prompt(&app, &chat, &h.meta()).await;
    assert!(
        plain.contains("You are a helpful, precise assistant"),
        "{plain}"
    );
    assert!(!plain.contains("## About this chat"), "{plain}");

    // The library entry stays the base, in full. The operator's note is volatile — it can be
    // edited at any time — so it travels at the tail, never in the cached head.
    let note = "Night shift only: say so when a check has to wait for the morning.";
    app.store.write_chat(&chat, note).await.unwrap();
    let (stable, _digest, volatile) = system_prompt(&app, &chat, &h.meta()).await;
    assert!(stable.contains("You are a helpful, precise assistant"));
    assert!(
        !stable.contains(note),
        "the chat note is in the cached head"
    );
    let section = volatile.find("## About this chat").unwrap();
    let said = volatile.find(note).unwrap();
    let index = volatile.find("## Chat memory index").unwrap();
    assert!(section < said && said < index, "{volatile}");
}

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

#[tokio::test]
async fn restart_seals_a_cut_block_and_resumes_undelivered_work() {
    let dir = tempfile::tempdir().unwrap();
    let chat_id;
    let thread_id;
    let nonce;
    {
        let app = App::for_tests(dir.path()).await;
        let chat = app
            .store
            .create_chat_with("c", "default", crate::store::MODE_ACT, vec![])
            .await
            .unwrap();
        let h = app
            .create_thread(&chat.id, Some("kept title".into()))
            .await
            .unwrap();
        chat_id = chat.id.clone();
        thread_id = h.id.clone();
        // Simulate a crash mid-turn: state says running, the file ends mid-block.
        let path = app.store.thread_file(&chat.id, &h.id);
        let header = std::fs::read_to_string(&path).unwrap();
        nonce = doc_nonce(&header);
        let partial = Block::user(1, "2026-11-30T10:00:00.000Z", "asked before the crash");
        let reply = Block::assistant(2, "2026-11-30T10:00:01.000Z", "mock:chat");
        let mut text = format!(
            "{header}{}{}{}",
            transcript::m_open(&nonce, &partial),
            transcript::m_end(&nonce, None),
            transcript::m_open(&nonce, &reply)
        );
        text.push_str(&transcript::m_part(&nonce, "thinking", None));
        text.push_str("half a thou");
        std::fs::write(&path, text).unwrap();

        let mut meta = h.meta();
        meta.status = RUNNING.into();
        // Three undelivered messages, the worst case for a crash: they must come
        // back as one question to the model, not three.
        let queue = vec![
            Queued {
                when: crate::store::Delivery::Queue,
                id: "q1".into(),
                ts: "2026-11-30T10:00:02.000Z".into(),
                text: "one before the crash".into(),
                job: None,
                attachments: Vec::new(),
            },
            Queued {
                when: crate::store::Delivery::Queue,
                id: "q2".into(),
                ts: "2026-11-30T10:00:03.000Z".into(),
                text: "two before the crash".into(),
                job: None,
                attachments: Vec::new(),
            },
            Queued {
                when: crate::store::Delivery::Queue,
                id: "q3".into(),
                ts: "2026-11-30T10:00:04.000Z".into(),
                text: "three before the crash".into(),
                job: None,
                attachments: Vec::new(),
            },
        ];
        app.store.write_thread_state(&meta, &queue).await.unwrap();
    }

    // A fresh process over the same data directory.
    let app = App::for_tests(dir.path()).await;
    let h = app.thread(&thread_id).await.unwrap();
    let blocks = h.blocks();
    assert_eq!(blocks[1].stop(), Some("interrupted"));
    assert_eq!(blocks[1].thinking(), "half a thou");
    assert!(blocks[1].complete, "the cut block is sealed");
    assert_eq!(
        (blocks[2].kind, blocks[2].attrs["code"].as_str()),
        (Kind::System, Some("interrupted"))
    );
    assert_eq!(h.meta().title, "kept title");

    // All three resume, in the order they were sent, and the model is asked once.
    assert!(
        wait_until(Duration::from_secs(30), || {
            let blocks = h.blocks();
            [
                    "one before the crash",
                    "two before the crash",
                    "three before the crash",
                ]
                .iter()
                .all(|t| blocks.iter().any(|b| b.text() == *t))
                    // And wait for the reply: without this the count below is read
                    // before the model has answered anything.
                    && blocks.iter().any(is_final)
        })
        .await,
        "every undelivered message enters the transcript"
    );
    let blocks = h.blocks();
    let at = |t: &str| {
        blocks
            .iter()
            .position(|b| b.text() == t)
            .unwrap_or(usize::MAX)
    };
    assert!(
        at("one before the crash") < at("two before the crash")
            && at("two before the crash") < at("three before the crash"),
        "they keep the order they were sent in"
    );
    assert_eq!(
        blocks.iter().filter(|b| is_final(b)).count(),
        1,
        "three waiting messages are one turn, not three model calls"
    );
    let (_, disk) = app
        .store
        .read_transcript(&chat_id, &thread_id)
        .await
        .unwrap();
    assert_eq!(disk.len(), h.blocks().len());
    assert!(disk.iter().all(|b| b.complete));
}

/// A crash between "the message reached the transcript" and "the queue was rewritten" must not
/// ask the model twice: each block carries the queued id it came from.
#[tokio::test]
async fn a_message_already_in_the_transcript_is_not_delivered_twice() {
    let dir = tempfile::tempdir().unwrap();
    let thread_id = {
        let app = App::for_tests(dir.path()).await;
        let chat = app
            .store
            .create_chat_with("Ops", "default", crate::store::MODE_PLAN, vec![])
            .await
            .unwrap();
        let h = app.create_thread(&chat.id, None).await.unwrap();
        let path = app.store.thread_file(&chat.id, &h.id);
        let header = std::fs::read_to_string(&path).unwrap();
        let nonce = doc_nonce(&header);

        // q1 is already in the transcript; q2 was never written.
        let mut delivered = Block::user(1, "2026-11-30T10:00:00.000Z", "already asked");
        delivered.attrs.insert("queued_id".into(), json!("q1"));
        let text = format!(
            "{header}{}{}{}",
            transcript::m_open(&nonce, &delivered),
            "already asked\n",
            transcript::m_end(&nonce, None)
        );
        std::fs::write(&path, text).unwrap();

        let mut meta = h.meta();
        meta.status = RUNNING.into();
        let queued = |id: &str, text: &str| Queued {
            when: crate::store::Delivery::Queue,
            id: id.into(),
            ts: "2026-11-30T10:00:01.000Z".into(),
            text: text.into(),
            job: None,
            attachments: Vec::new(),
        };
        app.store
            .write_thread_state(
                &meta,
                &[queued("q1", "already asked"), queued("q2", "never written")],
            )
            .await
            .unwrap();
        h.id.clone()
    };

    // A fresh process over the same data directory.
    let app = App::for_tests(dir.path()).await;
    let h = app.thread(&thread_id).await.unwrap();
    assert!(
        wait_until(Duration::from_secs(30), || {
            h.blocks().iter().any(|b| b.text() == "never written")
        })
        .await,
        "the message that never reached the transcript still runs"
    );
    let blocks = h.blocks();
    assert_eq!(
        blocks
            .iter()
            .filter(|b| b.text() == "already asked")
            .count(),
        1,
        "q1 was already in the transcript and must not be asked a second time"
    );
}

/// A message is accepted and persisted while the thread is still idle — a turn marks it
/// running only later. Recovery that looks only at the status walks straight past such a
/// thread, so the accepted prompt waits there until something else starts the thread.
#[tokio::test]
async fn an_idle_thread_holding_queued_work_is_recovered() {
    let dir = tempfile::tempdir().unwrap();
    let thread_id = {
        let app = App::for_tests(dir.path()).await;
        let chat = app
            .store
            .create_chat_with("Ops", "default", crate::store::MODE_PLAN, vec![])
            .await
            .unwrap();
        let h = app.create_thread(&chat.id, None).await.unwrap();
        let mut meta = h.meta();
        meta.status = IDLE.into();
        app.store
            .write_thread_state(
                &meta,
                &[Queued {
                    when: crate::store::Delivery::Queue,
                    id: "q1".into(),
                    ts: "2026-11-30T10:00:01.000Z".into(),
                    text: "asked, then the process died".into(),
                    job: None,
                    attachments: Vec::new(),
                }],
            )
            .await
            .unwrap();
        h.id.clone()
    };

    // A fresh process over the same data directory.
    let app = App::for_tests(dir.path()).await;
    let h = app.thread(&thread_id).await.unwrap();
    assert!(
        wait_until(Duration::from_secs(30), || {
            h.blocks()
                .iter()
                .any(|b| b.text() == "asked, then the process died")
        })
        .await,
        "accepted work in an idle thread must still be carried out"
    );
}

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
async fn long_threads_fold_old_turns_into_a_digest() {
    let dir = tempfile::tempdir().unwrap();
    let app = App::for_tests(dir.path()).await;
    let mut providers = app.providers().await;
    let mock = providers
        .providers
        .iter_mut()
        .find(|p| p.mock)
        .expect("a test starts with the mock provider");
    mock.context_window = 1_536; // prompt budget ~960 tokens: a couple of turns at most
    mock.max_output_tokens = 64;
    app.save_providers(providers).await.unwrap();
    let chat = app
        .store
        .create_chat_with("c", "default", crate::store::MODE_ACT, vec![])
        .await
        .unwrap();
    let h = app.create_thread(&chat.id, None).await.unwrap();

    for i in 1..=4 {
        app.post_message(&h, format!("question number {i}"))
            .await
            .unwrap();
        assert!(
            wait_until(Duration::from_secs(60), || answered(&h, i)).await,
            "turn {i} should finish"
        );
    }

    let meta = h.meta();
    assert!(meta.digest_upto > 0, "something was folded; got {meta:?}");
    // The digest pointer on the wire is the `w` of the last folded entry; without it
    // `build` would send the digest and every entry again.
    {
        let inner = h.lock();
        let last_folded_w = inner
            .wire
            .iter()
            .filter(|e| e.seq <= meta.digest_upto)
            .map(|e| e.w)
            .max()
            .unwrap_or(0);
        assert!(meta.digest_w > 0, "digest_w must move with digest_upto");
        assert_eq!(meta.digest_w, last_folded_w);
    }
    let digest = app
        .store
        .read_digest(&chat.id, &h.id)
        .await
        .unwrap_or_default();
    assert!(!digest.trim().is_empty());
    assert!(
        h.blocks()
            .iter()
            .any(|b| b.kind == Kind::System && b.attrs["code"] == "compaction")
    );
    // The archive itself is untouched: every turn is still fully there.
    assert_eq!(
        h.blocks().iter().filter(|b| b.kind == Kind::User).count(),
        4
    );
    assert_eq!(
        h.blocks().iter().filter(|b| b.kind == Kind::Tool).count(),
        8
    );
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
async fn a_question_answer_is_single_use_and_resumes_without_escalating_plan_mode() {
    let dir = tempfile::tempdir().unwrap();
    let app = App::for_tests(dir.path()).await;
    let chat = app.store.create_chat("c", "default").await.unwrap();
    let h = app
        .create_thread(&chat.id, Some("VPN".into()))
        .await
        .unwrap();
    let pending = crate::store::PendingQuestion {
        id: "question-1".into(),
        question: "Start the VPN client?".into(),
        choices: vec![
            crate::store::QuestionChoice {
                id: "approve".into(),
                title: "Approve".into(),
            },
            crate::store::QuestionChoice {
                id: "deny".into(),
                title: "Deny".into(),
            },
        ],
        expires: ids::system_time_rfc3339(std::time::SystemTime::now() + Duration::from_secs(3600)),
        action_token: "one-question-secret".into(),
    };
    h.set_pending_for_tests(Some(pending.clone()));
    assert!(
        h.meta_api()["waiting_for_user"]["action_token"].is_null(),
        "the push credential is not browser-readable thread metadata"
    );

    let error = app
        .clone()
        .answer_question(h.clone(), "question-1", "approve", Some("wrong"))
        .await
        .unwrap_err();
    assert_eq!(error.status, axum::http::StatusCode::UNAUTHORIZED);
    assert!(h.queue().is_empty());

    // Two devices can race the same button. The gate admits one answer and the other sees the
    // resolved question; no duplicate user message and no duplicate turn can result.
    let first_app = app.clone();
    let second_app = app.clone();
    let (first, second) = futures::join!(
        first_app.answer_question(
            h.clone(),
            "question-1",
            "approve",
            Some("one-question-secret")
        ),
        second_app.answer_question(
            h.clone(),
            "question-1",
            "approve",
            Some("one-question-secret")
        )
    );
    assert_eq!(
        [first, second]
            .iter()
            .filter(|result| result.is_ok())
            .count(),
        1
    );
    assert!(wait_until(Duration::from_secs(30), || answered(&h, 1)).await);
    assert_eq!(h.meta().waiting_for_user, None);
    assert!(
        h.blocks().iter().any(|b| {
            b.kind == Kind::User && b.text == "Answer to “Start the VPN client?”: Approve"
        }),
        "the model gets an explicit answer in the transcript"
    );
    let stored = app.store.read_chat_meta(&chat.id).await.unwrap();
    assert_eq!(
        stored.mode,
        crate::store::MODE_PLAN,
        "approval did not escalate tools"
    );

    h.set_pending_for_tests(Some(crate::store::PendingQuestion {
        id: "expired-question".into(),
        expires: "2000-01-01T00:00:00.000Z".into(),
        ..pending
    }));
    let error = app
        .answer_question(
            h.clone(),
            "expired-question",
            "approve",
            Some("one-question-secret"),
        )
        .await
        .unwrap_err();
    assert_eq!(error.status, axum::http::StatusCode::GONE);
    assert_eq!(h.meta().waiting_for_user, None);
    assert!(
        answered(&h, 1),
        "an expired answer did not start another turn"
    );
}

#[tokio::test]
async fn a_pending_question_survives_restart_without_leaking_through_bootstrap() {
    let dir = tempfile::tempdir().unwrap();
    let thread_id;
    {
        let app = App::for_tests(dir.path()).await;
        let chat = app.store.create_chat("c", "default").await.unwrap();
        let h = app
            .create_thread(&chat.id, Some("VPN".into()))
            .await
            .unwrap();
        thread_id = h.id.clone();
        h.set_pending_for_tests(Some(crate::store::PendingQuestion {
            id: "restart-question".into(),
            question: "Start VPN?".into(),
            choices: vec![crate::store::QuestionChoice {
                id: "approve".into(),
                title: "Approve".into(),
            }],
            expires: ids::system_time_rfc3339(
                std::time::SystemTime::now() + Duration::from_secs(3600),
            ),
            action_token: "restart-secret".into(),
        }));
        h.persist(&app.store).await;
    }

    let app = App::for_tests(dir.path()).await;
    assert!(
        app.peek(&thread_id).is_none(),
        "an idle waiting question is not resumed as a running turn"
    );
    let threads = app.all_thread_apis().await;
    assert_eq!(threads.len(), 1);
    assert_eq!(threads[0]["waiting_for_user"]["id"], "restart-question");
    assert!(
        threads[0]["waiting_for_user"]["action_token"].is_null(),
        "the non-resident bootstrap path strips the token too"
    );

    let h = app.thread(&thread_id).await.unwrap();
    app.answer_question(
        h.clone(),
        "restart-question",
        "approve",
        Some("restart-secret"),
    )
    .await
    .unwrap();
    assert!(wait_until(Duration::from_secs(30), || answered(&h, 1)).await);
}

#[tokio::test]
async fn a_question_expires_without_a_click_and_the_timer_survives_restart() {
    fn pending(id: &str) -> crate::store::PendingQuestion {
        crate::store::PendingQuestion {
            id: id.into(),
            question: "Start VPN?".into(),
            choices: vec![crate::store::QuestionChoice {
                id: "approve".into(),
                title: "Approve".into(),
            }],
            expires: ids::system_time_rfc3339(
                std::time::SystemTime::now() + Duration::from_millis(100),
            ),
            action_token: "secret".into(),
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let thread_id;
    {
        let app = App::for_tests(dir.path()).await;
        let chat = app.store.create_chat("c", "default").await.unwrap();
        let h = app
            .create_thread(&chat.id, Some("VPN".into()))
            .await
            .unwrap();
        thread_id = h.id.clone();
        let question = pending("short-lived");
        app.schedule_question_expiry(h.id.clone(), question.id.clone(), question.expires.clone());
        h.set_pending_for_tests(Some(question));
        h.persist(&app.store).await;
        assert!(
            wait_until(Duration::from_secs(5), || {
                h.meta().waiting_for_user.is_none()
            })
            .await
        );
        assert!(
            h.queue().is_empty(),
            "expiry is not an answer and starts no turn"
        );
    }

    let app = App::for_tests(dir.path()).await;
    let h = app.thread(&thread_id).await.unwrap();
    h.set_pending_for_tests(Some(pending("expired-while-down")));
    h.persist(&app.store).await;
    drop(h);
    drop(app);

    // Startup sees the saved deadline and schedules it even though the thread was non-resident.
    let app = App::for_tests(dir.path()).await;
    let h = app.thread(&thread_id).await.unwrap();
    assert!(
        wait_until(Duration::from_secs(5), || {
            h.meta().waiting_for_user.is_none()
        })
        .await
    );
}

#[tokio::test]
async fn writing_memory_does_not_touch_the_cached_head() {
    let dir = tempfile::tempdir().unwrap();
    let app = App::for_tests(dir.path()).await;
    let chat = app
        .store
        .create_chat_with("Incidents", "default", crate::store::MODE_PLAN, vec![])
        .await
        .unwrap();
    let h = app.create_thread(&chat.id, None).await.unwrap();

    let (before, _, _) = system_prompt(&app, &chat, &h.meta()).await;
    app.store
        .write_memory(&chat.id, "hosts.md", "# Hosts\n\n- prod-1: 10.0.0.11\n")
        .await
        .unwrap();
    let (after, _, volatile) = system_prompt(&app, &chat, &h.meta()).await;
    assert_eq!(before, after, "a memory write changed the cached head");
    assert!(volatile.contains("memory/hosts.md"), "{volatile}");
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

// Must 6 regression: a poisoned handle is evicted at the end of its turn.
#[tokio::test(flavor = "multi_thread")]
async fn a_poisoned_handle_is_evicted_at_the_end_of_its_turn() {
    let dir = tempfile::tempdir().unwrap();
    let app = App::for_tests(dir.path()).await;
    let chat = app
        .store
        .create_chat_with("Incidents", "ops", crate::store::MODE_ACT, vec![])
        .await
        .unwrap();
    let h = app.create_thread(&chat.id, None).await.unwrap();
    {
        let mut inner = h.lock();
        inner.poisoned = true;
    }
    // run_turn's tail evicts; drive it through the public path.
    let _ = app.post_message(&h, "x".into()).await;
    assert!(
        wait_until(Duration::from_secs(10), || app.peek(&h.id).is_none()).await,
        "the poisoned handle leaves the cache"
    );
    // The next access loads a fresh, unpoisoned handle.
    let h2 = app.thread(&h.id).await.unwrap();
    assert!(!h2.lock().poisoned);
}

/// Both doors into a fold — the operator's button and the model's `compact_context` — land on
/// `compact_now`. It has to do the one thing that matters: the next prompt gets smaller, with
/// the transcript on disk left as it was.
#[tokio::test]
async fn a_requested_fold_frees_the_window() {
    let dir = tempfile::tempdir().unwrap();
    let app = App::for_tests(dir.path()).await;
    let chat = app
        .store
        .create_chat_with("Ops", "default", crate::store::MODE_ACT, vec![])
        .await
        .unwrap();
    let h = app.create_thread(&chat.id, None).await.unwrap();
    for i in 0..5 {
        app.post_message(&h, format!("Check disk on prod-{i} and say what you saw"))
            .await
            .unwrap();
        assert!(wait_until(Duration::from_secs(30), || answered(&h, i + 1)).await);
    }
    let before = context_report(&app, &h.id).await.unwrap();
    let blocks_before = h.blocks().len();
    assert_eq!(before["digest_upto"], json!(0), "nothing is folded yet");

    let folded = compact_now(&app, &h).await.unwrap();
    assert!(
        folded["folded_upto"].as_u64().unwrap() > 0 && folded["digest_w"].as_u64().unwrap() > 0,
        "the fold reported nothing: {folded}"
    );

    let after = context_report(&app, &h.id).await.unwrap();
    assert!(
        after["estimated"].as_u64().unwrap() < before["estimated"].as_u64().unwrap(),
        "the next prompt must be smaller: {before} → {after}"
    );
    assert!(after["parts"]["digest"].as_u64().unwrap() > 0, "{after}");
    assert_eq!(
        h.blocks().len(),
        blocks_before + 1,
        "a fold says what it folded and touches nothing else"
    );
}

/// A fold asked for *inside* a turn happens at the step boundary, never between an assistant
/// and its own tool results: it moves the digest pointer and writes a notice, and that pairing
/// is the one thing the wire log may not break.
#[tokio::test]
async fn the_compact_context_tool_folds_at_the_step_boundary() {
    let dir = tempfile::tempdir().unwrap();
    let app = App::for_tests(dir.path()).await;
    let chat = app
        .store
        .create_chat_with("Ops", "default", crate::store::MODE_ACT, vec![])
        .await
        .unwrap();
    let h = app.create_thread(&chat.id, None).await.unwrap();
    // A fold keeps the newest three turns verbatim, so it needs a few more than that behind it.
    for i in 0..4 {
        app.post_message(&h, format!("Check disk on prod-{i} and say what you saw"))
            .await
            .unwrap();
        assert!(wait_until(Duration::from_secs(30), || answered(&h, i + 1)).await);
    }
    app.post_message(&h, "compact the context, please".into())
        .await
        .unwrap();
    assert!(wait_until(Duration::from_secs(30), || answered(&h, 5)).await);

    let blocks = h.blocks();
    assert!(
        blocks.iter().any(|b| {
            b.kind == Kind::System
                && b.attrs.get("code").and_then(|v| v.as_str()) == Some("compaction")
        }),
        "the asked-for fold never happened: {:?}",
        blocks
            .iter()
            .map(|b| (&b.kind, b.text.as_str()))
            .collect::<Vec<_>>()
    );
    assert!(h.meta().digest_upto > 0, "the digest pointer did not move");

    for (i, b) in blocks.iter().enumerate() {
        let calls = b.tool_calls().len();
        if b.kind != Kind::Assistant || calls == 0 {
            continue;
        }
        let results = blocks[i + 1..]
            .iter()
            .take_while(|x| x.kind == Kind::Tool)
            .count();
        assert_eq!(
            results, calls,
            "assistant #{} lost a tool result to the fold",
            b.seq
        );
    }
}

/// A sealed assistant whose calls were never answered is repaired on load whatever its recorded
/// `stop_reason` says: a provider that finished with `stop` or `length` after emitting calls
/// leaves exactly the same unpaired transcript.
#[tokio::test]
async fn a_tail_assistant_with_open_calls_is_repaired_on_load_whatever_its_stop_reason() {
    for reason in ["tool_calls", "stop", "length"] {
        let dir = tempfile::tempdir().unwrap();
        let thread_id = {
            let app = App::for_tests(dir.path()).await;
            let chat = app
                .store
                .create_chat_with("Ops", "default", crate::store::MODE_ACT, vec![])
                .await
                .unwrap();
            let h = app.create_thread(&chat.id, None).await.unwrap();
            let masker = app.masker(&chat.id).await;
            let manifest = crate::artifacts::Manifest::fresh();
            let ctx = crate::wire::WireCtx {
                thread_id: &chat.id,
                artifacts: &manifest,
            };

            let ask = Block::user(1, ids::now_rfc3339(), "deploy it");
            deliver::commit(
                &h,
                std::slice::from_ref(&ask),
                &[(1, Some(crate::wire::user(&ask, &masker)))],
            )
            .await
            .unwrap();

            let mut reply = Block::assistant(2, ids::now_rfc3339(), "mock");
            reply.complete = true;
            reply.parts.push(transcript::Part {
                kind: transcript::PartKind::Tool,
                text: "{}".into(),
                call: Some(transcript::Call {
                    id: "c1".into(),
                    name: "memory_list".into(),
                }),
                ms: None,
            });
            reply.attrs.insert("stop".into(), json!(reason));
            // The block goes out the way `stream_step` writes one: a call is a part, and the
            // stop reason rides on the end marker.
            {
                let mut w = h.writer.lock().await;
                w.begin(&reply);
                w.part_begin("call", Some(&json!({ "id": "c1", "name": "memory_list" })));
                w.push("{}");
                w.part_end("call", None);
                w.end(Some(&json!({ "stop": reason })));
                w.sync().await.unwrap();
            }
            let entry = crate::wire::assistant(&reply, &masker, &ctx);
            deliver::commit(&h, &[], &[(2, entry)]).await.unwrap();
            h.persist(&app.store).await;
            h.id.clone()
        };

        let app = App::for_tests(dir.path()).await;
        let h = app.thread(&thread_id).await.unwrap();
        let blocks = h.blocks();
        assert!(
            blocks
                .iter()
                .any(|b| { b.kind == Kind::Tool && b.call.as_ref().is_some_and(|c| c.id == "c1") }),
            "{reason}: the open call got no placeholder: {:?}",
            blocks
                .iter()
                .map(|b| (&b.kind, b.text.as_str()))
                .collect::<Vec<_>>()
        );
        assert!(
            blocks.iter().any(|b| {
                b.kind == Kind::System
                    && b.attrs.get("code").and_then(|v| v.as_str()) == Some("interrupted")
            }),
            "{reason}: no interrupted notice"
        );
    }
}

/// A fold writes a notice and moves the digest pointer, so it never runs while a turn of that
/// thread holds it. Without the gate a fold requested at this moment would land between an
/// assistant and its own tool results.
#[tokio::test]
async fn a_fold_is_refused_while_the_thread_is_answering() {
    let dir = tempfile::tempdir().unwrap();
    let app = App::for_tests(dir.path()).await;
    let chat = app
        .store
        .create_chat_with("Ops", "default", crate::store::MODE_ACT, vec![])
        .await
        .unwrap();
    let h = app.create_thread(&chat.id, None).await.unwrap();
    // Enough whole turns behind the running one that "nothing to fold" cannot be the answer.
    for i in 0..4 {
        app.post_message(&h, format!("Check disk on prod-{i} and say what you saw"))
            .await
            .unwrap();
        assert!(wait_until(Duration::from_secs(30), || answered(&h, i + 1)).await);
    }

    app.post_message(&h, "long running please".into())
        .await
        .unwrap();
    assert!(
        wait_until(Duration::from_secs(30), || h
            .blocks()
            .iter()
            .any(|b| b.kind == Kind::Assistant && !b.complete))
        .await,
        "the mock never went long-running"
    );

    let err = compact_now(&app, &h).await.unwrap_err();
    assert!(err.message.contains("thread is running"), "{err}");
    assert_eq!(h.meta().digest_upto, 0, "the digest pointer did not move");
    app.stop(&h);
}

/// A fold may not stop between an assistant and the results it asked for: the pair would be
/// split and the next window would open on a tool result with no call in front of it. Only a
/// transcript that lost a result can put a call right before a new question.
#[test]
fn a_fold_never_stops_between_an_assistant_and_the_results_it_lost() {
    let ts = ids::now_rfc3339();
    let mut asked = Block::assistant(2, &ts, "mock");
    asked.parts.push(transcript::Part {
        kind: transcript::PartKind::Tool,
        text: "{}".into(),
        call: Some(transcript::Call {
            id: "c1".into(),
            name: "t".into(),
        }),
        ms: None,
    });
    asked.complete = true;
    let blocks = [
        Block::user(1, &ts, "run it"),
        asked,
        Block::user(3, &ts, "status"),
        Block::assistant(4, &ts, "mock"),
        Block::user(5, &ts, "again"),
    ];
    // The boundary before seq 3 would fold seq 2 with no result behind it: passed over.
    assert_eq!(fold_target(&blocks, 0, 2), None);
    // The next one is sound and folds up to the last answer of the first turn.
    assert_eq!(fold_target(&blocks, 0, 1), Some(4));
    // The count the readout reports, so the button and the refusal agree.
    assert_eq!(whole_turns(&blocks, 0), 3);
    assert_eq!(whole_turns(&blocks, 2), 2);
}

/// A young thread refuses a fold with its numbers, and the readout carries the same two.
#[tokio::test]
async fn a_fold_on_a_young_thread_refuses_and_says_what_it_waits_for() {
    let dir = tempfile::tempdir().unwrap();
    let app = App::for_tests(dir.path()).await;
    let chat = app
        .store
        .create_chat_with("Ops", "default", crate::store::MODE_ACT, vec![])
        .await
        .unwrap();
    let h = app.create_thread(&chat.id, None).await.unwrap();
    for i in 0..2 {
        app.post_message(&h, format!("What is on disk, prod-{i}"))
            .await
            .unwrap();
        assert!(wait_until(Duration::from_secs(30), || answered(&h, i + 1)).await);
    }

    let report = context_report(&app, &h.id).await.unwrap();
    assert_eq!(report["whole_turns"], json!(2));
    assert_eq!(report["foldable"], json!(false));

    let err = compact_now(&app, &h).await.unwrap_err();
    assert!(err.message.contains("2 whole turns"), "{err}");
    assert!(err.message.contains("2 more turns"), "{err}");

    // The fourth turn is where a fold becomes possible: the tail keeps three.
    for i in 2..4 {
        app.post_message(&h, format!("And the memory usage, {i}"))
            .await
            .unwrap();
        assert!(wait_until(Duration::from_secs(30), || answered(&h, i + 1)).await);
    }
    let report = context_report(&app, &h.id).await.unwrap();
    assert_eq!(report["whole_turns"], json!(4));
    assert_eq!(report["foldable"], json!(true));
}

/// The request follows the digest, not `digest_w`, which is only a mirror for the pages: a fold
/// that died halfway used to leave it behind and resend the summarised turns.
#[tokio::test]
async fn the_window_follows_the_digest_pointer_and_not_the_wire_mirror() {
    let dir = tempfile::tempdir().unwrap();
    let app = App::for_tests(dir.path()).await;
    let chat = app
        .store
        .create_chat_with("c", "default", crate::store::MODE_PLAN, vec![])
        .await
        .unwrap();
    let h = app.create_thread(&chat.id, None).await.unwrap();
    for i in 1..=2 {
        app.post_message(&h, format!("question number {i}"))
            .await
            .unwrap();
        assert!(
            wait_until(Duration::from_secs(60), || answered(&h, i)).await,
            "turn {i} should finish"
        );
    }
    let before = context_report(&app, &h.id).await.unwrap();
    assert_eq!(before["window_from"].as_u64().unwrap(), 1);

    // The first answer is folded: the digest covers everything up to its block.
    let upto = h
        .blocks()
        .iter()
        .find(|b| b.kind == Kind::Assistant)
        .unwrap()
        .seq;
    app.store
        .write_digest(&chat.id, &h.id, "The first turn, summarised.")
        .await
        .unwrap();
    let mirror = {
        let mut inner = h.lock();
        inner.meta.digest_upto = upto;
        inner.meta.digest_w = inner
            .wire
            .iter()
            .filter(|e| e.seq <= upto)
            .map(|e| e.w)
            .max()
            .unwrap_or(0);
        inner.meta.digest_w
    };
    assert!(mirror > 0, "the fold covers at least one entry");
    let after = context_report(&app, &h.id).await.unwrap();
    let folded_from = after["window_from"].as_u64().unwrap();
    let folded_size = after["estimated"].as_u64().unwrap();
    assert!(
        folded_from > upto,
        "the window has to start after the digest: {folded_from} vs {upto}"
    );
    assert!(folded_size < before["estimated"].as_u64().unwrap());

    // The drift a half-failed fold used to leave: the mirror stuck at zero. Same request.
    h.lock().meta.digest_w = 0;
    let drifted = context_report(&app, &h.id).await.unwrap();
    assert_eq!(drifted["window_from"].as_u64().unwrap(), folded_from);
    assert_eq!(
        drifted["estimated"].as_u64().unwrap(),
        folded_size,
        "a stale wire mirror widened the request"
    );
}

/// A transcript from before the wire log can hold an assistant whose results were lost. The load
/// refuses and names the block; a placeholder would put the two files out of step again.
#[tokio::test]
async fn a_legacy_transcript_with_an_unpaired_assistant_in_the_middle_does_not_open() {
    let dir = tempfile::tempdir().unwrap();
    let app = App::for_tests(dir.path()).await;
    let chat = app
        .store
        .create_chat_with("Legacy", "default", crate::store::MODE_PLAN, vec![])
        .await
        .unwrap();
    // Written by hand rather than through `app.thread`: a resident handle would cache whatever
    // the repair did, and the point is what `load_thread` does with the files on disk.
    let meta = crate::store::ThreadMeta {
        id: ids::ulid(),
        chat: chat.id.clone(),
        title: "Legacy".into(),
        status: IDLE.into(),
        created: ids::now_rfc3339(),
        updated: ids::now_rfc3339(),
        digest_upto: 0,
        digest_w: 0,
        last_error: None,
        waiting_for_user: None,
        provider: "mock".into(),
    };
    let nonce = ids::nonce();
    app.store.create_thread(&meta, &nonce).await.unwrap();

    let ts = ids::now_rfc3339();
    {
        let mut w = transcript::Writer::open(&app.store.thread_file(&chat.id, &meta.id), &nonce)
            .await
            .unwrap();
        w.simple(&Block::user(1, &ts, "one"));
        // The assistant the service lost the result of: a call, sealed, and nothing after it
        // that answers it before the next user message.
        let mut a = Block::assistant(2, &ts, "mock");
        a.complete = true;
        a.parts.push(transcript::Part {
            kind: transcript::PartKind::Tool,
            text: "{}".into(),
            call: Some(transcript::Call {
                id: "c1".into(),
                name: "memory_list".into(),
            }),
            ms: None,
        });
        a.attrs.insert("stop".into(), json!("tool_calls"));
        w.begin(&a);
        w.part_begin("call", Some(&json!({ "id": "c1", "name": "memory_list" })));
        w.push("{}");
        w.part_end("call", None);
        w.end(Some(&json!({ "stop": "tool_calls" })));
        w.simple(&Block::user(3, &ts, "two"));
        w.sync().await.unwrap();
    }

    let e = match app.load_thread(&chat.id, &meta.id).await {
        Ok(_) => panic!("the thread opened with an unpaired assistant"),
        Err(e) => e,
    };
    assert!(e.message.contains(&meta.id), "{}", e.message);
    assert!(e.message.contains("block #2"), "{}", e.message);
}

/// The service died inside the commit writing a step's results: one is on disk, the second is
/// not. `trailing_gap` finds the gap by shape, because the assistant is no longer the last block.
#[tokio::test]
async fn a_crash_between_two_tool_results_is_repaired_on_load() {
    let dir = tempfile::tempdir().unwrap();
    let app = App::for_tests(dir.path()).await;
    let chat = app
        .store
        .create_chat_with("Partial", "default", crate::store::MODE_ACT, vec![])
        .await
        .unwrap();
    let meta = crate::store::ThreadMeta {
        id: ids::ulid(),
        chat: chat.id.clone(),
        title: "Partial".into(),
        status: IDLE.into(),
        created: ids::now_rfc3339(),
        updated: ids::now_rfc3339(),
        digest_upto: 0,
        digest_w: 0,
        last_error: None,
        waiting_for_user: None,
        provider: "mock".into(),
    };
    let nonce = ids::nonce();
    app.store.create_thread(&meta, &nonce).await.unwrap();

    let ts = ids::now_rfc3339();
    let call = |id: &str| transcript::Call {
        id: id.into(),
        name: "memory_list".into(),
    };
    let mut a = Block::assistant(2, &ts, "mock");
    a.complete = true;
    for id in ["c1", "c2"] {
        a.parts.push(transcript::Part {
            kind: transcript::PartKind::Tool,
            text: "{}".into(),
            call: Some(call(id)),
            ms: None,
        });
    }
    a.attrs.insert("stop".into(), json!("tool_calls"));
    // The first result landed; the crash took the second.
    let r1 = Block::tool(3, &ts, call("c1"));
    {
        let mut w = transcript::Writer::open(&app.store.thread_file(&chat.id, &meta.id), &nonce)
            .await
            .unwrap();
        w.simple(&Block::user(1, &ts, "one"));
        w.begin(&a);
        for id in ["c1", "c2"] {
            w.part_begin("call", Some(&json!({ "id": id, "name": "memory_list" })));
            w.push("{}");
            w.part_end("call", None);
        }
        w.end(Some(&json!({ "stop": "tool_calls" })));
        w.simple(&r1);
        w.sync().await.unwrap();
    }

    let h = app
        .load_thread(&chat.id, &meta.id)
        .await
        .expect("the thread opened");
    let blocks = h.inner.lock().unwrap().blocks.clone();
    let placeholders: Vec<&Block> = blocks
        .iter()
        .filter(|b| b.kind == Kind::Tool)
        .filter(|b| b.attrs.get("code").and_then(|v| v.as_str()) == Some("interrupted"))
        .collect();
    assert_eq!(
        placeholders.len(),
        1,
        "exactly the missing call gets a placeholder"
    );
    assert_eq!(
        placeholders[0].attrs.get("call").and_then(|v| v.as_str()),
        Some("c2")
    );
    assert!(
        crate::wire::find_unpaired(&blocks).is_empty(),
        "the repaired transcript leaves no gap for `ensure` to report"
    );
}

/// A single turn can outgrow the window on its own. Whole-turn folds cannot help, so the fold
/// stops before the turn's last step: earlier steps go to the digest, the last stays verbatim.
#[tokio::test]
async fn a_turn_too_big_on_its_own_folds_its_earlier_steps() {
    let dir = tempfile::tempdir().unwrap();
    let app = App::for_tests(dir.path()).await;
    let chat = app
        .store
        .create_chat_with("Long", "default", crate::store::MODE_ACT, vec![])
        .await
        .unwrap();
    let h = app.create_thread(&chat.id, None).await.unwrap();
    let mut provider = app
        .providers()
        .await
        .providers
        .into_iter()
        .find(|p| p.mock)
        .expect("the mock provider");
    provider.context_window = 8_192;
    provider.max_output_tokens = 1_024;
    let model = app.model(&provider);

    // Each result alone is larger than the whole budget, so no window of this turn fits.
    let big = "y".repeat(24_000);
    let ts = ids::now_rfc3339();
    let call = |id: &str| transcript::Call {
        id: id.into(),
        name: "memory_list".into(),
    };
    let step = |seq: u64, id: &str| {
        let mut a = Block::assistant(seq, &ts, "mock");
        a.complete = true;
        a.parts.push(transcript::Part {
            kind: transcript::PartKind::Tool,
            text: "{}".into(),
            call: Some(call(id)),
            ms: None,
        });
        a.attrs.insert("stop".into(), json!("tool_calls"));
        a
    };
    let result = |seq: u64, id: &str| {
        let mut t = Block::tool(seq, &ts, call(id));
        t.output = big.clone();
        t.complete = true;
        t.attrs.insert("ok".into(), json!(true));
        t.attrs.insert("ms".into(), json!(1));
        t
    };
    let ask = |id: &str| crate::llm::ToolCall {
        id: id.into(),
        name: "memory_list".into(),
        args: "{}".into(),
    };
    let entries = vec![
        (1, Msg::User("look".into())),
        (
            2,
            Msg::Assistant {
                content: String::new(),
                reasoning: None,
                tool_calls: vec![ask("c1")],
            },
        ),
        (
            3,
            Msg::Tool {
                call_id: "c1".into(),
                content: big.clone(),
            },
        ),
        (
            4,
            Msg::Assistant {
                content: String::new(),
                reasoning: None,
                tool_calls: vec![ask("c2")],
            },
        ),
        (
            5,
            Msg::Tool {
                call_id: "c2".into(),
                content: big.clone(),
            },
        ),
    ];
    {
        let mut inner = h.lock();
        inner.blocks = vec![
            Block::user(1, &ts, "look"),
            step(2, "c1"),
            result(3, "c1"),
            step(4, "c2"),
            result(5, "c2"),
        ];
        inner.wire = entries
            .into_iter()
            .enumerate()
            .map(|(i, (seq, msg))| crate::wire::WireEntry {
                w: i as u64 + 1,
                seq,
                msg,
            })
            .collect();
    }

    let built = tokio::time::timeout(
        Duration::from_secs(20),
        build_context(&app, &h, model.as_ref(), &provider),
    )
    .await
    .expect("the build returns")
    .unwrap();
    assert!(
        h.meta().digest_upto >= 3,
        "the first step and its result went into the digest: {:?}",
        h.meta()
    );
    assert!(
        !built
            .messages
            .iter()
            .any(|m| matches!(m, Msg::Tool { call_id, .. } if call_id == "c1")),
        "the folded step's result is still in the window"
    );
    assert!(
        built
            .messages
            .iter()
            .any(|m| matches!(m, Msg::Tool { call_id, .. } if call_id == "c2")),
        "the last step's result stays verbatim"
    );
    // The second build finds the same boundary and returns instead of folding again.
    tokio::time::timeout(
        Duration::from_secs(20),
        build_context(&app, &h, model.as_ref(), &provider),
    )
    .await
    .expect("the second build returns")
    .unwrap();
}

/// The text of a system message, for asserting on the head (the `Role` helper lives in context's tests).
fn sys_text(m: &Msg) -> &str {
    match m {
        Msg::System(s) => s,
        _ => panic!("expected a system message"),
    }
}

/// On a continuation-cache provider (basalt) the volatile tail and the clock fold into a head frozen
/// for the turn, and no service turn trails the conversation: a memory write mid-turn does not move
/// the head, and the prompt ends with the wire so the server reuses the growing prefix by continuation.
#[tokio::test]
async fn basalt_freezes_the_head_for_the_turn_and_trails_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let app = App::for_tests(dir.path()).await;
    let chat = app
        .store
        .create_chat_with("Basalt", "default", crate::store::MODE_ACT, vec![])
        .await
        .unwrap();
    let h = app.create_thread(&chat.id, None).await.unwrap();
    let mut provider = app
        .providers()
        .await
        .providers
        .into_iter()
        .find(|p| p.mock)
        .expect("the mock provider");
    provider.context_window = 262_144;
    provider.max_output_tokens = 8_192;
    provider.volatile_tail = false;
    let model = app.model(&provider);

    // Freeze the head as `turn_steps` does at the turn's start.
    let (stable, _, volatile) = system_prompt(&app, &chat, &h.meta()).await;
    let frozen = crate::context::frozen_head(&stable, &volatile, &ids::now_rfc3339());
    h.lock().frozen_head = Some(frozen.clone());
    {
        let mut inner = h.lock();
        inner.blocks = vec![Block::user(1, ids::now_rfc3339(), "hello")];
        inner.wire = vec![crate::wire::WireEntry {
            w: 1,
            seq: 1,
            msg: Msg::User("hello".into()),
        }];
    }

    let built = build_context(&app, &h, model.as_ref(), &provider)
        .await
        .unwrap();
    assert_eq!(
        sys_text(&built.messages[0]),
        frozen.as_str(),
        "the head is the frozen one"
    );
    assert!(
        built
            .messages
            .iter()
            .skip(2)
            .all(|m| !matches!(m, Msg::System(_))),
        "a service turn trails the conversation"
    );
    assert!(matches!(built.messages.last().unwrap(), Msg::User(_)));

    // A memory write mid-turn does not move the frozen head.
    app.store
        .write_memory(&chat.id, "hosts.md", "# Hosts\n\n- prod-1: 10.0.0.11\n")
        .await
        .unwrap();
    let built2 = build_context(&app, &h, model.as_ref(), &provider)
        .await
        .unwrap();
    assert_eq!(
        sys_text(&built2.messages[0]),
        frozen,
        "a memory write moved the frozen head mid-turn"
    );

    // A new turn refreshes the head: the fresh memory index is in it.
    let (stable2, _, volatile2) = system_prompt(&app, &chat, &h.meta()).await;
    let frozen2 = crate::context::frozen_head(&stable2, &volatile2, &ids::now_rfc3339());
    h.lock().frozen_head = Some(frozen2.clone());
    let built3 = build_context(&app, &h, model.as_ref(), &provider)
        .await
        .unwrap();
    assert_eq!(sys_text(&built3.messages[0]), frozen2.as_str());
    assert!(
        sys_text(&built3.messages[0]).contains("memory/hosts.md"),
        "the refreshed head carries the new memory index"
    );
}

/// Out of a turn (or before it freezes) a basalt build still produces a valid merged head with no
/// trailing turns, rather than failing: the fallback merges the live parts.
#[tokio::test]
async fn basalt_build_falls_back_to_a_fresh_head_when_none_is_frozen() {
    let dir = tempfile::tempdir().unwrap();
    let app = App::for_tests(dir.path()).await;
    let chat = app
        .store
        .create_chat_with("Basalt", "default", crate::store::MODE_ACT, vec![])
        .await
        .unwrap();
    let h = app.create_thread(&chat.id, None).await.unwrap();
    let mut provider = app
        .providers()
        .await
        .providers
        .into_iter()
        .find(|p| p.mock)
        .expect("the mock provider");
    provider.context_window = 262_144;
    provider.max_output_tokens = 8_192;
    provider.volatile_tail = false;
    let model = app.model(&provider);
    {
        let mut inner = h.lock();
        inner.blocks = vec![Block::user(1, ids::now_rfc3339(), "hello")];
        inner.wire = vec![crate::wire::WireEntry {
            w: 1,
            seq: 1,
            msg: Msg::User("hello".into()),
        }];
    }
    assert!(h.lock().frozen_head.is_none());
    let built = build_context(&app, &h, model.as_ref(), &provider)
        .await
        .unwrap();
    assert!(sys_text(&built.messages[0]).contains("[service] Now:"));
    assert!(
        built
            .messages
            .iter()
            .skip(2)
            .all(|m| !matches!(m, Msg::System(_))),
        "a service turn trails the conversation"
    );
}
