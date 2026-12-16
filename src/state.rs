//! Registrar state. One lock covers the registry and the log so two
//! registrations cannot pass each other. The chain lookup happens before
//! that lock is taken.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crate::chain::{ChainView, ObserveError};
use crate::fee::{self, buried};
use crate::log::{self, LogLine, ReplayError};
use crate::registry::{self, Entry, Payment, Reject, TREASURY};

#[derive(Debug)]
pub enum BootError {
    Replay(ReplayError),
    Chain(String),
}

impl std::fmt::Display for BootError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Replay(err) => write!(f, "{err}"),
            Self::Chain(err) => write!(f, "{err}"),
        }
    }
}

pub struct AppState {
    inner: Mutex<Inner>,
    chain: ChainView,
    finality_depth: u64,
}

struct Inner {
    registry: crate::registry::Registry,
    lines: Vec<LogLine>,
    log_path: PathBuf,
    /// Set when the log no longer matches the chain. Reads and writes stop.
    halt: Option<String>,
}

pub type SharedState = Arc<AppState>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Registered {
    pub name: String,
    pub owner: String,
    pub tx_id: String,
    pub root: String,
    pub fee: u64,
    pub amount: u64,
}

#[derive(Debug)]
pub enum RegisterError {
    BadRequest(&'static str),
    Underpaid { fee: u64, amount: u64 },
    Conflict(&'static str),
    Unavailable(String),
    Store(String),
}

impl AppState {
    pub async fn boot(
        log_path: PathBuf,
        chain: ChainView,
        finality_depth: u64,
    ) -> Result<SharedState, BootError> {
        let lines = log::load(&log_path).map_err(BootError::Replay)?;
        let registry = log::replay(&lines).map_err(BootError::Replay)?;
        if !chain.is_closed() {
            let loaded = chain
                .load_spends(&lines)
                .await
                .map_err(|err| BootError::Chain(err.to_string()))?;
            fee::verify_log(&lines, &loaded.spends, loaded.tip, finality_depth)
                .map_err(|err| BootError::Chain(err.to_string()))?;
        }
        Ok(Arc::new(Self {
            inner: Mutex::new(Inner {
                registry,
                lines,
                log_path,
                halt: None,
            }),
            chain,
            finality_depth,
        }))
    }

    /// Reload the log's transactions. A chain that disagrees with a line
    /// stops the registrar. A transport failure leaves the previous halt bit
    /// alone. A matching chain clears a halt left by an earlier reorg.
    pub async fn reconcile(&self) -> Result<(), String> {
        if self.chain.is_closed() {
            return Ok(());
        }
        let (lines, marker) = {
            let inner = self
                .inner
                .lock()
                .map_err(|_| "registry lock poisoned".to_string())?;
            let marker = inner.lines.last().map(|line| line.child_root.clone());
            (inner.lines.clone(), marker)
        };
        let loaded = self
            .chain
            .load_spends(&lines)
            .await
            .map_err(|err| err.to_string())?;
        let verified = fee::verify_log(&lines, &loaded.spends, loaded.tip, self.finality_depth);
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| "registry lock poisoned".to_string())?;
        let current = inner.lines.last().map(|line| line.child_root.clone());
        if current != marker {
            return Ok(());
        }
        inner.halt = verified.err().map(|err| err.to_string());
        Ok(())
    }

    pub fn finality_depth(&self) -> u64 {
        self.finality_depth
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Inner>, RegisterError> {
        self.inner
            .lock()
            .map_err(|_| RegisterError::Store("registry lock poisoned".into()))
    }

    pub fn root(&self) -> Result<String, RegisterError> {
        Ok(self.lock()?.registry.root_str())
    }

    pub fn len(&self) -> Result<usize, RegisterError> {
        Ok(self.lock()?.registry.entries.len())
    }

    pub fn log_len(&self) -> Result<usize, RegisterError> {
        Ok(self.lock()?.lines.len())
    }

    pub fn lines(&self) -> Result<Vec<LogLine>, RegisterError> {
        let inner = self.lock()?;
        if let Some(reason) = &inner.halt {
            return Err(RegisterError::Unavailable(reason.clone()));
        }
        Ok(inner.lines.clone())
    }

    pub fn halted(&self) -> Result<Option<String>, RegisterError> {
        Ok(self.lock()?.halt.clone())
    }

    fn unavailable(&self) -> Result<(), RegisterError> {
        if let Some(reason) = self.halted()? {
            return Err(RegisterError::Unavailable(reason));
        }
        Ok(())
    }

    pub fn lookup(&self, name: &str) -> Result<Option<Entry>, RegisterError> {
        self.unavailable()?;
        Ok(self.lock()?.registry.lookup(name.trim()).cloned())
    }

    /// Accept a registration only after a confirmed treasury spend covers the fee
    /// and the owner is one of the identities that authorized that spend.
    /// The kernel sees the chain sum and the pinned treasury address.
    pub async fn register(
        &self,
        name: &str,
        owner: &str,
        tx_id: &str,
    ) -> Result<Registered, RegisterError> {
        self.unavailable()?;
        let name = name.trim();
        let owner = owner.trim();
        let tx_id = tx_id.trim();
        if owner.is_empty() {
            return Err(RegisterError::BadRequest("owner is empty"));
        }
        if tx_id.is_empty() {
            return Err(RegisterError::BadRequest("tx_id is empty"));
        }
        let due = registry::fee(name).ok_or(RegisterError::BadRequest("bad name"))?;
        if self.chain.is_closed() {
            return Err(RegisterError::Unavailable(
                "chain endpoint is not configured".into(),
            ));
        }
        let observed = match self.chain.observe(tx_id).await {
            Ok(observed) => observed,
            Err(ObserveError::NotFound) => {
                return Err(RegisterError::Conflict("payment not found"));
            }
            Err(ObserveError::Unavailable(msg)) => {
                return Err(RegisterError::Unavailable(msg));
            }
        };
        let Some(height) = observed.spend.block_height else {
            return Err(RegisterError::Conflict("payment is not in a block"));
        };
        if !buried(observed.tip, height, self.finality_depth) {
            return Err(RegisterError::Conflict("payment is not final"));
        }
        if !fee::name_committed(&observed.spend.names, name) {
            return Err(RegisterError::Conflict(
                "payment does not commit this name",
            ));
        }
        if !fee::paid_by(&observed.spend.payers, owner) {
            return Err(RegisterError::Conflict("payment is not from the owner"));
        }
        if observed.spend.amount < due {
            return Err(RegisterError::Underpaid {
                fee: due,
                amount: observed.spend.amount,
            });
        }

        let mut inner = self.lock()?;
        if let Some(reason) = inner.halt.clone() {
            return Err(RegisterError::Unavailable(reason));
        }
        let parent = inner.registry.root_str();
        let pay = Payment {
            tx_id: tx_id.to_string(),
            amount: observed.spend.amount,
            treasury: TREASURY.to_string(),
        };
        let next = match inner.registry.apply(name, owner, &pay) {
            Ok(next) => next,
            Err(Reject::NameTaken) => return Err(RegisterError::Conflict("name taken")),
            Err(Reject::PaymentReused) => {
                return Err(RegisterError::Conflict("payment reused"));
            }
            Err(Reject::Underpaid) => {
                return Err(RegisterError::Underpaid {
                    fee: due,
                    amount: observed.spend.amount,
                });
            }
            Err(other) => return Err(RegisterError::Store(other.as_str().into())),
        };
        let line = LogLine {
            parent_root: parent,
            name: name.to_string(),
            owner: owner.to_string(),
            tx_id: tx_id.to_string(),
            amount: observed.spend.amount,
            treasury: TREASURY.to_string(),
            child_root: next.root_str(),
        };
        log::append(&inner.log_path, &line)
            .map_err(|err| RegisterError::Store(err.to_string()))?;
        let registered = Registered {
            name: name.to_string(),
            owner: owner.to_string(),
            tx_id: tx_id.to_string(),
            root: next.root_str(),
            fee: due,
            amount: observed.spend.amount,
        };
        inner.registry = next;
        inner.lines.push(line);
        Ok(registered)
    }
}
