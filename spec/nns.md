# NNS registry

The rules an auditor checks. Vectors in [vectors.json](vectors.json) are the cases. The Jock text is [../jock/name.jock](../jock/name.jock), [../jock/registry.jock](../jock/registry.jock), and [../jock/kernel.jock](../jock/kernel.jock). Where an older Hoon test disagrees with this page, this page wins.

## State

Genesis is empty: no names, no consumed payments, root `14695981039346656037`.

An entry is `(name, owner, tx-id, address)`. `owner` controls the name. `address` is what the name resolves to. A registration or a gift sets `address` to the owner. The registry also stores the set of consumed `tx-id`s. One payment buys one name.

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

## Gift

`gift` takes an authorizing address, a name, and a recipient. The authorizing address must be `8s29XUK8Do7QWt2MHfPdd1gDSta6db4c3bQrxP1YdJNfXpL3WPzTT5`. Any other address is `not-treasury`. A bad name is `bad-name`. A name already present is `name-taken`. Otherwise the recipient is recorded as both owner and address. A gift does not consume a payment id. The host checks a treasury signature over the nonce, name, and recipient before it pokes the kernel.

## Retarget

`retarget` takes an authorizing address, a name, and a new resolution address. A missing name is `missing-name`. The authorizing address must be the current owner, or the call is `not-owner`. On success only `address` changes. Ownership stays with the original owner.

## Root

FNV-1a, low 64 bits. Offset basis `14695981039346656037`. Prime `1099511628211`. For each entry in append order, fold the UTF-8 bytes of `name`, the byte `0xff`, `owner`, `0xff`, `tx-id`, `0xff`, `address`, `0xff`. Each byte updates the hash as `(hash xor byte) * prime`, then keep the low 64 bits.

## Who is trusted

The kernel is the same function at every stage. What changes is who can lie about the payment atoms. The stages are in [../docs/settlement.md](../docs/settlement.md).

At launch the registrar is the only writer. It refuses a poke until a Nockchain spend to the treasury is buried by 10 blocks, the owner authorized that spend, the spend commits this name, and the sum covers the fee. An output pays the treasury when its `lock` note-data jam hashes to `A3LoWjxurwiyzhkv8sgDv2MVu9PwgWHmqoncXw9GEQ5M3qx46svvadE`. With no lock jam, the note name must be that lock root. The treasury address is not a note name. The kernel still receives only the address.

The name being registered is the name in `POST /register` and `POST /verify`. Public transaction details do not include note-data, so they do not show a committed name. When an observation does list names, it must be exactly that one name.

The owner is the base58 name of an input note. A string that is not one of those names did not pay, and the registrar answers `payment is not from the owner`. The kernel does not decode the signature.

The public log lists every accepted step. On boot the registrar reloads each `tx-id`. After that it reloads only a payment the node has not confirmed. It stops serving when a returned spend was not authorized by the owner, or the in-block treasury sum is below the logged amount. A line the node has not buried stays pending. `nns verify` reloads every `tx-id`. A chain that is down does not by itself clear a log the last successful check accepted. Name order remains the registrar's until chain admission exists.

Chain admission does not exist. `GET /admission` says so. The registrar stays the source of truth for which registration came first.

## Freeze

This page and [vectors.json](vectors.json) are the frozen rules. Genesis is the empty registry. The process runs the jam `make` seals from [../jock/kernel.jock](../jock/kernel.jock). The review of the Jock text and the fee rule is [../docs/audit.md](../docs/audit.md).
