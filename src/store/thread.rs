//! Threads: state, queue, transcript and digest.

use super::*;

impl Store {
    /// Every thread's stored state and how many messages it still holds undelivered.
    /// Recovery needs the queue, not just the status: a message is persisted while the thread is
    /// still idle, so a crash before the turn starts leaves work in a thread whose status says
    /// nothing is happening.
    pub async fn thread_states(&self, chat: &str) -> Vec<(ThreadMeta, usize)> {
        let version = self.version.load(Ordering::Relaxed);
        if let Some((at, cached)) = self.meta_cache().threads.get(chat).cloned()
            && at == version
        {
            return cached;
        }
        let mut out = Vec::new();
        let Ok(mut rd) = tokio::fs::read_dir(self.threads_dir(chat)).await else {
            return out;
        };
        while let Ok(Some(entry)) = rd.next_entry().await {
            if !entry.file_type().await.map(|t| t.is_dir()).unwrap_or(false) {
                continue;
            }
            let src = match tokio::fs::read_to_string(entry.path().join("state.md")).await {
                Ok(src) => src,
                Err(_) => {
                    tracing::warn!(thread = ?entry.file_name(), "thread state cannot be read; skipped");
                    continue;
                }
            };
            match from_meta::<StateDoc>(&src) {
                Ok(state) => {
                    if state.meta.chat != chat
                        || state.meta.id.as_str() != entry.file_name()
                        || !ids::is_ulid(&state.meta.id)
                    {
                        tracing::warn!(thread = ?entry.file_name(), "thread state does not match its directory");
                        continue;
                    }
                    out.push((state.meta, state.queue.len()))
                }
                Err(e) => {
                    tracing::warn!(thread = ?entry.file_name(), error = %e.message, "unreadable thread state")
                }
            }
        }
        self.meta_cache()
            .threads
            .insert(chat.to_string(), (version, out.clone()));
        out
    }

    pub async fn list_threads(&self, chat: &str) -> Vec<ThreadMeta> {
        let mut out: Vec<ThreadMeta> = self
            .thread_states(chat)
            .await
            .into_iter()
            .map(|(meta, _)| meta)
            .collect();
        out.sort_by(|a, b| b.updated.cmp(&a.updated));
        out
    }

    pub async fn read_thread_state(
        &self,
        chat: &str,
        thread: &str,
    ) -> Result<(ThreadMeta, Vec<Queued>), AppError> {
        let src = self
            .read(&self.thread_state_file(chat, thread), "thread")
            .await?;
        let state: StateDoc = from_meta(&src)?;
        Ok((state.meta, state.queue))
    }

    pub async fn write_thread_state(
        &self,
        meta: &ThreadMeta,
        queue: &[Queued],
    ) -> Result<(), AppError> {
        let mut value = serde_json::to_value(meta)?;
        value
            .as_object_mut()
            .ok_or_else(|| AppError::internal("thread metadata is not an object"))?
            .insert("queue".into(), json!(queue));
        self.write_doc(&self.thread_state_file(&meta.chat, &meta.id), &value, "")
            .await
    }

    pub async fn create_thread(&self, meta: &ThreadMeta, nonce: &str) -> Result<(), AppError> {
        tokio::fs::create_dir_all(self.thread_dir_path(&meta.chat, &meta.id)).await?;
        let header =
            json!({ "id": meta.id, "chat": meta.chat, "nonce": nonce, "created": meta.created });
        self.write_doc(&self.thread_file(&meta.chat, &meta.id), &header, "")
            .await?;
        self.write_thread_state(meta, &[]).await
    }

    /// The transcript's nonce and its blocks.
    pub async fn read_transcript(
        &self,
        chat: &str,
        thread: &str,
    ) -> Result<(String, Vec<Block>), AppError> {
        let src = self.read(&self.thread_file(chat, thread), "thread").await?;
        let doc = doc::split(&src);
        let nonce = doc
            .meta
            .get("nonce")
            .and_then(Value::as_str)
            .ok_or_else(|| AppError::internal("transcript header has no nonce"))?
            .to_string();
        let blocks = transcript::parse(&nonce, &doc.body);
        Ok((nonce, blocks))
    }

    pub async fn read_digest(&self, chat: &str, thread: &str) -> Option<String> {
        tokio::fs::read_to_string(self.thread_digest_file(chat, thread))
            .await
            .ok()
            .map(|src| doc::split(&src).body)
    }

    pub async fn write_digest(&self, chat: &str, thread: &str, text: &str) -> Result<(), AppError> {
        let meta = json!({ "thread": thread, "updated": ids::now_rfc3339() });
        self.write_doc(&self.thread_digest_file(chat, thread), &meta, text)
            .await
    }

    // ---- memory
}
