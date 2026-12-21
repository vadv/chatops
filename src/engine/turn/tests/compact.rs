use super::*;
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

/// §8.4: a manual fold must announce `compacting` and, whatever it ends in, hand the phase
/// back — a fold that leaves `compacting` behind would keep the UI folding forever. The thread
/// must also stay idle: compaction has no cancellation token, and a false `running` would offer
/// a Stop that stops nothing.
#[tokio::test]
async fn a_manual_fold_announces_compacting_and_hands_the_phase_back() {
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
    // The turns are done: idle, and carrying no phase of its own.
    assert!(h.lock().meta.status == IDLE);
    assert!(h.lock().phase.is_none());

    let mut events = h.subscribe();
    let folded = compact_now(&app, &h).await.unwrap();
    assert!(folded["folded_upto"].as_u64().unwrap() > 0);

    // The fold announced `compacting`, then gave the phase back: `idle` empties the field.
    let mut phases: Vec<String> = Vec::new();
    while let Ok(ev) = events.try_recv() {
        if ev.kind == "phase" {
            phases.push(ev.data["phase"].as_str().unwrap_or_default().to_string());
        }
    }
    assert!(
        phases.iter().any(|p| p == "compacting"),
        "the fold must announce compacting: {phases:?}"
    );
    assert_eq!(
        phases.last().map(String::as_str),
        Some("idle"),
        "the fold must return the phase to idle: {phases:?}"
    );
    assert!(
        h.lock().phase.is_none(),
        "idle must empty the phase, not store it"
    );
    // A manual fold is not a turn: the thread stays idle, so no Stop is offered.
    assert!(h.lock().meta.status == IDLE);
}

/// A failed manual fold still returns the phase, and work accepted behind its gate starts
/// afterwards instead of remaining queued forever.
#[tokio::test]
async fn a_failed_manual_fold_frees_the_phase_and_the_queued_message() {
    let dir = tempfile::tempdir().unwrap();
    let app = App::for_tests(dir.path()).await;
    let chat = app
        .store
        .create_chat_with("Ops", "default", crate::store::MODE_ACT, vec![])
        .await
        .unwrap();
    let h = app.create_thread(&chat.id, None).await.unwrap();
    for i in 0..5 {
        app.post_message(&h, format!("Turn before compact {i}"))
            .await
            .unwrap();
        assert!(wait_until(Duration::from_secs(30), || answered(&h, i + 1)).await);
    }

    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{method, path},
    };
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(500).set_delay(std::time::Duration::from_millis(250)))
        .mount(&server)
        .await;
    {
        let mut providers = app.providers.write().await;
        let provider = &mut providers.providers[0];
        provider.mock = false;
        provider.base_url = format!("{}/v1", server.uri());
    }

    let mut events = h.subscribe();
    let fold = {
        let (app, h) = (app.clone(), h.clone());
        tokio::spawn(async move { compact_now(&app, &h).await })
    };
    assert!(
        wait_until(Duration::from_secs(5), || h.lock().phase.as_deref()
            == Some("compacting"))
        .await
    );

    // The in-flight fold keeps its HTTP model. The queued turn will use the mock again.
    app.providers.write().await.providers[0].mock = true;
    app.post_message(&h, "Run after the failed fold".into())
        .await
        .unwrap();
    assert_eq!(h.queue().len(), 1, "the fold still owns the gate");
    assert!(fold.await.unwrap().is_err(), "the model failed the fold");

    assert!(
        wait_until(Duration::from_secs(30), || answered(&h, 6)).await,
        "the accepted message ran after the fold released the gate"
    );
    assert!(h.queue().is_empty());
    assert_eq!(h.status(), IDLE);
    assert!(h.lock().phase.is_none());
    let mut phases: Vec<String> = Vec::new();
    while let Ok(event) = events.try_recv() {
        if event.kind == "phase" {
            phases.push(event.data["phase"].as_str().unwrap_or_default().to_string());
        }
    }
    assert!(phases.iter().any(|phase| phase == "compacting"));
    assert_eq!(phases.last().map(String::as_str), Some("idle"));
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
