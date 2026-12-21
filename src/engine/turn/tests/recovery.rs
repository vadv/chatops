use super::*;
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
            let entry = crate::wire::assistant(&reply, &masker);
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
        created_by_job: None,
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
        created_by_job: None,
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
