#![cfg(test)]

use axum::body::Body;
use axum::http::{Request, StatusCode};
use crate::api;
use crate::chain::ChainView;
use crate::fee::{self, ChainSpend};
use crate::log::{self, LogLine};
use crate::registry::TREASURY;
use crate::sign::{self, Signature};
use crate::state::AppState;
use serde_json::{json, Value};
use tower::ServiceExt;

const SHORT: u64 = 327_680_000;
const RECIPIENT: &str = "bbbb11111111111111111111111111111111111111111111111111";
const OTHER: &str = "cccc11111111111111111111111111111111111111111111111111";

fn owner_key() -> [u8; 32] {
    sign::test_key(11)
}

fn stranger_key() -> [u8; 32] {
    sign::test_key(13)
}

fn owner_address() -> String {
    let (public_key, _) = sign::sign_with_key(&owner_key(), "probe");
    sign::address_of(&public_key).unwrap()
}

fn sign_payload(key: &[u8; 32], kind: &str, nonce: &str, name: &str, address: &str) -> (String, Signature) {
    sign::sign_with_key(key, &sign::payload(kind, nonce, name, address))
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

fn get(path: &str) -> Request<Body> {
    Request::builder()
        .uri(path)
        .body(Body::empty())
        .unwrap()
}

async fn register_owned(router: axum::Router, name: &str, owner: &str) {
    let (status, _) = call(
        router.clone(),
        post_json("/register", json!({"name": name, "address": owner})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(
        router,
        post_json("/verify", json!({"name": name, "address": owner})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn a_non_treasury_signature_cannot_gift() {
    let dir = tempfile::tempdir().unwrap();
    let router = app(dir.path(), ChainView::closed()).await;
    let (public_key, signature) = sign_payload(&stranger_key(), "gift", "n1", "gift.nock", RECIPIENT);
    let (status, body) = call(
        router.clone(),
        post_json(
            "/gift",
            json!({
                "name": "gift.nock",
                "address": RECIPIENT,
                "publicKey": public_key,
                "signature": signature,
                "nonce": "n1",
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "public key is not the treasury");
    let (status, body) = call(router, get("/resolve?name=gift.nock")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], "Name not registered");
}

#[tokio::test]
async fn the_owner_can_retarget_and_a_stranger_cannot() {
    let dir = tempfile::tempdir().unwrap();
    let owner = owner_address();
    let chain = ChainView::scripted(
        100,
        [ChainSpend {
            tx_id: "tx-own".into(),
            amount: SHORT,
            block_height: Some(50),
            payers: vec![owner.clone()],
            names: vec!["ab.nock".into()],
        }],
    );
    let log_path = log::default_path(dir.path());
    let state = AppState::boot(log_path.clone(), chain.clone(), fee::FINALITY_DEPTH)
        .await
        .unwrap();
    let router = api::router(state);
    register_owned(router.clone(), "ab.nock", &owner).await;

    let (status, resolved) = call(router.clone(), get("/resolve?name=ab.nock")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(resolved["address"], owner);
    assert_eq!(resolved["owner"], owner);

    let (public_key, signature) = sign_payload(&stranger_key(), "set-address", "n-bad", "ab.nock", RECIPIENT);
    let stranger = sign::address_of(&public_key).unwrap();
    let (status, body) = call(
        router.clone(),
        post_json(
            "/set-address",
            json!({
                "name": "ab.nock",
                "address": RECIPIENT,
                "owner": stranger,
                "publicKey": public_key,
                "signature": signature,
                "nonce": "n-bad",
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"], "caller is not the owner");

    let (public_key, signature) = sign_payload(&owner_key(), "set-address", "n-ok", "ab.nock", RECIPIENT);
    let (status, body) = call(
        router.clone(),
        post_json(
            "/set-address",
            json!({
                "name": "ab.nock",
                "address": RECIPIENT,
                "owner": owner,
                "publicKey": public_key,
                "signature": signature,
                "nonce": "n-ok",
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["owner"], owner);
    assert_eq!(body["address"], RECIPIENT);

    let (status, resolved) = call(router.clone(), get("/resolve?name=ab.nock")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(resolved["address"], RECIPIENT);
    assert_eq!(resolved["owner"], owner);

    let (status, search) = call(
        router.clone(),
        get(&format!("/search?address={owner}")),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(search["verified"][0]["name"], "ab.nock");
    assert_eq!(search["verified"][0]["address"], owner);
    assert_eq!(search["verified"][0]["resolved"], RECIPIENT);

    let (status, reverse) = call(
        router.clone(),
        get(&format!("/resolve?address={RECIPIENT}")),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(reverse["name"], "ab.nock");

    let (public_key, signature) = sign_payload(&owner_key(), "set-address", "n-ok", "ab.nock", OTHER);
    let (status, reused) = call(
        router,
        post_json(
            "/set-address",
            json!({
                "name": "ab.nock",
                "address": OTHER,
                "owner": owner,
                "publicKey": public_key,
                "signature": signature,
                "nonce": "n-ok",
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(reused["error"], "nonce reused");

    let rebooted = AppState::boot(log_path, chain, fee::FINALITY_DEPTH)
        .await
        .unwrap();
    let entry = rebooted.lookup("ab.nock").unwrap().unwrap();
    assert_eq!(entry.owner, owner);
    assert_eq!(entry.address, RECIPIENT);
}

#[tokio::test]
async fn verify_log_rejects_a_gift_that_is_not_from_the_treasury() {
    let (public_key, signature) = sign_payload(&stranger_key(), "gift", "n-gift", "gift.nock", RECIPIENT);
    let line = LogLine {
        parent_root: crate::registry::Registry::empty().root_str(),
        name: "gift.nock".into(),
        owner: RECIPIENT.into(),
        treasury: TREASURY.into(),
        child_root: "0".into(),
        kind: "gift".into(),
        address: RECIPIENT.into(),
        public_key,
        signature: Some(signature),
        nonce: "n-gift".into(),
        ..LogLine::default()
    };
    let err = fee::verify_log(&[line], &std::collections::HashMap::new(), 0, 10).unwrap_err();
    assert!(matches!(err, fee::VerifyFault::BadGift { .. }));
}
