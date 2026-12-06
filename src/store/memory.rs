//! The chat memory: markdown notes shared by every thread of a chat.

use super::*;

impl Store {
    pub async fn list_memory(&self, chat: &str) -> Result<Vec<MemFile>, AppError> {
        let root = self.memory_dir(chat);
        let mut stack = vec![root.clone()];
        let mut out = Vec::new();
        while let Some(dir) = stack.pop() {
            let Ok(mut rd) = tokio::fs::read_dir(&dir).await else {
                continue;
            };
            while let Some(entry) = rd.next_entry().await? {
                let path = entry.path();
                let file_type = entry.file_type().await?;
                if file_type.is_dir() {
                    stack.push(path);
                } else if file_type.is_file() {
                    let rel = path
                        .strip_prefix(&root)
                        .unwrap_or(&path)
                        .to_string_lossy()
                        .replace('\\', "/");
                    if rel
                        .rsplit('/')
                        .next()
                        .is_some_and(|name| name.starts_with('.'))
                    {
                        continue;
                    }
                    let meta = entry.metadata().await?;
                    out.push(MemFile {
                        path: rel,
                        size: meta.len(),
                        updated: meta
                            .modified()
                            .map(ids::system_time_rfc3339)
                            .unwrap_or_default(),
                        title: file_title(&path).await,
                    });
                }
            }
        }
        out.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(out)
    }

    pub async fn read_memory(&self, chat: &str, rel: &str) -> Result<String, AppError> {
        let (path, _) = self.resolve(chat, rel, false).await?;
        self.read(&path, "memory file").await
    }

    pub async fn write_memory(&self, chat: &str, rel: &str, content: &str) -> Result<(), AppError> {
        if content.len() > MAX_MEMORY_FILE {
            return Err(AppError::bad_request("memory file exceeds 1 MiB"));
        }
        let (path, _) = self.resolve(chat, rel, true).await?;
        atomic_write(&path, content.as_bytes()).await
    }

    pub async fn delete_memory(&self, chat: &str, rel: &str) -> Result<(), AppError> {
        let (path, _) = self.resolve(chat, rel, false).await?;
        match tokio::fs::remove_file(&path).await {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                Err(AppError::not_found("memory file"))
            }
            other => other.map_err(Into::into),
        }
    }
}

