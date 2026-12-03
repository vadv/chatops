mod api;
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
mod sandbox;
mod search;
mod secrets;
mod shells;
mod store;
mod tools;
mod transcript;
mod web;
mod workspace;

use std::{net::SocketAddr, time::Duration};

use clap::Parser;
use config::{Config, Settings};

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
    // The store seals the settings' keys to this identity, so it needs the path before the
    // first read: an upgraded install's sealed file has to open at startup, not on save.
    let store = store::Store::new(cfg.data_dir.clone()).with_secrets_path(cfg.secrets_path());
    store.init().await?;

    let keys = auth::Keys::load(&store.keys_path(), cfg.extra_keys())?;
    if let Some(key) = keys.first_run_key() {
        println!(
            "\n  First start — your access key is:\n\n      {key}\n\n  It is stored in {}.\n",
            store.keys_path().display()
        );
    }

    let settings = store.load_settings(initial_settings(&cfg).await).await?;
    let app = engine::App::new(cfg.clone(), store, keys, settings);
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

const OLLAMA: &str = "http://127.0.0.1:11434/v1";

/// The LLM endpoint for the very first start: explicit configuration wins, then a
/// running Ollama on its default port, otherwise the built-in mock provider.
async fn initial_settings(cfg: &Config) -> Settings {
    let mut settings = Settings::default();
    if let Some(url) = &cfg.llm_url {
        settings.llm_url = url.clone();
    } else if let Some(model) = probe_ollama().await {
        settings.llm_url = OLLAMA.into();
        settings.model = model;
    }
    settings.normalize();
    settings
}

async fn probe_ollama() -> Option<String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(1))
        .build()
        .ok()?;
    let response = client.get(format!("{OLLAMA}/models")).send().await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    let models = response.json::<serde_json::Value>().await.ok()?;
    models
        .pointer("/data/0/id")
        .and_then(|v| v.as_str())
        .map(str::to_string)
}
