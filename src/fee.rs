//! Fee authenticity outside the kernel.
//!
//! The kernel compares payment atoms. This module is the chain lookup those
//! atoms have to match: which note names count as the treasury, whether the
//! owner authorized the spend, whether a spend is buried, and whether a
//! published log line agrees with a node.

use std::collections::{HashMap, HashSet};

use nockapp_grpc::pb::common::v1::Nicks;
use nockapp_grpc::pb::public::v2::transaction_output::AmountRequired;
use nockapp_grpc::pb::public::v2::{TransactionDetails, TransactionOutput};

use crate::log::LogLine;
use crate::registry::{Registry, Reject};

/// Lock-root spelling of [`TREASURY`]. A payment from another wallet publishes
/// this as the output note name.
pub const TREASURY_LOCK_ROOT: &str =
    "A3LoWjxurwiyzhkv8sgDv2MVu9PwgWHmqoncXw9GEQ5M3qx46svvadE";

pub const FINALITY_DEPTH: u64 = 10;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChainSpend {
    pub tx_id: String,
    pub amount: u64,
    pub block_height: Option<u64>,
    /// Identities that authorized this spend. A registration's owner must be one of them.
    pub payers: Vec<String>,
    /// Names carried on treasury outputs, in output order. One registration
    /// consumes the spend, so a spend must commit exactly one distinct name.
    pub names: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum VerifyFault {
    Missing { index: usize, tx_id: String },
    NotInBlock { index: usize, tx_id: String },
    ChainUnderpaid { index: usize, logged: u64, on_chain: u64 },
    NotFromOwner { index: usize, owner: String },
    NotFinal { index: usize, tx_id: String },
    NameNotCommitted { index: usize, name: String },
    Parent { index: usize },
    Reject { index: usize, reject: Reject },
    Child { index: usize },
    Kind { index: usize, kind: String },
    BadGift { index: usize, reason: String },
    BadRetarget { index: usize, reason: String },
    ReusedNonce { index: usize, nonce: String },
}

impl VerifyFault {
    /// The node has not produced a buried spend yet. A syncing node looks
    /// like this, and the registrar keeps serving the replayed log.
    pub fn node_behind(&self) -> bool {
        matches!(
            self,
            Self::Missing { .. } | Self::NotInBlock { .. } | Self::NotFinal { .. }
        )
    }
}

impl std::fmt::Display for VerifyFault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing { index, tx_id } => {
                write!(f, "log line {index} cites tx {tx_id}, which the chain did not return")
            }
            Self::NotInBlock { index, tx_id } => {
                write!(f, "log line {index} cites tx {tx_id}, which is not in a block")
            }
            Self::ChainUnderpaid {
                index,
                logged,
                on_chain,
            } => write!(
                f,
                "log line {index} claims {logged} nicks but the chain paid {on_chain}"
            ),
            Self::NotFromOwner { index, owner } => write!(
                f,
                "log line {index} names owner {owner}, who did not authorize the spend"
            ),
            Self::NotFinal { index, tx_id } => {
                write!(f, "log line {index} cites tx {tx_id}, which is not buried")
            }
            Self::NameNotCommitted { index, name } => write!(
                f,
                "log line {index} registers {name}, which the spend does not commit"
            ),
            Self::Parent { index } => write!(f, "log line {index} has the wrong parent root"),
            Self::Reject { index, reject } => {
                write!(f, "log line {index} fails the registry: {}", reject.as_str())
            }
            Self::Child { index } => write!(f, "log line {index} has the wrong child root"),
            Self::Kind { index, kind } => write!(f, "log line {index} has unknown kind {kind}"),
            Self::BadGift { index, reason } => {
                write!(f, "log line {index} is not a treasury gift: {reason}")
            }
            Self::BadRetarget { index, reason } => {
                write!(f, "log line {index} is not an owner retarget: {reason}")
            }
            Self::ReusedNonce { index, nonce } => {
                write!(f, "log line {index} reuses nonce {nonce}")
            }
        }
    }
}

/// A treasury output is one whose note name is the treasury lock.
///
/// A payment from another wallet publishes [`TREASURY_LOCK_ROOT`]. When the
/// treasury address pays itself, the output is change and its published name
/// is that note's first name. The treasury address string is neither name.
/// `lock_summary` is only a short label, so it is not the check.
pub fn output_pays_treasury(out: &TransactionOutput) -> bool {
    let name = out.note_name_b58.trim();
    name == TREASURY_LOCK_ROOT
        || note_first_name(crate::registry::TREASURY).is_some_and(|first| first == name)
}

pub fn output_amount_nicks(out: &TransactionOutput) -> Option<u64> {
    match &out.amount_required {
        Some(AmountRequired::Amount(nicks)) => Some(nicks.value),
        _ => None,
    }
}

pub fn sum_treasury_outputs(details: &TransactionDetails) -> u64 {
    details
        .outputs
        .iter()
        .filter(|out| output_pays_treasury(out))
        .filter_map(output_amount_nicks)
        .fold(0u64, |sum, nicks| sum.saturating_add(nicks))
}

/// Names committed on treasury outputs.
///
/// Public v2 `GetTransactionDetails` does not include note-data, so a
/// transaction read from that API commits no name here.
pub fn committed_names(_details: &TransactionDetails) -> Vec<String> {
    Vec::new()
}

/// Public v2 details publish no committed name, so an empty list means the
/// registration's own name stands. A list that is present must be exactly
/// that one name.
pub fn name_accepted(names: &[String], name: &str) -> bool {
    names.is_empty() || name_committed(names, name)
}

pub fn name_committed(names: &[String], name: &str) -> bool {
    names.len() == 1 && names[0] == name
}

pub fn buried(tip: u64, height: u64, depth: u64) -> bool {
    tip.saturating_sub(height) >= depth
}

/// Who authorized a spend, in the form the registrar compares to `owner`.
///
/// Public v2 inputs publish the spent note's first name, not the wallet
/// address. A registration address is that single-PKH wallet address.
pub fn payers_of(details: &TransactionDetails) -> Vec<String> {
    distinct_labels(
        details
            .inputs
            .iter()
            .map(|input| input.note_name_b58.as_str()),
    )
}

pub fn paid_by(payers: &[String], owner: &str) -> bool {
    let owner = owner.trim();
    if owner.is_empty() {
        return false;
    }
    if payers.iter().any(|payer| payer.trim() == owner) {
        return true;
    }
    let Some(first) = note_first_name(owner) else {
        return false;
    };
    payers.iter().any(|payer| payer.trim() == first)
}

/// The v1 note first-name the public node publishes for a single-PKH address.
fn note_first_name(address: &str) -> Option<String> {
    let hash = nockchain_types::tx_engine::v1::Hash::from_base58(address).ok()?;
    let first = nockchain_types::tx_engine::v1::SpendCondition::simple_pkh(hash)
        .first_name()
        .ok()?;
    Some(first.to_base58())
}

fn distinct_labels<'a>(labels: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut out = Vec::new();
    for label in labels {
        let label = label.trim();
        if label.is_empty() || out.iter().any(|seen| seen == label) {
            continue;
        }
        out.push(label.to_string());
    }
    out
}

/// Names whose payment the node has confirmed. A name stays out of this
/// set while the node has not returned a buried spend.
#[derive(Debug)]
pub struct ServingCheck {
    pub registry: Registry,
    pub verified: HashSet<String>,
}

/// Check each log line against an observed spend, then replay it.
///
/// `observed` is what any Nockchain node reported for that tx id. A line
/// whose chain sum is below the logged amount is a forged payment, even
/// when the atoms would have satisfied the kernel.
pub fn verify_log(
    lines: &[LogLine],
    observed: &HashMap<String, ChainSpend>,
    tip: u64,
    depth: u64,
) -> Result<Registry, VerifyFault> {
    inspect_log(lines, observed, tip, depth, true).map(|check| check.registry)
}

/// Same walk as [`verify_log`], except a spend the node has not returned
/// leaves that name unverified instead of failing the log.
pub fn inspect_serving(
    lines: &[LogLine],
    observed: &HashMap<String, ChainSpend>,
    tip: u64,
    depth: u64,
) -> Result<ServingCheck, VerifyFault> {
    inspect_log(lines, observed, tip, depth, false)
}

fn inspect_log(
    lines: &[LogLine],
    observed: &HashMap<String, ChainSpend>,
    tip: u64,
    depth: u64,
    strict: bool,
) -> Result<ServingCheck, VerifyFault> {
    let mut registry = Registry::empty();
    let mut nonces = std::collections::HashSet::new();
    let mut verified = HashSet::new();
    for (index, line) in lines.iter().enumerate() {
        match line.kind_name() {
            "gift" => {
                check_gift(index, line, &mut nonces)?;
                verified.insert(line.name.clone());
            }
            "retarget" => check_retarget(index, line, &registry, &mut nonces)?,
            "register" => {
                if line.chain_exempt() {
                    verified.insert(line.name.clone());
                } else {
                    match check_register_spend(index, line, observed, tip, depth) {
                        Ok(()) => {
                            verified.insert(line.name.clone());
                        }
                        Err(err) if !strict && err.node_behind() => {}
                        Err(err) => return Err(err),
                    }
                }
            }
            other => {
                return Err(VerifyFault::Kind {
                    index,
                    kind: other.to_string(),
                });
            }
        }
        if line.parent_root != registry.root_str() {
            return Err(VerifyFault::Parent { index });
        }
        let next = crate::log::apply_line(&registry, line)
            .map_err(|reject| VerifyFault::Reject { index, reject })?;
        if next.root_str() != line.child_root {
            return Err(VerifyFault::Child { index });
        }
        registry = next;
    }
    Ok(ServingCheck { registry, verified })
}

/// Confirm one logged registration against the spend a node returned.
pub fn confirm_register(
    index: usize,
    line: &LogLine,
    observed: &HashMap<String, ChainSpend>,
    tip: u64,
    depth: u64,
) -> Result<(), VerifyFault> {
    check_register_spend(index, line, observed, tip, depth)
}

fn check_register_spend(
    index: usize,
    line: &LogLine,
    observed: &HashMap<String, ChainSpend>,
    tip: u64,
    depth: u64,
) -> Result<(), VerifyFault> {
    let spend = observed.get(&line.tx_id).ok_or_else(|| VerifyFault::Missing {
        index,
        tx_id: line.tx_id.clone(),
    })?;
    let Some(height) = spend.block_height else {
        return Err(VerifyFault::NotInBlock {
            index,
            tx_id: line.tx_id.clone(),
        });
    };
    if !buried(tip, height, depth) {
        return Err(VerifyFault::NotFinal {
            index,
            tx_id: line.tx_id.clone(),
        });
    }
    if !line.legacy {
        if !name_accepted(&spend.names, &line.name) {
            return Err(VerifyFault::NameNotCommitted {
                index,
                name: line.name.clone(),
            });
        }
        if !paid_by(&spend.payers, &line.owner) {
            return Err(VerifyFault::NotFromOwner {
                index,
                owner: line.owner.clone(),
            });
        }
    }
    if spend.amount < line.amount {
        return Err(VerifyFault::ChainUnderpaid {
            index,
            logged: line.amount,
            on_chain: spend.amount,
        });
    }
    Ok(())
}

fn check_gift(
    index: usize,
    line: &LogLine,
    nonces: &mut std::collections::HashSet<String>,
) -> Result<(), VerifyFault> {
    remember_nonce(index, line, nonces)?;
    let Some(signature) = &line.signature else {
        return Err(VerifyFault::BadGift {
            index,
            reason: "missing signature".into(),
        });
    };
    let message = crate::sign::payload("gift", &line.nonce, &line.name, &line.owner);
    crate::sign::verify(
        &line.public_key,
        signature,
        &message,
        crate::registry::TREASURY,
    )
    .map_err(|err| VerifyFault::BadGift {
        index,
        reason: err.to_string(),
    })
}

fn check_retarget(
    index: usize,
    line: &LogLine,
    registry: &Registry,
    nonces: &mut std::collections::HashSet<String>,
) -> Result<(), VerifyFault> {
    remember_nonce(index, line, nonces)?;
    let Some(entry) = registry.lookup(&line.name) else {
        return Err(VerifyFault::BadRetarget {
            index,
            reason: "name is not registered".into(),
        });
    };
    if entry.owner != line.owner {
        return Err(VerifyFault::BadRetarget {
            index,
            reason: "signer is not the owner".into(),
        });
    }
    let Some(signature) = &line.signature else {
        return Err(VerifyFault::BadRetarget {
            index,
            reason: "missing signature".into(),
        });
    };
    let message = crate::sign::payload("set-address", &line.nonce, &line.name, line.resolution());
    crate::sign::verify(&line.public_key, signature, &message, &entry.owner).map_err(|err| {
        VerifyFault::BadRetarget {
            index,
            reason: err.to_string(),
        }
    })
}

fn remember_nonce(
    index: usize,
    line: &LogLine,
    nonces: &mut std::collections::HashSet<String>,
) -> Result<(), VerifyFault> {
    if line.nonce.trim().is_empty() {
        return Err(if line.kind_name() == "gift" {
            VerifyFault::BadGift {
                index,
                reason: "missing nonce".into(),
            }
        } else {
            VerifyFault::BadRetarget {
                index,
                reason: "missing nonce".into(),
            }
        });
    }
    if !nonces.insert(line.nonce.clone()) {
        return Err(VerifyFault::ReusedNonce {
            index,
            nonce: line.nonce.clone(),
        });
    }
    Ok(())
}

pub fn nicks(value: u64) -> Nicks {
    Nicks { value }
}

#[cfg(test)]
mod tests {
    use nockapp_grpc::pb::public::v2::TransactionInput;

    use super::*;
    use crate::registry::TREASURY;

    fn output(name: &str, value: u64) -> TransactionOutput {
        TransactionOutput {
            note_name_b58: name.to_string(),
            amount_required: Some(AmountRequired::Amount(nicks(value))),
            ..TransactionOutput::default()
        }
    }

    fn spend(amount: u64, names: &[&str]) -> ChainSpend {
        ChainSpend {
            tx_id: "tx1".into(),
            amount,
            block_height: Some(10),
            payers: vec!["alice".into()],
            names: names.iter().map(|name| (*name).to_string()).collect(),
        }
    }

    #[test]
    fn sums_the_lock_root_and_ignores_the_address_spelling() {
        let details = TransactionDetails {
            outputs: vec![
                output(TREASURY, 10),
                output(TREASURY_LOCK_ROOT, 20),
                output("someone-else", 100),
            ],
            ..TransactionDetails::default()
        };
        assert_eq!(sum_treasury_outputs(&details), 20);
    }

    #[test]
    fn public_details_do_not_carry_a_committed_name() {
        let details = TransactionDetails {
            outputs: vec![output(TREASURY_LOCK_ROOT, 10), output("someone-else", 10)],
            ..TransactionDetails::default()
        };
        assert!(committed_names(&details).is_empty());
        assert!(name_accepted(&[], "ab.nock"));
        assert!(!name_committed(&[], "ab.nock"));
    }

    #[test]
    fn ten_blocks_is_buried() {
        assert!(buried(20, 10, FINALITY_DEPTH));
        assert!(!buried(19, 10, FINALITY_DEPTH));
    }

    #[test]
    fn forged_amount_fails_even_when_the_kernel_would_accept() {
        let line = LogLine {
            parent_root: Registry::empty().root_str(),
            name: "ab.nock".into(),
            owner: "alice".into(),
            tx_id: "tx1".into(),
            amount: 327_680_000,
            treasury: TREASURY.into(),
            child_root: "ignored-until-the-chain-check-passes".into(),
            ..LogLine::default()
        };
        let mut observed = HashMap::new();
        observed.insert("tx1".into(), spend(0, &["ab.nock"]));
        let err = verify_log(std::slice::from_ref(&line), &observed, 100, FINALITY_DEPTH).unwrap_err();
        assert!(matches!(err, VerifyFault::ChainUnderpaid { .. }));
    }

    #[test]
    fn a_stranger_is_not_an_input_note() {
        let details = TransactionDetails {
            inputs: vec![
                TransactionInput {
                    note_name_b58: "alice-note".into(),
                    ..TransactionInput::default()
                },
                TransactionInput {
                    note_name_b58: "  ".into(),
                    ..TransactionInput::default()
                },
                TransactionInput {
                    note_name_b58: "alice-note".into(),
                    ..TransactionInput::default()
                },
            ],
            ..TransactionDetails::default()
        };
        let payers = payers_of(&details);
        assert_eq!(payers, vec!["alice-note".to_string()]);
        assert!(paid_by(&payers, "alice-note"));
        assert!(!paid_by(&payers, "mallory"));
    }

    #[test]
    fn a_spend_is_from_the_input_note() {
        let details = TransactionDetails {
            inputs: vec![
                TransactionInput {
                    note_name_b58: "alice-note".into(),
                    ..TransactionInput::default()
                },
                TransactionInput {
                    note_name_b58: "alice-note".into(),
                    ..TransactionInput::default()
                },
            ],
            ..TransactionDetails::default()
        };
        let payers = payers_of(&details);
        assert_eq!(payers, vec!["alice-note".to_string()]);
        assert!(paid_by(&payers, " alice-note "));
        assert!(!paid_by(&payers, "mallory"));
    }

    #[test]
    fn a_wallet_address_matches_the_note_it_spent() {
        let address = "8s29XUK8Do7QWt2MHfPdd1gDSta6db4c3bQrxP1YdJNfXpL3WPzTT5";
        let note = "9vXqzHoeNn6RvZVrrs2SJuCAMmaWYcAn6YoF7ch7ALEt3KbCjtLuoC4";
        let other = "3zxKWhhd8HY9pT2ZCZNUSEz2XWwSk15P2sD3atnnnxRtHa2Ta1H4jRy";
        assert!(paid_by(&[note.into()], address));
        assert!(paid_by(&[note.into()], note));
        assert!(!paid_by(&[note.into()], other));
        assert!(!paid_by(&["mallory".into()], address));
    }

    #[test]
    fn a_v1_output_named_by_its_first_name_pays_the_treasury() {
        let first = "9vXqzHoeNn6RvZVrrs2SJuCAMmaWYcAn6YoF7ch7ALEt3KbCjtLuoC4";
        let details = TransactionDetails {
            outputs: vec![output(first, 33_885_635)],
            ..TransactionDetails::default()
        };
        assert_eq!(sum_treasury_outputs(&details), 33_885_635);
        assert!(output_pays_treasury(&output(TREASURY_LOCK_ROOT, 1)));
        assert!(!output_pays_treasury(&output(TREASURY, 1)));
    }

    #[test]
    fn a_published_line_from_the_wrong_owner_fails_before_replay() {
        let line = LogLine {
            parent_root: Registry::empty().root_str(),
            name: "ab.nock".into(),
            owner: "mallory".into(),
            tx_id: "tx1".into(),
            amount: 327_680_000,
            treasury: TREASURY.into(),
            child_root: Registry::empty().root_str(),
            ..LogLine::default()
        };
        let mut observed = HashMap::new();
        observed.insert("tx1".into(), spend(327_680_000, &["ab.nock"]));
        let err = verify_log(std::slice::from_ref(&line), &observed, 100, FINALITY_DEPTH).unwrap_err();
        assert!(matches!(err, VerifyFault::NotFromOwner { .. }));
    }

    #[test]
    fn an_unburied_line_fails_before_replay() {
        let line = LogLine {
            parent_root: Registry::empty().root_str(),
            name: "ab.nock".into(),
            owner: "alice".into(),
            tx_id: "tx1".into(),
            amount: 327_680_000,
            treasury: TREASURY.into(),
            child_root: Registry::empty().root_str(),
            ..LogLine::default()
        };
        let mut observed = HashMap::new();
        observed.insert("tx1".into(), spend(327_680_000, &["ab.nock"]));
        let err = verify_log(std::slice::from_ref(&line), &observed, 19, FINALITY_DEPTH).unwrap_err();
        assert!(matches!(err, VerifyFault::NotFinal { .. }));
    }

    #[test]
    fn a_line_whose_name_the_spend_does_not_commit_fails() {
        let line = LogLine {
            parent_root: Registry::empty().root_str(),
            name: "ab.nock".into(),
            owner: "alice".into(),
            tx_id: "tx1".into(),
            amount: 327_680_000,
            treasury: TREASURY.into(),
            child_root: Registry::empty().root_str(),
            ..LogLine::default()
        };
        let mut observed = HashMap::new();
        observed.insert("tx1".into(), spend(327_680_000, &["other.nock"]));
        let err = verify_log(std::slice::from_ref(&line), &observed, 100, FINALITY_DEPTH).unwrap_err();
        assert!(matches!(err, VerifyFault::NameNotCommitted { .. }));
    }
}
