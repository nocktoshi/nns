//! Boot and poke the jammed NockApp kernel in `jock/kernel.jam`.
//!
//! `make` seals that jam with `jonk` from the `.jock` sources and copies
//! the compiler's hoon jets to `jock/jets.jam`. Neither file is committed.
//! `jock-nock` runs the kernel. Chain lookups stay in Rust.

use std::any::Any;
use std::collections::HashMap;
use std::panic::{self, AssertUnwindSafe};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::OnceLock;
use std::thread;

use jock_nock::{Jets, Nock};
use nockasm::{Atom, Noun};

const KERNEL: &[u8] = include_bytes!("../jock/kernel.jam");
const JETS: &[u8] = include_bytes!("../jock/jets.jam");

struct Live {
    noun: Noun,
    root: u64,
    refs: usize,
}

struct Machine {
    vm: Nock,
    slots: HashMap<u64, Live>,
    next_id: u64,
    empty: Option<u64>,
}

pub fn empty() -> (u64, u64) {
    with(|machine| machine.empty_registry())
}

pub fn retain(id: u64) {
    with(move |machine| machine.retain(id));
}

pub fn release(id: u64) {
    with(move |machine| machine.release(id));
}

pub fn fee(name: &str) -> u64 {
    let name = name.to_string();
    with(move |machine| machine.fee(&name))
}

pub fn apply(
    id: u64,
    name: &str,
    owner: &str,
    tx_id: &str,
    amount: u64,
    treasury: &str,
) -> Result<(u64, u64), String> {
    let name = name.to_string();
    let owner = owner.to_string();
    let tx_id = tx_id.to_string();
    let treasury = treasury.to_string();
    with(move |machine| machine.apply(id, &name, &owner, &tx_id, amount, &treasury))
}

pub fn gift(id: u64, authorizer: &str, name: &str, recipient: &str) -> Result<(u64, u64), String> {
    let authorizer = authorizer.to_string();
    let name = name.to_string();
    let recipient = recipient.to_string();
    with(move |machine| machine.gift(id, &authorizer, &name, &recipient))
}

pub fn retarget(
    id: u64,
    authorizer: &str,
    name: &str,
    address: &str,
) -> Result<(u64, u64), String> {
    let authorizer = authorizer.to_string();
    let name = name.to_string();
    let address = address.to_string();
    with(move |machine| machine.retarget(id, &authorizer, &name, &address))
}

type Job = Box<dyn FnOnce(&mut Machine) -> Box<dyn Any + Send> + Send>;

fn with<T: Send + 'static>(f: impl FnOnce(&mut Machine) -> T + Send + 'static) -> T {
    let (reply_tx, reply_rx) = mpsc::channel();
    let job: Job = Box::new(move |machine| Box::new(f(machine)));
    sender()
        .send((job, reply_tx))
        .expect("jock kernel thread stopped");
    match reply_rx.recv().expect("jock kernel thread stopped") {
        Ok(value) => *value
            .downcast::<T>()
            .expect("jock kernel reply had the wrong type"),
        Err(message) => panic!("jock kernel panicked: {message}"),
    }
}

fn sender() -> Sender<(Job, Sender<Result<Box<dyn Any + Send>, String>>)> {
    static TX: OnceLock<Sender<(Job, Sender<Result<Box<dyn Any + Send>, String>>)>> =
        OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel();
        thread::Builder::new()
            .name("nns-jock".into())
            .stack_size(256 * 1024 * 1024)
            .spawn(move || worker(rx))
            .expect("spawn jock kernel thread");
        tx
    })
    .clone()
}

fn worker(rx: Receiver<(Job, Sender<Result<Box<dyn Any + Send>, String>>)>) {
    let mut machine = Machine::boot();
    while let Ok((job, reply)) = rx.recv() {
        let outcome = panic::catch_unwind(AssertUnwindSafe(|| job(&mut machine)));
        let _ = reply.send(outcome.map_err(panic_message));
    }
}

fn panic_message(payload: Box<dyn Any + Send>) -> String {
    if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else if let Some(message) = payload.downcast_ref::<&str>() {
        (*message).to_string()
    } else {
        "box".into()
    }
}

impl Machine {
    fn boot() -> Self {
        let mut vm = Nock::with_jets(load_jets());
        let trap = nockasm::cue(KERNEL).expect("cue jock kernel");
        let kernel = vm
            .nock(trap, &formula(&[9, 2, 0, 1]))
            .unwrap_or_else(|err| panic!("boot jock kernel: {}", err.tag()));
        let root = peek_root(&mut vm, &kernel);
        let mut slots = HashMap::new();
        slots.insert(
            1,
            Live {
                noun: kernel,
                root,
                refs: 1,
            },
        );
        Self {
            vm,
            slots,
            next_id: 2,
            empty: Some(1),
        }
    }

    fn empty_registry(&mut self) -> (u64, u64) {
        let id = self.empty.expect("empty kernel");
        self.retain(id);
        let root = self.slots[&id].root;
        (id, root)
    }

    fn retain(&mut self, id: u64) {
        self.slots
            .get_mut(&id)
            .unwrap_or_else(|| panic!("jock kernel {id} is not live"))
            .refs += 1;
    }

    fn release(&mut self, id: u64) {
        let Some(slot) = self.slots.get_mut(&id) else {
            return;
        };
        slot.refs = slot.refs.saturating_sub(1);
        if slot.refs == 0 && self.empty != Some(id) {
            self.slots.remove(&id);
        }
    }

    fn insert(&mut self, noun: Noun, root: u64) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.slots.insert(
            id,
            Live {
                noun,
                root,
                refs: 1,
            },
        );
        id
    }

    fn fee(&mut self, name: &str) -> u64 {
        let noun = self.slots[&self.empty.expect("empty kernel")].noun.clone();
        let sample = Noun::cell(cord("fee"), cord(name));
        let product = self.poke_axis(&noun, 22, sample);
        atom_u64(&product).unwrap_or_else(|| panic!("fee peek was not an atom: {}", show(&product)))
    }

    fn apply(
        &mut self,
        id: u64,
        name: &str,
        owner: &str,
        tx_id: &str,
        amount: u64,
        treasury: &str,
    ) -> Result<(u64, u64), String> {
        let noun = self
            .slots
            .get(&id)
            .unwrap_or_else(|| panic!("jock kernel {id} is not live"))
            .noun
            .clone();
        let sample = Noun::autocons(vec![
            cord(name),
            cord(owner),
            cord(tx_id),
            nat(amount),
            cord(treasury),
        ])
        .expect("request");
        self.poke_sample(noun, sample)
    }

    fn gift(
        &mut self,
        id: u64,
        authorizer: &str,
        name: &str,
        recipient: &str,
    ) -> Result<(u64, u64), String> {
        let noun = self
            .slots
            .get(&id)
            .unwrap_or_else(|| panic!("jock kernel {id} is not live"))
            .noun
            .clone();
        let payload = Noun::autocons(vec![cord(authorizer), cord(name), cord(recipient)])
            .expect("gift");
        let sample = Noun::cell(cord("gift"), payload);
        self.poke_sample(noun, sample)
    }

    fn retarget(
        &mut self,
        id: u64,
        authorizer: &str,
        name: &str,
        address: &str,
    ) -> Result<(u64, u64), String> {
        let noun = self
            .slots
            .get(&id)
            .unwrap_or_else(|| panic!("jock kernel {id} is not live"))
            .noun
            .clone();
        let payload =
            Noun::autocons(vec![cord(authorizer), cord(name), cord(address)]).expect("retarget");
        let sample = Noun::cell(cord("retarget"), payload);
        self.poke_sample(noun, sample)
    }

    fn poke_sample(&mut self, noun: Noun, sample: Noun) -> Result<(u64, u64), String> {
        let product = self.poke_axis(&noun, 23, sample);
        let (effects, next) = product
            .as_cell()
            .map(|(head, tail)| (head.clone(), tail.clone()))
            .unwrap_or_else(|| panic!("poke product was not a cell: {}", show(&product)));
        let effect = list_head(&effects)
            .cloned()
            .unwrap_or_else(|| panic!("poke effects were empty: {}", show(&effects)));
        let (tag, payload) = effect
            .as_cell()
            .map(|(head, tail)| (head.clone(), tail.clone()))
            .unwrap_or_else(|| panic!("effect was not a cell: {}", show(&effect)));
        if tag_is(&tag, "registered") {
            let root = atom_u64(&payload)
                .unwrap_or_else(|| panic!("registered root was not an atom: {}", show(&payload)));
            let id = self.insert(next, root);
            return Ok((id, root));
        }
        if tag_is(&tag, "rejected") {
            return Err(cord_text(&payload)
                .unwrap_or_else(|| panic!("reject was not a tag: {}", show(&payload))));
        }
        panic!("unknown effect: {}", show(&effect))
    }

    fn poke_axis(&mut self, kernel: &Noun, axis: u64, sample: Noun) -> Noun {
        let subject = Noun::cell(kernel.clone(), sample);
        self.vm
            .nock(subject, &kslam(axis))
            .unwrap_or_else(|err| panic!("jock kernel crashed on axis {axis}: {}", err.tag()))
    }
}

fn peek_root(vm: &mut Nock, kernel: &Noun) -> u64 {
    let subject = Noun::cell(kernel.clone(), cord("root"));
    let product = vm
        .nock(subject, &kslam(22))
        .unwrap_or_else(|err| panic!("root peek crashed: {}", err.tag()));
    atom_u64(&product).unwrap_or_else(|| panic!("root peek was not an atom: {}", show(&product)))
}

fn load_jets() -> Jets {
    let noun = nockasm::cue(JETS).expect("cue jock jets");
    let mut gates = Vec::new();
    let mut cur = &noun;
    while let Some((head, tail)) = cur.as_cell() {
        let (name, gate) = head.as_cell().expect("jet entry");
        let text = cord_text(name).expect("jet name");
        gates.push((text, gate.clone()));
        cur = tail;
    }
    Jets::wire(&gates)
}

/// `[8 [9 axis [0 2]] [9 2 [10 [6 [0 7]] [0 2]]]]`
fn kslam(axis: u64) -> Noun {
    let pull = Noun::autocons(vec![nat(9), nat(axis), Noun::cell(nat(0), nat(2))]).unwrap();
    let edit = Noun::autocons(vec![
        nat(10),
        Noun::cell(nat(6), Noun::cell(nat(0), nat(7))),
        Noun::cell(nat(0), nat(2)),
    ])
    .unwrap();
    let fire = Noun::autocons(vec![nat(9), nat(2), edit]).unwrap();
    Noun::autocons(vec![nat(8), pull, fire]).unwrap()
}

fn formula(words: &[u64]) -> Noun {
    Noun::autocons(words.iter().copied().map(nat).collect()).expect("formula")
}

fn nat(value: u64) -> Noun {
    Noun::atom(value)
}

fn cord(text: &str) -> Noun {
    Noun::atom(Atom::from_cord(text))
}

fn list_head(noun: &Noun) -> Option<&Noun> {
    let (head, tail) = noun.as_cell()?;
    if atom_u64(tail)? != 0 {
        return None;
    }
    Some(head)
}

fn atom_u64(noun: &Noun) -> Option<u64> {
    let atom = noun.as_atom()?;
    if let Some(value) = atom.as_u64() {
        return Some(value);
    }
    let bytes = atom.to_le_bytes();
    if bytes.len() > 8 {
        return None;
    }
    let mut buf = [0u8; 8];
    buf[..bytes.len()].copy_from_slice(&bytes);
    Some(u64::from_le_bytes(buf))
}

fn tag_is(noun: &Noun, tag: &str) -> bool {
    noun.as_atom()
        .map(|atom| atom.to_le_bytes() == tag.as_bytes())
        .unwrap_or(false)
}

fn cord_text(noun: &Noun) -> Option<String> {
    let bytes = noun.as_atom()?.to_le_bytes();
    String::from_utf8(bytes).ok()
}

fn show(noun: &Noun) -> String {
    if let Some(text) = cord_text(noun) {
        if !text.is_empty() && text.chars().all(|c| c.is_ascii_graphic()) && text.len() < 80 {
            return format!("%{text}");
        }
    }
    if let Some(value) = atom_u64(noun) {
        return value.to_string();
    }
    if let Some((head, tail)) = noun.as_cell() {
        format!("[{} {}]", show(head), show(tail))
    } else {
        "atom".into()
    }
}
