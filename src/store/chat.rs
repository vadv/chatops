//! Chats: their record, their metadata and what uploads cost.

use super::*;

impl Store {
    /// What the operator's uploads to one chat are costing on disk.
    pub async fn chat_attachments_stats(&self, chat: &str) -> (usize, u64) {
        dir_stats(&self.workspace_dir(chat).join("attachments")).await
    }

    /// Remove one chat's uploads. The chat and its memory are untouched: these are the files
    /// the operator dragged in, and a message may still name one.
    pub async fn delete_chat_attachments(&self, chat: &str) -> Result<usize, AppError> {
        let dir = self.workspace_dir(chat).join("attachments");
        let Ok(mut rd) = tokio::fs::read_dir(&dir).await else {
            return Ok(0);
        };
        let (mut removed, mut failed) = (0usize, 0usize);
        while let Ok(Some(entry)) = rd.next_entry().await {
            let path = entry.path();
            let gone = if entry.file_type().await.map(|t| t.is_dir()).unwrap_or(false) {
                tokio::fs::remove_dir_all(&path).await
            } else {
                tokio::fs::remove_file(&path).await
            };
            match gone {
                Ok(()) => removed += 1,
                Err(e) => {
                    failed += 1;
                    tracing::warn!(path = %path.display(), error = %e, "attachment could not be removed");
                }
            }
        }
        if failed > 0 {
            return Err(AppError::internal(format!(
                "{removed} files were removed; {failed} could not be, and are named in the log"
            )));
        }
        Ok(removed)
    }

    pub async fn list_chats(&self) -> Vec<ChatMeta> {
        let version = self.version.load(Ordering::Relaxed);
        if let Some((at, cached)) = self.meta_cache().chats.clone()
            && at == version
        {
            return cached;
        }
        let mut out = Vec::new();
        let Ok(mut rd) = tokio::fs::read_dir(self.chats_dir()).await else {
            return out;
        };
        while let Ok(Some(entry)) = rd.next_entry().await {
            let Ok(src) = tokio::fs::read_to_string(entry.path().join("chat.md")).await else {
                continue;
            };
            if let Ok(meta) = from_meta::<ChatMeta>(&src) {
                out.push(meta);
            }
        }
        out.sort_by(|a, b| b.updated.cmp(&a.updated));
        self.meta_cache().chats = Some((version, out.clone()));
        out
    }

    /// Chat metadata together with its free-form description.
    /// The chat's record with its addition to the prompt, trimmed: the file's own line
    /// breaks around it are layout, not text.
    pub async fn read_chat(&self, id: &str) -> Result<(ChatMeta, String), AppError> {
        let src = self
            .read(&self.chat_dir(id).join("chat.md"), "chat")
            .await?;
        let meta: ChatMeta = from_meta(&src)?;
        Ok((meta, doc::split(&src).body.trim().to_string()))
    }

    pub async fn read_chat_meta(&self, id: &str) -> Result<ChatMeta, AppError> {
        self.read_chat(id).await.map(|(meta, _)| meta)
    }

    pub async fn write_chat(&self, meta: &ChatMeta, description: &str) -> Result<(), AppError> {
        tokio::fs::create_dir_all(self.chat_dir(&meta.id)).await?;
        tokio::fs::create_dir_all(self.memory_dir(&meta.id)).await?;
        tokio::fs::create_dir_all(self.threads_dir(&meta.id)).await?;
        self.write_doc(&self.chat_dir(&meta.id).join("chat.md"), meta, description)
            .await
    }

    /// A chat in plan mode with every tool category there is.
    #[cfg(test)]
    pub async fn create_chat(&self, title: &str, prompt: &str) -> Result<ChatMeta, AppError> {
        self.create_chat_with(title, prompt, MODE_PLAN, Vec::new())
            .await
    }

    /// `categories` is stored as given, so that categories added later are not granted
    /// to chats that were created before them. Pass the full list for a new chat.
    pub async fn create_chat_with(
        &self,
        title: &str,
        prompt: &str,
        mode: &str,
        categories: Vec<String>,
    ) -> Result<ChatMeta, AppError> {
        let now = ids::now_rfc3339();
        let meta = ChatMeta {
            id: ids::ulid(),
            title: title.trim().to_string(),
            prompt: prompt.to_string(),
            mode: mode.to_string(),
            categories,
            created: now.clone(),
            updated: now,
        };
        self.write_chat(&meta, "").await?;
        Ok(meta)
    }

    // ---- threads
}

