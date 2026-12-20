//! Import the Cloudflare registrar's `/verified` list.
//!
//! That list is the source of truth for names already registered. Each row is
//! copied in timestamp order and marked legacy, so the chain check does not
//! reload it. A row with no tx id keeps the id `legacy:<name>`.

use std::path::Path;

use serde::Deserialize;

use crate::log::{self, LogLine};
use crate::registry::{self, Payment, Registry, TREASURY};

const SOURCE: &str = "https://api.nocknames.com/verified";

#[derive(Clone, Debug, Deserialize)]
struct Row {
    name: String,
    address: String,
    timestamp: u64,
    #[serde(default, rename = "txHash")]
    tx_hash: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Report {
    pub imported: usize,
    pub with_tx: usize,
    pub without_tx: usize,
    pub rejected: Vec<String>,
    pub root: String,
}

pub fn from_cloudflare(out: &Path) -> Result<Report, String> {
    let body = curl(SOURCE)?;
    let mut rows: Vec<Row> = serde_json::from_str(&body).map_err(|err| err.to_string())?;
    rows.sort_by(|left, right| {
        left.timestamp
            .cmp(&right.timestamp)
            .then(left.name.cmp(&right.name))
    });
    import_rows(&rows, out)
}

fn import_rows(rows: &[Row], out: &Path) -> Result<Report, String> {
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    if out.exists() {
        std::fs::remove_file(out).map_err(|err| err.to_string())?;
    }
    let mut registry = Registry::empty();
    let mut report = Report::default();
    for row in rows {
        let name = row.name.trim();
        let address = row.address.trim();
        let Some(due) = registry::fee(name) else {
            report.rejected.push(format!("{name}: bad name"));
            continue;
        };
        let source_tx = row
            .tx_hash
            .as_deref()
            .map(str::trim)
            .filter(|tx| !tx.is_empty())
            .unwrap_or("")
            .to_string();
        let has_tx = !source_tx.is_empty();
        let tx_id = format!("legacy:{name}");
        let parent = registry.root_str();
        let pay = Payment {
            tx_id: tx_id.clone(),
            amount: due,
            treasury: TREASURY.to_string(),
        };
        let next = match registry.apply(name, address, &pay) {
            Ok(next) => next,
            Err(reject) => {
                report
                    .rejected
                    .push(format!("{name}: {}", reject.as_str()));
                continue;
            }
        };
        log::append(
            out,
            &LogLine {
                parent_root: parent,
                name: name.to_string(),
                owner: address.to_string(),
                tx_id,
                source_tx,
                amount: due,
                treasury: TREASURY.to_string(),
                child_root: next.root_str(),
                registered_at: row.timestamp,
                legacy: true,
                kind: "register".into(),
                address: address.to_string(),
                ..LogLine::default()
            },
        )
        .map_err(|err| err.to_string())?;
        if has_tx {
            report.with_tx += 1;
        } else {
            report.without_tx += 1;
        }
        registry = next;
        report.imported += 1;
    }
    report.root = registry.root_str();
    Ok(report)
}

fn curl(url: &str) -> Result<String, String> {
    let output = std::process::Command::new("curl")
        .args(["-fsS", url])
        .output()
        .map_err(|err| err.to_string())?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    String::from_utf8(output.stdout).map_err(|err| err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verified_rows_are_copied_without_asking_the_chain() {
        let rows = vec![
            Row {
                name: "ab.nock".into(),
                address: "aaaa11111111111111111111111111111111111111111111111111".into(),
                timestamp: 10,
                tx_hash: None,
            },
            Row {
                name: "abcde.nock".into(),
                address: "bbbb11111111111111111111111111111111111111111111111111".into(),
                timestamp: 20,
                tx_hash: Some("tx-paid".into()),
            },
        ];
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log.jsonl");
        let report = import_rows(&rows, &path).unwrap();
        assert_eq!(report.imported, 2);
        assert_eq!(report.without_tx, 1);
        assert_eq!(report.with_tx, 1);
        assert!(report.rejected.is_empty());
        let lines = log::load(&path).unwrap();
        assert!(lines.iter().all(LogLine::chain_exempt));
        assert_eq!(lines[1].source_tx, "tx-paid");
        assert_eq!(lines[1].display_tx(), Some("tx-paid"));
        assert!(lines[0].display_tx().is_none());
        let checked = crate::fee::verify_log(&lines, &std::collections::HashMap::new(), 0, 10)
            .unwrap();
        assert_eq!(checked.entries.len(), 2);
    }
}
