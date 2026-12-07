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
#[allow(dead_code)]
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
