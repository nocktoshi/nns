//! NNS registrar.

use std::path::PathBuf;

use nns::chain::{self, ChainView};
use nns::log;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("verify") {
        let log_path = args
            .get(1)
            .ok_or("usage: nns verify <log.jsonl> <endpoint>")?;
        let endpoint = match args.get(2) {
            Some(endpoint) => endpoint.clone(),
            None => nns::load_config().chain_endpoint,
        };
        let depth = nns::load_config().finality_depth;
        let registry = chain::verify_file(std::path::Path::new(log_path), &endpoint, depth).await?;
        println!("log checks out");
        println!("  names: {}", registry.entries.len());
        println!("  root: {}", registry.root_str());
        return Ok(());
    }

    if nns::handle_early_cli() {
        return Ok(());
    }

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();

    let cfg = nns::load_config();
    let data_dir = PathBuf::from(std::env::var("NNS_DATA_DIR").unwrap_or_else(|_| ".".into()));
    let log_path = log::default_path(&data_dir);
    let chain = ChainView::rpc(cfg.chain_endpoint.clone());

    let state = nns::state::AppState::boot(log_path.clone(), chain, cfg.finality_depth)
        .await
        .map_err(|err| format!("refusing to serve: {err}"))?;

    println!("  ℕℕ𝕊 registrar");
    println!("  root: {}", state.root().map_err(|e| format!("{e:?}"))?);
    println!("  names: {}", state.len().map_err(|e| format!("{e:?}"))?);
    println!("  log: {}", log_path.display());
    println!("  finality depth: {}", cfg.finality_depth);
    if cfg.chain_endpoint.is_empty() {
        println!("  chain: closed (set chain_endpoint or NNS_CHAIN_ENDPOINT)");
    } else {
        println!("  chain: {}", cfg.chain_endpoint);
    }

    let port: u16 = match std::env::var("API_PORT") {
        Ok(raw) => raw
            .parse()
            .map_err(|_| format!("API_PORT is not a port: {raw}"))?,
        Err(_) => 3000,
    };
    let bind = std::env::var("BIND_ADDR").unwrap_or_else(|_| "127.0.0.1".into());

    let watcher = state.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
            if let Err(err) = watcher.reconcile().await {
                tracing::warn!("chain recheck did not finish: {err}");
            }
        }
    });

    tokio::select! {
        result = nns::api::serve(state, port, &bind) => result,
        _ = shutdown_signal() => {
            println!("ℕℕ𝕊 registrar stopped");
            Ok(())
        }
    }
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
}
