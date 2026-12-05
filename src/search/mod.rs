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

/// A typo is looked for only in a stem this long: one edit of a shorter word is another
/// word — found live, "incident" reached "inside" through their stems, "incid" and "insid".
const FUZZY_MIN_CHARS: usize = 6;
/// …and only in a term that starts the same way, as a typo leaves the beginning of a word.
const FUZZY_SAME_START: usize = 3;

/// No clause grows past this many terms: a prefix as short as `a*` is not a word.
const MAX_EXPANDED: usize = 256;

pub use ask::{Ask, Hit, Results, parse_since};
pub use grep::grep;
pub use index::{ChatIndex, IndexState};
pub use render::render;
pub use text::chunk;
pub use tools::{register, run};

/// Shared inside this module; `mod.rs` is the only place that says who exports what.
use clause::stage;
use index::{Fields, crawl};
use render::{clean, marked, tidy};
use text::{analyzer, is_text, kind_of, terms_of};

mod ask;
mod clause;
mod grep;
mod index;
mod render;
mod text;
mod tools;

/// The test module names this one by hand; the binary reaches it inside `ask`.
#[cfg(test)]
pub use ask::Matched;

#[cfg(test)]
mod tests;
