# NNS registry

The rules an auditor checks. Vectors in [vectors.json](vectors.json) are the cases. The Jock text is [../jock/name.jock](../jock/name.jock), [../jock/registry.jock](../jock/registry.jock), and [../jock/kernel.jock](../jock/kernel.jock). Where an older Hoon test disagrees with this page, this page wins.

## State

Genesis is empty: no names, no consumed payments, root `14695981039346656037`.

An entry is `(name, owner, tx-id)`. The registry also stores the set of consumed `tx-id`s. One payment buys one name.

## Name

A name is a stem of 1 to 64 bytes plus the suffix `.nock`. Each stem byte is `a-z` or `0-9`. Anything else is `bad-name`, including an empty stem, a stem longer than 64, an uppercase letter, and a missing suffix.

## Fee

`fee(name)` is defined only for a valid name, in nicks (`65536` nicks = 1 NOCK):

- stem 1–4: `327680000`
- stem 5–9: `32768000`
- stem 10–64: `6553600`

## Payment

A payment is three atoms: `tx-id`, `amount`, `treasury`. The kernel compares them. It does not decode a transaction.

`treasury` must be `8s29XUK8Do7QWt2MHfPdd1gDSta6db4c3bQrxP1YdJNfXpL3WPzTT5`. Any other treasury is `wrong-treasury`.

`amount` below `fee(name)` is `underpaid`.

A `tx-id` already consumed is `payment-reused`. A name already present is `name-taken`. Otherwise the entry is appended and the `tx-id` is consumed.

Checks run in that order: name, treasury, amount, payment id, name taken.

## Root

FNV-1a, low 64 bits. Offset basis `14695981039346656037`. Prime `1099511628211`. For each entry in append order, fold the UTF-8 bytes of `name`, the byte `0xff`, `owner`, `0xff`, `tx-id`, `0xff`. Each byte updates the hash as `(hash xor byte) * prime`, then keep the low 64 bits.

## Who is trusted

The kernel is the same function at every stage. What changes is who can lie about the payment atoms. The stages are in [../docs/settlement.md](../docs/settlement.md).

At launch the registrar is the only writer. It refuses a poke until a Nockchain spend to the treasury is buried by 10 blocks, the owner authorized that spend, the spend commits this name, and the sum covers the fee. An output pays the treasury when its `lock` note-data jam hashes to `A3LoWjxurwiyzhkv8sgDv2MVu9PwgWHmqoncXw9GEQ5M3qx46svvadE`. With no lock jam, the note name must be that lock root. The treasury address is not a note name. The kernel still receives only the address.

The name is the UTF-8 `name` entry on that treasury output. The spend must commit exactly one distinct name, and it must be the name being registered. A third party who can see the tx id cannot choose a different name.

The owner is the base58 Schnorr pubkey in `signer_pubkey_b58` on an input of `tx-id`. When the transaction publishes no signer, the owner is the base58 name of an input note. A string that appears in neither place did not pay, and the registrar answers `payment is not from the owner`. The kernel does not decode the signature. The registrar and the public verifier trust the signer list the node parsed.

The public log lists every accepted step. On boot, and every 30 seconds after, the registrar reloads each `tx-id`. It stops serving when a line is not buried, the owner did not authorize the spend, the spend does not commit the logged name, or the in-block treasury sum is below the logged amount. `nns verify` applies that same check. A chain that is down does not by itself clear a log the last successful check accepted. Name order remains the registrar's until chain admission exists.

Chain admission does not exist. `GET /admission` says so. The registrar stays the source of truth for which registration came first.

## Freeze

This page and [vectors.json](vectors.json) are the frozen rules. Genesis is the empty registry. The jam hash is pending: `jockc` from `sigilante/jock` commit `a021350` is not in this tree, so no jam has been emitted. Until that jam exists and passes the vectors, the process runs the reading in [../src/registry.rs](../src/registry.rs). A jam replaces that reading only when the vectors still pass. The review of the Jock text and the fee rule is [../docs/audit.md](../docs/audit.md).
