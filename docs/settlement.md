# Settlement decision

Written before the Jock kernel. This is the interface the registrar, the public fee check, and a future chain admission rule all share. Channel pin for the language: Jock `%rc`, reference generated 2026-12-01 from `sigilante/jock` commit `a021350`. That repository is private and `jockc` is not installed here. Until a jam is produced from that pin, the process executes [`src/registry.rs`](../src/registry.rs), which is the same transition as [`jock/registry.jock`](../jock/registry.jock), locked by [`spec/vectors.json`](../spec/vectors.json).

## One registration

Public inputs:

- parent root, a 64-bit FNV-1a commitment of the registry before the step
- name
- owner
- payment `(tx-id, amount, treasury)`

Public outputs:

- child root, or one error tag: `bad-name`, `wrong-treasury`, `underpaid`, `payment-reused`, `name-taken`

That tuple is one line of the registrar log, the input a third party re-checks against Nockchain, and later the public statement of the proof. The pure transition does not read a transaction, a note, or a lock. It compares the three payment atoms and consumes `tx-id`.

The root is FNV-1a, 64-bit, over the entries in registration order. For each entry the bytes are `name`, `0xff`, `owner`, `0xff`, `tx-id`, `0xff`. Empty registry root is the FNV offset basis `14695981039346656037`. Tip5 is not used. The Open Proof Machine has not published a jet constraint for Tip5 that this transition can rely on, and a short arithmetic commitment is enough to chain log lines. A later jam may switch the root to an OPM-covered Tip5 only by changing this note and the vectors together.

## Fee table

Nicks, `65536` nicks = 1 NOCK. Stem length is the number of bytes before `.nock`.

- 1–4: `327680000` (5000 NOCK)
- 5–9: `32768000` (500 NOCK)
- 10–64: `6553600` (100 NOCK)

A stem outside 1–64, or any byte outside `a-z` and `0-9`, is `bad-name` and has no fee. The treasury atom inside the kernel is `8s29XUK8Do7QWt2MHfPdd1gDSta6db4c3bQrxP1YdJNfXpL3WPzTT5`.

Nockchain pays this treasury when the output lock hashes to `A3LoWjxurwiyzhkv8sgDv2MVu9PwgWHmqoncXw9GEQ5M3qx46svvadE`. The host hashes a `lock` note-data jam when one is present. Otherwise the note name must already be that lock root. The address above is the kernel atom, not a note name. The treasury output also carries a note-data entry `name` whose bytes are the UTF-8 name. The kernel is only ever shown the address.

## Who checks the fee

1. **Launch.** One registrar, behind Cloudflare, is the only writer. It reads the spend from Nockchain, waits until the transaction is buried by 10 blocks, and pokes only when the owner authorized that spend, the treasury output commits `name`, and the treasury sum covers `fee(name)`. The owner must be a `signer_pubkey_b58` on an input. A transaction that publishes no signer instead requires the owner to be an input note name. On boot, and every 30 seconds, it runs the public check below and stops serving if a line fails. A chain that cannot be read does not clear a halt from the last successful check.

2. **Public check.** Every log line carries `tx-id`, amount, treasury, owner, and name. Anyone loads that transaction from any Nockchain node and drops the line when it is not buried by 10 blocks, when the owner did not authorize the spend, when the treasury output does not commit that name, or when the in-block treasury sum is below the logged amount. This does not wait on proof settlement. Name order stays with the registrar. A registrar that assigns Alice's fee to Bob can still publish the line. A verifier that reads the chain drops it, and the running registrar stops serving that log.

3. **Chain enforcement.** Not available. Nockchain does not admit a NockApp proof (docs as of 15 Dec 2026). The trigger for retiring the registrar is a block rule that stores one NNS root and rejects a proof whose parent root is not that root. The fee inside that rule, in the form to aim for, is a call that transfers `fee(name)` to the treasury under stage-3 value conservation, authorized by the owner. Until a call can move value, the interim proof shows `tx-id` as a spend in the stage-1 committed balance for at least `fee(name)` to the treasury, and shows that the owner signed that spend. A reused id fails because the parent root already consumed it.

`GET /admission` reports this trigger and stays `available: false`. The registrar remains the source of truth for order.

## OPM

The Open Proof Machine is not in this tree and is not yet what miners run. Bounds for this transition are unmeasured. The noun to prove, once a jam exists, is the pure `apply` from parent registry and payment to child registry. `poke` and HTTP stay outside it. See [opm-proof.md](opm-proof.md).
