//! The streaming state machine of one model call: parts opened on disk as they start,
//! deltas flushed at a tick, tool arguments gathered until the call is whole, and the
//! block sealed when the model is done.

use super::turn::{build_context, notice, phase, policy, sweep};
use super::*;

/// How often the in-memory text is flushed into the file while streaming.
const FLUSH_EVERY: Duration = Duration::from_millis(40);

pub(super) enum Stop {
    Done,
    Cancelled,
    Failed(String),
}

pub(super) struct StepResult {
    pub(super) calls: Vec<ToolCall>,
    pub(super) stop: Stop,
}

/// In-memory and on-disk state of the assistant block being streamed, kept in lockstep.
pub(super) struct StreamState<'a> {
    h: &'a ThreadHandle,
    w: &'a mut Writer,
    /// Secret values are kept off the page and out of the file as the text streams.
    masker: Arc<crate::secrets::Masker>,
    /// One per part: what is held back until no secret can straddle the end of it.
    holds: Vec<crate::secrets::HoldBack>,
    seq: u64,
    /// server tool-call index → index of the part in the block
    tool_map: Vec<(usize, usize)>,
    /// part whose marker is the last thing written to the file
    disk_open: Option<usize>,
    /// when that part started, for its duration
    opened_at: Option<Instant>,
    disk_written: Vec<usize>,
}

/// A provider promises ids unique within one reply; a thread keeps every reply. An id that
/// another part of this thread already holds gets a suffix, so `Manifest::call_seq` finds this
/// call's own artifact. `(skip_block, skip_part)` is the part being named now: it may already
/// carry the id, because a server may repeat the id on every chunk of one call.
fn call_id_taken(inner: &Inner, id: &str, skip_block: usize, skip_part: usize) -> bool {
    inner.blocks.iter().enumerate().any(|(bi, b)| {
        b.parts.iter().enumerate().any(|(pi, p)| {
            !(bi == skip_block && pi == skip_part) && p.call.as_ref().is_some_and(|c| c.id == id)
        })
    })
}

impl<'a> StreamState<'a> {
    fn part_count(&self) -> usize {
        self.h.lock().blocks.last().map_or(0, |b| b.parts.len())
    }

    fn push_part(&mut self, part: Part, tool_index: Option<usize>) -> usize {
        let mut inner = self.h.lock();
        let idx = inner.blocks.last().map_or(0, |b| b.parts.len());
        while self.holds.len() <= idx {
            self.holds
                .push(crate::secrets::HoldBack::new(self.masker.clone()));
        }
        let api = part.to_api();
        inner
            .blocks
            .last_mut()
            .expect("streaming block exists")
            .parts
            .push(part);
        if let Some(i) = tool_index {
            self.tool_map.push((i, idx));
        }
        emit(
            &mut inner,
            "part_start",
            json!({ "seq": self.seq, "part": idx, "part_data": api }),
        );
        idx
    }

    /// The part to append text/reasoning to: the one still open if it has the same kind.
    fn text_part(&mut self, kind: PartKind) -> usize {
        let reuse = match self.disk_open {
            Some(i) => {
                self.h
                    .lock()
                    .blocks
                    .last()
                    .expect("streaming block exists")
                    .parts[i]
                    .kind
                    == kind
            }
            None => false,
        };
        if reuse {
            return self.disk_open.unwrap_or(0);
        }
        self.push_part(
            Part {
                kind,
                text: String::new(),
                call: None,
                ms: None,
            },
            None,
        )
    }

    fn tool_part(&mut self, server_index: usize) -> usize {
        if let Some((_, part)) = self.tool_map.iter().find(|(i, _)| *i == server_index) {
            return *part;
        }
        self.push_part(
            Part {
                kind: PartKind::Tool,
                text: String::new(),
                call: Some(Call {
                    id: String::new(),
                    name: String::new(),
                }),
                ms: None,
            },
            Some(server_index),
        )
    }

    fn update_call(&mut self, part: usize, id: &str, name: &str) {
        let mut inner = self.h.lock();
        let fresh = if id.is_empty() {
            None
        } else if call_id_taken(&inner, id, inner.blocks.len() - 1, part) {
            Some(format!("{id}-{}", ids::random(6)))
        } else {
            Some(id.to_string())
        };
        let call = inner
            .blocks
            .last_mut()
            .expect("streaming block exists")
            .parts[part]
            .call
            .as_mut()
            .expect("tool part carries a call");
        if let Some(id) = fresh {
            call.id = id;
        }
        if !name.is_empty() {
            call.name = name.to_string();
        }
    }

    /// Make sure the part's marker is the last line in the file.
    fn open_on_disk(&mut self, part: usize) {
        if self.disk_open == Some(part) {
            return;
        }
        self.close_on_disk();
        let mut inner = self.h.lock();
        let (label, attrs) = {
            let p = &mut inner
                .blocks
                .last_mut()
                .expect("streaming block exists")
                .parts[part];
            if p.kind == PartKind::Tool {
                let call = p.call.as_mut().expect("tool part carries a call");
                if call.id.is_empty() {
                    call.id = format!("call_{}", ids::random(12));
                }
                (
                    p.kind.label(),
                    Some(json!({ "id": call.id, "name": call.name })),
                )
            } else {
                (p.kind.label(), None)
            }
        };
        drop(inner);
        self.w.part_begin(label, attrs.as_ref());
        self.disk_open = Some(part);
        self.opened_at = Some(Instant::now());
        self.disk_written.push(part);
    }

    fn close_on_disk(&mut self) {
        let Some(part) = self.disk_open.take() else {
            return;
        };
        let ms = self
            .opened_at
            .take()
            .map(|t| t.elapsed().as_millis() as u64);
        let rest = self.holds[part].flush();
        self.publish_delta(part, &rest);
        let mut inner = self.h.lock();
        let p = &mut inner
            .blocks
            .last_mut()
            .expect("streaming block exists")
            .parts[part];
        p.ms = ms;
        let label = p.kind.label();
        let mut event = json!({ "seq": self.seq, "part": part, "ms": ms });
        if p.kind == PartKind::Tool {
            // The UI needs the parsed call now; block_end waits for all its results.
            event["part_data"] = p.to_api();
        }
        emit(&mut inner, "part_end", event);
        self.w
            .part_end(label, ms.map(|ms| json!({ "ms": ms })).as_ref());
    }

    fn delta(&mut self, part: usize, text: &str) {
        self.open_on_disk(part);
        let safe = self.holds[part].push(text);
        self.publish_delta(part, &safe);
    }

    // A reconnect must see exactly the prefix already released by the secret filter.
    fn publish_delta(&mut self, part: usize, safe: &str) {
        if safe.is_empty() {
            return;
        }
        let mut inner = self.h.lock();
        inner
            .blocks
            .last_mut()
            .expect("streaming block exists")
            .parts[part]
            .text
            .push_str(safe);
        emit(
            &mut inner,
            "delta",
            json!({ "seq": self.seq, "part": part, "text": safe }),
        );
        self.w.push(safe);
    }

    /// Write markers for parts that never got content, close the open one, end the block.
    fn seal(&mut self, end_attrs: Option<&Value>) {
        for part in 0..self.part_count() {
            if !self.disk_written.contains(&part) {
                self.open_on_disk(part);
            }
        }
        self.close_on_disk();
        self.w.end(end_attrs);
    }
}

/// One model call: stream the assistant block into memory, the file and the event
/// stream at once, and return the tool calls it ended with.
pub(super) async fn stream_step(
    app: &Arc<App>,
    h: &Arc<ThreadHandle>,
    model: &dyn ChatModel,
    provider: &Provider,
    cancel: &CancellationToken,
) -> Result<StepResult, AppError> {
    let built = match build_context(app, h, model, provider).await {
        Ok(built) => built,
        Err(e) => {
            notice(
                app,
                h,
                "error",
                &format!("Cannot prepare the model context: {e}"),
            )
            .await?;
            return Ok(StepResult {
                calls: vec![],
                stop: Stop::Failed(e),
            });
        }
    };
    // The model has just been given the context as it is; from here on, memory keeps
    // the masked version, and so does every later call, the page and the file.
    sweep(h, app.masker(&h.chat_id).await);
    phase(app, h, "generating");
    let policy = policy(app, &h.chat_id).await;
    let req = CompletionRequest {
        model: provider.model.clone(),
        messages: built.messages,
        tools: app.tools.specs_for(&policy),
        max_tokens: provider.max_output_tokens,
        temperature: provider.temperature,
        params: provider.extra_body.clone(),
        session: Some(h.id.clone()),
    };
    if built.over_budget {
        tracing::debug!(thread = %h.id, tokens = built.tokens, window_from = built.window_from, "context over budget, sent as is");
    }
    // One line per model call: a fingerprint of every section of the prompt. When the usage
    // says `cached` fell and these hold, the server forgot the prefix. When one of them moves,
    // this line names the section the service itself changed.
    {
        // Serialise every message once: `seen` fingerprints the very strings `refs` reports.
        let serialised: Vec<String> = req
            .messages
            .iter()
            .map(|m| m.to_json().to_string())
            .collect();
        let refs: Vec<&str> = serialised.iter().map(String::as_str).collect();
        let tools: Vec<String> = req.tools.iter().map(serde_json::Value::to_string).collect();
        // The volatile block and the clock trail only on a prefix-cache provider; a frozen head
        // trails nothing, so the whole tail is wire.
        let tail = if provider.volatile_tail {
            refs.len().saturating_sub(2)
        } else {
            refs.len()
        };
        let cut = 2.min(tail);
        let seen: Vec<Fingerprint> = refs
            .iter()
            .zip(&req.messages)
            .map(|(r, m)| (fnv64(&[*r]), role_of(m)))
            .collect();
        let (shared, first_diff) = {
            let mut table = last_seen().lock().unwrap_or_else(|e| e.into_inner());
            match table.insert(h.id.clone(), seen.clone()) {
                Some(prev) => {
                    let n = common_prefix(&prev, &seen);
                    let at = if n < prev.len() || n < seen.len() {
                        let was = prev.get(n).map_or("-", |p| p.1);
                        let now = seen.get(n).map_or("-", |p| p.1);
                        format!("{n}: {was} -> {now}")
                    } else {
                        "-".into()
                    };
                    (n, at)
                }
                None => (0, "-".into()),
            }
        };
        tracing::info!(
            thread = %h.id,
            model = %req.model,
            shared_with_last = shared,
            first_change = %first_diff,
            msgs = refs.len(),
            tokens = built.tokens,
            window_from = built.window_from,
            tools = %fnv(&tools.iter().map(String::as_str).collect::<Vec<_>>()),
            head = %fnv(&[refs.first().copied().unwrap_or("")]),
            digest = %fnv(&[refs.get(1).copied().unwrap_or("")]),
            wire = %fnv(&refs[cut..tail]),
            "prompt prefix"
        );
    }
    let mut stream = match model.stream(req).await {
        Ok(stream) => stream,
        Err(e) => {
            notice(
                app,
                h,
                "error",
                &format!("Model request failed: {}", e.message),
            )
            .await?;
            return Ok(StepResult {
                calls: vec![],
                stop: Stop::Failed(e.message),
            });
        }
    };

    let started = Instant::now();
    let mut w = h.writer.lock().await;
    let seq = h.next_seq();
    let block = Block::assistant(seq, ids::now_rfc3339(), &provider.model);
    {
        let mut inner = h.lock();
        inner.blocks.push(block.clone());
        inner.meta.updated = block.ts.clone();
        emit(&mut inner, "block_start", block.to_api());
    }
    w.begin(&block);

    let mut st = StreamState {
        h: h.as_ref(),
        w: &mut w,
        masker: app.masker(&h.chat_id).await,
        holds: Vec::new(),
        seq,
        tool_map: Vec::new(),
        disk_open: None,
        opened_at: None,
        disk_written: Vec::new(),
    };
    let mut finish: Option<Option<String>> = None;
    let mut usage = Usage::default();
    let mut failure: Option<LlmError> = None;
    let mut cancelled = false;
    let mut tick = tokio::time::interval(FLUSH_EVERY);

    loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => { cancelled = true; break; }
            _ = tick.tick() => { st.w.flush().await?; }
            item = stream.next() => {
                let item = match item {
                    None => break,
                    Some(Err(e)) => { failure = Some(e); break; }
                    Some(Ok(item)) => item,
                };
                match item {
                    StreamItem::Reasoning(text) => { let part = st.text_part(PartKind::Thinking); st.delta(part, &text); }
                    StreamItem::Content(text) => { let part = st.text_part(PartKind::Text); st.delta(part, &text); }
                    StreamItem::ToolStart { index, id, name } => match st.tool_map.iter().find(|(i, _)| *i == index) {
                        Some((_, part)) => st.update_call(*part, &id, &name),
                        None => { st.push_part(Part { kind: PartKind::Tool, text: String::new(), call: Some(Call { id, name }), ms: None }, Some(index)); }
                    },
                    StreamItem::ToolArgs { index, args } => { let part = st.tool_part(index); st.delta(part, &args); }
                    StreamItem::Finished { reason: Some(r), usage: u } => { finish = Some(Some(r)); usage.merge(u); }
                    StreamItem::Finished { reason: None, usage: u } => usage.merge(u),
                }
            }
        }
    }

    // Everything about the reply is known now, so it all travels on the `end` marker.
    let end_attrs = {
        let stop = if cancelled {
            "stopped"
        } else if failure.is_some() {
            "error"
        } else {
            finish.as_ref().and_then(Option::as_deref).unwrap_or("stop")
        };
        let mut attrs = json!({ "stop": stop, "ms": started.elapsed().as_millis() as u64 });
        if usage.input_tokens.is_some() || usage.output_tokens.is_some() {
            attrs["usage"] = usage.to_json();
        }
        attrs
    };
    st.seal(Some(&end_attrs));
    drop(st);
    w.sync().await?;
    drop(w);

    // Finalise the block in memory before anything reads it: the wire renderer decides
    // on `stop`, which only now is set. A text-only reply is complete here and gets its
    // wire entry at once; a reply with tool calls is complete on disk but its wire
    // entry waits for `run_tools`, when the manifest holds those calls.
    let (calls, block, with_calls) = {
        let mut inner = h.lock();
        let b = inner.blocks.last_mut().expect("streaming block exists");
        b.complete = true;
        for (key, value) in end_attrs.as_object().into_iter().flatten() {
            b.attrs.insert(key.clone(), value.clone());
        }
        let calls: Vec<ToolCall> = b
            .tool_calls()
            .into_iter()
            .map(|(c, args)| ToolCall {
                id: c.id,
                name: c.name,
                args,
            })
            .collect();
        let with_calls = !calls.is_empty();
        (
            calls,
            inner.blocks.last().expect("streaming block exists").clone(),
            with_calls,
        )
    };
    if !with_calls {
        let masker = app.masker(&h.chat_id).await;
        let manifest = h.lock().artifacts.clone();
        let wctx = crate::wire::WireCtx {
            thread_id: &h.id,
            artifacts: &manifest,
        };
        let msg = crate::wire::assistant(&block, &masker, &wctx);
        super::turn::deliver::commit(h, &[], &[(block.seq, msg)]).await?;
    }

    let stop = match (cancelled, failure) {
        (true, _) => Stop::Cancelled,
        (false, Some(e)) => Stop::Failed(e.message),
        (false, None) => Stop::Done,
    };
    Ok(StepResult { calls, stop })
}

/// FNV-1a over a list of parts, as 16 hex digits. Only job: tell whether two consecutive
/// requests of one thread carry the same section, so a section boundary that moved is visible
/// in the journal without keeping prompt text in the log.
fn fnv64(parts: &[&str]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for part in parts {
        for b in part.as_bytes() {
            h ^= u64::from(*b);
            h = h.wrapping_mul(0x100_0000_01b3);
        }
        // A separator per part, so "ab" and "a","b" cannot collide.
        h ^= 0x1f;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    h
}

fn fnv(parts: &[&str]) -> String {
    format!("{:#018x}", fnv64(parts))
}

fn role_of(m: &Msg) -> &'static str {
    match m {
        Msg::System(_) => "system",
        Msg::User(_) => "user",
        Msg::Assistant { .. } => "assistant",
        Msg::Tool { .. } => "tool",
    }
}

/// How many leading messages two requests of one thread share. The wire log is append-only, so
/// this is the messages the server already has tokenized: anything the pair does not share is a
/// rewrite of something already sent, and a rewrite is where the prefix cache ends.
fn common_prefix(a: &[Fingerprint], b: &[Fingerprint]) -> usize {
    a.iter().zip(b).take_while(|(x, y)| x.0 == y.0).count()
}

/// The last request of each thread, as per-message fingerprints and roles. Diagnostics only:
/// it exists to answer "did the service resend the same history?" from the journal.
type Fingerprint = (u64, &'static str);

fn last_seen() -> &'static std::sync::Mutex<std::collections::HashMap<String, Vec<Fingerprint>>> {
    static TABLE: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, Vec<Fingerprint>>>,
    > = std::sync::OnceLock::new();
    TABLE.get_or_init(Default::default)
}

#[cfg(test)]
mod tests {
    use super::{Inner, call_id_taken, common_prefix, fnv};
    use crate::{
        store::{IDLE, ThreadMeta},
        transcript::{Block, Call, Part, PartKind},
    };
    use tokio::sync::broadcast;

    #[tokio::test]
    async fn a_live_call_has_one_masked_prefix_and_is_readable_before_execution() {
        let dir = tempfile::tempdir().unwrap();
        let app = crate::engine::App::for_tests_with_key(
            dir.path(),
            Some(dir.path().join("secrets.key")),
        )
        .await;
        let chat = app
            .store
            .create_chat_with("s", "default", crate::store::MODE_ACT, vec![])
            .await
            .unwrap();
        app.secrets(&chat.id)
            .await
            .unwrap()
            .write("demo", b"fake-test-token", None, false)
            .await
            .unwrap();
        app.secrets_changed(&chat.id).await;
        let h = app.create_thread(&chat.id, None).await.unwrap();
        let mut events = h.subscribe();
        let mut w = h.writer.lock().await;
        let block = Block::assistant(1, crate::ids::now_rfc3339(), "mock");
        w.begin(&block);
        h.lock().blocks.push(block);
        let mut st = super::StreamState {
            h: &h,
            w: &mut w,
            masker: app.masker(&chat.id).await,
            seq: 1,
            holds: vec![],
            tool_map: vec![],
            disk_open: None,
            opened_at: None,
            disk_written: vec![],
        };
        let i = st.tool_part(0);
        st.update_call(i, "c1", "container_exec");
        st.delta(
            i,
            r#"{"name":"ubuntu","script":"echo hello; echo fake-test-"#,
        );
        let mut shown = String::new();
        while let Ok(event) = events.try_recv() {
            if event.kind == "delta" {
                shown.push_str(event.data["text"].as_str().unwrap());
            }
        }
        assert!(!shown.is_empty() && !shown.contains("fake"));
        assert_eq!(h.snapshot().0["blocks"][0]["parts"][0]["args"], shown);
        st.delta(i, r#"token"}"#);
        st.seal(None);
        let mut end = None;
        while let Ok(event) = events.try_recv() {
            match event.kind {
                "delta" => shown.push_str(event.data["text"].as_str().unwrap()),
                "part_end" => end = Some(event.data),
                other => panic!("unexpected event: {other}"),
            }
        }
        let part = &end.unwrap()["part_data"];
        assert_eq!(part["args"], shown);
        assert_eq!(part["id"], "c1");
        assert_eq!(part["input"]["script"], "echo hello; echo ‹secret:demo›");
        assert_eq!(*part, h.snapshot().0["blocks"][0]["parts"][0]);
        assert!(h.lock().wire.is_empty());
    }

    #[test]
    fn a_fingerprint_tracks_every_part_and_its_order() {
        assert_eq!(fnv(&["tools", "prompt"]), fnv(&["tools", "prompt"]));
        assert_ne!(fnv(&["tools", "prompt"]), fnv(&["tools", "prompU"]));
        assert_ne!(fnv(&["ab"]), fnv(&["a", "b"]), "parts ran together");
        assert_ne!(fnv(&["a", "b"]), fnv(&["b", "a"]));
    }

    #[test]
    fn the_shared_prefix_stops_at_the_first_message_that_changed() {
        let a = [(1u64, "system"), (2, "user"), (3, "assistant")];
        let same = [(1u64, "system"), (2, "user"), (3, "assistant")];
        assert_eq!(common_prefix(&a, &same), 3);
        let rewritten = [(1u64, "system"), (9, "user"), (3, "assistant")];
        assert_eq!(common_prefix(&a, &rewritten), 1);
    }

    /// The thread holds `call_0` in its last block, at part 0.
    #[test]
    fn an_id_the_thread_already_holds_is_taken_and_the_part_naming_it_is_not() {
        let (tx, _) = broadcast::channel(1);
        let mut b = Block::assistant(2, "2026-01-01T00:00:00Z", "mock");
        b.parts.push(Part {
            kind: PartKind::Tool,
            text: String::new(),
            call: Some(Call {
                id: "call_0".into(),
                name: "memory_list".into(),
            }),
            ms: None,
        });
        let inner = Inner {
            n: 0,
            meta: ThreadMeta {
                id: "t1".into(),
                chat: "c1".into(),
                title: String::new(),
                status: IDLE.into(),
                created: String::new(),
                updated: String::new(),
                digest_upto: 0,
                digest_w: 0,
                last_error: None,
                waiting_for_user: None,
                provider: "mock".into(),
            },
            blocks: vec![Block::user(1, "2026-01-01T00:00:00Z", "one"), b],
            queue: Vec::new().into(),
            cancel: None,
            stop_reason: None,
            phase: None,
            tx,
            artifacts: crate::artifacts::Manifest::fresh(),
            wire: vec![],
            poisoned: false,
            compact_requested: false,
            frozen_head: None,
        };

        // part 1 of the last block is a different call: `call_0` is already spoken for.
        assert!(call_id_taken(&inner, "call_0", 1, 1));
        // part 0 is the very part being named: it may already carry its own id.
        assert!(!call_id_taken(&inner, "call_0", 1, 0));
        // an id nobody holds is free.
        assert!(!call_id_taken(&inner, "call_1", 1, 1));
    }
}
