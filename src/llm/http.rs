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
        // TEMP: per-message FNV hash of the exact wire JSON, for prefix diagnostics.
        {
            let body = req.body();
            if let Some(msgs) = body.get("messages").and_then(|m| m.as_array()) {
                let mut line = String::with_capacity(msgs.len() * 9);
                for m in msgs {
                    let txt = m.to_string();
                    let mut h: u64 = 0xcbf29ce484222325;
                    for b in txt.bytes() {
                        h ^= b as u64;
                        h = h.wrapping_mul(0x100000001b3);
                    }
                    line.push_str(&format!("{:08x} ", h & 0xffff_ffff));
                }
                tracing::info!(model = %req.model, n = msgs.len(), "wire hashes {line}");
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
