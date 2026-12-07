use super::*;

pub(super) fn register(r: &mut Registry) {
    let spec = ToolSpec::new;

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
            let (value, taken) = match (tools::raw_arg(&args, "value"), tools::arg(&args, "path")) {
                (Some(value), None) => (value.as_bytes().to_vec(), None),
                (None, Some(path)) => {
                    let ws = workspace_of(&ctx).await?;
                    let (full, clean) = ws.resolve(path, false).await.map_err(shown)?;
                    let bytes = tokio::fs::read(&full)
                        .await
                        .map_err(|e| ws.explain(format!("`{clean}`: {e}")))?;
                    (bytes, Some((clean, full)))
                }
                (Some(_), Some(_)) => return Err("give one of `value` or `path`".into()),
                (None, None) => return Err("give `value`, or `path` to a workspace file".into()),
            };
            // The store write is the point of no return. The source file stays until the secret
            // is safe: a failed write must not cost the operator the only copy of a generated key.
            let meta = store.write(name.trim(), &value, description, true).await?;
            let source = match taken {
                Some((clean, full)) => {
                    // Not delete: a mistake naming `path` is recoverable from the trash.
                    let moved = ctx.app.store.trash(&full).await;
                    match moved {
                        Ok(()) => format!(", taken from `{clean}` which is in the trash now"),
                        Err(e) => format!(
                            ", taken from `{clean}` which could not be moved away: {}",
                            e.message
                        ),
                    }
                }
                None => String::new(),
            };
            ctx.app.secrets_changed(&ctx.chat_id).await;
            Ok(format!(
                "Saved secret `{}` ({} bytes){}. It is at /run/secrets/{} in your container.",
                meta.name,
                value.len(),
                source,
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
}
