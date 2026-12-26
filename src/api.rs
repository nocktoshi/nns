//! HTTP registrar. Reads come from the kernel state. A registration is
//! refused here until the chain lookup says the fee is paid and final.

use axum::extract::{Path, Query, State};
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
        .route("/resolve", get(resolve_query))
        .route("/resolve/:name", get(resolve_path))
        .route("/search", get(search))
        .route("/pending", get(pending))
        .route("/verified", get(verified))
        .route("/fee/:name", get(fee_of))
        .route("/log", get(log_lines))
        .route("/admission", get(admission_status))
        .route("/register", post(register))
        .route("/verify", post(verify))
        .route("/gift", post(gift))
        .route("/set-address", post(set_address))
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
        "fee_check": "the registrar reads the spend, requires the owner to have authorized it, requires the treasury output to commit the name, and rechecks a payment until the node confirms it",
    }))
}

#[derive(Deserialize)]
struct LookupQuery {
    name: Option<String>,
    address: Option<String>,
}

async fn resolve_query(
    State(state): State<SharedState>,
    Query(query): Query<LookupQuery>,
) -> (StatusCode, Json<Value>) {
    let address = blank_to_none(query.address);
    let name = blank_to_none(query.name);
    if let Some(address) = address {
        return resolve_address(&state, &address);
    }
    if let Some(name) = name {
        return resolve_name(&state, &name);
    }
    (
        StatusCode::BAD_REQUEST,
        Json(json!({ "error": "Missing address or name parameter" })),
    )
}

async fn resolve_path(
    State(state): State<SharedState>,
    Path(name): Path<String>,
) -> (StatusCode, Json<Value>) {
    resolve_name(&state, &name)
}

fn resolve_name(state: &AppState, name: &str) -> (StatusCode, Json<Value>) {
    let name = name.trim();
    if registry::stem(name).is_none() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Invalid name format" })),
        );
    }
    match state.lookup(name) {
        Ok(Some(entry)) => match state.chain_ready(name) {
            Ok(true) => (
                StatusCode::OK,
                Json(json!({ "address": entry.address, "owner": entry.owner })),
            ),
            Ok(false) => pending_resolution(name),
            Err(err) => error_response(err),
        },
        Ok(None) => (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "Name not registered" })),
        ),
        Err(err) => error_response(err),
    }
}

fn pending_resolution(name: &str) -> (StatusCode, Json<Value>) {
    (
        StatusCode::OK,
        Json(json!({ "name": name, "status": "pending" })),
    )
}

fn resolve_address(state: &AppState, address: &str) -> (StatusCode, Json<Value>) {
    match oldest_name(state, address) {
        Ok(Some(name)) => (StatusCode::OK, Json(json!({ "name": name }))),
        Ok(None) => match unverified_for_address(state, address) {
            Ok(Some(name)) => pending_resolution(&name),
            Ok(None) => (
                StatusCode::NOT_FOUND,
                Json(json!({ "error": "Address not registered" })),
            ),
            Err(err) => error_response(err),
        },
        Err(err) => error_response(err),
    }
}

fn unverified_for_address(
    state: &AppState,
    address: &str,
) -> Result<Option<String>, RegisterError> {
    let entries = state.entries()?;
    for entry in entries {
        if entry.address == address && !state.chain_ready(&entry.name)? {
            return Ok(Some(entry.name));
        }
    }
    Ok(None)
}

fn oldest_name(state: &AppState, address: &str) -> Result<Option<String>, RegisterError> {
    let entries = state.entries()?;
    for entry in entries {
        if entry.address == address && state.chain_ready(&entry.name)? {
            return Ok(Some(entry.name));
        }
    }
    Ok(None)
}

async fn search(
    State(state): State<SharedState>,
    Query(query): Query<LookupQuery>,
) -> (StatusCode, Json<Value>) {
    let address = blank_to_none(query.address);
    let name = blank_to_none(query.name);
    if let Some(address) = address {
        return search_address(&state, &address);
    }
    if let Some(name) = name {
        return search_name(&state, &name);
    }
    (
        StatusCode::BAD_REQUEST,
        Json(json!({ "error": "Missing search parameter" })),
    )
}

fn search_name(state: &AppState, raw: &str) -> (StatusCode, Json<Value>) {
    let name = canonical_search_name(raw);
    let price = registry::price_nock(&name);
    let lines = match state.lines() {
        Ok(lines) => lines,
        Err(err) => return error_response(err),
    };
    match state.lookup(&name) {
        Ok(Some(entry)) => {
            let registered_at = lines
                .iter()
                .find(|line| line.name == name && line.kind_name() != "retarget")
                .map(|line| line.registered_at)
                .unwrap_or(0);
            let ready = match state.chain_ready(&name) {
                Ok(ready) => ready,
                Err(err) => return error_response(err),
            };
            if !ready {
                return (
                    StatusCode::OK,
                    Json(json!({
                        "name": name,
                        "price": price,
                        "status": "pending",
                        "owner": entry.owner,
                        "registeredAt": registered_at,
                    })),
                );
            }
            return (
                StatusCode::OK,
                Json(json!({
                    "name": name,
                    "price": price,
                    "status": "registered",
                    "owner": entry.owner,
                    "address": entry.address,
                    "registeredAt": registered_at,
                })),
            );
        }
        Ok(None) => {}
        Err(err) => return error_response(err),
    }
    let pending = match state.pending_rows() {
        Ok(rows) => rows,
        Err(err) => return error_response(err),
    };
    if let Some(row) = pending.iter().find(|row| row.name == name) {
        return (
            StatusCode::OK,
            Json(json!({
                "name": name,
                "price": price,
                "status": "pending",
                "owner": row.address,
                "registeredAt": row.timestamp,
            })),
        );
    }
    (
        StatusCode::OK,
        Json(json!({
            "name": name,
            "price": price,
            "status": "available",
            "owner": null,
            "registeredAt": null,
        })),
    )
}

fn search_address(state: &AppState, address: &str) -> (StatusCode, Json<Value>) {
    let lines = match state.lines() {
        Ok(lines) => lines,
        Err(err) => return error_response(err),
    };
    let pending = match state.pending_rows() {
        Ok(rows) => rows,
        Err(err) => return error_response(err),
    };
    let entries = match state.entries() {
        Ok(entries) => entries,
        Err(err) => return error_response(err),
    };
    let mut verified = Vec::new();
    let mut waiting: Vec<_> = pending
        .into_iter()
        .filter(|row| row.address == address)
        .map(|row| pending_json(&row))
        .collect();
    for entry in entries.into_iter().filter(|entry| entry.owner == address) {
        let ready = match state.chain_ready(&entry.name) {
            Ok(ready) => ready,
            Err(err) => return error_response(err),
        };
        let line = lines
            .iter()
            .find(|line| line.name == entry.name && line.kind_name() != "retarget");
        if ready {
            verified.push(verified_entry_json(&entry, line));
        } else {
            waiting.push(unverified_json(&entry, line));
        }
    }
    verified.sort_by(|left, right| {
        right["timestamp"]
            .as_u64()
            .unwrap_or(0)
            .cmp(&left["timestamp"].as_u64().unwrap_or(0))
    });
    waiting.sort_by(|left, right| {
        right["timestamp"]
            .as_u64()
            .unwrap_or(0)
            .cmp(&left["timestamp"].as_u64().unwrap_or(0))
    });
    (
        StatusCode::OK,
        Json(json!({
            "address": address,
            "pending": waiting,
            "verified": verified,
        })),
    )
}

async fn pending(State(state): State<SharedState>) -> (StatusCode, Json<Value>) {
    let lines = match state.lines() {
        Ok(lines) => lines,
        Err(err) => return error_response(err),
    };
    let entries = match state.entries() {
        Ok(entries) => entries,
        Err(err) => return error_response(err),
    };
    match state.pending_rows() {
        Ok(rows) => {
            let mut out: Vec<Value> = rows.iter().map(pending_json).collect();
            for entry in entries {
                match state.chain_ready(&entry.name) {
                    Ok(true) => {}
                    Ok(false) => {
                        let line = lines.iter().find(|line| {
                            line.name == entry.name && line.kind_name() != "retarget"
                        });
                        out.push(unverified_json(&entry, line));
                    }
                    Err(err) => return error_response(err),
                }
            }
            out.sort_by(|left, right| {
                right["timestamp"]
                    .as_u64()
                    .unwrap_or(0)
                    .cmp(&left["timestamp"].as_u64().unwrap_or(0))
            });
            (StatusCode::OK, Json(Value::Array(out)))
        }
        Err(err) => error_response(err),
    }
}

async fn verified(State(state): State<SharedState>) -> (StatusCode, Json<Value>) {
    let lines = match state.lines() {
        Ok(lines) => lines,
        Err(err) => return error_response(err),
    };
    match state.entries() {
        Ok(entries) => {
            let mut rows = Vec::new();
            for entry in entries {
                match state.chain_ready(&entry.name) {
                    Ok(true) => {
                        let line = lines.iter().find(|line| {
                            line.name == entry.name && line.kind_name() != "retarget"
                        });
                        rows.push(verified_entry_json(&entry, line));
                    }
                    Ok(false) => {}
                    Err(err) => return error_response(err),
                }
            }
            rows.sort_by(|left, right| {
                right["timestamp"]
                    .as_u64()
                    .unwrap_or(0)
                    .cmp(&left["timestamp"].as_u64().unwrap_or(0))
            });
            (StatusCode::OK, Json(Value::Array(rows)))
        }
        Err(err) => error_response(err),
    }
}

fn pending_json(row: &crate::pending::Pending) -> Value {
    json!({
        "address": row.address,
        "name": row.name,
        "status": "pending",
        "timestamp": row.timestamp,
    })
}

fn unverified_json(entry: &crate::registry::Entry, line: Option<&crate::log::LogLine>) -> Value {
    json!({
        "address": entry.owner,
        "name": entry.name,
        "status": "pending",
        "timestamp": line.map(|line| line.registered_at).unwrap_or(0),
    })
}

fn verified_entry_json(entry: &crate::registry::Entry, line: Option<&crate::log::LogLine>) -> Value {
    let timestamp = line.map(|line| line.registered_at).unwrap_or(0);
    let mut value = json!({
        "address": entry.owner,
        "owner": entry.owner,
        "resolved": entry.address,
        "name": entry.name,
        "status": "registered",
        "timestamp": timestamp,
        "date": date_millis(timestamp),
    });
    if let Some(tx) = line.and_then(|line| line.display_tx()) {
        value["txHash"] = json!(tx);
    }
    value
}

fn canonical_search_name(raw: &str) -> String {
    let name = raw.trim();
    if name.len() >= 5 && name.to_ascii_lowercase().ends_with(".nock") {
        name.to_string()
    } else {
        format!("{name}.nock")
    }
}

fn blank_to_none(value: Option<String>) -> Option<String> {
    value.and_then(|text| {
        let text = text.trim();
        if text.is_empty() {
            None
        } else {
            Some(text.to_string())
        }
    })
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
    address: Option<String>,
    name: Option<String>,
    #[serde(rename = "txHash")]
    tx_hash: Option<String>,
}

async fn register(
    State(state): State<SharedState>,
    body: Result<Json<RegisterBody>, axum::extract::rejection::JsonRejection>,
) -> (StatusCode, Json<Value>) {
    let Ok(Json(body)) = body else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Missing address or name" })),
        );
    };
    let (Some(address), Some(name)) = (body.address, body.name) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Missing address or name" })),
        );
    };
    match state.reserve(&address, &name) {
        Ok(row) => {
            let mut value = json!({
                "address": row.address,
                "name": row.name,
                "status": "pending",
            });
            if !row.fresh {
                value["timestamp"] = json!(row.timestamp);
            }
            (StatusCode::OK, Json(value))
        }
        Err(err) => error_response(err),
    }
}

async fn verify(
    State(state): State<SharedState>,
    body: Result<Json<RegisterBody>, axum::extract::rejection::JsonRejection>,
) -> (StatusCode, Json<Value>) {
    let Ok(Json(body)) = body else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "No pending registration found" })),
        );
    };
    let (Some(address), Some(name)) = (body.address, body.name) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "No pending registration found" })),
        );
    };
    match state
        .verify(&address, &name, body.tx_hash.as_deref())
        .await {
        Ok(row) => (
            StatusCode::OK,
            Json(json!({
                "message": "Registration successful!",
                "registration": {
                    "address": row.owner,
                    "name": row.name,
                    "status": "registered",
                    "timestamp": row.registered_at,
                    "date": date_millis(row.registered_at),
                    "txHash": row.tx_id,
                }
            })),
        ),
        Err(err) => error_response(err),
    }
}

#[derive(Deserialize)]
struct GiftBody {
    name: Option<String>,
    address: Option<String>,
    #[serde(rename = "publicKey")]
    public_key: Option<String>,
    signature: Option<crate::sign::Signature>,
    nonce: Option<String>,
}

async fn gift(
    State(state): State<SharedState>,
    body: Result<Json<GiftBody>, axum::extract::rejection::JsonRejection>,
) -> (StatusCode, Json<Value>) {
    let Ok(Json(body)) = body else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Missing gift fields" })),
        );
    };
    let (Some(name), Some(address), Some(public_key), Some(signature), Some(nonce)) = (
        body.name,
        body.address,
        body.public_key,
        body.signature,
        body.nonce,
    ) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Missing gift fields" })),
        );
    };
    match state.gift(&name, &address, &public_key, &signature, &nonce) {
        Ok(entry) => (
            StatusCode::OK,
            Json(json!({
                "name": entry.name,
                "owner": entry.owner,
                "address": entry.address,
                "status": "registered",
            })),
        ),
        Err(err) => error_response(err),
    }
}

#[derive(Deserialize)]
struct SetAddressBody {
    name: Option<String>,
    address: Option<String>,
    owner: Option<String>,
    #[serde(rename = "publicKey")]
    public_key: Option<String>,
    signature: Option<crate::sign::Signature>,
    nonce: Option<String>,
}

async fn set_address(
    State(state): State<SharedState>,
    body: Result<Json<SetAddressBody>, axum::extract::rejection::JsonRejection>,
) -> (StatusCode, Json<Value>) {
    let Ok(Json(body)) = body else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Missing address fields" })),
        );
    };
    let (Some(name), Some(address), Some(owner), Some(public_key), Some(signature), Some(nonce)) = (
        body.name,
        body.address,
        body.owner,
        body.public_key,
        body.signature,
        body.nonce,
    ) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Missing address fields" })),
        );
    };
    match state.set_address(&name, &address, &owner, &public_key, &signature, &nonce) {
        Ok(entry) => (
            StatusCode::OK,
            Json(json!({
                "name": entry.name,
                "owner": entry.owner,
                "address": entry.address,
            })),
        ),
        Err(err) => error_response(err),
    }
}

fn error_response(err: RegisterError) -> (StatusCode, Json<Value>) {
    match err {
        RegisterError::BadRequest(msg) => {
            (StatusCode::BAD_REQUEST, Json(json!({ "error": msg })))
        }
        RegisterError::Underpaid { fee, amount } => (
            StatusCode::PAYMENT_REQUIRED,
            Json(json!({ "error": "underpaid", "fee": fee, "amount": amount })),
        ),
        RegisterError::Conflict(msg) => (StatusCode::CONFLICT, Json(json!({ "error": msg }))),
        RegisterError::Unavailable(msg) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": msg })),
        ),
        RegisterError::Store(msg) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": msg })),
        ),
    }
}

/// Howard Hinnant's civil_from_days, days since Unix epoch.
fn date_millis(ms: u64) -> String {
    let secs = ms / 1000;
    let millis = ms % 1000;
    let days = (secs / 86_400) as i64;
    let tod = secs % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{hour:02}:{min:02}:{sec:02}.{millis:03}Z",
        hour = tod / 3600,
        min = (tod % 3600) / 60,
        sec = tod % 60,
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn formats_unix_millis_as_utc() {
        assert_eq!(
            super::date_millis(1_766_260_309_000),
            "2025-12-20T19:51:49.000Z"
        );
    }
}

fn civil_from_days(days: i64) -> (i32, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    (year as i32, month as u32, day as u32)
}
