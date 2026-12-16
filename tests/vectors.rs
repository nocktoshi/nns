//! Golden vectors. `spec/vectors.json` is the oracle. Execution is the
//! jammed kernel behind `nns::registry`.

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

/// The vectors above run the jam. This only locks the source the jam was
/// built from: empty stems fail before the byte scan, and apply rejects
/// in the frozen order.
#[test]
fn jock_sources_keep_the_reject_order() {
    let root = env!("CARGO_MANIFEST_DIR");
    let name = fs::read_to_string(format!("{root}/jock/name.jock")).unwrap();
    let registry = fs::read_to_string(format!("{root}/jock/registry.jock")).unwrap();
    let kernel = fs::read_to_string(format!("{root}/jock/kernel.jock")).unwrap();
    for needle in ["327680000", "32768000", "6553600"] {
        assert!(name.contains(needle), "{needle} missing from name.jock");
    }
    for needle in ["n >= 97", "n <= 122", "n >= 48", "n <= 57", "if n <= 5", "stem > 64"] {
        assert!(name.contains(needle), "{needle} missing from name.jock");
    }
    let empty_stem = name.find("if n <= 5").unwrap();
    let scan = name.find("stem-ok(name.bytes()").unwrap();
    assert!(
        empty_stem < scan,
        "an empty stem must be rejected before stem-ok"
    );
    assert!(registry.contains(TREASURY));
    assert!(registry.contains("hoon.mul(hoon.mix(h, b)"));
    let apply = registry.split("func apply").nth(1).unwrap();
    let valid = apply.find("not name.valid-name").unwrap();
    let treasury = apply.find("pay.treasury").unwrap();
    let amount = apply.find("pay.amount < name.fee").unwrap();
    let spent = apply.find("spent-has").unwrap();
    let taken = apply.find("name-has").unwrap();
    assert!(valid < treasury && treasury < amount && amount < spent && spent < taken);
    assert!(kernel.contains("registry.apply("));
}
