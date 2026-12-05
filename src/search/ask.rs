//! Answering a query: fusing the term clauses into ranked chunks of the transcript.

use super::*;

/// One passage that matched, as the model sees it.
#[derive(Clone, Debug, Serialize)]
pub struct Hit {
    /// Relative to the workspace.
    pub path: String,
    pub title: String,
    pub headings: String,
    /// Counted from 1.
    pub first_line: usize,
    pub last_line: usize,
    /// Fused over the queries: higher is better, not a probability.
    pub score: f32,
    /// The best BM25 score any query gave this passage.
    pub bm25: f32,
    pub matched: Vec<Matched>,
    pub snippet: String,
    /// Passages of this file among the matches.
    pub hits_in_file: usize,
    /// Modification time of the file, unix seconds.
    pub mtime: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Matched {
    /// 1-based, in the order the queries were given.
    pub query: usize,
    /// The words of that query, as the index knows them (stemmed).
    pub words: Vec<String>,
    /// `and`, `or` or `fuzzy`.
    pub mode: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Results {
    pub hits: Vec<Hit>,
    pub files: usize,
    pub passages: usize,
    /// The stage each query was answered at: `and`, `or`, `fuzzy` or `none`.
    pub modes: Vec<String>,
    pub index: IndexState,
    pub took_ms: u64,
}

/// What to look for and how to show it.
#[derive(Clone, Debug, Default)]
pub struct Ask {
    /// One to five formulations, possibly in different languages; a phrase in quotes
    /// must appear as it is; a word ending in `*` matches anything that starts so.
    pub queries: Vec<String>,
    /// Only files under this folder, relative to the workspace.
    pub path: Option<String>,
    /// Only files of this kind: `md`, `log`, `json`…
    pub kind: Option<String>,
    /// Only files modified after this moment, unix seconds.
    pub since: Option<u64>,
    /// Newest first instead of best first.
    pub recent: bool,
    pub limit: usize,
}

impl ChatIndex {
    /// Ranked search: each formulation goes through AND, then OR, then a fuzzy pass;
    /// the rankings are fused, grouped by file, the best passage of each
    /// file kept. Heavy enough to stay off the reactor.
    pub async fn search(self: Arc<Self>, ask: Ask) -> Results {
        tokio::task::spawn_blocking(move || self.search_sync(&ask))
            .await
            .unwrap_or_else(|e| Results {
                hits: vec![],
                files: 0,
                passages: 0,
                modes: vec![format!("failed: {e}")],
                index: IndexState::default(),
                took_ms: 0,
            })
    }

    fn search_sync(&self, ask: &Ask) -> Results {
        let started = Instant::now();
        let searcher = self.searcher();
        let f = &self.fields;
        let limit = ask.limit.clamp(1, 30);
        let top = TopDocs::with_limit(POOL).order_by_score();
        // One entry per passage found: fused score, best BM25, by which queries, and how.
        let mut found: HashMap<DocAddress, (f32, Score, Vec<Matched>, usize)> = HashMap::new();
        let mut modes: Vec<String> = Vec::new();
        let mut winners: Vec<Box<dyn Query>> = Vec::new();

        for (i, text) in ask.queries.iter().take(5).enumerate() {
            let Some((mode, query, clauses)) = stage(&searcher, &self.index, f, text) else {
                modes.push("none".into());
                winners.push(Box::new(BooleanQuery::union(vec![])));
                continue;
            };
            // Which clauses found a passage: the answer names those, and only those.
            let by_clause: Vec<(HashSet<DocAddress>, &[String])> = clauses
                .iter()
                .map(|c| {
                    (
                        searcher
                            .search(c.query.as_ref(), &DocSetCollector)
                            .unwrap_or_default(),
                        c.words.as_slice(),
                    )
                })
                .collect();
            let hits = searcher
                .search(query.as_ref(), &top)
                .map(|hits| hits.into_iter().take(POOL).collect::<Vec<_>>())
                .unwrap_or_default();
            for (rank, (score, address)) in hits.into_iter().enumerate() {
                let entry = found.entry(address).or_insert((0.0, score, Vec::new(), i));
                entry.0 += 1.0 / (RRF_K + rank as f32 + 1.0);
                entry.1 = entry.1.max(score);
                let mut words: Vec<String> = by_clause
                    .iter()
                    .filter(|(docs, _)| docs.contains(&address))
                    .flat_map(|(_, words)| words.iter().cloned())
                    .collect();
                words.sort();
                words.dedup();
                entry.2.push(Matched {
                    query: i + 1,
                    words,
                    mode: mode.clone(),
                });
            }
            modes.push(mode);
            winners.push(query);
        }

        // Filters in code: a path prefix or a kind is a property of the file, and the
        // index holds passages. Then a snippet from the first query that found it.
        let mut hits: Vec<Hit> = Vec::new();
        let mut per_file: HashMap<String, usize> = HashMap::new();
        for (address, (score, bm25, matched, winner)) in found {
            let Ok(doc) = searcher.doc::<TantivyDocument>(address) else {
                continue;
            };
            let text = |field: Field| {
                doc.get_first(field)
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string()
            };
            let number = |field: Field| doc.get_first(field).and_then(|v| v.as_u64()).unwrap_or(1);
            let path = text(f.path);
            if ask
                .path
                .as_deref()
                .is_some_and(|p| !path.starts_with(p.trim_end_matches('/')))
            {
                continue;
            }
            if ask.kind.as_deref().is_some_and(|k| text(f.kind) != k) {
                continue;
            }
            let mtime = number(f.mtime);
            if ask.since.is_some_and(|since| mtime < since) {
                continue;
            }
            let mut snippet = text(f.body);
            if let Some(query) = winners
                .get(winner)
                .and_then(|q| SnippetGenerator::create(&searcher, q.as_ref(), f.body).ok())
            {
                let mut generator = query;
                generator.set_max_num_chars(MAX_SNIPPET);
                let found = marked(&generator.snippet_from_doc(&doc));
                // Found through its title or a heading alone: no marked word in the body
                // to centre on, so the passage opens the answer.
                snippet = if found.is_empty() {
                    snippet.chars().take(MAX_SNIPPET).collect()
                } else {
                    found
                };
            }
            *per_file.entry(path.clone()).or_insert(0) += 1;
            let mut matched: Vec<Matched> = matched.into_iter().collect();
            matched.sort_by_key(|m| m.query);
            hits.push(Hit {
                path,
                title: text(f.title),
                headings: text(f.headings),
                first_line: number(f.first_line) as usize,
                last_line: number(f.last_line) as usize,
                score,
                bm25,
                matched,
                snippet: tidy(&snippet),
                hits_in_file: 0,
                mtime,
            });
        }
        for hit in &mut hits {
            hit.hits_in_file = per_file.get(&hit.path).copied().unwrap_or(1);
        }
        // The best passage of a file stands for the file; newest first when asked.
        hits.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        let mut seen = HashSet::new();
        let mut best: Vec<Hit> = hits
            .into_iter()
            .filter(|h| seen.insert(h.path.clone()))
            .collect();
        if ask.recent {
            best.sort_by_key(|h| std::cmp::Reverse(h.mtime));
        }
        let passages: usize = best.iter().map(|h| h.hits_in_file).sum();
        let files = best.len();
        best.truncate(limit);
        Results {
            hits: best,
            files,
            passages,
            modes,
            index: self.state(),
            took_ms: started.elapsed().as_millis() as u64,
        }
    }

    fn searcher(&self) -> Searcher {
        self.reader.searcher()
    }
}

/// `7d` → seven days back, `12h` → twelve hours, `2026-11-01` → that midnight UTC.
pub fn parse_since(text: &str) -> Result<u64, String> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let text = text.trim();
    if let Some(days) = text.strip_suffix('d').and_then(|d| d.parse::<u64>().ok()) {
        return Ok(now.saturating_sub(days * 86_400));
    }
    if let Some(hours) = text.strip_suffix('h').and_then(|h| h.parse::<u64>().ok()) {
        return Ok(now.saturating_sub(hours * 3_600));
    }
    let date = time::Date::parse(
        text,
        &time::format_description::well_known::Iso8601::DEFAULT,
    )
    .map_err(|_| format!("`since` must be like `7d`, `12h` or `2026-11-01`; got `{text}`"))?;
    Ok(date.midnight().assume_utc().unix_timestamp().max(0) as u64)
}
