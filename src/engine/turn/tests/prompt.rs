use super::*;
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
