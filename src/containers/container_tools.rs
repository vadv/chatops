use super::*;

pub(super) fn register_running(r: &mut Registry) {
    let spec = ToolSpec::new;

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
            let content = tools::raw_arg(&args, "content");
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
             `NET_ADMIN` and `devices` hands in a host node such as `/dev/net/tun`: a \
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
                ("devices", "array", "Host device nodes to hand in, e.g. [\"/dev/net/tun\"] — what a WireGuard interface reads."),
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
                        artifacts: None,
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
             file runnable (mode 755). Give either `content` or `from`: `content` is text you \
             wrote (up to 256 KiB); `from` is a file already in this chat's workspace, copied \
             byte for byte up to 32 MiB, so a SQL dump or a built binary goes in without you \
             ever reading it.",
            obj(&[
                ("name", "string", "The container."),
                ("path", "string", "Absolute path inside the container, such as /workspace/deploy.sh or /etc/cron.d/check."),
                ("content", "string", "The whole file as text, up to 256 KiB. Either this or `from`."),
                ("from", "string", "A file in this chat's workspace, such as attachments/dump.sql. Copied whole, any bytes, up to 32 MiB. Either this or `content`."),
                ("executable", "boolean", "Make it runnable."),
            ], &["name", "path"]),
        ),
        |ctx: ToolCtx, args: Value| async move {
            let name = required(&args, "name")?;
            let path = required(&args, "path")?;
            let executable = args.get("executable").and_then(Value::as_bool).unwrap_or(false);
            let bytes: Vec<u8> = match (
                tools::raw_arg(&args, "content"),
                tools::arg(&args, "from"),
            ) {
                (Some(_), Some(_)) => return Err("give `content` or `from`, not both".into()),
                (None, None) => {
                    return Err(
                        "give `content` (text you wrote) or `from` (a file in this chat's workspace)"
                            .into(),
                    )
                }
                (Some(text), None) => {
                    if text.len() > crate::workspace::MAX_WRITE {
                        return Err(format!(
                            "`content` is over {} KiB; put the file in the chat's workspace and \
                             pass its path as `from`",
                            crate::workspace::MAX_WRITE >> 10
                        ));
                    }
                    text.as_bytes().to_vec()
                }
                (None, Some(rel)) => workspace_of(&ctx).await?.bytes(rel).await?.1,
            };
            let engine = engine(&ctx).await?;
            let full = engine.resolve(&ctx.chat_id, name).await?;
            // Files for the agent's own container belong to the same user as its folder.
            let owner = if name == WORKSPACE_CONTAINER { docker::file_owner(&ctx.app.store.workspace_dir(&ctx.chat_id)) } else { None };
            engine.put_file(&full, path, &bytes, if executable { 0o755 } else { 0o644 }, owner).await?;
            Ok(format!("Wrote `{path}` into `{name}` ({} bytes){}.", bytes.len(), if executable { ", executable" } else { "" }))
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
}

pub(super) fn register_lifecycle(r: &mut Registry) {
    let spec = ToolSpec::new;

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
