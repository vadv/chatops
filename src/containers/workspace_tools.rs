use super::*;

pub(super) fn register(r: &mut Registry) {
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
            let content = raw_required(&args, "content")?;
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
}
