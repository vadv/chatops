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

pub const LABEL_MANAGED: &str = "chat.managed";
pub const LABEL_CHAT: &str = "chat.id";
pub const LABEL_NAME: &str = "chat.name";
pub const LABEL_ROLE: &str = "chat.role";
pub const LABEL_THREAD: &str = "chat.thread";
pub const LABEL_WORKSPACE: &str = "chat.workspace";
pub const LABEL_SECRETS: &str = "chat.secrets";
pub const LABEL_INTERNET: &str = "chat.internet";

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

fn labels(chat: &str, name: &str, role: &str, thread: Option<&str>) -> HashMap<String, String> {
    let mut out = HashMap::from([
        (LABEL_MANAGED.to_string(), "true".to_string()),
        (LABEL_CHAT.to_string(), chat.to_string()),
        (LABEL_NAME.to_string(), name.to_string()),
        (LABEL_ROLE.to_string(), role.to_string()),
    ]);
    if let Some(thread) = thread {
        out.insert(LABEL_THREAD.to_string(), thread.to_string());
    }
    out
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

/// The device nodes a container may be handed. `/dev/net/tun` is what a WireGuard
/// interface needs; the rest of `/dev` is a raw disk or the host's memory, which is not a
/// device to give away.
pub const ALLOWED_DEVICES: &[&str] = &["/dev/net/tun"];

/// What a container gets. The engine is asked for exactly this and nothing more: no host
/// path but the workspace, no device but the ones on `ALLOWED_DEVICES`, and one capability
/// — `NET_ADMIN` — only when it was asked for.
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
    /// Host device nodes handed in; `Engine::run` refuses any but `ALLOWED_DEVICES`.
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
}

impl Engine {
    /// Connect and agree on an API version. `host` is `unix:///path/to.sock`, `tcp://…`
    /// or `http://…`.
    pub async fn connect(host: &str) -> Result<Self, String> {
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
        })
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    pub async fn version(&self) -> Result<String, String> {
        let v = self.docker.version().await.map_err(why)?;
        Ok(v.version.unwrap_or_else(|| "unknown".into()))
    }

    // ---- containers

    pub async fn list(&self, chat: &str) -> Result<Vec<Container>, String> {
        let mut filters = HashMap::new();
        filters.insert("label".to_string(), vec![format!("{LABEL_CHAT}={chat}")]);
        let options = q::ListContainersOptionsBuilder::default()
            .all(true)
            .filters(&filters)
            .build();
        let summaries = self
            .docker
            .list_containers(Some(options))
            .await
            .map_err(|e| why_at("listing the chat's containers", e))?;
        let mut out = Vec::new();
        for summary in summaries {
            let Some(labels) = summary.labels.as_ref() else {
                continue;
            };
            let Some(name) = labels.get(LABEL_NAME) else {
                continue;
            };
            let state = summary
                .state
                .and_then(|s| serde_json::to_value(s).ok())
                .and_then(|v| v.as_str().map(str::to_string))
                .unwrap_or_default();
            let mut exit_code = None;
            if state != "running" && state != "paused" {
                // Only the full view knows why a container is no longer running.
                if let Ok(full) = self
                    .docker
                    .inspect_container(summary.id.as_deref().unwrap_or_default(), None)
                    .await
                {
                    exit_code = full.state.and_then(|s| s.exit_code);
                }
            }
            out.push(Container {
                name: name.clone(),
                id: summary
                    .id
                    .as_deref()
                    .unwrap_or_default()
                    .chars()
                    .take(12)
                    .collect(),
                image: summary.image.clone().unwrap_or_default(),
                state,
                status: summary.status.clone().unwrap_or_default(),
                role: labels.get(LABEL_ROLE).cloned().unwrap_or_default(),
                command: summary.command.clone(),
                ports: summary
                    .ports
                    .iter()
                    .flatten()
                    .filter(|p| p.ip.as_deref() == Some("127.0.0.1"))
                    .filter_map(|p| p.public_port)
                    .map(u32::from)
                    .collect(),
                secrets: labels
                    .get(LABEL_SECRETS)
                    .map(|s| {
                        s.split(',')
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default(),
                workspace: labels.get(LABEL_WORKSPACE).is_some_and(|v| v == "true"),
                internet: labels.get(LABEL_INTERNET).is_some_and(|v| v == "true"),
                thread: labels.get(LABEL_THREAD).cloned(),
                exit_code,
            });
        }
        Ok(out)
    }

    pub async fn find(&self, chat: &str, name: &str) -> Result<Option<Container>, String> {
        Ok(self.list(chat).await?.into_iter().find(|c| c.name == name))
    }

    /// The full engine name of one of the chat's containers; the chat's label, not the
    /// name alone, decides what may be addressed.
    pub async fn resolve(&self, chat: &str, name: &str) -> Result<String, String> {
        self.find(chat, name)
            .await?
            .map(|c| container_name(chat, &c.name))
            .ok_or_else(|| {
                format!("no container `{name}` in this chat; container_list shows what there is")
            })
    }

    pub async fn stop(&self, chat: &str, name: &str) -> Result<(), String> {
        let full = container_name(chat, name);
        let options = q::StopContainerOptionsBuilder::default().t(10).build();
        match self.docker.stop_container(&full, Some(options)).await {
            Ok(_) => Ok(()),
            Err(e) if status_of(&e) == Some(304) => Ok(()), // was not running
            Err(e) => Err(why(e)),
        }
    }

    pub async fn start(&self, chat: &str, name: &str) -> Result<(), String> {
        let full = self.resolve(chat, name).await?;
        self.docker
            .start_container(&full, None)
            .await
            .map(|_| ())
            .map_err(why)
    }

    pub async fn remove(&self, chat: &str, name: &str) -> Result<(), String> {
        let full = self.resolve(chat, name).await?;
        let options = q::RemoveContainerOptionsBuilder::default()
            .force(true)
            .v(true)
            .build();
        self.docker
            .remove_container(&full, Some(options))
            .await
            .map_err(why)
    }

    pub async fn logs(&self, chat: &str, name: &str, tail: u32) -> Result<String, String> {
        let full = self.resolve(chat, name).await?;
        let options = q::LogsOptionsBuilder::default()
            .stdout(true)
            .stderr(true)
            .tail(&tail.to_string())
            .build();
        let mut stream = self.docker.logs(&full, Some(options));
        let mut out = Tail::new(64 * 1024);
        while let Some(chunk) = stream.next().await {
            match chunk {
                Ok(chunk) => out.push(&chunk.into_bytes()),
                Err(e) if is_not_found(&e) => break, // created, never started: no logs yet
                Err(e) => return Err(why(e)),
            }
        }
        Ok(out.finish())
    }

    /// Everything the chat owns on the engine, gone: containers, networks, volumes, images.
    /// Returns what was removed, so a failure somewhere is seen, not felt.
    pub async fn remove_chat(&self, chat: &str) -> Vec<String> {
        let mut done = Vec::new();
        for container in self.list(chat).await.unwrap_or_default() {
            let full = container_name(chat, &container.name);
            let options = q::RemoveContainerOptionsBuilder::default()
                .force(true)
                .v(true)
                .build();
            match self.docker.remove_container(&full, Some(options)).await {
                Ok(()) => done.push(format!("container {}", container.name)),
                Err(e) if is_not_found(&e) => {}
                Err(e) => done.push(format!(
                    "container {} could not be removed: {}",
                    container.name,
                    why(e)
                )),
            }
        }
        for net in [network(chat), egress_network(chat), publish_network(chat)] {
            match self.docker.remove_network(&net).await {
                Ok(()) => done.push(format!("network {net}")),
                Err(e) if is_not_found(&e) => {}
                Err(e) => done.push(format!("network {net} could not be removed: {}", why(e))),
            }
        }
        let filter = |value: String| {
            let mut filters = HashMap::new();
            filters.insert("label".to_string(), vec![value]);
            filters
        };
        if let Ok(volumes) = self
            .docker
            .list_volumes(Some(
                q::ListVolumesOptionsBuilder::default()
                    .filters(&filter(format!("{LABEL_CHAT}={chat}")))
                    .build(),
            ))
            .await
        {
            for volume in volumes.volumes.unwrap_or_default() {
                let name = volume.name;
                {
                    match self
                        .docker
                        .remove_volume(&name, None::<q::RemoveVolumeOptions>)
                        .await
                    {
                        Ok(()) => done.push(format!("volume {name}")),
                        Err(e) if is_not_found(&e) => {}
                        Err(e) => {
                            done.push(format!("volume {name} could not be removed: {}", why(e)))
                        }
                    }
                }
            }
        }
        if let Ok(images) = self.images(chat).await {
            for image in images {
                if self.remove_image(&image.tag).await.is_ok() {
                    done.push(format!("image {}", image.tag));
                }
            }
        }
        done
    }

    // ---- running

    pub async fn run(&self, chat: &str, spec: RunSpec, replace: bool) -> Result<Container, String> {
        // The device list is checked here rather than in the tool: this is where every
        // caller passes, and a container handed /dev/sda reads the host's disk.
        for device in &spec.devices {
            if !ALLOWED_DEVICES.contains(&device.as_str()) {
                return Err(format!(
                    "`{device}` is not a device a container may be given; allowed: {}",
                    ALLOWED_DEVICES.join(", ")
                ));
            }
        }
        if !valid_name(&spec.name) {
            return Err("`name` must be 1–40 characters of a-z, 0-9 and '-', starting with a letter or digit".into());
        }
        if !valid_image(&spec.image) {
            return Err("`image` must be an image reference such as postgres:17".into());
        }
        if let Some(existing) = self.find(chat, &spec.name).await? {
            if !replace {
                return Err(format!(
                    "a container named `{}` already exists in this chat; pass replace=true to recreate it",
                    spec.name
                ));
            }
            self.remove(chat, &existing.name).await?;
        }
        self.ensure_image(chat, &spec.image).await?;
        self.ensure_network(chat, false).await?;
        if spec.internet {
            self.ensure_network(chat, true).await?;
        }
        if !spec.ports.is_empty() {
            self.ensure_publish_network(chat).await?;
        }

        let full = container_name(chat, &spec.name);
        let mut mounts = Vec::new();
        if let Some(dir) = &spec.workspace {
            mounts.push(Mount {
                typ: Some(MountType::BIND),
                source: Some(dir.to_string_lossy().into_owned()),
                target: Some(WORKSPACE_MOUNT.to_string()),
                read_only: Some(false),
                ..Default::default()
            });
        }
        for (volume, target) in &spec.volumes {
            mounts.push(Mount {
                typ: Some(MountType::VOLUME),
                source: Some(volume.clone()),
                target: Some(target.clone()),
                read_only: Some(false),
                ..Default::default()
            });
        }
        let mut port_bindings = HashMap::new();
        for port in &spec.ports {
            port_bindings.insert(
                format!("{port}/tcp"),
                Some(vec![PortBinding {
                    host_ip: Some("127.0.0.1".into()),
                    host_port: Some(String::new()),
                }]),
            );
        }
        let env = spec
            .env
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>();
        let mut label_map = labels(chat, &spec.name, spec.role, spec.thread.as_deref());
        if spec.workspace.is_some() {
            label_map.insert(LABEL_WORKSPACE.to_string(), "true".into());
        }
        if spec.internet {
            label_map.insert(LABEL_INTERNET.to_string(), "true".into());
        }
        let secrets: Vec<&str> = spec.secrets.iter().map(|(name, _)| name.as_str()).collect();
        if !secrets.is_empty() {
            label_map.insert(LABEL_SECRETS.to_string(), secrets.join(","));
        }
        let command_text = spec.command.clone();
        let config = ContainerCreateBody {
            image: Some(spec.image.clone()),
            cmd: spec
                .command
                .map(|line| vec!["sh".to_string(), "-c".to_string(), line]),
            env: Some(env),
            labels: Some(label_map),
            working_dir: spec.workspace.as_ref().map(|_| WORKSPACE_MOUNT.to_string()),
            // The binding alone is not enough for every engine: name the ports exposed
            // too, or a native Docker never assigns the published host port.
            exposed_ports: (!spec.ports.is_empty()).then(|| {
                spec.ports
                    .iter()
                    .map(|p| format!("{p}/tcp"))
                    .collect::<Vec<_>>()
            }),
            host_config: Some(HostConfig {
                init: Some(true),
                // One capability, named here, and only when asked. A list a model may fill
                // in is an invitation to reach for SYS_ADMIN.
                cap_add: spec.net_admin.then(|| vec!["NET_ADMIN".to_string()]),
                devices: (!spec.devices.is_empty()).then(|| {
                    spec.devices
                        .iter()
                        .map(|node| DeviceMapping {
                            path_on_host: Some(node.clone()),
                            path_in_container: Some(node.clone()),
                            cgroup_permissions: Some("rwm".into()),
                        })
                        .collect()
                }),
                // The engine's own capabilities, so that root inside is root and a stock
                // image (`postgres` switching to its own user) starts as it should.
                // no-new-privileges stays on the services; the agent's own container is the
                // comfortable one: it works as the workspace's owner and sudo takes it to
                // root, which the no-new-privileges flag would make impossible.
                security_opt: Some(if spec.role == ROLE_WORKSPACE {
                    vec![]
                } else {
                    vec!["no-new-privileges:true".to_string()]
                }),
                pids_limit: Some(PID_LIMIT),
                memory: Some(MEMORY_BYTES),
                // No more swap than memory: nothing to swap to.
                memory_swap: Some(MEMORY_BYTES),
                nano_cpus: Some(NANO_CPUS),
                ulimits: Some(vec![ResourcesUlimits {
                    name: Some("nofile".into()),
                    soft: Some(NOFILE),
                    hard: Some(NOFILE),
                }]),
                log_config: Some(HostConfigLogConfig {
                    typ: Some("json-file".into()),
                    config: Some(HashMap::from([
                        ("max-size".to_string(), "10m".to_string()),
                        ("max-file".to_string(), "3".to_string()),
                    ])),
                }),
                restart_policy: Some(RestartPolicy {
                    name: Some(RestartPolicyNameEnum::UNLESS_STOPPED),
                    maximum_retry_count: None,
                }),
                mounts: Some(mounts),
                port_bindings: Some(port_bindings),
                ..Default::default()
            }),
            networking_config: Some(NetworkingConfig {
                endpoints_config: Some(HashMap::from([(
                    // The first network gives the default route: the way out when there is
                    // one, the chat's own network otherwise. The other joins after the
                    // start, with a lower claim on that route.
                    if spec.internet {
                        egress_network(chat)
                    } else {
                        network(chat)
                    },
                    EndpointSettings {
                        aliases: Some(vec![spec.name.clone()]),
                        gw_priority: spec.internet.then_some(1),
                        ..Default::default()
                    },
                )])),
            }),
            ..Default::default()
        };
        let options = q::CreateContainerOptionsBuilder::default()
            .name(&full)
            .build();
        let created = self
            .docker
            .create_container(Some(options), config)
            .await
            .map_err(|e| why_at("creating the container", e))?;
        let cleanup = |docker: Docker, id: String| async move {
            let options = q::RemoveContainerOptionsBuilder::default()
                .force(true)
                .v(true)
                .build();
            let _ = docker.remove_container(&id, Some(options)).await;
        };
        if !spec.secrets.is_empty() {
            let archive = match secrets_archive(
                &spec.secrets,
                if spec.role == ROLE_WORKSPACE {
                    spec.workspace.as_deref().and_then(file_owner)
                } else {
                    None
                },
            ) {
                Ok(bytes) => body_full(Bytes::from(bytes)),
                Err(e) => {
                    cleanup(self.docker.clone(), created.id.clone()).await;
                    return Err(e);
                }
            };
            // The archive holds a `secrets/` folder; it lands under `/run`.
            let options = q::UploadToContainerOptionsBuilder::default()
                .path(SECRETS_DIR.trim_end_matches("/secrets"))
                .build();
            if let Err(e) = self
                .docker
                .upload_to_container(&created.id, Some(options), archive)
                .await
            {
                cleanup(self.docker.clone(), created.id.clone()).await;
                return Err(format!("secrets could not be placed: {}", why(e)));
            }
        }
        if let Err(e) = self.docker.start_container(&created.id, None).await {
            cleanup(self.docker.clone(), created.id.clone()).await;
            return Err(format!(
                "`{}` did not start: {}",
                spec.name,
                why_at("starting it", e)
            ));
        }
        // The other networks join after the start, with a lower claim on the route:
        // the isolated one for the names, the publishable one for the ports.
        let mut join = Vec::new();
        if spec.internet {
            join.push(network(chat));
        }
        if !spec.ports.is_empty() {
            join.push(publish_network(chat));
        }
        for net in join {
            // Joining a network can only fail on an engine bug; the container runs either way.
            let _ = self
                .docker
                .connect_network(
                    &net,
                    NetworkConnectRequest {
                        container: full.clone(),
                        endpoint_config: Some(EndpointSettings {
                            aliases: Some(vec![spec.name.clone()]),
                            gw_priority: Some(-1),
                            ..Default::default()
                        }),
                    },
                )
                .await;
        }
        // The engine names the ports a moment after the start. Reading the container
        // back is the least important call of the lot — it is made and running by now —
        // so a hiccup here is retried, and never fails the run.
        for _ in 0..40 {
            match self.find(chat, &spec.name).await {
                Ok(Some(container)) if container.ports.len() >= spec.ports.len() => {
                    return Ok(container);
                }
                Ok(_) => {}
                Err(error) => tracing::warn!(error = %error, "reading the new container back"),
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        Ok(self
            .find(chat, &spec.name)
            .await
            .ok()
            .flatten()
            .unwrap_or(Container {
                name: spec.name.clone(),
                id: String::new(),
                image: spec.image.clone(),
                state: "running".into(),
                status: "just started".into(),
                role: spec.role.to_string(),
                command: command_text,
                ports: vec![],
                secrets: spec.secrets.iter().map(|(name, _)| name.clone()).collect(),
                workspace: spec.workspace.is_some(),
                internet: spec.internet,
                thread: spec.thread.clone(),
                exit_code: None,
            }))
    }

    /// Pull a public image when the engine does not have it. An image of this chat's own
    /// is never pulled: it exists because container_build made it.
    async fn ensure_image(&self, chat: &str, image: &str) -> Result<(), String> {
        match self
            .docker
            .inspect_image(image, None::<q::InspectImageOptions>)
            .await
        {
            Ok(_) => return Ok(()),
            Err(e) if is_not_found(&e) => {}
            Err(e) => return Err(why(e)),
        }
        if image.starts_with(&image_prefix(chat)) {
            return Err(format!(
                "image `{image}` is not built; container_build makes it"
            ));
        }
        let options = q::CreateImageOptionsBuilder::default()
            .from_image(image)
            .build();
        let mut stream = self.docker.create_image(Some(options), None, None);
        let mut last = String::new();
        while let Some(item) = stream.next().await {
            match item {
                Ok(info) => {
                    if let Some(err) = info.error_detail {
                        return Err(format!(
                            "could not pull `{image}`: {}",
                            err.message.unwrap_or_else(|| "the registry refused".into())
                        ));
                    }
                    if let Some(status) = info.status {
                        last = status;
                    }
                }
                Err(e) => return Err(format!("could not pull `{image}`: {}", why(e))),
            }
        }
        match self
            .docker
            .inspect_image(image, None::<q::InspectImageOptions>)
            .await
        {
            Ok(_) => Ok(()),
            Err(_) => Err(format!("could not pull `{image}`: {}", last)),
        }
    }

    /// The networks of a chat. `network(chat)` is **internal**: no default route at
    /// all, so even a host that NATs everything outbound cannot leak a container on
    /// it. `publish_network(chat)` carries the published ports (no masquerade);
    /// `egress_network(chat)` is the way out when a container asks for the internet.
    async fn ensure_network(&self, chat: &str, egress: bool) -> Result<(), String> {
        let name = if egress {
            egress_network(chat)
        } else {
            network(chat)
        };
        self.ensure_network_kind(chat, &name, !egress, !egress)
            .await
    }

    /// The publishable network: created the first time a container of the chat asks
    /// for a port. On a host that NATs everything, a container on it may still reach
    /// out — a published service is a service; the isolated network is the strict one.
    async fn ensure_publish_network(&self, chat: &str) -> Result<(), String> {
        self.ensure_network_kind(chat, &publish_network(chat), false, true)
            .await
    }

    async fn ensure_network_kind(
        &self,
        chat: &str,
        name: &str,
        internal: bool,
        no_masquerade: bool,
    ) -> Result<(), String> {
        match self.docker.inspect_network(name, None).await {
            Ok(_) => return Ok(()),
            Err(e) if is_not_found(&e) => {}
            Err(e) => return Err(why(e)),
        }
        let mut net_labels = labels(chat, "", "", None);
        net_labels.remove(LABEL_NAME);
        net_labels.remove(LABEL_ROLE);
        net_labels.insert(LABEL_MANAGED.to_string(), "true".into());
        let request = NetworkCreateRequest {
            name: name.to_string(),
            driver: Some("bridge".to_string()),
            labels: Some(net_labels),
            internal: internal.then_some(true),
            // No masquerading where there must be none (the isolated and the publishable
            // networks); the egress network keeps the NAT — it IS the way out.
            options: no_masquerade.then(|| {
                HashMap::from([(
                    "com.docker.network.bridge.enable_ip_masquerade".to_string(),
                    "false".to_string(),
                )])
            }),
            ..Default::default()
        };
        match self.docker.create_network(request).await {
            Ok(_) => Ok(()),
            // Two containers racing to be first: one of them made it.
            Err(e) if status_of(&e) == Some(409) => Ok(()),
            Err(e) => Err(why(e)),
        }
    }

    /// Run something inside a running container and wait for it, for at most `limit`.
    /// Whatever it is runs in a process that writes its pid down first, so a command that
    /// overruns the limit (or a thread that is stopped) can be killed to the root of its
    /// tree.
    pub async fn exec(
        &self,
        container: &str,
        what: Exec<'_>,
        opts: ExecOptions<'_>,
    ) -> Result<ExecOutcome, String> {
        let ExecOptions {
            env,
            workdir,
            limit,
            cancel,
            on_output,
            user,
            grep,
            tail,
        } = opts;
        // The pid of what runs, for the kill; the script file, for a script on stdin.
        let token = crate::ids::random(8);
        let pidfile = format!("/tmp/.chat-exec-{token}.pid");
        let script_file = format!("/tmp/.chat-exec-{token}.sh");
        let mut env_full = vec![format!("CHAT_EXEC_PIDFILE={pidfile}")];
        let (cmd, attach_stdin, stdin) = match what {
            // One shell line, run as it stands: the shell sees it once, from the model.
            Exec::Line(line) => (
                vec![
                    "sh".to_string(),
                    "-c".to_string(),
                    "echo $$ > \"$CHAT_EXEC_PIDFILE\"; exec \"$@\"".to_string(),
                    "chat-exec".to_string(),
                    "sh".to_string(),
                    "-c".to_string(),
                    line.to_string(),
                ],
                false,
                None,
            ),
            // A whole script, fed on stdin: no quoting layer anywhere. It lands in a
            // file and runs with bash when the container has it, with sh otherwise.
            Exec::Script(script) => {
                env_full.push(format!("CHAT_EXEC_SCRIPT={script_file}"));
                (
                    vec![
                        "sh".to_string(),
                        "-c".to_string(),
                        "echo $$ > \"$CHAT_EXEC_PIDFILE\"; cat > \"$CHAT_EXEC_SCRIPT\"; \
                         exec \"$(command -v bash 2>/dev/null || echo sh)\" \"$CHAT_EXEC_SCRIPT\""
                            .to_string(),
                    ],
                    true,
                    Some(script.to_string()),
                )
            }
            // A script already in the container.
            Exec::File(path) => (
                vec![
                    "sh".to_string(),
                    "-c".to_string(),
                    "echo $$ > \"$CHAT_EXEC_PIDFILE\"; exec \"$(command -v bash 2>/dev/null || echo sh)\" \"$1\"".to_string(),
                    "chat-exec".to_string(),
                    path.to_string(),
                ],
                false,
                None,
            ),
        };
        // A numeric uid has no home of its own in a stock image: /tmp always works;
        // an explicit env still wins over it.
        if user.is_some() {
            env_full.push("HOME=/tmp".to_string());
        }
        env_full.extend(env.iter().map(|(k, v)| format!("{k}={v}")));
        let exec = self
            .docker
            .create_exec(
                container,
                ExecConfig {
                    attach_stdout: Some(true),
                    attach_stderr: Some(true),
                    attach_stdin: Some(attach_stdin),
                    env: Some(env_full),
                    cmd: Some(cmd),
                    working_dir: workdir.map(str::to_string),
                    user,
                    ..Default::default()
                },
            )
            .await
            .map_err(why)?;
        let mut output = match self
            .docker
            .start_exec(
                &exec.id,
                Some(StartExecOptions {
                    detach: false,
                    tty: false,
                    output_capacity: None,
                }),
            )
            .await
            .map_err(why)?
        {
            StartExecResults::Attached { output, input } => {
                if let Some(script) = stdin {
                    // The script goes in whole; closing the stream is its end.
                    use tokio::io::AsyncWriteExt;
                    let mut input = input;
                    input
                        .write_all(script.as_bytes())
                        .await
                        .map_err(|e| e.to_string())?;
                    input.shutdown().await.map_err(|e| e.to_string())?;
                }
                output
            }
            StartExecResults::Detached => return Err("the command came back detached".into()),
        };
        let mut text = Tail::new(48 * 1024);
        // `grep` and `tail` are applied line by line as the output arrives, so a
        // matching line in the middle of a huge output is not lost to the middle cut.
        let line_wise = grep.is_some() || tail.is_some();
        let mut pending: Vec<u8> = Vec::new();
        let mut last: VecDeque<Vec<u8>> = VecDeque::new();
        let mut cut_short = false;
        let deadline = tokio::time::sleep(limit);
        tokio::pin!(deadline);
        loop {
            tokio::select! {
                item = output.next() => match item {
                    Some(Ok(chunk)) => {
                        let bytes = chunk.into_bytes();
                        on_output(String::from_utf8_lossy(&bytes).into_owned());
                        if !line_wise {
                            text.push(&bytes);
                            continue;
                        }
                        pending.extend_from_slice(&bytes);
                        let mut start = 0;
                        for i in 0..pending.len() {
                            if pending[i] != b'\n' {
                                continue;
                            }
                            let line = &pending[start..=i];
                            let keep = grep
                                .as_ref()
                                .is_none_or(|re| re.is_match(&String::from_utf8_lossy(line)));
                            if keep {
                                match tail {
                                    Some(n) => {
                                        last.push_back(line.to_vec());
                                        if last.len() > n {
                                            last.pop_front();
                                        }
                                    }
                                    None => text.push(line),
                                }
                            }
                            start = i + 1;
                        }
                        pending.drain(..start);
                    }
                    Some(Err(e)) => return Err(format!("the stream from the container broke: {}", why(e))),
                    None => break,
                },
                _ = &mut deadline => { cut_short = true; break; }
                _ = cancel.cancelled() => {
                    self.kill_tree(container, &pidfile).await;
                    return Err("cancelled".into());
                }
            }
        }
        if cut_short {
            self.kill_tree(container, &pidfile).await;
        }
        let exit_code = self
            .docker
            .inspect_exec(&exec.id)
            .await
            .ok()
            .and_then(|s| s.exit_code);
        if line_wise && !pending.is_empty() {
            // A last line with no newline is a line too.
            let keep = grep
                .as_ref()
                .is_none_or(|re| re.is_match(&String::from_utf8_lossy(&pending)));
            if keep {
                match tail {
                    Some(n) => {
                        last.push_back(pending.clone());
                        if last.len() > n {
                            last.pop_front();
                        }
                    }
                    None => text.push(&pending),
                }
            }
        }
        let output = if tail.is_some() {
            let joined: Vec<u8> = last.into_iter().flatten().collect();
            String::from_utf8_lossy(&joined).into_owned()
        } else {
            text.finish()
        };
        Ok(ExecOutcome {
            exit_code,
            output,
            cut_short,
        })
    }

    /// Put a file inside a container, wherever it lives — `/etc/app/config.yaml`, a
    /// script in the agent's home. No shell, no quoting; and a path its user could not
    /// write from inside is no obstacle. Folders on the way are made.
    pub async fn put_file(
        &self,
        container: &str,
        path: &str,
        bytes: &[u8],
        mode: u32,
        owner: Option<(u32, u32)>,
    ) -> Result<(), String> {
        let (parent, name) = inside_path(path)?;
        let archive = || -> Result<Bytes, String> {
            let mut archive = tar::Builder::new(Vec::new());
            let mut header = tar::Header::new_gnu();
            header.set_size(bytes.len() as u64);
            header.set_mode(mode);
            if let Some((uid, gid)) = owner {
                header.set_uid(u64::from(uid));
                header.set_gid(u64::from(gid));
            }
            header.set_cksum();
            archive
                .append_data(&mut header, &name, bytes)
                .map_err(|e| e.to_string())?;
            Ok(Bytes::from(
                archive.into_inner().map_err(|e| e.to_string())?,
            ))
        };
        let options = q::UploadToContainerOptionsBuilder::default()
            .path(&parent)
            .build();
        match self
            .docker
            .upload_to_container(container, Some(options), body_full(archive()?))
            .await
        {
            Ok(()) => Ok(()),
            // The folder was not there yet ("Could not find the file /opt/x in
            // container …", a 404): make it and try once more.
            Err(e) => {
                let not_found = status_of(&e) == Some(404);
                let message = why(e);
                if !not_found && !message.contains("no such directory") {
                    return Err(message);
                }
                self.run_detached(container, &["mkdir", "-p", &parent])
                    .await?;
                let options = q::UploadToContainerOptionsBuilder::default()
                    .path(&parent)
                    .build();
                self.docker
                    .upload_to_container(container, Some(options), body_full(archive()?))
                    .await
                    .map_err(why)
            }
        }
    }

    /// A file out of a container: its bytes, or none when there is no such file.
    pub async fn get_file(&self, container: &str, path: &str) -> Result<Option<Vec<u8>>, String> {
        let options = q::DownloadFromContainerOptionsBuilder::default()
            .path(path)
            .build();
        let mut stream = self
            .docker
            .download_from_container(container, Some(options));
        let mut bytes = Vec::new();
        while let Some(chunk) = stream.next().await {
            match chunk {
                Ok(chunk) => {
                    bytes.extend_from_slice(&chunk);
                    if bytes.len() > 8 << 20 {
                        return Err("the file is over 8 MiB".into());
                    }
                }
                Err(e) if is_not_found(&e) => return Ok(None),
                Err(e) => return Err(why(e)),
            }
        }
        let mut archive = tar::Archive::new(bytes.as_slice());
        let mut found = None;
        for entry in archive.entries().map_err(|e| e.to_string())? {
            let mut entry = entry.map_err(|e| e.to_string())?;
            if entry.header().entry_type().is_dir() {
                return Err("that is a folder, not a file".into());
            }
            let mut data = Vec::new();
            std::io::Read::read_to_end(&mut entry, &mut data).map_err(|e| e.to_string())?;
            found = Some(data);
        }
        Ok(found)
    }

    // ---- sessions: an exec made to order, for the page's console

    pub async fn create_session(
        &self,
        container: &str,
        config: ExecConfig,
    ) -> Result<String, String> {
        self.docker
            .create_exec(container, config)
            .await
            .map(|exec| exec.id)
            .map_err(why)
    }

    pub async fn start_session_tty(&self, id: &str) -> Result<StartExecResults, String> {
        self.docker
            .start_exec(
                id,
                Some(StartExecOptions {
                    detach: false,
                    tty: true,
                    output_capacity: None,
                }),
            )
            .await
            .map_err(why)
    }

    pub async fn resize_session(&self, id: &str, cols: u16, rows: u16) -> Result<(), String> {
        let options = q::ResizeExecOptionsBuilder::default()
            .h(i32::from(rows))
            .w(i32::from(cols))
            .build();
        self.docker.resize_exec(id, options).await.map_err(why)
    }

    /// Start a short command without waiting for it.
    async fn run_detached(&self, container: &str, cmd: &[&str]) -> Result<(), String> {
        let exec = self
            .docker
            .create_exec(
                container,
                ExecConfig {
                    cmd: Some(cmd.iter().map(|c| c.to_string()).collect()),
                    ..Default::default()
                },
            )
            .await
            .map_err(why)?;
        self.docker
            .start_exec(
                &exec.id,
                Some(StartExecOptions {
                    detach: true,
                    tty: false,
                    output_capacity: None,
                }),
            )
            .await
            .map(|_| ())
            .map_err(why)
    }

    /// Terminate the process a previous `exec` left behind, and its children.
    /// End every shell of a container that is not among `keep` (pidfile names): the ones
    /// a previous run of the service left behind when it stopped — nobody can reach them.
    pub async fn sweep_shells(&self, container: &str, keep: &[String]) {
        const SWEEP: &str = r#"
            keep=" $1 "
            for f in /tmp/.chat-shell-*.pid; do
                [ -f "$f" ] || continue
                case "$keep" in *" $f "*) continue;; esac
                p=$(cat "$f" 2>/dev/null); [ -n "$p" ] && kill -KILL "$p" 2>/dev/null
                rm -f "$f"
            done"#;
        let Ok(exec) = self
            .docker
            .create_exec(
                container,
                ExecConfig {
                    cmd: Some(vec![
                        "sh".to_string(),
                        "-c".to_string(),
                        SWEEP.to_string(),
                        "chat-sweep-shells".to_string(),
                        keep.join(" ").to_string(),
                    ]),
                    ..Default::default()
                },
            )
            .await
            .map_err(why)
        else {
            return;
        };
        let _ = self
            .docker
            .start_exec(
                &exec.id,
                Some(StartExecOptions {
                    detach: true,
                    tty: false,
                    output_capacity: None,
                }),
            )
            .await;
    }

    /// End an interactive shell by the pid it wrote, with what it runs: the children get
    /// TERM, the shell itself KILL — an interactive bash ignores TERM, found live.
    pub async fn end_shell(&self, container: &str, pidfile: &str) {
        const END: &str = r#"
            p=$(cat "$1" 2>/dev/null); [ -n "$p" ] || exit 0
            for c in $(pgrep -P "$p" 2>/dev/null); do kill -TERM "$c" 2>/dev/null; done
            kill -KILL "$p" 2>/dev/null; rm -f "$1""#;
        let Ok(exec) = self
            .docker
            .create_exec(
                container,
                ExecConfig {
                    cmd: Some(vec![
                        "sh".to_string(),
                        "-c".to_string(),
                        END.to_string(),
                        "chat-end-shell".to_string(),
                        pidfile.to_string(),
                    ]),
                    ..Default::default()
                },
            )
            .await
            .map_err(why)
        else {
            return;
        };
        let _ = self
            .docker
            .start_exec(
                &exec.id,
                Some(StartExecOptions {
                    detach: true,
                    tty: false,
                    output_capacity: None,
                }),
            )
            .await;
    }

    pub(crate) async fn kill_tree(&self, container: &str, pidfile: &str) {
        const KILL: &str = r#"
            p=$(cat "$1" 2>/dev/null); [ -n "$p" ] || exit 0
            for c in $(pgrep -P "$p" 2>/dev/null); do
                pkill -TERM -P "$c" 2>/dev/null; kill -TERM "$c" 2>/dev/null
            done
            kill -TERM "$p" 2>/dev/null; rm -f "$1""#;
        let Ok(exec) = self
            .docker
            .create_exec(
                container,
                ExecConfig {
                    cmd: Some(vec![
                        "sh".to_string(),
                        "-c".to_string(),
                        KILL.to_string(),
                        "chat-kill".to_string(),
                        pidfile.to_string(),
                    ]),
                    ..Default::default()
                },
            )
            .await
        else {
            return;
        };
        let _ = self
            .docker
            .start_exec(
                &exec.id,
                Some(StartExecOptions {
                    detach: true,
                    tty: false,
                    output_capacity: None,
                }),
            )
            .await;
    }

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

    /// Build one of the chat's images from a Dockerfile in `context`, the workspace's
    /// own `.dockerignore` respected. Output comes back as it streams; the tail of the
    /// log is what is returned.
    pub async fn build(
        &self,
        chat: &str,
        tag: &str,
        context: &Path,
        dockerfile: &str,
        on_output: &mut (dyn FnMut(String) + Send),
    ) -> Result<String, String> {
        let dir = context.to_path_buf();
        let dockerfile_name = dockerfile.to_string();
        let tarball = tokio::task::spawn_blocking(move || {
            context_tarball(&dir, &NEVER_IN_AN_IMAGE, &dockerfile_name)
        })
        .await
        .map_err(|e| e.to_string())??;
        let mut args = HashMap::new();
        // A Dockerfile can make a user that owns the workspace files the same way the
        // service does, so files written from inside and outside do not fight over uids.
        if let Some((uid, gid)) = file_owner(context) {
            args.insert("CHAT_UID".to_string(), uid.to_string());
            args.insert("CHAT_GID".to_string(), gid.to_string());
        }
        let tags = HashMap::from([
            (LABEL_MANAGED.to_string(), "true".to_string()),
            (LABEL_CHAT.to_string(), chat.to_string()),
        ]);
        // BuildKit on a loaded or freshly restarted engine sometimes answers "no active
        // sessions" mid-metadata — a transient of its own, on any platform. One retry,
        // and the failure that remains is the real one.
        for attempt in 0..2 {
            let options = q::BuildImageOptionsBuilder::default()
                .dockerfile(dockerfile)
                .t(&image_tag(chat, tag))
                .buildargs(&args)
                .labels(&tags)
                // BuildKit: cache mounts and secret mounts in Dockerfiles need it.
                .version(q::BuilderVersion::BuilderBuildKit)
                .build();
            let mut stream = self.docker.build_image(
                options,
                None,
                Some(body_full(Bytes::from(tarball.clone()))),
            );
            let mut log = Tail::new(48 * 1024);
            let mut seen = HashSet::new();
            let mut failure: Option<String> = None;
            while let Some(item) = stream.next().await {
                match item {
                    Ok(info) => {
                        if let Some(err) = info.error_detail {
                            let message = err.message.unwrap_or_else(|| "the build failed".into());
                            failure = Some(format!(
                                "{}\n\nLast output:\n{}",
                                message.trim(),
                                log.finish()
                            ));
                            break;
                        }
                        for line in build_lines(info, &mut seen) {
                            on_output(line.clone());
                            log.push(line.as_bytes());
                        }
                    }
                    Err(e) => {
                        failure = Some(format!("{}\n\nLast output:\n{}", why(e), log.finish()));
                        break;
                    }
                }
            }
            let Some(message) = failure else {
                return Ok(log.finish());
            };
            if attempt == 0 && message.contains("no active sessions") {
                on_output("BuildKit lost its session; trying once more…".to_string());
                tokio::time::sleep(Duration::from_millis(800)).await;
                continue;
            }
            if message.contains("no active session") {
                // Docker 28's BuildKit cannot resolve a cold base image's metadata
                // without a gRPC session, which only the CLI speaks. The engine API
                // stays the way; on this failure the CLI does the build instead.
                on_output("This engine's BuildKit cannot fetch the base metadata over the API; building with the docker CLI…".to_string());
                return self
                    .build_via_cli(
                        &BuildSpec {
                            chat,
                            tag,
                            context,
                            dockerfile,
                            args: &args,
                            labels: &tags,
                        },
                        on_output,
                    )
                    .await;
            }
            return Err(message);
        }
        unreachable!()
    }

    /// The same build through the host's `docker` CLI: its session handling is what an
    /// older BuildKit needs for a cold registry lookup. Same context, tag, args, labels.
    async fn build_via_cli(
        &self,
        spec: &BuildSpec<'_>,
        on_output: &mut (dyn FnMut(String) + Send),
    ) -> Result<String, String> {
        let BuildSpec {
            chat,
            tag,
            context,
            dockerfile,
            args,
            labels,
        } = spec;
        let mut cmd = tokio::process::Command::new("docker");
        cmd.arg("build")
            .arg("--file")
            // The CLI resolves a relative -f against ITS working directory, not the
            // context: give it the absolute path or it reads somebody else's Dockerfile.
            .arg(context.join(dockerfile))
            .arg("--tag")
            .arg(image_tag(chat, tag));
        for (k, v) in args.iter() {
            cmd.arg("--build-arg").arg(format!("{k}={v}"));
        }
        for (k, v) in labels.iter() {
            cmd.arg("--label").arg(format!("{k}={v}"));
        }
        cmd.arg(context);
        let output = cmd
            .output()
            .await
            .map_err(|e| format!("the docker CLI is not there either: {e}"))?;
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        on_output(text.clone());
        let end: String = text
            .chars()
            .rev()
            .take(2_000)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        if output.status.success() {
            Ok(end)
        } else {
            Err(format!(
                "the CLI build failed too:
{end}"
            ))
        }
    }

    pub async fn images(&self, chat: &str) -> Result<Vec<Image>, String> {
        let mut filters = HashMap::new();
        filters.insert("label".to_string(), vec![format!("{LABEL_CHAT}={chat}")]);
        let options = q::ListImagesOptionsBuilder::default()
            .filters(&filters)
            .build();
        let images = self.docker.list_images(Some(options)).await.map_err(why)?;
        Ok(images
            .iter()
            .flat_map(|image| {
                image.repo_tags.iter().map(|tag| Image {
                    tag: tag.clone(),
                    id: image.id.chars().skip(7).take(12).collect(),
                    size: image.size,
                })
            })
            .collect())
    }

    pub async fn remove_image(&self, reference: &str) -> Result<(), String> {
        let options = q::RemoveImageOptionsBuilder::default()
            .force(false)
            .noprune(false)
            .build();
        self.docker
            .remove_image(reference, Some(options), None)
            .await
            .map(|_| ())
            .map_err(why)
    }

    pub async fn has_image(&self, image: &str) -> bool {
        self.docker
            .inspect_image(image, None::<q::InspectImageOptions>)
            .await
            .is_ok()
    }

    /// A named volume, labelled as the chat's, made if it is not there yet. Its engine
    /// name is what gets mounted.
    pub async fn ensure_volume(&self, chat: &str, name: &str) -> Result<String, String> {
        if !valid_name(name) {
            return Err(format!(
                "`{name}` is not a volume name: 1–40 characters of a-z, 0-9 and '-'"
            ));
        }
        let full = volume_name(chat, name);
        match self.docker.inspect_volume(&full).await {
            Ok(_) => return Ok(full),
            Err(e) if is_not_found(&e) => {}
            Err(e) => return Err(why(e)),
        }
        let request = VolumeCreateRequest {
            name: Some(full.clone()),
            labels: Some(labels(chat, name, "", None)),
            ..Default::default()
        };
        match self.docker.create_volume(request).await {
            Ok(_) => Ok(full),
            // Two containers racing to be first: one of them made it.
            Err(e)
                if status_of(&e) == Some(409)
                    || self.docker.inspect_volume(&full).await.is_ok() =>
            {
                Ok(full)
            }
            Err(e) => Err(why(e)),
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_dockerfile_and_the_dockerignore_travel_even_when_excluded() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("ctx");
        std::fs::create_dir_all(root.join("build")).unwrap();
        std::fs::write(root.join("Dockerfile"), "FROM alpine\n").unwrap();
        std::fs::write(root.join("build/probe.Dockerfile"), "FROM alpine\n").unwrap();
        // A `*` rule leaves out even the file the build was asked for, and the rules file.
        std::fs::write(root.join(".dockerignore"), "*\n").unwrap();
        let bytes = context_tarball(&root, &[], "build/probe.Dockerfile").unwrap();
        let mut archive = tar::Archive::new(bytes.as_slice());
        let mut names = Vec::new();
        let mut ignore = String::new();
        for entry in archive.entries().unwrap() {
            let mut entry = entry.unwrap();
            let name = entry.path().unwrap().to_string_lossy().to_string();
            if name == ".dockerignore" {
                std::io::Read::read_to_string(&mut entry, &mut ignore).unwrap();
            }
            names.push(name);
        }
        assert!(
            names.contains(&"build/probe.Dockerfile".to_string()),
            "{names:?}"
        );
        assert!(ignore.contains("!build/probe.Dockerfile"), "{ignore}");
    }

    #[test]
    fn names_are_lowercased_and_scoped_to_the_chat() {
        assert_eq!(
            container_name("01M8QX50GF1KXW6Q119D55ZDAT", "pg"),
            "chat-01m8qx50gf1kxw6q119d55zdat-pg"
        );
        assert_eq!(
            image_tag("01M8QX50GF1KXW6Q119D55ZDAT", "tools"),
            "chat-01m8qx50gf1kxw6q119d55zdat:tools"
        );
        assert_eq!(
            network("01M8QX50GF1KXW6Q119D55ZDAT"),
            "chat-01m8qx50gf1kxw6q119d55zdat"
        );
        assert_eq!(
            egress_network("01M8QX50GF1KXW6Q119D55ZDAT"),
            "chat-01m8qx50gf1kxw6q119d55zdat-egress"
        );
        assert_eq!(
            volume_name("01M8QX50GF1KXW6Q119D55ZDAT", "data"),
            "chat-01m8qx50gf1kxw6q119d55zdat-data"
        );
    }

    #[test]
    fn names_reject_what_the_engine_would_mangle() {
        for good in ["pg", "postgres-17", "a", "x-y-z"] {
            assert!(valid_name(good), "{good}");
        }
        for bad in ["", "-pg", "Postgres", "pg_", "a b", "a/b", &"a".repeat(41)] {
            assert!(!valid_name(bad), "{bad:?}");
        }
        assert!(valid_tag("tools") && valid_tag("v1.2_beta"));
        assert!(!valid_tag("Tool Box") && !valid_tag(""));
        assert!(valid_image("postgres:17") && valid_image("ghcr.io/owner/img@sha256:abc"));
        assert!(!valid_image("") && !valid_image("a b"));
    }

    #[test]
    fn tail_keeps_both_ends_and_counts_the_middle() {
        let mut tail = Tail::new(20);
        tail.push(b"0123456789");
        assert_eq!(tail.finish(), "0123456789");

        let mut tail = Tail::new(20);
        for i in 0..10 {
            tail.push(format!("{i:04}").as_bytes());
        }
        let out = tail.finish();
        assert!(out.starts_with("0000"), "{out}");
        assert!(out.ends_with("0009"), "{out}");
        assert!(out.contains("bytes skipped"), "{out}");
    }

    #[test]
    fn secrets_archive_is_a_directory_of_plain_files() {
        let bytes = secrets_archive(
            &[
                ("pg_password".into(), b"s3cret".to_vec()),
                ("vpn.conf".into(), b"k=".to_vec()),
            ],
            None,
        )
        .unwrap();
        let mut archive = tar::Archive::new(bytes.as_slice());
        let mut names = Vec::new();
        for entry in archive.entries().unwrap() {
            let entry = entry.unwrap();
            names.push((
                entry.path().unwrap().to_string_lossy().into_owned(),
                entry.header().mode().unwrap(),
            ));
        }
        assert_eq!(
            names,
            vec![
                ("secrets".into(), 0o755),
                ("secrets/pg_password".into(), 0o600),
                ("secrets/vpn.conf".into(), 0o600)
            ]
        );
        assert!(secrets_archive(&[("../x".into(), vec![])], None).is_err());
        assert!(secrets_archive(&[(".ssh".into(), vec![])], None).is_err());
    }

    /// An image the engine does not have yet is pulled — the common case for the agent,
    /// which names whatever image it likes. Off unless `CHAT_DOCKER_TEST=1`.
    #[tokio::test]
    async fn an_absent_image_is_pulled() {
        if std::env::var("CHAT_DOCKER_TEST").is_err() {
            return;
        }
        const CHAT: &str = "01CHATTEST000000000000001";
        let engine = Engine::connect("unix:///var/run/docker.sock")
            .await
            .unwrap();
        engine.remove_chat(CHAT).await;
        let container = engine
            .run(
                CHAT,
                RunSpec {
                    name: "pulled".into(),
                    role: ROLE_SERVICE,
                    image: std::env::var("CHAT_TEST_PULL_IMAGE")
                        .unwrap_or_else(|_| "busybox:1.37".into()),
                    command: Some("sleep 30".into()),
                    env: vec![],
                    ports: vec![],
                    workspace: None,
                    secrets: vec![],
                    volumes: vec![],
                    internet: false,
                    net_admin: false,
                    devices: vec![],
                    thread: None,
                },
                false,
            )
            .await;
        match container {
            Ok(c) => assert_eq!(c.state, "running", "{c:?}"),
            Err(e) => panic!("pulling busybox:1.37 failed: {e}"),
        }
        engine.remove_chat(CHAT).await;
    }

    /// Everything above, against a real engine. Off unless `CHAT_DOCKER_TEST=1`: it
    /// needs Docker on this machine and the public image `alpine:3`.
    /// A cold base image (an old tag, never built on this host) is the case Docker 28's
    /// BuildKit cannot do over the API: "no active sessions". The CLI fallback must
    /// carry it. Off unless CHAT_TEST_BUILD_BASE names such a base; a real engine.
    #[tokio::test]
    async fn a_cold_base_builds_through_the_cli_fallback() {
        let Ok(base) = std::env::var("CHAT_TEST_BUILD_BASE") else {
            return;
        };
        let host =
            std::env::var("DOCKER_HOST").unwrap_or_else(|_| "unix:///var/run/docker.sock".into());
        let engine = Engine::connect(&host).await.unwrap();
        let chat = crate::ids::ulid();
        let dir = tempfile::tempdir().unwrap();
        let context = dir.path().join("ctx");
        std::fs::create_dir_all(&context).unwrap();
        std::fs::write(
            context.join("Dockerfile"),
            format!("FROM {base}\nRUN echo cold-ok\n"),
        )
        .unwrap();
        let log = engine
            .build(&chat, "cold", &context, "Dockerfile", &mut |_| {})
            .await
            .unwrap();
        assert!(!log.is_empty());
        let _ = engine.remove_image(&image_tag(&chat, "cold")).await;
    }

    #[tokio::test]
    async fn a_real_engine_builds_runs_executes_and_forgets() {
        use crate::ids;
        if std::env::var("CHAT_DOCKER_TEST").is_err() {
            return;
        }
        const CHAT: &str = "01CHATTEST000000000000000";
        async fn run(
            engine: &Engine,
            container: &str,
            command: &str,
        ) -> (Result<ExecOutcome, String>, String) {
            let mut heard = String::new();
            let out = engine
                .exec(
                    container,
                    Exec::Line(command),
                    ExecOptions {
                        user: None,
                        grep: None,
                        tail: None,
                        env: &[],
                        workdir: None,
                        limit: Duration::from_secs(20),
                        cancel: &CancellationToken::new(),
                        on_output: &mut |piece| heard.push_str(&piece),
                    },
                )
                .await;
            (out, heard)
        }
        /// `pattern` is a regex that does not match the shell that runs the check itself.
        async fn run_with(
            engine: &Engine,
            container: &str,
            what: Exec<'_>,
        ) -> (Result<ExecOutcome, String>, String) {
            let mut heard = String::new();
            let out = engine
                .exec(
                    container,
                    what,
                    ExecOptions {
                        user: None,
                        grep: None,
                        tail: None,
                        env: &[],
                        workdir: None,
                        limit: Duration::from_secs(20),
                        cancel: &CancellationToken::new(),
                        on_output: &mut |piece| heard.push_str(&piece),
                    },
                )
                .await;
            (out, heard)
        }
        async fn gone(engine: &Engine, container: &str, pattern: &str) -> bool {
            let (out, _) = run(
                engine,
                container,
                &format!("pgrep -f '{pattern}' >/dev/null && echo still-alive || echo gone"),
            )
            .await;
            out.unwrap().output.contains("gone")
        }

        let host = std::env::var("CHAT_DOCKER_HOST")
            .unwrap_or_else(|_| "unix:///var/run/docker.sock".into());
        let engine = Engine::connect(&host).await.unwrap();
        assert!(!engine.version().await.unwrap().is_empty());
        engine.remove_chat(CHAT).await;

        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::write(workspace.join("from-host.txt"), "hello\n").unwrap();
        let plain = |name: &'static str| RunSpec {
            name: name.into(),
            role: ROLE_SERVICE,
            image: "alpine:3".into(),
            command: None,
            env: vec![],
            ports: vec![],
            workspace: None,
            secrets: vec![],
            volumes: vec![],
            internet: false,
            net_admin: false,
            devices: vec![],
            thread: None,
        };

        // ---- run with the workspace, a secret, a port and the internet
        let mut first = plain("probe");
        first.command = Some("sleep 300".into());
        first.env = vec![("WHO".into(), "probe".into())];
        first.ports = vec![80];
        first.workspace = Some(workspace.clone());
        first.secrets = vec![("token.txt".into(), b"abc".to_vec())];
        first.internet = true;
        let container = engine.run(CHAT, first.clone(), false).await.unwrap();
        assert_eq!(container.state, "running", "{container:?}");
        assert_eq!(container.secrets, vec!["token.txt"]);
        assert!(container.workspace && container.internet, "{container:?}");
        assert_eq!(
            container.ports.len(),
            1,
            "published on localhost: {container:?}"
        );
        let full = container_name(CHAT, "probe");

        // ---- the same name twice is refused; replace recreates
        let again = engine.run(CHAT, plain("probe"), false).await;
        assert!(again.unwrap_err().contains("replace=true"));
        engine.run(CHAT, first, true).await.unwrap();
        assert_eq!(engine.list(CHAT).await.unwrap().len(), 1);

        // ---- secrets and the workspace are plain files inside
        let (out, heard) = run(&engine, &full, "cat /run/secrets/token.txt; echo; cat /workspace/from-host.txt; echo $WHO; cat /tmp/.chat-exec-*.pid >/dev/null && echo pidfile-there").await;
        let out = out.unwrap();
        assert_eq!(out.exit_code, Some(0), "{}", out.output);
        assert_eq!(out.output, "abc\nhello\nprobe\npidfile-there\n");
        assert!(
            heard == out.output,
            "every chunk reaches the listener as it comes: {heard:?}"
        );

        let (out, _) = run(
            &engine,
            &full,
            "echo from-container > /workspace/written.txt && test -w /workspace && echo writable",
        )
        .await;
        assert!(out.unwrap().output.contains("writable"));
        assert_eq!(
            std::fs::read_to_string(workspace.join("written.txt")).unwrap(),
            "from-container\n"
        );

        let (out, _) = run(&engine, &full, "ip route; wget -qO- -T 5 http://1.1.1.1/ >/dev/null 2>&1 && echo online || echo offline").await;
        let out = out.unwrap();
        assert!(
            out.output.contains("online"),
            "internet was asked for:\n{}",
            out.output
        );

        // ---- a script on stdin: quotes, dollars and backslashes travel exactly as written
        let (out, _) = run_with(&engine, &full, Exec::Script("set -e\nname=\"world 'quoted' \\\"x\\\"\"\necho \"hello $name\"\nprintf '%s\\n' 'a  b' \"c    d\"\n")).await;
        let out = out.unwrap();
        assert_eq!(out.output, "hello world 'quoted' \"x\"\na  b\nc    d\n");

        // ---- a script by path, put there without a shell; and files read back
        engine
            .put_file(
                &full,
                "/opt/chat/probe.sh",
                b"#!/bin/sh\necho from-file $((6*7))\n",
                0o755,
                None,
            )
            .await
            .unwrap();
        assert_eq!(
            engine
                .get_file(&full, "/opt/chat/probe.sh")
                .await
                .unwrap()
                .unwrap(),
            b"#!/bin/sh\necho from-file $((6*7))\n"
        );
        let (out, _) = run_with(&engine, &full, Exec::File("/opt/chat/probe.sh")).await;
        assert_eq!(out.unwrap().output, "from-file 42\n");
        assert!(engine.get_file(&full, "/nope").await.unwrap().is_none());
        assert!(
            engine
                .put_file(&full, "relative/x", b"x", 0o644, None)
                .await
                .is_err()
        );
        assert!(
            engine
                .put_file(&full, "/../x", b"x", 0o644, None)
                .await
                .is_err()
        );
        let (out, _) = run_with(&engine, &full, Exec::File("/no/such/script.sh")).await;
        assert!(out.unwrap().exit_code != Some(0));

        // ---- a command that overruns its limit is killed; so is a cancelled one
        let out = engine
            .exec(
                &full,
                Exec::Line("sleep 310"),
                ExecOptions {
                    user: None,
                    grep: None,
                    tail: None,
                    env: &[],
                    workdir: None,
                    limit: Duration::from_millis(800),
                    cancel: &CancellationToken::new(),
                    on_output: &mut |_: String| {},
                },
            )
            .await
            .unwrap();
        assert!(out.cut_short, "{out:?}");
        let cancel = CancellationToken::new();
        let killer = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            killer.cancel();
        });
        let out = engine
            .exec(
                &full,
                Exec::Line("sleep 400"),
                ExecOptions {
                    user: None,
                    grep: None,
                    tail: None,
                    env: &[],
                    workdir: None,
                    limit: Duration::from_secs(30),
                    cancel: &cancel,
                    on_output: &mut |_: String| {},
                },
            )
            .await;
        assert_eq!(out.unwrap_err(), "cancelled");
        tokio::time::sleep(Duration::from_millis(700)).await;
        assert!(
            gone(&engine, &full, "sleep 31[0]").await,
            "the sleeper was killed"
        );
        assert!(
            gone(&engine, &full, "sleep 40[0]").await,
            "the cancelled sleeper was killed"
        );

        // ---- nothing outside the chat can be addressed
        let out = engine
            .exec(
                "definitely-not-a-container",
                Exec::Line("true"),
                ExecOptions {
                    user: None,
                    grep: None,
                    tail: None,
                    env: &[],
                    workdir: None,
                    limit: Duration::from_secs(5),
                    cancel: &CancellationToken::new(),
                    on_output: &mut |_: String| {},
                },
            )
            .await;
        assert!(out.unwrap_err().contains("engine answered"));

        // ---- events flow (the stream is lazy: it must be polled to be subscribed)
        let (tx, mut rx) = tokio::sync::mpsc::channel(16);
        let mut events = engine.events();
        tokio::spawn(async move {
            while let Some(event) = events.next().await {
                if tx.send(event).await.is_err() {
                    break;
                }
            }
        });
        tokio::time::sleep(Duration::from_millis(400)).await;
        run(&engine, &full, "true").await.0.unwrap();
        let event = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(
            (event.chat.as_str(), event.name.as_str()),
            (CHAT, "probe"),
            "{event:?}"
        );

        // ---- lifecycle
        engine.stop(CHAT, "probe").await.unwrap();
        assert_eq!(
            engine.find(CHAT, "probe").await.unwrap().unwrap().state,
            "exited"
        );
        engine.start(CHAT, "probe").await.unwrap();
        assert_eq!(
            engine.find(CHAT, "probe").await.unwrap().unwrap().state,
            "running"
        );
        engine.remove(CHAT, "probe").await.unwrap();
        assert!(
            engine.list(CHAT).await.unwrap().is_empty(),
            "only the chat's own containers"
        );
        assert!(engine.remove(CHAT, "not-there").await.is_err());

        // ---- build an image of the chat's own, then run it
        let context = dir.path().join("context");
        std::fs::create_dir_all(&context).unwrap();
        std::fs::write(context.join("Dockerfile"), "FROM alpine:3\nARG CHAT_UID\nRUN echo built-ok > /marker && echo uid=$CHAT_UID >> /marker\n").unwrap();
        std::fs::write(context.join(".dockerignore"), "skipme\n").unwrap();
        std::fs::write(context.join("skipme"), "x").unwrap();
        let mut heard = String::new();
        let tail = engine
            .build(CHAT, "tools", &context, "Dockerfile", &mut |line| {
                heard.push_str(&line)
            })
            .await
            .unwrap();
        assert!(heard.contains("RUN"), "the build talks as it goes: {heard}");
        assert!(!tail.is_empty());
        let images = engine.images(CHAT).await.unwrap();
        assert_eq!(
            images.iter().map(|i| i.tag.as_str()).collect::<Vec<_>>(),
            vec![image_tag(CHAT, "tools")]
        );

        let missing = engine
            .run(
                CHAT,
                RunSpec {
                    image: image_tag(CHAT, "never-built"),
                    ..plain("x")
                },
                false,
            )
            .await;
        assert!(
            missing.unwrap_err().contains("not built"),
            "an image of the chat is never pulled"
        );

        let mut built = plain("built");
        built.image = image_tag(CHAT, "tools");
        built.command = Some("sleep 60".into());
        built.thread = Some("t1".into());
        let built = engine.run(CHAT, built, false).await.unwrap();
        assert_eq!(built.thread.as_deref(), Some("t1"));
        let (out, _) = run(&engine, &container_name(CHAT, "built"), "cat /marker").await;
        let out = out.unwrap();
        assert!(out.output.starts_with("built-ok"), "{}", out.output);
        assert!(
            out.output.contains("uid="),
            "build args passed: {}",
            out.output
        );
        assert!(engine.logs(CHAT, "built", 10).await.unwrap().is_empty());

        // ---- the whole chat forgotten
        let removed = engine.remove_chat(CHAT).await;
        assert!(
            removed.iter().any(|r| r.starts_with("container built")),
            "{removed:?}"
        );
        assert!(
            removed.iter().any(|r| r.starts_with("network ")),
            "{removed:?}"
        );
        assert!(
            removed.iter().any(|r| r.starts_with("image ")),
            "{removed:?}"
        );
        assert!(engine.list(CHAT).await.unwrap().is_empty());
        assert!(engine.images(CHAT).await.unwrap().is_empty());
        let _ = ids::random(2);
    }

    #[test]
    fn build_progress_becomes_readable_lines() {
        // A BuildKit status message, as the engine sends it: steps, their output, errors.
        let status = match BuildInfoAux::BuildKit(Default::default()) {
            BuildInfoAux::BuildKit(status) => status,
            _ => unreachable!(),
        };
        let step = |digest: &str, name: &str, cached: bool| {
            let mut vertex = status.vertexes.first().cloned().unwrap_or_default();
            vertex.digest = digest.into();
            vertex.name = name.into();
            vertex.cached = cached;
            vertex.started = Some(Default::default());
            vertex
        };
        let mut first = status.clone();
        first.vertexes = vec![
            step("sha:a", "[1/2] RUN echo built-ok > /marker", false),
            step("sha:b", "[internal] load metadata", true),
        ];
        let mut said = HashSet::new();
        assert_eq!(
            build_lines(
                BuildInfo {
                    aux: Some(BuildInfoAux::BuildKit(first)),
                    stream: None,
                    ..Default::default()
                },
                &mut said
            ),
            vec![
                "[1/2] RUN echo built-ok > /marker".to_string(),
                "[internal] load metadata (cached)".to_string()
            ]
        );
        // The same step again says nothing new; its output and an error do.
        let mut second = status.clone();
        second.vertexes = vec![step("sha:a", "[1/2] RUN echo built-ok > /marker", false)];
        second.logs = vec![{
            let mut log = second.logs.first().cloned().unwrap_or_default();
            log.msg = b"built-ok\n".to_vec();
            log
        }];
        assert_eq!(
            build_lines(
                BuildInfo {
                    aux: Some(BuildInfoAux::BuildKit(second)),
                    stream: None,
                    ..Default::default()
                },
                &mut said
            ),
            vec!["built-ok\n".to_string()]
        );
        let mut third = status.clone();
        let mut failed = step("sha:a", "[2/2] RUN false", false);
        failed.error = "process /bin/sh did not complete successfully: exit code: 1".into();
        third.vertexes = vec![failed];
        let lines = build_lines(
            BuildInfo {
                aux: Some(BuildInfoAux::BuildKit(third)),
                stream: Some("naming to chat-x:tools\n".into()),
                ..Default::default()
            },
            &mut said,
        );
        assert_eq!(lines, vec!["ERROR [2/2] RUN false: process /bin/sh did not complete successfully: exit code: 1".to_string(), "naming to chat-x:tools\n".to_string()]);
    }

    #[test]
    fn context_tarball_honours_dockerignore_and_keeps_symlinks_as_links() {
        let dir = tempfile::tempdir().unwrap();
        // The context is one directory inside the temporary one; the rest is outside it.
        let root = dir.path().join("ctx");
        std::fs::create_dir_all(root.join("scripts/nested")).unwrap();
        std::fs::write(root.join("Dockerfile"), "FROM alpine\n").unwrap();
        std::fs::write(root.join(".dockerignore"), "memory\n*.log\n").unwrap();
        std::fs::write(root.join("app.log"), "noise").unwrap();
        std::fs::write(root.join("scripts/nested/run.sh"), "#!/bin/sh\n").unwrap();
        std::fs::create_dir_all(root.join("memory")).unwrap();
        std::fs::write(root.join("memory/notes.md"), "private notes").unwrap();
        std::fs::write(dir.path().join("outside.txt"), "not in the context").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("../../outside.txt", root.join("scripts/link")).unwrap();

        let bytes = context_tarball(&root, &[], "Dockerfile").unwrap();
        let mut archive = tar::Archive::new(bytes.as_slice());
        let mut names = Vec::new();
        for entry in archive.entries().unwrap() {
            let entry = entry.unwrap();
            names.push(format!("{:?}", entry.header().entry_type()));
            names.push(entry.path().unwrap().to_string_lossy().into_owned());
        }
        let joined = names.join(" ");
        assert!(
            joined.contains("Dockerfile") && joined.contains(".dockerignore"),
            "{joined}"
        );
        assert!(joined.contains("scripts/nested/run.sh"), "{joined}");
        assert!(
            !joined.contains("app.log") && !joined.contains("memory"),
            "ignored files stay out: {joined}"
        );
        assert!(
            !joined.contains("outside.txt"),
            "nothing is read from outside: {joined}"
        );
        #[cfg(unix)]
        assert!(
            joined.contains("Symlink") && joined.contains("scripts/link"),
            "{joined}"
        );
    }
}
