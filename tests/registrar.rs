//! The registrar refuses a poke until a buried treasury spend covers the fee,
//! publishes the tx id, and a verifier drops a forged amount.

use std::collections::HashMap;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use nns::api;
use nns::chain::ChainView;
use nns::fee::{self, ChainSpend, VerifyFault};
use nns::log;
use nns::registry::{Registry, TREASURY};
use nns::state::AppState;
use serde_json::{json, Value};
use tower::ServiceExt;

const SHORT: u64 = 327_680_000;
const MID: u64 = 32_768_000;
const ALICE: &str = "aaaa11111111111111111111111111111111111111111111111111";
const BOB: &str = "bbbb11111111111111111111111111111111111111111111111111";
const CAROL: &str = "cccc11111111111111111111111111111111111111111111111111";
const MALLORY: &str = "dddd11111111111111111111111111111111111111111111111111";

fn spend(
    tx_id: &str,
    amount: u64,
    height: Option<u64>,
    payers: &[&str],
    name: &str,
) -> ChainSpend {
    ChainSpend {
        tx_id: tx_id.to_string(),
        amount,
        block_height: height,
        payers: payers.iter().map(|payer| (*payer).to_string()).collect(),
        names: vec![name.to_string()],
    }
}

async fn app(dir: &std::path::Path, chain: ChainView) -> axum::Router {
    let state = AppState::boot(log::default_path(dir), chain, fee::FINALITY_DEPTH)
        .await
        .unwrap();
    api::router(state)
}

async fn call(app: axum::Router, request: Request<Body>) -> (StatusCode, Value) {
    let response = app.oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let value = if bytes.is_empty() {
        json!(null)
    } else {
        serde_json::from_slice(&bytes).unwrap()
    };
    (status, value)
}

fn post_json(path: &str, body: Value) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri(path)
        .header("content-type", "application/json")
        .body(Body::from(serde_json::to_vec(&body).unwrap()))
        .unwrap()
}

fn reserve(name: &str, address: &str) -> Request<Body> {
    post_json("/register", json!({"name": name, "address": address}))
}

fn confirm(name: &str, address: &str) -> Request<Body> {
    post_json("/verify", json!({"name": name, "address": address}))
}

fn confirm_tx(name: &str, address: &str, tx_hash: &str) -> Request<Body> {
    post_json(
        "/verify",
        json!({"name": name, "address": address, "txHash": tx_hash}),
    )
}

async fn finalize(router: axum::Router, name: &str, address: &str) -> (StatusCode, Value) {
    let (status, body) = call(router.clone(), reserve(name, address)).await;
    if status != StatusCode::OK {
        return (status, body);
    }
    call(router, confirm(name, address)).await
}

fn get(path: &str) -> Request<Body> {
    Request::builder()
        .uri(path)
        .body(Body::empty())
        .unwrap()
}

fn paid_chain() -> ChainView {
    ChainView::scripted(
        100,
        [
            spend("tx1", SHORT, Some(50), &[ALICE], "ab.nock"),
            spend("tx2", MID, Some(50), &[BOB], "abcde.nock"),
            spend("tx3", SHORT, Some(50), &[CAROL], "ab.nock"),
        ],
    )
}

#[tokio::test]
async fn unpaid_and_unfinal_requests_do_not_change_the_registry() {
    let dir = tempfile::tempdir().unwrap();
    let unpaid = app(
        dir.path(),
        ChainView::scripted(100, [spend("tx1", SHORT - 1, Some(50), &[ALICE], "ab.nock")]),
    )
    .await;
    let (status, body) = finalize(unpaid, "ab.nock", ALICE).await;
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED);
    assert_eq!(body["error"], "underpaid");
    assert_eq!(body["amount"], SHORT - 1);

    let pending = app(
        dir.path(),
        ChainView::scripted(100, [spend("tx1", SHORT, None, &[ALICE], "ab.nock")]),
    )
    .await;
    let (status, body) = finalize(pending, "ab.nock", ALICE).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"], "payment is not in a block");

    let young = app(
        dir.path(),
        ChainView::scripted(59, [spend("tx1", SHORT, Some(50), &[ALICE], "ab.nock")]),
    )
    .await;
    let (status, body) = finalize(young, "ab.nock", ALICE).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"], "payment is not final");

    let missing = app(dir.path(), ChainView::scripted(100, [])).await;
    let (status, body) = finalize(missing, "ab.nock", ALICE).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "Payment not found");

    let closed = app(dir.path(), ChainView::closed()).await;
    let (status, _) = finalize(closed, "ab.nock", ALICE).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);

    let (status, body) = call(
        app(dir.path(), paid_chain()).await,
        get("/status"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["size"], 0);
    assert_eq!(body["root"], Registry::empty().root_str());
    assert_eq!(body["admission"], false);
}

#[tokio::test]
async fn a_buried_payment_registers_and_a_forged_amount_fails_the_verifier() {
    let dir = tempfile::tempdir().unwrap();
    let log_path = log::default_path(dir.path());
    let state = AppState::boot(log_path.clone(), paid_chain(), fee::FINALITY_DEPTH)
        .await
        .unwrap();
    let router = api::router(state.clone());

    let (status, body) = finalize(router.clone(), "ab.nock", ALICE).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["registration"]["txHash"], "tx1");
    assert_eq!(body["registration"]["address"], ALICE);
    let (status, body) = call(router.clone(), get("/status")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["root"], "14352700382934114736");

    let (status, body) = finalize(router.clone(), "abcde.nock", BOB).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["registration"]["txHash"], "tx2");
    let (status, body) = call(router.clone(), get("/status")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["root"], "5488343046050396076");

    let (status, stolen) = finalize(router.clone(), "abcd.nock", CAROL).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(stolen["error"], "Payment not found");

    let (status, reused) = call(router.clone(), reserve("ab.nock", ALICE)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(reused["error"], "Name already registered");

    let (status, taken) = call(router.clone(), reserve("ab.nock", CAROL)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(taken["error"], "Name already registered");

    let (status, owner) = call(router.clone(), get("/resolve?name=ab.nock")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(owner["address"], ALICE);

    let (status, lines) = call(router.clone(), get("/log")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(lines[0]["tx_id"], "tx1");
    assert_eq!(lines[0]["amount"], SHORT);
    assert_eq!(lines[0]["treasury"], TREASURY);
    assert_eq!(lines[1]["parent_root"], lines[0]["child_root"]);

    let (status, admission) = call(router, get("/admission")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(admission["available"], false);
    assert!(admission["trigger"]
        .as_str()
        .unwrap()
        .contains("parent root"));

    let rebooted = AppState::boot(log_path, ChainView::closed(), fee::FINALITY_DEPTH)
        .await
        .unwrap();
    let entry = rebooted.lookup("abcde.nock").unwrap().unwrap();
    assert_eq!(entry.owner, BOB);
    assert_eq!(rebooted.root().unwrap(), "5488343046050396076");

    let published = rebooted.lines().unwrap();
    let mut observed = HashMap::new();
    observed.insert(
        "tx1".into(),
        spend("tx1", SHORT, Some(50), &[ALICE], "ab.nock"),
    );
    observed.insert(
        "tx2".into(),
        spend("tx2", MID, Some(50), &[BOB], "abcde.nock"),
    );
    let checked = fee::verify_log(&published, &observed, 100, fee::FINALITY_DEPTH).unwrap();
    assert_eq!(checked.root_str(), "5488343046050396076");

    observed.insert("tx1".into(), spend("tx1", 0, Some(50), &[ALICE], "ab.nock"));
    let fault = fee::verify_log(&published, &observed, 100, fee::FINALITY_DEPTH).unwrap_err();
    assert!(matches!(fault, VerifyFault::ChainUnderpaid { .. }));

    observed.insert(
        "tx1".into(),
        spend("tx1", SHORT, Some(50), &[MALLORY], "ab.nock"),
    );
    let fault = fee::verify_log(&published, &observed, 100, fee::FINALITY_DEPTH).unwrap_err();
    assert!(matches!(fault, VerifyFault::NotFromOwner { .. }));
}

#[tokio::test]
async fn a_stranger_cannot_claim_a_paid_transaction() {
    let dir = tempfile::tempdir().unwrap();
    let router = app(
        dir.path(),
        ChainView::scripted(100, [spend("tx1", SHORT, Some(50), &[ALICE], "ab.nock")]),
    )
    .await;
    let (status, body) = call(router.clone(), confirm("ab.nock", MALLORY)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "No pending registration found");

    let (status, body) = finalize(router.clone(), "ab.nock", MALLORY).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "Payment not found");

    let (status, missing) = call(router.clone(), get("/resolve?name=ab.nock")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(missing["error"], "Name not registered");

    let (status, held) = call(router, reserve("ab.nock", ALICE)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(held["address"], MALLORY);
    assert_eq!(held["status"], "pending");
}

#[tokio::test]
async fn empty_owner_and_bad_name_never_reach_the_chain() {
    let dir = tempfile::tempdir().unwrap();
    let router = app(dir.path(), ChainView::closed()).await;
    let (status, body) = call(router.clone(), reserve("ab.nock", "  ")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "Invalid blockchain address");

    let (status, body) = call(router.clone(), get("/fee/ab.nock")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["nicks"], SHORT);

    let (status, body) = call(router, get("/fee/.nock")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "bad name");
}

#[tokio::test]
async fn a_reorg_that_removes_the_fee_stops_the_registrar() {
    let dir = tempfile::tempdir().unwrap();
    let chain = paid_chain();
    let state = AppState::boot(
        log::default_path(dir.path()),
        chain.clone(),
        fee::FINALITY_DEPTH,
    )
    .await
    .unwrap();
    let router = api::router(state.clone());
    let (status, _) = finalize(router.clone(), "ab.nock", ALICE).await;
    assert_eq!(status, StatusCode::OK);

    chain.revise("tx1", 0, Some(50));
    state.reconcile().await.unwrap();

    let (status, body) = call(router, get("/resolve?name=ab.nock")).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(body["error"].as_str().unwrap().contains("chain paid 0"));
}

#[tokio::test]
async fn a_recheck_that_cannot_find_the_spend_keeps_serving() {
    let dir = tempfile::tempdir().unwrap();
    let chain = paid_chain();
    let state = AppState::boot(
        log::default_path(dir.path()),
        chain.clone(),
        fee::FINALITY_DEPTH,
    )
    .await
    .unwrap();
    let router = api::router(state.clone());
    let (status, _) = finalize(router.clone(), "ab.nock", ALICE).await;
    assert_eq!(status, StatusCode::OK);

    chain.revise("tx1", SHORT, None);
    state.reconcile().await.unwrap();

    let (status, body) = call(router.clone(), get("/resolve?name=ab.nock")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], "pending");
    assert!(body.get("address").is_none());

    chain.revise("tx1", SHORT, Some(50));
    state.reconcile().await.unwrap();
    let (status, body) = call(router, get("/resolve?name=ab.nock")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["address"], ALICE);
}

#[tokio::test]
async fn a_node_that_has_not_returned_the_spend_still_boots() {
    let dir = tempfile::tempdir().unwrap();
    let path = log::default_path(dir.path());
    let chain = paid_chain();
    let state = AppState::boot(path.clone(), chain, fee::FINALITY_DEPTH)
        .await
        .unwrap();
    let router = api::router(state);
    let (status, _) = finalize(router, "ab.nock", ALICE).await;
    assert_eq!(status, StatusCode::OK);

    let catching_up = AppState::boot(
        path,
        ChainView::scripted(100, []),
        fee::FINALITY_DEPTH,
    )
    .await
    .expect("a syncing node must still serve the replayed log");
    let entry = catching_up.lookup("ab.nock").unwrap().unwrap();
    assert_eq!(entry.owner, ALICE);
    assert!(!catching_up.chain_ready("ab.nock").unwrap());

    let router = api::router(catching_up);
    let (status, body) = call(router.clone(), get("/resolve?name=ab.nock")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], "pending");
    assert!(body.get("address").is_none());

    let (status, body) = call(router.clone(), get("/search?name=ab.nock")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], "pending");
    assert!(body.get("address").is_none());

    let (status, body) = call(router, get("/verified")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body.as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn a_log_the_chain_rejects_does_not_boot() {
    let dir = tempfile::tempdir().unwrap();
    let path = log::default_path(dir.path());
    let chain = paid_chain();
    let state = AppState::boot(path.clone(), chain, fee::FINALITY_DEPTH)
        .await
        .unwrap();
    let router = api::router(state);
    let (status, _) = finalize(router, "ab.nock", ALICE).await;
    assert_eq!(status, StatusCode::OK);

    match AppState::boot(
        path,
        ChainView::scripted(100, [spend("tx1", 0, Some(50), &[ALICE], "ab.nock")]),
        fee::FINALITY_DEPTH,
    )
    .await
    {
        Err(err) => assert!(err.to_string().contains("chain paid 0"), "{err}"),
        Ok(_) => panic!("a log the chain rejects must not boot"),
    }
}

#[tokio::test]
async fn the_public_resolver_matches_api_nocknames() {
    let dir = tempfile::tempdir().unwrap();
    let router = app(
        dir.path(),
        ChainView::scripted(100, [spend("tx1", SHORT, Some(50), &[ALICE], "ab.nock")]),
    )
    .await;

    let (status, body) = call(router.clone(), get("/resolve")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "Missing address or name parameter");

    let (status, body) = call(router.clone(), get("/resolve?name=Ab.nock")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "Invalid name format");

    let (status, body) = call(router.clone(), get("/search?name=ab")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["name"], "ab.nock");
    assert_eq!(body["price"], 5000);
    assert_eq!(body["status"], "available");
    assert!(body["owner"].is_null());

    let (status, body) = call(router.clone(), get("/search?name=abcdefghij")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["price"], 100);

    let (status, reserved) = call(router.clone(), reserve("ab.nock", ALICE)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(reserved["status"], "pending");
    assert!(reserved.get("timestamp").is_none());

    let (status, again) = call(router.clone(), reserve("ab.nock", BOB)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(again["address"], ALICE);
    assert!(again.get("timestamp").is_some());

    let (status, body) = call(router.clone(), get("/search?name=ab.nock")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], "pending");
    assert_eq!(body["owner"], ALICE);

    let (status, body) = call(router.clone(), get("/pending")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body[0]["name"], "ab.nock");

    let reserved_at = again["timestamp"].as_u64().unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    let (status, body) = finalize(router.clone(), "ab.nock", ALICE).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["message"], "Registration successful!");
    assert_eq!(body["registration"]["txHash"], "tx1");
    assert_eq!(body["registration"]["status"], "registered");
    assert!(body["registration"]["timestamp"].as_u64().unwrap() > reserved_at);

    let (status, body) = call(router.clone(), get("/resolve?name=ab.nock")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["address"], ALICE);

    let (status, body) = call(
        router.clone(),
        get(&format!("/resolve?address={ALICE}")),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["name"], "ab.nock");

    let (status, body) = call(router, get("/verified")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body[0]["txHash"], "tx1");
    assert!(body[0]["date"].as_str().unwrap().ends_with('Z'));
}

#[tokio::test]
async fn one_transaction_registers_one_name() {
    let dir = tempfile::tempdir().unwrap();
    let log_path = log::default_path(dir.path());
    // Public transaction details carry no committed name, so both verifies
    // see this spend. The amount covers two short-name fees.
    let chain = ChainView::scripted(
        100,
        [ChainSpend {
            tx_id: "tx1".into(),
            amount: SHORT * 2,
            block_height: Some(50),
            payers: vec![ALICE.into()],
            names: vec![],
        }],
    );
    let state = AppState::boot(log_path.clone(), chain.clone(), fee::FINALITY_DEPTH)
        .await
        .unwrap();
    let router = api::router(state);

    let (status, first) = finalize(router.clone(), "ab.nock", ALICE).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(first["registration"]["txHash"], "tx1");

    let (status, second) = finalize(router.clone(), "cd.nock", ALICE).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(second["error"], "payment reused");

    let (status, body) = call(router.clone(), get("/resolve?name=ab.nock")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["address"], ALICE);
    let (status, body) = call(router.clone(), get("/resolve?name=cd.nock")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], "Name not registered");
    let (status, body) = call(router, get("/status")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["size"], 1);

    let rebooted = AppState::boot(log_path, chain, fee::FINALITY_DEPTH)
        .await
        .unwrap();
    assert_eq!(
        rebooted.lookup("ab.nock").unwrap().unwrap().owner,
        ALICE
    );
    assert!(rebooted.lookup("cd.nock").unwrap().is_none());
    let router = api::router(rebooted);
    let (status, second) = finalize(router, "cd.nock", ALICE).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(second["error"], "payment reused");
}

#[tokio::test]
async fn a_tx_id_reads_that_payment_and_ignores_the_rest() {
    let dir = tempfile::tempdir().unwrap();
    let router = app(
        dir.path(),
        ChainView::scripted(
            100,
            [
                spend("tx-new", SHORT, Some(80), &[ALICE], "ab.nock"),
                spend("tx-paid", SHORT, Some(50), &[ALICE], "ab.nock"),
                spend("tx-stranger", SHORT, Some(90), &[BOB], "ab.nock"),
            ],
        ),
    )
    .await;

    let (status, reserved) = call(router.clone(), reserve("ab.nock", ALICE)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(reserved["status"], "pending");

    let (status, stranger) = call(
        router.clone(),
        confirm_tx("ab.nock", ALICE, "tx-stranger"),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(stranger["error"], "payment is not from the owner");

    let (status, body) = call(router.clone(), confirm_tx("ab.nock", ALICE, "tx-paid")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["registration"]["txHash"], "tx-paid");
}

#[tokio::test]
async fn a_corrupt_log_refuses_to_boot() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("log.jsonl");
    std::fs::write(&path, "{not json}\n").unwrap();
    match AppState::boot(path, ChainView::closed(), 10).await {
        Err(err) => {
            let text = err.to_string();
            assert!(text.contains("not json"), "{text}");
        }
        Ok(_) => panic!("a corrupt log must not boot"),
    }
}

#[tokio::test]
async fn an_old_log_refuses_to_boot_until_migrate_log() {
    let dir = tempfile::tempdir().unwrap();
    let path = log::default_path(dir.path());
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(
        &path,
        "{\"parent_root\":\"14695981039346656037\",\"name\":\"ab.nock\",\"owner\":\"aaaa11111111111111111111111111111111111111111111111111\",\"tx_id\":\"legacy:ab.nock\",\"amount\":327680000,\"treasury\":\"8s29XUK8Do7QWt2MHfPdd1gDSta6db4c3bQrxP1YdJNfXpL3WPzTT5\",\"child_root\":\"4988141286923142043\",\"legacy\":true}\n",
    )
    .unwrap();
    match AppState::boot(path.clone(), ChainView::closed(), fee::FINALITY_DEPTH).await {
        Err(err) => {
            let text = err.to_string();
            assert!(text.contains("migrate-log"), "{text}");
        }
        Ok(_) => panic!("an old root must not boot"),
    }
    log::migrate(&path).unwrap();
    let booted = AppState::boot(path, ChainView::closed(), fee::FINALITY_DEPTH)
        .await
        .unwrap();
    let entry = booted.lookup("ab.nock").unwrap().unwrap();
    assert_eq!(entry.owner, ALICE);
    assert_eq!(entry.address, ALICE);
}
