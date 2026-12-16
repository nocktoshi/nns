//! Fee authenticity outside the kernel.
//!
//! The kernel compares payment atoms. This module is the chain lookup those
//! atoms have to match: which note names count as the treasury, whether the
//! owner authorized the spend, whether a spend is buried, and whether a
//! published log line agrees with a node.

use std::collections::HashMap;

use nockapp_grpc::pb::common::v1::Nicks;
use nockapp_grpc::pb::public::v2::transaction_output::AmountRequired;
use nockapp_grpc::pb::public::v2::{TransactionDetails, TransactionOutput};
use nockchain_types::tx_engine::v1::tx::Lock;
use nockvm::ext::NounExt;
use nockvm::mem::NockStack;
use nockvm::noun::Noun;
use noun_serde::NounDecode;

use crate::log::LogLine;
use crate::registry::{Payment, Registry, Reject};

/// Words for cueing one lock jam. A full Nock stack is gigabytes; a lock noun is small.
const CUE_STACK_WORDS: usize = 1 << 18;

/// Lock-root spelling of [`TREASURY`]. Nockchain note names use this form.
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
        }
    }
}

/// A treasury output is one whose lock hash is [`TREASURY_LOCK_ROOT`].
///
/// When the output carries a `lock` jam, that hash is the check. The note name
/// is accepted only when no lock jam is present, and only when it is the lock
/// root. v1 `GetTransactionDetails` sets the note name to that root. The
/// treasury address is not a note name.
pub fn output_pays_treasury(out: &TransactionOutput) -> bool {
    let jams: Vec<&[u8]> = lock_jams(out);
    if !jams.is_empty() {
        return jams.iter().any(|jam| lock_jam_is_treasury(jam));
    }
    out.note_name_b58.trim() == TREASURY_LOCK_ROOT
}

fn lock_jams(out: &TransactionOutput) -> Vec<&[u8]> {
    out.note_data
        .iter()
        .flat_map(|data| data.entries.iter())
        .filter(|entry| entry.key == "lock")
        .map(|entry| entry.blob.as_slice())
        .collect()
}

fn lock_jam_is_treasury(jam: &[u8]) -> bool {
    if jam.is_empty() {
        return false;
    }
    let mut stack = NockStack::new(CUE_STACK_WORDS, 0);
    let Ok(noun) = Noun::cue_bytes_slice(&mut stack, jam) else {
        return false;
    };
    let space = stack.noun_space();
    let Some(lock) = decode_lock(&noun, &space) else {
        return false;
    };
    lock.hash()
        .ok()
        .is_some_and(|hash| hash.to_base58() == TREASURY_LOCK_ROOT)
}

/// `%lock` note-data values are `jam([%0 lock])`.
fn decode_lock(noun: &Noun, space: &nockvm::noun::NounSpace) -> Option<Lock> {
    if let Ok(cell) = noun.in_space(space).as_cell() {
        if let Ok(tag) = cell.head().as_atom().and_then(|atom| atom.as_u64()) {
            if tag == 0 {
                return Lock::from_noun(&cell.tail().noun(), space).ok();
            }
        }
    }
    Lock::from_noun(noun, space).ok()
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

/// UTF-8 `name` entries on outputs that pay the treasury.
pub fn committed_names(details: &TransactionDetails) -> Vec<String> {
    let mut names = Vec::new();
    for out in details.outputs.iter().filter(|out| output_pays_treasury(out)) {
        let Some(data) = &out.note_data else {
            continue;
        };
        for entry in data.entries.iter().filter(|entry| entry.key == "name") {
            let Ok(text) = std::str::from_utf8(&entry.blob) else {
                continue;
            };
            let text = text.trim();
            if text.is_empty() || names.iter().any(|seen| seen == text) {
                continue;
            }
            names.push(text.to_string());
        }
    }
    names
}

pub fn name_committed(names: &[String], name: &str) -> bool {
    names.len() == 1 && names[0] == name
}

pub fn buried(tip: u64, height: u64, depth: u64) -> bool {
    tip.saturating_sub(height) >= depth
}

/// Who authorized a spend, in the form the registrar compares to `owner`.
///
/// v1 inputs publish the Schnorr pubkey that signed. The owner must be one of
/// those keys. A v0 input publishes no signer; the owner must then be the
/// base58 name of a note the transaction spent. Either way a stranger's
/// string is absent, so they cannot attach their own name to this fee.
pub fn payers_of(details: &TransactionDetails) -> Vec<String> {
    let signers = distinct_labels(details.inputs.iter().flat_map(|input| {
        input
            .signer_pubkey_b58
            .iter()
            .map(String::as_str)
    }));
    if !signers.is_empty() {
        return signers;
    }
    distinct_labels(
        details
            .inputs
            .iter()
            .map(|input| input.note_name_b58.as_str()),
    )
}

pub fn paid_by(payers: &[String], owner: &str) -> bool {
    let owner = owner.trim();
    !owner.is_empty() && payers.iter().any(|payer| payer.trim() == owner)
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
    let mut registry = Registry::empty();
    for (index, line) in lines.iter().enumerate() {
        if line.chain_exempt() {
            if line.parent_root != registry.root_str() {
                return Err(VerifyFault::Parent { index });
            }
            let pay = Payment {
                tx_id: line.tx_id.clone(),
                amount: line.amount,
                treasury: line.treasury.clone(),
            };
            let next = registry
                .apply(&line.name, &line.owner, &pay)
                .map_err(|reject| VerifyFault::Reject { index, reject })?;
            if next.root_str() != line.child_root {
                return Err(VerifyFault::Child { index });
            }
            registry = next;
            continue;
        }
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
            if !name_committed(&spend.names, &line.name) {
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
        if line.parent_root != registry.root_str() {
            return Err(VerifyFault::Parent { index });
        }
        let pay = Payment {
            tx_id: line.tx_id.clone(),
            amount: line.amount,
            treasury: line.treasury.clone(),
        };
        let next = registry
            .apply(&line.name, &line.owner, &pay)
            .map_err(|reject| VerifyFault::Reject { index, reject })?;
        if next.root_str() != line.child_root {
            return Err(VerifyFault::Child { index });
        }
        registry = next;
    }
    Ok(registry)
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
    fn only_the_treasury_output_commits_a_name() {
        let mut treasury = output(TREASURY_LOCK_ROOT, 10);
        treasury.note_data = Some(note_data("name", b"ab.nock"));
        let mut other = output("someone-else", 10);
        other.note_data = Some(note_data("name", b"other.nock"));
        let details = TransactionDetails {
            outputs: vec![other, treasury],
            ..TransactionDetails::default()
        };
        let names = committed_names(&details);
        assert_eq!(names, vec!["ab.nock".to_string()]);
        assert!(name_committed(&names, "ab.nock"));
        assert!(!name_committed(&names, "other.nock"));
    }

    fn note_data(key: &str, blob: &[u8]) -> nockapp_grpc::pb::common::v2::NoteData {
        nockapp_grpc::pb::common::v2::NoteData {
            entries: vec![nockapp_grpc::pb::common::v2::NoteDataEntry {
                key: key.to_string(),
                blob: blob.to_vec(),
            }],
        }
    }

    #[test]
    fn a_lock_jam_counts_when_the_note_name_is_a_petname() {
        let jam = vec![
            89, 192, 131, 91, 67, 199, 5, 16, 80, 123, 31, 31, 56, 206, 21, 110, 12, 208, 107, 149,
            170, 221, 211, 6, 127, 207, 1, 246, 160, 145, 71, 68, 129, 100, 202, 24, 64, 128, 175,
            37, 165, 254, 245, 203, 37, 31, 80, 223, 105, 223, 219, 167, 180, 233, 154, 10,
        ];
        let mut out = output("first~last", 40);
        out.note_data = Some(nockapp_grpc::pb::common::v2::NoteData {
            entries: vec![nockapp_grpc::pb::common::v2::NoteDataEntry {
                key: "lock".into(),
                blob: jam,
            }],
        });
        let details = TransactionDetails {
            outputs: vec![out],
            ..TransactionDetails::default()
        };
        assert_eq!(sum_treasury_outputs(&details), 40);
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
            source_tx: String::new(),
            amount: 327_680_000,
            treasury: TREASURY.into(),
            child_root: "ignored-until-the-chain-check-passes".into(),
            registered_at: 0,
            legacy: false,
        };
        let mut observed = HashMap::new();
        observed.insert("tx1".into(), spend(0, &["ab.nock"]));
        let err = verify_log(std::slice::from_ref(&line), &observed, 100, FINALITY_DEPTH).unwrap_err();
        assert!(matches!(err, VerifyFault::ChainUnderpaid { .. }));
    }

    #[test]
    fn a_stranger_is_not_a_payer_when_a_signer_is_published() {
        let details = TransactionDetails {
            inputs: vec![TransactionInput {
                note_name_b58: "alice-note".into(),
                signer_pubkey_b58: vec!["alice-key".into(), "  ".into(), "alice-key".into()],
                ..TransactionInput::default()
            }],
            ..TransactionDetails::default()
        };
        let payers = payers_of(&details);
        assert_eq!(payers, vec!["alice-key".to_string()]);
        assert!(paid_by(&payers, "alice-key"));
        assert!(!paid_by(&payers, "alice-note"));
        assert!(!paid_by(&payers, "mallory"));
    }

    #[test]
    fn a_v0_spend_is_from_the_input_note_when_no_signer_is_published() {
        let details = TransactionDetails {
            inputs: vec![
                TransactionInput {
                    note_name_b58: "alice-note".into(),
                    signer_pubkey_b58: vec![],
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
    fn a_published_line_from_the_wrong_owner_fails_before_replay() {
        let line = LogLine {
            parent_root: Registry::empty().root_str(),
            name: "ab.nock".into(),
            owner: "mallory".into(),
            tx_id: "tx1".into(),
            source_tx: String::new(),
            amount: 327_680_000,
            treasury: TREASURY.into(),
            child_root: Registry::empty().root_str(),
            registered_at: 0,
            legacy: false,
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
            source_tx: String::new(),
            amount: 327_680_000,
            treasury: TREASURY.into(),
            child_root: Registry::empty().root_str(),
            registered_at: 0,
            legacy: false,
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
            source_tx: String::new(),
            amount: 327_680_000,
            treasury: TREASURY.into(),
            child_root: Registry::empty().root_str(),
            registered_at: 0,
            legacy: false,
        };
        let mut observed = HashMap::new();
        observed.insert("tx1".into(), spend(327_680_000, &["other.nock"]));
        let err = verify_log(std::slice::from_ref(&line), &observed, 100, FINALITY_DEPTH).unwrap_err();
        assert!(matches!(err, VerifyFault::NameNotCommitted { .. }));
    }
}
