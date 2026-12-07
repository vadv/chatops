//! Where a request to a model server is built and answered.

use super::*;

pub struct HttpProvider {
    base: String,
    key: Option<String>,
    client: reqwest::Client,
}
impl HttpProvider {
    pub fn new(base: String, key: Option<String>, client: reqwest::Client) -> Self {
        Self { base, key, client }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base.trim_end_matches('/'))
    }
}
#[async_trait]
impl ChatModel for HttpProvider {
    async fn stream(&self, req: CompletionRequest) -> Result<ItemStream, LlmError> {
        // TEMP: dump every request body to a numbered file under /tmp/wire (PrivateTmp).
        {
            use std::io::Write;
            let _ = std::fs::create_dir_all("/tmp/wire");
            let body = req.body().to_string();
            let n = std::fs::read_dir("/tmp/wire")
                .map(|d| d.count())
                .unwrap_or(0);
            if let Ok(mut f) = std::fs::File::create(format!(
                "/tmp/wire/{n:04}-{}.json",
                req.model.replace('/', "_")
            )) {
                let _ = f.write_all(body.as_bytes());
            }
        }
        let mut request = self
            .client
            .post(self.url("/chat/completions"))
            .json(&req.body());
        if let Some(key) = &self.key {
            request = request.bearer_auth(key);
        }
        if let Some(id) = session_id(req.session.as_deref()) {
            request = request.header("x-session-id", id);
        }
        let response = request
            .send()
            .await
            .map_err(|e| LlmError::connect(&self.base, e))?;
        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            return Err(LlmError::new(format!(
                "model server answered {status}: {}",
                truncate(&body, 600)
            )));
        }
        Ok(Box::pin(Decoded {
            sse: Sse::new(response.bytes_stream()),
            queue: Default::default(),
            done: false,
        }))
    }

    async fn models(&self) -> Result<Vec<String>, LlmError> {
        let mut request = self.client.get(self.url("/models"));
        if let Some(key) = &self.key {
            request = request.bearer_auth(key);
        }
        let response = request
            .send()
            .await
            .map_err(|e| LlmError::connect(&self.base, e))?;
        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            return Err(LlmError::new(format!(
                "model server answered {status}: {}",
                truncate(&body, 600)
            )));
        }
        let value: Value = response
            .json()
            .await
            .map_err(|e| LlmError::new(format!("model list is not JSON ({})", e.without_url())))?;
        Ok(value
            .get("data")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|m| m.get("id").and_then(Value::as_str).map(str::to_string))
                    .collect()
            })
            .unwrap_or_default())
    }
}
/// The conversation id as the affinity header takes it: ASCII letters, digits, `._-`, at
/// most 128 characters. None when nothing is left of it.
fn session_id(id: Option<&str>) -> Option<String> {
    let id: String = id?
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        .take(128)
        .collect();
    (!id.is_empty()).then_some(id)
}
