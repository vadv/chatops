//! The agent's hands: the chat's workspace, seen as files, and the containers of the
//! chat. Files never leave the workspace, and a container is only ever one of the chat's
//! own — the engine decides what exists, the labels decide what may be touched.

use std::{sync::Arc, time::Duration};

use serde_json::Value;

use crate::{
    docker::{self, Container, Engine, Exec, ExecOptions, ROLE_SERVICE, ROLE_WORKSPACE, RunSpec},
    secrets,
    tools::{self, Registry, ToolCtx, ToolResult, ToolSpec, obj, raw_required, required},
    workspace::Workspace,
};

mod container_tools;
mod secrets_tools;
mod workspace_tools;

#[cfg(test)]
mod tests;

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
        artifacts: Some(root.parent().unwrap().join("artifacts")),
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
    // The order below is the order the model is shown: `tools.rs` hands out specs in
    // registration order and never sorts them. Splitting the file must not reorder it.
    workspace_tools::register(r);
    container_tools::register_running(r);
    secrets_tools::register(r);
    container_tools::register_lifecycle(r);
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
