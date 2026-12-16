//! Payment-pending reservations from `POST /register`.
//!
//! The public API reserves a name before the fee is on chain. The kernel
//! does not see the name until `POST /verify` applies a buried spend.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pending {
    pub address: String,
    pub name: String,
    pub timestamp: u64,
}

pub fn path_for(log_path: &Path) -> PathBuf {
    log_path.with_file_name("pending.json")
}

pub fn load(path: &Path) -> Result<Vec<Pending>, String> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let text = fs::read_to_string(path).map_err(|err| err.to_string())?;
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    serde_json::from_str(&text).map_err(|err| format!("pending reservations are not json: {err}"))
}

pub fn save(path: &Path, rows: &[Pending]) -> Result<(), std::io::Error> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("json.tmp");
    let mut file = fs::File::create(&tmp)?;
    serde_json::to_writer(&mut file, rows)?;
    use std::io::Write;
    file.write_all(b"\n")?;
    file.sync_all()?;
    fs::rename(&tmp, path)?;
    Ok(())
}
