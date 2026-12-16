# What the registrar needs from a Nockchain node

The chain follower and the claim-note scanner are gone. The registrar calls `GetTransactionDetails` and `GetTransactionBlock` on the public block service.

1. **v1 outputs.** `note_name_b58` is the lock root. `note_data` includes a `lock` entry when the wallet attached one, jammed as `jam([%0 lock])`, and a `name` entry whose bytes are the UTF-8 `.nock` name.
2. **Signers.** Each input's `signer_pubkey_b58` is the Schnorr pubkey from the spend witness. If every signer list is empty, the registrar falls back to the input note name.
3. **Tip.** `GetBlocks` with page size 1 returns `current_height` as the chain tip. A payment at height `H` is buried once `tip - H` is at least `finality_depth`.

The treasury lock root the registrar hashes against is `A3LoWjxurwiyzhkv8sgDv2MVu9PwgWHmqoncXw9GEQ5M3qx46svvadE`.
