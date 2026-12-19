use super::*;
use regex::Regex;

#[test]
fn default_registry_is_wired() {
    let r = build();
    let catalog = r.catalog();
    let categories: Vec<&str> = catalog.iter().map(|c| c["id"].as_str().unwrap()).collect();
    assert_eq!(
        categories,
        vec![
            "memory",
            "thread",
            "workspace",
            "docker",
            "secrets",
            "web",
            "vision",
            "code",
            "jobs",
        ]
    );
    let names: Vec<String> = catalog
        .iter()
        .flat_map(|c| {
            c["tools"]
                .as_array()
                .unwrap()
                .iter()
                .map(|t| t["name"].as_str().unwrap().to_string())
        })
        .collect();
    assert_eq!(
        names,
        vec![
            "memory_list",
            "memory_read",
            "memory_write",
            "memory_delete",
            "thread_list",
            "thread_search",
            "thread_read",
            "compact_context",
            "wait_for_user",
            "notify",
            "artifact_read",
            "artifact_grep",
            "workspace_list",
            "workspace_read",
            "workspace_write",
            "workspace_search",
            "workspace_grep",
            "container_build",
            "container_run",
            "container_exec",
            "container_logs",
            "container_list",
            "container_write",
            "container_read",
            "container_stop",
            "container_start",
            "container_remove",
            "secret_list",
            "secret_read",
            "secret_put",
            "secret_generate",
            "web_search",
            "web_read",
            "web_research",
            "image_describe",
            "lua",
            "remind",
            "schedule",
            "schedule_list",
            "schedule_cancel",
        ]
    );
    let writes: Vec<&str> = catalog[0]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|t| t["read_only"] == false)
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(writes, vec!["memory_write", "memory_delete"]);
    // A strict model server (Z.AI) refuses the whole request over one bad parameter
    // schema: every property needs a real type, not a "string | string[]" shorthand.
    const TYPES: [&str; 8] = [
        "string", "integer", "number", "boolean", "object", "array", "null", "any",
    ];
    for spec in r.specs_for(&Policy {
        mode: "act".into(),
        categories: vec![],
    }) {
        assert_eq!(spec["type"], "function");
        let params = &spec["function"]["parameters"];
        assert_eq!(params["type"], "object");
        for (name, property) in params["properties"].as_object().unwrap() {
            let typed = property["type"]
                .as_str()
                .is_some_and(|t| TYPES.contains(&t))
                || property.get("anyOf").is_some();
            assert!(
                typed,
                "`{}` has a parameter `{name}` without a proper type: {property}",
                spec["function"]["name"]
            );
        }
    }
}

#[test]
fn policy_decides_what_the_model_gets() {
    let r = build();
    let names = |p: &Policy| {
        r.specs_for(p)
            .iter()
            .map(|s| s["function"]["name"].as_str().unwrap().to_string())
            .collect::<Vec<_>>()
    };
    let act = Policy {
        mode: "act".into(),
        categories: vec![],
    };
    let plan = Policy {
        mode: "plan".into(),
        categories: vec![],
    };
    // plan keeps the read-only tools and drops everything that changes things
    assert_eq!(names(&act).len(), 40);
    assert_eq!(
        names(&plan),
        vec![
            "memory_list",
            "memory_read",
            "thread_list",
            "thread_search",
            "thread_read",
            "compact_context",
            "workspace_list",
            "workspace_read",
            "container_run",
            "container_exec",
            "container_logs",
            "container_list",
            "container_read",
            "secret_list",
            "secret_read",
            "workspace_search",
            "workspace_grep",
            "web_search",
            "web_read",
            "web_research",
            "image_describe",
            "lua",
            "wait_for_user",
            "notify",
            "artifact_read",
            "artifact_grep",
        ]
    );
    // a category withheld from the chat is gone entirely, whatever the mode — except
    // the web and eyes, which are on for every chat: safe, and read-only
    let no_memory = Policy {
        mode: "act".into(),
        categories: vec!["thread".into()],
    };
    assert_eq!(
        names(&no_memory),
        vec![
            "thread_list",
            "thread_search",
            "thread_read",
            "compact_context",
            "web_search",
            "web_read",
            "web_research",
            "image_describe",
            "lua",
            "wait_for_user",
            "notify",
            "artifact_read",
            "artifact_grep",
        ]
    );
    let blind = Policy {
        mode: "plan".into(),
        categories: vec!["thread".into()],
    };
    for name in [
        "web_search",
        "web_read",
        "web_research",
        "image_describe",
        "lua",
        "wait_for_user",
        "notify",
    ] {
        assert!(r.allows(&blind, name), "{name} is on without its category");
    }
    assert!(
        !r.allows(&blind, "memory_read"),
        "the rest still follows the policy"
    );
    assert!(r.allows(&act, "memory_write"));
    assert!(!r.allows(&plan, "memory_write"));
    assert!(!r.allows(&act, "nope"));
}

#[test]
fn snippets_center_on_the_match() {
    let re = Regex::new("needle").unwrap();
    let line = format!("{} needle {}", "a".repeat(300), "b".repeat(300));
    let s = snippet(&line, &re, 220);
    assert!(s.contains("needle"));
    assert!(s.ends_with('…'));
    assert_eq!(s.chars().count(), 221);
    assert_eq!(snippet("short", &re, 220), "short");
}

#[test]
fn cap_respects_char_boundaries() {
    let s = "ю".repeat(50);
    assert_eq!(
        cap_chars(&s, 10),
        format!("{}… [40 more chars]", "ю".repeat(10))
    );
}

#[tokio::test]
async fn unknown_tool_and_missing_args_are_plain_errors() {
    let dir = tempfile::tempdir().unwrap();
    let app = App::for_tests(dir.path()).await;
    let ctx = ToolCtx {
        app: app.clone(),
        chat_id: "0".repeat(26),
        thread_id: "1".repeat(26),
        cancel: CancellationToken::new(),
        out: Default::default(),
    };
    let r = build();
    let act = Policy {
        mode: "act".into(),
        categories: vec![],
    };
    let plan = Policy {
        mode: "plan".into(),
        categories: vec![],
    };
    let err = r
        .call(ctx.clone(), &act, "nope", json!({}))
        .await
        .unwrap_err();
    assert!(err.contains("unknown tool"), "{err}");
    let err = r
        .call(ctx.clone(), &act, "memory_write", json!({ "path": "x.md" }))
        .await
        .unwrap_err();
    assert!(err.contains("`content`"), "{err}");
    for args in [
        json!({"_artifact": "c9", "_preview": {"path": "x.md", "content": "x"}}),
        json!({"_path": "x.md", "content": "x"}),
    ] {
        let err = r
            .call(ctx.clone(), &act, "memory_write", args)
            .await
            .unwrap_err();
        assert!(err.contains("Retry") && err.contains("schema"), "{err}");
    }
    // In plan mode the write is refused before it runs, whatever the arguments say.
    let err = r
        .call(
            ctx,
            &plan,
            "memory_write",
            json!({ "path": "x.md", "content": "x" }),
        )
        .await
        .unwrap_err();
    assert!(err.contains("not available"), "{err}");
}

#[test]
fn a_question_choice_has_a_unique_safe_action_id() {
    let (question, choices) = wait_question(&json!({
        "question": "Start VPN?",
        "choices": [
            { "id": "approve", "title": "Approve" },
            { "id": "deny", "title": "Deny" }
        ]
    }))
    .unwrap();
    assert_eq!(question, "Start VPN?");
    assert_eq!(choices.len(), 2);
    assert_eq!(choices[0].id, "approve");

    let duplicate = wait_question(&json!({
        "question": "Start VPN?",
        "choices": [
            { "id": "same", "title": "One" },
            { "id": "same", "title": "Two" }
        ]
    }));
    assert!(duplicate.is_err(), "two buttons cannot share one action");
    let unsafe_id = wait_question(&json!({
        "question": "Start VPN?",
        "choices": [{ "id": "approve?", "title": "Approve" }]
    }));
    assert!(unsafe_id.is_err());
    let too_many = wait_question(&json!({
        "question": "Pick one",
        "choices": (0..5)
            .map(|i| json!({ "id": format!("choice-{i}"), "title": "Choice" }))
            .collect::<Vec<_>>()
    }));
    assert!(too_many.is_err());
}
