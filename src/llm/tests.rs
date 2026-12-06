use super::*;
use futures::stream::iter;
use std::sync::Arc;

fn sse_stream(
    chunks: &'static [&'static str],
) -> Decoded<impl Stream<Item = Result<bytes::Bytes, std::io::Error>>> {
    Decoded {
        sse: Sse::new(iter(
            chunks
                .iter()
                .map(|c| Ok(bytes::Bytes::from_static(c.as_bytes()))),
        )),
        queue: Default::default(),
        done: false,
    }
}

fn mock_request(messages: Vec<Msg>) -> CompletionRequest {
    CompletionRequest {
        model: "mock:chat".into(),
        messages,
        tools: vec![
            json!({ "type": "function", "function": { "name": "memory_list" } }),
            json!({ "type": "function", "function": { "name": "memory_write" } }),
        ],
        max_tokens: 512,
        temperature: 0.0,
        params: BTreeMap::new(),
        session: None,
    }
}

/// A local OpenAI-compatible server that remembers the one request it was sent.
async fn recording_server(
    seen: Arc<std::sync::Mutex<Option<(axum::http::HeaderMap, Value)>>>,
) -> String {
    let router = axum::Router::new().route(
            "/v1/chat/completions",
            axum::routing::post(move |headers: axum::http::HeaderMap, axum::Json(body): axum::Json<Value>| {
                *seen.lock().unwrap() = Some((headers, body));
                const REPLY: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
                async move { ([(axum::http::header::CONTENT_TYPE, "text/event-stream")], REPLY) }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    base
}

#[tokio::test]
async fn request_carries_the_key_and_the_conversation() {
    let seen = Arc::new(std::sync::Mutex::new(None));
    let base = recording_server(seen.clone()).await;
    let provider = HttpProvider::new(base, Some("sk-1".into()), reqwest::Client::new());
    let req = CompletionRequest {
        model: "m".into(),
        messages: vec![Msg::User("hi".into())],
        tools: vec![],
        max_tokens: 100,
        temperature: 0.6,
        params: BTreeMap::new(),
        session: Some("01HXYZ-._ bad chars é".into()),
    };
    let (text, _, reason, _) = gather(provider.stream(req).await.unwrap()).await.unwrap();
    assert_eq!((text.as_str(), reason.as_deref()), ("hi", Some("stop")));

    let (headers, body) = seen.lock().unwrap().take().unwrap();
    let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    assert_eq!(header("authorization"), Some("Bearer sk-1"));
    assert_eq!(header("x-session-id"), Some("01HXYZ-._badchars"));
    assert_eq!(body["temperature"], 0.6);
    assert_eq!(body["stream"], true);
}

#[tokio::test]
async fn request_without_a_key_or_conversation_sends_neither() {
    let seen = Arc::new(std::sync::Mutex::new(None));
    let base = recording_server(seen.clone()).await;
    let provider = HttpProvider::new(base, None, reqwest::Client::new());
    let mut req = mock_request(vec![Msg::User("hi".into())]);
    req.session = Some(" /// ".into());
    provider
        .stream(req)
        .await
        .unwrap()
        .collect::<Vec<_>>()
        .await;
    let (headers, _) = seen.lock().unwrap().take().unwrap();
    assert!(headers.get("authorization").is_none());
    assert!(headers.get("x-session-id").is_none());
}

async fn summarize(messages: Vec<Msg>) -> Vec<String> {
    let items: Vec<StreamItem> = MockProvider
        .stream(mock_request(messages))
        .await
        .unwrap()
        .map(Result::unwrap)
        .collect()
        .await;
    items
        .iter()
        .map(|i| match i {
            StreamItem::Reasoning(s) => format!("R:{s}"),
            StreamItem::Content(s) => format!("C:{s}"),
            StreamItem::ToolStart { index, id, name } => format!("S:{index}:{id}:{name}"),
            StreamItem::ToolArgs { index, args } => format!("A:{index}:{args}"),
            StreamItem::Finished { reason, usage } => {
                format!("F:{reason:?}:{:?}", usage.input_tokens)
            }
        })
        .collect()
}

#[tokio::test]
async fn decodes_openai_stream_with_tools_and_usage() {
    static CHUNKS: [&str; 10] = [
        "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\",\"reasoning_content\":\"Let me \"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"think.\"}}]}\r\n\r\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"Checking\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\" now.\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"memory_read\",\"arguments\":\"{\\\"path\\\":\"}}]}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"a.md\\\"}\"}}]}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":5}}\n\n",
        "data: [DONE]\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"ignored after DONE\"}}]}\n\n",
    ];
    let items: Vec<StreamItem> = sse_stream(&CHUNKS).map(Result::unwrap).collect().await;
    let summary: Vec<String> = items
        .iter()
        .map(|i| match i {
            StreamItem::Reasoning(s) => format!("R:{s}"),
            StreamItem::Content(s) => format!("C:{s}"),
            StreamItem::ToolStart { index, id, name } => format!("S:{index}:{id}:{name}"),
            StreamItem::ToolArgs { index, args } => format!("A:{index}:{args}"),
            StreamItem::Finished { reason, usage } => {
                format!("F:{reason:?}:{:?}", usage.input_tokens)
            }
        })
        .collect();
    assert_eq!(
        summary,
        vec![
            "R:Let me ".to_string(),
            "R:think.".into(),
            "C:Checking".into(),
            "C: now.".into(),
            "S:0:call_1:memory_read".into(),
            "A:0:{\"path\":".into(),
            "A:0:\"a.md\"}".into(),
            "F:Some(\"tool_calls\"):None".into(),
            "F:None:Some(10)".into(),
        ]
    );
}

#[tokio::test]
async fn handles_reasoning_alias_and_split_chunks() {
    static CHUNKS: [&str; 2] = [
        "data: {\"choices\":[{\"delta\":{\"reasoning\":\"r1\"}}]}\n\ndata: {\"choices\":[{\"delta\":",
        "{\"reasoning_content\":\"r2\"}}]}",
    ];
    let (content, reasoning, reason, _) = gather(Box::pin(sse_stream(&CHUNKS))).await.unwrap();
    assert_eq!(reasoning, "r1r2");
    assert!(content.is_empty());
    assert_eq!(reason, None);
}

#[tokio::test]
async fn stream_error_is_surfaced() {
    let broken = Decoded {
        sse: Sse::new(iter(vec![Err::<bytes::Bytes, _>(std::io::Error::other(
            "boom",
        ))])),
        queue: Default::default(),
        done: false,
    };
    let err = gather(Box::pin(broken)).await.unwrap_err();
    assert!(err.message.contains("boom"));
}

#[test]
fn request_body_applies_params() {
    let req = CompletionRequest {
        model: "m".into(),
        messages: vec![Msg::User("hi".into())],
        tools: vec![json!({ "type": "function", "function": { "name": "t" } })],
        max_tokens: 99,
        temperature: 0.1,
        params: BTreeMap::from([
            ("stream_options".to_string(), Value::Null),
            ("top_p".to_string(), json!(0.9)),
            ("think".to_string(), json!(true)),
        ]),
        session: None,
    };
    let body = req.body();
    assert!(
        body.get("stream_options").is_none(),
        "null removes the field"
    );
    assert_eq!(body["top_p"], 0.9);
    assert_eq!(body["think"], true);
    assert_eq!(body["tool_choice"], "auto");
    assert_eq!(body["messages"][0]["role"], "user");
}

#[test]
fn args_are_always_a_json_object_on_the_wire() {
    assert_eq!(clean_args(""), "{}");
    assert_eq!(clean_args(" {\"a\":1} "), "{\"a\":1}");
    assert!(clean_args("not json").starts_with("{\"_raw\""));
    assert!(clean_args("[1,2]").starts_with("{\"_raw\""));
}

#[tokio::test]
async fn mock_runs_a_two_step_tool_loop() {
    let ask = || vec![Msg::User("How is prod-1?".into())];
    let first = summarize(ask()).await;
    assert!(
        first.iter().any(|s| s.contains("prod-1")),
        "mock reasons about the question"
    );
    assert!(first.iter().any(|s| s == "S:0:call_mock_1:memory_list"));
    assert_eq!(first.iter().filter(|s| s.starts_with('F')).count(), 2);

    let after_list = vec![
        Msg::User("How is prod-1?".into()),
        Msg::Assistant {
            content: String::new(),
            reasoning: None,
            tool_calls: vec![ToolCall {
                id: "call_mock_1".into(),
                name: "memory_list".into(),
                args: "{}".into(),
            }],
        },
        Msg::Tool {
            call_id: "call_mock_1".into(),
            content: "3 files".into(),
        },
    ];
    let second = summarize(after_list).await;
    assert!(second.iter().any(|s| s == "S:0:call_mock_2:memory_write"));

    let after_write = vec![
        Msg::User("How is prod-1?".into()),
        Msg::Assistant {
            content: String::new(),
            reasoning: None,
            tool_calls: vec![ToolCall {
                id: "call_mock_1".into(),
                name: "memory_list".into(),
                args: "{}".into(),
            }],
        },
        Msg::Tool {
            call_id: "call_mock_1".into(),
            content: "3 files".into(),
        },
        Msg::Assistant {
            content: String::new(),
            reasoning: None,
            tool_calls: vec![ToolCall {
                id: "call_mock_2".into(),
                name: "memory_write".into(),
                args: "{}".into(),
            }],
        },
        Msg::Tool {
            call_id: "call_mock_2".into(),
            content: "Wrote 40 bytes".into(),
        },
    ];
    let final_items = summarize(after_write.clone()).await;
    assert!(final_items.iter().any(|s| s == "F:Some(\"stop\"):None"));
    let (content, _, reason, usage) = gather(
        MockProvider
            .stream(mock_request(after_write))
            .await
            .unwrap(),
    )
    .await
    .unwrap();
    assert!(content.contains("mock provider"));
    assert_eq!(reason.as_deref(), Some("stop"));
    assert_eq!(usage.input_tokens, Some(512));
    assert_eq!(MockProvider.models().await.unwrap(), vec!["mock:chat"]);
}

#[test]
fn speaking_splits_into_small_chunks() {
    let items = speaking("abcdef".into(), Part::Content);
    assert_eq!(items.len(), 1);
    assert!(matches!(items[0].0, StreamItem::Content(_)));
}
