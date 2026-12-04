//! How text becomes tokens, and a file becomes chunks: the analyser, the per-script stemmer, the markdown-aware splitter.

use super::*;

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
pub(super) fn analyzer() -> TextAnalyzer {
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
pub(super) fn terms_of(text: &str) -> Vec<String> {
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
pub(super) fn kind_of(path: &str) -> Option<String> {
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
pub(super) fn is_text(path: &str, head: &[u8]) -> bool {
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
