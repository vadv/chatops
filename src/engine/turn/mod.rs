//! One turn of a thread: a detached task that delivers what is queued, builds the
//! context, streams the model's answer into the transcript, runs the tools it calls and
//! folds the oldest turns into the digest. The file is the truth; the events are a view.

use super::*;
use compact::{compact, fold_requested};
use stream::{Stop, stream_step};

pub(crate) fn kick(app: Arc<App>, h: Arc<ThreadHandle>) {
    tokio::spawn(async move {
        let _permit = h.gate.lock().await;
        if h.status() == CLOSED {
            return;
        }
        // Notify once, when the queue has really run out. A Done followed by another queued
        // message is not the end of the agent's work from the operator's point of view.
        let mut completed = None;
        loop {
            // Everything waiting starts one turn together. Taking one at a time meant
            // that a thread coming back after a restart with three undelivered messages
            // asked the model three separate questions.
            let items = take_pending(h.as_ref());
            if items.is_empty() {
                break;
            }
            if let Err(error) = deliver(&app, &h, items).await {
                completed = Some(crate::notifications::Completion::Failed(error.message));
                // The write that failed may have poisoned the handle; evict it here, as
                // `run_turn` would have at its end.
                evict_if_poisoned(&app, &h);
                break;
            }
            match run_turn(&app, &h).await {
                Outcome::Done => {
                    completed = Some(crate::notifications::Completion::Finished);
                }
                Outcome::Waiting(question) => {
                    completed = Some(crate::notifications::Completion::Waiting(question));
                    // Continue: an answer that arrived during the tool call takes precedence.
                }
                // A message that cut the turn short takes the floor right after the cut
                // it caused. A plain stop leaves the rest waiting, as before.
                Outcome::Stopped(StopReason::Interrupt) => completed = None,
                Outcome::Stopped(StopReason::User) => {
                    completed = None;
                    break;
                }
                Outcome::Failed(error) => {
                    completed = Some(crate::notifications::Completion::Failed(error));
                    break;
                }
            }
        }
        app.bus
            .send(json!({ "type": "thread", "data": h.meta_api() }));
        if h.status() != CLOSED
            && let Some(completion) = completed
        {
            app.notifications.completed(h.meta(), completion);
        }
    });
}

enum Outcome {
    /// The model gave a final answer; carry on with whatever is queued.
    Done,
    /// The model explicitly asked for missing input. A queued answer may already be waiting,
    /// so the outer loop gets to look before it tells anyone.
    Waiting(crate::store::PendingQuestion),
    Stopped(StopReason),

    Failed(String),
}

/// Say why the turn ended, and hand the reason back to the loop that decides
/// whether anything runs next.
async fn stop_outcome(app: &Arc<App>, h: &Arc<ThreadHandle>) -> Outcome {
    let reason = h.take_stop_reason().unwrap_or(StopReason::User);
    // An assistant sealed with tool calls whose tools never ran gets its placeholders
    // first, so the wire log stays paired; the notice follows them.
    if let Err(e) = calls::finish_abandoned(app, h, "the turn was stopped").await {
        tracing::warn!(thread = %h.id, error = %e.message, "could not finish the abandoned assistant");
    }
    // A distinct code, not just distinct words: the transcript, the UI and the tests
    // all key off it, and an interrupt that reported "stopped" was indistinguishable
    // from the operator pressing Stop.
    let (code, text) = match reason {
        StopReason::User => ("stopped", "Stopped by user."),
        StopReason::Interrupt => ("cut", "Turn cut short for a new message."),
    };
    notice(app, h, code, text).await.ok();
    Outcome::Stopped(reason)
}

async fn run_turn(app: &Arc<App>, h: &Arc<ThreadHandle>) -> Outcome {
    let cancel = CancellationToken::new();
    let answered = {
        let mut inner = h.lock();
        inner.cancel = Some(cancel.clone());
        inner.meta.status = RUNNING.into();
        inner.meta.last_error = None;
        // A typed, queued, injected or interrupt answer clears the same pending state as a
        // button. Tell every notification too, or its choices would remain on other devices.
        let answered = inner.meta.waiting_for_user.take();
        inner.meta.updated = ids::now_rfc3339();
        emit_status(&mut inner);
        answered
    };
    if let Some(question) = answered {
        app.notifications
            .question_answered(h.meta(), question.id, "Answered in chat".into());
    }
    h.persist(&app.store).await;
    app.bus
        .send(json!({ "type": "thread", "data": h.meta_api() }));

    let outcome = turn_steps(app, h, &cancel).await;
    // A turn that stopped between steps leaves tool results as they came; mask them now.
    sweep(h, app.masker(&h.chat_id).await);

    {
        let mut inner = h.lock();
        inner.cancel = None;
        if inner.meta.status == RUNNING {
            inner.meta.status = IDLE.into();
        }
        inner.meta.updated = ids::now_rfc3339();
        inner.meta.waiting_for_user = match &outcome {
            Outcome::Waiting(question) => Some(question.clone()),
            _ => None,
        };
        if let Outcome::Failed(e) = &outcome {
            inner.meta.last_error = Some(e.clone());
        }
        derive_title(&mut inner);
        inner.phase = None;
        emit(&mut inner, "phase", json!({ "phase": "idle" }));
        emit_status(&mut inner);
    }
    h.persist(&app.store).await;
    app.bus
        .send(json!({ "type": "thread", "data": h.meta_api() }));
    evict_if_poisoned(app, h);
    outcome
}

/// A handle whose last write failed is evicted at the end of the turn that failed — not
/// when it was poisoned, so the old and a reloaded handle never both run a turn. The next
/// access loads fresh through `wire::ensure`.
pub(super) fn evict_if_poisoned(app: &App, h: &Arc<ThreadHandle>) {
    if !h.lock().poisoned {
        return;
    }
    tracing::error!(thread = %h.id, "evicting poisoned thread handle");
    let mut threads = app.threads.lock().unwrap_or_else(|e| e.into_inner());
    if threads.get(&h.id).is_some_and(|t| Arc::ptr_eq(t, h)) {
        threads.remove(&h.id);
    }
}

async fn turn_steps(app: &Arc<App>, h: &Arc<ThreadHandle>, cancel: &CancellationToken) -> Outcome {
    // The thread decides which server answers it, so the whole turn — endpoint, key, model,
    // context budget, sampling — follows that choice rather than whatever the service defaults
    // to now.
    let provider = match app.resolve(&h.meta().provider).await {
        Resolved::Found { provider } => provider,
        Resolved::Unresolved(note) => {
            notice(app, h, "provider", &note).await.ok();
            return Outcome::Failed(note);
        }
    };
    let model = app.model(&provider);
    // A continuation-cache provider (basalt) reuses nothing past a changing trailing turn, so the
    // volatile tail and the clock fold into a head frozen once for this turn instead of trailing
    // every step. Frozen here, at the turn's start; `build_context` reads it on each step.
    if !provider.volatile_tail
        && let Ok(chat) = app.store.read_chat_meta(&h.chat_id).await
    {
        let (stable, _, volatile) = system_prompt(app, &chat, &h.meta()).await;
        let head = context::frozen_head(&stable, &volatile, &ids::now_rfc3339());
        h.lock().frozen_head = Some(head);
    }
    let mut first = true;
    loop {
        if !first {
            // Step boundary: messages queued meanwhile can now enter the transcript.
            let items = take_pending(h);

            if let Err(e) = deliver(app, h, items).await {
                return Outcome::Failed(e.message);
            }
        }
        first = false;

        // `compact_context` asked for this: a fold moves the digest pointer and writes a notice,
        // so it belongs at a step boundary, never between an assistant and its results.
        let fold = std::mem::take(&mut h.lock().compact_requested);
        if fold && let Err(e) = fold_requested(app, h).await {
            tracing::warn!(thread = %h.id, error = %e.message, "the requested fold did not happen");
        }

        let step = stream_step(app, h, model.as_ref(), &provider, cancel).await;
        let step = match step {
            Ok(step) => step,
            Err(e) => {
                notice(
                    app,
                    h,
                    "error",
                    &format!("Cannot write the transcript: {}", e.message),
                )
                .await
                .ok();
                return Outcome::Failed(e.message);
            }
        };
        if cancel.is_cancelled() {
            return stop_outcome(app, h).await;
        }
        match step.stop {
            Stop::Failed(message) => {
                if let Err(e) = calls::finish_abandoned(app, h, "the model request failed").await {
                    tracing::warn!(thread = %h.id, error = %e.message, "could not finish the abandoned assistant");
                }
                return Outcome::Failed(message);
            }
            Stop::Cancelled => return stop_outcome(app, h).await,
            Stop::Done => {}
        }
        if step.calls.is_empty() {
            return Outcome::Done;
        }
        let waiting = step
            .calls
            .iter()
            .find(|call| call.name == "wait_for_user")
            .and_then(|call| {
                let args = transcript::parse_args(&call.args);
                tools::wait_question(&args).ok()
            });
        if let Err(e) = run_tools(app, h, step.calls, cancel).await {
            notice(
                app,
                h,
                "error",
                &format!("Cannot write the transcript: {}", e.message),
            )
            .await
            .ok();
            return Outcome::Failed(e.message);
        }
        if cancel.is_cancelled() {
            return stop_outcome(app, h).await;
        }
        if let Some((question, choices)) = waiting {
            // Do not send the tool result back into another model step: the tool is the turn's
            // explicit endpoint. Its question, not punctuation in prose, is the waiting state.
            // The hour starts after the tools have finished, not before a potentially long call.
            let pending = crate::store::PendingQuestion {
                id: ids::ulid(),
                question,
                choices,
                expires: ids::system_time_rfc3339(
                    std::time::SystemTime::now() + Duration::from_secs(60 * 60),
                ),
                action_token: ids::random(40),
            };
            app.schedule_question_expiry(h.id.clone(), pending.id.clone(), pending.expires.clone());
            return Outcome::Waiting(pending);
        }
    }
}

pub(super) async fn build_context(
    app: &App,
    h: &Arc<ThreadHandle>,
    model: &dyn ChatModel,
    provider: &Provider,
) -> Result<context::Built, String> {
    let chat = app
        .store
        .read_chat_meta(&h.chat_id)
        .await
        .map_err(|e| e.message)?;
    let mut keep = COMPACT_KEEP;
    loop {
        let (system, digest, volatile) = system_prompt(app, &chat, &h.meta()).await;
        let built = {
            // Built under the lock: the log and the digest pointer are read together.
            let inner = h.lock();
            if inner.poisoned {
                return Err("thread handle is poisoned; it reloads after this turn".into());
            }
            // A continuation-cache provider gets the head frozen for the turn (volatile + clock
            // already inside it) and trails nothing; a prefix-cache provider gets them last.
            let (system, volatile, now) = if provider.volatile_tail {
                (system, volatile, ids::now_rfc3339())
            } else {
                let head = inner.frozen_head.clone().unwrap_or_else(|| {
                    context::frozen_head(&system, &volatile, &ids::now_rfc3339())
                });
                (head, String::new(), String::new())
            };
            context::build(&context::Ctx {
                system,
                wire: &inner.wire,
                digest_upto: inner.meta.digest_upto,
                digest,
                volatile,
                now,
                volatile_tail: provider.volatile_tail,
                budget_tokens: provider.prompt_budget(),
            })
        };
        if !built.over_budget {
            return Ok(built);
        }
        // Over budget: fold whole turns, oldest first, keeping the newest few verbatim.
        // `keep` widens when no fold is possible at the current width.
        if keep == 0 {
            let before = h.meta().digest_upto;
            let Some(to) = newest_turn_target(&h.blocks()).filter(|to| *to > before) else {
                tracing::warn!(thread = %h.id, tokens = built.tokens, budget = provider.prompt_budget(), "context over budget with nothing left to fold");
                return Ok(built);
            };
            phase(app, h, "compacting");
            if let Err(e) = compact(app, h, model, provider, before + 1, to).await {
                tracing::warn!(thread = %h.id, error = %e, "compaction failed");
                notice(
                    app,
                    h,
                    "error",
                    &format!("Could not fold older blocks into the digest: {e}"),
                )
                .await
                .ok();
                return Ok(built);
            }
            if h.meta().digest_upto == before {
                tracing::warn!(thread = %h.id, tokens = built.tokens, budget = provider.prompt_budget(), "context over budget; the fold inside the newest turn moved nothing");
                return Ok(built);
            }
            // The pointer moved, so the next pass rebuilds; it finds the same `to` and stops.
            continue;
        }
        let before = h.meta().digest_upto;
        let Some(to) = fold_target(&h.blocks(), before, keep) else {
            keep -= 1;
            continue;
        };
        if to <= before {
            keep -= 1;
            continue;
        }
        phase(app, h, "compacting");
        if let Err(e) = compact(app, h, model, provider, before + 1, to).await {
            tracing::warn!(thread = %h.id, error = %e, "compaction failed");
            notice(
                app,
                h,
                "error",
                &format!("Could not fold older blocks into the digest: {e}"),
            )
            .await
            .ok();
            // Carry on without them: better a shorter memory than a dead thread.
            return Ok(built);
        }
        if h.meta().digest_upto == before {
            keep -= 1;
        }
    }
}

/// Where a fold may stop inside the newest turn: right before its last assistant block, so its
/// earlier steps go into the digest and the last step stays verbatim. `None` when the turn has
/// fewer than two assistant blocks.
fn newest_turn_target(blocks: &[Block]) -> Option<u64> {
    let last_user = blocks.iter().rposition(|b| b.kind == Kind::User)?;
    let last_assistant = blocks.iter().rposition(|b| b.kind == Kind::Assistant)?;
    // The first step of the turn is its last: there is nothing before it to fold.
    if last_assistant < last_user + 2 {
        return None;
    }
    let first_assistant = blocks[last_user + 1..]
        .iter()
        .position(|b| b.kind == Kind::Assistant)?;
    // Only one step in this turn.
    if last_assistant < last_user + 1 + first_assistant + 1 {
        return None;
    }
    // The block right before the last step.
    blocks[..last_assistant].iter().map(|b| b.seq).max()
}

/// Whole turns waiting to be folded: the user blocks above the digest pointer. A fold needs one
/// more than `keep`, because those `keep` turns are what stays verbatim.
fn whole_turns(blocks: &[Block], digest_upto: u64) -> usize {
    blocks.iter().filter(|b| b.kind == Kind::User && b.seq > digest_upto).count()
}

/// Where to fold up to: the block before the `keep`-th newest turn starts. `None` when there are
/// not that many turns after the digest, or when the boundary would split a call from its
/// results.

fn fold_target(blocks: &[Block], digest_upto: u64, keep: usize) -> Option<u64> {
    let starts: Vec<u64> = blocks
        .iter()
        .filter(|b| b.kind == Kind::User && b.seq > digest_upto)
        .map(|b| b.seq)
        .collect();
    if starts.len() <= keep {
        return None;
    }
    let target = if keep == 0 {
        starts[starts.len() - 1]
    } else {
        starts[starts.len() - keep]
    };
    let to = blocks
        .iter()
        .filter(|b| b.seq < target)
        .map(|b| b.seq)
        .max()?;
    // A fold may not stop right after an assistant that asked for tools: the next window would
    // open on a tool result with no call in front of it. Only a transcript that lost a result
    // looks like this, and then the boundary is passed over.
    let splits_a_pair = blocks
        .iter()
        .any(|b| b.seq == to && b.parts.iter().any(|p| p.kind == PartKind::Tool));
    if splits_a_pair {
        return None;
    }
    Some(to)
}

/// What the next prompt of a thread will hold, piece by piece: the readout under the
/// composer. Nothing is folded here — that is a turn's business.
pub async fn context_report(app: &App, id: &str) -> Result<serde_json::Value, AppError> {
    let h = app.thread(id).await?;
    let chat = app.store.read_chat_meta(&h.chat_id).await?;
    let meta = h.meta();
    // The readout has to describe the server this thread will actually ask, not whichever one
    // the service uses elsewhere: the ctx chip is a promise about a specific window. With no
    // server to promise about it says so, rather than reporting a window of zero.
    let provider = match app.resolve(&meta.provider).await {
        Resolved::Found { provider, .. } => provider,
        Resolved::Unresolved(note) => {
            return Err(AppError::new(
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                "no_provider",
                note,
            ));
        }
    };
    let (system, digest, volatile) = system_prompt(app, &chat, &meta).await;
    let digest_tokens = crate::context::estimate(
        &app.store
            .read_digest(&chat.id, &meta.id)
            .await
            .unwrap_or_default(),
    );
    let tools = app.tools.specs_for(&policy(app, &chat.id).await);
    let (built, reported) = {
        // The same view a turn would build, under the same lock.
        let inner = h.lock();
        let (system, volatile, now) = if provider.volatile_tail {
            (system, volatile, ids::now_rfc3339())
        } else {
            let head = inner
                .frozen_head
                .clone()
                .unwrap_or_else(|| context::frozen_head(&system, &volatile, &ids::now_rfc3339()));
            (head, String::new(), String::new())
        };
        let built = context::build(&context::Ctx {
            system,
            wire: &inner.wire,
            digest_upto: inner.meta.digest_upto,
            digest: digest.clone(),
            volatile,
            now,
            volatile_tail: provider.volatile_tail,
            budget_tokens: provider.prompt_budget(),
        });
        // The input count of the newest model call, as the model server reported it.
        let reported = inner.blocks.iter().rev().find_map(|b| {
            b.attrs
                .get("usage")
                .and_then(|u| u.get("input"))
                .and_then(serde_json::Value::as_u64)
        });
        (built, reported)
    };
    let tools_tokens = context::estimate(&serde_json::to_string(&tools).unwrap_or_default());
    let t = built.tally;
    Ok(json!({
        "window": provider.context_window,
        "budget": provider.prompt_budget(),
        "reply": provider.max_output_tokens,
        // The whole prompt: messages as the builder estimates them, plus the tools.
        "estimated": built.tokens + tools_tokens,
        "window_from": built.window_from,
        "over_budget": built.over_budget,
        "digest_upto": meta.digest_upto,
        // Whether the operator's Compact button has anything to do, and how far from having it.
        // The button used to invite a press that the service could only refuse.
        "whole_turns": whole_turns(&h.blocks(), meta.digest_upto),
        "foldable": fold_target(&h.blocks(), meta.digest_upto, COMPACT_KEEP).is_some(),
        "reported": reported,
        "parts": {
            "instructions": t.system.saturating_sub(digest_tokens),
            "tools": tools_tokens,
            "digest": digest_tokens,
            "user": t.user,
            "assistant": t.assistant,
            "reasoning": t.reasoning,
            "calls": t.calls,
            "results": t.results,
        },
    }))
}

/// What the model of this chat may use. A chat that cannot be read gets read-only.
pub(super) async fn policy(app: &App, chat_id: &str) -> crate::store::ToolPolicy {
    match app.store.read_chat_meta(chat_id).await {
        Ok(chat) => crate::store::ToolPolicy::of(&chat),
        Err(_) => crate::store::ToolPolicy::locked(),
    }
}

/// Name the thread after its first message, unless it already has a title.
fn derive_title(inner: &mut Inner) {
    if !inner.meta.title.is_empty() {
        return;
    }
    let Some(first) = inner.blocks.iter().find(|b| b.kind == Kind::User) else {
        return;
    };
    let line = first
        .text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("New thread");
    inner.meta.title = line.chars().take(60).collect();
}

pub(super) use calls::{run_tools, sweep};
pub use compact::{compact_now, human_len};
pub(super) use deliver::{deliver, notice, phase, take_pending};
pub(super) use prompt::system_prompt;

mod calls;
mod compact;
pub(super) mod deliver;
mod prompt;

#[cfg(test)]
mod tests;
