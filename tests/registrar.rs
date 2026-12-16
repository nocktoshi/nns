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

fn post(body: Value) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri("/register")
        .header("content-type", "application/json")
        .body(Body::from(serde_json::to_vec(&body).unwrap()))
        .unwrap()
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
            spend("tx1", SHORT, Some(50), &["alice"], "ab.nock"),
            spend("tx2", MID, Some(50), &["bob"], "abcde.nock"),
            spend("tx3", SHORT, Some(50), &["carol"], "ab.nock"),
        ],
    )
}

#[tokio::test]
async fn unpaid_and_unfinal_requests_do_not_change_the_registry() {
    let dir = tempfile::tempdir().unwrap();
    let unpaid = app(
        dir.path(),
        ChainView::scripted(100, [spend("tx1", SHORT - 1, Some(50), &["alice"], "ab.nock")]),
    )
    .await;
    let (status, body) = call(
        unpaid,
        post(json!({"name": "ab.nock", "owner": "alice", "tx_id": "tx1"})),
    )
    .await;
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED);
    assert_eq!(body["error"], "underpaid");
    assert_eq!(body["amount"], SHORT - 1);

    let pending = app(
        dir.path(),
        ChainView::scripted(100, [spend("tx1", SHORT, None, &["alice"], "ab.nock")]),
    )
    .await;
    let (status, body) = call(
        pending,
        post(json!({"name": "ab.nock", "owner": "alice", "tx_id": "tx1"})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"], "payment is not in a block");

    let young = app(
        dir.path(),
        ChainView::scripted(59, [spend("tx1", SHORT, Some(50), &["alice"], "ab.nock")]),
    )
    .await;
    let (status, body) = call(
        young,
        post(json!({"name": "ab.nock", "owner": "alice", "tx_id": "tx1"})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"], "payment is not final");

    let missing = app(dir.path(), ChainView::scripted(100, [])).await;
    let (status, body) = call(
        missing,
        post(json!({"name": "ab.nock", "owner": "alice", "tx_id": "tx1"})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"], "payment not found");

    let closed = app(dir.path(), ChainView::closed()).await;
    let (status, _) = call(
        closed,
        post(json!({"name": "ab.nock", "owner": "alice", "tx_id": "tx1"})),
    )
    .await;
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

    let (status, body) = call(
        router.clone(),
        post(json!({"name": "ab.nock", "owner": "alice", "tx_id": "tx1"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["root"], "4988141286923142043");
    assert_eq!(body["tx_id"], "tx1");
    assert_eq!(body["fee"], SHORT);

    let (status, body) = call(
        router.clone(),
        post(json!({"name": "abcde.nock", "owner": "bob", "tx_id": "tx2"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["root"], "14075092516201836365");

    let (status, stolen) = call(
        router.clone(),
        post(json!({"name": "abcd.nock", "owner": "carol", "tx_id": "tx1"})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(stolen["error"], "payment does not commit this name");

    let (status, reused) = call(
        router.clone(),
        post(json!({"name": "ab.nock", "owner": "alice", "tx_id": "tx1"})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(reused["error"], "payment reused");

    let (status, taken) = call(
        router.clone(),
        post(json!({"name": "ab.nock", "owner": "carol", "tx_id": "tx3"})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(taken["error"], "name taken");

    let (status, owner) = call(router.clone(), get("/resolve/ab.nock")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(owner["owner"], "alice");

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
    assert_eq!(entry.owner, "bob");
    assert_eq!(rebooted.root().unwrap(), "14075092516201836365");

    let published = rebooted.lines().unwrap();
    let mut observed = HashMap::new();
    observed.insert(
        "tx1".into(),
        spend("tx1", SHORT, Some(50), &["alice"], "ab.nock"),
    );
    observed.insert(
        "tx2".into(),
        spend("tx2", MID, Some(50), &["bob"], "abcde.nock"),
    );
    let checked = fee::verify_log(&published, &observed, 100, fee::FINALITY_DEPTH).unwrap();
    assert_eq!(checked.root_str(), "14075092516201836365");

    observed.insert("tx1".into(), spend("tx1", 0, Some(50), &["alice"], "ab.nock"));
    let fault = fee::verify_log(&published, &observed, 100, fee::FINALITY_DEPTH).unwrap_err();
    assert!(matches!(fault, VerifyFault::ChainUnderpaid { .. }));

    observed.insert(
        "tx1".into(),
        spend("tx1", SHORT, Some(50), &["mallory"], "ab.nock"),
    );
    let fault = fee::verify_log(&published, &observed, 100, fee::FINALITY_DEPTH).unwrap_err();
    assert!(matches!(fault, VerifyFault::NotFromOwner { .. }));
}

#[tokio::test]
async fn a_stranger_cannot_claim_a_paid_transaction() {
    let dir = tempfile::tempdir().unwrap();
    let router = app(
        dir.path(),
        ChainView::scripted(100, [spend("tx1", SHORT, Some(50), &["alice"], "ab.nock")]),
    )
    .await;
    let (status, body) = call(
        router.clone(),
        post(json!({"name": "ab.nock", "owner": "mallory", "tx_id": "tx1"})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"], "payment is not from the owner");

    let (status, missing) = call(router.clone(), get("/resolve/ab.nock")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(missing["error"], "name not registered");

    let (status, body) = call(
        router,
        post(json!({"name": "ab.nock", "owner": "alice", "tx_id": "tx1"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["owner"], "alice");
    assert_eq!(body["root"], "4988141286923142043");
}

#[tokio::test]
async fn empty_owner_and_bad_name_never_reach_the_chain() {
    let dir = tempfile::tempdir().unwrap();
    let router = app(dir.path(), ChainView::closed()).await;
    let (status, body) = call(
        router.clone(),
        post(json!({"name": "ab.nock", "owner": "  ", "tx_id": "tx1"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "owner is empty");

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
    let (status, _) = call(
        router.clone(),
        post(json!({"name": "ab.nock", "owner": "alice", "tx_id": "tx1"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    chain.revise("tx1", 0, Some(50));
    state.reconcile().await.unwrap();

    let (status, body) = call(router, get("/resolve/ab.nock")).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(body["error"].as_str().unwrap().contains("chain paid 0"));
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
    let (status, _) = call(
        router,
        post(json!({"name": "ab.nock", "owner": "alice", "tx_id": "tx1"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    match AppState::boot(
        path,
        ChainView::scripted(100, [spend("tx1", 0, Some(50), &["alice"], "ab.nock")]),
        fee::FINALITY_DEPTH,
    )
    .await
    {
        Err(err) => assert!(err.to_string().contains("chain paid 0"), "{err}"),
        Ok(_) => panic!("a log the chain rejects must not boot"),
    }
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
