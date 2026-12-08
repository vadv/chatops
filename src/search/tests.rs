use super::*;
use std::time::Duration;

fn words(text: &str) -> Vec<String> {
    let mut analyzer = analyzer();
    let mut stream = analyzer.token_stream(text);
    let mut out = Vec::new();
    while stream.advance() {
        out.push(stream.token().text.to_string());
    }
    out
}

#[test]
fn the_analyzer_stems_by_script_and_folds_yo() {
    assert_eq!(
        words("Ещё Ошибки, OOMKilled"),
        vec!["ещ", "ошибк", "oomkil"]
    );
    assert_eq!(
        words("ошибкой")[0],
        words("ошибки")[0],
        "a noun in any case is one word"
    );
    assert_eq!(
        words("restarting")[0],
        words("restart")[0],
        "so is an English verb form"
    );
    assert_eq!(
        terms_of("как перезапустить the узел"),
        vec!["перезапуст", "узел"],
        "stop words of both languages are dropped"
    );
}

#[test]
fn markdown_cuts_by_headings_with_a_breadcrumb() {
    let text = "# Runbooks\n\nintro line\n\n## Postgres\n\nRestart it first.\n\n### Under load\n\nKill the WAL writer.\n\n## Nginx\n\nRotate logs.\n";
    let chunks = chunk("memory/runbooks.md", text);
    let shape: Vec<(&str, usize, usize)> = chunks
        .iter()
        .map(|c| (c.headings.as_str(), c.first_line, c.last_line))
        .collect();
    assert_eq!(
        shape,
        vec![
            ("Runbooks", 3, 3),
            ("Runbooks › Postgres", 7, 7),
            ("Runbooks › Postgres › Under load", 11, 11),
            ("Runbooks › Nginx", 15, 15),
        ]
    );
    assert_eq!(
        (chunks[1].title.as_str(), chunks[1].body.as_str()),
        ("Postgres", "Restart it first.")
    );
}

#[test]
fn long_sections_split_by_paragraphs_and_huge_lines_by_characters() {
    let para = "x".repeat(300);
    let long: String = (0..20)
        .map(|i| format!("paragraph {i} {para}\n\n"))
        .collect();
    let chunks = chunk("memory/big.md", &format!("# Big\n\n{long}"));
    assert!(chunks.len() > 1, "{}", chunks.len());
    assert!(
        chunks
            .iter()
            .all(|c| c.body.len() <= MAX_CHUNK + para.len() + 20)
    );
    assert!(
        chunks.windows(2).all(|w| w[0].last_line < w[1].first_line),
        "line ranges follow each other: {:?}",
        chunks
            .iter()
            .map(|c| (c.first_line, c.last_line))
            .collect::<Vec<_>>()
    );
    assert!(
        chunks
            .iter()
            .all(|c| c.headings == "Big" && c.title == "Big"),
        "every piece keeps the section's heading"
    );

    let one_line = format!("# Huge\n\n{}", "y".repeat(MAX_CHUNK * 2 + 10));
    let chunks = chunk("memory/huge.md", &one_line);
    assert_eq!(chunks.len(), 3);
    assert!(chunks.iter().all(|c| c.first_line == 3 && c.last_line == 3));
}

#[test]
fn other_files_cut_into_windows_of_lines() {
    let text: String = (1..=200).map(|i| format!("line {i}\n")).collect();
    let chunks = chunk("logs/app.log", &text);
    assert_eq!(chunks.len(), 3);
    assert_eq!((chunks[0].first_line, chunks[0].last_line), (1, 80));
    assert_eq!(chunks[1].first_line, 81);
    assert!(
        chunks
            .iter()
            .all(|c| c.headings.is_empty() && c.title == "app.log")
    );
}

#[test]
fn kinds_and_text_detection() {
    assert_eq!(kind_of("a/b/c.MD").as_deref(), Some("md"));
    assert_eq!(kind_of("x/Dockerfile").as_deref(), Some("dockerfile"));
    assert_eq!(kind_of("x/app.LOG").as_deref(), Some("log"));
    assert_eq!(kind_of("x/blob.bin"), None);
    assert!(
        is_text("x/data.log", &[0, 159, 146]),
        "a known extension is trusted"
    );
    assert!(is_text("x/no-ext", b"just words"));
    assert!(!is_text("x/no-ext", &[0, 159, 146]));
    assert_eq!(
        parse_since("7d").unwrap(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
            - 7 * 86_400
    );
    assert!(
        parse_since("2026-11-01").unwrap()
            < SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs()
    );
    assert!(parse_since("soon").is_err());
}

/// A workspace with the given files, indexed; the chat's folder is `dir` itself.
async fn index_over(dir: &Path, files: &[(&str, &str)]) -> (Arc<ChatIndex>, PathBuf, IndexState) {
    let root = dir.join("workspace");
    for (path, text) in files {
        let full = root.join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, text).unwrap();
    }
    let index = Arc::new(ChatIndex::open(&dir.join("index"), &root).unwrap());
    let first = index.refresh().await.unwrap();
    (index, root, first)
}

#[tokio::test]
async fn a_workspace_is_indexed_and_searched() {
    let dir = tempfile::tempdir().unwrap();
    let (index, root, first) = index_over(
        dir.path(),
        &[
            (
                "memory/ops.md",
                "# Ops\n\nRestart the node when the WAL volume is full.\n",
            ),
            (
                "memory/ru.md",
                "# Инциденты\n\nПерезапуск узла при переполнении WAL.\n",
            ),
            (
                "logs/app.log",
                "2026-11-30 line one\nCrashLoopBackOff in kube-proxy\n",
            ),
            ("blob.bin", "\u{0}\u{9f}"),
        ],
    )
    .await;
    let state = index.state();
    assert_eq!((state.files, state.passages), (3, 3), "{state:?}");
    assert!(first.rebuilt, "made from scratch: {first:?}");

    let found = index
        .clone()
        .search(Ask {
            queries: vec!["restart node".into()],
            limit: 5,
            ..Default::default()
        })
        .await;
    assert_eq!(found.files, 1);
    assert_eq!(
        (
            found.hits[0].path.as_str(),
            found.hits[0].first_line,
            found.hits[0].last_line
        ),
        ("memory/ops.md", 3, 3)
    );
    assert_eq!(found.modes, vec!["and".to_string()]);
    assert!(
        found.hits[0].snippet.contains("WAL volume"),
        "{}",
        found.hits[0].snippet
    );
    assert!(
        found.hits[0].snippet.contains("**node**"),
        "found words are marked: {}",
        found.hits[0].snippet
    );
    assert_eq!(
        found.hits[0].matched[0].words,
        vec!["node", "restart"],
        "the words of the clauses that found it, sorted"
    );
    // Question words are not clauses: the AND still holds.
    let found = index
        .clone()
        .search(Ask {
            queries: vec!["why did the node restart".into()],
            limit: 5,
            ..Default::default()
        })
        .await;
    assert_eq!(
        (found.modes.clone(), found.files),
        (vec!["and".to_string()], 1)
    );

    // Russian through the stemmer; a typo through the fuzzy pass; a prefix through the API.
    let found = index
        .clone()
        .search(Ask {
            queries: vec!["перезапуск узла".into()],
            limit: 5,
            ..Default::default()
        })
        .await;
    assert_eq!(found.hits[0].path, "memory/ru.md");
    let found = index
        .clone()
        .search(Ask {
            queries: vec!["перзапуск".into()],
            limit: 5,
            ..Default::default()
        })
        .await;
    assert_eq!(found.modes, vec!["fuzzy".to_string()]);
    assert_eq!(found.hits[0].path, "memory/ru.md");
    assert!(
        found.hits[0].snippet.contains("езапуск"),
        "a fuzzy hit comes with its passage: {:?}",
        found.hits[0].snippet
    );
    let found = index
        .clone()
        .search(Ask {
            queries: vec!["kube*".into()],
            limit: 5,
            ..Default::default()
        })
        .await;
    assert_eq!(
        found.hits[0].path, "logs/app.log",
        "a prefix finds a word that goes on"
    );
    assert!(
        found.hits[0].snippet.contains("**kube**-proxy"),
        "so does one by prefix: {:?}",
        found.hits[0].snippet
    );
    let found = index
        .clone()
        .search(Ask {
            queries: vec!["кластер".into()],
            limit: 5,
            ..Default::default()
        })
        .await;
    assert!(found.hits.is_empty());
    assert_eq!(found.modes, vec!["none".to_string()]);

    // Two formulations in two languages, fused: both files come back.
    let found = index
        .clone()
        .search(Ask {
            queries: vec!["restart node".into(), "перезапуск узла".into()],
            limit: 5,
            ..Default::default()
        })
        .await;
    assert_eq!(found.files, 2);
    assert!(found.hits[0].matched.len() == 1);

    // Filters: a folder, a kind, a time.
    let found = index
        .clone()
        .search(Ask {
            queries: vec!["kube-proxy".into()],
            path: Some("logs".into()),
            limit: 5,
            ..Default::default()
        })
        .await;
    assert_eq!(found.files, 1);
    let found = index
        .clone()
        .search(Ask {
            queries: vec!["kube-proxy".into()],
            kind: Some("log".into()),
            limit: 5,
            ..Default::default()
        })
        .await;
    assert_eq!(found.hits[0].path, "logs/app.log");
    let found = index
        .clone()
        .search(Ask {
            queries: vec!["kube-proxy".into()],
            kind: Some("md".into()),
            limit: 5,
            ..Default::default()
        })
        .await;
    assert!(found.hits.is_empty());
    let found = index
        .clone()
        .search(Ask {
            queries: vec!["WAL".into()],
            since: Some(u64::MAX),
            limit: 5,
            ..Default::default()
        })
        .await;
    assert!(found.hits.is_empty());
    let found = index
        .clone()
        .search(Ask {
            queries: vec!["WAL".into()],
            recent: true,
            limit: 5,
            ..Default::default()
        })
        .await;
    assert_eq!(found.files, 2, "sorted by time, still both");

    // A file changed and a file vanished: only those are touched.
    std::thread::sleep(Duration::from_millis(1_100));
    std::fs::write(
        root.join("memory/ops.md"),
        "# Ops\n\nNothing about that here.\n",
    )
    .unwrap();
    std::fs::remove_file(root.join("logs/app.log")).unwrap();
    let state = index.refresh().await.unwrap();
    assert_eq!(
        (state.added, state.changed, state.removed),
        (0, 1, 1),
        "{state:?}"
    );
    assert!(
        index
            .clone()
            .search(Ask {
                queries: vec!["restart".into()],
                limit: 5,
                ..Default::default()
            })
            .await
            .hits
            .is_empty()
    );
    assert!(
        index
            .clone()
            .search(Ask {
                queries: vec!["kube-proxy".into()],
                limit: 5,
                ..Default::default()
            })
            .await
            .hits
            .is_empty()
    );
    let state = index.refresh().await.unwrap();
    assert_eq!(
        (state.added, state.changed, state.removed, state.rebuilt),
        (0, 0, 0, false),
        "nothing to do the second time"
    );

    // The index survives being reopened; an old version is made anew.
    let again = Arc::new(ChatIndex::open(&dir.path().join("index"), &root).unwrap());
    assert_eq!(again.refresh().await.unwrap().changed, 0);
    let found = again
        .clone()
        .search(Ask {
            queries: vec!["переполнении".into()],
            limit: 5,
            ..Default::default()
        })
        .await;
    assert_eq!(found.hits[0].path, "memory/ru.md");
    std::fs::write(
        dir.path().join("index/manifest.json"),
        r#"{"version":"ancient","files":{}}"#,
    )
    .unwrap();
    let rebuilt = ChatIndex::open(&dir.path().join("index"), &root).unwrap();
    assert!(rebuilt.state().rebuilt);
    let state = rebuilt.refresh().await.unwrap();
    assert_eq!((state.added, state.rebuilt), (2, true));
}

#[tokio::test]
async fn a_typo_is_found_but_a_look_alike_is_not_a_hit() {
    let dir = tempfile::tempdir().unwrap();
    let (index, _root, _first) = index_over(
        dir.path(),
        &[
            (
                "memory/hands.md",
                "# Hands\n\nRun apt-get install inside the container, then sleep.\n",
            ),
            (
                "memory/ops.md",
                "# Ops\n\nRestart the node when the WAL volume is full.\n",
            ),
            (
                "memory/notes.md",
                "# Notes\n\nCommit with git before you rebuild.\n",
            ),
            (
                "memory/db.md",
                "# Postgres\n\nThe WAL volume comes first, always.\n",
            ),
        ],
    )
    .await;
    let ask = |word: &str| {
        index.clone().search(Ask {
            queries: vec![word.to_string()],
            limit: 5,
            ..Default::default()
        })
    };

    // Found through its heading alone: the body has no such word to mark, and the
    // passage still comes with its opening.
    let found = ask("postgres").await;
    assert_eq!(found.hits[0].path, "memory/db.md");
    assert!(
        found.hits[0].snippet.contains("WAL volume comes first"),
        "{:?}",
        found.hits[0].snippet
    );

    // A typo: one edit away, in a word long enough to tell — with the passage to show.
    // "instal" is no typo to the stemmer: it is the stem of "install". Letters swapped are.
    let found = ask("instal").await;
    assert_eq!(found.modes, vec!["and".to_string()]);
    let found = ask("insatll").await;
    assert_eq!(
        (found.modes.clone(), found.hits[0].path.as_str()),
        (vec!["fuzzy".to_string()], "memory/hands.md")
    );
    assert!(
        found.hits[0].snippet.contains("**install**"),
        "the word that stood in for the typo is marked: {:?}",
        found.hits[0].snippet
    );
    assert_eq!(found.hits[0].matched[0].words, vec!["insatl"]);
    // Five letters are too short to tell.
    let found = ask("committ").await;
    assert_eq!(found.hits[0].path, "memory/notes.md");

    // Found live: "incident" matched a Dockerfile through "inside" — the first five
    // letters are one edit apart. A word that merely begins like another is no hit.
    for word in ["incident", "incid", "inst", "sides"] {
        let found = ask(word).await;
        assert!(
            found.hits.is_empty(),
            "{word}: {:?}",
            found
                .hits
                .iter()
                .map(|h| h.path.as_str())
                .collect::<Vec<_>>()
        );
        assert_eq!(found.modes, vec!["none".to_string()], "{word}");
    }
    // Too short to tell a typo from another word: "got" is not "git".
    let found = ask("got").await;
    assert!(found.hits.is_empty());

    // OR over three words needs two of them in one passage; over two, one is enough —
    // and the answer names that one, not the other.
    let found = index
        .clone()
        .search(Ask {
            queries: vec!["restart xyzzy quadratic".into()],
            limit: 5,
            ..Default::default()
        })
        .await;
    assert!(
        found.hits.is_empty(),
        "{:?}",
        found
            .hits
            .iter()
            .map(|h| h.path.as_str())
            .collect::<Vec<_>>()
    );
    assert_eq!(found.modes, vec!["none".to_string()]);
    let found = index
        .clone()
        .search(Ask {
            queries: vec!["restart xyzzy".into()],
            limit: 5,
            ..Default::default()
        })
        .await;
    assert_eq!(found.modes, vec!["or".to_string()]);
    assert_eq!(found.hits[0].matched[0].words, vec!["restart"]);

    // A prefix through the API, with its passage.
    let found = index
        .clone()
        .search(Ask {
            queries: vec!["slee*".into()],
            limit: 5,
            ..Default::default()
        })
        .await;
    assert_eq!(found.hits[0].path, "memory/hands.md");
    assert!(
        found.hits[0].snippet.contains("**sleep**"),
        "{:?}",
        found.hits[0].snippet
    );
}

#[tokio::test]
async fn opaque_folders_and_gitignored_files_are_left_out() {
    let dir = tempfile::tempdir().unwrap();
    let (_index, root, _first) = index_over(
        dir.path(),
        &[
            ("note.md", "words"),
            ("node_modules/x/README.md", "ignored"),
        ],
    )
    .await;
    std::fs::write(root.join(".gitignore"), "secret.md\n").unwrap();
    std::fs::write(root.join("secret.md"), "ignored too").unwrap();
    std::fs::write(root.join(".env.local"), "A=1").unwrap();
    let index = Arc::new(ChatIndex::open(&dir.path().join("index"), &root).unwrap());
    let state = index.refresh().await.unwrap();
    assert_eq!(
        state.files, 3,
        "{state:?}: the note, .gitignore itself and the hidden .env.local; not node_modules, not the ignored file"
    );
    let found = index
        .clone()
        .search(Ask {
            queries: vec!["ignored".into()],
            limit: 5,
            ..Default::default()
        })
        .await;
    assert!(
        found
            .hits
            .iter()
            .all(|h| h.path != "secret.md" && h.path != "node_modules/x/README.md"),
        "{:?}",
        found.hits
    );
}

#[test]
fn a_query_is_cleaned_before_the_parser_sees_it() {
    assert_eq!(
        clean(r#"["llm-router key stored", "пул glm"]"#),
        "\"llm-router key stored\" \"пул glm\"",
        "brackets and commas go, whole phrases stay"
    );
    assert_eq!(clean("restart \"the node\""), "restart \"the node\"");
    assert_eq!(
        clean("restart \"node"),
        "restart node",
        "an odd quote is not a phrase"
    );
    let words = terms_of("why did the database stop");
    assert_eq!(
        words,
        vec!["databas", "stop"],
        "question words carry nothing"
    );
}

#[test]
fn grep_finds_what_words_lose() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("workspace");
    std::fs::create_dir_all(root.join("hosts")).unwrap();
    std::fs::write(
        root.join("hosts/prod.md"),
        "# prod\n\nNode 10.0.0.12 answers on 6443.\n",
    )
    .unwrap();
    std::fs::write(root.join("notes.md"), "not a host\n").unwrap();
    let hits = grep(&root, r"10\.0\.0\.\d+", None, None, 10).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!((hits[0].path.as_str(), hits[0].line), ("hosts/prod.md", 3));
    assert!(hits[0].text.contains("10.0.0.12"));
    assert!(
        grep(&root, r"10\.0\.0\.\d+", Some("notes.md"), None, 10)
            .unwrap()
            .is_empty()
    );
    assert!(
        grep(&root, "NODE", None, None, 10).unwrap().len() == 1,
        "case-insensitive"
    );
    assert!(grep(&root, "(unclosed", None, None, 10).is_err());
}

#[test]
fn a_path_filter_runs_during_the_walk_not_after_the_cap() {
    // artifact_grep filters by the tool that wrote each artifact. Filtering the returned lines
    // instead reports "no matches" as soon as the cap fills with other files' hits.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("workspace");
    std::fs::create_dir_all(root.join("t1/results")).unwrap();
    let noise: String = (0..30).map(|i| format!("noise {i}\n")).collect();
    std::fs::write(root.join("t1/results/00000001.log"), noise).unwrap();
    std::fs::write(root.join("t1/results/00000002.log"), "the needle here\n").unwrap();

    let capped = grep(&root, "needle|noise", None, None, 10).unwrap();
    assert_eq!(capped.len(), 10, "the cap is the cap");

    let keep_second = |p: &str| p.ends_with("00000002.log");
    let kept = grep(&root, "needle|noise", None, Some(&keep_second), 10).unwrap();
    assert_eq!(kept.len(), 1, "only the kept file was opened");
    assert!(kept[0].text.contains("needle"));
}

#[test]
fn a_list_inside_a_string_is_still_a_list() {
    // The handler splits it before `stage` ever sees it; here is the split itself.
    let split = |q: &str| match serde_json::from_str::<Vec<String>>(q) {
        Ok(many) => many,
        Err(_) => vec![q.to_string()],
    };
    assert_eq!(
        split(r#"["llm-router key stored", "пул glm"]"#),
        vec!["llm-router key stored", "пул glm"]
    );
    assert_eq!(split("restart node"), vec!["restart node"]);
}

#[test]
fn the_answer_says_where_and_why() {
    let results = Results {
        hits: vec![Hit {
            path: "memory/ops.md".into(),
            title: "Postgres".into(),
            headings: "Runbooks › Postgres".into(),
            first_line: 6,
            last_line: 9,
            score: 0.032,
            bm25: 9.1,
            matched: vec![Matched {
                query: 1,
                words: vec!["restart".into()],
                mode: "and".into(),
            }],
            snippet: "Restart it\nfirst.".into(),
            hits_in_file: 3,
            mtime: 0,
        }],
        files: 1,
        passages: 3,
        modes: vec!["and".into()],
        index: IndexState {
            files: 12,
            passages: 40,
            ..Default::default()
        },
        took_ms: 7,
    };
    let text = render(&results, &["restart".to_string()]);
    assert!(
        text.contains("1 file, 3 passages · q1 and · index: 12 files, 40 passages · 7 ms"),
        "{text}"
    );
    assert!(
        text.contains("1. memory/ops.md › Runbooks   lines 6–9   score 0.032"),
        "{text}"
    );
    assert!(
        text.contains("matched q1 (and): restart   · 2 more passages in this file"),
        "{text}"
    );
    assert!(text.contains("   | Restart it\n   | first.\n"), "{text}");
}
