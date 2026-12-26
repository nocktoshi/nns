# Checking a registration

`light_verify` and the accumulator snapshot are gone. A wallet checks a name with `GET /resolve?name=` and checks the published log against a Nockchain node. Registration is `POST /register` then `POST /verify`, the same two calls as `https://api.nocknames.com`.

```bash
curl -s http://127.0.0.1:3000/resolve/ab.nock
nns verify .nns-data/log.jsonl https://rpc.nockchain.net
```

`nns verify` drops the log when any line fails one of these:

- the tx is missing, or not in a block, or not buried by `finality_depth` (default 10)
- the logged owner is not an input note name on the spend
- an observation that lists committed names does not list exactly the logged name
- the in-block treasury sum is below the logged amount
- replaying the line through [spec/nns.md](../spec/nns.md) disagrees with the logged root

The treasury output counts when its note name is the lock root `A3LoWjxurwiyzhkv8sgDv2MVu9PwgWHmqoncXw9GEQ5M3qx46svvadE`.

The registrar runs this check on boot. After that it reloads only a payment the node has not confirmed. `nns verify` reloads every `tx-id`. While a returned spend disagrees with the log, `/resolve` and `/register` answer 503.
