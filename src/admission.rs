//! Chain admission of a registration proof.
//!
//! Nockchain does not admit a NockApp proof. This module records the rule
//! that would retire the registrar, and reports that the rule is absent.
//! The registrar stays the source of truth for name order until `available`
//! is true, which this build does not set.

use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct Admission {
    pub available: bool,
    pub reason: &'static str,
    pub trigger: &'static str,
    pub fee: &'static str,
}

pub fn status() -> Admission {
    Admission {
        available: false,
        reason: "Nockchain does not admit a NockApp registration proof.",
        trigger: "A block rule that stores one NNS root and rejects a proof whose parent root is not that root.",
        fee: "The admitted call transfers fee(name) to the treasury under stage-3 value conservation, and the owner authorizes that call. Until a call can move value, the proof shows tx-id in the stage-1 committed balance paying the treasury at least fee(name), and shows that the owner signed that spend. A reused tx-id fails because the parent root already consumed it.",
    }
}
