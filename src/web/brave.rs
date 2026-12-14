//! Brave as the search provider: one GET, its results mapped onto the same `Hit`. Chosen over
//! DeepSeek's Search API when the operator sets `BRAVE_API_KEY` — its index answers a query
//! that DeepSeek's search sends back to DeepSeek's own documentation. Brave fetches no page of
//! its own, so `web_read` and `web_research` stay DeepSeek's whatever the search provider is.

use super::*;

/// Brave's `freshness` buckets, which are the words `web_search` already offers.
pub(super) fn bucket(days: u32) -> &'static str {
    match days {
        0..=1 => "pd",
        2..=7 => "pw",
        8..=31 => "pm",
        _ => "py",
    }
}

/// One result as Brave sends it. Only what a `Hit` can hold.
#[derive(Debug, Deserialize)]
struct BraveHit {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    extra_snippets: Vec<String>,
    /// When the page was published, and when Brave last saw it: whichever it has.
    #[serde(default)]
    page_age: Option<String>,
    #[serde(default)]
    age: Option<String>,
    #[serde(default)]
    profile: Option<BraveProfile>,
}

#[derive(Debug, Deserialize)]
struct BraveProfile {
    #[serde(default)]
    name: Option<String>,
}

/// What Brave wraps its results in.
#[derive(Debug, Deserialize)]
struct BraveAnswer {
    #[serde(default)]
    web: BraveWeb,
}

#[derive(Debug, Default, Deserialize)]
struct BraveWeb {
    #[serde(default)]
    results: Vec<BraveHit>,
}

impl From<BraveHit> for Hit {
    fn from(hit: BraveHit) -> Self {
        Self {
            title: hit.title,
            url: hit.url,
            // Brave writes no summary of its own, and `render_hits` shows one passage per
            // hit: its excerpt and the extra ones go into the one field the model reads.
            summary: {
                let mut parts = hit.description.into_iter().collect::<Vec<String>>();
                parts.extend(hit.extra_snippets);
                (!parts.is_empty()).then(|| parts.join("\n\n"))
            },
            snippet: None,
            site_name: hit.profile.and_then(|p| p.name),
            date: hit.page_age.or(hit.age),
            // Brave ranks nothing it shows: a negative authority is how `render_hits` reads
            // "not given", and a zero score is no score.
            authority: -1,
            rerank_score: 0.0,
        }
    }
}

impl Web {
    /// The Brave key from the shared secrets, or `None` — then DeepSeek searches.
    pub async fn brave_key(app: &App) -> Option<String> {
        let key = String::from_utf8(app.shared_secret(BRAVE_KEY_NAME).await.ok()?).ok()?;
        let key = key.trim().to_string();
        (!key.is_empty()).then_some(key)
    }

    /// Ranked results for a query. No `question`: Brave takes no such field, so everything the
    /// model wants found belongs in `query` — the prompt says so when Brave is the provider.
    pub async fn brave_search(
        &self,
        key: &str,
        query: &str,
        count: u8,
        fresh: Option<u32>,
    ) -> Result<Vec<Hit>, WebError> {
        let mut params = vec![
            ("q", query.to_string()),
            // Brave takes 20 at most, and says so with a 422 rather than by clamping.
            ("count", count.clamp(1, 20).to_string()),
            // Matched terms come wrapped in `<strong>` unless asked off: markup, not words.
            ("text_decorations", "false".to_string()),
            ("extra_snippets", "true".to_string()),
        ];
        if let Some(days) = fresh {
            params.push(("freshness", bucket(days).to_string()));
        }
        let cache_key = format!("brave {query} {count} {fresh:?}");
        self.remembered(cache_key, async {
            let mut attempt = 0;
            loop {
                attempt += 1;
                let sent = self
                    .http
                    .get(format!("{}/res/v1/web/search", self.brave_base()))
                    .header("X-Subscription-Token", key)
                    .timeout(CALL_TIMEOUT)
                    .query(&params)
                    .send()
                    .await
                    .map_err(|e| WebError::Transport(e.to_string()))?;
                let status = sent.status().as_u16();
                if status == 200 {
                    let got: BraveAnswer = sent.json().await.map_err(|e| {
                        WebError::Transport(format!("an answer that is not JSON: {e}"))
                    })?;
                    return Ok(got
                        .web
                        .results
                        .into_iter()
                        .map(Hit::from)
                        .collect::<Vec<Hit>>());
                }
                let text = sent.text().await.unwrap_or_default();
                let message = error_message(&text);
                // Brave's own way of refusing a query is 422, which is not worth repeating.
                let retry = matches!(status, 408 | 429 | 500 | 502 | 503 | 504) && attempt == 1;
                if retry {
                    tokio::time::sleep(Duration::from_millis(600)).await;
                    continue;
                }
                break Err(match status {
                    401 | 403 => WebError::Account(format!("Brave turned the key away ({status})")),
                    422 => WebError::Refused(format!(
                        "Brave rejected the query ({status}){}",
                        with_message(&message)
                    )),
                    408 | 429 => WebError::Later(format!("{status}, rate limit")),
                    500..=599 => WebError::Later(format!("{status}, its side")),
                    other => WebError::Later(format!("{other}{}", with_message(&message))),
                });
            }
        })
        .await
    }
}
