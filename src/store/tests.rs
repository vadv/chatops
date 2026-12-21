use super::*;

async fn store() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path().to_path_buf());
    store.init().await.unwrap();
    (dir, store)
}

#[tokio::test]
async fn seeds_prompts_and_keeps_them_sorted() {
    let (_dir, store) = store().await;
    let ids: Vec<String> = store
        .list_prompts()
        .await
        .into_iter()
        .map(|p| p.id)
        .collect();
    assert_eq!(ids, vec!["default", "ops"]);
    let ops = store.read_prompt("ops").await.unwrap();
    assert!(ops.body.contains("operations engineer"));
    // A second init must not duplicate or overwrite anything.
    store.init().await.unwrap();
    assert_eq!(store.list_prompts().await.len(), 2);
}

#[test]
fn a_queued_record_naming_a_removed_delivery_mode_still_loads() {
    // State files on disk predate the two-verb delivery. A record that fails to
    // read is not a cosmetic problem: load_thread propagates the error, and the
    // whole thread stops opening.
    for old in ["step", "turn", "queue"] {
        let q: Queued = serde_json::from_str(&format!(
            r#"{{"id":"q1","ts":"2026-11-30T10:00:00.000Z","text":"x","when":"{old}"}}"#
        ))
        .unwrap_or_else(|e| panic!("{old}: {e}"));
        assert_eq!(q.when, Delivery::Queue, "{old} must still load");
    }
}

#[tokio::test]
async fn thread_state_round_trips_with_queue() {
    let (_dir, store) = store().await;
    let chat = store.create_chat("Incidents", "ops").await.unwrap();
    let now = ids::now_rfc3339();
    let meta = ThreadMeta {
        id: ids::ulid(),
        chat: chat.id.clone(),
        title: "Disk full".into(),
        status: RUNNING.into(),
        created: now.clone(),
        updated: now,
        digest_upto: 0,
        digest_w: 0,
        last_error: None,
        waiting_for_user: None,
        provider: String::new(),
        created_by_job: None,
    };
    store.create_thread(&meta, "NONCE12345").await.unwrap();

    let queue = vec![Queued {
        when: Delivery::Queue,
        id: "q1".into(),
        ts: ids::now_rfc3339(),
        text: "also check mem".into(),
        job: None,
        attachments: Vec::new(),
    }];
    store.write_thread_state(&meta, &queue).await.unwrap();

    let (back, back_queue) = store.read_thread_state(&chat.id, &meta.id).await.unwrap();
    assert_eq!(back.title, "Disk full");
    assert_eq!(back.status, RUNNING);
    assert_eq!(back_queue.len(), 1);
    assert_eq!(back_queue[0].text, "also check mem");

    let (nonce, blocks) = store.read_transcript(&chat.id, &meta.id).await.unwrap();
    assert_eq!(nonce, "NONCE12345");
    assert!(blocks.is_empty());
    let listed = store.list_threads(&chat.id).await;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, meta.id);
}

#[tokio::test]
async fn a_thread_remembers_the_job_that_made_it() {
    let (_dir, store) = store().await;
    let chat = store.create_chat("Incidents", "ops").await.unwrap();
    let now = ids::now_rfc3339();
    let mut meta = ThreadMeta {
        id: ids::ulid(),
        chat: chat.id.clone(),
        title: "Incident 42".into(),
        status: IDLE.into(),
        created: now.clone(),
        updated: now,
        digest_upto: 0,
        digest_w: 0,
        last_error: None,
        waiting_for_user: None,
        provider: String::new(),
        created_by_job: Some("job-1".into()),
    };
    store.create_thread(&meta, "NONCE12345").await.unwrap();
    let (back, _) = store.read_thread_state(&chat.id, &meta.id).await.unwrap();
    assert_eq!(back.created_by_job.as_deref(), Some("job-1"));

    // A record written without the marker — an old thread — loads without it.
    meta.created_by_job = None;
    store.write_thread_state(&meta, &[]).await.unwrap();
    let (back, _) = store.read_thread_state(&chat.id, &meta.id).await.unwrap();
    assert_eq!(back.created_by_job, None);

    // The marker is public metadata: absent when None, kept when set.
    let api = serde_json::to_value(&meta).unwrap();
    assert!(api.get("created_by_job").is_none(), "None is not written");
    meta.created_by_job = Some("job-2".into());
    let api = serde_json::to_value(&meta).unwrap();
    assert_eq!(api["created_by_job"], "job-2");
}
#[tokio::test]
async fn memory_paths_cannot_escape_the_folder() {
    let (_dir, store) = store().await;
    let chat = store.create_chat("c", "default").await.unwrap();
    store
        .write_memory(&chat.id, "notes/disk.md", "# Disk\nfull")
        .await
        .unwrap();
    assert_eq!(
        store.read_memory(&chat.id, "notes/disk.md").await.unwrap(),
        "# Disk\nfull"
    );

    let files = store.list_memory(&chat.id).await.unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].path, "notes/disk.md");
    assert_eq!(files[0].title, "Disk");

    for bad in ["../keys", "/etc/passwd", "a/../../b", ".hidden", "C:/x", ""] {
        assert!(
            store.read_memory(&chat.id, bad).await.is_err(),
            "{bad:?} must be rejected"
        );
    }
    store
        .delete_memory(&chat.id, "notes/disk.md")
        .await
        .unwrap();
    assert!(store.read_memory(&chat.id, "notes/disk.md").await.is_err());
}

#[tokio::test]
async fn a_memory_path_may_come_as_the_search_hands_it_out() {
    let (_dir, store) = store().await;
    let chat = store.create_chat("c", "default").await.unwrap();
    store
        .write_memory(&chat.id, "notes/a.md", "one")
        .await
        .unwrap();
    assert_eq!(
        store
            .read_memory(&chat.id, "memory/notes/a.md")
            .await
            .unwrap(),
        "one"
    );
    assert_eq!(
        store.read_memory(&chat.id, "notes/a.md").await.unwrap(),
        "one"
    );
    assert!(
        store
            .read_memory(&chat.id, "memory/../chat.md")
            .await
            .is_err(),
        "the prefix is stripped, the rest is still confined"
    );
}

/// Threads written before the field existed, and threads written while it was an `Option`,
/// both have to open. The refusal belongs to the turn, not to reading the thread.
#[test]
fn a_state_file_that_names_no_provider_reads_as_empty() {
    let base = || {
        json!({
            "id": "T",
            "chat": "C",
            "title": "",
            "status": "idle",
            "created": "2026-01-01T00:00:00Z",
            "updated": "2026-01-01T00:00:00Z"
        })
    };
    let absent = base();
    let mut null = base();
    null["provider"] = json!(null);
    let mut named = base();
    named["provider"] = json!("ollama");

    for raw in [absent, null] {
        let meta: ThreadMeta = serde_json::from_value(raw).unwrap();
        assert!(meta.provider.is_empty(), "an unchosen provider is empty");
    }
    let meta: ThreadMeta = serde_json::from_value(named).unwrap();
    assert_eq!(meta.provider, "ollama", "a named one is kept");
}

#[test]
fn a_relative_root_becomes_absolute() {
    // The engine will not mount a relative folder, and `--data-dir data` is the norm.
    let store = Store::new(PathBuf::from("data"));
    assert!(store.root.is_absolute(), "{}", store.root.display());
    assert!(store.workspace_dir("c").is_absolute());
    let same = Store::new(PathBuf::from("/srv/chat/data"));
    assert_eq!(same.root, PathBuf::from("/srv/chat/data"));
}

#[tokio::test]
async fn trash_keeps_the_files() {
    let (dir, store) = store().await;
    let chat = store.create_chat("gone soon", "default").await.unwrap();
    let path = store.chat_dir(&chat.id);
    store.trash(&path).await.unwrap();
    assert!(!path.exists());
    let trashed = std::fs::read_dir(dir.path().join("trash")).unwrap().count();
    assert_eq!(trashed, 1);
}

#[tokio::test]
async fn trash_keeps_two_items_that_share_a_name() {
    let (dir, store) = store().await;
    // A thread and its artifacts carry the same name; trashing both in one breath must
    // not let the second land on the first.
    for parent in ["work", "elsewhere"] {
        let path = dir.path().join(parent).join("same-id");
        tokio::fs::create_dir_all(&path).await.unwrap();
        tokio::fs::write(path.join("file.txt"), parent)
            .await
            .unwrap();
        store.trash(&path).await.unwrap();
    }
    let trashed = std::fs::read_dir(dir.path().join("trash")).unwrap().count();
    assert_eq!(trashed, 2, "both landed, under names the trash told apart");
}

#[tokio::test]
async fn a_chat_round_trips_with_its_policy_and_its_description() {
    let (_dir, store) = store().await;
    let chat = store
        .create_chat_with("OPS", "ops", MODE_ACT, vec!["memory".into(), "web".into()])
        .await
        .unwrap();
    let read = store.read_chat_meta(&chat.id).await.unwrap();
    assert_eq!(
        (
            read.title.as_str(),
            read.mode.as_str(),
            read.prompt.as_str()
        ),
        ("OPS", MODE_ACT, "ops")
    );
    assert_eq!(read.categories, vec!["memory", "web"]);

    let mut changed = read.clone();
    changed.title = "Renamed".into();
    store.write_chat(&changed, "house rules").await.unwrap();
    let (meta, description) = store.read_chat(&chat.id).await.unwrap();
    assert_eq!(meta.title, "Renamed");
    assert_eq!(description, "house rules");
    assert!(store.list_chats().await.iter().any(|c| c.id == chat.id));
    assert!(
        store
            .read_chat_meta("01M8RVHNQA1QYYNERHG1329049")
            .await
            .is_err()
    );
}

#[tokio::test]
async fn threads_are_created_listed_and_their_digest_kept() {
    let (_dir, store) = store().await;
    let chat = store.create_chat("c", "default").await.unwrap();
    let meta = ThreadMeta {
        id: crate::ids::ulid(),
        chat: chat.id.clone(),
        title: "Ops".into(),
        status: IDLE.into(),
        created: crate::ids::now_rfc3339(),
        updated: crate::ids::now_rfc3339(),
        digest_upto: 0,
        digest_w: 0,
        last_error: None,
        waiting_for_user: None,
        provider: String::new(),
        created_by_job: None,
    };
    store.create_thread(&meta, "nonce").await.unwrap();
    let listed = store.list_threads(&chat.id).await;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].title, "Ops");
    assert_eq!(listed[0].chat, chat.id);
    assert!(
        store
            .list_threads("01M8RVHNQA1QYYNERHG1329049")
            .await
            .is_empty()
    );

    assert_eq!(store.read_digest(&chat.id, &meta.id).await, None);
    store
        .write_digest(
            &chat.id,
            &meta.id,
            "# So far
Nothing yet.",
        )
        .await
        .unwrap();
    assert_eq!(
        store.read_digest(&chat.id, &meta.id).await.as_deref(),
        Some(
            "# So far
Nothing yet.\n"
        )
    );
    store
        .write_digest(
            &chat.id,
            &meta.id,
            "# So far
Everything.",
        )
        .await
        .unwrap();
    assert!(
        store
            .read_digest(&chat.id, &meta.id)
            .await
            .unwrap()
            .contains("Everything.")
    );
}

#[tokio::test]
async fn a_prompt_can_be_written_read_changed_and_deleted() {
    let (_dir, store) = store().await;
    for (id, ok) in [
        ("default", true),
        ("ops-2", true),
        ("a_b", true),
        ("", false),
        ("Upper", false),
        ("-lead", false),
        ("with space", false),
        ("точка", false),
    ] {
        assert_eq!(Store::valid_prompt_id(id), ok, "{id}");
    }
    assert!(!Store::valid_prompt_id(&"a".repeat(65)));

    let meta = PromptMeta {
        id: "runbook".into(),
        title: "Runbook".into(),
        description: "for incidents".into(),
        updated: crate::ids::now_rfc3339(),
    };
    store.write_prompt(&meta, "You are on call.").await.unwrap();
    let read = store.read_prompt("runbook").await.unwrap();
    // The file keeps a final newline.
    assert_eq!(read.body, "You are on call.\n");
    assert_eq!(read.meta.title, "Runbook");
    store
        .write_prompt(&meta, "You are still on call.")
        .await
        .unwrap();
    assert_eq!(
        store.read_prompt("runbook").await.unwrap().body,
        "You are still on call.\n"
    );
    assert!(store.list_prompts().await.iter().any(|p| p.id == "runbook"));
    store.delete_prompt("runbook").await.unwrap();
    assert!(store.read_prompt("runbook").await.is_err());
    assert!(store.delete_prompt("runbook").await.is_err());
}

#[tokio::test]
async fn memory_files_are_written_read_listed_and_deleted() {
    let (_dir, store) = store().await;
    let chat = store.create_chat("c", "default").await.unwrap();
    store
        .write_memory(
            &chat.id,
            "notes/edge.md",
            "# Edge
port 7878
",
        )
        .await
        .unwrap();
    store
        .write_memory(
            &chat.id,
            "db.md",
            "# Databases
5432
",
        )
        .await
        .unwrap();
    let files = store.list_memory(&chat.id).await.unwrap();
    assert_eq!(files.len(), 2);
    let edge = files.iter().find(|f| f.path == "notes/edge.md").unwrap();
    assert_eq!(edge.title, "Edge");
    assert_eq!(
        store.read_memory(&chat.id, "notes/edge.md").await.unwrap(),
        "# Edge
port 7878
"
    );
    store.delete_memory(&chat.id, "db.md").await.unwrap();
    assert_eq!(store.list_memory(&chat.id).await.unwrap().len(), 1);
    assert!(store.delete_memory(&chat.id, "db.md").await.is_err());
}
#[tokio::test]
async fn a_page_load_does_not_re_read_the_disk_until_the_store_writes() {
    let (_dir, store) = store().await;
    let chat = store.create_chat("Incidents", "ops").await.unwrap();
    let now = ids::now_rfc3339();
    let meta = ThreadMeta {
        id: ids::ulid(),
        chat: chat.id.clone(),
        title: "Disk full".into(),
        status: IDLE.into(),
        created: now.clone(),
        updated: now,
        digest_upto: 0,
        digest_w: 0,
        last_error: None,
        waiting_for_user: None,
        provider: String::new(),
        created_by_job: None,
    };
    store.create_thread(&meta, "NONCE12345").await.unwrap();

    // First read goes to disk and fills the cache.
    assert_eq!(store.list_chats().await.len(), 1);
    assert_eq!(store.thread_states(&chat.id).await.len(), 1);

    // Move the records away out of band: a cached read must still answer, which is the
    // proof that no file was read.
    let chat_md = store.chat_dir(&chat.id).join("chat.md");
    tokio::fs::rename(&chat_md, chat_md.with_extension("hidden"))
        .await
        .unwrap();
    assert_eq!(
        store.list_chats().await.len(),
        1,
        "the chat list is answered from memory while nothing changed"
    );
    assert_eq!(
        store.thread_states(&chat.id).await.len(),
        1,
        "and so are a chat's threads"
    );

    // The store's own write is what moves the cache.
    store.trash(&store.chat_dir(&chat.id)).await.unwrap();
    assert!(
        store.list_chats().await.is_empty(),
        "a write makes the next read see the disk again"
    );
}
