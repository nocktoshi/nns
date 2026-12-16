//! HTTP registrar. Reads come from the kernel state. A registration is
//! refused here until the chain lookup says the fee is paid and final.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use tower_http::cors::CorsLayer;

use crate::admission;
use crate::registry::{self, TREASURY};
use crate::state::{AppState, RegisterError, SharedState};

pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/status", get(status))
        .route("/resolve/:name", get(resolve))
        .route("/fee/:name", get(fee_of))
        .route("/log", get(log_lines))
        .route("/admission", get(admission_status))
        .route("/register", post(register))
        .layer(CorsLayer::permissive())
        .with_state(state)
}

pub async fn serve(
    state: SharedState,
    port: u16,
    bind: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let addr = format!("{bind}:{port}");
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    println!("  ℕℕ𝕊 registrar listening on http://{addr}");
    axum::serve(listener, router(state)).await?;
    Ok(())
}

async fn health() -> Json<Value> {
    Json(json!({ "status": "ok" }))
}

async fn status(State(state): State<SharedState>) -> (StatusCode, Json<Value>) {
    if let Some(reason) = halted(&state) {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": reason })),
        );
    }
    match status_body(&state) {
        Ok(body) => (StatusCode::OK, Json(body)),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err })),
        ),
    }
}

fn status_body(state: &AppState) -> Result<Value, String> {
    let admission = admission::status();
    Ok(json!({
        "service": "registrar",
        "root": state.root().map_err(|e| format!("{e:?}"))?,
        "size": state.len().map_err(|e| format!("{e:?}"))?,
        "log_length": state.log_len().map_err(|e| format!("{e:?}"))?,
        "finality_depth": state.finality_depth(),
        "treasury": TREASURY,
        "admission": admission.available,
        "fee_check": "the registrar reads the spend, requires the owner to have authorized it, requires the treasury output to commit the name, and rechecks the log against a Nockchain node",
    }))
}

async fn resolve(
    State(state): State<SharedState>,
    Path(name): Path<String>,
) -> (StatusCode, Json<Value>) {
    match state.lookup(&name) {
        Ok(Some(entry)) => (
            StatusCode::OK,
            Json(json!({
                "name": entry.name,
                "owner": entry.owner,
                "tx_id": entry.tx_id,
            })),
        ),
        Ok(None) => (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "name not registered" })),
        ),
        Err(RegisterError::Unavailable(msg)) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": msg })),
        ),
        Err(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": "registry lock poisoned" })),
        ),
    }
}

fn halted(state: &AppState) -> Option<String> {
    state.halted().ok().flatten()
}

async fn fee_of(Path(name): Path<String>) -> (StatusCode, Json<Value>) {
    let name = name.trim();
    match registry::fee(name) {
        Some(nicks) => (
            StatusCode::OK,
            Json(json!({ "name": name, "nicks": nicks })),
        ),
        None => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "bad name" })),
        ),
    }
}

async fn log_lines(State(state): State<SharedState>) -> (StatusCode, Json<Value>) {
    match state.lines() {
        Ok(lines) => (StatusCode::OK, Json(json!(lines))),
        Err(RegisterError::Unavailable(msg)) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": msg })),
        ),
        Err(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": "registry lock poisoned" })),
        ),
    }
}

async fn admission_status() -> Json<admission::Admission> {
    Json(admission::status())
}

#[derive(Deserialize)]
struct RegisterBody {
    name: String,
    owner: String,
    tx_id: String,
}

async fn register(
    State(state): State<SharedState>,
    Json(body): Json<RegisterBody>,
) -> (StatusCode, Json<Value>) {
    match state.register(&body.name, &body.owner, &body.tx_id).await {
        Ok(row) => (
            StatusCode::OK,
            Json(json!({
                "name": row.name,
                "owner": row.owner,
                "tx_id": row.tx_id,
                "root": row.root,
                "fee": row.fee,
                "amount": row.amount,
            })),
        ),
        Err(RegisterError::BadRequest(msg)) => {
            (StatusCode::BAD_REQUEST, Json(json!({ "error": msg })))
        }
        Err(RegisterError::Underpaid { fee, amount }) => (
            StatusCode::PAYMENT_REQUIRED,
            Json(json!({ "error": "underpaid", "fee": fee, "amount": amount })),
        ),
        Err(RegisterError::Conflict(msg)) => (StatusCode::CONFLICT, Json(json!({ "error": msg }))),
        Err(RegisterError::Unavailable(msg)) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": msg })),
        ),
        Err(RegisterError::Store(msg)) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": msg })),
        ),
    }
}
