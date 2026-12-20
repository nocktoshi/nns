//! NNS registrar.
//!
//! The registry transition is the jam `make` seals into `jock/kernel.jam`
//! from [`jock/registry.jock`](../jock/registry.jock). The HTTP
//! process reads a Nockchain spend, pokes that kernel only when the
//! treasury sum covers the fee, and appends the step to a public log.

use serde::Deserialize;

use crate::fee::FINALITY_DEPTH;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub chain_endpoint: String,
    #[serde(default = "default_finality_depth")]
    pub finality_depth: u64,
}

fn default_finality_depth() -> u64 {
    FINALITY_DEPTH
}

impl Default for Config {
    fn default() -> Self {
        Self {
            chain_endpoint: String::new(),
            finality_depth: FINALITY_DEPTH,
        }
    }
}

/// Load `NNS_CONFIG` (default `nns.toml`). `NNS_CHAIN_ENDPOINT` overrides the file.
/// A missing file or an empty endpoint leaves the chain lookup closed, so a
/// registration cannot be accepted.
pub fn load_config() -> Config {
    let path = std::env::var("NNS_CONFIG").unwrap_or_else(|_| "nns.toml".into());
    let mut cfg = match std::fs::read_to_string(&path) {
        Ok(text) => match toml::from_str::<Config>(&text) {
            Ok(cfg) => cfg,
            Err(err) => {
                eprintln!("warning: {path} did not parse ({err}); chain lookup is closed");
                Config::default()
            }
        },
        Err(_) => Config::default(),
    };
    if let Ok(endpoint) = std::env::var("NNS_CHAIN_ENDPOINT") {
        cfg.chain_endpoint = endpoint;
    }
    cfg
}

/// `--version` and `--help` exit before the registrar boots.
pub fn handle_early_cli() -> bool {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if matches!(
        args.first().map(String::as_str),
        Some("verify" | "import" | "migrate-log")
    ) {
        return false;
    }
    let mut show_help = false;
    for arg in &args {
        match arg.as_str() {
            "--version" | "-V" => {
                println!("ℕℕ𝕊 - Nockchain Name Service\nv{VERSION}");
                return true;
            }
            "--help" | "-h" => show_help = true,
            _ => {}
        }
    }
    if show_help {
        eprintln!(
            "\
nns {VERSION} — Nockchain Name Service registrar

Usage:
  nns                         Run the registrar
  nns import [log]            Copy api.nocknames.com/verified into a log
  nns verify <log> <endpoint> Re-check every log tx id against a Nockchain node
  nns migrate-log [log]       Rewrite roots after the address hash change
  nns --version, -V           Print version and exit
  nns --help, -h              Print this help and exit

Environment:
  NNS_DATA_DIR        Parent dir for .nns-data/log.jsonl (default: .)
  NNS_CONFIG          Path to nns.toml (default: nns.toml)
  NNS_CHAIN_ENDPOINT  Overrides chain_endpoint in nns.toml
  API_PORT            HTTP port (default: 3000)
  BIND_ADDR           HTTP bind address (default: 127.0.0.1)
"
        );
        return true;
    }
    false
}

mod kern;

pub mod admission;
pub mod api;
pub mod chain;
pub mod fee;
pub mod import;
pub mod log;
pub mod pending;
pub mod registry;
pub mod sign;
pub mod state;

#[cfg(test)]
mod gift_flow;
