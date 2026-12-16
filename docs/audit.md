# Audit note

15 Dec 2026. Genesis is the empty registry, root `14695981039346656037`. No names were copied from the old Hoon accumulator.

Frozen inputs: [`spec/nns.md`](../spec/nns.md) and [`spec/vectors.json`](../spec/vectors.json).

Jam hash: pending. `jockc` from `sigilante/jock` commit `a021350` is not available, so no jam was emitted and no hash can be pinned. [`src/registry.rs`](../src/registry.rs) is the executed reading of [`jock/registry.jock`](../jock/registry.jock). It is locked by the vectors. A jam replaces that module only when those vectors still pass. This note does not claim a jammed kernel was reviewed.

Reviewed text:

- [`jock/name.jock`](../jock/name.jock) — stem of 1 to 64 bytes, `a-z` and `0-9`, suffix `.nock`; fees `327680000`, `32768000`, `6553600`.
- [`jock/registry.jock`](../jock/registry.jock) — check order is name, treasury, amount, payment id, name taken. A success appends the entry and consumes the tx id. The root is FNV-1a, xor then multiply, low 64 bits.
- [`jock/kernel.jock`](../jock/kernel.jock) — `poke` calls `apply` and leaves the state unchanged on reject.
- [`src/fee.rs`](../src/fee.rs) — `verify_log` drops a line whose owner did not authorize the spend, and a line whose in-block treasury sum is below the logged amount, then replays the line. The owner is a published Schnorr signer, or an input note name when the transaction publishes no signer.

What the vectors lock:

- amount `327679999` for `ab.nock` is `underpaid` and consumes nothing
- a second use of `tx1` is `payment-reused`
- a log line that claims `327680000` while the chain paid `0` fails `verify_log` before replay
- a log line whose owner is `mallory` while the spend was authorized by `alice` fails `verify_log` before replay

The launch host, the 10-block wait, and the HTTP process sit outside this review. Name order stays with the registrar while `GET /admission` reports `available: false`. The fee on a published line is checkable against any Nockchain node through `nns verify`.

## Host checks after this note

16 Dec 2026. The host hashes a `lock` jam when an output carries one, and it does not treat the treasury address as a note name. A spend registers a name only when that treasury output's note-data entry `name` is the UTF-8 name. Boot and a 30-second recheck run the public chain check, including the 10-block burial, and the process stops serving when a line fails. `nns verify` uses the same burial rule. `jockc` is still absent, so the executed transition remains [`src/registry.rs`](../src/registry.rs). The Jock source test locks the empty-stem guard, the byte ranges, the length cap, and the reject order. It does not run the Jock.
