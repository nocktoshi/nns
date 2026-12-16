# OPM proof record

Recorded 15 Dec 2026. One paid registration was not proved. The Open Proof Machine is not in this repository, and the local Nockchain tree does not expose a tool that admits an application noun. Stage 1 of the Nockchain roadmap proves the chain's own UTXO update. It does not admit an NNS proof. Miners are not running this transition. Bounds for steps, memory, and proof size are unmeasured.

The noun to prove, once a jam exists, is the pure `apply` in [`jock/registry.jock`](../jock/registry.jock): parent registry, name, owner, payment `(tx-id, amount, treasury)`, child registry. `poke`, effects, and HTTP stay outside that noun.

The vector that proof should cover is `insert-short` in [`spec/vectors.json`](../spec/vectors.json):

- name `ab.nock`
- owner `alice`
- tx id `tx1`
- amount `327680000`
- treasury `8s29XUK8Do7QWt2MHfPdd1gDSta6db4c3bQrxP1YdJNfXpL3WPzTT5`
- child root `4988141286923142043`

The function shape stays as written. This file is the blocker. The kernel does not grow a private recursion stack in place of OPM.
