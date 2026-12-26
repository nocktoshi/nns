# Settlement decision

This is the interface the registrar, the public fee check, and a future chain admission rule all share. The registrar executes the jam `make` seals from [`jock/kernel.jock`](../jock/kernel.jock) with `jonk`. [`spec/vectors.json`](../spec/vectors.json) locks that transition.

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

Nockchain pays this treasury when the output note name is the lock root `A3LoWjxurwiyzhkv8sgDv2MVu9PwgWHmqoncXw9GEQ5M3qx46svvadE`. The address above is the kernel atom, not a note name. Public transaction details do not include note-data, so the registered name is the one in the registration. The kernel is only ever shown the address.

## Who checks the fee

1. **Launch.** One registrar, behind Cloudflare, is the only writer. It reads the spend from Nockchain, waits until the transaction is buried by 10 blocks, and pokes only when the owner authorized that spend and the treasury sum covers `fee(name)`. The name is the one in the registration. Public transaction details do not publish a committed name. The owner is the base58 name of an input note. On boot it runs the public check below and stops serving if a returned spend disagrees with a line. After that it reloads only a payment the node has not confirmed. A chain that cannot be read does not clear a halt from the last successful check.

2. **Public check.** Every log line carries `tx-id`, amount, treasury, owner, and name. Anyone loads that transaction from any Nockchain node and drops the line when it is not buried by 10 blocks, when the owner did not authorize the spend, or when the in-block treasury sum is below the logged amount. The public details do not include the committed name, so the name on the line is the one the registrar accepted. This does not wait on proof settlement. Name order stays with the registrar.

3. **Chain enforcement.** Not available. Nockchain does not admit a NockApp proof (docs as of 15 Dec 2026). The trigger for retiring the registrar is a block rule that stores one NNS root and rejects a proof whose parent root is not that root. The fee inside that rule, in the form to aim for, is a call that transfers `fee(name)` to the treasury under stage-3 value conservation, authorized by the owner. Until a call can move value, the interim proof shows `tx-id` as a spend in the stage-1 committed balance for at least `fee(name)` to the treasury, and shows that the owner signed that spend. A reused id fails because the parent root already consumed it.

`GET /admission` reports this trigger and stays `available: false`. The registrar remains the source of truth for order.

## OPM

The Open Proof Machine is not in this tree and is not yet what miners run. Bounds for this transition are unmeasured. The noun to prove, once a jam exists, is the pure `apply` from parent registry and payment to child registry. `poke` and HTTP stay outside it. See [opm-proof.md](opm-proof.md).
