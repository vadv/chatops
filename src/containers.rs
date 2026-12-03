//! The agent's hands: the chat's workspace, seen as files, and the containers of the
//! chat. Files never leave the workspace, and a container is only ever one of the chat's
//! own — the engine decides what exists, the labels decide what may be touched.

use std::{sync::Arc, time::Duration};

use serde_json::Value;

use crate::{
    docker::{self, Container, Engine, Exec, ExecOptions, ROLE_SERVICE, ROLE_WORKSPACE, RunSpec},
    secrets,
    tools::{self, Registry, ToolCtx, ToolResult, ToolSpec, obj, required},
    workspace::Workspace,
};

/// The name of the container that is the agent's own shell.
pub const WORKSPACE_CONTAINER: &str = "workspace";
/// Longest a single command may run, in seconds.
pub const MAX_EXEC_SECONDS: u64 = 600;

/// A bare name is the chat's own image when `container_build` made one by that name
/// (`tools` → `chat-…:tools`), and a public image otherwise (`alpine`, `redis`). Found
/// live: `alpine` was taken for a tag of the chat's own and refused — "is not built" —
/// though the model had asked for exactly what it meant. Anything with a registry, a
/// slash, a tag or a digest is taken as it comes.
async fn resolve_image(engine: &Engine, chat: &str, image: &str) -> String {
    if image.contains(['/', ':', '@']) {
        return image.to_string();
    }
    let own = docker::image_tag(chat, image);
    if engine.has_image(&own).await {
        own
    } else {
        image.to_string()
    }
}

fn shown(err: String) -> String {
    if err.starts_with("no `") {
        format!("{err}; workspace_list shows what there is")
    } else {
        err
    }
}

async fn engine(ctx: &ToolCtx) -> Result<Arc<Engine>, String> {
    ctx.app.engine().await.map_err(|e| format!("Docker is not reachable from the service: {e}. Nothing can be built or run until the owner fixes that."))
}

/// The chat's workspace, with its starter files.
pub(crate) async fn workspace_of(ctx: &ToolCtx) -> Result<Workspace, String> {
    let ws = ctx.app.store.workspace(&ctx.chat_id);
    ws.ensure().await?;
    Ok(ws)
}

/// The agent's own container, built and started on first use.
async fn workspace_container(ctx: &ToolCtx, engine: &Engine) -> Result<Container, String> {
    let lock = ctx.app.hands_lock(&ctx.chat_id).await;
    let _guard = lock.lock().await;
    let ws = workspace_of(ctx).await?;
    let image = docker::image_tag(&ctx.chat_id, WORKSPACE_CONTAINER);
    let existing = engine.find(&ctx.chat_id, WORKSPACE_CONTAINER).await?;
    // The agent's hands, as they should be: nothing more to do.
    if let Some(container) = &existing
        && container.workspace
    {
        return Ok(container.clone());
    }
    if !engine.has_image(&image).await {
        ctx.out.push(format!(
            "# building {image} from workspace/Dockerfile — the first time takes a minute or two\n"
        ));
        engine
            .build(
                &ctx.chat_id,
                WORKSPACE_CONTAINER,
                ws.root(),
                "Dockerfile",
                &mut |line| ctx.out.push(line),
            )
            .await
            .map_err(|e| format!("the workspace image did not build:\n{e}"))?;
    }
    // A container of that name made without the folder is not the agent's hands; it is
    // remade with it.
    if existing.is_some() {
        ctx.out
            .push("# the `workspace` container has no /workspace; remaking it with the folder\n");
    }
    let secrets = all_secrets(ctx).await;
    engine
        .run(
            &ctx.chat_id,
            hands_spec(ctx, ws.root(), &image, secrets),
            existing.is_some(),
        )
        .await
}

/// Every secret the agent's container has, opened: the service's shared ones and the
/// chat's own, the chat's by name where both have one.
async fn all_secrets(ctx: &ToolCtx) -> Vec<(String, Vec<u8>)> {
    let mut by_name: Vec<(String, Vec<u8>)> = Vec::new();
    for store in [
        ctx.app.shared_secrets().await,
        ctx.app.secrets(&ctx.chat_id).await,
    ]
    .into_iter()
    .flatten()
    {
        for s in store.all().await.unwrap_or_default() {
            by_name.retain(|(n, _)| n != &s.meta.name);
            by_name.push((s.meta.name, s.value));
        }
    }
    by_name
}

/// The agent's container: the folder at `/workspace`, a way out to install from, the
/// chat's secrets at `/run/secrets`.
fn hands_spec(
    ctx: &ToolCtx,
    root: &std::path::Path,
    image: &str,
    secrets: Vec<(String, Vec<u8>)>,
) -> RunSpec {
    RunSpec {
        name: WORKSPACE_CONTAINER.to_string(),
        role: ROLE_WORKSPACE,
        image: image.to_string(),
        command: None,
        env: vec![],
        ports: vec![],
        workspace: Some(root.to_path_buf()),
        secrets,
        volumes: vec![],
        internet: true,
        // The agent's own container does not get to route the host: it asks for a
        // container with net_admin when it needs a tunnel.
        net_admin: false,
        devices: vec![],
        thread: Some(ctx.thread_id.clone()),
    }
}

/// One line per container, the way the engine puts it.
fn describe(containers: &[Container]) -> String {
    if containers.is_empty() {
        return "No containers in this chat yet.".to_string();
    }
    let mut out = String::new();
    for c in containers {
        let ports = if c.ports.is_empty() {
            String::new()
        } else {
            format!(
                "  ports → 127.0.0.1:{}",
                c.ports
                    .iter()
                    .map(u32::to_string)
                    .collect::<Vec<_>>()
                    .join(",")
            )
        };
        let secrets = if c.secrets.is_empty() {
            String::new()
        } else {
            format!("  secrets: {}", c.secrets.join(","))
        };
        let files = if c.workspace {
            "  /workspace mounted"
        } else {
            ""
        };
        out.push_str(&format!(
            "{}\t{}\t{}\t{}{}{}{}\n",
            c.name, c.state, c.image, c.status, ports, secrets, files
        ));
    }
    out
}

fn numbers(list: Option<&Value>) -> Result<Vec<u32>, String> {
    let Some(list) = list else { return Ok(vec![]) };
    let Value::Array(items) = list else {
        return Err("`ports` must be a list of numbers".into());
    };
    items
        .iter()
        .map(|v| {
            v.as_u64()
                .filter(|p| (1..=65_535).contains(p))
                .map(|p| p as u32)
                .ok_or_else(|| {
                    "`ports` must be a list of container ports, such as [5432]".to_string()
                })
        })
        .collect()
}

/// `["/dev/net/tun"]` as a list of strings; nothing given is an empty list.
fn strings(list: Option<&Value>) -> Result<Vec<String>, String> {
    let Some(list) = list else { return Ok(vec![]) };
    let Value::Array(items) = list else {
        return Err("expected a list of strings".into());
    };
    items
        .iter()
        .map(|v| {
            v.as_str()
                .map(str::to_string)
                .ok_or_else(|| "expected a list of strings, such as [\"/dev/net/tun\"]".to_string())
        })
        .collect()
}

/// `{"K": "V"}` as the engine wants it.
fn pairs(value: Option<&Value>) -> Result<Vec<(String, String)>, String> {
    let Some(value) = value else {
        return Ok(vec![]);
    };
    let Value::Object(map) = value else {
        return Err("expected an object of `{\"NAME\": \"value\"}`".into());
    };
    map.iter()
        .map(|(k, v)| {
            v.as_str()
                .map(|v| (k.clone(), v.to_string()))
                .ok_or_else(|| format!("`{k}` must be a string"))
        })
        .collect()
}

/// Where a build reads its Dockerfile. `content` with no `dockerfile` is a one-off:
/// a scratch path of its own, never the workspace's own Dockerfile — that file is
/// the definition of the agent's container.
fn build_dockerfile(dockerfile: Option<&str>, tag: &str, has_content: bool) -> String {
    match dockerfile {
        Some(d) => d.to_string(),
        None if has_content => format!("build/{tag}.Dockerfile"),
        None => "Dockerfile".to_string(),
    }
}

/// BuildKit's "no active sessions" on a foreign platform is not the registry being
/// moody: the builder lacks the emulation. Name the way out instead of a retry.
fn platform_hint(message: &str, content: Option<&str>) -> String {
    let platform = content
        .and_then(|c| c.split("--platform=").nth(1))
        .and_then(|rest| rest.split([' ', '\n', '"', '\t']).next())
        .filter(|p| p.starts_with("linux/"))
        .unwrap_or("");
    if !platform.is_empty()
        && (message.contains("no active sessions")
            || message.contains("failed to resolve source metadata"))
    {
        return format!(
            "{message}\n\nThis is the builder not emulating {platform}, not a registry problem. On the Docker host: docker run --privileged --rm tonistiigi/binfmt --install {}",
            platform.trim_start_matches("linux/")
        );
    }
    message.to_string()
}

async fn run_exec(
    ctx: &ToolCtx,
    engine: &Engine,
    container: &str,
    args: &Value,
    user: Option<String>,
) -> ToolResult {
    // One of three things to run; the first two need no quoting beyond JSON itself.
    let what = match (tools::arg(args, "script"), tools::arg(args, "path")) {
        (Some(script), None) => Exec::Script(script),
        (None, Some(path)) if path.starts_with('/') => Exec::File(path),
        (None, Some(path)) => {
            return Err(format!(
                "`path` must be absolute inside the container, such as /workspace/deploy.sh; got `{path}`"
            ));
        }
        (Some(_), Some(_)) => return Err("give one of `script` or `path`, not both".into()),
        (None, None) => Exec::Line(required(args, "command")?),
    };
    let seconds = match args.get("timeout_s") {
        Some(Value::Number(n)) => n.as_u64().unwrap_or(120).clamp(1, MAX_EXEC_SECONDS),
        _ => 120,
    };
    let env = pairs(args.get("env"))?;
    let workdir = tools::arg(args, "workdir");
    let grep = match tools::arg(args, "grep") {
        Some(pattern) => Some(regex::Regex::new(pattern).map_err(|e| format!("`grep`: {e}"))?),
        None => None,
    };
    let tail = args
        .get("tail")
        .and_then(Value::as_u64)
        .map(|n| n.clamp(1, 5000) as usize);
    let started = std::time::Instant::now();
    let out = engine
        .exec(
            container,
            what,
            ExecOptions {
                env: &env,
                workdir,
                limit: Duration::from_secs(seconds),
                cancel: &ctx.cancel,
                on_output: &mut |piece| ctx.out.push(piece),
                user,
                grep,
                tail,
            },
        )
        .await?;
    let took = started.elapsed().as_secs_f64();
    let mut text = String::new();
    if out.cut_short {
        text.push_str(&format!(
            "The command did not finish within {seconds}s and was killed. Output so far:\n"
        ));
    } else {
        text.push_str(&format!(
            "exit code {} · {took:.1} s\n",
            out.exit_code
                .map(|c| c.to_string())
                .unwrap_or_else(|| "?".into())
        ));
    }
    text.push_str(&out.output);
    if out.output.trim().is_empty() && !out.cut_short {
        text.push_str("(no output)");
    }
    Ok(text)
}

/// The tools of the hands: files of the workspace, containers of the chat.
pub fn register(r: &mut Registry) {
    let spec = ToolSpec::new;

    r.register(
        spec(
            "workspace_list",
            "workspace",
            true,
            "List the chat's workspace: the agent's own folder, the same one that is `/workspace` \
             inside its containers. Paths are relative to it. `memory/` holds the notes every \
             thread of this chat shares. Folders such as `.git` or `node_modules` are listed \
             but not opened.",
            obj(&[], &[]),
        ),
        |ctx: ToolCtx, _args: Value| async move {
            let listed = workspace_of(&ctx).await?.list().await.map_err(shown)?;
            if listed.is_empty() {
                return Ok("The workspace is empty.".to_string());
            }
            let mut out = String::new();
            for entry in &listed {
                if entry.link {
                    out.push_str(&format!("{} -> (link)\n", entry.path));
                } else if entry.dir {
                    out.push_str(&format!("{}/\n", entry.path));
                } else {
                    out.push_str(&format!(
                        "{}  ({})\n",
                        entry.path,
                        crate::engine::human_len(entry.size)
                    ));
                }
            }
            Ok(out)
        },
    );

    r.register(
        spec(
            "workspace_read",
            "workspace",
            true,
            "Read lines of a text file in the workspace. `offset` is the first line to show \
             (from 1), `limit` how many (up to 1000). A file over 4 MiB or a binary one is \
             named, not shown: look at those from inside a container.",
            obj(
                &[
                    (
                        "path",
                        "string",
                        "Relative to the workspace, e.g. \"memory/hosts.md\".",
                    ),
                    ("offset", "integer", "First line, from 1."),
                    ("limit", "integer", "How many lines."),
                ],
                &["path"],
            ),
        ),
        |ctx: ToolCtx, args: Value| async move {
            let path = required(&args, "path")?;
            let offset = args.get("offset").and_then(Value::as_u64).unwrap_or(1) as usize;
            let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(200) as usize;
            let view = workspace_of(&ctx)
                .await?
                .read(path, offset, limit)
                .await
                .map_err(shown)?;
            if view.binary {
                return Ok(format!("`{}` is a binary file.", view.path));
            }
            let mut out = format!(
                "`{}` · lines {}–{} of {}\n",
                view.path, view.from, view.to, view.total_lines
            );
            out.push_str(&view.text);
            if view.to < view.total_lines {
                out.push_str(&format!("(more lines follow: offset={})\n", view.to + 1));
            }
            Ok(out)
        },
    );

    r.register(
        spec(
            "workspace_write",
            "workspace",
            false,
            "Create a file in the workspace (up to 256 KiB), replacing it only with \
             `overwrite: true`. Folders on the way are made. This is how a Dockerfile, a \
             script or a memory note gets written; `memory_write` is the same thing with \
             the notes' conventions.",
            obj(
                &[
                    ("path", "string", "Relative to the workspace."),
                    ("content", "string", "The whole file."),
                    (
                        "overwrite",
                        "boolean",
                        "Replace an existing file, keeping its mode.",
                    ),
                    (
                        "executable",
                        "boolean",
                        "Give the file its x bits (a script to run).",
                    ),
                ],
                &["path", "content"],
            ),
        ),
        |ctx: ToolCtx, args: Value| async move {
            let path = required(&args, "path")?;
            let content = required(&args, "content")?;
            let overwrite = args
                .get("overwrite")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let executable = args
                .get("executable")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let written = workspace_of(&ctx)
                .await?
                .write_bytes(path, content.as_bytes(), overwrite, executable)
                .await
                .map_err(shown)?;
            // What is on disk, not what was asked: a silent non-write cannot read as success.
            Ok(format!(
                "Wrote `{}` ({} bytes, md5 {}){}.",
                written.path,
                written.size,
                written.md5,
                if executable { ", executable" } else { "" }
            ))
        },
    );

    r.register(
        ToolSpec {
            timeout: Some(Duration::from_secs(20 * 60)),
            ..ToolSpec::new(
                "container_build",
                "docker",
                false,
                "Build an image of this chat from a Dockerfile in the workspace; the image is \
                 `chat-…:<tag>` and you refer to it by the bare tag. `content`, when given, is \
                 written to `dockerfile` first. BuildKit features work (cache mounts, secret \
                 mounts); `memory/` is never part of the build. With `dockerfile` set, a \
                 chat image can be built from any file in the workspace. Returns the end of \
                 the build log and, on failure, what went wrong.",
                obj(&[
                    ("tag", "string", "Name of the image within this chat, e.g. \"workspace\" or \"tools\"."),
                    ("dockerfile", "string", "Path of the Dockerfile in the workspace. Default \"Dockerfile\"."),
                    ("content", "string", "The Dockerfile to write to `dockerfile` first; with no `dockerfile`, a one-off goes to build/<tag>.Dockerfile — the workspace's own Dockerfile is never replaced."),
                ], &["tag"]),
            )
        },
        |ctx: ToolCtx, args: Value| async move {
            let tag = required(&args, "tag")?;
            if !docker::valid_tag(tag) {
                return Err("`tag` must be 1–64 characters of a-z A-Z 0-9 . _ -, starting with a letter or digit".into());
            }
            let ws = workspace_of(&ctx).await?;
            let content = tools::arg(&args, "content");
            // `content` with no `dockerfile` is a one-off probe or a scratch image: it goes
            // to a scratch file of its own, never over the workspace's own Dockerfile —
            // that file defines the agent's container and losing it costs the image.
            let dockerfile = build_dockerfile(tools::arg(&args, "dockerfile"), tag, content.is_some());
            if let Some(content) = content {
                ws.write(&dockerfile, content, true).await.map_err(shown)?;
            }
            let engine = engine(&ctx).await?;
            let full = docker::image_tag(&ctx.chat_id, tag);
            let log = engine
                .build(&ctx.chat_id, tag, ws.root(), &dockerfile, &mut |line| ctx.out.push(line))
                .await
                .map_err(|e| platform_hint(&e, content))?;
            let end: String = log.chars().rev().take(2_000).collect::<Vec<_>>().into_iter().rev().collect();
            Ok(format!("Built `{full}`. Run it with container_run(name=…, image=\"{tag}\").\n\nEnd of the build log:\n{end}"))
        },
    );

    r.register(
        spec(
            "container_run",
            "docker",
            false,
            "Start a container of this chat in the background and return at once. `image` is \
             a public reference (`postgres:17`) or one of this chat's tags (`workspace`, \
             `tools`). It joins the chat's own network, where the others reach it by `name`. \
             Data that must outlive the container goes on a volume. `workspace: true` mounts \
             the chat's folder at `/workspace`. The container reaches the internet — the \
             host's services included — unless `internet: false`. `net_admin: true` adds \
             `NET_ADMIN` and `devices` hands in an allowed node such as `/dev/net/tun`: a \
             WireGuard interface needs both. `replace: true` recreates a container of that \
             name. Ports are published on the host's 127.0.0.1 on a free port each.",
            obj(&[
                ("name", "string", "1–40 characters of a-z, 0-9, '-'. Also its name on the chat's network."),
                ("image", "string", "A public image — `alpine`, `postgres:16` — or a tag built with container_build."),
                ("command", "string", "A shell line to run instead of the image's own command."),
                ("ports", "array", "Container ports to publish, e.g. [5432]."),
                ("env", "object", "Environment variables, {\"NAME\": \"value\"}."),
                ("volumes", "object", "{\"volume\": \"/path/in/container\"} — named volumes that keep the container's data."),
                ("workspace", "boolean", "Mount the chat's folder at /workspace."),
                ("internet", "boolean", "Reach the internet, the host's own services included. On unless said otherwise."),
                ("net_admin", "boolean", "NET_ADMIN: create and address network interfaces, set routes. For a VPN in the container."),
                ("devices", "array", "Host device nodes to hand in, from the allowed list: [\"/dev/net/tun\"] — the one a WireGuard interface needs."),
                ("secrets", "array", "Names of the chat's secrets to put at /run/secrets/<name>; [\"*\"] for all of them."),
                ("replace", "boolean", "Recreate the container if the name is taken."),
            ], &["name", "image"]),
        ),
        |ctx: ToolCtx, args: Value| async move {
            let name = required(&args, "name")?;
            let engine = engine(&ctx).await?;
            let image = resolve_image(&engine, &ctx.chat_id, required(&args, "image")?).await;
            let ws = workspace_of(&ctx).await?;
            let mount_workspace = args.get("workspace").and_then(Value::as_bool).unwrap_or(false);
            let mut volumes = vec![];
            if let Some(Value::Object(map)) = args.get("volumes") {
                for (volume, target) in map {
                    let target = target.as_str().filter(|t| t.starts_with('/')).ok_or("`volumes` maps a name to an absolute path in the container")?;
                    volumes.push((engine.ensure_volume(&ctx.chat_id, volume).await?, target.to_string()));
                }
            }
            // Which secrets go in: all of them for the agent's own container or when
            // asked with ["*"]; the names given otherwise; none when none are given.
            let everything = name == WORKSPACE_CONTAINER
                || args.get("secrets").and_then(Value::as_array).is_some_and(|names| names.iter().any(|n| n.as_str() == Some("*")));
            let names: Option<Vec<String>> = if everything {
                None
            } else {
                match args.get("secrets") {
                    None | Some(Value::Null) => Some(vec![]),
                    Some(Value::Array(names)) => {
                        let names: Result<Vec<&str>, String> = names.iter().map(|n| n.as_str().ok_or("`secrets` must be a list of names, or [\"*\"]".to_string())).collect();
                        Some(names?.into_iter().map(str::to_string).collect())
                    }
                    Some(_) => return Err("`secrets` must be a list of names, or [\"*\"]".into()),
                }
            };
            let secrets = match ctx.app.secrets(&ctx.chat_id).await {
                Ok(store) => {
                    let all = store.all().await?;
                    if let Some(names) = &names {
                        for n in names {
                            if !all.iter().any(|s| &s.meta.name == n) {
                                return Err(format!("no secret `{n}`; secret_list shows what there is"));
                            }
                        }
                    }
                    all.into_iter()
                        .filter(|s| names.as_ref().is_none_or(|ns| ns.contains(&s.meta.name)))
                        .map(|s| (s.meta.name, s.value))
                        .collect()
                }
                // Secrets are off in this service: a problem only when some were asked for.
                Err(error) if names.as_ref().is_some_and(|ns| !ns.is_empty()) => {
                    return Err(format!("Secrets are off in this service: {error}"))
                }
                Err(_) => vec![],
            };
            let c = engine
                .run(
                    &ctx.chat_id,
                    RunSpec {
                        name: name.to_string(),
                        role: if name == WORKSPACE_CONTAINER { ROLE_WORKSPACE } else { ROLE_SERVICE },
                        image: image.clone(),
                        command: tools::arg(&args, "command").map(str::to_string),
                        env: pairs(args.get("env"))?,
                        ports: numbers(args.get("ports"))?,
                        workspace: mount_workspace.then(|| ws.root().to_path_buf()),
                        secrets,
                        volumes,
                        internet: args.get("internet").and_then(Value::as_bool).unwrap_or(true),
                        net_admin: args.get("net_admin").and_then(Value::as_bool).unwrap_or(false),
                        devices: strings(args.get("devices"))?,
                        thread: Some(ctx.thread_id.clone()),
                    },
                    args.get("replace").and_then(Value::as_bool).unwrap_or(false),
                )
                .await?;
            let mut out = format!("`{}` is {} — {}.\n", c.name, c.state, c.image);
            if !c.ports.is_empty() {
                out.push_str(&format!(
                    "ports: {} — on this machine at 127.0.0.1:{}\n",
                    c.ports.iter().map(u32::to_string).collect::<Vec<_>>().join(", "),
                    c.ports[0]
                ));
            }
            out.push_str(&format!("On the chat's network the others reach it as `{}`.\n", c.name));
            if !c.secrets.is_empty() {
                out.push_str(&format!("Secrets inside at /run/secrets/: {}.\n", c.secrets.join(", ")));
            }
            Ok(out)
        },
    );

    r.register(
        ToolSpec {
            timeout: Some(Duration::from_secs(MAX_EXEC_SECONDS + 60)),
            ..ToolSpec::new(
                "container_exec",
                "docker",
                false,
                "Run something inside a running container of this chat and wait for it. Give \
                 exactly one of: `script` — a whole shell script, any number of lines, run as \
                 written with no quoting to fight your way through (prefer this for anything \
                 beyond one simple line); `path` — a script file already in the container, such \
                 as `/workspace/deploy.sh`; `command` — one shell line. `workspace` is your own \
                 container with the chat's folder at `/workspace`, built and started on first \
                 use. Output streams to the page as it comes; you get the first and last part. \
                 A run that outlives `timeout_s` is killed. For something long, start it in the \
                 background (`nohup … > /workspace/x.log 2>&1 &`) and read the log later.",
                obj(&[
                    ("name", "string", "The container. \"workspace\" — your own — when left out."),
                    ("script", "string", "A whole shell script to run as written. No escaping needed beyond JSON."),
                    ("path", "string", "A script file inside the container to run, absolute."),
                    ("command", "string", "One shell line."),
                    ("timeout_s", "integer", "Seconds to wait before killing it, 1–600. Default 120."),
                    ("workdir", "string", "Directory to run in. The image's own by default."),
                    ("env", "object", "Environment variables for this command only."),
                    ("root", "boolean", "Only for your own container: run as root instead of the workspace's owner. sudo works too."),
                    ("grep", "string", "A regex; only the matching lines reach you (the page sees everything)."),
                    ("tail", "integer", "Only this many last lines reach you, 1–5000. Counted before any cut."),
                ], &[]),
            )
        },
        |ctx: ToolCtx, args: Value| async move {
            let engine = engine(&ctx).await?;
            let name = tools::arg(&args, "name").unwrap_or(WORKSPACE_CONTAINER);
            if name == WORKSPACE_CONTAINER {
                workspace_container(&ctx, &engine).await?;
            }
            let full = engine.resolve(&ctx.chat_id, name).await?;
            // Your own container works as the owner of the workspace files: what it writes
            // and what the service writes share one uid, on any host. root: true opts out.
            let root = args.get("root").and_then(Value::as_bool).unwrap_or(false);
            // Only the agent's own container: a service keeps its image's user — its
            // volumes are its own. The workspace's owner rules the workspace alone.
            let is_workspace = engine
                .find(&ctx.chat_id, name)
                .await?
                .map(|c| c.role == docker::ROLE_WORKSPACE)
                .unwrap_or(name == WORKSPACE_CONTAINER);
            let user = if is_workspace && !root {
                docker::file_owner(&ctx.app.store.workspace_dir(&ctx.chat_id))
                    .map(|(uid, gid)| format!("{uid}:{gid}"))
            } else {
                None
            };
            run_exec(&ctx, &engine, &full, &args, user).await
        },
    );

    r.register(
        spec(
            "container_logs",
            "docker",
            true,
            "The last lines a container wrote to its output. Works in plan mode too.",
            obj(
                &[
                    ("name", "string", "The container."),
                    (
                        "tail",
                        "integer",
                        "How many lines at most, up to 2000. Default 200.",
                    ),
                ],
                &["name"],
            ),
        ),
        |ctx: ToolCtx, args: Value| async move {
            let name = required(&args, "name")?;
            let tail = args
                .get("tail")
                .and_then(Value::as_u64)
                .unwrap_or(200)
                .clamp(1, 2000) as u32;
            let engine = engine(&ctx).await?;
            let logs = engine.logs(&ctx.chat_id, name, tail).await?;
            Ok(if logs.trim().is_empty() {
                "(no output yet)".to_string()
            } else {
                logs
            })
        },
    );

    r.register(
        spec(
            "container_list",
            "docker",
            true,
            "Every container of this chat with its state, image, ports and volumes — \
             running or not. Works in plan mode too.",
            obj(&[], &[]),
        ),
        |ctx: ToolCtx, _args: Value| async move {
            let engine = engine(&ctx).await?;
            Ok(describe(&engine.list(&ctx.chat_id).await?))
        },
    );

    r.register(
        spec(
            "container_write",
            "docker",
            false,
            "Put a file inside a container at an absolute path — `/etc/app/config.yaml`, a \
             script in the home folder — without a shell and without quoting. Folders on the \
             way are made. Unlike a shell redirect it works where the container's user could \
             not write, so a root-owned place is no obstacle. `executable: true` makes the \
             file runnable (mode 755).",
            obj(&[
                ("name", "string", "The container."),
                ("path", "string", "Absolute path inside the container, such as /workspace/deploy.sh or /etc/cron.d/check."),
                ("content", "string", "The whole file, up to 256 KiB."),
                ("executable", "boolean", "Make it runnable."),
            ], &["name", "path", "content"]),
        ),
        |ctx: ToolCtx, args: Value| async move {
            let name = required(&args, "name")?;
            let path = required(&args, "path")?;
            let content = required(&args, "content")?;
            if content.len() > crate::workspace::MAX_WRITE {
                return Err(format!("the file is over {} KiB", crate::workspace::MAX_WRITE >> 10));
            }
            let executable = args.get("executable").and_then(Value::as_bool).unwrap_or(false);
            let engine = engine(&ctx).await?;
            let full = engine.resolve(&ctx.chat_id, name).await?;
            // Files for the agent's own container belong to the same user as its folder.
            let owner = if name == WORKSPACE_CONTAINER { docker::file_owner(&ctx.app.store.workspace_dir(&ctx.chat_id)) } else { None };
            engine.put_file(&full, path, content.as_bytes(), if executable { 0o755 } else { 0o644 }, owner).await?;
            Ok(format!("Wrote `{path}` into `{name}` ({} bytes){}.", content.len(), if executable { ", executable" } else { "" }))
        },
    );

    r.register(
        spec(
            "container_read",
            "docker",
            true,
            "Read a file out of a container by its absolute path — a config file, a log the \
             service wrote, whatever is not under `/workspace`. Lines are counted from 1; a \
             file that is not text is named, not shown. Works in plan mode too.",
            obj(
                &[
                    ("name", "string", "The container."),
                    ("path", "string", "Absolute path inside the container."),
                    ("offset", "integer", "First line to show, from 1."),
                    ("limit", "integer", "How many lines, up to 1000."),
                ],
                &["name", "path"],
            ),
        ),
        |ctx: ToolCtx, args: Value| async move {
            let name = required(&args, "name")?;
            let path = required(&args, "path")?;
            let offset = args.get("offset").and_then(Value::as_u64).unwrap_or(1) as usize;
            let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(200) as usize;
            let engine = engine(&ctx).await?;
            let full = engine.resolve(&ctx.chat_id, name).await?;
            let Some(bytes) = engine.get_file(&full, path).await? else {
                return Err(format!("no `{path}` in `{name}`"));
            };
            let view = crate::workspace::page(&bytes, path.trim(), offset, limit)?;
            if view.binary {
                return Ok(format!(
                    "`{path}` is a binary file ({} bytes).",
                    bytes.len()
                ));
            }
            let mut out = format!(
                "`{path}` · lines {}–{} of {}\n",
                view.from, view.to, view.total_lines
            );
            out.push_str(&view.text);
            if view.to < view.total_lines {
                out.push_str(&format!("(more lines follow: offset={})\n", view.to + 1));
            }
            Ok(out)
        },
    );

    // ---- secrets: names to the agent, values only when it asks for one

    r.register(
        spec(
            "secret_list",
            "secrets",
            true,
            "The chat's secrets by name and description — never their values. They belong to \
             this chat and every thread of it. Inside your own container they are plain files \
             at `/run/secrets/<name>`; a service gets the ones you name in container_run. The \
             service's shared secrets are listed too, marked `(shared)`: read and use them \
             freely, but they are the operator's — never replace one.",
            obj(&[], &[]),
        ),
        |ctx: ToolCtx, _args: Value| async move {
            let store = ctx.app.secrets(&ctx.chat_id).await?;
            let mut listed: Vec<(crate::secrets::Meta, bool)> = store
                .list()
                .await?
                .into_iter()
                .map(|m| (m, false))
                .collect();
            let shared = ctx.app.shared_secrets().await?;
            let own: Vec<String> = listed.iter().map(|(m, _)| m.name.clone()).collect();
            listed.extend(
                shared
                    .list()
                    .await?
                    .into_iter()
                    .filter(|m| !own.contains(&m.name))
                    .map(|m| (m, true)),
            );
            if listed.is_empty() {
                return Ok("No secrets in this chat yet.".to_string());
            }
            Ok(listed
                .iter()
                .map(|(m, shared)| {
                    format!(
                        "{}\t{}{}\n",
                        m.name,
                        m.description,
                        if *shared { "  (shared)" } else { "" }
                    )
                })
                .collect())
        },
    );

    r.register(
        spec(
            "secret_read",
            "secrets",
            false,
            "One secret's value, as text. Act mode only. The value reaches you once, here: \
             what is kept of this call is `‹secret:name›`, so read it again if a later step \
             needs it. Prefer using the file at `/run/secrets/<name>` over copying the value \
             around.",
            obj(&[("name", "string", "The secret's name.")], &["name"]),
        ),
        |ctx: ToolCtx, args: Value| async move {
            let name = required(&args, "name")?;
            let secret = ctx.app.secret_anywhere(&ctx.chat_id, name).await?;
            match String::from_utf8(secret.value.clone()) {
                Ok(text) => Ok(text),
                Err(_) => Err(format!(
                    "`{name}` is not text ({} bytes); use the file /run/secrets/{name}",
                    secret.value.len()
                )),
            }
        },
    );

    r.register(
        spec(
            "secret_put",
            "secrets",
            false,
            "Create or replace a secret of this chat. Give the value itself, or a `path` in \
             the workspace holding it — a key a command just generated: the file is taken \
             into the store and removed from the workspace, so the value never passes through \
             you. Your container gets the new file at `/run/secrets/<name>` at once.",
            obj(
                &[
                    (
                        "name",
                        "string",
                        "1–64 characters of a-z A-Z 0-9 . _ -, starting with a letter or digit.",
                    ),
                    ("value", "string", "The secret."),
                    (
                        "path",
                        "string",
                        "A workspace file to take the value from, instead of `value`.",
                    ),
                    ("description", "string", "What it is for."),
                ],
                &["name"],
            ),
        ),
        |ctx: ToolCtx, args: Value| async move {
            let name = required(&args, "name")?;
            // A shared name is the operator's, unless the chat already has one by it.
            let shared = ctx.app.shared_secrets().await?;
            let taken = shared.list().await?.iter().any(|m| m.name == name);
            let own = ctx.app.secrets(&ctx.chat_id).await?.list().await?.iter().any(|m| m.name == name);
            if taken && !own {
                return Err(format!(
                    "`{name}` is a shared secret of the service: the operator keeps it. Use it by name, or put yours under another name."
                ));
            }
            let description = tools::arg(&args, "description");
            let store = ctx.app.secrets(&ctx.chat_id).await?;
            let (value, taken) = match (tools::arg(&args, "value"), tools::arg(&args, "path")) {
                (Some(value), None) => (value.as_bytes().to_vec(), None),
                (None, Some(path)) => {
                    let ws = workspace_of(&ctx).await?;
                    let (full, clean) = ws.resolve(path, false).await.map_err(shown)?;
                    let bytes = tokio::fs::read(&full)
                        .await
                        .map_err(|e| ws.explain(format!("`{clean}`: {e}")))?;
                    tokio::fs::remove_file(&full)
                        .await
                        .map_err(|e| ws.explain(format!("`{clean}`: {e}")))?;
                    (bytes, Some(clean))
                }
                (Some(_), Some(_)) => return Err("give one of `value` or `path`".into()),
                (None, None) => return Err("give `value`, or `path` to a workspace file".into()),
            };
            let meta = store.write(name.trim(), &value, description, true).await?;
            ctx.app.secrets_changed(&ctx.chat_id).await;
            Ok(format!(
                "Saved secret `{}` ({} bytes){}. It is at /run/secrets/{} in your container.",
                meta.name,
                value.len(),
                taken
                    .map(|t| format!(", taken from `{t}` which is gone from the workspace"))
                    .unwrap_or_default(),
                meta.name
            ))
        },
    );

    r.register(
        spec(
            "secret_generate",
            "secrets",
            false,
            "A secret made by the service — never seen by anyone until used — and stored under \
             `name`. `kind`: `password` (24 readable characters), `token` (base64url), `hex`, or \
             `ssh-ed25519` (a key pair: the private key is the secret, the public key comes \
             back here).",
            obj(&[
                ("name", "string", "The name to store it under."),
                ("kind", "string", "password | token | hex | ssh-ed25519"),
                ("description", "string", "What it is for."),
            ], &["name", "kind"]),
        ),
        |ctx: ToolCtx, args: Value| async move {
            let name = required(&args, "name")?;
            let kind = secrets::Kind::parse(required(&args, "kind")?)?;
            let (value, public) = kind.generate()?;
            let store = ctx.app.secrets(&ctx.chat_id).await?;
            let meta = store.write(name.trim(), &value, tools::arg(&args, "description"), false).await?;
            ctx.app.secrets_changed(&ctx.chat_id).await;
            let mut out = format!("Made a {} named `{}` ({} bytes); the value itself went straight into the store. It is at /run/secrets/{} in your container.", kind.name(), meta.name, value.len(), meta.name);
            if let Some(public) = public {
                out.push_str(&format!("\nPublic key: {public}"));
            }
            Ok(out)
        },
    );

    r.register(
        spec(
            "container_stop",
            "docker",
            false,
            "Stop a container of this chat. It can be started again with container_start.",
            obj(&[("name", "string", "The container.")], &["name"]),
        ),
        |ctx: ToolCtx, args: Value| async move {
            let name = required(&args, "name")?;
            engine(&ctx).await?.stop(&ctx.chat_id, name).await?;
            Ok(format!("`{name}` stopped."))
        },
    );

    r.register(
        spec(
            "container_start",
            "docker",
            false,
            "Start a container of this chat that is stopped.",
            obj(&[("name", "string", "The container.")], &["name"]),
        ),
        |ctx: ToolCtx, args: Value| async move {
            let name = required(&args, "name")?;
            engine(&ctx).await?.start(&ctx.chat_id, name).await?;
            Ok(format!("`{name}` started."))
        },
    );

    r.register(
        spec(
            "container_remove",
            "docker",
            false,
            "Remove a container of this chat for good, with whatever it wrote inside itself. \
             Volumes stay. The chat's own `workspace` container comes back on the next \
             container_exec that names it.",
            obj(&[("name", "string", "The container.")], &["name"]),
        ),
        |ctx: ToolCtx, args: Value| async move {
            let name = required(&args, "name")?;
            engine(&ctx).await?.remove(&ctx.chat_id, name).await?;
            Ok(format!("`{name}` removed."))
        },
    );
}

/// What the system prompt says about the hands, when the chat has them.
pub fn prompt_section(policy: &crate::store::ToolPolicy) -> Option<&'static str> {
    let has = |category: &str| {
        policy.categories.is_empty() || policy.categories.iter().any(|c| c == category)
    };
    (has("workspace") || has("docker") || has("secrets")).then_some(
        "## Workspace and containers\n\n\
         Your files live in this chat's **workspace**; the same folder is `/workspace` inside every \
         container that gets it. `memory/` in it is the chat's long-term memory — the notes above, \
         shared by every thread.\n\n\
         Containers of this chat meet on their own network and reach each other by name (`pg:5432`). \
         They see nothing else unless started with `internet: true`; ports are published on the \
         host's `127.0.0.1`.\n\n\
         - `workspace` is your own container: `container_exec(\"workspace\", \"<shell line>\")` runs a \
         command there, as `agent`, the owner of the workspace files — `sudo -n …` when root \
         is needed (a package on the spot). The container is built from `workspace/Dockerfile` the first time. A tool it lacks: add \
         it to the Dockerfile, `container_build(tag=\"workspace\")`, then `container_run(name=\"workspace\", \
         image=\"workspace\", replace=true)`.\n\
         - Something long-running: start it in the background inside the container and read its log \
         later (`nohup … > /workspace/x.log 2>&1 &`).\n\
         - To find something in the workspace, search rather than list: `workspace_search` ranks every text \
         file by meaning (several formulations, any language, come back fused with a passage and the \
         lines to read on from); `workspace_grep` is for exact strings.\n\
         - A service such as a database: `container_run` with a public image, a volume for its data, \
         and the ports you need.\n\
         - Secrets of this chat are plain files at `/run/secrets/<name>` in your container; `secret_list` \
         names them, `secret_put` and `secret_generate` add one, `container_run(secrets=[…])` hands them \
         to a service. `secret_read` shows a value once — what is kept of it afterwards is a mask.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::App;

    #[test]
    fn a_one_off_build_never_touches_the_workspaces_own_dockerfile() {
        assert_eq!(
            build_dockerfile(None, "tools", true),
            "build/tools.Dockerfile"
        );
        assert_eq!(build_dockerfile(None, "workspace", false), "Dockerfile");
        assert_eq!(
            build_dockerfile(Some("build/x.Dockerfile"), "tools", true),
            "build/x.Dockerfile"
        );
    }

    #[test]
    fn a_foreign_platform_build_failure_names_the_emulation_not_the_registry() {
        let hinted = platform_hint(
            "failed to resolve source metadata for docker.io/library/debian:bookworm-slim: no active sessions",
            Some("FROM --platform=linux/arm64 debian:bookworm-slim\n"),
        );
        assert!(
            hinted.contains("tonistiigi/binfmt --install arm64"),
            "{hinted}"
        );
        assert!(hinted.contains("not a registry problem"));
        assert_eq!(
            platform_hint("no active sessions", None),
            "no active sessions"
        );
    }

    use crate::{ids, store, tools::ToolCtx};
    use serde_json::json;
    use tokio_util::sync::CancellationToken;

    /// The service's shared secrets: the agent meets them in every chat as its own, the
    /// operator's word on them stands, and their values are masked like any other.
    #[tokio::test]
    async fn shared_secrets_are_everywhere_and_the_operators() {
        let dir = tempfile::tempdir().unwrap();
        let app = App::for_tests_with_key(dir.path(), Some(dir.path().join("secrets.key"))).await;
        app.shared_secrets()
            .await
            .unwrap()
            .write(
                "DEEPSEEK_API_KEY",
                b"sk-shared-value-42",
                Some("the search provider"),
                false,
            )
            .await
            .unwrap();
        let chat = app
            .store
            .create_chat_with("one", "default", store::MODE_ACT, vec!["secrets".into()])
            .await
            .unwrap();
        let other = app
            .store
            .create_chat_with("two", "default", store::MODE_ACT, vec!["secrets".into()])
            .await
            .unwrap();
        let policy = store::ToolPolicy::of(&chat);
        let ctx = ToolCtx {
            app: app.clone(),
            chat_id: chat.id.clone(),
            thread_id: ids::ulid(),
            cancel: CancellationToken::new(),
            out: Default::default(),
        };
        let call = |name: &'static str, args: Value| {
            let app = app.clone();
            let ctx = ctx.clone();
            let policy = policy.clone();
            async move { app.tools.call(ctx, &policy, name, args).await }
        };

        // Listed in a chat that has none of its own, as shared.
        let listed = call("secret_list", json!({})).await.unwrap();
        assert!(
            listed.contains("DEEPSEEK_API_KEY\tthe search provider  (shared)"),
            "{listed}"
        );
        assert!(!listed.contains("sk-shared"), "never a value: {listed}");
        // Read like the chat's own.
        let value = call("secret_read", json!({ "name": "DEEPSEEK_API_KEY" }))
            .await
            .unwrap();
        assert_eq!(value, "sk-shared-value-42");
        // The operator's: not replaced from a chat.
        let err = call(
            "secret_put",
            json!({ "name": "DEEPSEEK_API_KEY", "value": "mine" }),
        )
        .await
        .unwrap_err();
        assert!(err.contains("shared secret"), "{err}");
        assert_eq!(
            app.shared_secret("DEEPSEEK_API_KEY").await.unwrap(),
            b"sk-shared-value-42"
        );

        // A chat's own secret by the same name wins in that chat, and nowhere else.
        app.secrets(&chat.id)
            .await
            .unwrap()
            .write("DEEPSEEK_API_KEY", b"chat-own", Some("chat"), false)
            .await
            .unwrap();
        let value = call("secret_read", json!({ "name": "DEEPSEEK_API_KEY" }))
            .await
            .unwrap();
        assert_eq!(value, "chat-own");
        assert_eq!(
            app.secret_anywhere(&other.id, "DEEPSEEK_API_KEY")
                .await
                .unwrap()
                .value,
            b"sk-shared-value-42"
        );

        // Masked on the way out of every chat, the chat's own value too.
        let masked = app
            .masker(&other.id)
            .await
            .text("key sk-shared-value-42 here");
        assert!(
            masked.contains("‹secret:DEEPSEEK_API_KEY›") && !masked.contains("sk-shared"),
            "{masked}"
        );
        let both = app
            .masker(&chat.id)
            .await
            .text("one sk-shared-value-42 two chat-own");
        assert!(
            !both.contains("sk-shared") && !both.contains("chat-own"),
            "{both}"
        );
    }

    /// The hands as the model uses them, against a real engine. Off unless
    /// `CHAT_DOCKER_TEST=1`: the first command builds the workspace image, which takes
    /// a couple of minutes and the internet.
    #[tokio::test]
    async fn the_hands_work_against_a_real_engine() {
        if std::env::var("CHAT_DOCKER_TEST").is_err() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let app = App::for_tests_with_key(dir.path(), Some(dir.path().join("secrets.key"))).await;
        assert!(
            app.secrets_status()["ok"] == true,
            "{:?}",
            app.secrets_status()
        );
        let chat = app
            .store
            .create_chat_with(
                "hands",
                "default",
                store::MODE_ACT,
                vec!["workspace".into(), "docker".into(), "secrets".into()],
            )
            .await
            .unwrap();
        let policy = store::ToolPolicy::of(&chat);
        let ctx = ToolCtx {
            app: app.clone(),
            chat_id: chat.id.clone(),
            thread_id: ids::ulid(),
            cancel: CancellationToken::new(),
            out: Default::default(),
        };
        let call = |name: &'static str, args: Value| {
            let app = app.clone();
            let ctx = ctx.clone();
            let policy = policy.clone();
            async move { app.tools.call(ctx, &policy, name, args).await }
        };

        // ---- files: a note written through the workspace is memory
        assert!(
            call(
                "workspace_write",
                json!({ "path": "memory/plan.md", "content": "# Plan\n" })
            )
            .await
            .unwrap()
            .contains("Wrote")
        );
        assert!(
            call("workspace_read", json!({ "path": "memory/plan.md" }))
                .await
                .unwrap()
                .contains("# Plan")
        );
        assert_eq!(app.store.list_memory(&chat.id).await.unwrap().len(), 1);
        let listed = call("workspace_list", json!({})).await.unwrap();
        assert!(
            listed.contains("memory/plan.md")
                && listed.contains("Dockerfile")
                && listed.contains("memory/"),
            "{listed}"
        );
        let err = call("workspace_write", json!({ "path": "../x", "content": "x" }))
            .await
            .unwrap_err();
        assert!(!err.is_empty());
        let err = call(
            "workspace_write",
            json!({ "path": "memory/plan.md", "content": "x" }),
        )
        .await
        .unwrap_err();
        assert!(err.contains("overwrite=true"), "{err}");

        // ---- the agent's own container, built and started by the first command
        let out = call("container_exec", json!({ "name": "workspace", "command": "cat /workspace/memory/plan.md; whoami; test -w /workspace && echo writable" })).await.unwrap();
        assert!(
            out.contains("exit code 0") && out.contains("# Plan") && out.contains("writable"),
            "{out}"
        );
        // Not root: the workspace's owner, so writes from inside and outside agree.
        let (uid, gid) = docker::file_owner(&app.store.workspace_dir(&chat.id)).unwrap();
        let ids = call(
            "container_exec",
            json!({ "name": "workspace", "command": "id -u; id -g" }),
        )
        .await
        .unwrap();
        assert!(ids.contains(&format!("{uid}")), "uid {uid} in {ids}");
        assert!(ids.contains(&format!("{gid}")), "gid {gid} in {ids}");
        let written = call(
            "container_exec",
            json!({ "name": "workspace", "command": "echo from-inside > /workspace/inside.txt" }),
        )
        .await
        .unwrap();
        assert!(written.contains("exit code 0"), "{written}");
        assert!(
            call("workspace_read", json!({ "path": "inside.txt" }))
                .await
                .unwrap()
                .contains("from-inside")
        );
        // The agent's own container may reach out: installing is its whole point.
        let out = call("container_exec", json!({ "name": "workspace", "command": "curl -fsS -m 8 -o /dev/null http://1.1.1.1/ && echo online || echo offline" })).await.unwrap();
        assert!(out.contains("online"), "{out}");

        // ---- a script with quotes and dollars: nothing to escape
        let out = call("container_exec", json!({ "name": "workspace", "script": "set -e\nwho=\"world 'x'\"\necho \"hi $who\"\necho $((6*7))" })).await.unwrap();
        assert!(
            out.contains("exit code 0") && out.contains("hi world 'x'\n42"),
            "{out}"
        );
        let err = call(
            "container_exec",
            json!({ "name": "workspace", "path": "relative.sh" }),
        )
        .await
        .unwrap_err();
        assert!(err.contains("absolute"), "{err}");

        // ---- files in and out of the container without a shell
        call("container_write", json!({ "name": "workspace", "path": "/opt/chat/hello.sh", "content": "#!/bin/sh\necho hello-from-file\n", "executable": true })).await.unwrap();
        let read = call(
            "container_read",
            json!({ "name": "workspace", "path": "/opt/chat/hello.sh" }),
        )
        .await
        .unwrap();
        assert!(read.contains("hello-from-file"), "{read}");
        let out = call(
            "container_exec",
            json!({ "name": "workspace", "path": "/opt/chat/hello.sh" }),
        )
        .await
        .unwrap();
        assert!(
            out.contains("exit code 0") && out.contains("hello-from-file"),
            "{out}"
        );
        let err = call(
            "container_read",
            json!({ "name": "workspace", "path": "/opt/chat/nope" }),
        )
        .await
        .unwrap_err();
        assert!(err.contains("no `/opt/chat/nope`"), "{err}");

        // ---- root with the engine's capabilities: a package goes in on the spot
        let out = call("container_exec", json!({ "name": "workspace", "script": "sudo -n apt-get update -qq && sudo -n apt-get install -y -qq tree >/dev/null && tree -L 1 /workspace | head -3", "timeout_s": 300 })).await.unwrap();
        assert!(
            out.contains("exit code 0") && out.contains("/workspace"),
            "{out}"
        );

        // ---- a service with a volume, a port and the folder, reached by name
        let out = call(
            "container_run",
            json!({
                "name": "srv", "image": "alpine:3",
                "command": "while true; do echo tick; sleep 1; done",
                "volumes": { "data": "/data" }, "ports": [80], "workspace": true,
            }),
        )
        .await
        .unwrap();
        assert!(
            out.contains("running") && out.contains("127.0.0.1:"),
            "{out}"
        );
        let out = call("container_exec", json!({ "name": "srv", "command": "echo kept > /data/f && ls /workspace | grep -c Dockerfile" })).await.unwrap();
        assert!(
            out.contains("exit code 0") && out.trim_end().ends_with("1"),
            "{out}"
        );
        let out = call(
            "container_exec",
            json!({ "name": "workspace", "command": "getent hosts srv | cut -d' ' -f1" }),
        )
        .await
        .unwrap();
        assert!(
            out.contains("exit code 0") && out.lines().nth(1).is_some_and(|l| l.contains('.')),
            "the service answers to its name: {out}"
        );
        // No internet unless asked, on ANY host: a container with no published ports
        // sits on an internal network — no default route at all, so a host that NATs
        // everything outbound cannot leak it either. (A published service lives on the
        // publishable network; a host that NATs everything can still carry it out.)
        call(
            "container_run",
            json!({ "name": "isolated", "image": "alpine:3", "command": "sleep 120" }),
        )
        .await
        .unwrap();
        let out = call("container_exec", json!({ "name": "isolated", "command": "wget -qO- -T 3 http://1.1.1.1/ >/dev/null 2>&1 && echo online || echo offline" })).await.unwrap();
        assert!(out.contains("offline"), "no internet unless asked: {out}");

        // ---- listing, logs, lifecycle
        let list = call("container_list", json!({})).await.unwrap();
        assert!(
            list.contains("workspace\trunning")
                && list.contains("srv\trunning")
                && list.contains("ports → 127.0.0.1:"),
            "{list}"
        );
        tokio::time::sleep(Duration::from_millis(1_200)).await;
        assert!(
            call("container_logs", json!({ "name": "srv", "tail": 5 }))
                .await
                .unwrap()
                .contains("tick")
        );
        assert!(
            call("container_stop", json!({ "name": "srv" }))
                .await
                .unwrap()
                .contains("stopped")
        );
        // A busy engine can show the new state a beat later: wait for it, on either
        // side of a stop and a start, instead of reading once and hoping.
        async fn wait_state<F, Fut>(call: &F, what: &str)
        where
            F: Fn(&'static str, Value) -> Fut,
            Fut: std::future::Future<Output = Result<String, String>>,
        {
            let mut shown = String::new();
            for _ in 0..50 {
                shown = call("container_list", json!({})).await.unwrap();
                if shown.contains(what) {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            panic!("never saw {what}: {shown}");
        }
        wait_state(&call, "srv\texited").await;
        call("container_start", json!({ "name": "srv" }))
            .await
            .unwrap();
        wait_state(&call, "srv\trunning").await;
        call("container_remove", json!({ "name": "srv" }))
            .await
            .unwrap();
        let list = call("container_list", json!({})).await.unwrap();
        assert!(
            list.contains("workspace") && !list.contains("srv"),
            "{list}"
        );
        let err = call(
            "container_exec",
            json!({ "name": "srv", "command": "true" }),
        )
        .await
        .unwrap_err();
        assert!(err.contains("no container `srv`"), "{err}");
        let err = call(
            "container_run",
            json!({ "name": "Bad Name", "image": "alpine:3" }),
        )
        .await
        .unwrap_err();
        assert!(err.contains("1–40 characters"), "{err}");

        // ---- a bare public name is public: nothing of the chat's is called alpine
        call(
            "container_run",
            json!({ "name": "bare", "image": "alpine", "command": "sleep 60" }),
        )
        .await
        .unwrap();
        let out = call(
            "container_exec",
            json!({ "name": "bare", "command": "cat /etc/os-release" }),
        )
        .await
        .unwrap();
        assert!(
            out.contains("Alpine"),
            "the public alpine, not a tag of this chat: {out}"
        );
        call("container_remove", json!({ "name": "bare" }))
            .await
            .unwrap();

        // ---- a build of the chat's own, then a container from it
        let out = call(
            "container_build",
            json!({ "tag": "tools", "content": "FROM alpine:3\nRUN echo handmade > /marker\n" }),
        )
        .await
        .unwrap();
        assert!(
            out.contains("Built `chat-") && out.contains("handmade")
                || out.contains("Built `chat-"),
            "{out}"
        );
        call(
            "container_run",
            json!({ "name": "built", "image": "tools", "command": "sleep 60" }),
        )
        .await
        .unwrap();
        let out = call(
            "container_exec",
            json!({ "name": "built", "command": "cat /marker" }),
        )
        .await
        .unwrap();
        assert!(out.contains("handmade"), "{out}");

        // ---- secrets: made by the service, seen once by the model, plain in the container
        let out = call(
            "secret_generate",
            json!({ "name": "db_password", "kind": "password", "description": "postgres" }),
        )
        .await
        .unwrap();
        assert!(out.contains("Made a password named `db_password`"), "{out}");
        let list = call("secret_list", json!({})).await.unwrap();
        assert!(list.contains("db_password\tpostgres"), "{list}");
        let value = call("secret_read", json!({ "name": "db_password" }))
            .await
            .unwrap();
        assert_eq!(value.len(), 24, "the value itself, once: {value}");
        // A key a command made goes into the store without passing through the model.
        call("container_exec", json!({ "name": "workspace", "script": "umask 077; mkdir -p /tmp/k && ssh-keygen -q -t ed25519 -N '' -f /workspace/.tmp_key </dev/null; rm -f /workspace/.tmp_key.pub" })).await.unwrap();
        let out = call(
            "secret_put",
            json!({ "name": "deploy_key", "path": ".tmp_key", "description": "ed25519" }),
        )
        .await
        .unwrap();
        assert!(
            out.contains("taken from `.tmp_key`") && out.contains("/run/secrets/deploy_key"),
            "{out}"
        );
        assert!(
            call("workspace_read", json!({ "path": ".tmp_key" }))
                .await
                .unwrap_err()
                .contains("no `"),
            "the key is gone from the workspace"
        );
        // On disk there is nothing plain.
        let sealed = std::fs::read_to_string(
            dir.path()
                .join("chats")
                .join(&chat.id)
                .join("secrets/deploy_key.md"),
        )
        .unwrap();
        assert!(
            sealed.contains("BEGIN AGE ENCRYPTED FILE") && !sealed.contains("PRIVATE KEY"),
            "{sealed}"
        );
        // And in the container: plain, readable, the right key.
        let out = call("container_exec", json!({ "name": "workspace", "script": "test $(wc -c < /run/secrets/db_password) -eq 24 && stat -c %a /run/secrets/deploy_key && ssh-keygen -l -f /run/secrets/deploy_key >/dev/null && echo key-ok" })).await.unwrap();
        assert!(
            out.contains("exit code 0") && out.contains("600") && out.contains("key-ok"),
            "{out}"
        );
        // A service gets the ones it is named, not the others.
        call("container_run", json!({ "name": "sec", "image": "alpine:3", "command": "sleep 60", "secrets": ["db_password"] })).await.unwrap();
        let out = call(
            "container_exec",
            json!({ "name": "sec", "command": "ls /run/secrets" }),
        )
        .await
        .unwrap();
        assert!(
            out.contains("db_password") && !out.contains("deploy_key"),
            "{out}"
        );
        let err = call(
            "container_run",
            json!({ "name": "nope", "image": "alpine:3", "secrets": ["not-there"] }),
        )
        .await
        .unwrap_err();
        assert!(err.contains("no secret `not-there`"), "{err}");
        // What the transcript keeps is a mask; the model got the value.
        let masker = app.masker(&chat.id).await;
        assert_eq!(
            masker.text(&format!("PGPASSWORD={value}")),
            "PGPASSWORD=‹secret:db_password›"
        );
        assert_eq!(masker.text("deploy_key only"), "deploy_key only");

        // ---- plan mode never runs a thing
        let plan = store::ToolPolicy {
            mode: store::MODE_PLAN.into(),
            categories: vec![],
        };
        let err = app
            .tools
            .call(
                ctx.clone(),
                &plan,
                "container_exec",
                json!({ "name": "workspace", "command": "true" }),
            )
            .await
            .unwrap_err();
        assert!(err.contains("plan mode"), "{err}");
        let err = app
            .tools
            .call(
                ctx.clone(),
                &plan,
                "secret_read",
                json!({ "name": "db_password" }),
            )
            .await
            .unwrap_err();
        assert!(err.contains("plan mode"), "{err}");
        assert!(
            app.tools
                .call(ctx.clone(), &plan, "secret_list", json!({}))
                .await
                .unwrap()
                .contains("db_password")
        );

        // ---- deleting the chat takes everything with it
        app.delete_chat(&chat.id).await.unwrap();
        let engine = app.engine().await.unwrap();
        assert!(engine.list(&chat.id).await.unwrap().is_empty());
        assert!(engine.images(&chat.id).await.unwrap().is_empty());
        assert!(
            dir.path()
                .join("trash")
                .read_dir()
                .map(|mut d| d.next().is_some())
                .unwrap_or(false),
            "the files went to the trash"
        );
    }
}
