# ℕℕ𝕊

Registrar for `.nock` names. One operator runs it. A name is registered when that operator has seen a confirmed NOCK payment to the treasury and applied it through the registry transition. The accepted steps are an append-only log. Anyone can replay the log, and anyone can re-check each payment against a Nockchain node.

The rules are [`spec/nns.md`](spec/nns.md). The settlement interface is [`docs/settlement.md`](docs/settlement.md). The transition is [`jock/registry.jock`](jock/registry.jock). Until `jockc` emits a jam, the process runs the reading in [`src/registry.rs`](src/registry.rs), locked by [`spec/vectors.json`](spec/vectors.json).

## Run

```bash
cargo build --release
./target/release/nns
```

`nns.toml` sets `chain_endpoint` and `finality_depth` (default 10). `NNS_CHAIN_ENDPOINT` overrides the endpoint. With no endpoint the process still serves reads and refuses every registration.

| Variable | Default | Role |
| --- | --- | --- |
| `NNS_DATA_DIR` | `.` | Parent of `.nns-data/log.jsonl` |
| `NNS_CONFIG` | `nns.toml` | Config path |
| `API_PORT` | `3000` | HTTP port |
| `BIND_ADDR` | `127.0.0.1` | HTTP bind address |

Pay the fee in NOCK to `8s29XUK8Do7QWt2MHfPdd1gDSta6db4c3bQrxP1YdJNfXpL3WPzTT5`. `65536` nicks = 1 NOCK. Stem of 1–4 characters is `327680000` nicks, 5–9 is `32768000`, 10–64 is `6553600`.

```bash
curl -s 'http://127.0.0.1:3000/search?name=ab.nock'
curl -s -X POST http://127.0.0.1:3000/register \
  -H 'content-type: application/json' \
  -d '{"address":"<address>","name":"ab.nock"}'
curl -s -X POST http://127.0.0.1:3000/verify \
  -H 'content-type: application/json' \
  -d '{"address":"<address>","name":"ab.nock"}'
curl -s 'http://127.0.0.1:3000/resolve?name=ab.nock'
```

`address` is the base58 Schnorr pubkey that signed the fee transaction (`signer_pubkey_b58` on an input). On a transaction that publishes no signer, `address` is the base58 name of a note that transaction spent. `POST /register` only reserves the name. `POST /verify` waits until the transaction is in a block and buried by `finality_depth` blocks. The treasury output's lock jam must hash to `A3LoWjxurwiyzhkv8sgDv2MVu9PwgWHmqoncXw9GEQ5M3qx46svvadE` (or, when the output has no lock jam, its note name must be that lock root). That output carries one note-data entry, key `name`, whose bytes are the UTF-8 name being registered. The sum of those outputs must cover the fee. A configured chain is checked again on boot and every 30 seconds. If a buried payment no longer matches its log line, the process stops serving names until a later check agrees.

## HTTP

| Method | Path | Result |
| --- | --- | --- |
| GET | `/health` | `{"status":"ok"}` |
| GET | `/status` | Root, size, treasury, finality depth |
| GET | `/resolve?name=` | `{"address"}`, or 404 |
| GET | `/resolve?address=` | `{"name"}` for the oldest registration, or 404 |
| GET | `/search?name=` | Price in NOCK, `available`, `pending`, or `registered` |
| GET | `/search?address=` | That address's pending and verified names |
| GET | `/pending` | Reservations, newest first |
| GET | `/verified` | Registrations, newest first |
| GET | `/fee/:name` | Fee in nicks, or 400 |
| GET | `/log` | Accepted steps, including each tx id |
| GET | `/admission` | Chain admission, currently unavailable |
| POST | `/register` | `{address, name}` reserves the name |
| POST | `/verify` | `{address, name}` finalizes it after the buried fee |

`POST /register` answers 400 for a bad name, a bad address, or a name already registered. A repeated reserve returns the original reservation. `POST /verify` answers 400 when nothing is pending or no matching payment is on chain, 402 when the spend is below the fee, 409 when the spend is not final, and 503 when the chain cannot be read. Prices on `/search` are whole NOCK: 5000, 500, and 100. The chain fee is that price in nicks.

## Check a log

```bash
nns verify .nns-data/log.jsonl https://rpc.nockchain.net
```

The command loads each tx id from that node. It rejects a line whose owner did not authorize the spend, and a line whose in-block treasury sum is below the logged amount, then replays the line through the registry. Name order remains this registrar's until Nockchain can admit a registration proof. `GET /admission` records that trigger.

## Build

`rust-toolchain.toml` selects the nightly Rust that Nockchain's crates need. The build also needs `protoc` (`brew install protobuf`).

```bash
cargo test
make install   # release build, then copies nns to ~/.local/bin
```
