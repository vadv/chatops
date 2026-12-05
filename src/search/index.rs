//! The tantivy index on disk: its schema, the manifest that says what is already in it, and the crawl that keeps it current.

use super::*;

#[derive(Clone, Copy)]
pub(super) struct Fields {
    pub(super) path: Field,
    pub(super) kind: Field,
    pub(super) title: Field,
    pub(super) headings: Field,
    pub(super) body: Field,
    pub(super) mtime: Field,
    pub(super) first_line: Field,
    pub(super) last_line: Field,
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
pub(super) struct Stamp {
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
    pub(super) index: Index,
    pub(super) reader: IndexReader,
    pub(super) fields: Fields,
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
pub(super) fn crawl(root: &Path) -> Result<(BTreeMap<String, Stamp>, usize), String> {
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
