//! Ranked search over a chat's workspace, for the model: a tantivy index kept as a
//! cache beside the folder (truth is the files), refreshed by mtime on each search.
//! Documents are passages — a Markdown section, a window of lines — so a hit comes with
//! a line range, and the model reads on from there.
//!
//! The design, the measurements behind it and the open questions: `docs/workspace-search.md`.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, RwLock},
    time::{Instant, SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use tantivy::{
    DocAddress, Index, IndexReader, ReloadPolicy, Score, Searcher, TantivyDocument,
    collector::{Count, DocSetCollector, TopDocs},
    query::{BooleanQuery, BoostQuery, FuzzyTermQuery, Query, QueryParser, TermQuery},
    schema::{
        Field, IndexRecordOption, NumericOptions, STRING, Schema, Term, TextFieldIndexing,
        TextOptions, Value,
    },
    snippet::{Snippet, SnippetGenerator},
    tokenizer::{
        LowerCaser, RemoveLongFilter, SimpleTokenizer, TextAnalyzer, Token, TokenFilter,
        TokenStream, Tokenizer,
    },
};

use crate::{store::atomic_write, workspace};

/// Bumps when the schema or the analyzer changes: an older index is rebuilt.
const VERSION: &str = "tantivy-0.27/schema-1";
const ANALYZER: &str = "chat_text";
/// Memory the writer may use, and the threads it may take: chat streaming comes first.
const WRITER_HEAP: usize = 64 << 20;
const WRITER_THREADS: usize = 2;
/// A passage is at most about this many characters (some 500 tokens), usually less.
const MAX_CHUNK: usize = 2_400;
const LINES_PER_WINDOW: usize = 80;
/// Files above this are left out: a passage from a 100 MiB dump is noise.
const MAX_FILE: u64 = 16 << 20;
/// How many passages per query go into the fusion.
const POOL: usize = 200;
const RRF_K: f32 = 60.0;
const MAX_SNIPPET: usize = 420;

const TEXT_KINDS: &[&str] = &[
    "md",
    "markdown",
    "txt",
    "text",
    "log",
    "json",
    "yaml",
    "yml",
    "toml",
    "csv",
    "tsv",
    "env",
    "ini",
    "cfg",
    "conf",
    "sh",
    "bash",
    "zsh",
    "py",
    "js",
    "ts",
    "go",
    "rs",
    "sql",
    "xml",
    "html",
    "htm",
    "css",
    "dockerfile",
    "makefile",
    "patch",
    "diff",
    "properties",
];

/// Words a keyword query is better without, in the languages the notes are written in.
const STOP_WORDS: &[&str] = &[
    "и",
    "в",
    "во",
    "на",
    "с",
    "со",
    "по",
    "для",
    "от",
    "до",
    "из",
    "к",
    "о",
    "об",
    "при",
    "как",
    "что",
    "это",
    "не",
    "а",
    "но",
    "или",
    "да",
    "же",
    "ли",
    "бы",
    "the",
    "a",
    "an",
    "of",
    "to",
    "in",
    "on",
    "for",
    "with",
    "and",
    "or",
    "is",
    "are",
    "was",
    "were",
    "be",
    "at",
    "by",
    "from",
    "it",
    "its",
    "this",
    "that",
    "as",
    "how",
    "what",
    "why",
    "which",
    "when",
    "who",
    "does",
    "do",
    "did",
    "can",
    "could",
    "should",
    "about",
    "into",
    "there",
    "где",
    "когда",
    "почему",
    "какой",
    "какая",
    "какие",
    "который",
    "это",
    "ли",
];

// ---------------------------------------------------------------------------------------
// Analyzer

/// One analyzer for title, headings and body, on both sides of the search: lowercase,
/// ё folded into е, a stemmer chosen by the token's script, over-long tokens dropped.
fn analyzer() -> TextAnalyzer {
    TextAnalyzer::builder(SimpleTokenizer::default())
        .filter(LowerCaser)
        .filter(StemByScript)
        .filter(RemoveLongFilter::limit(40))
        .build()
}

/// Stemming per script: Snowball's Russian for a word with a Cyrillic letter, English
/// for anything else.
#[derive(Clone, Copy)]
struct StemByScript;

impl TokenFilter for StemByScript {
    type Tokenizer<T: Tokenizer> = ScriptStemmer<T>;

    fn transform<T: Tokenizer>(self, tokenizer: T) -> Self::Tokenizer<T> {
        ScriptStemmer { tail: tokenizer }
    }
}

#[derive(Clone)]
struct ScriptStemmer<T> {
    tail: T,
}

impl<T: Tokenizer> Tokenizer for ScriptStemmer<T> {
    type TokenStream<'a> = ScriptStream<T::TokenStream<'a>>;

    fn token_stream<'a>(&'a mut self, text: &'a str) -> Self::TokenStream<'a> {
        ScriptStream {
            tail: self.tail.token_stream(text),
            russian: frostem::Stemmer::new(frostem::Algorithm::Russian),
            english: frostem::Stemmer::new(frostem::Algorithm::English),
        }
    }
}

struct ScriptStream<T> {
    tail: T,
    russian: frostem::Stemmer,
    english: frostem::Stemmer,
}

impl<T: TokenStream> TokenStream for ScriptStream<T> {
    fn advance(&mut self) -> bool {
        if !self.tail.advance() {
            return false;
        }
        let token = self.tail.token_mut();
        let folded: String = token
            .text
            .chars()
            .map(|c| if c == 'ё' { 'е' } else { c })
            .collect();
        let stemmer = if folded
            .chars()
            .any(|c| ('\u{0400}'..='\u{04FF}').contains(&c))
        {
            &self.russian
        } else {
            &self.english
        };
        token.text = stemmer.stem(&folded).into_owned();
        true
    }

    fn token(&self) -> &Token {
        self.tail.token()
    }

    fn token_mut(&mut self) -> &mut Token {
        self.tail.token_mut()
    }
}

/// The words a query is made of, as the analyzer sees them (stemmed), without stop
/// words. A stop word is recognised before it is stemmed: "why" stems to "whi", and
/// nobody wants "whi" in a query.
fn terms_of(text: &str) -> Vec<String> {
    let mut plain = TextAnalyzer::builder(SimpleTokenizer::default())
        .filter(LowerCaser)
        .build();
    let mut stemmed = analyzer();
    let mut raw_stream = plain.token_stream(text);
    let mut stream = stemmed.token_stream(text);
    let mut out: Vec<String> = Vec::new();
    while stream.advance() {
        raw_stream.advance();
        let raw = raw_stream.token().text.to_string();
        let word = stream.token().text.to_string();
        if !STOP_WORDS.contains(&raw.as_str())
            && !STOP_WORDS.contains(&word.as_str())
            && !out.contains(&word)
        {
            out.push(word);
        }
    }
    out
}

// ---------------------------------------------------------------------------------------
// Passages

/// A piece of a file worth a hit of its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chunk {
    pub title: String,
    /// The headings above it, `A › B › C`; empty for a file without headings.
    pub headings: String,
    pub body: String,
    /// Counted from 1.
    pub first_line: usize,
    pub last_line: usize,
}

/// A file's kind by extension: `md`, `log`, `json`… `None` when the name says nothing.
fn kind_of(path: &str) -> Option<String> {
    let name = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    if name == "dockerfile" || name.starts_with("dockerfile.") {
        return Some("dockerfile".into());
    }
    if name == "makefile" {
        return Some("makefile".into());
    }
    let ext = name.rsplit_once('.')?.1;
    TEXT_KINDS.contains(&ext).then(|| ext.to_string())
}

/// Whether a file is text worth reading. A known extension is trusted; otherwise the
/// start must be UTF-8 without a NUL byte.
fn is_text(path: &str, head: &[u8]) -> bool {
    if kind_of(path).is_some() {
        return true;
    }
    !head.contains(&0) && std::str::from_utf8(head).is_ok()
}

/// Split a text into passages: Markdown by headings, with a breadcrumb; the rest by
/// windows of lines. A single line longer than the limit is cut at character boundaries.
pub fn chunk(path: &str, text: &str) -> Vec<Chunk> {
    let stem = path.rsplit('/').next().unwrap_or(path);
    if matches!(kind_of(path).as_deref(), Some("md") | Some("markdown")) {
        return chunk_markdown(stem, text);
    }
    let mut out = Vec::new();
    for (first, lines) in windows(
        text.lines().map(|l| l.to_string()).collect(),
        LINES_PER_WINDOW,
    ) {
        if lines.iter().all(|l| l.trim().is_empty()) {
            let _ = first;
            continue;
        }
        out.push(Chunk {
            title: stem.to_string(),
            headings: String::new(),
            body: lines.join("\n"),
            first_line: first,
            last_line: first + lines.len() - 1,
        });
    }
    out
}

/// Line windows: whole lines, each window under `MAX_CHUNK` unless one line is longer.
fn windows(lines: Vec<String>, max_lines: usize) -> Vec<(usize, Vec<String>)> {
    let mut out = Vec::new();
    let mut first = 0;
    let mut size = 0;
    for (i, line) in lines.iter().enumerate() {
        size += line.len() + 1;
        if i + 1 - first >= max_lines {
            // Full by count: this line is the last of the window.
            out.push((first + 1, lines[first..=i].to_vec()));
            first = i + 1;
            size = 0;
        } else if size > MAX_CHUNK && i > first {
            // Full by size: this line opens the next one.
            out.push((first + 1, lines[first..i].to_vec()));
            first = i;
            size = line.len() + 1;
        }
    }
    if first < lines.len() {
        out.push((first + 1, lines[first..].to_vec()));
    }
    out
}

fn chunk_markdown(stem: &str, text: &str) -> Vec<Chunk> {
    /// A section under one heading: its breadcrumb and the lines that follow it.
    struct Section {
        headings: Vec<String>,
        first: usize,
        lines: Vec<String>,
    }
    let mut sections: Vec<Section> = Vec::new();
    let mut stack: Vec<(usize, String)> = Vec::new();
    let mut current = Section {
        headings: Vec::new(),
        first: 1,
        lines: Vec::new(),
    };
    for (i, line) in text.lines().enumerate() {
        let trimmed = line.trim_start();
        let level = trimmed.chars().take_while(|c| *c == '#').count();
        if (1..=6).contains(&level) && trimmed[level..].starts_with(' ') {
            sections.push(current);
            let title = trimmed[level..].trim().to_string();
            stack.retain(|(l, _)| *l < level);
            let headings = stack
                .iter()
                .map(|(_, t)| t.clone())
                .chain(Some(title.clone()))
                .collect();
            stack.push((level, title));
            current = Section {
                headings,
                first: i + 2,
                lines: Vec::new(),
            };
            continue;
        }
        current.lines.push(line.to_string());
    }
    sections.push(current);

    let mut out = Vec::new();
    for section in sections {
        let title = section
            .headings
            .last()
            .cloned()
            .unwrap_or_else(|| stem.to_string());
        let headings = section.headings.join(" › ");
        // A section is a passage when short; long ones are cut by paragraphs.
        let (pieces, _) = section.lines.iter().fold(
            (Vec::<Vec<String>>::new(), 0usize),
            |(mut pieces, size), line| {
                let size = size + line.len() + 1;
                let last = pieces.last_mut();
                match last {
                    Some(prev) if size <= MAX_CHUNK => prev.push(line.clone()),
                    _ => pieces.push(vec![line.clone()]),
                }
                (
                    pieces,
                    if size <= MAX_CHUNK {
                        size
                    } else {
                        line.len() + 1
                    },
                )
            },
        );
        let mut first = section.first;
        for piece in pieces {
            // Blank lines at either edge are not part of the passage, but they still
            // count for where the next piece starts.
            let width = piece.len();
            let Some(start) = piece.iter().position(|l| !l.trim().is_empty()) else {
                first += width;
                continue;
            };
            let end = piece
                .iter()
                .rposition(|l| !l.trim().is_empty())
                .unwrap_or(start);
            let (first_line, last) = (first + start, first + end);
            let piece = &piece[start..=end];
            if true {
                // One line alone over the limit is cut by characters, all on that line.
                if piece.len() == 1 && piece[0].len() > MAX_CHUNK {
                    for part in piece[0]
                        .as_str()
                        .chars()
                        .collect::<Vec<_>>()
                        .chunks(MAX_CHUNK)
                    {
                        out.push(Chunk {
                            title: title.clone(),
                            headings: headings.clone(),
                            body: part.iter().collect(),
                            first_line,
                            last_line: first_line,
                        });
                    }
                } else {
                    out.push(Chunk {
                        title: title.clone(),
                        headings: headings.clone(),
                        body: piece.join("\n"),
                        first_line,
                        last_line: last,
                    });
                }
            }
            first += width;
        }
    }
    out.into_iter()
        .filter(|c| !c.body.trim().is_empty())
        .collect()
}

// ---------------------------------------------------------------------------------------
// The index as a cache

#[derive(Clone, Copy)]
struct Fields {
    path: Field,
    kind: Field,
    title: Field,
    headings: Field,
    body: Field,
    mtime: Field,
    first_line: Field,
    last_line: Field,
}

fn schema() -> (Schema, Fields) {
    let mut builder = Schema::builder();
    // Everything is stored: snippets and the hit's own facts come from the index, not
    // from the file, which may have changed since it was read.
    let text = TextOptions::default().set_stored().set_indexing_options(
        TextFieldIndexing::default()
            .set_tokenizer(ANALYZER)
            .set_index_option(IndexRecordOption::WithFreqsAndPositions),
    );
    let exact = STRING.clone().set_stored();
    let number = NumericOptions::default().set_stored();
    let fields = Fields {
        path: builder.add_text_field("path", exact.clone()),
        kind: builder.add_text_field("kind", exact),
        title: builder.add_text_field("title", text.clone()),
        headings: builder.add_text_field("headings", text.clone()),
        body: builder.add_text_field("body", text.clone()),
        mtime: builder.add_u64_field("mtime", number.clone()),
        first_line: builder.add_u64_field("first_line", number.clone()),
        last_line: builder.add_u64_field("last_line", number),
    };
    (builder.build(), fields)
}

/// What the index knows about one file: enough to tell whether it changed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Stamp {
    /// Modification time, seconds and nanoseconds since the epoch.
    secs: u64,
    nanos: u32,
    len: u64,
    chunks: u32,
}

#[derive(Clone, Default, Debug, Serialize, Deserialize)]
struct Manifest {
    version: String,
    /// Path relative to the workspace, `/`-separated.
    files: BTreeMap<String, Stamp>,
}

/// The index of one chat's workspace.
pub struct ChatIndex {
    root: PathBuf,
    manifest_path: PathBuf,
    index: Index,
    reader: IndexReader,
    fields: Fields,
    manifest: RwLock<Manifest>,
    /// Set by `open` when the index had to be made anew; reported by the first refresh.
    rebuilt: RwLock<bool>,
    /// One refresh at a time.
    writing: tokio::sync::Mutex<()>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct IndexState {
    /// Files and passages in the index.
    pub files: usize,
    pub passages: usize,
    /// What the last refresh did.
    pub added: usize,
    pub changed: usize,
    pub removed: usize,
    /// Files left out: not text, or too large.
    pub skipped: usize,
    /// The index was made from scratch by the last refresh.
    pub rebuilt: bool,
}

impl ChatIndex {
    /// Open the index of a workspace, making it anew when there is none or its version
    /// is gone. The folder itself is not read here: that is `refresh`.
    pub fn open(dir: &Path, root: &Path) -> Result<Self, String> {
        let (schema, fields) = schema();
        let manifest_path = dir.join("manifest.json");
        let found = std::fs::read_to_string(&manifest_path)
            .ok()
            .and_then(|src| serde_json::from_str::<Manifest>(&src).ok());
        let opened = found
            .as_ref()
            .filter(|m| m.version == VERSION)
            .and_then(|_| Index::open_in_dir(dir.join("tantivy")).ok());
        let kept = opened.is_some();
        let index = match opened {
            Some(index) => index,
            None => {
                let _ = std::fs::remove_dir_all(dir);
                std::fs::create_dir_all(dir.join("tantivy")).map_err(|e| e.to_string())?;
                Index::create_in_dir(dir.join("tantivy"), schema).map_err(|e| e.to_string())?
            }
        };
        index.tokenizers().register(ANALYZER, analyzer());
        // Reload by hand: a refresh is not done until the reader sees it.
        let reader = index
            .reader_builder()
            .reload_policy(ReloadPolicy::Manual)
            .try_into()
            .map_err(|e| e.to_string())?;
        Ok(Self {
            root: root.to_path_buf(),
            manifest_path,
            index,
            reader,
            fields,
            manifest: RwLock::new(found.filter(|_| kept).unwrap_or_default()),
            rebuilt: RwLock::new(!kept),
            writing: tokio::sync::Mutex::new(()),
        })
    }

    /// Bring the index up to date with the folder, by mtime and size. New and changed
    /// files are indexed (a file is dropped by path and added back, so a refresh cut
    /// short never leaves doubles), vanished ones dropped. One commit for the lot; the
    /// manifest is written after it, so the worst a crash does is redo the same files.
    pub async fn refresh(&self) -> Result<IndexState, String> {
        let _guard = self.writing.lock().await;
        let index = self.index.clone();
        let root = self.root.clone();
        let current = self
            .manifest
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let fields = self.fields;
        let (state, next) =
            tokio::task::spawn_blocking(move || refresh_sync(&index, &root, fields, current))
                .await
                .map_err(|e| e.to_string())??;
        self.reader.reload().map_err(|e| e.to_string())?;
        let text = serde_json::to_string_pretty(&next).map_err(|e| e.to_string())?;
        atomic_write(&self.manifest_path, text.as_bytes())
            .await
            .map_err(|e| e.message)?;
        *self.manifest.write().unwrap_or_else(|e| e.into_inner()) = next;
        *self.rebuilt.write().unwrap_or_else(|e| e.into_inner()) = false;
        Ok(state)
    }

    pub fn state(&self) -> IndexState {
        let manifest = self.manifest.read().unwrap_or_else(|e| e.into_inner());
        IndexState {
            files: manifest.files.len(),
            passages: manifest.files.values().map(|s| s.chunks as usize).sum(),
            rebuilt: *self.rebuilt.read().unwrap_or_else(|e| e.into_inner()),
            ..Default::default()
        }
    }
}

/// Every text file of the workspace with its stamp, as the folder stands now. Folders
/// nobody searches (`workspace::OPAQUE`) and what `.gitignore` leaves out are skipped.
fn crawl(root: &Path) -> Result<(BTreeMap<String, Stamp>, usize), String> {
    let walker = ignore::WalkBuilder::new(root)
        .hidden(false)
        .require_git(false)
        .git_ignore(true)
        .git_global(false)
        .git_exclude(false)
        .ignore(true)
        .parents(false)
        .filter_entry(|e| {
            !(e.file_type().is_some_and(|t| t.is_dir())
                && workspace::OPAQUE.contains(&e.file_name().to_string_lossy().as_ref()))
        })
        .build();
    let mut files = BTreeMap::new();
    let mut skipped = 0;
    for entry in walker.flatten() {
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        let path = entry.path();
        let Ok(rel) = path.strip_prefix(root) else {
            continue;
        };
        let rel = rel.to_string_lossy().replace('\\', "/");
        let Ok(meta) = entry.metadata() else { continue };
        if meta.len() > MAX_FILE || !starts_as_text(path, &rel) {
            skipped += 1;
            continue;
        }
        let modified = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .unwrap_or_default();
        files.insert(
            rel,
            Stamp {
                secs: modified.as_secs(),
                nanos: modified.subsec_nanos(),
                len: meta.len(),
                chunks: 0,
            },
        );
    }
    Ok((files, skipped))
}

/// The first bytes of the file, read only as far as needed to tell text from the rest.
fn starts_as_text(full: &Path, rel: &str) -> bool {
    if kind_of(rel).is_some() {
        return true;
    }
    let Ok(mut file) = std::fs::File::open(full) else {
        return false;
    };
    let mut head = vec![0u8; 8192];
    let n = std::io::Read::read(&mut file, &mut head).unwrap_or(0);
    is_text(rel, &head[..n])
}

/// The blocking half of a refresh: crawl, diff, write, commit. Returns the state and
/// the manifest as it should be saved.
fn refresh_sync(
    index: &Index,
    root: &Path,
    fields: Fields,
    current: Manifest,
) -> Result<(IndexState, Manifest), String> {
    let (now, skipped) = crawl(root)?;
    let mut state = IndexState {
        skipped,
        ..Default::default()
    };
    let mut next = Manifest {
        version: VERSION.to_string(),
        files: BTreeMap::new(),
    };
    let mut writer = index
        .writer_with_num_threads::<TantivyDocument>(WRITER_THREADS, WRITER_HEAP)
        .map_err(|e| e.to_string())?;
    for (path, stamp) in &now {
        match current.files.get(path) {
            Some(known)
                if known.secs == stamp.secs
                    && known.nanos == stamp.nanos
                    && known.len == stamp.len =>
            {
                next.files.insert(path.clone(), known.clone());
            }
            _ => {
                if current.files.contains_key(path) {
                    state.changed += 1;
                } else {
                    state.added += 1;
                }
                writer.delete_term(Term::from_field_text(fields.path, path));
                let text = std::fs::read(root.join(path)).map_err(|e| format!("{}: {e}", path))?;
                let text = String::from_utf8_lossy(&text);
                let kind = kind_of(path).unwrap_or_else(|| "text".into());
                let mut chunks = 0;
                for piece in chunk(path, &text) {
                    let mut doc = TantivyDocument::default();
                    doc.add_field_value(fields.path, path.as_str());
                    doc.add_field_value(fields.kind, kind.as_str());
                    doc.add_field_value(fields.title, piece.title.as_str());
                    doc.add_field_value(fields.headings, piece.headings.as_str());
                    doc.add_field_value(fields.body, piece.body.as_str());
                    doc.add_field_value(fields.mtime, &stamp.secs);
                    doc.add_field_value(fields.first_line, &(piece.first_line as u64));
                    doc.add_field_value(fields.last_line, &(piece.last_line as u64));
                    writer.add_document(doc).map_err(|e| e.to_string())?;
                    chunks += 1;
                }
                let mut with_count = stamp.clone();
                with_count.chunks = chunks;
                next.files.insert(path.clone(), with_count);
            }
        }
    }
    for path in current.files.keys().filter(|p| !now.contains_key(*p)) {
        writer.delete_term(Term::from_field_text(fields.path, path));
        state.removed += 1;
    }
    state.rebuilt = current.version != VERSION;
    writer.commit().map_err(|e| e.to_string())?;
    state.files = next.files.len();
    state.passages = next.files.values().map(|s| s.chunks as usize).sum();
    Ok((state, next))
}

// ---------------------------------------------------------------------------------------
// Search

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

/// A typo is looked for only in a stem this long: one edit of a shorter word is another
/// word — found live, "incident" reached "inside" through their stems, "incid" and "insid".
const FUZZY_MIN_CHARS: usize = 6;
/// …and only in a term that starts the same way, as a typo leaves the beginning of a word.
const FUZZY_SAME_START: usize = 3;

/// One clause of a formulation — a word, a phrase or a `prefix*` — with the stems it
/// stands for, as the answer names them.
struct Clause {
    words: Vec<String>,
    query: Box<dyn Query>,
}

/// The pipeline for one formulation: AND, then OR, then a fuzzy pass — the first stage
/// with hits — clause by clause, so the answer can say which of them found a passage.
/// OR over many words matches on any stray one: from three clauses on, a passage has to
/// satisfy at least two. A word ending in `*` is a prefix at every stage.
fn stage(
    searcher: &Searcher,
    index: &Index,
    f: &Fields,
    text: &str,
) -> Option<(String, Box<dyn Query>, Vec<Clause>)> {
    let plain = clean(text);
    let mut parser = QueryParser::for_index(index, vec![f.title, f.headings, f.body]);
    parser.set_field_boost(f.title, 3.0);
    parser.set_field_boost(f.headings, 2.0);
    parser.set_conjunction_by_default();
    // A word on its own is a clause, so is a quoted phrase; a stop word is none.
    let exact: Vec<Clause> = pieces(&plain)
        .into_iter()
        .filter(|piece| piece.starts_with('"') || !terms_of(piece).is_empty())
        .map(|piece| Clause {
            words: terms_of(&piece),
            query: parser.parse_query_lenient(&piece).0,
        })
        .collect();
    // Made twice: a prefix clause belongs to the strict stages and to the fuzzy one.
    let prefixes = || {
        text.split_whitespace()
            .filter(|w| w.ends_with('*'))
            .filter_map(|w| {
                let prefix = w.trim_end_matches('*').to_ascii_lowercase();
                (!prefix.is_empty()).then(|| Clause {
                    words: vec![
                        terms_of(&prefix)
                            .first()
                            .cloned()
                            .unwrap_or_else(|| prefix.clone()),
                    ],
                    query: term_clause(searcher, f, &prefix, 0),
                })
            })
            .collect::<Vec<Clause>>()
    };
    let mut strict: Vec<Clause> = exact;
    strict.extend(prefixes());
    if strict.is_empty() {
        return None;
    }
    for (mode, conjunction) in [("and", true), ("or", false)] {
        let query = combine(&strict, conjunction);
        if searcher.search(query.as_ref(), &Count).is_ok_and(|n| n > 0) {
            return Some((mode.into(), query, strict));
        }
    }
    // A typo: one edit away, for a word long enough to tell a typo from another word.
    // A word with several stems, like `kube-proxy`, stays what it is.
    let mut loose: Vec<Clause> = pieces(&plain)
        .into_iter()
        .filter_map(|piece| {
            if piece.starts_with('"') {
                return Some(Clause {
                    words: terms_of(&piece),
                    query: parser.parse_query_lenient(&piece).0,
                });
            }
            let stems = terms_of(&piece);
            if stems.is_empty() {
                return None;
            }
            if stems.len() > 1 {
                return Some(Clause {
                    words: stems,
                    query: parser.parse_query_lenient(&piece).0,
                });
            }
            let query = term_clause(searcher, f, &stems[0], 1);
            Some(Clause {
                words: stems,
                query,
            })
        })
        .collect();
    loose.extend(prefixes());
    if loose.is_empty() {
        return None;
    }
    let query = combine(&loose, false);
    searcher
        .search(query.as_ref(), &Count)
        .is_ok_and(|n| n > 0)
        .then(|| ("fuzzy".into(), query, loose))
}

/// The clauses together: all of them, or any — with two of them once there are three.
fn combine(clauses: &[Clause], conjunction: bool) -> Box<dyn Query> {
    let parts: Vec<Box<dyn Query>> = clauses.iter().map(|c| c.query.box_clone()).collect();
    if conjunction {
        Box::new(BooleanQuery::intersection(parts))
    } else if parts.len() >= 3 {
        Box::new(BooleanQuery::union_with_minimum_required_clauses(parts, 2))
    } else {
        Box::new(BooleanQuery::union(parts))
    }
}

/// The formulation as the parser sees it: a quoted phrase whole, the rest by whitespace.
fn pieces(plain: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut in_phrase = false;
    for c in plain.chars() {
        match c {
            '"' => {
                in_phrase = !in_phrase;
                current.push(c);
                if !in_phrase {
                    out.push(std::mem::take(&mut current));
                }
            }
            c if c.is_whitespace() && !in_phrase => {
                if !current.is_empty() {
                    out.push(std::mem::take(&mut current));
                }
            }
            c => current.push(c),
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

/// No clause grows past this many terms: a prefix as short as `a*` is not a word.
const MAX_EXPANDED: usize = 256;

/// The three text fields and what a hit in each is worth.
fn fields_of(f: &Fields) -> [(Field, Score); 3] {
    [(f.title, 3.0), (f.headings, 2.0), (f.body, 1.0)]
}

/// A stem as a clause of plain term queries over the three fields: every term the fuzzy
/// automaton accepts — `distance` 0 for a prefix, 1 for a typo — with a title counting
/// three times and a heading twice. Not a `FuzzyTermQuery`: it gives the snippet
/// generator no terms, and a hit comes back without a passage. A typo is looked for
/// only in a stem long enough to tell one from another word; a short word is itself.
fn term_clause(searcher: &Searcher, f: &Fields, stem: &str, distance: u8) -> Box<dyn Query> {
    let typo = distance == 1 && stem.chars().count() >= FUZZY_MIN_CHARS;
    let mut parts: Vec<Box<dyn Query>> = Vec::new();
    for (field, boost) in fields_of(f) {
        let found = match (distance, typo) {
            (0, _) => expanded(
                searcher,
                field,
                &FuzzyTermQuery::new_prefix(Term::from_field_text(field, stem), 0, true),
            ),
            (_, true) => expanded(
                searcher,
                field,
                &FuzzyTermQuery::new(Term::from_field_text(field, stem), 1, true),
            )
            .into_iter()
            .filter(|term| starts_alike(term, stem))
            .collect(),
            (_, false) => vec![Term::from_field_text(field, stem)],
        };
        parts.extend(found.into_iter().map(|term| {
            Box::new(BoostQuery::new(
                Box::new(TermQuery::new(term, IndexRecordOption::Basic)),
                boost,
            )) as Box<dyn Query>
        }));
    }
    Box::new(BooleanQuery::union(parts))
}

/// The first letters of a term are the stem's own.
fn starts_alike(term: &Term, stem: &str) -> bool {
    match term.value().as_str() {
        Some(text) => text
            .chars()
            .zip(stem.chars())
            .take(FUZZY_SAME_START)
            .all(|(a, b)| a == b),
        None => false,
    }
}

/// The terms of a field a fuzzy automaton accepts, over every segment.
fn expanded(searcher: &Searcher, field: Field, fuzzy: &FuzzyTermQuery) -> Vec<Term> {
    let mut out: Vec<Term> = Vec::new();
    for segment in searcher.segment_readers() {
        let (Ok(automaton), Ok(inverted)) = (fuzzy.automaton(), segment.inverted_index(field))
        else {
            continue;
        };
        let Ok(mut stream) = inverted.terms().search(automaton).into_stream() else {
            continue;
        };
        while let Some((bytes, _)) = stream.next() {
            if let Ok(text) = std::str::from_utf8(bytes) {
                out.push(Term::from_field_text(field, text));
            }
        }
    }
    out.sort();
    out.dedup();
    out.truncate(MAX_EXPANDED);
    out
}

/// What the parser may see: proper `"…"` phrases stay, stray brackets and quotes go —
/// a leftover quote would turn the rest of a query into a phrase that does not exist.
fn clean(text: &str) -> String {
    let mut out = String::new();
    let mut in_phrase = false;
    for c in text.chars() {
        match c {
            '"' => {
                in_phrase = !in_phrase;
                out.push(c);
            }
            '[' | ']' | '{' | '}' | ',' if !in_phrase => {}
            c => out.push(c),
        }
    }
    let odd = out.matches('"').count() % 2 == 1;
    if odd { out.replace('"', "") } else { out }
}

/// The passage with the words that found it marked `**so**`: the model sees what matched,
/// and the page shows it emphasized.
fn marked(snippet: &Snippet) -> String {
    let text = snippet.fragment();
    let mut out = String::new();
    let mut at = 0;
    for range in snippet.highlighted() {
        if range.start < at || range.end > text.len() {
            continue;
        }
        out.push_str(&text[at..range.start]);
        out.push_str("**");
        out.push_str(&text[range.clone()]);
        out.push_str("**");
        at = range.end;
    }
    out.push_str(&text[at..]);
    out
}

/// A snippet as the model should read it: trimmed lines, single blank lines.
fn tidy(text: &str) -> String {
    let mut out = String::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            if !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
            continue;
        }
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(line);
    }
    out
}

/// The answer to the model, in words rather than JSON.
pub fn render(results: &Results, queries: &[String]) -> String {
    let index = &results.index;
    let mut out = format!(
        "{} file{}, {} passage{} · {} · index: {} files, {} passages{} · {} ms\n",
        results.files,
        if results.files == 1 { "" } else { "s" },
        results.passages,
        if results.passages == 1 { "" } else { "s" },
        queries
            .iter()
            .enumerate()
            .map(|(i, _)| format!(
                "q{} {}",
                i + 1,
                results.modes.get(i).map(String::as_str).unwrap_or("none")
            ))
            .collect::<Vec<_>>()
            .join(", "),
        index.files,
        index.passages,
        if index.rebuilt { " (just rebuilt)" } else { "" },
        results.took_ms,
    );
    for (i, q) in queries.iter().enumerate() {
        out.push_str(&format!("  q{}: {q}\n", i + 1));
    }
    if results.hits.is_empty() {
        out.push_str("\nNothing matched. Try other words, another language, or workspace_grep for an exact string.\n");
        return out;
    }
    for (i, hit) in results.hits.iter().enumerate() {
        out.push_str(&format!(
            "\n{}. {}{}   lines {}–{}   score {:.3}\n",
            i + 1,
            hit.path,
            crumbs(hit),
            hit.first_line,
            hit.last_line,
            hit.score
        ));
        let matched = hit
            .matched
            .iter()
            .map(|m| format!("q{} ({}): {}", m.query, m.mode, m.words.join(", ")))
            .collect::<Vec<_>>()
            .join(" · ");
        out.push_str(&format!("   matched {matched}"));
        if hit.hits_in_file > 1 {
            out.push_str(&format!(
                "   · {} more passages in this file",
                hit.hits_in_file - 1
            ));
        }
        out.push('\n');
        for line in hit.snippet.lines() {
            out.push_str(&format!("   | {line}\n"));
        }
    }
    out
}

/// The headings above the title, for the line of a hit.
fn crumbs(hit: &Hit) -> String {
    let Some(inner) = hit
        .headings
        .strip_suffix(&hit.title)
        .map(str::trim_end)
        .filter(|inner| !inner.is_empty())
    else {
        return String::new();
    };
    format!(" › {}", inner.trim_end_matches("›").trim_end())
}

// ---------------------------------------------------------------------------------------
// Exact search

/// A line that matched a regular expression.
#[derive(Clone, Debug, Serialize)]
pub struct Line {
    pub path: String,
    pub line: usize,
    /// The line, or a window of it around the first match.
    pub text: String,
}

/// A regular expression over the text files of the workspace, line by line: for what
/// tokenising loses — an IP, a hash, `10.0.0.12`. Case-insensitive, as the memory
/// search always was.
pub fn grep(
    root: &Path,
    query: &str,
    under: Option<&str>,
    max: usize,
) -> Result<Vec<Line>, String> {
    let re = regex::RegexBuilder::new(query)
        .case_insensitive(true)
        .build()
        .map_err(|e| format!("invalid regex: {e}"))?;
    let under = under
        .map(|u| u.trim_end_matches('/'))
        .filter(|u| !u.is_empty());
    let (files, _) = crawl(root)?;
    let mut out = Vec::new();
    for path in files.keys() {
        if under.is_some_and(|u| path != u && !path.starts_with(&format!("{u}/"))) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(root.join(path)) else {
            continue;
        };
        for (i, line) in text.lines().enumerate() {
            if re.is_match(line) {
                out.push(Line {
                    path: path.clone(),
                    line: i + 1,
                    text: window(line, &re, 220),
                });
                if out.len() >= max {
                    return Ok(out);
                }
            }
        }
    }
    Ok(out)
}

/// The line itself when short; otherwise `width` characters around the first match.
fn window(line: &str, re: &regex::Regex, width: usize) -> String {
    let line = line.trim();
    if line.chars().count() <= width {
        return line.to_string();
    }
    let chars: Vec<char> = line.chars().collect();
    let hit = re
        .find(line)
        .map_or(0, |m| line[..m.start()].chars().count());
    let start = hit.saturating_sub(width / 2).min(chars.len() - width);
    format!(
        "…{}",
        chars[start..start + width].iter().collect::<String>()
    )
}

// ---------------------------------------------------------------------------------------
// The tools

use crate::tools::{self, Registry, ToolCtx, ToolSpec, obj, required};
use serde_json::json;

/// `workspace_search` — ranked; `workspace_grep` — exact. Both read-only, both in plan mode.
pub fn register(r: &mut Registry) {
    r.register(
        ToolSpec::new(
            "workspace_search",
            "workspace",
            true,
            "Ranked search over every text file of this chat's workspace — notes, logs, \
             configs, scripts — in English and in Russian (stemmed, ё = е). Use it to find \
             your own notes and artifacts instead of listing and reading files. Give up to \
             five formulations: other words, the other language (the notes may not be in \
             the language you think in). Each goes through AND, then OR, then a pass for \
             typos; results are fused, one best passage per file, with the lines to read on \
             from, the words that found it and a snippet with them marked **so**. A phrase \
             in quotes must appear as it is; `kube*` matches what starts so. A misspelled \
             word is found only from six letters on. For an exact string — an IP, a hash — \
             use workspace_grep.",
            json!({
                "type": "object",
                "properties": {
                    // A single formulation or a list: the schema says so properly, or a
                    // strict server refuses the whole request.
                    "queries": {
                        "anyOf": [
                            { "type": "string" },
                            { "type": "array", "items": { "type": "string" } }
                        ],
                        "description": "One to five formulations, e.g. [\"oomkilled pod restart\", \"перезапуск пода\"]."
                    },
                    "path": { "type": "string", "description": "Only files under this folder, relative to the workspace." },
                    "kind": { "type": "string", "description": "Only files of this kind: md, log, json, …" },
                    "since": { "type": "string", "description": "Only files modified since: `7d`, `12h`, or `2026-11-01`." },
                    "sort": { "type": "string", "description": "`score` (best first, the default) or `recent`." },
                    "limit": { "type": "integer", "description": "Files to return, 1–30. Default 8." }
                },
                "required": ["queries"]
            })
        ),
        |ctx: ToolCtx, args: serde_json::Value| async move {
            let queries = match args.get("queries") {
                Some(serde_json::Value::String(one)) => vec![one.clone()],
                Some(serde_json::Value::Array(many)) => many.iter().filter_map(serde_json::Value::as_str).map(str::to_string).collect(),
                _ => return Err("`queries` must be a string or a list of strings".into()),
            };
            // Models now and then send the list as a string holding JSON.
            let queries: Vec<String> = queries
                .into_iter()
                .flat_map(|q| match serde_json::from_str::<Vec<String>>(&q) {
                    Ok(many) => many,
                    Err(_) => vec![q],
                })
                .collect();
            let queries: Vec<String> = queries.into_iter().map(|q| q.trim().to_string()).filter(|q| !q.is_empty()).take(5).collect();
            if queries.is_empty() {
                return Err("give at least one formulation in `queries`".into());
            }
            let since = match tools::arg(&args, "since") {
                Some(text) => Some(parse_since(text)?),
                None => None,
            };
            let ask = Ask {
                queries: queries.clone(),
                path: tools::arg(&args, "path").map(str::to_string),
                kind: tools::arg(&args, "kind").map(|k| k.trim_start_matches('.').to_ascii_lowercase()),
                since,
                recent: tools::arg(&args, "sort") == Some("recent"),
                limit: args.get("limit").and_then(serde_json::Value::as_u64).unwrap_or(8) as usize,
            };
            let index = ctx.app.search_index(&ctx.chat_id).await?;
            let state = index.refresh().await?;
            let started = Instant::now();
            let results = index.clone().search(ask).await;
            tracing::info!(target: "chat::search", chat = %ctx.chat_id, queries = ?queries, modes = ?results.modes, files = results.files, took_ms = results.took_ms, refreshed = ?(state.added, state.changed, state.removed), "workspace_search");
            let _ = started;
            Ok(render(&results, &queries))
        },
    );

    r.register(
        ToolSpec::new(
            "workspace_grep",
            "workspace",
            true,
            "A regular expression over every text file of the workspace, line by line — \
             for exact things that words lose: an IP, a commit hash, `10.0.0.12`, a flag. \
             Case-insensitive. Returns `path:line: snippet`, at most `max` hits. For \
             finding notes by meaning, use workspace_search.",
            obj(
                &[
                    (
                        "query",
                        "string",
                        "A regular expression, e.g. \"10\\\\.0\\\\.0\\\\.\\\\d+\".",
                    ),
                    (
                        "path",
                        "string",
                        "Optional folder to look under, relative to the workspace.",
                    ),
                    ("max", "integer", "Hits to return, up to 200. Default 40."),
                ],
                &["query"],
            ),
        ),
        |ctx: ToolCtx, args: serde_json::Value| async move {
            let query = required(&args, "query")?.to_string();
            let under = tools::arg(&args, "path").map(str::to_string);
            let max = args
                .get("max")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(40)
                .clamp(1, 200) as usize;
            let root = ctx.app.store.workspace_dir(&ctx.chat_id);
            let pattern = query.clone();
            let hits =
                tokio::task::spawn_blocking(move || grep(&root, &pattern, under.as_deref(), max))
                    .await
                    .map_err(|e| e.to_string())??;
            if hits.is_empty() {
                return Ok(format!("No line matches `{query}`."));
            }
            let mut out = hits
                .iter()
                .map(|h| format!("{}:{}: {}", h.path, h.line, h.text))
                .collect::<Vec<_>>()
                .join("\n");
            if hits.len() == max {
                out.push_str(&format!(
                    "\n\n({max} hits; narrow the query or pass a larger `max`)"
                ));
            }
            Ok(out)
        },
    );
}

/// The index of a chat, as the page's search box needs it.
pub async fn run(app: &crate::engine::App, chat: &str, ask: Ask) -> Results {
    match app.search_index(chat).await {
        Ok(index) => match index.refresh().await {
            Ok(_) => index.search(ask).await,
            Err(error) => Results {
                hits: vec![],
                files: 0,
                passages: 0,
                modes: vec![format!("failed: {error}")],
                index: IndexState::default(),
                took_ms: 0,
            },
        },
        Err(error) => Results {
            hits: vec![],
            files: 0,
            passages: 0,
            modes: vec![format!("failed: {error}")],
            index: IndexState::default(),
            took_ms: 0,
        },
    }
}

#[cfg(test)]
mod tests {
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
    async fn index_over(
        dir: &Path,
        files: &[(&str, &str)],
    ) -> (Arc<ChatIndex>, PathBuf, IndexState) {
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
        let hits = grep(&root, r"10\.0\.0\.\d+", None, 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!((hits[0].path.as_str(), hits[0].line), ("hosts/prod.md", 3));
        assert!(hits[0].text.contains("10.0.0.12"));
        assert!(
            grep(&root, r"10\.0\.0\.\d+", Some("notes.md"), 10)
                .unwrap()
                .is_empty()
        );
        assert!(
            grep(&root, "NODE", None, 10).unwrap().len() == 1,
            "case-insensitive"
        );
        assert!(grep(&root, "(unclosed", None, 10).is_err());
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
}
