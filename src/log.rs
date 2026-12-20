//! Append-only registration log. Each line is one kernel step.
//! Replaying the lines through [`crate::registry`] rebuilds the registry.

use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::registry::{Payment, Registry, Reject};
use crate::sign::Signature;

fn default_kind() -> String {
    "register".into()
}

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
    /// `register`, `gift`, or `retarget`. Older lines omit it and count as register.
    #[serde(default = "default_kind")]
    pub kind: String,
    /// Resolution address. Older lines omit it; replay treats that as the owner.
    #[serde(default)]
    pub address: String,
    /// Hex public key that authorized a gift or a retarget.
    #[serde(default)]
    pub public_key: String,
    /// Signature over the gift or retarget payload.
    #[serde(default)]
    pub signature: Option<Signature>,
    /// One-time nonce covered by that signature.
    #[serde(default)]
    pub nonce: String,
}

impl LogLine {
    /// A name taken from the previous registrar. It has no chain check.
    pub fn chain_exempt(&self) -> bool {
        self.legacy
    }

    pub fn kind_name(&self) -> &str {
        if self.kind.is_empty() {
            "register"
        } else {
            self.kind.as_str()
        }
    }

    pub fn is_register(&self) -> bool {
        self.kind_name() == "register"
    }

    /// Paid registrations are the only lines a Nockchain node must confirm.
    pub fn needs_chain(&self) -> bool {
        self.is_register() && !self.legacy
    }

    pub fn resolution(&self) -> &str {
        if self.address.is_empty() {
            self.owner.as_str()
        } else {
            self.address.as_str()
        }
    }

    pub fn display_tx(&self) -> Option<&str> {
        let shown = if !self.source_tx.is_empty() {
            self.source_tx.as_str()
        } else if self.tx_id.starts_with("legacy:") || self.tx_id.is_empty() {
            ""
        } else {
            self.tx_id.as_str()
        };
        if shown.is_empty() { None } else { Some(shown) }
    }
}

impl Default for LogLine {
    fn default() -> Self {
        Self {
            parent_root: String::new(),
            name: String::new(),
            owner: String::new(),
            tx_id: String::new(),
            source_tx: String::new(),
            amount: 0,
            treasury: String::new(),
            child_root: String::new(),
            registered_at: 0,
            legacy: false,
            kind: default_kind(),
            address: String::new(),
            public_key: String::new(),
            signature: None,
            nonce: String::new(),
        }
    }
}

#[derive(Debug)]
pub enum ReplayError {
    Parent { index: usize },
    Reject { index: usize, reject: Reject },
    Child { index: usize },
    Kind { index: usize, kind: String },
    Io(std::io::Error),
    Json { index: usize, message: String },
}

impl std::fmt::Display for ReplayError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Parent { index } => write!(
                f,
                "log line {index} has the wrong parent root; run nns migrate-log if this log was written before address hashing"
            ),
            Self::Reject { index, reject } => {
                write!(f, "log line {index} was rejected: {}", reject.as_str())
            }
            Self::Child { index } => write!(
                f,
                "log line {index} has the wrong child root; run nns migrate-log if this log was written before address hashing"
            ),
            Self::Kind { index, kind } => write!(f, "log line {index} has unknown kind {kind}"),
            Self::Io(err) => write!(f, "{err}"),
            Self::Json { index, message } => write!(f, "log line {index} is not json: {message}"),
        }
    }
}

pub fn apply_line(registry: &Registry, line: &LogLine) -> Result<Registry, Reject> {
    match line.kind_name() {
        "register" => {
            let pay = Payment {
                tx_id: line.tx_id.clone(),
                amount: line.amount,
                treasury: line.treasury.clone(),
            };
            registry.apply(&line.name, &line.owner, &pay)
        }
        "gift" => registry.gift(crate::registry::TREASURY, &line.name, &line.owner),
        "retarget" => registry.retarget(&line.owner, &line.name, line.resolution()),
        _ => Err(Reject::BadName),
    }
}

pub fn replay(lines: &[LogLine]) -> Result<Registry, ReplayError> {
    let mut registry = Registry::empty();
    for (index, line) in lines.iter().enumerate() {
        if line.parent_root != registry.root_str() {
            return Err(ReplayError::Parent { index });
        }
        if !matches!(line.kind_name(), "register" | "gift" | "retarget") {
            return Err(ReplayError::Kind {
                index,
                kind: line.kind.clone(),
            });
        }
        let next = apply_line(&registry, line)
            .map_err(|reject| ReplayError::Reject { index, reject })?;
        if next.root_str() != line.child_root {
            return Err(ReplayError::Child { index });
        }
        registry = next;
    }
    Ok(registry)
}

/// Rewrite parent and child roots after the entry hash started covering
/// `address`. Missing addresses are filled from the owner.
pub fn migrate(path: &Path) -> Result<usize, ReplayError> {
    let lines = load(path)?;
    let rewritten = rewrite_roots(&lines)?;
    write_all(path, &rewritten).map_err(ReplayError::Io)?;
    Ok(rewritten.len())
}

pub fn rewrite_roots(lines: &[LogLine]) -> Result<Vec<LogLine>, ReplayError> {
    let mut registry = Registry::empty();
    let mut out = Vec::with_capacity(lines.len());
    for (index, line) in lines.iter().enumerate() {
        if !matches!(line.kind_name(), "register" | "gift" | "retarget") {
            return Err(ReplayError::Kind {
                index,
                kind: line.kind.clone(),
            });
        }
        let mut next_line = line.clone();
        if next_line.kind.is_empty() {
            next_line.kind = default_kind();
        }
        if next_line.address.is_empty() && next_line.is_register() {
            next_line.address = next_line.owner.clone();
        }
        next_line.parent_root = registry.root_str();
        let next = apply_line(&registry, &next_line)
            .map_err(|reject| ReplayError::Reject { index, reject })?;
        next_line.child_root = next.root_str();
        registry = next;
        out.push(next_line);
    }
    Ok(out)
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

fn write_all(path: &Path, lines: &[LogLine]) -> Result<(), std::io::Error> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("jsonl.tmp");
    {
        let mut file = fs::File::create(&tmp)?;
        for line in lines {
            serde_json::to_writer(&mut file, line)?;
            file.write_all(b"\n")?;
        }
        file.sync_all()?;
    }
    fs::rename(tmp, path)?;
    Ok(())
}

pub fn default_path(data_dir: &Path) -> PathBuf {
    data_dir.join(".nns-data").join("log.jsonl")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::TREASURY;

    fn register_line(name: &str, owner: &str, tx: &str) -> LogLine {
        LogLine {
            name: name.into(),
            owner: owner.into(),
            tx_id: tx.into(),
            amount: 327_680_000,
            treasury: TREASURY.into(),
            ..LogLine::default()
        }
    }

    #[test]
    fn an_old_line_without_an_address_resolves_to_its_owner() {
        let raw = r#"{"parent_root":"0","name":"ab.nock","owner":"alice","tx_id":"tx1","amount":327680000,"treasury":"8s29XUK8Do7QWt2MHfPdd1gDSta6db4c3bQrxP1YdJNfXpL3WPzTT5","child_root":"0"}"#;
        let line: LogLine = serde_json::from_str(raw).unwrap();
        assert_eq!(line.kind_name(), "register");
        assert_eq!(line.resolution(), "alice");
        let rewritten = rewrite_roots(&[line]).unwrap();
        let registry = replay(&rewritten).unwrap();
        let entry = registry.lookup("ab.nock").unwrap();
        assert_eq!(entry.owner, "alice");
        assert_eq!(entry.address, "alice");
    }

    #[test]
    fn replay_restores_a_retargeted_address() {
        let registered = rewrite_roots(&[register_line("ab.nock", "alice", "tx1")]).unwrap();
        let mut lines = registered;
        lines.push(LogLine {
            name: "ab.nock".into(),
            owner: "alice".into(),
            address: "bob".into(),
            kind: "retarget".into(),
            ..LogLine::default()
        });
        let lines = rewrite_roots(&lines).unwrap();
        let registry = replay(&lines).unwrap();
        let entry = registry.lookup("ab.nock").unwrap();
        assert_eq!(entry.owner, "alice");
        assert_eq!(entry.address, "bob");
    }

    #[test]
    fn replay_restores_a_gifted_name() {
        let lines = rewrite_roots(&[LogLine {
            name: "gift.nock".into(),
            owner: "bob".into(),
            address: "bob".into(),
            kind: "gift".into(),
            treasury: TREASURY.into(),
            ..LogLine::default()
        }])
        .unwrap();
        let registry = replay(&lines).unwrap();
        let entry = registry.lookup("gift.nock").unwrap();
        assert_eq!(entry.owner, "bob");
        assert_eq!(entry.address, "bob");
        assert!(entry.tx_id.is_empty());
    }
}
