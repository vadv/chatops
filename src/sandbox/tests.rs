use super::*;
use crate::{
    engine::App,
    store::{self, ChatMeta},
    tools::{LiveOutput, ToolCtx},
};
use serde_json::json;
use std::sync::Arc;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{body_partial_json, method, path},
};

/// A chat with a note to find, in the mode given.
struct Bed {
    _dir: tempfile::TempDir,
    app: Arc<App>,
    chat: ChatMeta,
}

async fn bed(mode: &str) -> Bed {
    let dir = tempfile::tempdir().unwrap();
    let app = App::for_tests(dir.path()).await;
    let chat = app
        .store
        .create_chat_with(
            "c",
            "default",
            mode,
            vec!["memory".into(), "thread".into(), "workspace".into()],
        )
        .await
        .unwrap();
    app.store
        .write_memory(&chat.id, "notes/ports.md", "chat listens on port 7878\n")
        .await
        .unwrap();
    Bed {
        _dir: dir,
        app,
        chat,
    }
}

fn ctx(app: &Arc<App>, chat: &str) -> ToolCtx {
    ToolCtx {
        app: app.clone(),
        chat_id: chat.to_string(),
        thread_id: crate::ids::ulid(),
        cancel: Default::default(),
        out: Default::default(),
    }
}

/// The way the engine runs it: through the registry, under the chat's own policy.
async fn script(app: &Arc<App>, chat: &str, code: &str) -> Result<String, String> {
    let policy = ToolPolicy::of(&app.store.read_chat_meta(chat).await.unwrap());
    app.tools
        .call(ctx(app, chat), &policy, NAME, json!({ "code": code }))
        .await
}

#[tokio::test]
async fn a_script_calls_the_chat_s_tools_and_gives_back_what_they_say() {
    let b = bed(store::MODE_ACT).await;
    let out = script(
        &b.app,
        &b.chat.id,
        r#"local t = tools.memory_read{ path = "notes/ports.md" }
print("read", #t, "bytes")
return t:match("port (%d+)")"#,
    )
    .await
    .unwrap();
    assert!(out.starts_with("read\t61\tbytes\n7878"), "{out}");
    assert!(out.contains("7878"), "{out}");
    assert!(out.ends_with("1 tool call: memory_read ×1"), "{out}");
}

#[tokio::test]
async fn every_call_from_a_script_leaves_a_trace_for_the_page() {
    let b = bed(store::MODE_ACT).await;
    let (out, mut lines) = LiveOutput::channel();
    let mut c = ctx(&b.app, &b.chat.id);
    c.out = out;
    let got = run(
        c,
        r#"tools.memory_read{ path = "nope.md" } return "after""#.to_string(),
    )
    .await;
    // A failed call raises: nothing after it ran.
    let err = got.unwrap_err();
    assert!(err.contains("`memory_read` failed"), "{err}");
    let trace = {
        let mut all = Vec::new();
        while let Ok(line) = lines.try_recv() {
            all.push(line);
        }
        all
    };
    assert_eq!(trace.len(), 2, "{trace:?}");
    assert!(trace[0].starts_with("→ memory_read "), "{trace:?}");
    assert!(
        trace[1].starts_with("← memory_read failed in "),
        "{trace:?}"
    );
}

#[tokio::test]
async fn in_plan_mode_a_script_reaches_only_what_plan_reaches() {
    let b = bed(store::MODE_PLAN).await;
    let err = script(
        &b.app,
        &b.chat.id,
        r#"tools.memory_write{ path = "x.md", content = "hi" }"#,
    )
    .await
    .unwrap_err();
    assert!(
        err.contains("`memory_write` is not available in this chat while it is in plan mode"),
        "{err}"
    );
    assert!(!err.contains("stack traceback"), "{err}");
    assert!(
        b.app
            .store
            .list_memory(&b.chat.id)
            .await
            .unwrap()
            .iter()
            .all(|f| f.path != "x.md")
    );
    // And what plan does reach, it reaches — an asynchronous tool, awaited from the
    // script's own thread.
    let found = script(
            &b.app,
            &b.chat.id,
            r#"return (tools.workspace_search{ queries = { "port 7878" } }):find("notes/ports.md", 1, true) and "found""#,
        )
        .await
        .unwrap();
    assert!(found.contains("found"), "{found}");
    // `tools.list` is the policy too.
    let listed = script(
            &b.app,
            &b.chat.id,
            r#"for _, n in ipairs(tools.list()) do if n == "memory_write" then return "listed" end end return "not listed""#,
        )
        .await
        .unwrap();
    assert_eq!(listed, "not listed");
}

#[tokio::test]
async fn a_loop_that_never_ends_is_stopped_and_says_why() {
    let b = bed(store::MODE_PLAN).await;
    let err = script(&b.app, &b.chat.id, "while true do end")
        .await
        .unwrap_err();
    assert_eq!(
        err,
        "the script ran out of instructions (20 million): a loop that never ends?"
    );
    // Seen in the prototype: the hook's error is catchable, so a loop of `pcall` would
    // catch its own end forever. A stopped script's `pcall` runs nothing more.
    let err = script(
        &b.app,
        &b.chat.id,
        "while true do pcall(function() while true do end end) end",
    )
    .await
    .unwrap_err();
    assert!(err.contains("ran out of instructions"), "{err}");
    let err = script(
        &b.app,
        &b.chat.id,
        "while true do xpcall(function() while true do end end, function(e) return e end) end",
    )
    .await
    .unwrap_err();
    assert!(err.contains("ran out of instructions"), "{err}");
}

#[tokio::test]
async fn memory_tool_calls_and_output_have_their_limits() {
    let b = bed(store::MODE_PLAN).await;
    let err = script(
        &b.app,
        &b.chat.id,
        "local t = {} for i = 1, 1000 do t[i] = string.rep('x', 1000000) end return #t",
    )
    .await
    .unwrap_err();
    assert_eq!(err, "the script ran out of memory (16 MiB)");

    let err = script(
        &b.app,
        &b.chat.id,
        "for i = 1, 40 do tools.memory_list{} end",
    )
    .await
    .unwrap_err();
    assert_eq!(
        err,
        "the script called tools 25 times, the most one script may"
    );

    let err = script(
        &b.app,
        &b.chat.id,
        "for i = 1, 1000 do print(string.rep('x', 100)) end",
    )
    .await
    .unwrap_err();
    assert_eq!(
        err,
        "the script printed more than 32 KiB, the most its output may be"
    );

    let err = script(&b.app, &b.chat.id, "return string.rep('x', 100000)")
        .await
        .unwrap_err();
    assert!(
        err.starts_with("the script's output is 97 KB; the most is 32"),
        "{err}"
    );
}

#[tokio::test]
async fn a_script_runs_no_script_and_touches_nothing_of_the_host() {
    let b = bed(store::MODE_PLAN).await;
    let err = script(&b.app, &b.chat.id, "return tools.lua{ code = 'return 1' }")
        .await
        .unwrap_err();
    assert!(err.contains("a script cannot run a script"), "{err}");

    // `Lua::new()` leaves `io`, `os` and `load` in place: a file of the host reads, a
    // command runs. The script's globals have none of it.
    let types = script(
            &b.app,
            &b.chat.id,
            "return table.concat({ type(io), type(os), type(package), type(require), type(dofile), type(load), type(debug), type(coroutine), type(string.dump) }, ',')",
        )
        .await
        .unwrap();
    assert_eq!(types, "nil,nil,nil,nil,nil,nil,nil,nil,nil");

    // A hook does not reach a coroutine — but there is none to make.
    let err = script(
        &b.app,
        &b.chat.id,
        "local f = coroutine.create(function() end)",
    )
    .await
    .unwrap_err();
    assert!(err.contains("attempt to index a nil value"), "{err}");
}

#[tokio::test]
async fn json_goes_both_ways_by_one_set_of_rules() {
    let b = bed(store::MODE_PLAN).await;
    let out = script(
        &b.app,
        &b.chat.id,
        r#"local d = json.decode('{"a":[1,2.5,null],"b":{},"c":[]}')
return json.encode({ a = d.a, n = (d.a[3] == json.null), e = json.array(), c = d.c, b = d.b })"#,
    )
    .await
    .unwrap();
    assert_eq!(out, r#"{"a":[1,2.5,null],"b":{},"c":[],"e":[],"n":true}"#);
    // A whole number stays whole, a decimal stays a decimal: 3 prints as 3, 3.0 as 3.0.
    let out = script(
        &b.app,
        &b.chat.id,
        r#"local d = json.decode('[3, 3.0]') return d[1] .. " " .. d[2]"#,
    )
    .await
    .unwrap();
    assert_eq!(out, "3 3.0");

    let err = script(&b.app, &b.chat.id, "return json.encode({1, x = 2})")
        .await
        .unwrap_err();
    assert!(err.contains("both a sequence and an object"), "{err}");
    let err = script(
        &b.app,
        &b.chat.id,
        "local t = {} t.self = t return json.encode(t)",
    )
    .await
    .unwrap_err();
    assert!(err.contains("nested more than 64 levels"), "{err}");
    let err = script(&b.app, &b.chat.id, "return json.decode('not json')")
        .await
        .unwrap_err();
    assert!(err.contains("not JSON"), "{err}");
}

#[tokio::test]
async fn what_comes_back_is_what_was_printed_then_what_was_returned() {
    let b = bed(store::MODE_PLAN).await;
    let out = script(
        &b.app,
        &b.chat.id,
        "print('a', 1, { x = 2 }) return { ok = true, n = 3 }",
    )
    .await
    .unwrap();
    assert!(
        out.starts_with("a\t1\t{\"x\":2}\n{\n  \"n\": 3,\n  \"ok\": true\n}"),
        "{out}"
    );
    let out = script(&b.app, &b.chat.id, "return 1, 'two'").await.unwrap();
    assert_eq!(out, "[\n  1,\n  \"two\"\n]");
    let out = script(&b.app, &b.chat.id, "local x = 1").await.unwrap();
    assert_eq!(out, "(the script printed nothing and returned nothing)");
    let err = script(&b.app, &b.chat.id, "return print")
        .await
        .unwrap_err();
    assert!(
        err.contains("a function is neither an argument nor JSON"),
        "{err}"
    );
    // Seen live: a script cut a sentence by bytes and printed half a character. It
    // comes back whole, the broken byte a replacement — not the run lost.
    let out = script(
        &b.app,
        &b.chat.id,
        "local s = 'порт 7878' return s:sub(1, 5) .. ' ' .. #'привет'",
    )
    .await
    .unwrap();
    assert_eq!(out, "по\u{fffd} 12");
    // Lua's words for a script that does not parse.
    let err = script(&b.app, &b.chat.id, "local x = = 1")
        .await
        .unwrap_err();
    assert!(
        err.starts_with("the script does not parse: script:1:"),
        "{err}"
    );
}

#[tokio::test]
async fn a_tool_takes_a_table_and_the_rest_is_said_in_words() {
    let b = bed(store::MODE_PLAN).await;
    let err = script(
        &b.app,
        &b.chat.id,
        "return tools.memory_read('notes/ports.md')",
    )
    .await
    .unwrap_err();
    assert!(
        err.contains("`tools.memory_read{ … }` takes one table of named arguments"),
        "{err}"
    );
    let err = script(&b.app, &b.chat.id, "return tools.help('nope')")
        .await
        .unwrap_err();
    assert!(
        err.starts_with("no tool `nope` in this chat. There are: memory_list,"),
        "{err}"
    );
    let out = script(
            &b.app,
            &b.chat.id,
            "return type(tools.help('memory_read')) .. ' ' .. math.round(2.5) .. ' ' .. math.sign(-3) .. ' ' .. tostring(time.now() > 1700000000)",
        )
        .await
        .unwrap();
    assert_eq!(out, "string 3 -1 true");
    let long = format!("return 1 --{}", "x".repeat(70_000));
    let err = script(&b.app, &b.chat.id, &long).await.unwrap_err();
    assert!(
        err.starts_with("the script is 68 KB; the most one script may be is 64"),
        "{err}"
    );
}

/// A stand-in for an API, and a chat whose script may call it in act mode.
async fn api() -> (MockServer, Bed) {
    let b = bed(store::MODE_ACT).await;
    (MockServer::start().await, b)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_script_talks_to_an_api_with_request_and_json() {
    let (server, b) = api().await;
    Mock::given(method("GET"))
        .and(path("/alerts"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("Content-Type", "application/json")
                .insert_header("X-Set-Cookie", "a=1")
                .append_header("X-Set-Cookie", "b=2")
                .set_body_json(json!([{ "status": "firing", "labels": { "job": "api" } }])),
        )
        .expect(2)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/silence"))
        .and(body_partial_json(json!({ "matchers": ["job=api"] })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id": "s-7" })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/down"))
        .respond_with(ResponseTemplate::new(503).set_body_string("later\n"))
        .mount(&server)
        .await;
    let out = script(
            &b.app,
            &b.chat.id,
            &format!(
                r#"local r = http.request{{ url = "{server}/alerts" }}
print(r.status, r.headers["content-type"], r.headers["x-set-cookie"], #r.text)
local alerts = http.json{{ url = "{server}/alerts" }}
local s = http.json{{ url = "{server}/silence", method = "post", body = {{ matchers = {{ "job=api" }} }}, headers = {{ Authorization = "Bearer x" }} }}
local ok, err = pcall(http.json, {{ url = "{server}/down" }})
return table.concat({{ #alerts, alerts[1].labels.job, s.id, tostring(ok), tostring(err:find("HTTP 503: later", 1, true) ~= nil) }}, " ") "#,
                server = server.uri()
            ),
        )
        .await
        .unwrap();
    let body = serde_json::to_string(&json!([{ "status": "firing", "labels": { "job": "api" } }]))
        .unwrap();
    assert!(
        out.starts_with(&format!(
            "200\tapplication/json\ta=1, b=2\t{}\n",
            body.len()
        )),
        "{out}"
    );
    assert!(out.contains("1 api s-7 false true"), "{out}");
    assert!(out.contains("4 tool calls: http ×4"), "{out}");
}

#[tokio::test(flavor = "multi_thread")]
async fn http_writes_only_in_act_mode_and_its_arguments_are_checked() {
    let (server, b) = api().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_string("pong"))
        .mount(&server)
        .await;
    // In plan mode a script reads: GET and HEAD go, the rest is said to wait for act.
    let plan = {
        let mut plan = b.chat.clone();
        plan.mode = store::MODE_PLAN.to_string();
        b.app.store.write_chat(&plan, "").await.unwrap();
        ToolPolicy::of(&plan)
    };
    let got = b
            .app
            .tools
            .call(
                ctx(&b.app, &b.chat.id),
                &plan,
                NAME,
                json!({ "code": format!(r#"return http.request{{ url = "{}", method = "POST", body = "x" }}.status"#, server.uri()) }),
            )
            .await
            .unwrap_err();
    assert!(
        got.contains("`POST` is for act mode: this chat is in plan mode"),
        "{got}"
    );
    let got = script(
        &b.app,
        &b.chat.id,
        &format!(
            r#"return http.request{{ url = "{}", method = "get" }}.status"#,
            server.uri()
        ),
    )
    .await
    .unwrap();
    assert_eq!(got, "200\n\n— 1 tool call: http ×1");

    for (code, words) in [
        ("return http.request{}", "`url` is required"),
        ("return http.request{ method = 'GET' }", "`url` is required"),
        (
            r#"return http.request{ url = "x", headers = { 1 } }"#,
            "`headers` is a table of names and values",
        ),
        (
            r#"return http.request{ url = "http://127.0.0.1:9/", body = { 1 } }"#,
            "`body` is a string; to send JSON, use `http.json`",
        ),
        (
            r#"return http.request{ url = "http://127.0.0.1:9/", timeout = "soon" }"#,
            "`timeout` is a number of seconds",
        ),
        (
            r#"return http.request{ url = "http://127.0.0.1:9/", timeout = 0 }"#,
            "more than 0",
        ),
        (
            r#"return http.request{ url = "https://user:pass@example.com/" }"#,
            "no password",
        ),
        (
            r#"return http.json{ url = "https://example.com/", body = print }"#,
            "a function is neither an argument nor JSON",
        ),
    ] {
        let err = script(&b.app, &b.chat.id, code).await.unwrap_err();
        assert!(err.contains(words), "{code}: {err}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_that_is_not_json_says_so_with_its_status() {
    let (server, b) = api().await;
    Mock::given(path("/text"))
        .respond_with(ResponseTemplate::new(200).set_body_string("<html>not json</html>"))
        .mount(&server)
        .await;
    let err = script(
        &b.app,
        &b.chat.id,
        &format!(r#"return http.json{{ url = "{}/text" }}"#, server.uri()),
    )
    .await
    .unwrap_err();
    assert!(
        err.contains("HTTP 200 with a body that is not JSON: <html>not json</html>"),
        "{err}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_job_s_run_keeps_its_state_and_wakes_threads_with_inject() {
    let b = bed(store::MODE_ACT).await;
    let sent = Arc::new(std::sync::Mutex::new(Vec::new()));
    let inject: Inject = {
        let sent = sent.clone();
        Arc::new(move |args: InjectArgs| {
            let sent = sent.clone();
            Box::pin(async move {
                sent.lock().unwrap().push(args.clone());
                match args.text.as_str() {
                    "gone" => Err("no thread `01M8RVHNQA1QYYNERHG1329049`".to_string()),
                    "shut" => Ok(Injected::Closed),
                    _ => Ok(Injected::Queued),
                }
            })
        })
    };
    let run_it = |code: &'static str, state: Json| {
        let app = b.app.clone();
        let chat = b.chat.id.clone();
        let inject = inject.clone();
        async move {
            run_with(
                ctx(&app, &chat),
                code.to_string(),
                Extras {
                    state,
                    inject: Some(inject),
                },
            )
            .await
            .unwrap()
        }
    };

    // The memory from the last good run is `state` at the start, and comes back changed.
    let outcome = run_it(
        r#"table.insert(state.seen, "b") print("seen", #state.seen) return #state.seen"#,
        json!({ "seen": ["a"] }),
    )
    .await;
    assert_eq!(outcome.error, None);
    assert_eq!(outcome.state, Some(json!({ "seen": ["a", "b"] })));
    assert_eq!(outcome.injected, 0);

    // `inject` answers with how it went, a thread that is gone included — the script
    // decides what to make of it — and the count keeps only what was queued.
    let outcome = run_it(
            r#"local a = inject{ text = "one" }
local b = inject{ thread = "01M8RVHNQA1QYYNERHG1329049", chat = "01M8RJR12SK8949W10V93J134Z", text = "two" }
local c = inject{ text = "shut" }
return table.concat({ a, b, c, inject{ text = "gone" } }, " | ")"#,
            Json::Null,
        )
        .await;
    assert_eq!(outcome.error, None, "{outcome:?}");
    assert_eq!(
        outcome.output,
        "queued | queued | not injected: the thread is closed | no thread `01M8RVHNQA1QYYNERHG1329049`"
    );
    assert_eq!(outcome.injected, 2);
    {
        let sent = sent.lock().unwrap();
        assert_eq!(
            sent[1].thread.as_deref(),
            Some("01M8RVHNQA1QYYNERHG1329049")
        );
        assert_eq!(sent[1].chat.as_deref(), Some("01M8RJR12SK8949W10V93J134Z"));
    }

    // Ten is the most one run injects; an empty text is not an injection.
    let err = run_it(
        r#"for i = 1, 20 do inject{ text = "x" .. i } end"#,
        Json::Null,
    )
    .await
    .error
    .unwrap();
    assert!(err.contains("the script injected 10 times"), "{err}");
    let err = run_it(r#"return inject{ text = "  " }"#, Json::Null)
        .await
        .error
        .unwrap();
    assert!(err.contains("`text` is empty"), "{err}");

    // A run that fails keeps nothing: the next one sees the memory as it was.
    let outcome = run_it(r#"state.n = 1 error("half way")"#, json!({ "n": 0 })).await;
    assert!(
        outcome
            .error
            .as_deref()
            .is_some_and(|e| e.contains("half way"))
    );
    assert_eq!(outcome.state, None);
    // A memory that is not data is not kept either.
    let outcome = run_it("state.f = print", Json::Null).await;
    assert!(
        outcome
            .error
            .as_deref()
            .is_some_and(|e| e.contains("a function")),
        "{outcome:?}"
    );

    // In a turn there is no inject, and the state starts empty.
    let out = script(
        &b.app,
        &b.chat.id,
        "return type(inject) .. ' ' .. tostring(next(state) == nil)",
    )
    .await
    .unwrap();
    assert_eq!(out, "nil true");
}

#[tokio::test(flavor = "multi_thread")]
async fn every_http_call_leaves_a_trace_for_the_page() {
    let (server, b) = api().await;
    Mock::given(path("/ok"))
        .respond_with(ResponseTemplate::new(200).set_body_string("pong"))
        .mount(&server)
        .await;
    Mock::given(path("/no"))
        .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
        .mount(&server)
        .await;
    let (out, mut lines) = LiveOutput::channel();
    let mut c = ctx(&b.app, &b.chat.id);
    c.out = out;
    run(
        c,
        format!(
            r#"http.request{{ url = "{}/ok" }} pcall(http.json, {{ url = "{}/no" }})"#,
            server.uri(),
            server.uri()
        ),
    )
    .await
    .ok();
    let trace = {
        let mut all = Vec::new();
        while let Ok(line) = lines.try_recv() {
            all.push(line);
        }
        all
    };
    assert!(
        trace[0].starts_with("→ GET ") && trace[0].ends_with("/ok"),
        "{trace:?}"
    );
    assert!(
        trace[1].starts_with("← 200 in ") && trace[1].ends_with("4 B"),
        "{trace:?}"
    );
    assert!(
        trace[2].ends_with("/no") && trace[3].starts_with("← 500 in "),
        "{trace:?}"
    );
}

#[test]
fn a_script_is_checked_before_it_is_scheduled() {
    assert!(check("return 1").is_ok());
    assert!(check("  ").unwrap_err().contains("empty"));
    assert_eq!(
        check("local x = = 1").unwrap_err(),
        "the script does not parse: script:1: unexpected symbol near '='"
    );
    // Parsing is not running: nothing here is asked of anyone.
    assert!(check("return tools.memory_read{ path = 'nope.md' }").is_ok());
}
