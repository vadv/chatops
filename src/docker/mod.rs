//! The Docker Engine, spoken to over its API (a unix socket by default, `DOCKER_HOST`
//! or `--docker-host` otherwise). The agent never talks to the engine itself: every
//! container, image, network and volume made here carries the chat's label, and nothing
//! without that label is ever listed or touched.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    time::Duration,
};

use bollard::{
    ClientVersion, Docker, body_full,
    exec::{StartExecOptions, StartExecResults},
    models::*,
    query_parameters as q,
};
use bytes::Bytes;
use futures::StreamExt;
use serde::Serialize;
use tokio_util::sync::CancellationToken;

mod containers;
mod exec;
mod files;
mod images;
mod network;
mod sweep;
pub use sweep::Leftovers;

#[cfg(test)]
mod tests;

pub const LABEL_MANAGED: &str = "chat.managed";
pub const LABEL_CHAT: &str = "chat.id";
pub const LABEL_NAME: &str = "chat.name";
pub const LABEL_ROLE: &str = "chat.role";
pub const LABEL_THREAD: &str = "chat.thread";
pub const LABEL_WORKSPACE: &str = "chat.workspace";
pub const LABEL_SECRETS: &str = "chat.secrets";
pub const LABEL_INTERNET: &str = "chat.internet";
pub const LABEL_DATA: &str = "chat.data";
pub const LABEL_INSTALL: &str = "chat.install";

pub const ROLE_WORKSPACE: &str = "workspace";
pub const ROLE_SERVICE: &str = "service";

/// Where a chat's files appear inside every container that gets them.
pub const WORKSPACE_MOUNT: &str = "/workspace";
/// Where a container's secrets appear, as plain files named after them (the archive in
/// `secrets_archive` is unpacked under `/run`, which is where this lives).
pub const SECRETS_DIR: &str = "/run/secrets";
/// Secrets are root's, and closed to everyone else: ssh refuses a key anyone can read.
pub const SECRET_MODE: u32 = 0o600;

/// Every container gets these, whatever it is: enough to be useful, not enough to
/// strangle the machine or fork-bomb it.
const PID_LIMIT: i64 = 256;
const MEMORY_BYTES: i64 = 4 << 30;
const NANO_CPUS: i64 = 4_000_000_000;
const NOFILE: i64 = 8_192;
/// Largest build context sent to the engine.
const MAX_CONTEXT: usize = 256 << 20;

// ---------------------------------------------------------------------------------------
// Names

/// Docker names are case-sensitive and repository names are lowercase only; a chat's id
/// is an upper-case ULID, so the same slug is lowered into every engine name.
pub fn slug(chat: &str) -> String {
    chat.to_ascii_lowercase()
}

/// The agent's name for a container, made unique across every chat on the engine.
pub fn container_name(chat: &str, name: &str) -> String {
    format!("chat-{}-{name}", slug(chat))
}

pub fn image_tag(chat: &str, tag: &str) -> String {
    format!("chat-{}:{tag}", slug(chat))
}

pub fn image_prefix(chat: &str) -> String {
    format!("chat-{}:", slug(chat))
}

/// Whether a tag belongs to this chat. An image retagged under another chat's name is
/// that chat's image now, even though its labels still name the chat that built it, so
/// removing the first chat by every tag it can find would take the image away from the
/// second one. A tag that is not ours is not ours to remove.
pub fn owns_tag(chat: &str, tag: &str) -> bool {
    tag.starts_with(&image_prefix(chat))
}

/// The chat's own network: its containers see each other and publish ports, nothing more.
pub fn network(chat: &str) -> String {
    format!("chat-{}", slug(chat))
}

/// A second network a container joins when it may reach the internet.
pub fn egress_network(chat: &str) -> String {
    format!("{}-egress", network(chat))
}

/// The network a published port lives on. The chat's own network is internal and has
/// no route anywhere; this one exists only when a container asks for a port.
pub fn publish_network(chat: &str) -> String {
    format!("{}-pub", network(chat))
}

pub fn volume_name(chat: &str, name: &str) -> String {
    format!("chat-{}-{name}", slug(chat))
}

/// Container and volume names: short, lowercase, safe in a hostname.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 40
        && name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

pub fn valid_tag(tag: &str) -> bool {
    !tag.is_empty()
        && tag.len() <= 64
        && tag
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
        && tag
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// Anything the engine could resolve: a public reference or one of the chat's images.
pub fn valid_image(image: &str) -> bool {
    !image.is_empty() && image.len() <= 256 && image.chars().all(|c| c.is_ascii_graphic())
}

// ---------------------------------------------------------------------------------------
// Views

/// A container as the tools and the page see it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Container {
    pub name: String,
    pub id: String,
    pub image: String,
    /// `created`, `running`, `exited`, `restarting`, `paused`, …
    pub state: String,
    /// The engine's own words: `Up 3 minutes`, `Exited (0) 2 hours ago`.
    pub status: String,
    pub role: String,
    pub command: Option<String>,
    /// Ports published on the host's `127.0.0.1`.
    pub ports: Vec<u32>,
    pub secrets: Vec<String>,
    pub workspace: bool,
    pub internet: bool,
    pub thread: Option<String>,
    pub exit_code: Option<i64>,
}

/// One of the chat's images.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Image {
    pub tag: String,
    pub id: String,
    pub size: i64,
}

/// Something that happened to a container of some chat.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ContainerEvent {
    pub chat: String,
    pub name: String,
    pub id: String,
    /// `create`, `start`, `die`, `stop`, `destroy`, …
    pub action: String,
    pub exit_code: Option<i64>,
}

/// The engine's words for a failure, with the call that failed named: a bare
/// "missing field `Type`" says nothing about where to look.
fn why_at(what: &str, error: bollard::errors::Error) -> String {
    let message = why(error);
    if message.starts_with("engine answered") {
        message
    } else {
        format!("{what}: {message}")
    }
}

fn why(error: bollard::errors::Error) -> String {
    use bollard::errors::Error as E;
    match error {
        E::DockerResponseServerError {
            status_code,
            message,
            ..
        } => {
            let message = message.trim();
            if message.is_empty() {
                format!("engine answered {status_code}")
            } else {
                format!("engine answered {status_code}: {message}")
            }
        }
        other => other.to_string(),
    }
}

fn status_of(error: &bollard::errors::Error) -> Option<u16> {
    match error {
        bollard::errors::Error::DockerResponseServerError { status_code, .. } => Some(*status_code),
        _ => None,
    }
}

fn is_not_found(error: &bollard::errors::Error) -> bool {
    status_of(error) == Some(404)
}

/// Keeps the beginning and the end of a long output; the middle is only counted.
pub struct Tail {
    head: usize,
    keep: usize,
    front: Vec<u8>,
    back: Vec<u8>,
    total: usize,
}

impl Tail {
    pub fn new(keep: usize) -> Self {
        Self {
            head: keep / 4,
            keep,
            front: Vec::new(),
            back: Vec::new(),
            total: 0,
        }
    }

    pub fn push(&mut self, bytes: &[u8]) {
        self.total += bytes.len();
        let room = self.head.saturating_sub(self.front.len());
        if room > 0 {
            let take = room.min(bytes.len());
            self.front.extend_from_slice(&bytes[..take]);
        }
        self.back.extend_from_slice(bytes);
        if self.back.len() > self.keep {
            let cut = self.back.len() - self.keep;
            self.back.drain(..cut);
        }
    }

    /// The kept text, with a line saying how much was left out.
    pub fn finish(&self) -> String {
        let back_from = self
            .total
            .saturating_sub(self.back.len())
            .max(self.front.len());
        let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
        if self.total <= self.front.len() + self.back.len() && back_from <= self.front.len() {
            return text(&self.back);
        }
        let mut out = text(&self.front);
        out.push_str(&format!(
            "\n… {} bytes skipped …\n",
            back_from - self.front.len()
        ));
        out.push_str(&text(&self.back));
        out
    }
}

// ---------------------------------------------------------------------------------------
// The engine

/// What a container gets. The engine is asked for exactly this and nothing more: no host
/// path but the workspace, and no capability but the one that was asked for. The container
/// is not a wall against the agent — it is where its work is kept tidy — so a device node
/// goes to it as the agent named it.
#[derive(Clone, Debug)]
pub struct RunSpec {
    pub name: String,
    pub role: &'static str,
    pub image: String,
    /// A shell line; none means the image's own command.
    pub command: Option<String>,
    pub env: Vec<(String, String)>,
    /// Container ports to publish on the host's `127.0.0.1`, on a free port each.
    pub ports: Vec<u32>,
    /// The chat's directory, at `/workspace`.
    pub workspace: Option<PathBuf>,
    /// `(name, contents)`, written plain to `/run/secrets/<name>` before the start.
    pub secrets: Vec<(String, Vec<u8>)>,
    /// `(engine volume, where it is mounted)`: data that outlives the container.
    pub volumes: Vec<(String, String)>,
    pub internet: bool,
    /// `NET_ADMIN`: make and address interfaces, set routes. A WireGuard interface needs
    /// this together with `/dev/net/tun`.
    pub net_admin: bool,
    /// Host device nodes handed in, as the agent named them — `/dev/net/tun` for a tunnel.
    pub devices: Vec<String>,
    pub thread: Option<String>,
}

/// Everything one build needs, the same for the engine's API and for the CLI fallback.
struct BuildSpec<'a> {
    chat: &'a str,
    tag: &'a str,
    context: &'a Path,
    dockerfile: &'a str,
    args: &'a HashMap<String, String>,
    labels: &'a HashMap<String, String>,
}

pub struct Engine {
    docker: Docker,
    host: String,
    /// The folder of data this service keeps, stamped on everything it makes.
    data: String,
    /// Which data directory made this engine, as an id rather than a path: the
    /// sweep trusts this and not the path, because a path can name a folder on the
    /// machine at the other end of `tcp://`, or mean something else entirely when
    /// `--data-dir` was given relative and the service started from elsewhere.
    install: String,
}

impl Engine {
    /// Connect and agree on an API version. `host` is `unix:///path/to.sock`, `tcp://…`
    /// or `http://…`.
    pub async fn connect(host: &str, data: &Path, install: &str) -> Result<Self, String> {
        let docker = if let Some(path) = host.strip_prefix("unix://") {
            Docker::connect_with_unix(
                path,
                900,
                &ClientVersion {
                    major_version: 1,
                    minor_version: 44,
                },
            )
        } else {
            Docker::connect_with_host(host)
        }
        .map_err(|e| e.to_string())?;
        let docker = docker.negotiate_version().await.map_err(why)?;
        Ok(Self {
            docker,
            host: host.to_string(),
            data: data.to_string_lossy().into_owned(),
            install: install.to_string(),
        })
    }

    /// Every object the service makes carries these. `chat.install` is the one a
    /// later sweep trusts: it says which data directory made the object without
    /// asking anyone to interpret a path that may live on another machine.
    fn labels(
        &self,
        chat: &str,
        name: &str,
        role: &str,
        thread: Option<&str>,
    ) -> HashMap<String, String> {
        let mut out = HashMap::from([
            (LABEL_MANAGED.to_string(), "true".to_string()),
            (LABEL_CHAT.to_string(), chat.to_string()),
            (LABEL_NAME.to_string(), name.to_string()),
            (LABEL_ROLE.to_string(), role.to_string()),
            (LABEL_DATA.to_string(), self.data.clone()),
            (LABEL_INSTALL.to_string(), self.install.clone()),
        ]);
        if let Some(thread) = thread {
            out.insert(LABEL_THREAD.to_string(), thread.to_string());
        }
        out
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    pub async fn version(&self) -> Result<String, String> {
        let v = self.docker.version().await.map_err(why)?;
        Ok(v.version.unwrap_or_else(|| "unknown".into()))
    }

    // ---- containers

    /// A stream of what happens to the containers of every chat.
    pub fn events(&self) -> futures::stream::BoxStream<'static, Result<ContainerEvent, String>> {
        let mut filters = HashMap::new();
        filters.insert("label".to_string(), vec![format!("{LABEL_MANAGED}=true")]);
        let options = q::EventsOptionsBuilder::default().filters(&filters).build();
        let docker = self.docker.clone();
        Box::pin(docker.events(Some(options)).filter_map(|item| async move {
            match item {
                Ok(event) => {
                    if !matches!(event.typ, Some(EventMessageTypeEnum::CONTAINER)) {
                        return None;
                    }
                    let actor = event.actor?;
                    let attributes = actor.attributes?;
                    Some(Ok(ContainerEvent {
                        chat: attributes.get(LABEL_CHAT)?.clone(),
                        name: attributes.get(LABEL_NAME).cloned().unwrap_or_default(),
                        id: actor.id.unwrap_or_default(),
                        action: event.action.unwrap_or_default(),
                        exit_code: attributes.get("exitCode").and_then(|c| c.parse().ok()),
                    }))
                }
                Err(e) => Some(Err(why(e))),
            }
        }))
    }

    // ---- images and volumes
}

#[derive(Debug)]
/// What to run inside a container.
pub enum Exec<'a> {
    /// A shell line.
    Line(&'a str),
    /// A whole script, fed on stdin.
    Script(&'a str),
    /// A script file already inside the container.
    File(&'a str),
}

/// How an exec is run: with what, where, for how long, until told to stop, and what it
/// says along the way.
pub struct ExecOptions<'a> {
    pub env: &'a [(String, String)],
    pub workdir: Option<&'a str>,
    pub limit: Duration,
    pub cancel: &'a CancellationToken,
    pub on_output: &'a mut (dyn FnMut(String) + Send),
    /// Run as this `uid:gid` instead of the image's default user. The agent's own
    /// container runs as the owner of the workspace files: on a native Linux host
    /// root inside would otherwise write root-owned files the service cannot touch.
    pub user: Option<String>,
    /// Only the matching lines reach the result; the page still sees everything.
    pub grep: Option<regex::Regex>,
    /// Only this many last lines reach the result, counted before any middle cut.
    pub tail: Option<usize>,
}

/// An absolute path inside a container, split into its folder and its name; nothing
/// may climb out of the container with `..`.
fn inside_path(path: &str) -> Result<(String, String), String> {
    let path = path.trim();
    if !path.starts_with('/') || path.contains('\0') {
        return Err(
            "`path` must be absolute inside the container, such as /etc/app/config.yaml".into(),
        );
    }
    let clean = std::path::Path::new(path).components().collect::<Vec<_>>();
    if clean
        .iter()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err("`path` must not contain `..`".into());
    }
    let name = clean
        .last()
        .and_then(|c| match c {
            std::path::Component::Normal(name) => Some(name.to_string_lossy().into_owned()),
            _ => None,
        })
        .ok_or_else(|| "`path` must name a file".to_string())?;
    let parent = clean[..clean.len() - 1]
        .iter()
        .map(|c| match c {
            std::path::Component::RootDir => String::new(),
            std::path::Component::Normal(name) => format!("/{}", name.to_string_lossy()),
            _ => String::new(),
        })
        .collect::<String>();
    Ok((
        if parent.is_empty() {
            "/".to_string()
        } else {
            parent
        },
        name,
    ))
}

#[derive(Debug)]
pub struct ExecOutcome {
    pub exit_code: Option<i64>,
    pub output: String,
    /// True when the limit ran out and the command was killed.
    pub cut_short: bool,
}

/// What one build progress message says, as lines a person can read: a step when it is
/// first seen, its errors, output and warnings; plain stream lines pass through.
fn build_lines(info: BuildInfo, seen: &mut HashSet<(String, String)>) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(BuildInfoAux::BuildKit(status)) = info.aux {
        for vertex in status.vertexes {
            if !vertex.error.is_empty()
                && seen.insert((vertex.digest.clone(), format!("error {}", vertex.error)))
            {
                out.push(format!(
                    "ERROR {}: {}",
                    vertex.name.trim(),
                    vertex.error.trim()
                ));
            }
            if vertex.name.trim().is_empty() || !seen.insert((vertex.digest.clone(), String::new()))
            {
                continue;
            }
            let name = vertex.name.trim();
            out.push(if vertex.cached {
                format!("{name} (cached)")
            } else {
                name.to_string()
            });
        }
        for log in status.logs {
            if !log.msg.is_empty() {
                out.push(String::from_utf8_lossy(&log.msg).into_owned());
            }
        }
        for warning in status.warnings {
            if !warning.short.is_empty() {
                out.push(format!(
                    "[warn] {}",
                    String::from_utf8_lossy(&warning.short)
                ));
            }
        }
    }
    if let Some(line) = info.stream {
        out.push(line);
    }
    out
}

fn is_executable(meta: &std::fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        false
    }
}

/// Who owns files created for the chat on this machine, as uid and gid.
pub(crate) fn file_owner(path: &Path) -> Option<(u32, u32)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = std::fs::metadata(path).ok()?;
        Some((meta.uid(), meta.gid()))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}

/// The chat's secrets as a tarball to unpack under `/run`: a `secrets/` directory of
/// plain files, closed to everyone but the owner (0600) — what ssh and the other picky
/// clients insist on. Root's own, unless the agent works as the workspace's owner:
/// then the files are theirs, or the agent could not read its own secrets.
pub fn secrets_archive(
    secrets: &[(String, Vec<u8>)],
    owner: Option<(u32, u32)>,
) -> Result<Vec<u8>, String> {
    let mut archive = tar::Builder::new(Vec::new());
    let mut dir = tar::Header::new_gnu();
    dir.set_entry_type(tar::EntryType::Directory);
    dir.set_size(0);
    dir.set_mode(0o755);
    dir.set_cksum();
    archive
        .append_data(&mut dir, "secrets", std::io::empty())
        .map_err(|e| e.to_string())?;
    for (name, bytes) in secrets {
        if !crate::secrets::valid_name(name) {
            return Err(format!(
                "`{name}` is not a name a secret file can carry: 1–64 characters of a-z A-Z 0-9 . _ -, starting with a letter or digit"
            ));
        }
        let mut header = tar::Header::new_gnu();
        header.set_size(bytes.len() as u64);
        header.set_mode(SECRET_MODE);
        if let Some((uid, gid)) = owner {
            header.set_uid(u64::from(uid));
            header.set_gid(u64::from(gid));
        }
        header.set_cksum();
        archive
            .append_data(&mut header, format!("secrets/{name}"), bytes.as_slice())
            .map_err(|e| e.to_string())?;
    }
    archive.into_inner().map_err(|e| e.to_string())
}

/// Top-level folders that no image of a chat is ever built from.
pub const NEVER_IN_AN_IMAGE: [&str; 1] = ["memory"];

/// The build context: the directory as the engine expects it, minus what `.dockerignore`
/// leaves out and what must never travel. Symlinks travel as symlinks; nothing outside the directory is read.
pub fn context_tarball(dir: &Path, never: &[&str], dockerfile: &str) -> Result<Vec<u8>, String> {
    let walker = ignore::WalkBuilder::new(dir)
        .standard_filters(false)
        .add_custom_ignore_filename(".dockerignore")
        .sort_by_file_path(|a, b| a.cmp(b))
        .build();
    let mut archive = tar::Builder::new(Vec::new());
    let mut total = 0usize;
    let mut packed = HashSet::new();
    for entry in walker {
        let entry = match entry {
            Ok(entry) => entry,
            Err(_) => continue,
        };
        let path = entry.path();
        let Ok(rel) = path.strip_prefix(dir) else {
            continue;
        };
        if rel.as_os_str().is_empty() {
            continue;
        }
        let rel = rel.to_string_lossy().replace('\\', "/");
        // Kept out whatever the .dockerignore says: the chat's notes are never baked in.
        if rel.split('/').count() == 1 && never.contains(&rel.as_str()) {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        let Some(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Directory);
            header.set_size(0);
            header.set_mode(0o755);
            header.set_cksum();
            archive
                .append_data(&mut header, &rel, std::io::empty())
                .map_err(|e| e.to_string())?;
        } else if kind.is_symlink() {
            let Ok(target) = std::fs::read_link(path) else {
                continue;
            };
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Symlink);
            header.set_size(0);
            header.set_mode(0o777);
            archive
                .append_link(&mut header, &rel, &target)
                .map_err(|e| e.to_string())?;
        } else if kind.is_file() {
            total += meta.len() as usize;
            if total > MAX_CONTEXT {
                return Err(format!(
                    "the build context is over {} MiB; a .dockerignore can leave things out",
                    MAX_CONTEXT >> 20
                ));
            }
            let mut header = tar::Header::new_gnu();
            header.set_size(meta.len());
            header.set_mode(if is_executable(&meta) { 0o755 } else { 0o644 });
            header.set_cksum();
            if rel == ".dockerignore" {
                // The engine reads this file too: the Dockerfile must survive it,
                // or a `*` rule makes a build from build/x.Dockerfile impossible.
                let mut content =
                    std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
                content.extend_from_slice(format!("\n!{dockerfile}\n!.dockerignore\n").as_bytes());
                header.set_size(content.len() as u64);
                header.set_cksum();
                archive
                    .append_data(&mut header, &rel, content.as_slice())
                    .map_err(|e| e.to_string())?;
            } else {
                let mut file =
                    std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
                archive
                    .append_data(&mut header, &rel, &mut file)
                    .map_err(|e| e.to_string())?;
            }
        }
        packed.insert(rel);
    }
    // The .dockerignore itself travels too, with the Dockerfile excepted — also when
    // it was leaving itself out.
    if !packed.contains(".dockerignore") {
        let path = dir.join(".dockerignore");
        if path.is_file() {
            let mut content =
                std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;

            content.extend_from_slice(format!("\n!{dockerfile}\n!.dockerignore\n").as_bytes());
            let mut header = tar::Header::new_gnu();
            header.set_size(content.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            archive
                .append_data(&mut header, ".dockerignore", content.as_slice())
                .map_err(|e| e.to_string())?;
        }
    }
    // The Dockerfile itself always travels, even when the .dockerignore leaves it out:
    // a file excluded by a `*` rule is still the file the build was asked for.
    if !packed.contains(dockerfile) {
        let path = dir.join(dockerfile);
        if path.is_file() {
            let bytes = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            let mut header = tar::Header::new_gnu();
            header.set_size(bytes.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            archive
                .append_data(&mut header, dockerfile, bytes.as_slice())
                .map_err(|e| e.to_string())?;
        }
    }
    archive.into_inner().map_err(|e| e.to_string())
}

/// Forgets a chat's docker objects when a test ends, however it ended: by assertion,
/// by panic, or by an early return. A docker test that failed an assertion in the
/// middle used to leave its containers behind, and `restart=unless-stopped` meant
/// Docker started them again forever.
#[cfg(test)]
pub(crate) struct ForgetChat {
    host: String,
    chat: String,
}

#[cfg(test)]
impl ForgetChat {
    pub(crate) fn new(host: &str, chat: &str) -> Self {
        Self {
            host: host.to_string(),
            chat: chat.to_string(),
        }
    }
}

#[cfg(test)]
/// Remove everything one chat owns in docker. An empty install id means this engine
/// may forget but never make.
#[cfg(test)]
async fn forget(host: &str, chat: &str) -> Result<(), String> {
    let engine = Engine::connect(host, Path::new("/"), "").await?;
    let refused: Vec<String> = engine
        .remove_chat(chat)
        .await
        .into_iter()
        .filter(|what| what.contains("could not be removed"))
        .collect();
    if refused.is_empty() {
        Ok(())
    } else {
        Err(refused.join(", "))
    }
}

#[cfg(test)]
impl Drop for ForgetChat {
    fn drop(&mut self) {
        let (host, chat) = (self.host.clone(), self.chat.clone());
        // Drop cannot await, and the test's own runtime is already unwinding, so this
        // runs on a thread with a runtime of its own — and waits for it, because a
        // test binary that exits first would leave the very containers this exists to
        // remove. The work is bounded, so an engine that hangs cannot hang the test
        // binary with it, and every way this can fail is printed rather than left to
        // look like a clean run.
        let spawned = std::thread::Builder::new()
            .name(format!("forget-chat-{chat}"))
            .spawn(move || {
                let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    return Err("no runtime to forget the chat with".to_string());
                };
                runtime.block_on(async move {
                    match tokio::time::timeout(
                        std::time::Duration::from_secs(60),
                        forget(&host, &chat),
                    )
                    .await
                    {
                        Ok(outcome) => outcome,
                        Err(_) => Err("the engine did not answer within a minute".to_string()),
                    }
                })
            });
        let outcome = match spawned {
            Ok(handle) => handle
                .join()
                .unwrap_or_else(|_| Err("the cleanup thread panicked".to_string())),
            Err(error) => Err(format!("the cleanup thread could not start: {error}")),
        };
        if let Err(error) = outcome {
            eprintln!("chat {} was not fully forgotten: {error}", self.chat);
        }
    }
}
