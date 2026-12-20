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
    /// What the name resolves to. A registration or gift sets this to `owner`.
    pub address: String,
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
    NotTreasury,
    NotOwner,
    MissingName,
}

impl Reject {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BadName => "bad-name",
            Self::WrongTreasury => "wrong-treasury",
            Self::Underpaid => "underpaid",
            Self::PaymentReused => "payment-reused",
            Self::NameTaken => "name-taken",
            Self::NotTreasury => "not-treasury",
            Self::NotOwner => "not-owner",
            Self::MissingName => "missing-name",
        }
    }

    pub fn parse(tag: &str) -> Option<Self> {
        Some(match tag {
            "bad-name" => Self::BadName,
            "wrong-treasury" => Self::WrongTreasury,
            "underpaid" => Self::Underpaid,
            "payment-reused" => Self::PaymentReused,
            "name-taken" => Self::NameTaken,
            "not-treasury" => Self::NotTreasury,
            "not-owner" => Self::NotOwner,
            "missing-name" => Self::MissingName,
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
            address: owner.to_string(),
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

    /// Gift `name` to `recipient`. The kernel rejects the write unless
    /// `authorizer` is the treasury address.
    pub fn gift(&self, authorizer: &str, name: &str, recipient: &str) -> Result<Self, Reject> {
        let (kern, root) = crate::kern::gift(self.kern, authorizer, name, recipient).map_err(
            |tag| Reject::parse(&tag).unwrap_or_else(|| panic!("jock kernel rejected with {tag}")),
        )?;
        let mut entries = self.entries.clone();
        entries.push(Entry {
            name: name.to_string(),
            owner: recipient.to_string(),
            tx_id: String::new(),
            address: recipient.to_string(),
        });
        Ok(Self {
            entries,
            spent: self.spent.clone(),
            root,
            kern,
        })
    }

    /// Point `name` at `address`. The kernel rejects the write unless
    /// `authorizer` is the current owner. Ownership does not change.
    pub fn retarget(&self, authorizer: &str, name: &str, address: &str) -> Result<Self, Reject> {
        let (kern, root) = crate::kern::retarget(self.kern, authorizer, name, address).map_err(
            |tag| Reject::parse(&tag).unwrap_or_else(|| panic!("jock kernel rejected with {tag}")),
        )?;
        let mut entries = self.entries.clone();
        let entry = entries
            .iter_mut()
            .find(|entry| entry.name == name)
            .expect("kernel accepted a retarget of a name the host does not hold");
        entry.address = address.to_string();
        Ok(Self {
            entries,
            spent: self.spent.clone(),
            root,
            kern,
        })
    }

    pub fn owned_by(&self, owner: &str) -> Vec<&Entry> {
        self.entries
            .iter()
            .filter(|entry| entry.owner == owner)
            .collect()
    }

    pub fn resolved_to(&self, address: &str) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.address == address)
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

    fn paid(tx: &str) -> Payment {
        Payment {
            tx_id: tx.into(),
            amount: FEE_SHORT,
            treasury: TREASURY.into(),
        }
    }

    #[test]
    fn a_gift_from_the_treasury_sets_owner_and_address() {
        let next = Registry::empty()
            .gift(TREASURY, "ab.nock", "alice")
            .unwrap();
        let entry = next.lookup("ab.nock").unwrap();
        assert_eq!(entry.owner, "alice");
        assert_eq!(entry.address, "alice");
        assert!(entry.tx_id.is_empty());
    }

    #[test]
    fn a_gift_from_any_other_address_is_rejected() {
        let err = Registry::empty()
            .gift("alice", "ab.nock", "bob")
            .unwrap_err();
        assert_eq!(err, Reject::NotTreasury);
        assert!(Registry::empty().lookup("ab.nock").is_none());
    }

    #[test]
    fn a_second_gift_of_the_same_name_fails() {
        let gifted = Registry::empty()
            .gift(TREASURY, "ab.nock", "alice")
            .unwrap();
        let err = gifted.gift(TREASURY, "ab.nock", "bob").unwrap_err();
        assert_eq!(err, Reject::NameTaken);
        assert_eq!(gifted.lookup("ab.nock").unwrap().owner, "alice");
    }

    #[test]
    fn the_owner_can_retarget_and_a_stranger_cannot() {
        let registered = Registry::empty()
            .apply("ab.nock", "alice", &paid("tx1"))
            .unwrap();
        let moved = registered.retarget("alice", "ab.nock", "bob").unwrap();
        let entry = moved.lookup("ab.nock").unwrap();
        assert_eq!(entry.owner, "alice");
        assert_eq!(entry.address, "bob");
        let err = moved.retarget("bob", "ab.nock", "carol").unwrap_err();
        assert_eq!(err, Reject::NotOwner);
        assert_eq!(moved.lookup("ab.nock").unwrap().address, "bob");
    }
}
