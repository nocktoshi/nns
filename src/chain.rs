//! What one Nockchain node reports about a spend.
//!
//! The kernel never calls this. The registrar calls it before a poke, and
//! `verify_file` calls it again so a published log line can be checked by
//! anyone with a node.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use nockapp_grpc::pb::common::v1::{Base58Hash, PageRequest};
use nockapp_grpc::pb::public::v2::nockchain_block_service_client::NockchainBlockServiceClient;
use nockapp_grpc::pb::public::v2::{
    get_blocks_response, get_transaction_block_response, get_transaction_details_response,
    GetBlocksRequest, GetTransactionBlockRequest, GetTransactionDetailsRequest,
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
pub enum ChainView {
    Closed,
    Rpc { endpoint: String },
    Scripted {
        spends: Arc<Mutex<HashMap<String, ChainSpend>>>,
        tip: Arc<Mutex<u64>>,
    },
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
            Self::Rpc { endpoint }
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

    /// Spends whose committed name and payer match. `/verify` has no tx id;
    /// the registrar finds the fee from the address and the name.
    pub async fn candidates(
        &self,
        owner: &str,
        name: &str,
        not_before_ms: u64,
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
                let mut found = Vec::new();
                for spend in spends.values() {
                    if crate::fee::name_committed(&spend.names, name)
                        && crate::fee::paid_by(&spend.payers, owner)
                    {
                        found.push(Observed {
                            spend: spend.clone(),
                            tip,
                        });
                    }
                }
                Ok(found)
            }
            Self::Rpc { endpoint } => {
                scan_for_payment(endpoint, owner, name, not_before_ms).await
            }
        }
    }

    /// Change a scripted spend. A later [`crate::state::AppState::reconcile`] sees it.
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
            Self::Rpc { endpoint } => observe_rpc(endpoint, tx_id).await,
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
        let mut spends = HashMap::new();
        let mut tip = None;
        for line in lines {
            if line.chain_exempt() || spends.contains_key(&line.tx_id) {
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
const SCAN_TX_CAP: usize = 400;

/// Walk recent blocks until the reservation time and collect spends that
/// commit `name` from `owner`. `GetBlocks` is newest-first.
async fn scan_for_payment(
    endpoint: &str,
    owner: &str,
    name: &str,
    not_before_ms: u64,
) -> Result<Vec<Observed>, ObserveError> {
    let mut client = NockchainBlockServiceClient::connect(endpoint.to_string())
        .await
        .map_err(|err| ObserveError::Unavailable(format!("block service connect failed: {err}")))?;
    let tip = tip_height(&mut client).await?;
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
        let res = client
            .get_blocks(req)
            .await
            .map_err(status_error)?
            .into_inner();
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
                let observed = match read_spend(&mut client, tx_id, tip).await {
                    Ok(observed) => observed,
                    Err(ObserveError::NotFound) => continue,
                    Err(err) => return Err(err),
                };
                if crate::fee::name_committed(&observed.spend.names, name)
                    && crate::fee::paid_by(&observed.spend.payers, owner)
                {
                    found.push(observed);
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
    tx_id: &str,
    tip: u64,
) -> Result<Observed, ObserveError> {
    let height = block_height(client, tx_id).await?;
    let (amount, payers, names) = match height {
        Some(_) => {
            let details = transaction_details(client, tx_id).await?;
            (
                sum_treasury_outputs(&details),
                payers_of(&details),
                committed_names(&details),
            )
        }
        None => (0, Vec::new(), Vec::new()),
    };
    Ok(Observed {
        spend: ChainSpend {
            tx_id: tx_id.to_string(),
            amount,
            block_height: height,
            payers,
            names,
        },
        tip,
    })
}

async fn observe_rpc(endpoint: &str, tx_id: &str) -> Result<Observed, ObserveError> {
    let mut client = NockchainBlockServiceClient::connect(endpoint.to_string())
        .await
        .map_err(|err| ObserveError::Unavailable(format!("block service connect failed: {err}")))?;
    let tip = tip_height(&mut client).await?;
    let block_height = block_height(&mut client, tx_id).await?;
    let (amount, payers, names) = match block_height {
        Some(_) => {
            let details = transaction_details(&mut client, tx_id).await?;
            (
                sum_treasury_outputs(&details),
                payers_of(&details),
                committed_names(&details),
            )
        }
        None => (0, Vec::new(), Vec::new()),
    };
    Ok(Observed {
        spend: ChainSpend {
            tx_id: tx_id.to_string(),
            amount,
            block_height,
            payers,
            names,
        },
        tip,
    })
}

fn status_error(err: tonic::Status) -> ObserveError {
    if err.code() == tonic::Code::NotFound {
        ObserveError::NotFound
    } else {
        ObserveError::Unavailable(err.to_string())
    }
}

async fn tip_height(
    client: &mut NockchainBlockServiceClient<tonic::transport::Channel>,
) -> Result<u64, ObserveError> {
    let req = GetBlocksRequest {
        page: Some(PageRequest {
            client_page_items_limit: 1,
            page_token: String::new(),
            ..PageRequest::default()
        }),
    };
    let res = client
        .get_blocks(req)
        .await
        .map_err(status_error)?
        .into_inner();
    match res.result {
        Some(get_blocks_response::Result::Blocks(blocks)) => Ok(blocks.current_height),
        Some(get_blocks_response::Result::Error(err)) => Err(ObserveError::Unavailable(err.message)),
        None => Err(ObserveError::Unavailable("empty GetBlocks response".into())),
    }
}

async fn block_height(
    client: &mut NockchainBlockServiceClient<tonic::transport::Channel>,
    tx_id: &str,
) -> Result<Option<u64>, ObserveError> {
    let req = GetTransactionBlockRequest {
        tx_id: Some(Base58Hash {
            hash: tx_id.to_string(),
        }),
    };
    let res = client
        .get_transaction_block(req)
        .await
        .map_err(status_error)?
        .into_inner();
    match res.result {
        Some(get_transaction_block_response::Result::Block(block)) => Ok(Some(block.height)),
        Some(get_transaction_block_response::Result::Pending(_)) => Ok(None),
        Some(get_transaction_block_response::Result::Error(err)) => {
            if err.message.to_ascii_lowercase().contains("not found") {
                Err(ObserveError::NotFound)
            } else {
                Err(ObserveError::Unavailable(err.message))
            }
        }
        None => Err(ObserveError::NotFound),
    }
}

async fn transaction_details(
    client: &mut NockchainBlockServiceClient<tonic::transport::Channel>,
    tx_id: &str,
) -> Result<nockapp_grpc::pb::public::v2::TransactionDetails, ObserveError> {
    let req = GetTransactionDetailsRequest {
        tx_id: Some(Base58Hash {
            hash: tx_id.to_string(),
        }),
    };
    let res = client
        .get_transaction_details(req)
        .await
        .map_err(status_error)?
        .into_inner();
    match res.result {
        Some(get_transaction_details_response::Result::Details(details)) => Ok(details),
        Some(get_transaction_details_response::Result::Pending(_)) => Err(ObserveError::Unavailable(
            format!("tx {tx_id} is in a block but its details are still pending"),
        )),
        Some(get_transaction_details_response::Result::Error(err)) => {
            Err(ObserveError::Unavailable(err.message))
        }
        None => Err(ObserveError::Unavailable(format!(
            "empty transaction details for {tx_id}"
        ))),
    }
}
