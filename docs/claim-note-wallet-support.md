# Committing a name on the fee transaction

Registration is `POST /register` after a buried treasury payment. The payment has to commit the name. A watcher who only knows the tx id and the signer cannot choose a different one.

On an output that pays the treasury, add one note-data entry:

| Key | Bytes |
| --- | --- |
| `name` | UTF-8 name, for example `ab.nock` |
| `lock` | `jam([%0 lock])` of the treasury lock, when the wallet includes it |

The lock must hash to `A3LoWjxurwiyzhkv8sgDv2MVu9PwgWHmqoncXw9GEQ5M3qx46svvadE`. If the output has no `lock` entry, its note name must already be that lock root. v1 `GetTransactionDetails` sets the note name from the lock root. The treasury address `8s29XUK8Do7QWt2MHfPdd1gDSta6db4c3bQrxP1YdJNfXpL3WPzTT5` is the kernel atom, not a note name.

The spend must commit exactly one distinct `name`. `owner` on the HTTP request must be a `signer_pubkey_b58` from an input, or an input note name when the transaction publishes no signer.

The fee table and the HTTP call are in the [README](../README.md).
