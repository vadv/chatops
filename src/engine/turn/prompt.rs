//! What the agent is told about itself, its chat and its thread.

use super::*;

pub async fn system_prompt(app: &App, chat: &crate::store::ChatMeta, meta: &ThreadMeta) -> String {
    let prompt = app
        .store
        .read_prompt(&chat.prompt)
        .await
        .map(|p| p.body)
        .unwrap_or_else(|_| FALLBACK_PROMPT.to_string());
    let memory = app.store.list_memory(&chat.id).await.unwrap_or_default();
    let digest = if meta.digest_upto > 0 {
        app.store
            .read_digest(&chat.id, &meta.id)
            .await
            .unwrap_or_default()
    } else {
        String::new()
    };
    let policy = crate::store::ToolPolicy::of(chat);
    let mode = if policy.mode == crate::store::MODE_ACT {
        "This chat is in **act** mode: the tools you have been given are yours to use. Look \
         before you change, do one thing at a time, and say plainly what you did."
    } else {
        "This chat is in **plan** mode: you can read, but nothing else. Investigate as far as \
         the facts allow, then put a concrete plan in front of the operator: steps, exact \
         commands, what each step changes and how to undo it. Do not promise actions you \
         cannot take; say that the chat has to be switched to act mode for them."
    };
    let runtime = RUNTIME
        .replace("{mode}", mode)
        .replace("{chat_id}", &chat.id)
        .replace("{chat_title}", &chat.title)
        .replace("{thread_id}", &meta.id)
        .replace(
            "{thread_title}",
            if meta.title.is_empty() {
                "(untitled)"
            } else {
                &meta.title
            },
        );
    let hands = crate::containers::prompt_section(&policy)
        .map(|section| format!("{section}\n\n"))
        .unwrap_or_default();
    // The web and eyes are on for every chat, so every prompt says of them.
    let web = format!("{}\n", crate::web::prompt_section());
    let code = crate::sandbox::prompt_section();
    let artifacts = "\
## Tool artifacts\n\
Long tool results are stored as files outside the conversation. A result shown as a stub\n\
(`[r123 · tool · ok · 45.2 kB]`) means the full output is available via `artifact_read`.\n\
Use `artifact_read(\"r123\")` to read it, or `artifact_grep` to search across all artifacts.\n\
To filter or aggregate large output, write code in `lua` that reads the artifact file\n\
directly — that keeps raw data out of your context. Prefer code that computes the answer\n\
over loading entire results into the conversation.\n\n";
    let injections = crate::jobs::prompt_section();
    let digest_section = if digest.is_empty() {
        "## Thread digest\n\n_(nothing folded yet: the whole thread is in context)_".to_string()
    } else {
        format!(
            "## Thread digest (covers blocks #1–#{})\n\n{digest}",
            meta.digest_upto
        )
    };
    // The library entry is the base; what the operator wrote about this chat is added
    // after it, for the model to read in every thread.
    let about = app
        .store
        .read_chat(&chat.id)
        .await
        .map(|(_, note)| note)
        .unwrap_or_default();
    let about = if !about.is_empty() {
        format!("## About this chat\n\n{about}\n\n")
    } else {
        Default::default()
    };
    let out = format!(
        "{prompt}\n\n{about}{runtime}\n\n## Chat memory index\n\n{}\n\n{hands}{web}{code}{artifacts}{injections}{digest_section}\n",
        memory_index(&memory)
    );
    // TEMP: the system prompt is the head of the cached prefix; log its length.
    tracing::info!(thread = %meta.id, len = out.len(), "system prompt built");
    out
}

pub fn memory_index(files: &[MemFile]) -> String {
    const MAX_FILES: usize = 200;
    const MAX_CHARS: usize = 6_000;
    if files.is_empty() {
        return "_(empty — no notes yet)_".into();
    }
    let mut out = String::new();
    for (i, f) in files.iter().enumerate().take(MAX_FILES) {
        let line = format!(
            "- `memory/{}` — {} — {}\n",
            f.path,
            human_len(f.size),
            f.title
        );
        if out.len() + line.len() > MAX_CHARS {
            out.push_str(&format!(
                "- … {} more files; use memory_list\n",
                files.len() - i
            ));
            break;
        }
        out.push_str(&line);
    }
    out
}
