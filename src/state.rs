//! Registrar state. One lock covers the registry and the log so two
//! registrations cannot pass each other. The chain lookup happens before
//! that lock is taken.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use std::time::{SystemTime, UNIX_EPOCH};

use crate::chain::{ChainView, ObserveError};
use crate::fee::{self, buried};
use crate::log::{self, LogLine, ReplayError};
use crate::pending::{self, Pending};
use crate::registry::{self, Entry, Payment, Reject, TREASURY};
use crate::sign::{self, Signature};

#[derive(Debug)]
pub enum BootError {
    Replay(ReplayError),
    Chain(String),
    Pending(String),
}

impl std::fmt::Display for BootError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Replay(err) => write!(f, "{err}"),
            Self::Chain(err) => write!(f, "{err}"),
            Self::Pending(err) => write!(f, "{err}"),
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
    pending_path: PathBuf,
    pending: Vec<Pending>,
    /// Names whose payment the current node has confirmed. A paid name
    /// stays out of this set until that spend is buried.
    verified: HashSet<String>,
    /// Set when the log no longer matches the chain. Reads and writes stop.
    halt: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Reservation {
    pub address: String,
    pub name: String,
    pub timestamp: u64,
    pub fresh: bool,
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
    pub registered_at: u64,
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
        let pending_path = pending::path_for(&log_path);
        let pending = pending::load(&pending_path).map_err(BootError::Pending)?;
        let verified = if chain.is_closed() {
            names_in(&registry)
        } else {
            let loaded = chain
                .load_spends(&lines)
                .await
                .map_err(|err| BootError::Chain(err.to_string()))?;
            match fee::inspect_serving(&lines, &loaded.spends, loaded.tip, finality_depth) {
                Ok(check) => {
                    if check.verified.len() < registry.entries.len() {
                        tracing::warn!(
                            "chain has not confirmed every payment; unverified names stay pending"
                        );
                    }
                    check.verified
                }
                Err(err) => return Err(BootError::Chain(err.to_string())),
            }
        };
        Ok(Arc::new(Self {
            inner: Mutex::new(Inner {
                registry,
                lines,
                log_path,
                pending_path,
                pending,
                verified,
                halt: None,
            }),
            chain,
            finality_depth,
        }))
    }

    /// Recheck only payments the node has not confirmed yet. A buried
    /// registration stays verified. A returned spend that disagrees with an
    /// unconfirmed line stops the registrar. A node that has not caught up
    /// leaves the API serving. A transport failure leaves the previous halt
    /// bit alone. A matching unconfirmed payment clears that halt.
    pub async fn reconcile(&self) -> Result<(), String> {
        if self.chain.is_closed() {
            return Ok(());
        }
        let (pending, marker) = {
            let inner = self
                .inner
                .lock()
                .map_err(|_| "registry lock poisoned".to_string())?;
            let pending: Vec<_> = inner
                .lines
                .iter()
                .enumerate()
                .filter(|(_, line)| line.needs_chain() && !inner.verified.contains(&line.name))
                .map(|(index, line)| (index, line.clone()))
                .collect();
            let marker = inner.lines.last().map(|line| line.child_root.clone());
            (pending, marker)
        };
        if pending.is_empty() {
            return Ok(());
        }
        let lines: Vec<_> = pending.iter().map(|(_, line)| line.clone()).collect();
        let loaded = self
            .chain
            .load_spends(&lines)
            .await
            .map_err(|err| err.to_string())?;
        let mut confirmed = Vec::new();
        let mut fault = None;
        for (index, line) in &pending {
            match fee::confirm_register(
                *index,
                line,
                &loaded.spends,
                loaded.tip,
                self.finality_depth,
            ) {
                Ok(()) => confirmed.push(line.name.clone()),
                Err(err) if err.node_behind() => {}
                Err(err) => {
                    fault = Some(err.to_string());
                    break;
                }
            }
        }
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| "registry lock poisoned".to_string())?;
        let current = inner.lines.last().map(|line| line.child_root.clone());
        if current != marker {
            return Ok(());
        }
        if let Some(reason) = fault {
            inner.halt = Some(reason);
            return Ok(());
        }
        for name in confirmed {
            inner.verified.insert(name);
        }
        if inner.verified.len() < inner.registry.entries.len() {
            tracing::warn!(
                "chain has not confirmed every payment; unverified names stay pending"
            );
        }
        inner.halt = None;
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

    /// True once the node has confirmed this name's payment, the name was
    /// gifted by the treasury, or the name came from the previous registrar.
    pub fn chain_ready(&self, name: &str) -> Result<bool, RegisterError> {
        self.unavailable()?;
        let inner = self.lock()?;
        if self.chain.is_closed() {
            return Ok(true);
        }
        Ok(inner.verified.contains(name.trim()))
    }

    /// Reserve `name` for `address`. A second call returns the original reservation.
    pub fn reserve(&self, address: &str, name: &str) -> Result<Reservation, RegisterError> {
        self.unavailable()?;
        let address = address.trim();
        let name = name.trim();
        if !valid_address(address) {
            return Err(RegisterError::BadRequest("Invalid blockchain address"));
        }
        if registry::stem(name).is_none() {
            return Err(RegisterError::BadRequest(
                "Name must be alphanumeric lowercase and end with .nock",
            ));
        }
        let mut inner = self.lock()?;
        if let Some(reason) = inner.halt.clone() {
            return Err(RegisterError::Unavailable(reason));
        }
        if inner.registry.lookup(name).is_some() {
            return Err(RegisterError::BadRequest("Name already registered"));
        }
        if let Some(existing) = inner.pending.iter().find(|row| row.name == name) {
            return Ok(Reservation {
                address: existing.address.clone(),
                name: existing.name.clone(),
                timestamp: existing.timestamp,
                fresh: false,
            });
        }
        let timestamp = now_ms();
        inner.pending.push(Pending {
            address: address.to_string(),
            name: name.to_string(),
            timestamp,
        });
        pending::save(&inner.pending_path, &inner.pending)
            .map_err(|err| RegisterError::Store(err.to_string()))?;
        Ok(Reservation {
            address: address.to_string(),
            name: name.to_string(),
            timestamp,
            fresh: true,
        })
    }

    /// Finalize a reservation once a buried treasury spend covers the fee.
    /// The name is the one in this call. Public transaction details do not
    /// carry a committed name. `tx_id` is the payment the wallet already
    /// sent; with it, the registrar reads that transaction and does not scan.
    pub async fn verify(
        &self,
        address: &str,
        name: &str,
        tx_id: Option<&str>,
    ) -> Result<Registered, RegisterError> {
        self.unavailable()?;
        let address = address.trim();
        let name = name.trim();
        let pending = {
            let inner = self.lock()?;
            inner
                .pending
                .iter()
                .find(|row| row.name == name && row.address == address)
                .cloned()
                .ok_or(RegisterError::BadRequest("No pending registration found"))?
        };
        let due = registry::fee(name).ok_or(RegisterError::BadRequest(
            "Name must be alphanumeric lowercase and end with .nock",
        ))?;
        if self.chain.is_closed() {
            return Err(RegisterError::Unavailable(
                "chain endpoint is not configured".into(),
            ));
        }
        if let Some(tx_id) = tx_id.map(str::trim).filter(|id| !id.is_empty()) {
            let registered = self.register(name, address, tx_id, now_ms()).await?;
            self.drop_pending(name)?;
            return Ok(registered);
        }
        let found = self
            .chain
            .candidates(address, name, pending.timestamp, due)
            .await
            .map_err(|err| match err {
                ObserveError::NotFound => {
                    RegisterError::BadRequest("Payment not found")
                }
                ObserveError::Unavailable(msg) => RegisterError::Unavailable(msg),
            })?;
        if let Some(hit) = found.iter().find(|hit| {
            hit.spend
                .block_height
                .is_some_and(|height| buried(hit.tip, height, self.finality_depth))
                && hit.spend.amount >= due
        }) {
            let registered = self
                .register(name, address, &hit.spend.tx_id, now_ms())
                .await?;
            self.drop_pending(name)?;
            return Ok(registered);
        }
        if found.iter().any(|hit| {
            hit.spend
                .block_height
                .is_some_and(|height| !buried(hit.tip, height, self.finality_depth))
                && hit.spend.amount >= due
        }) {
            return Err(RegisterError::Conflict("payment is not final"));
        }
        if found
            .iter()
            .any(|hit| hit.spend.block_height.is_none() && hit.spend.amount >= due)
        {
            return Err(RegisterError::Conflict("payment is not in a block"));
        }
        if let Some(hit) = found.iter().max_by_key(|hit| hit.spend.amount) {
            if hit.spend.amount < due {
                return Err(RegisterError::Underpaid {
                    fee: due,
                    amount: hit.spend.amount,
                });
            }
        }
        Err(RegisterError::BadRequest("Payment not found"))
    }

    pub fn pending_rows(&self) -> Result<Vec<Pending>, RegisterError> {
        self.unavailable()?;
        Ok(self.lock()?.pending.clone())
    }

    /// Accept a registration only after a confirmed treasury spend covers the fee
    /// and the owner is one of the identities that authorized that spend.
    /// The kernel sees the chain sum and the pinned treasury address.
    async fn register(
        &self,
        name: &str,
        owner: &str,
        tx_id: &str,
        registered_at: u64,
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
        if !fee::name_accepted(&observed.spend.names, name) {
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
            source_tx: String::new(),
            amount: observed.spend.amount,
            treasury: TREASURY.to_string(),
            child_root: next.root_str(),
            registered_at,
            legacy: false,
            kind: "register".into(),
            address: owner.to_string(),
            ..LogLine::default()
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
            registered_at,
        };
        inner.registry = next;
        inner.lines.push(line);
        inner.verified.insert(name.to_string());
        Ok(registered)
    }

    fn drop_pending(&self, name: &str) -> Result<(), RegisterError> {
        let mut inner = self.lock()?;
        inner.pending.retain(|row| row.name != name);
        pending::save(&inner.pending_path, &inner.pending)
            .map_err(|err| RegisterError::Store(err.to_string()))
    }

    pub fn entries(&self) -> Result<Vec<Entry>, RegisterError> {
        self.unavailable()?;
        Ok(self.lock()?.registry.entries.clone())
    }

    /// Gift `name` to `recipient`. The public key must hash to the treasury,
    /// and the signature must cover the nonce, name, and recipient.
    pub fn gift(
        &self,
        name: &str,
        recipient: &str,
        public_key: &str,
        signature: &Signature,
        nonce: &str,
    ) -> Result<Entry, RegisterError> {
        self.unavailable()?;
        let name = name.trim();
        let recipient = recipient.trim();
        let nonce = nonce.trim();
        if registry::stem(name).is_none() {
            return Err(RegisterError::BadRequest(
                "Name must be alphanumeric lowercase and end with .nock",
            ));
        }
        if !valid_address(recipient) {
            return Err(RegisterError::BadRequest("Invalid blockchain address"));
        }
        if nonce.is_empty() {
            return Err(RegisterError::BadRequest("nonce is empty"));
        }
        let message = sign::payload("gift", nonce, name, recipient);
        if let Err(err) = sign::verify(public_key, signature, &message, TREASURY) {
            return Err(RegisterError::BadRequest(match err {
                sign::SignError::BadAddress => "public key is not the treasury",
                _ => "signature is not valid",
            }));
        }

        let mut inner = self.lock()?;
        if let Some(reason) = inner.halt.clone() {
            return Err(RegisterError::Unavailable(reason));
        }
        if nonce_used(&inner.lines, nonce) {
            return Err(RegisterError::Conflict("nonce reused"));
        }
        let parent = inner.registry.root_str();
        let next = match inner.registry.gift(TREASURY, name, recipient) {
            Ok(next) => next,
            Err(Reject::NameTaken) => return Err(RegisterError::Conflict("name taken")),
            Err(Reject::NotTreasury) => {
                return Err(RegisterError::BadRequest("public key is not the treasury"));
            }
            Err(other) => return Err(RegisterError::Store(other.as_str().into())),
        };
        let registered_at = now_ms();
        let line = LogLine {
            parent_root: parent,
            name: name.to_string(),
            owner: recipient.to_string(),
            amount: 0,
            treasury: TREASURY.to_string(),
            child_root: next.root_str(),
            registered_at,
            kind: "gift".into(),
            address: recipient.to_string(),
            public_key: public_key.trim().to_string(),
            signature: Some(signature.clone()),
            nonce: nonce.to_string(),
            ..LogLine::default()
        };
        log::append(&inner.log_path, &line)
            .map_err(|err| RegisterError::Store(err.to_string()))?;
        inner.pending.retain(|row| row.name != name);
        pending::save(&inner.pending_path, &inner.pending)
            .map_err(|err| RegisterError::Store(err.to_string()))?;
        let entry = next.lookup(name).cloned().expect("gifted name");
        inner.registry = next;
        inner.lines.push(line);
        inner.verified.insert(name.to_string());
        Ok(entry)
    }

    /// Point `name` at `address`. The public key must hash to the current owner.
    pub fn set_address(
        &self,
        name: &str,
        address: &str,
        owner: &str,
        public_key: &str,
        signature: &Signature,
        nonce: &str,
    ) -> Result<Entry, RegisterError> {
        self.unavailable()?;
        let name = name.trim();
        let address = address.trim();
        let owner = owner.trim();
        let nonce = nonce.trim();
        if registry::stem(name).is_none() {
            return Err(RegisterError::BadRequest(
                "Name must be alphanumeric lowercase and end with .nock",
            ));
        }
        if !valid_address(address) {
            return Err(RegisterError::BadRequest("Invalid blockchain address"));
        }
        if nonce.is_empty() {
            return Err(RegisterError::BadRequest("nonce is empty"));
        }
        let current = {
            let inner = self.lock()?;
            inner
                .registry
                .lookup(name)
                .cloned()
                .ok_or(RegisterError::BadRequest("Name not registered"))?
        };
        if current.owner != owner {
            return Err(RegisterError::Conflict("caller is not the owner"));
        }
        let message = sign::payload("set-address", nonce, name, address);
        if let Err(err) = sign::verify(public_key, signature, &message, owner) {
            return Err(RegisterError::BadRequest(match err {
                sign::SignError::BadAddress => "public key is not the owner",
                _ => "signature is not valid",
            }));
        }

        let mut inner = self.lock()?;
        if let Some(reason) = inner.halt.clone() {
            return Err(RegisterError::Unavailable(reason));
        }
        if nonce_used(&inner.lines, nonce) {
            return Err(RegisterError::Conflict("nonce reused"));
        }
        let parent = inner.registry.root_str();
        let next = match inner.registry.retarget(owner, name, address) {
            Ok(next) => next,
            Err(Reject::NotOwner) => return Err(RegisterError::Conflict("caller is not the owner")),
            Err(Reject::MissingName) => return Err(RegisterError::BadRequest("Name not registered")),
            Err(other) => return Err(RegisterError::Store(other.as_str().into())),
        };
        let line = LogLine {
            parent_root: parent,
            name: name.to_string(),
            owner: owner.to_string(),
            amount: 0,
            treasury: TREASURY.to_string(),
            child_root: next.root_str(),
            registered_at: now_ms(),
            kind: "retarget".into(),
            address: address.to_string(),
            public_key: public_key.trim().to_string(),
            signature: Some(signature.clone()),
            nonce: nonce.to_string(),
            ..LogLine::default()
        };
        log::append(&inner.log_path, &line)
            .map_err(|err| RegisterError::Store(err.to_string()))?;
        let entry = next.lookup(name).cloned().expect("retargeted name");
        inner.registry = next;
        inner.lines.push(line);
        Ok(entry)
    }
}

fn names_in(registry: &crate::registry::Registry) -> HashSet<String> {
    registry
        .entries
        .iter()
        .map(|entry| entry.name.clone())
        .collect()
}

fn nonce_used(lines: &[LogLine], nonce: &str) -> bool {
    lines.iter().any(|line| line.nonce == nonce)
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// Base58, long enough to be a Nockchain address. The live registrar rejects
/// short strings and anything outside the base58 alphabet.
fn valid_address(address: &str) -> bool {
    let n = address.len();
    (32..=128).contains(&n)
        && address
            .bytes()
            .all(|byte| matches!(byte, b'1'..=b'9' | b'A'..=b'H' | b'J'..=b'N' | b'P'..=b'Z' | b'a'..=b'k' | b'm'..=b'z'))
}
