//! What one Nockchain node reports about a spend.
//!
//! The kernel never calls this. The registrar calls it before a poke, and
//! `verify_file` calls it again so a published log line can be checked by
//! anyone with a node.

use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::time::Instant;

use nockapp_grpc::pb::common::v1::{Base58Hash, PageRequest};
use nockapp_grpc::pb::public::v2::nockchain_block_service_client::NockchainBlockServiceClient;
use nockapp_grpc::pb::public::v2::{
    get_blocks_response, get_transaction_details_response, GetBlocksRequest,
    GetTransactionDetailsRequest,
};

use crate::fee::{committed_names, payers_of, sum_treasury_outputs, ChainSpend};
use crate::log::{self, LogLine};
use crate::registry::Registry;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Observed {
    pub spend: ChainSpend,
    pub tip: u64,
}

#[derive(Clone, Debug)]
pub struct Loaded {
    pub spends: HashMap<String, ChainSpend>,
    pub tip: u64,
}

#[derive(Clone, Debug)]
#[allow(private_interfaces)]
pub enum ChainView {
    Closed,
    Rpc {
        endpoint: String,
        gate: Arc<RpcGate>,
    },
    Scripted {
        spends: Arc<Mutex<HashMap<String, ChainSpend>>>,
        tip: Arc<Mutex<u64>>,
    },
}

/// `rpc.nockchain.net` accepts about 10 calls, then answers 429 for about
/// 11 seconds. Stay under that burst, and share the budget between a
/// payment check and the log recheck.
const RPC_WINDOW: Duration = Duration::from_secs(12);
const RPC_BUDGET: usize = 8;
const RPC_COOLDOWN: Duration = Duration::from_secs(12);

#[derive(Debug)]
pub(crate) struct RpcGate {
    budget: tokio::sync::Mutex<RpcBudget>,
}

#[derive(Debug)]
struct RpcBudget {
    recent: VecDeque<Instant>,
    cooldown_until: Option<Instant>,
}

impl RpcGate {
    fn new() -> Self {
        Self {
            budget: tokio::sync::Mutex::new(RpcBudget {
                recent: VecDeque::new(),
                cooldown_until: None,
            }),
        }
    }

    async fn acquire(&self) {
        loop {
            let wait = {
                let mut budget = self.budget.lock().await;
                let now = Instant::now();
                if let Some(until) = budget.cooldown_until {
                    if now < until {
                        Some(until.saturating_duration_since(now))
                    } else {
                        budget.cooldown_until = None;
                        None
                    }
                } else {
                    None
                }
            };
            if let Some(wait) = wait {
                tokio::time::sleep(wait).await;
                continue;
            }
            let wait = {
                let mut budget = self.budget.lock().await;
                let now = Instant::now();
                while budget
                    .recent
                    .front()
                    .is_some_and(|seen| now.saturating_duration_since(*seen) >= RPC_WINDOW)
                {
                    budget.recent.pop_front();
                }
                if budget.recent.len() >= RPC_BUDGET {
                    let oldest = *budget.recent.front().expect("budget window");
                    Some(RPC_WINDOW.saturating_sub(now.saturating_duration_since(oldest)))
                } else {
                    budget.recent.push_back(now);
                    None
                }
            };
            match wait {
                Some(wait) if !wait.is_zero() => tokio::time::sleep(wait).await,
                Some(_) => tokio::task::yield_now().await,
                None => return,
            }
        }
    }

    async fn note_rate_limit(&self) {
        let mut budget = self.budget.lock().await;
        budget.cooldown_until = Some(Instant::now() + RPC_COOLDOWN);
    }
}

#[derive(Debug)]
pub enum ObserveError {
    NotFound,
    Unavailable(String),
}

impl std::fmt::Display for ObserveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound => write!(f, "transaction not found"),
            Self::Unavailable(msg) => write!(f, "{msg}"),
        }
    }
}

impl ChainView {
    pub fn closed() -> Self {
        Self::Closed
    }

    pub fn rpc(endpoint: impl Into<String>) -> Self {
        let endpoint = endpoint.into();
        if endpoint.trim().is_empty() {
            Self::Closed
        } else {
            Self::Rpc {
                endpoint,
                gate: Arc::new(RpcGate::new()),
            }
        }
    }

    pub fn scripted(tip: u64, spends: impl IntoIterator<Item = ChainSpend>) -> Self {
        let spends = spends
            .into_iter()
            .map(|spend| (spend.tx_id.clone(), spend))
            .collect();
        Self::Scripted {
            spends: Arc::new(Mutex::new(spends)),
            tip: Arc::new(Mutex::new(tip)),
        }
    }

    /// Spends whose committed name and payer match. `/verify` passes the
    /// wallet's transaction id when it has one and does not call this.
    /// `min_amount` is the fee in nicks. Newest block first, and the scan
    /// stops at the first spend that covers it.
    pub async fn candidates(
        &self,
        owner: &str,
        name: &str,
        not_before_ms: u64,
        min_amount: u64,
    ) -> Result<Vec<Observed>, ObserveError> {
        match self {
            Self::Closed => Err(ObserveError::Unavailable(
                "chain endpoint is not configured".into(),
            )),
            Self::Scripted { spends, tip } => {
                let spends = spends
                    .lock()
                    .map_err(|_| ObserveError::Unavailable("scripted chain lock poisoned".into()))?;
                let tip = *tip.lock().map_err(|_| {
                    ObserveError::Unavailable("scripted chain lock poisoned".into())
                })?;
                let mut matched: Vec<_> = spends
                    .values()
                    .filter(|spend| {
                        crate::fee::name_accepted(&spend.names, name)
                            && crate::fee::paid_by(&spend.payers, owner)
                    })
                    .cloned()
                    .collect();
                matched.sort_by(newer_first);
                let mut found = Vec::new();
                for spend in matched {
                    if note_candidate(
                        &mut found,
                        Observed {
                            spend,
                            tip,
                        },
                        min_amount,
                    ) {
                        break;
                    }
                }
                Ok(found)
            }
            Self::Rpc { endpoint, gate } => {
                scan_for_payment(endpoint, gate, owner, name, not_before_ms, min_amount).await
            }
        }
    }

    /// Change a scripted spend. A later recheck of an unconfirmed name sees it.
    pub fn revise(&self, tx_id: &str, amount: u64, height: Option<u64>) {
        let Self::Scripted { spends, .. } = self else {
            return;
        };
        let Ok(mut spends) = spends.lock() else {
            return;
        };
        if let Some(spend) = spends.get_mut(tx_id) {
            spend.amount = amount;
            spend.block_height = height;
        }
    }

    pub fn is_closed(&self) -> bool {
        matches!(self, Self::Closed)
    }

    pub async fn observe(&self, tx_id: &str) -> Result<Observed, ObserveError> {
        match self {
            Self::Closed => Err(ObserveError::Unavailable(
                "chain endpoint is not configured".into(),
            )),
            Self::Rpc { endpoint, gate } => observe_rpc(endpoint, gate, tx_id).await,
            Self::Scripted { spends, tip } => {
                let spends = spends
                    .lock()
                    .map_err(|_| ObserveError::Unavailable("scripted chain lock poisoned".into()))?;
                let tip = tip
                    .lock()
                    .map_err(|_| ObserveError::Unavailable("scripted chain lock poisoned".into()))?;
                let spend = spends.get(tx_id).cloned().ok_or(ObserveError::NotFound)?;
                Ok(Observed { spend, tip: *tip })
            }
        }
    }

    /// Load one observation per distinct tx id. A missing transaction is left
    /// out of the map so [`crate::fee::verify_log`] reports it as missing.
    /// A transport failure aborts: the check did not happen. `tip` is the
    /// lowest tip seen, so a buried check cannot use a stale high value.
    pub async fn load_spends(&self, lines: &[LogLine]) -> Result<Loaded, ObserveError> {
        match self {
            Self::Rpc { endpoint, gate } => load_spends_rpc(endpoint, gate, lines).await,
            _ => {
                let mut spends = HashMap::new();
                let mut tip = None;
                for line in lines {
                    if !line.needs_chain() || spends.contains_key(&line.tx_id) {
                        continue;
                    }
                    match self.observe(&line.tx_id).await {
                        Ok(observed) => {
                            tip = Some(tip.map_or(observed.tip, |seen: u64| seen.min(observed.tip)));
                            spends.insert(line.tx_id.clone(), observed.spend);
                        }
                        Err(ObserveError::NotFound) => {}
                        Err(err) => return Err(err),
                    }
                }
                Ok(Loaded {
                    spends,
                    tip: tip.unwrap_or(0),
                })
            }
        }
    }
}

/// Reload `path` from `endpoint` and accept it only when every line is buried
/// and matches the chain.
pub async fn verify_file(
    path: &Path,
    endpoint: &str,
    depth: u64,
) -> Result<Registry, String> {
    let lines = log::load(path).map_err(|err| err.to_string())?;
    let chain = ChainView::rpc(endpoint);
    if chain.is_closed() {
        return Err("chain endpoint is not configured".into());
    }
    let loaded = chain
        .load_spends(&lines)
        .await
        .map_err(|err| err.to_string())?;
    crate::fee::verify_log(&lines, &loaded.spends, loaded.tip, depth).map_err(|err| err.to_string())
}

const SCAN_PAGE: u32 = 25;
/// A verify with no transaction id still has to walk recent transactions.
/// Keep the walk short so one request cannot trip the public node's limit.
const SCAN_TX_CAP: usize = 8;

fn is_rate_limited(err: &tonic::Status) -> bool {
    let message = err.message().to_ascii_lowercase();
    err.code() == tonic::Code::ResourceExhausted
        || message.contains("429")
        || message.contains("too many requests")
        || message.contains("invalid compression flag")
}

const RATE_LIMIT_MESSAGE: &str =
    "the Nockchain node is rate limiting requests; wait a moment and try again";

/// A public node answers HTTP 429 with a body tonic tries to read as gRPC,
/// which surfaces as "invalid compression flag: 101". Wait out the lockout
/// and try again, then say what actually happened.
macro_rules! retry_rpc {
    ($gate:expr, $call:expr) => {{
        let gate = $gate;
        let mut limited = None;
        let mut outcome = None;
        for attempt in 1..=3 {
            gate.acquire().await;
            match $call.await {
                Ok(value) => {
                    outcome = Some(Ok(value));
                    break;
                }
                Err(err) if is_rate_limited(&err) => {
                    gate.note_rate_limit().await;
                    limited = Some(err);
                    if attempt == 3 {
                        break;
                    }
                }
                Err(err) => {
                    outcome = Some(Err(status_error(err)));
                    break;
                }
            }
        }
        match outcome {
            Some(result) => result,
            None => Err(status_error(limited.expect("rate limited"))),
        }
    }};
}

fn status_error(err: tonic::Status) -> ObserveError {
    if err.code() == tonic::Code::NotFound {
        ObserveError::NotFound
    } else if is_rate_limited(&err) {
        ObserveError::Unavailable(RATE_LIMIT_MESSAGE.into())
    } else {
        ObserveError::Unavailable(err.to_string())
    }
}

/// A spend with no block is newer than one in a block. Higher blocks are newer.
fn newer_first(left: &ChainSpend, right: &ChainSpend) -> std::cmp::Ordering {
    match (left.block_height, right.block_height) {
        (None, None) => left.tx_id.cmp(&right.tx_id),
        (None, Some(_)) => std::cmp::Ordering::Less,
        (Some(_), None) => std::cmp::Ordering::Greater,
        (Some(left_height), Some(right_height)) => right_height
            .cmp(&left_height)
            .then_with(|| left.tx_id.cmp(&right.tx_id)),
    }
}

/// Record one payer spend. A zero treasury sum is not a payment. Returns
/// true once the spend covers `min_amount`, which ends the scan.
fn note_candidate(found: &mut Vec<Observed>, observed: Observed, min_amount: u64) -> bool {
    if observed.spend.amount == 0 {
        return false;
    }
    let enough = observed.spend.amount >= min_amount;
    found.push(observed);
    enough
}

/// Walk recent blocks until the reservation time and collect spends that
/// commit `name` from `owner`. `GetBlocks` is newest-first. Returns as soon
/// as one spend covers `min_amount`.
async fn scan_for_payment(
    endpoint: &str,
    gate: &RpcGate,
    owner: &str,
    name: &str,
    not_before_ms: u64,
    min_amount: u64,
) -> Result<Vec<Observed>, ObserveError> {
    let mut client = NockchainBlockServiceClient::connect(endpoint.to_string())
        .await
        .map_err(|err| ObserveError::Unavailable(format!("block service connect failed: {err}")))?;
    let tip = tip_height(&mut client, gate).await?;
    let mut page_token = String::new();
    let mut found = Vec::new();
    let mut checked = 0usize;
    loop {
        let req = GetBlocksRequest {
            page: Some(PageRequest {
                client_page_items_limit: SCAN_PAGE,
                page_token: page_token.clone(),
                ..PageRequest::default()
            }),
        };
        let res = retry_rpc!(gate, client.get_blocks(req.clone()))?.into_inner();
        let blocks = match res.result {
            Some(get_blocks_response::Result::Blocks(blocks)) => blocks,
            Some(get_blocks_response::Result::Error(err)) => {
                return Err(ObserveError::Unavailable(err.message));
            }
            None => return Err(ObserveError::Unavailable("empty GetBlocks response".into())),
        };
        let next = blocks
            .page
            .as_ref()
            .map(|page| page.next_page_token.clone())
            .unwrap_or_default();
        let mut older_than_reservation = false;
        for block in &blocks.blocks {
            let stamp = millis_of(block.timestamp);
            if not_before_ms > 0 && stamp > 0 && stamp < not_before_ms {
                older_than_reservation = true;
                continue;
            }
            for tx in &block.tx_ids {
                if checked >= SCAN_TX_CAP {
                    return Ok(found);
                }
                checked += 1;
                let tx_id = tx.hash.trim();
                if tx_id.is_empty() || found.iter().any(|hit| hit.spend.tx_id == tx_id) {
                    continue;
                }
                let observed = match read_spend(&mut client, gate, tx_id, tip).await {
                    Ok(observed) => observed,
                    Err(ObserveError::NotFound) => continue,
                    Err(err) => return Err(err),
                };
                if crate::fee::name_accepted(&observed.spend.names, name)
                    && crate::fee::paid_by(&observed.spend.payers, owner)
                    && note_candidate(&mut found, observed, min_amount)
                {
                    return Ok(found);
                }
            }
        }
        if older_than_reservation || next.is_empty() || next == page_token {
            break;
        }
        page_token = next;
    }
    Ok(found)
}

fn millis_of(timestamp: u64) -> u64 {
    if timestamp > 0 && timestamp < 10_000_000_000 {
        timestamp.saturating_mul(1000)
    } else {
        timestamp
    }
}

async fn read_spend(
    client: &mut NockchainBlockServiceClient<tonic::transport::Channel>,
    gate: &RpcGate,
    tx_id: &str,
    tip: u64,
) -> Result<Observed, ObserveError> {
    // Details carry the block height, so the scan does not also call
    // GetTransactionBlock for every recent transaction.
    let req = GetTransactionDetailsRequest {
        tx_id: Some(Base58Hash {
            hash: tx_id.to_string(),
        }),
    };
    let res = retry_rpc!(gate, client.get_transaction_details(req.clone()))?.into_inner();
    match res.result {
        Some(get_transaction_details_response::Result::Details(details)) => Ok(Observed {
            spend: ChainSpend {
                tx_id: tx_id.to_string(),
                amount: sum_treasury_outputs(&details),
                block_height: Some(details.height),
                payers: payers_of(&details),
                names: committed_names(&details),
            },
            tip,
        }),
        Some(get_transaction_details_response::Result::Pending(_)) => Ok(Observed {
            spend: ChainSpend {
                tx_id: tx_id.to_string(),
                amount: 0,
                block_height: None,
                payers: Vec::new(),
                names: Vec::new(),
            },
            tip,
        }),
        Some(get_transaction_details_response::Result::Error(err)) => {
            if err.message.to_ascii_lowercase().contains("not found") {
                Err(ObserveError::NotFound)
            } else {
                Err(ObserveError::Unavailable(err.message))
            }
        }
        None => Err(ObserveError::NotFound),
    }
}

async fn observe_rpc(endpoint: &str, gate: &RpcGate, tx_id: &str) -> Result<Observed, ObserveError> {
    let mut client = connect_blocks(endpoint).await?;
    let tip = tip_height(&mut client, gate).await?;
    read_spend(&mut client, gate, tx_id, tip).await
}

async fn load_spends_rpc(
    endpoint: &str,
    gate: &RpcGate,
    lines: &[LogLine],
) -> Result<Loaded, ObserveError> {
    let mut client = connect_blocks(endpoint).await?;
    let tip = tip_height(&mut client, gate).await?;
    let mut spends = HashMap::new();
    for line in lines {
        if !line.needs_chain() || spends.contains_key(&line.tx_id) {
            continue;
        }
        match read_spend(&mut client, gate, &line.tx_id, tip).await {
            Ok(observed) => {
                spends.insert(line.tx_id.clone(), observed.spend);
            }
            Err(ObserveError::NotFound) => {}
            Err(err) => return Err(err),
        }
    }
    Ok(Loaded { spends, tip })
}

async fn connect_blocks(
    endpoint: &str,
) -> Result<NockchainBlockServiceClient<tonic::transport::Channel>, ObserveError> {
    NockchainBlockServiceClient::connect(endpoint.to_string())
        .await
        .map_err(|err| ObserveError::Unavailable(format!("block service connect failed: {err}")))
}

async fn tip_height(
    client: &mut NockchainBlockServiceClient<tonic::transport::Channel>,
    gate: &RpcGate,
) -> Result<u64, ObserveError> {
    let req = GetBlocksRequest {
        page: Some(PageRequest {
            client_page_items_limit: 1,
            page_token: String::new(),
            ..PageRequest::default()
        }),
    };
    let res = retry_rpc!(gate, client.get_blocks(req.clone()))?.into_inner();
    match res.result {
        Some(get_blocks_response::Result::Blocks(blocks)) => Ok(blocks.current_height),
        Some(get_blocks_response::Result::Error(err)) => Err(ObserveError::Unavailable(err.message)),
        None => Err(ObserveError::Unavailable("empty GetBlocks response".into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_429_body_is_a_rate_limit() {
        let err = tonic::Status::internal(
            "protocol error: received message with invalid compression flag: 101 (valid flags are 0 and 1) while receiving response with status: 429 Too Many Requests",
        );
        assert!(is_rate_limited(&err));
        assert!(matches!(
            status_error(err),
            ObserveError::Unavailable(message) if message == RATE_LIMIT_MESSAGE
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn the_ninth_call_waits_for_the_public_window() {
        let gate = Arc::new(RpcGate::new());
        for _ in 0..RPC_BUDGET {
            gate.acquire().await;
        }
        let waiter = tokio::spawn({
            let gate = Arc::clone(&gate);
            async move { gate.acquire().await }
        });
        tokio::time::sleep(RPC_WINDOW - Duration::from_secs(1)).await;
        assert!(!waiter.is_finished());
        tokio::time::sleep(Duration::from_secs(1)).await;
        waiter.await.expect("acquire");
    }

    #[tokio::test(start_paused = true)]
    async fn a_rate_limit_holds_the_next_call_for_the_cooldown() {
        let gate = RpcGate::new();
        gate.note_rate_limit().await;
        let started = tokio::time::Instant::now();
        gate.acquire().await;
        assert!(started.elapsed() >= RPC_COOLDOWN);
    }

    fn spend(tx_id: &str, amount: u64, height: Option<u64>, payer: &str, name: &str) -> ChainSpend {
        ChainSpend {
            tx_id: tx_id.into(),
            amount,
            block_height: height,
            payers: vec![payer.into()],
            names: if name.is_empty() {
                Vec::new()
            } else {
                vec![name.into()]
            },
        }
    }

    #[tokio::test]
    async fn scripted_candidates_stop_at_the_first_covering_spend() {
        let chain = ChainView::scripted(
            100,
            [
                spend("older-enough", 100, Some(10), "alice", ""),
                spend("newest-short", 40, Some(40), "alice", ""),
                spend("enough", 100, Some(30), "alice", ""),
                spend("zero", 0, Some(50), "alice", ""),
                spend("other-payer", 100, Some(90), "bob", ""),
                spend("other-name", 100, Some(80), "alice", "zz.nock"),
            ],
        );
        let found = chain.candidates("alice", "ab.nock", 0, 100).await.unwrap();
        let ids: Vec<_> = found
            .iter()
            .map(|hit| hit.spend.tx_id.as_str())
            .collect();
        assert_eq!(ids, ["newest-short", "enough"]);
    }
}
