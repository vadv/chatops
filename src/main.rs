mod api;
mod artifacts;
mod assets;
mod auth;
mod config;
mod containers;
mod context;
mod cron;
mod doc;
mod docker;
mod engine;
mod error;
mod http;
mod ids;
mod jobs;
mod llm;
mod notifications;
mod providers;
mod sandbox;
mod search;
mod secrets;
mod shells;
mod store;
mod tools;
mod transcript;
mod web;
mod wire;
mod workspace;

use std::net::SocketAddr;

use clap::Parser;
use config::Config;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "chat=info".into()),
        )
        .with_target(false)
        .init();

    let cfg = Config::parse();
    // The identity is named before anything is read, because both files are sealed to it.
    let store = store::Store::new(cfg.data_dir.clone());
    store.init().await?;

    let keys = auth::Keys::load(&store.keys_path(), cfg.extra_keys())?;
    if let Some(key) = keys.first_run_key() {
        println!(
            "\n  First start — your access key is:\n\n      {key}\n\n  It is stored in {}.\n",
            store.keys_path().display()
        );
    }

    // The provider file holds the whole model config and is encrypted. A file that exists and
    // cannot be opened stops the service here: booting an empty config over it would let the
    // next save overwrite the only copy that can still be recovered.
    let providers = providers::ProviderStore::new(cfg.providers_path(), cfg.secrets_path())
        .load()
        .await?;
    if providers.providers.is_empty() {
        tracing::warn!(
            file = %cfg.providers_path().display(),
            "no model providers configured — add one under Admin → Model"
        );
    }
    // A developer's own check, in debug builds only: one throwaway chat and thread run through
    // the provider that thread names, printed, then deleted. A release binary has no such code.
    #[cfg(debug_assertions)]
    if cfg.dev_check {
        return dev_check(&cfg, store, keys, providers).await;
    }

    let app = engine::App::new(cfg.clone(), store, keys, providers);
    app.init().await?;
    app.start_scheduler();
    app.start_container_events();

    let addr: SocketAddr = cfg.listen.parse()?;
    let listener = tokio::net::TcpListener::bind(addr).await?;
    tracing::info!(
        "listening on http://{addr}  (data directory: {})",
        cfg.data_dir.display()
    );

    // No graceful shutdown on purpose: stopping must be instant, otherwise a restart
    // means refused requests. A turn cut off mid-write is sealed and marked
    // `interrupted` the next time its thread loads, and queued messages resume then.
    axum::serve(listener, api::router(app).into_make_service()).await?;
    Ok(())
}

/// Run one thread through its own provider and say what happened: which provider the thread
/// carries, which it carries after a change, what budget a turn of that provider would get, and
/// one real answer from that server. Debug builds only, behind `--dev-check`:
///
/// ```text
/// cargo run -- --data-dir data --dev-check
/// cargo run -- --data-dir data --dev-check --dev-check-provider ollama
/// ```
#[cfg(debug_assertions)]
async fn dev_check(
    cfg: &Config,
    store: store::Store,
    keys: auth::Keys,
    providers: providers::ProviderConfig,
) -> Result<(), Box<dyn std::error::Error>> {
    use std::time::Duration;

    let app = engine::App::new(cfg.clone(), store, keys, providers);
    app.init().await?;

    let chat = app
        .store
        .create_chat_with(
            "dev-check",
            "a throwaway chat: this run creates it and deletes it",
            store::MODE_ACT,
            vec![],
        )
        .await?;
    println!("chat      {}", chat.id);

    // Everything past the throwaway chat has to leave that chat removed, so the run itself is
    // one block and the chat goes away whatever that block returned.
    let outcome: Result<(), Box<dyn std::error::Error>> = async {
        let h = app
            .create_thread(&chat.id, Some("dev-check".into()))
            .await?;
        println!("thread    {}", h.id);
        let shown = |name: String| {
            if name.is_empty() {
                "(none chosen)".to_string()
            } else {
                name
            }
        };
        println!("provider  {}", shown(h.meta().provider.clone()));

        if let Some(name) = &cfg.dev_check_provider {
            app.patch_thread(&h, None, None, Some(name.clone())).await?;
            println!(
                "provider  {} (after the change)",
                shown(h.meta().provider.clone())
            );
        }

        match engine::context_report(&app, &h.id).await {
            Ok(report) => println!(
                "budget    {}",
                serde_json::to_string(&report)?
                    .chars()
                    .take(400)
                    .collect::<String>()
            ),
            Err(e) => println!("budget    refused: {}", e.message),
        }

        println!("sending   one message to this thread's provider…");
        app.post_message(&h, "Answer with the single word: ok".into())
            .await?;
        // The turn starts in a spawned task, so its status is still `idle` at the moment
        // `post_message` returns: waiting for `idle` alone can finish before a request to the
        // provider was ever made.
        let mut started = false;
        for _ in 0..600 {
            let status = h.status();
            started |= status != store::IDLE;
            if started && status == store::IDLE {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }

        let mut answered = false;
        for b in h.blocks() {
            if b.kind == transcript::Kind::Assistant && !b.text.is_empty() {
                println!("assistant {}", b.text.trim());
                answered = true;
            } else if b.kind == transcript::Kind::System && b.attrs.contains_key("code") {
                println!("notice    {}", b.text.trim());
            }
        }
        // A check that prints a refusal and exits 0 is not a check.
        if !answered {
            return Err("the thread answered nothing: its provider gave no reply".into());
        }
        Ok(())
    }
    .await;

    // The chat takes its threads with it.
    app.delete_chat(&chat.id).await?;
    println!("cleaned   the throwaway chat is gone");
    outcome
}
