# Running the registrar

```bash
cargo build --release
./target/release/nns
```

`nns.toml` sets `chain_endpoint` and `finality_depth` (default 10). `NNS_CHAIN_ENDPOINT` overrides the endpoint. With no endpoint the process serves a local log and refuses every registration. With an endpoint, boot reloads every logged tx id and refuses to serve if a line is not buried, the owner did not authorize the spend, the spend does not commit the logged name, or the treasury sum is below the logged amount. The same check runs every 30 seconds. A failure stops name reads and registrations until a later check agrees.

| Variable | Default | Role |
| --- | --- | --- |
| `NNS_DATA_DIR` | `.` | Parent of `.nns-data/log.jsonl` |
| `NNS_CONFIG` | `nns.toml` | Config path |
| `API_PORT` | `3000` | HTTP port |
| `BIND_ADDR` | `127.0.0.1` | HTTP bind address |

The rules are [spec/nns.md](../spec/nns.md). The HTTP surface and the fee table are in the [README](../README.md).

```bash
nns verify .nns-data/log.jsonl https://rpc.nockchain.net
```
