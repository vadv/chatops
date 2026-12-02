//! A chat's workspace: the one directory the agent owns and the only one its containers
//! see, at `/workspace`. Memory lives inside it. The service treats what is in there as
//! data — it reads and writes files and runs nothing — and never follows a link out.

use std::path::{Component, Path, PathBuf};

use serde::Serialize;

use crate::store::{self, atomic_write};

/// The chat's memory, a folder of the workspace like any other to the agent.
pub const MEMORY_DIR: &str = "memory";
/// Largest file the service writes into the workspace in one go.
pub const MAX_WRITE: usize = 256 * 1024;
/// Largest file it will read whole; beyond that the agent reads from inside a container.
pub const MAX_READ: usize = 4 << 20;
const MAX_LIST: usize = 400;
const MAX_DEPTH: usize = 4;
/// Listed, but not descended into: what is inside them is no business of a listing.
pub(crate) const OPAQUE: [&str; 5] = [".git", "node_modules", ".venv", "__pycache__", "target"];

/// What a new workspace starts from: an image with the makings of a shell. The agent
/// adds what it needs and rebuilds — or, being root in there, installs on the spot.
pub const STARTER_DOCKERFILE: &str = "\
# The tools of this chat's `workspace` container, and the container is the agent's own:
# root inside, the chat's folder at /workspace. Two ways to get a tool:
#   1. right here, then rebuild and replace (it survives a remake of the container):
#        container_build(tag=\"workspace\")
#        container_run(name=\"workspace\", image=\"workspace\", replace=true)
#   2. on the spot, in the running container (lost when it is remade):
#        container_exec(name=\"workspace\", script=\"apt-get update && apt-get install -y <pkg>\")
# Build arguments CHAT_UID / CHAT_GID name the owner of the workspace files, should a
# Dockerfile want a user of its own.
FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends \\
        ca-certificates curl git python3 python3-pip jq ripgrep less procps openssh-client \\
    && rm -rf /var/lib/apt/lists/*
WORKDIR /workspace
CMD [\"sleep\", \"infinity\"]
";

pub const STARTER_DOCKERIGNORE: &str = "\
# Notes are never baked into an image.
memory
.git
";

pub struct Workspace {
    root: PathBuf,
}

/// One line of a listing.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Entry {
    /// Relative to the workspace, with `/`.
    pub path: String,
    pub dir: bool,
    /// A symbolic link: listed, never followed.
    pub link: bool,
    pub size: u64,
}

/// A page of a text file.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct FileView {
    pub path: String,
    pub text: String,
    pub total_lines: usize,
    /// The lines shown, counted from 1.
    pub from: usize,
    pub to: usize,
    /// A file that is not text.
    pub binary: bool,
}

impl Workspace {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The directory with its memory folder, and the starter files when they are missing.
    pub async fn ensure(&self) -> Result<(), String> {
        tokio::fs::create_dir_all(self.root.join(MEMORY_DIR))
            .await
            .map_err(|e| e.to_string())?;
        for (name, body) in [
            ("Dockerfile", STARTER_DOCKERFILE),
            (".dockerignore", STARTER_DOCKERIGNORE),
        ] {
            let path = self.root.join(name);
            if tokio::fs::symlink_metadata(&path).await.is_err() {
                tokio::fs::write(&path, body)
                    .await
                    .map_err(|e| format!("{}: {e}", path.display()))?;
            }
        }
        Ok(())
    }

    pub async fn resolve(&self, rel: &str, create: bool) -> Result<(PathBuf, String), String> {
        confine(&self.root, rel, create).await
    }

    /// Everything in the workspace, up to a few levels and a few hundred lines.
    pub async fn list(&self) -> Result<Vec<Entry>, String> {
        let mut out = Vec::new();
        let mut stack = vec![(self.root.clone(), 0usize)];
        while let Some((dir, depth)) = stack.pop() {
            let mut rd = tokio::fs::read_dir(&dir)
                .await
                .map_err(|e| format!("{}: {e}", dir.display()))?;
            let mut entries = Vec::new();
            while let Some(entry) = rd.next_entry().await.map_err(|e| e.to_string())? {
                let path = entry.path();
                let rel = path
                    .strip_prefix(&self.root)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .replace('\\', "/");
                let name = entry.file_name().to_string_lossy().into_owned();
                let Ok(meta) = tokio::fs::symlink_metadata(&path).await else {
                    continue;
                };
                let kind = meta.file_type();
                let (listed, inside) = if kind.is_symlink() {
                    (
                        Entry {
                            path: rel,
                            dir: false,
                            link: true,
                            size: meta.len(),
                        },
                        None,
                    )
                } else if meta.is_dir() {
                    let inside = (depth < MAX_DEPTH && !OPAQUE.contains(&name.as_str()))
                        .then(|| path.clone());
                    (
                        Entry {
                            path: rel,
                            dir: true,
                            link: false,
                            size: 0,
                        },
                        inside,
                    )
                } else {
                    (
                        Entry {
                            path: rel,
                            dir: false,
                            link: false,
                            size: meta.len(),
                        },
                        None,
                    )
                };
                entries.push((listed, inside));
            }
            entries.sort_by(|a, b| b.0.path.cmp(&a.0.path));
            for (entry, inside) in entries {
                if out.len() >= MAX_LIST {
                    return Ok(out);
                }
                out.push(entry);
                if let Some(inside) = inside {
                    stack.push((inside, depth + 1));
                }
            }
        }
        Ok(out)
    }

    /// Lines `offset..offset+limit` of a text file, counted from 1.
    pub async fn read(&self, rel: &str, offset: usize, limit: usize) -> Result<FileView, String> {
        let (path, clean) = self.resolve(rel, false).await?;
        let meta = tokio::fs::symlink_metadata(&path)
            .await
            .map_err(|e| not_found(&e, rel))?;
        if !meta.is_file() {
            return Err(format!("`{clean}` is not a regular file"));
        }
        let bytes = tokio::fs::read(&path)
            .await
            .map_err(|e| format!("`{clean}`: {e}"))?;
        if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
            // A BOM is text too; drop it so line numbering is honest.
            return self.page(&bytes[3..], clean, offset, limit, true);
        }
        self.page(&bytes, clean, offset, limit, false)
    }

    fn page(
        &self,
        bytes: &[u8],
        path: String,
        offset: usize,
        limit: usize,
        _bom: bool,
    ) -> Result<FileView, String> {
        page(bytes, &path, offset, limit)
    }

    /// Put a text file there (up to 256 KiB). Returns its path and size in bytes.
    pub async fn write(
        &self,
        rel: &str,
        content: &str,
        overwrite: bool,
    ) -> Result<(String, usize), String> {
        if content.len() > MAX_WRITE {
            return Err(format!(
                "file is {} KiB; the limit for one write is {}",
                content.len() >> 10,
                MAX_WRITE >> 10
            ));
        }
        self.write_bytes(rel, content.as_bytes(), overwrite).await
    }

    /// Put bytes there: a text file, or an attachment the operator uploaded (up to 32 MiB).
    pub async fn write_bytes(
        &self,
        rel: &str,
        bytes: &[u8],
        overwrite: bool,
    ) -> Result<(String, usize), String> {
        let limit = if overwrite { MAX_ATTACHMENT } else { MAX_WRITE }.max(MAX_WRITE);
        if bytes.len() > limit {
            return Err(format!(
                "file is {} KiB; the limit for one write is {}",
                bytes.len() >> 10,
                limit >> 10
            ));
        }
        let (path, clean) = self.resolve(rel, true).await?;
        match tokio::fs::symlink_metadata(&path).await {
            Ok(_) if !overwrite => {
                return Err(format!("`{clean}` exists; overwrite=true replaces it"));
            }
            Ok(meta) if !meta.is_file() => return Err(format!("`{clean}` is not a regular file")),
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("`{clean}`: {e}")),
        }
        atomic_write(&path, bytes).await.map_err(|e| e.message)?;
        Ok((clean, bytes.len()))
    }

    /// A file's raw bytes, for download or a look at something that is not text.
    pub async fn bytes(&self, rel: &str) -> Result<(String, Vec<u8>), String> {
        let (path, clean) = self.resolve(rel, false).await?;
        let meta = tokio::fs::symlink_metadata(&path)
            .await
            .map_err(|e| not_found(&e, &clean))?;
        if !meta.is_file() {
            return Err(format!("`{clean}` is not a regular file"));
        }
        if meta.len() > MAX_ATTACHMENT as u64 {
            return Err(format!("`{clean}` is too large to fetch"));
        }
        let bytes = tokio::fs::read(&path)
            .await
            .map_err(|e| format!("`{clean}`: {e}"))?;
        Ok((clean, bytes))
    }
}

/// Largest attachment the page puts in, and the largest it fetches whole.
pub const MAX_ATTACHMENT: usize = 32 << 20;

/// Lines `offset..offset+limit` of a file's bytes, counted from 1; binary files are
/// named, not shown.
pub fn page(bytes: &[u8], path: &str, offset: usize, limit: usize) -> Result<FileView, String> {
    let path = path.to_string();
    if bytes.len() > MAX_READ {
        return Err(format!(
            "`{path}` is {} MiB; read it from inside a container",
            bytes.len() >> 20
        ));
    }
    let head = &bytes[..bytes.len().min(8192)];
    if head.contains(&0) {
        return Ok(FileView {
            path,
            text: String::new(),
            total_lines: 0,
            from: 0,
            to: 0,
            binary: true,
        });
    }
    let text = String::from_utf8_lossy(bytes);
    let total = text.lines().count();
    let offset = offset.max(1);
    let limit = limit.clamp(1, 1000);
    let to = (offset + limit - 1).min(total);
    let mut shown = String::new();
    for line in text
        .lines()
        .skip(offset - 1)
        .take(to.saturating_sub(offset) + 1)
    {
        shown.push_str(line);
        shown.push('\n');
    }
    Ok(FileView {
        path,
        text: shown,
        total_lines: total,
        from: offset,
        to,
        binary: false,
    })
}

fn not_found(e: &std::io::Error, rel: &str) -> String {
    if e.kind() == std::io::ErrorKind::NotFound {
        format!("no `{rel}` there")
    } else {
        format!("`{rel}`: {e}")
    }
}

/// Join a relative path onto `root`, refusing anything that would leave it: absolute
/// paths, `..`, and symbolic links, checked one component at a time — so nothing is
/// created or followed outside before the check has a chance to object. With `create`,
/// directories missing on the way are made.
pub async fn confine(root: &Path, rel: &str, create: bool) -> Result<(PathBuf, String), String> {
    let clean = store::sanitize_rel(rel).map_err(|e| e.message)?;
    let mut current = root.to_path_buf();
    let parts: Vec<_> = clean.components().collect();
    for (i, part) in parts.iter().enumerate() {
        let Component::Normal(name) = part else {
            return Err("`path` must be relative to the workspace".into());
        };
        current.push(name);
        let last = i + 1 == parts.len();
        match tokio::fs::symlink_metadata(&current).await {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(format!(
                        "`{}` is a symbolic link; links are not followed in the workspace",
                        clean.display()
                    ));
                }
                if !last && !meta.is_dir() {
                    return Err(format!("`{}` is a file, not a folder", current.display()));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if last {
                    if !create {
                        return Err(format!("no `{}` there", clean.display()));
                    }
                } else if create {
                    tokio::fs::create_dir(&current)
                        .await
                        .map_err(|err| format!("{}: {err}", current.display()))?;
                } else {
                    // A missing parent is the same answer as a missing file: it is not
                    // there — one message, and it names the path asked for, not a
                    // server-side absolute folder.
                    return Err(format!("no `{}` there", clean.display()));
                }
            }
            Err(e) => return Err(format!("{}: {e}", current.display())),
        }
    }
    Ok((current, clean.to_string_lossy().replace('\\', "/")))
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn setup() -> (tempfile::TempDir, Workspace) {
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::new(dir.path().join("chat/workspace"));
        ws.ensure().await.unwrap();
        ws.write("notes/plan.md", "one\ntwo\nthree\n", false)
            .await
            .unwrap();
        ws.write("memory/runbook.md", "how to restart\n", false)
            .await
            .unwrap();
        std::fs::write(ws.root().join("blob.bin"), [0u8, 1, 2, 0]).unwrap();
        for dir_name in OPAQUE {
            std::fs::create_dir_all(ws.root().join(dir_name)).unwrap();
            std::fs::write(ws.root().join(dir_name).join("inside"), "x").unwrap();
        }
        (dir, ws)
    }

    #[tokio::test]
    async fn writing_makes_missing_folders_and_a_missing_parent_reads_as_not_there() {
        let (_dir, ws) = setup().await;
        // A new file in a folder that does not exist yet: the folders are made.
        ws.write(
            "deep/nested/new/file.md",
            "fresh
",
            false,
        )
        .await
        .unwrap();
        assert_eq!(
            tokio::fs::read_to_string(ws.root().join("deep/nested/new/file.md"))
                .await
                .unwrap(),
            "fresh
"
        );
        // Reading where nothing exists names the path asked for, however deep the gap.
        let err = ws.read("nowhere/deep/file.md", 1, 10).await.unwrap_err();
        assert_eq!(err, "no `nowhere/deep/file.md` there");
    }

    #[tokio::test]
    async fn a_new_workspace_gets_its_starter_files_once() {
        let (_dir, ws) = setup().await;
        let dockerfile = tokio::fs::read_to_string(ws.root().join("Dockerfile"))
            .await
            .unwrap();
        assert!(dockerfile.starts_with("# The tools of this chat's `workspace` container"));
        assert!(
            dockerfile.contains("root inside") && !dockerfile.contains("USER agent"),
            "the agent is root in its own container"
        );
        assert_eq!(
            tokio::fs::read_to_string(ws.root().join(".dockerignore"))
                .await
                .unwrap(),
            STARTER_DOCKERIGNORE
        );
        // The agent's own edits are left alone.
        ws.write("Dockerfile", "FROM alpine\n", true).await.unwrap();
        ws.ensure().await.unwrap();
        assert_eq!(
            tokio::fs::read_to_string(ws.root().join("Dockerfile"))
                .await
                .unwrap(),
            "FROM alpine\n"
        );
    }

    #[tokio::test]
    async fn listing_skips_the_insides_of_heavy_folders_and_marks_links() {
        let (_dir, ws) = setup().await;
        #[cfg(unix)]
        std::os::unix::fs::symlink("/etc/hosts", ws.root().join("hosts-link")).unwrap();
        let listed = ws.list().await.unwrap();
        let paths: Vec<&str> = listed.iter().map(|e| e.path.as_str()).collect();
        for expected in [
            ".dockerignore",
            ".git",
            "Dockerfile",
            "blob.bin",
            "memory/runbook.md",
            "notes/plan.md",
        ] {
            assert!(
                paths.contains(&expected),
                "{expected} missing from {paths:?}"
            );
        }
        assert!(
            !paths.contains(&".git/inside") && !paths.contains(&"node_modules/inside"),
            "{paths:?}"
        );
        #[cfg(unix)]
        {
            let link = listed.iter().find(|e| e.path == "hosts-link").unwrap();
            assert!(link.link && !link.dir, "{link:?}");
        }
        assert!(listed.iter().any(|e| e.path == "memory" && e.dir));
    }

    #[tokio::test]
    async fn reading_pages_a_text_file_and_names_a_binary() {
        let (_dir, ws) = setup().await;
        let view = ws.read("notes/plan.md", 2, 10).await.unwrap();
        assert_eq!(
            (view.text.as_str(), view.from, view.to, view.total_lines),
            ("two\nthree\n", 2, 3, 3)
        );
        let view = ws.read("notes/plan.md", 0, 0).await.unwrap();
        assert_eq!((view.from, view.to), (1, 1));
        let binary = ws.read("blob.bin", 1, 10).await.unwrap();
        assert!(binary.binary && binary.text.is_empty());
        let err = ws.read("notes", 1, 10).await.unwrap_err();
        assert!(err.contains("not a regular file"), "{err}");
        let err = ws.read("nope.md", 1, 10).await.unwrap_err();
        assert!(err.contains("no `nope.md`"), "{err}");
    }

    #[tokio::test]
    async fn writing_needs_a_yes_to_replace() {
        let (_dir, ws) = setup().await;
        let err = ws.write("notes/plan.md", "x", false).await.unwrap_err();
        assert!(err.contains("overwrite=true"), "{err}");
        assert_eq!(
            ws.write("notes/plan.md", "x", true).await.unwrap(),
            ("notes/plan.md".into(), 1)
        );
        assert_eq!(
            ws.write("deep/er/new.txt", "made", false).await.unwrap(),
            ("deep/er/new.txt".into(), 4)
        );
        let err = ws
            .write("big.txt", &"a".repeat(MAX_WRITE + 1), false)
            .await
            .unwrap_err();
        assert!(err.contains("limit"), "{err}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn nothing_leaves_the_workspace_through_a_link_or_a_dotted_path() {
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("outside");
        let ws = Workspace::new(dir.path().join("chat/workspace"));
        ws.ensure().await.unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, ws.root().join("escape")).unwrap();
        std::os::unix::fs::symlink("../..", ws.root().join("up")).unwrap();

        for bad in [
            "../secrets/x",
            "/etc/passwd",
            "escape/secret",
            "up/up/data/keys",
            "notes/../../x",
        ] {
            let err = ws.write(bad, "x", false).await.unwrap_err();
            assert!(!err.is_empty(), "{bad} was accepted");
            assert!(ws.read(bad, 1, 1).await.is_err(), "{bad} was read");
        }
        // Nothing was created outside, either.
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
        assert!(!dir.path().join("x").exists());
        // A plain name with dots in it is a plain name.
        assert_eq!(
            ws.write("notes.d/v1.2.md", "ok", false).await.unwrap().0,
            "notes.d/v1.2.md"
        );
    }
}
