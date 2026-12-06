//! The system prompt library.

use super::*;

impl Store {
    pub fn valid_prompt_id(id: &str) -> bool {
        !id.is_empty()
            && id.len() <= 64
            && id.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
            && id
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
    }

    pub async fn list_prompts(&self) -> Vec<PromptMeta> {
        let mut out = Vec::new();
        let Ok(mut rd) = tokio::fs::read_dir(self.prompts_dir()).await else {
            return out;
        };
        while let Ok(Some(entry)) = rd.next_entry().await {
            if entry.path().extension().is_none_or(|e| e != "md") {
                continue;
            }
            let Ok(src) = tokio::fs::read_to_string(entry.path()).await else {
                continue;
            };
            if let Ok(meta) = from_meta::<PromptMeta>(&src) {
                out.push(meta);
            }
        }
        out.sort_by(|a, b| a.id.cmp(&b.id));
        out
    }

    pub async fn read_prompt(&self, id: &str) -> Result<Prompt, AppError> {
        let src = self
            .read(&self.prompts_dir().join(format!("{id}.md")), "prompt")
            .await?;
        Ok(Prompt {
            meta: from_meta(&src)?,
            body: doc::split(&src).body,
        })
    }

    pub async fn write_prompt(&self, meta: &PromptMeta, body: &str) -> Result<(), AppError> {
        if !Self::valid_prompt_id(&meta.id) {
            return Err(AppError::bad_request(
                "prompt id: 1–64 chars of a-z, 0-9, '-', '_', starting with a letter or digit",
            ));
        }
        tokio::fs::create_dir_all(self.prompts_dir()).await?;
        self.write_doc(
            &self.prompts_dir().join(format!("{}.md", meta.id)),
            meta,
            body,
        )
        .await
    }

    pub async fn delete_prompt(&self, id: &str) -> Result<(), AppError> {
        let path = self.prompts_dir().join(format!("{id}.md"));
        match tokio::fs::remove_file(&path).await {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                Err(AppError::not_found("prompt"))
            }
            other => other.map_err(Into::into),
        }
    }
}

