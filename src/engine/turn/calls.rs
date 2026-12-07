//! Running the tool calls the model asked for, and cutting an overlong answer to what

use super::*;

pub fn sweep(h: &ThreadHandle, masker: Arc<crate::secrets::Masker>) {
    if masker.is_empty() {
        return;
    }
    let mut inner = h.lock();
    for block in &mut inner.blocks {
        if block.kind != crate::transcript::Kind::User {
            *block = masker.block(block);
        }
    }
}

/// Run the tool calls of a step concurrently and append their results in call order.
/// Mask what is in memory, once the model has had it: from here on the transcript, the
/// page and every later call see `‹secret:name›` where a value was.
pub async fn run_tools(
    app: &Arc<App>,
    h: &Arc<ThreadHandle>,
    calls: Vec<ToolCall>,
    cancel: &CancellationToken,
) -> Result<(), AppError> {
    phase(app, h, "tools");
    let now = ids::now_rfc3339();
    let first_seq = h.next_seq();
    let blocks: Vec<Block> = calls
        .iter()
        .enumerate()
        .map(|(i, c)| {
            Block::tool(
                first_seq + i as u64,
                &now,
                Call {
                    id: c.id.clone(),
                    name: c.name.clone(),
                },
            )
        })
        .collect();
    {
        let mut inner = h.lock();
        for b in &blocks {
            emit(&mut inner, "block_start", b.to_api());
        }
        inner.blocks.extend(blocks.iter().cloned());
    }

    // Read before the futures are built: the policy is the one thing that decides
    // whether a call may run at all.
    let policy = policy(app, &h.chat_id).await;
    // Secret values are masked on their way to the page and to the file. In memory the
    // result stays as it came, so that the model sees it once — in its very next call.
    let masker = app.masker(&h.chat_id).await;

    // A tool may report as it goes; what it pushes reaches the page while it runs.
    let mut forwards = Vec::new();
    let mut contexts = Vec::new();
    for (i, _) in calls.iter().enumerate() {
        let (out, mut rx) = tools::LiveOutput::channel();
        let seq = first_seq + i as u64;
        let handle = h.clone();
        let masker = masker.clone();
        forwards.push(tokio::spawn(async move {
            // The live view is not kept anywhere, so each batch goes out as it comes,
            // masked as well as a whole batch can be; what is kept is masked with a
            // hold-back, in the tool's result.
            while let Some(piece) = rx.recv().await {
                // Whatever piled up meanwhile travels with it.
                let mut batch = piece;
                while let Ok(more) = rx.try_recv() {
                    batch.push_str(&more);
                }
                let shown = masker.text(&batch);
                if shown.is_empty() {
                    continue;
                }
                let mut inner = handle.lock();
                emit(
                    &mut inner,
                    "tool_output",
                    json!({ "seq": seq, "delta": shown }),
                );
            }
        }));
        contexts.push(ToolCtx {
            app: app.clone(),
            chat_id: h.chat_id.clone(),
            thread_id: h.id.clone(),
            cancel: cancel.clone(),
            out,
        });
    }
    let futs = contexts.into_iter().zip(&calls).map(|(ctx, c)| {
        let name = c.name.clone();
        let args = transcript::parse_args(&c.args);
        let policy = &policy;
        async move {
            let started = Instant::now();
            let result = app.tools.call(ctx, policy, &name, args).await;
            (result, started.elapsed().as_millis() as u64)
        }
    });
    let all = join_all(futs);
    tokio::pin!(all);
    // Dropping the futures on stop cancels cooperative tools at their next await point.
    // A tool tidying up after a stop — killing the command it had started — gets a moment.
    let results: Vec<Result<(tools::ToolResult, u64), ()>> = tokio::select! {
        results = &mut all => results.into_iter().map(Ok).collect(),
        _ = cancel.cancelled() => {
            match tokio::time::timeout(Duration::from_millis(1_500), &mut all).await {
                Ok(results) => results.into_iter().map(Ok).collect(),
                Err(_) => calls.iter().map(|_| Err(())).collect(),
            }
        }
    };
    for forward in forwards {
        let _ = forward.await;
    }

    let artifacts_root = app.store.chat_dir(&h.chat_id).join("artifacts");
    let manifest_file =
        crate::artifacts::manifest_path(&app.store.thread_dir_path(&h.chat_id, &h.id));
    let mut new_items: Vec<(u64, crate::artifacts::Item)> = Vec::new();

    let mut w = h.writer.lock().await;
    for (i, result) in results.into_iter().enumerate() {
        let (ok, ms, output) = match result {
            Ok((Ok(output), ms)) => (true, ms, output),
            Ok((Err(message), ms)) => (false, ms, message),
            Err(()) => (false, 0, "cancelled".to_string()),
        };
        let raw_output = output;
        let output = cap_output(&raw_output);
        let seq = first_seq + i as u64;

        // Write artifact files with the FULL masked output (before cap_output).
        // Only add to manifest on success so the legacy projection path handles failures.
        let masked_args = masker.text(&calls[i].args);
        let masked_full = masker.text(&raw_output);
        let cf = crate::artifacts::call_file(&artifacts_root, &h.id, seq);
        let rf = crate::artifacts::result_file(&artifacts_root, &h.id, seq);
        let write_ok = async {
            if let Some(parent) = cf.parent() {
                tokio::fs::create_dir_all(parent).await.ok()?;
            }
            let pretty = crate::artifacts::pretty_args(&masked_args);
            crate::store::atomic_write(&cf, pretty.as_bytes())
                .await
                .ok()?;
            if let Some(parent) = rf.parent() {
                tokio::fs::create_dir_all(parent).await.ok()?;
            }
            crate::store::atomic_write(&rf, masked_full.as_bytes())
                .await
                .ok()?;
            Some(())
        }
        .await;
        if write_ok.is_some() {
            let item = crate::artifacts::make_item(
                &calls[i].name,
                &calls[i].id,
                ok,
                ms,
                &masked_args,
                &masked_full,
            );
            new_items.push((seq, item));
        } else {
            tracing::warn!(thread = %h.id, seq, "artifact write failed; legacy projection will be used");
        }

        let block = {
            let mut inner = h.lock();
            let idx = inner.blocks.len() - calls.len() + i;
            let api = {
                let b = &mut inner.blocks[idx];
                b.complete = true;
                b.output = output.clone();
                b.attrs.insert("ok".into(), json!(ok));
                b.attrs.insert("ms".into(), json!(ms));
                masker.block(b).to_api()
            };
            emit(&mut inner, "block_end", api);
            inner.blocks[idx].clone()
        };
        w.tool_result(&masker.block(&block));
    }
    w.sync().await?;

    // Update in-memory manifest and persist to disk after transcript sync.
    {
        let mut inner = h.lock();
        for (seq, item) in &new_items {
            inner.artifacts.items.insert(*seq, item.clone());
        }
    }
    let manifest = {
        let inner = h.lock();
        inner.artifacts.clone()
    };
    if let Err(e) = manifest.save(&manifest_file).await {
        tracing::warn!(thread = %h.id, error = %e.message, "artifact manifest save failed");
    }
    Ok(())
}

pub fn cap_output(output: &str) -> String {
    if output.len() <= tools::MAX_TOOL_OUTPUT {
        return output.to_string();
    }
    let keep = tools::MAX_TOOL_OUTPUT;
    let mut head = keep * 2 / 3;
    while !output.is_char_boundary(head) {
        head -= 1;
    }
    let mut tail_start = output.len() - keep / 3;
    while !output.is_char_boundary(tail_start) {
        tail_start += 1;
    }
    format!(
        "{}\n…[{} chars omitted]…\n{}",
        &output[..head],
        tail_start - head,
        &output[tail_start..]
    )
}

// -------------------------------------------------------------------------------------
// Context
