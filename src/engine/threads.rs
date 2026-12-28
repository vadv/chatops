//! Threads: loaded on first use and kept resident, their creation, their messages and
//! their queue, and their deletion — and a chat's, with everything it owns.

use super::*;

impl App {
    /// The resident handle for a thread, loading it from disk on first use.
    pub async fn thread(&self, id: &str) -> Result<Arc<ThreadHandle>, AppError> {
        if !ids::is_ulid(id) {
            return Err(AppError::not_found("thread"));
        }
        if let Some(h) = self.peek(id) {
            return Ok(h);
        }
        let _loading = self.loading.lock().await;
        if let Some(h) = self.peek(id) {
            return Ok(h);
        }
        let chat_id = self
            .chat_of
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .cloned()
            .ok_or_else(|| AppError::not_found("thread"))?;
        self.load_thread(&chat_id, id).await
    }

    pub(super) async fn load_thread(
        &self,
        chat_id: &str,
        thread_id: &str,
    ) -> Result<Arc<ThreadHandle>, AppError> {
        let (nonce, mut blocks) = self.store.read_transcript(chat_id, thread_id).await?;
        let (mut meta, queue) = self.store.read_thread_state(chat_id, thread_id).await?;
        let thread_file = self.store.thread_file(chat_id, thread_id);
        // A transcript-only writer for the repair below; the real one, with the wire log,
        // is opened once the transcript is consistent and `wire::ensure` has run.
        let mut writer = Writer::open(&thread_file, &nonce).await?;

        // The service stopped mid-turn. Two repairs, in this order, both at the tail:
        // 1. A block without its `end` marker is sealed (with `stop=interrupted` for an assistant).
        // 2. An assistant whose calls are not all answered gets a placeholder tool block per missing
        //    call, so the request stays paired. The notice comes last.
        let mut cut = false;
        if let Some(last) = blocks.last()
            && !last.complete
        {
            cut = true;
            let cut = blocks.len() - 1;
            if let Some(label) = blocks[cut].open_part {
                writer.part_end(label, None);
            }
            let interrupted = (blocks[cut].kind == Kind::Assistant).then(|| json!("interrupted"));
            let end_attrs = interrupted.as_ref().map(|stop| json!({ "stop": stop }));
            writer.end(end_attrs.as_ref());
            blocks[cut].complete = true;
            blocks[cut].open_part = None;
            if let Some(stop) = interrupted {
                blocks[cut].attrs.insert("stop".into(), stop);
            }
        }
        // Repaired whatever the recorded stop reason says: the missing result is what makes the
        // request unsendable. Found by shape, not position — a crash may have landed some results
        // before dying and left the unanswered assistant no longer the last block.
        let mut repaired = false;
        if let Some((at, missing)) = crate::wire::trailing_gap(&blocks) {
            let calls: Vec<Call> = blocks[at]
                .tool_calls()
                .into_iter()
                .map(|(c, _)| c)
                .filter(|c| missing.contains(&c.id))
                .collect();
            let first = blocks.last().map_or(1, |b| b.seq + 1);
            for (i, call) in calls.into_iter().enumerate() {
                let mut ph = Block::tool(first + i as u64, ids::now_rfc3339(), call);
                ph.output = "The service stopped before the tool ran.".into();
                ph.complete = true;
                ph.attrs.insert("ok".into(), json!(false));
                ph.attrs.insert("ms".into(), json!(0));
                ph.attrs.insert("code".into(), json!("interrupted"));
                writer.tool_result(&ph);
                blocks.push(ph);
            }
            repaired = true;
        }
        if cut || repaired {
            let seq = blocks.last().map_or(1, |b| b.seq + 1);
            let text = if repaired {
                "Interrupted: the service stopped while tools were running."
            } else {
                "Interrupted: the service stopped while this turn was running."
            };
            let notice = Block::system(seq, ids::now_rfc3339(), "interrupted", text);
            writer.simple(&notice);
            blocks.push(notice);
        }
        writer.sync().await?;

        // A queued message whose text reached the transcript was delivered: the process can die
        // after that append and before the drained queue is rewritten. Dropping it here is what
        // stops a restart from carrying out the same instruction twice.
        let delivered: std::collections::HashSet<String> = blocks
            .iter()
            .filter_map(|b| b.attrs.get("queued_id").and_then(Value::as_str))
            .map(str::to_string)
            .collect();
        let queue: Vec<Queued> = queue
            .into_iter()
            .filter(|q| !delivered.contains(&q.id))
            .collect();
        // Rebuild or repair the artifact manifest and files from the transcript, then the
        // wire log from both. Order matters: placeholders written above must have manifest
        // items before their wire entries are rendered.
        // A fresh masker, not the cached one: this runs at load, before the turn that may add
        // secrets, and a cache entry built here would go stale.
        let masker = self.fresh_masker(chat_id).await;
        let artifacts =
            crate::artifacts::ensure(&self.store, chat_id, thread_id, &blocks, &masker).await;
        let wire_path = self
            .store
            .thread_dir_path(chat_id, thread_id)
            .join("wire.jsonl");
        let thread_id_owned = thread_id.to_string();
        let (wire, report) = crate::wire::ensure(&wire_path, &blocks, |b| match b.kind {
            Kind::User | Kind::System => Some(crate::wire::user(b, &masker)),
            Kind::Assistant => crate::wire::assistant(b, &masker),
            Kind::Tool => Some(crate::wire::tool(
                b,
                &masker,
                &crate::wire::WireCtx {
                    thread_id: &thread_id_owned,
                    artifacts: &artifacts,
                },
            )),
        })
        .await
        .map_err(|e| {
            tracing::error!(thread = %thread_id, error = %e, "wire log cannot be made consistent");
            AppError::internal(format!("thread {thread_id}: {e}"))
        })?;
        if let Some((from, to)) = report.migrated {
            tracing::warn!(thread = %thread_id, from, to, "wire log migrated");
        }
        // The digest pointer on the wire is the `w` of the last folded entry, taken from the log as
        // it stands now: a thread compacted before the wire log existed must not send its digest and
        // then every folded entry again.
        let digest_w = wire
            .iter()
            .filter(|e| e.seq <= meta.digest_upto)
            .map(|e| e.w)
            .max()
            .unwrap_or(0);
        if digest_w != meta.digest_w {
            meta.digest_w = digest_w;
            let queue_vec: Vec<Queued> = queue.clone().into_iter().collect();
            self.store.write_thread_state(&meta, &queue_vec).await?;
        }
        if report.appended > 0 {
            tracing::info!(thread = %thread_id, appended = report.appended, "wire log repaired");
        }
        let writer = Writer::open_with_wire(&thread_file, &nonce, Some(&wire_path)).await?;
        let (tx, _) = broadcast::channel(EVENT_CAPACITY);
        let handle = Arc::new(ThreadHandle {
            id: thread_id.to_string(),
            chat_id: chat_id.to_string(),
            inner: Mutex::new(Inner {
                n: 0,
                meta,
                blocks,
                queue: queue.into(),
                cancel: None,
                stop_reason: None,
                phase: None,
                tx,
                artifacts,
                wire,
                poisoned: false,
                compact_requested: false,
                frozen_head: None,
            }),
            gate: AsyncMutex::new(()),
            writer: AsyncMutex::new(writer),
        });
        self.threads
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(thread_id.to_string(), handle.clone());
        self.chat_of
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(thread_id.to_string(), chat_id.to_string());
        Ok(handle)
    }

    pub async fn create_thread(
        self: &Arc<Self>,
        chat_id: &str,
        title: Option<String>,
    ) -> Result<Arc<ThreadHandle>, AppError> {
        self.create_thread_with_origin(chat_id, title, None).await
    }

    /// As `create_thread`, but marks the thread as made by an injection, when an
    /// injection made it. The marker is on the metadata before the thread is written
    /// or announced, so no snapshot ever shows a thread whose origin arrives later.
    pub(super) async fn create_thread_with_origin(
        self: &Arc<Self>,
        chat_id: &str,
        title: Option<String>,
        created_by_job: Option<String>,
    ) -> Result<Arc<ThreadHandle>, AppError> {
        self.store.read_chat_meta(chat_id).await?;
        let now = ids::now_rfc3339();
        let meta = ThreadMeta {
            id: ids::ulid(),
            chat: chat_id.to_string(),
            title: title.unwrap_or_default().trim().to_string(),
            status: IDLE.into(),
            created: now.clone(),
            updated: now,
            digest_upto: 0,
            digest_w: 0,
            last_error: None,
            waiting_for_user: None,
            // What the new-thread form had preselected becomes this thread's own choice right
            // here: from now on only `meta.provider` decides where its turns go.
            provider: self.providers.read().await.default.clone(),
            created_by_job,
        };
        self.store.create_thread(&meta, &ids::nonce()).await?;
        let h = self.load_thread(chat_id, &meta.id).await?;
        self.bus
            .send(json!({ "type": "thread", "data": h.meta_api() }));
        Ok(h)
    }

    /// Thread metadata as the UI sees it; resident threads report their live state.
    pub async fn thread_metas(&self, chat_id: &str) -> Vec<ThreadMeta> {
        let mut metas = self.store.list_threads(chat_id).await;
        for meta in &mut metas {
            if let Some(h) = self.peek(&meta.id) {
                *meta = h.meta();
            }
        }
        metas.sort_by(|a, b| b.updated.cmp(&a.updated));
        metas
    }

    /// Every thread of the service as API objects, for the initial page load.
    pub async fn all_thread_apis(&self) -> Vec<Value> {
        let mut out = Vec::new();
        for chat in self.store.list_chats().await {
            for meta in self.store.list_threads(&chat.id).await {
                out.push(match self.peek(&meta.id) {
                    Some(h) => h.meta_api(),
                    None => {
                        let mut v = meta.public_json();
                        if let Some(obj) = v.as_object_mut() {
                            obj.insert("queue".into(), json!([]));
                            obj.insert("blocks".into(), json!(0));
                            obj.insert("last_seq".into(), json!(0));
                        }
                        v
                    }
                });
            }
        }
        out.sort_by(|a, b| a["updated"].as_str().cmp(&b["updated"].as_str()).reverse());
        out
    }

    /// Accept a user message. Returns immediately; the turn runs detached.
    pub async fn post_message(
        self: &Arc<Self>,
        h: &Arc<ThreadHandle>,
        text: String,
    ) -> Result<Posted, AppError> {
        self.post_message_with(h, text, Vec::new(), crate::store::Delivery::Queue)
            .await
    }

    /// A message with files attached: each must already be in the chat's workspace under
    /// `attachments/` — the page puts them there before sending.
    pub async fn post_message_with(
        self: &Arc<Self>,
        h: &Arc<ThreadHandle>,
        text: String,
        attachments: Vec<String>,
        when: crate::store::Delivery,
    ) -> Result<Posted, AppError> {
        let text = text.trim().to_string();
        let mut attachments = attachments;
        attachments.retain(|a| !a.trim().is_empty());
        attachments.truncate(8);
        if text.is_empty() && attachments.is_empty() {
            return Err(AppError::bad_request("message is empty"));
        }
        if !attachments.is_empty() {
            let chat = h.chat_id.clone();
            let ws = self.store.workspace(&chat);
            let root = ws.root().to_path_buf();
            for attached in &attachments {
                let (full, clean) = ws
                    .resolve(attached, false)
                    .await
                    .map_err(|e| AppError::bad_request(format!("attachment `{attached}`: {e}")))?;
                let inside = full.starts_with(&root);
                let exists = tokio::fs::metadata(&full).await.is_ok_and(|m| m.is_file());
                if !inside || !exists || !clean.starts_with("attachments/") {
                    return Err(AppError::bad_request(format!(
                        "attachment `{attached}` is not a file under attachments/ of this chat"
                    )));
                }
            }
        }
        if text.len() > MAX_MESSAGE {
            return Err(AppError::bad_request("message exceeds 256 KiB"));
        }
        let start_turn;
        let posted = {
            let mut inner = h.lock();
            if inner.meta.status == CLOSED {
                return Err(AppError::conflict(
                    "thread is closed; reopen it to continue",
                ));
            }
            let queued = Queued {
                id: ids::ulid(),
                ts: ids::now_rfc3339(),
                text,
                when,
                job: None,
                attachments,
            };
            inner.queue.push_back(queued.clone());
            start_turn = inner.meta.status != RUNNING;
            inner.meta.updated = ids::now_rfc3339();
            emit_status(&mut inner);
            Posted {
                id: queued.id,
                queued: !start_turn,
            }
        };
        h.persist(&self.store).await;
        if start_turn {
            turn::kick(self.clone(), h.clone());
        } else if when == crate::store::Delivery::Interrupt {
            // The runner seals what it was writing and records why it stopped, so the
            // kick loop hands this message the floor right after the cut.
            h.request_stop(super::thread::StopReason::Interrupt);
        }
        Ok(posted)
    }

    /// Drop a message that is still waiting to be delivered.
    pub async fn cancel_queued(&self, h: &Arc<ThreadHandle>, id: &str) -> Result<(), AppError> {
        let removed = {
            let mut inner = h.lock();
            let before = inner.queue.len();
            inner.queue.retain(|q| q.id != id);
            let removed = before != inner.queue.len();
            if removed {
                emit_status(&mut inner);
            }
            removed
        };
        if !removed {
            return Err(AppError::not_found("queued message"));
        }
        h.persist(&self.store).await;
        Ok(())
    }

    /// Expire one pending question even if nobody clicks it. Restart schedules the same deadline
    /// again; a question answered meanwhile fails the id check and leaves no trace.
    pub(crate) fn schedule_question_expiry(
        self: &Arc<Self>,
        thread_id: String,
        question_id: String,
        expires: String,
    ) {
        let app = self.clone();
        tokio::spawn(async move {
            let wait = time::OffsetDateTime::parse(
                &expires,
                &time::format_description::well_known::Rfc3339,
            )
            .map(|deadline| {
                (deadline - time::OffsetDateTime::now_utc())
                    .whole_milliseconds()
                    .max(0) as u64
            })
            .unwrap_or(0);
            tokio::time::sleep(Duration::from_millis(wait)).await;
            let Ok(h) = app.thread(&thread_id).await else {
                return;
            };
            let _permit = h.gate.lock().await;
            let expired = {
                let mut inner = h.lock();
                let matches = inner
                    .meta
                    .waiting_for_user
                    .as_ref()
                    .is_some_and(|pending| pending.id == question_id);
                if matches {
                    inner.meta.waiting_for_user = None;
                    inner.meta.updated = ids::now_rfc3339();
                    emit_status(&mut inner);
                }
                matches
            };
            if !expired {
                return;
            }
            h.persist(&app.store).await;
            app.bus
                .send(json!({ "type": "thread", "data": h.meta_api() }));
            app.notifications
                .question_answered(h.meta(), question_id, "Expired".into());
        });
    }

    /// Resolve one explicit question and put its answer into the normal message queue. The gate
    /// makes two devices racing an Approve harmless: the second sees no pending question. The UI
    /// route is access-key authenticated; the push route additionally requires the one-time token.
    pub async fn answer_question(
        self: &Arc<Self>,
        h: Arc<ThreadHandle>,
        question_id: &str,
        choice_id: &str,
        token: Option<&str>,
    ) -> Result<Value, AppError> {
        let _permit = h.gate.lock().await;
        let answered = (|| -> Result<(String, String), AppError> {
            let mut inner = h.lock();
            let valid = inner
                .meta
                .waiting_for_user
                .as_ref()
                .filter(|pending| pending.id == question_id)
                .cloned();
            let Some(pending) = valid else {
                return Err(AppError::conflict(
                    "this question has already been answered",
                ));
            };
            if let Some(token) = token
                && !crate::auth::ct_eq(&pending.action_token, token)
            {
                return Err(AppError::unauthorized());
            }
            let expires = time::OffsetDateTime::parse(
                &pending.expires,
                &time::format_description::well_known::Rfc3339,
            )
            .map_err(|e| AppError::internal(format!("question expiry is invalid: {e}")))?;
            if expires < time::OffsetDateTime::now_utc() {
                inner.meta.waiting_for_user = None;
                inner.meta.updated = ids::now_rfc3339();
                emit_status(&mut inner);
                return Err(AppError::new(
                    axum::http::StatusCode::GONE,
                    "expired",
                    "this question expired; ask the agent again",
                ));
            }
            let answer = pending
                .choices
                .iter()
                .find(|choice| choice.id == choice_id)
                .map(|choice| choice.title.clone())
                .ok_or_else(|| AppError::bad_request("unknown choice for this question"))?;
            Ok((pending.question.clone(), answer))
        })();
        let (question, answer) = match answered {
            Ok(answer) => answer,
            Err(error) => {
                // Never hold the transcript mutex over async IO.
                if error.status == axum::http::StatusCode::GONE {
                    h.persist(&self.store).await;
                    self.bus
                        .send(json!({ "type": "thread", "data": h.meta_api() }));
                    self.notifications.question_answered(
                        h.meta(),
                        question_id.to_string(),
                        "Expired".into(),
                    );
                }
                return Err(error);
            }
        };

        // Persist the answer before clearing the question. If the process dies between the two
        // writes, startup still resumes the queued answer and the next turn clears the pending
        // state; the reverse order could lose the operator's decision.
        self.post_message(&h, format!("Answer to “{question}”: {answer}"))
            .await?;
        {
            let mut inner = h.lock();
            if inner
                .meta
                .waiting_for_user
                .as_ref()
                .is_some_and(|pending| pending.id == question_id)
            {
                inner.meta.waiting_for_user = None;
            }
            inner.meta.updated = ids::now_rfc3339();
            emit_status(&mut inner);
        }
        h.persist(&self.store).await;
        self.bus
            .send(json!({ "type": "thread", "data": h.meta_api() }));
        self.notifications
            .question_answered(h.meta(), question_id.to_string(), answer.clone());
        Ok(json!({ "answered": true, "choice": answer }))
    }
    /// Ask the running turn to stop at the first opportunity.
    pub fn stop(&self, h: &ThreadHandle) {
        h.request_stop(super::thread::StopReason::User);
    }

    pub async fn patch_thread(
        self: &Arc<Self>,
        h: &Arc<ThreadHandle>,
        title: Option<String>,
        status: Option<String>,
        provider: Option<String>,
    ) -> Result<(), AppError> {
        let mut resolved = None;
        if let Some(status) = status {
            match status.as_str() {
                CLOSED => {
                    h.request_stop(super::thread::StopReason::User);
                    // Let the runner seal what it was writing, then park the thread.
                    let _permit = h.gate.lock().await;
                    let mut inner = h.lock();
                    inner.meta.status = CLOSED.into();
                    inner.queue.clear();
                    resolved = inner.meta.waiting_for_user.take();
                    inner.meta.updated = ids::now_rfc3339();
                    emit_status(&mut inner);
                }
                IDLE => {
                    let mut inner = h.lock();
                    if inner.meta.status == RUNNING {
                        return Err(AppError::conflict("thread is running; stop it first"));
                    }
                    inner.meta.status = IDLE.into();
                    inner.meta.updated = ids::now_rfc3339();
                    emit_status(&mut inner);
                }
                _ => return Err(AppError::bad_request("status must be `idle` or `closed`")),
            }
        }
        if let Some(title) = title {
            let mut inner = h.lock();
            inner.meta.title = title.trim().to_string();
            inner.meta.updated = ids::now_rfc3339();
            emit_status(&mut inner);
        }
        if let Some(provider) = provider {
            let wanted = provider.trim();
            // A thread names exactly one provider, so "no provider" is not a choice an operator
            // can make by clearing the field.
            if wanted.is_empty() {
                return Err(AppError::bad_request(
                    "a thread must name one provider; pick one for it under the composer",
                ));
            }
            if !self.providers().await.names().iter().any(|n| n == wanted) {
                return Err(AppError::bad_request(format!(
                    "provider `{wanted}` no longer exists; choose another"
                )));
            }
            let mut inner = h.lock();
            inner.meta.provider = wanted.to_string();
            inner.meta.updated = ids::now_rfc3339();
            emit_status(&mut inner);
        }
        h.persist(&self.store).await;
        self.bus
            .send(json!({ "type": "thread", "data": h.meta_api() }));
        if let Some(question) = resolved {
            self.notifications
                .question_answered(h.meta(), question.id, "Thread closed".into());
        }
        Ok(())
    }

    pub async fn delete_thread(self: &Arc<Self>, h: Arc<ThreadHandle>) -> Result<(), AppError> {
        if let Some(cancel) = h.cancel_token() {
            cancel.cancel();
        }
        let _permit = h.gate.lock().await;
        let previous_status = h.status();
        h.set_status(CLOSED);
        if let Err(error) = self.trash_thread(&h).await {
            h.set_status(&previous_status);
            return Err(error);
        }
        Ok(())
    }

    /// The move itself, for a caller holding the gate and having closed the thread. The maps
    /// stay intact until the transcript move succeeds; on error the caller can restore status
    /// without leaving a live-looking handle that has already disappeared from the engine.
    pub(super) async fn trash_thread(
        self: &Arc<Self>,
        h: &Arc<ThreadHandle>,
    ) -> Result<(), AppError> {
        let pending = h.meta().waiting_for_user;
        self.trash_thread_dir(&h.chat_id, &h.id).await?;
        if let Some(question) = pending {
            self.notifications
                .question_answered(h.meta(), question.id, "Thread deleted".into());
        }
        Ok(())
    }

    /// The transcript rename commits the move. Neither caller needs to load the history here.
    pub(super) async fn trash_thread_dir(
        &self,
        chat_id: &str,
        thread_id: &str,
    ) -> Result<(), AppError> {
        self.store
            .trash(&self.store.thread_dir_path(chat_id, thread_id))
            .await?;
        self.threads
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(thread_id);
        self.chat_of
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(thread_id);
        // Artifacts live outside the thread. A failed second rename cannot undo the first.
        let root = self.store.chat_dir(chat_id).join("artifacts");
        let artifacts_dir = root.join(thread_id);
        if tokio::fs::symlink_metadata(&root)
            .await
            .is_ok_and(|m| m.is_dir())
            && tokio::fs::try_exists(&artifacts_dir).await.unwrap_or(true)
            && let Err(error) = self.store.trash(&artifacts_dir).await
        {
            tracing::warn!(
                thread = %thread_id,
                error = %error,
                "a thread went to the trash but its artifacts stayed behind"
            );
        }
        self.bus.send(json!({
            "type": "thread_deleted",
            "data": { "id": thread_id, "chat": chat_id }
        }));
        Ok(())
    }

    pub async fn delete_chat(self: &Arc<Self>, chat_id: &str) -> Result<(), AppError> {
        self.store.read_chat_meta(chat_id).await?;
        // The sweep moves nothing meanwhile: a thread of this chat cannot leave for the trash
        // halfway, to be trashed twice or to slip past this chat's own move.
        let _moves = self.moves.read().await;
        let thread_ids: Vec<String> = self
            .chat_of
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|(_, chat)| chat.as_str() == chat_id)
            .map(|(thread, _)| thread.clone())
            .collect();
        for thread_id in thread_ids {
            if let Some(h) = self.peek(&thread_id) {
                self.delete_thread(h).await?;
            } else {
                self.chat_of
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&thread_id);
            }
        }
        self.indexes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(chat_id);
        // The workspace folder is about to move: the containers mounting it go first, and
        // everything else the chat made on the engine with them. The shells go with the chat.
        let shells = self.shells.remove_chat(chat_id);
        match self.engine().await {
            Ok(engine) => {
                for shell in &shells {
                    shell.end(&engine).await;
                }
                let removed = engine.remove_chat(chat_id).await;
                if removed.is_empty() {
                    tracing::info!(chat = %chat_id, "chat deleted, nothing of it on the engine");
                } else {
                    tracing::info!(chat = %chat_id, removed = ?removed, "chat deleted");
                }
            }
            Err(error) => {
                for shell in &shells {
                    shell.drop_input().await;
                }
                tracing::warn!(chat = %chat_id, %error, "chat deleted; its containers could not be removed");
            }
        }
        self.store.trash(&self.store.chat_dir(chat_id)).await?;
        self.bus
            .send(json!({ "type": "chat_deleted", "data": { "id": chat_id } }));
        Ok(())
    }
}
