# ℕℕ𝕊

Registrar for `.nock` names. One operator runs it. A name is registered when that operator has seen a confirmed NOCK payment to the treasury and applied it through the registry transition. The accepted steps are an append-only log. Anyone can replay the log, and anyone can re-check each payment against a Nockchain node.

The rules are [`spec/nns.md`](spec/nns.md). The settlement interface is [`docs/settlement.md`](docs/settlement.md). The transition is [`jock/registry.jock`](jock/registry.jock). `make` seals it into `jock/kernel.jam` and executes that jam. [`spec/vectors.json`](spec/vectors.json) locks the transition.

## Host

One command on a VPS installs Docker if needed, pulls the published image, and leaves it running. The registry is stored in `/var/lib/nns` and survives restarts and updates.

```bash
curl -fsSL https://raw.githubusercontent.com/nocktoshi/nns/main/install.sh | sudo sh
```

Then point a DNS A record at that machine and proxy public HTTP to the registrar. The container listens on `127.0.0.1:8088`. Check it with `curl http://127.0.0.1:8088/health`.

```nginx
server {
    listen 80;
    server_name api.nns.id;

    location / {
        proxy_pass http://127.0.0.1:8088;
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto $scheme;
    }
}
```

`NNS_PORT` changes the host port and `NNS_BIND` changes the address. `NNS_DATA` changes the log directory, and `NNS_CHAIN_ENDPOINT` changes the Nockchain node. `NNS_IMAGE` selects a different image than `ghcr.io/nocktoshi/nns:latest`. Run the command again to pull a newer image. The log is kept.

## Build and Run From Source

```bash
make build
./target/release/nns
```

`make build` seals [`jock/kernel.jock`](jock/kernel.jock) with `jonk` and copies the compiler's jet fixture to `jock/jets.jam`. Those jams are build products. `JOCK` is the `sigilante/jock` checkout (default `~/jock`) and `JONK` is the `jonk` binary. The registrar build takes `nockvm`, `nockapp-grpc`, `nockchain-types`, and `noun-serde` from `nockchain/nockchain` `master`, and `jock-nock` from `sigilante/jock` `master`. Installing the published image does not need the compiler.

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

`address` is the base58 name of a note the fee transaction spent. Public transaction details publish that name, not the Schnorr pubkey. `POST /register` only reserves the name. `POST /verify` waits until the transaction is in a block and buried by `finality_depth` blocks. A treasury output's note name must be the lock root `A3LoWjxurwiyzhkv8sgDv2MVu9PwgWHmqoncXw9GEQ5M3qx46svvadE`. The sum of those outputs must cover the fee. Public details do not include note-data, so they do not show which name the payment committed. A configured chain is checked on boot. After that the registrar reloads only a payment the node has not confirmed. If a returned spend disagrees with its log line, the process stops serving names until a later check agrees.

## HTTP

| Method | Path | Result |
| --- | --- | --- |
| GET | `/health` | `{"status":"ok"}` |
| GET | `/status` | Root, size, treasury, finality depth |
| GET | `/resolve?name=` | Resolution `address` and `owner`, or 404 |
| GET | `/resolve?address=` | `{"name"}` for a name that resolves to that address, or 404 |
| GET | `/search?name=` | Price in NOCK, `available`, `pending`, or `registered`, plus owner and resolution address |
| GET | `/search?address=` | Names whose owner is that address, including the current resolution address |
| GET | `/pending` | Reservations, newest first |
| GET | `/verified` | Registrations, newest first |
| GET | `/fee/:name` | Fee in nicks, or 400 |
| GET | `/log` | Accepted steps, including each tx id |
| GET | `/admission` | Chain admission, currently unavailable |
| POST | `/register` | `{address, name}` reserves the name |
| POST | `/verify` | `{address, name}` finalizes it after the buried fee |
| POST | `/gift` | Treasury-signed `{name, address, publicKey, signature, nonce}` gifts a free name |
| POST | `/set-address` | Owner-signed `{name, address, owner, publicKey, signature, nonce}` changes resolution |

`POST /register` answers 400 for a bad name, a bad address, or a name already registered. A repeated reserve returns the original reservation. `POST /verify` answers 400 when nothing is pending or no matching payment is on chain, 402 when the spend is below the fee, 409 when the spend is not final, and 503 when the chain cannot be read. Prices on `/search` are whole NOCK: 5000, 500, and 100. The chain fee is that price in nicks.

## Check a log

```bash
nns verify .nns-data/log.jsonl https://rpc.nockchain.net
```

A log written before names stored a resolution address has old roots. `nns migrate-log` rewrites those roots. Boot refuses a log whose roots were produced by the old hash.

The command loads each tx id from that node. It rejects a line whose owner did not authorize the spend, and a line whose in-block treasury sum is below the logged amount, then replays the line through the registry. Name order remains this registrar's until Nockchain can admit a registration proof. `GET /admission` records that trigger.

## Build

`rust-toolchain.toml` selects the nightly Rust that Nockchain's crates need. The build also needs `protoc` (`brew install protobuf`).

## CI

GitHub Actions fetches `jock-nock` from the private `sigilante/jock` repository. The default Actions token cannot read that repository. `nockchain/nockchain` and `nockasm` are public and need no token.

Create a classic personal access token from the GitHub account that can read `sigilante/jock`, with the **repo** scope. A fine-grained token cannot see another person's private repository, even with collaborator access.

On [nocktoshi/nns](https://github.com/nocktoshi/nns), open **Settings → Secrets and variables → Actions → New repository secret**. Name it `JOCK_READ_TOKEN` and paste the token. The workflow rewrites only `github.com/sigilante/` URLs with that secret.

```bash
make test
make install   # release build, then copies nns to ~/.local/bin
```
