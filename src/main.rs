//! NNS registrar.

use std::path::PathBuf;

use nns::chain::{self, ChainView};
use nns::log;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("import") {
        let out = args
            .get(1)
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from("seed/log.jsonl"));
        let report = nns::import::from_cloudflare(&out)?;
        println!("imported {}", report.imported);
        println!("  with a tx id: {}", report.with_tx);
        println!("  without a tx id: {}", report.without_tx);
        println!("  rejected: {}", report.rejected.len());
        for line in &report.rejected {
            println!("  {line}");
        }
        println!("  root: {}", report.root);
        println!("  log: {}", out.display());
        return Ok(());
    }

    if args.first().map(String::as_str) == Some("migrate-log") {
        let log_path = args
            .get(1)
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| {
                let data_dir =
                    PathBuf::from(std::env::var("NNS_DATA_DIR").unwrap_or_else(|_| ".".into()));
                log::default_path(&data_dir)
            });
        let count = log::migrate(&log_path).map_err(|err| err.to_string())?;
        println!("migrated {count} log lines");
        println!("  log: {}", log_path.display());
        return Ok(());
    }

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
    seed_log(&log_path);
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

    let port = listen_port()?;
    let bind = std::env::var("BIND_ADDR").unwrap_or_else(|_| {
        if std::env::var_os("PORT").is_some() {
            "0.0.0.0".into()
        } else {
            "127.0.0.1".into()
        }
    });

    let watcher = state.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
            if let Err(err) = watcher.reconcile().await {
                tracing::warn!("unconfirmed payment check did not finish: {err}");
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

fn listen_port() -> Result<u16, Box<dyn std::error::Error>> {
    let raw = std::env::var("API_PORT").or_else(|_| std::env::var("PORT"));
    match raw {
        Ok(raw) => Ok(raw
            .parse()
            .map_err(|_| format!("listen port is not a port: {raw}"))?),
        Err(_) => Ok(3000),
    }
}

fn seed_log(log_path: &std::path::Path) {
    if log_path.exists() {
        return;
    }
    let seed = std::env::var("NNS_SEED_LOG").unwrap_or_else(|_| "seed/log.jsonl".into());
    let seed = std::path::PathBuf::from(seed);
    if !seed.is_file() {
        return;
    }
    if let Some(parent) = log_path.parent() {
        if std::fs::create_dir_all(parent).is_err() {
            return;
        }
    }
    if std::fs::copy(&seed, log_path).is_ok() {
        println!("  seeded log from {}", seed.display());
    }
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
}
