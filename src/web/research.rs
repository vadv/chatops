//! Reading the web for the agent: search, pages and a researched answer.

use super::*;

impl Web {
    /// Ranked results for a query. `fresh` is a number of days, as `after:`.
    pub async fn search(
        &self,
        key: &str,
        query: &str,
        question: Option<&str>,
        count: u8,
        fresh: Option<u32>,
    ) -> Result<Vec<Hit>, WebError> {
        let query = match fresh {
            Some(days) => format!("{} after:{}", query, days_ago(days)),
            None => query.to_string(),
        };
        let body = json!({
            "query": query,
            "count": count.clamp(1, 50),
            "ori_question": question,
            "need_content": false,
        });
        let cache_key = format!("search {body}");
        self.remembered(cache_key, async {
            let got: SearchResponse = serde_json::from_value(
                self.post(key, "/v1/tools/search", &body, CALL_TIMEOUT)
                    .await?,
            )
            .map_err(|e| {
                WebError::Transport(format!("a search answer in an unknown shape: {e}"))
            })?;
            Ok(got.results)
        })
        .await
    }

    /// A page as Markdown.
    pub async fn read(&self, key: &str, url: &str) -> Result<Page, WebError> {
        if !looks_public(url) {
            return Err(WebError::Refused(
                "only http and https addresses of public pages can be read".into(),
            ));
        }
        let body = json!({ "url": url });
        let cache_key = format!("read {url}");
        self.remembered(cache_key, async {
            let got: Page = serde_json::from_value(
                self.post(key, "/v1/tools/fetch", &body, CALL_TIMEOUT)
                    .await?,
            )
            .map_err(|e| WebError::Transport(format!("a page in an unknown shape: {e}")))?;
            Ok(got)
        })
        .await
    }

    /// DeepSeek's own model searches and reads for a question, and answers with sources.
    pub async fn research(
        &self,
        key: &str,
        question: &str,
        context: Option<&str>,
    ) -> Result<Research, WebError> {
        let content = match context {
            Some(c) if !c.trim().is_empty() => {
                format!("{question}\n\nContext from the conversation so far:\n{c}")
            }
            _ => question.to_string(),
        };
        let body = json!({
            "model": MODEL,
            "messages": [{ "role": "user", "content": content }],
            "tools": [{ "type": "deepseek_web_search" }, { "type": "deepseek_read_url" }],
            "stream": false,
        });
        let got = self
            .post(key, "/chat/completions", &body, RESEARCH_TIMEOUT)
            .await?;
        let message = &got["choices"][0]["message"];
        let answer = match &message["content"] {
            Value::String(s) => s.clone(),
            Value::Array(parts) => parts
                .iter()
                .map(|p| p["text"].as_str().unwrap_or(""))
                .collect::<Vec<_>>()
                .join("\n"),
            _ => String::new(),
        };
        // Citations come as annotations; the shapes are young, so anything with a url counts.
        let mut sources: Vec<(String, String)> = Vec::new();
        for a in message["annotations"].as_array().into_iter().flatten() {
            let cite = a.get("url_citation").unwrap_or(a);
            if let Some(url) = cite["url"].as_str()
                && !sources.iter().any(|(u, _)| u == url)
            {
                sources.push((
                    url.to_string(),
                    cite["title"].as_str().unwrap_or("").to_string(),
                ));
            }
        }
        Ok(Research { answer, sources })
    }
}
