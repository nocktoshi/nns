//! Host view of the jammed kernel `make` seals from [`jock/kernel.jock`](../jock/kernel.jock).
//!
//! Name checks, fees, and [`Registry::apply`] run that kernel. This module
//! keeps the entry list the HTTP handlers read. [`spec/vectors.json`] locks
//! the behavior.

use serde::{Deserialize, Serialize};

pub const TREASURY: &str = "8s29XUK8Do7QWt2MHfPdd1gDSta6db4c3bQrxP1YdJNfXpL3WPzTT5";

#[cfg(test)]
const FEE_SHORT: u64 = 327_680_000;
#[cfg(test)]
const FEE_MID: u64 = 32_768_000;
#[cfg(test)]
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

pub struct Registry {
    pub entries: Vec<Entry>,
    pub spent: Vec<String>,
    root: u64,
    /// Noun id of this registry inside the kernel thread.
    kern: u64,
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
    if fee(name).is_none() {
        return None;
    }
    name.strip_suffix(".nock")
}

pub fn fee(name: &str) -> Option<u64> {
    match crate::kern::fee(name) {
        0 => None,
        nicks => Some(nicks),
    }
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
        let (kern, root) = crate::kern::empty();
        Self {
            entries: Vec::new(),
            spent: Vec::new(),
            root,
            kern,
        }
    }

    pub fn root(&self) -> u64 {
        self.root
    }

    pub fn root_str(&self) -> String {
        self.root.to_string()
    }

    pub fn lookup(&self, name: &str) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.name == name)
    }

    pub fn apply(&self, name: &str, owner: &str, pay: &Payment) -> Result<Self, Reject> {
        let (kern, root) = crate::kern::apply(
            self.kern,
            name,
            owner,
            &pay.tx_id,
            pay.amount,
            &pay.treasury,
        )
        .map_err(|tag| {
            Reject::parse(&tag).unwrap_or_else(|| panic!("jock kernel rejected with {tag}"))
        })?;
        let mut entries = self.entries.clone();
        entries.push(Entry {
            name: name.to_string(),
            owner: owner.to_string(),
            tx_id: pay.tx_id.clone(),
        });
        let mut spent = self.spent.clone();
        spent.push(pay.tx_id.clone());
        Ok(Self {
            entries,
            spent,
            root,
            kern,
        })
    }
}

impl Clone for Registry {
    fn clone(&self) -> Self {
        crate::kern::retain(self.kern);
        Self {
            entries: self.entries.clone(),
            spent: self.spent.clone(),
            root: self.root,
            kern: self.kern,
        }
    }
}

impl Drop for Registry {
    fn drop(&mut self) {
        crate::kern::release(self.kern);
    }
}

impl Default for Registry {
    fn default() -> Self {
        Self::empty()
    }
}

impl std::fmt::Debug for Registry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Registry")
            .field("entries", &self.entries)
            .field("spent", &self.spent)
            .field("root", &self.root)
            .finish()
    }
}

impl PartialEq for Registry {
    fn eq(&self, other: &Self) -> bool {
        self.entries == other.entries && self.spent == other.spent && self.root == other.root
    }
}

impl Eq for Registry {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_root_is_the_fnv_offset() {
        assert_eq!(Registry::empty().root(), 14_695_981_039_346_656_037);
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
