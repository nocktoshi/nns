//! Append-only registration log. Each line is one kernel step.
//! Replaying the lines through [`crate::registry`] rebuilds the registry.

use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::registry::{Payment, Registry, Reject};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogLine {
    pub parent_root: String,
    pub name: String,
    pub owner: String,
    pub tx_id: String,
    /// Chain tx id to show for a legacy row. Empty when `tx_id` itself is that id.
    #[serde(default)]
    pub source_tx: String,
    pub amount: u64,
    pub treasury: String,
    pub child_root: String,
    /// Unix milliseconds when the name became registered. Older lines omit it.
    #[serde(default)]
    pub registered_at: u64,
    /// Copied from the Cloudflare `/verified` list. Those rows are trusted and
    /// are not reloaded from Nockchain. New registrations leave this false.
    #[serde(default)]
    pub legacy: bool,
}

impl LogLine {
    /// A name taken from the previous registrar. It has no chain check.
    pub fn chain_exempt(&self) -> bool {
        self.legacy
    }

    pub fn display_tx(&self) -> Option<&str> {
        let shown = if !self.source_tx.is_empty() {
            self.source_tx.as_str()
        } else if self.tx_id.starts_with("legacy:") {
            ""
        } else {
            self.tx_id.as_str()
        };
        if shown.is_empty() { None } else { Some(shown) }
    }
}

#[derive(Debug)]
pub enum ReplayError {
    Parent { index: usize },
    Reject { index: usize, reject: Reject },
    Child { index: usize },
    Io(std::io::Error),
    Json { index: usize, message: String },
}

impl std::fmt::Display for ReplayError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Parent { index } => write!(f, "log line {index} has the wrong parent root"),
            Self::Reject { index, reject } => {
                write!(f, "log line {index} was rejected: {}", reject.as_str())
            }
            Self::Child { index } => write!(f, "log line {index} has the wrong child root"),
            Self::Io(err) => write!(f, "{err}"),
            Self::Json { index, message } => write!(f, "log line {index} is not json: {message}"),
        }
    }
}

pub fn replay(lines: &[LogLine]) -> Result<Registry, ReplayError> {
    let mut registry = Registry::empty();
    for (index, line) in lines.iter().enumerate() {
        if line.parent_root != registry.root_str() {
            return Err(ReplayError::Parent { index });
        }
        let pay = Payment {
            tx_id: line.tx_id.clone(),
            amount: line.amount,
            treasury: line.treasury.clone(),
        };
        let next = registry
            .apply(&line.name, &line.owner, &pay)
            .map_err(|reject| ReplayError::Reject { index, reject })?;
        if next.root_str() != line.child_root {
            return Err(ReplayError::Child { index });
        }
        registry = next;
    }
    Ok(registry)
}

pub fn load(path: &Path) -> Result<Vec<LogLine>, ReplayError> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let file = fs::File::open(path).map_err(ReplayError::Io)?;
    let reader = BufReader::new(file);
    let mut lines = Vec::new();
    for (index, line) in reader.lines().enumerate() {
        let line = line.map_err(ReplayError::Io)?;
        if line.trim().is_empty() {
            continue;
        }
        let parsed = serde_json::from_str(&line).map_err(|err| ReplayError::Json {
            index,
            message: err.to_string(),
        })?;
        lines.push(parsed);
    }
    Ok(lines)
}

pub fn append(path: &Path, line: &LogLine) -> Result<(), std::io::Error> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    serde_json::to_writer(&mut file, line)?;
    file.write_all(b"\n")?;
    file.sync_all()?;
    Ok(())
}

pub fn default_path(data_dir: &Path) -> PathBuf {
    data_dir.join(".nns-data").join("log.jsonl")
}
