//! Interim boot of [`jock/registry.jock`](../jock/registry.jock).
//!
//! `jockc` at `sigilante/jock` `a021350` is not available in this tree, so the
//! registrar executes this reading of that transition. [`spec/vectors.json`]
//! locks the behavior. A jam from that compiler replaces this module only
//! when it passes the same vectors.

use serde::{Deserialize, Serialize};

pub const TREASURY: &str = "8s29XUK8Do7QWt2MHfPdd1gDSta6db4c3bQrxP1YdJNfXpL3WPzTT5";

const FNV_OFFSET: u64 = 14_695_981_039_346_656_037;
const FNV_PRIME: u64 = 1_099_511_628_211;
const MAX_STEM: usize = 64;

const FEE_SHORT: u64 = 327_680_000;
const FEE_MID: u64 = 32_768_000;
const FEE_LONG: u64 = 6_553_600;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub owner: String,
    pub tx_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Payment {
    pub tx_id: String,
    pub amount: u64,
    pub treasury: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Registry {
    pub entries: Vec<Entry>,
    pub spent: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Reject {
    BadName,
    WrongTreasury,
    Underpaid,
    PaymentReused,
    NameTaken,
}

impl Reject {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BadName => "bad-name",
            Self::WrongTreasury => "wrong-treasury",
            Self::Underpaid => "underpaid",
            Self::PaymentReused => "payment-reused",
            Self::NameTaken => "name-taken",
        }
    }

    pub fn parse(tag: &str) -> Option<Self> {
        Some(match tag {
            "bad-name" => Self::BadName,
            "wrong-treasury" => Self::WrongTreasury,
            "underpaid" => Self::Underpaid,
            "payment-reused" => Self::PaymentReused,
            "name-taken" => Self::NameTaken,
            _ => return None,
        })
    }
}

pub fn stem(name: &str) -> Option<&str> {
    let stem = name.strip_suffix(".nock")?;
    if stem.is_empty() || stem.len() > MAX_STEM {
        return None;
    }
    if stem
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    {
        Some(stem)
    } else {
        None
    }
}

pub fn fee(name: &str) -> Option<u64> {
    let n = stem(name)?.len();
    Some(if n >= 10 {
        FEE_LONG
    } else if n >= 5 {
        FEE_MID
    } else {
        FEE_SHORT
    })
}

/// Whole NOCK, the unit `GET /search` returns. `65536` nicks = 1 NOCK.
pub fn price_nock(name: &str) -> u64 {
    let label = name
        .strip_suffix(".nock")
        .or_else(|| name.strip_suffix(".NOCK"))
        .unwrap_or(name);
    let n = label.len();
    if n == 0 {
        0
    } else if n >= 10 {
        100
    } else if n >= 5 {
        500
    } else {
        5_000
    }
}

impl Registry {
    pub fn empty() -> Self {
        Self::default()
    }

    pub fn root(&self) -> u64 {
        let mut hash = FNV_OFFSET;
        for entry in &self.entries {
            hash = fnv_bytes(hash, entry.name.as_bytes());
            hash = fnv_byte(hash, 0xff);
            hash = fnv_bytes(hash, entry.owner.as_bytes());
            hash = fnv_byte(hash, 0xff);
            hash = fnv_bytes(hash, entry.tx_id.as_bytes());
            hash = fnv_byte(hash, 0xff);
        }
        hash
    }

    pub fn root_str(&self) -> String {
        self.root().to_string()
    }

    pub fn lookup(&self, name: &str) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.name == name)
    }

    pub fn apply(&self, name: &str, owner: &str, pay: &Payment) -> Result<Self, Reject> {
        if stem(name).is_none() {
            return Err(Reject::BadName);
        }
        if pay.treasury != TREASURY {
            return Err(Reject::WrongTreasury);
        }
        let due = fee(name).expect("stem was checked");
        if pay.amount < due {
            return Err(Reject::Underpaid);
        }
        if self.spent.iter().any(|id| id == &pay.tx_id) {
            return Err(Reject::PaymentReused);
        }
        if self.lookup(name).is_some() {
            return Err(Reject::NameTaken);
        }
        let mut next = self.clone();
        next.entries.push(Entry {
            name: name.to_string(),
            owner: owner.to_string(),
            tx_id: pay.tx_id.clone(),
        });
        next.spent.push(pay.tx_id.clone());
        Ok(next)
    }
}

fn fnv_byte(hash: u64, byte: u8) -> u64 {
    (hash ^ u64::from(byte)).wrapping_mul(FNV_PRIME)
}

fn fnv_bytes(mut hash: u64, bytes: &[u8]) -> u64 {
    for byte in bytes {
        hash = fnv_byte(hash, *byte);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_root_is_the_fnv_offset() {
        assert_eq!(Registry::empty().root(), FNV_OFFSET);
    }

    #[test]
    fn fee_tiers() {
        assert_eq!(fee("a.nock"), Some(FEE_SHORT));
        assert_eq!(fee("abcd.nock"), Some(FEE_SHORT));
        assert_eq!(fee("abcde.nock"), Some(FEE_MID));
        assert_eq!(fee("abcdefghij.nock"), Some(FEE_LONG));
        assert_eq!(fee(".nock"), None);
        assert_eq!(fee("A.nock"), None);
    }
}
