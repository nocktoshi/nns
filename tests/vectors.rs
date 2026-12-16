//! Golden vectors. `spec/vectors.json` is the oracle. The Jock sources are
//! checked for the same fee constants. Execution is `nns::registry`, the
//! reading of `jock/registry.jock` until `jockc` can emit a jam.

use std::fs;

use nns::registry::{Payment, Registry, TREASURY};
use serde::Deserialize;

#[derive(Deserialize)]
struct Vectors {
    treasury: String,
    empty_root: String,
    fees: Vec<FeeCase>,
    scripts: Vec<Script>,
}

#[derive(Deserialize)]
struct FeeCase {
    name: String,
    nicks: Option<u64>,
}

#[derive(Deserialize)]
struct Script {
    id: String,
    steps: Vec<Step>,
}

#[derive(Deserialize)]
struct Step {
    name: String,
    owner: String,
    tx_id: String,
    amount: u64,
    treasury: String,
    result: String,
    root: Option<String>,
}

#[test]
fn spec_vectors_match_the_registry() {
    let path = format!("{}/spec/vectors.json", env!("CARGO_MANIFEST_DIR"));
    let doc: Vectors = serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
    assert_eq!(doc.treasury, TREASURY);
    assert_eq!(Registry::empty().root_str(), doc.empty_root);

    for case in &doc.fees {
        assert_eq!(
            nns::registry::fee(&case.name),
            case.nicks,
            "fee({})",
            case.name
        );
    }

    for script in &doc.scripts {
        let mut registry = Registry::empty();
        for step in &script.steps {
            let pay = Payment {
                tx_id: step.tx_id.clone(),
                amount: step.amount,
                treasury: step.treasury.clone(),
            };
            match registry.apply(&step.name, &step.owner, &pay) {
                Ok(next) => {
                    assert_eq!(step.result, "inserted", "{}", script.id);
                    assert_eq!(next.root_str(), step.root.clone().unwrap(), "{}", script.id);
                    registry = next;
                }
                Err(reject) => {
                    assert_eq!(reject.as_str(), step.result, "{}", script.id);
                    assert!(step.root.is_none(), "{}", script.id);
                }
            }
        }
    }
}

/// `jockc` is not in this tree, so this locks the source instead of running it.
/// The guards below are the ones a substring check of the fee numerals would miss.
#[test]
fn jock_sources_match_the_rust_reading() {
    let root = env!("CARGO_MANIFEST_DIR");
    let name = fs::read_to_string(format!("{root}/jock/name.jock")).unwrap();
    let registry = fs::read_to_string(format!("{root}/jock/registry.jock")).unwrap();
    let kernel = fs::read_to_string(format!("{root}/jock/kernel.jock")).unwrap();
    for needle in ["327680000", "32768000", "6553600"] {
        assert!(name.contains(needle), "{needle} missing from name.jock");
    }
    for needle in ["b >= 97", "b <= 122", "b >= 48", "b <= 57", "if n <= 5", "stem > 64"] {
        assert!(name.contains(needle), "{needle} missing from name.jock");
    }
    let empty_stem = name.find("if n <= 5").unwrap();
    let scan = name.find("stem_ok(name.bytes()").unwrap();
    assert!(
        empty_stem < scan,
        "an empty stem must be rejected before stem_ok"
    );
    assert!(registry.contains(TREASURY));
    assert!(registry.contains("hoon.mul(hoon.mix(h, b)"));
    let apply = registry.split("func apply").nth(1).unwrap();
    let valid = apply.find("not valid_name").unwrap();
    let treasury = apply.find("pay.treasury").unwrap();
    let amount = apply.find("pay.amount < fee").unwrap();
    let spent = apply.find("spent_has").unwrap();
    let taken = apply.find("name_has").unwrap();
    assert!(valid < treasury && treasury < amount && amount < spent && spent < taken);
    assert!(kernel.contains("apply("));
}
