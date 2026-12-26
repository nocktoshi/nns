# Running the registrar

On a VPS, one command installs Docker if needed and starts the published registrar image. That image already contains the kernel jam. The name log stays in `/var/lib/nns`.

```bash
curl -fsSL https://raw.githubusercontent.com/nocktoshi/nns/main/install.sh | sudo sh
```

Point a DNS A record at the machine and proxy public HTTP to the registrar with nginx. The container listens on `127.0.0.1:8088`, leaving port 80 free. `curl http://127.0.0.1:8088/health` should return `{"status":"ok"}`.

```nginx
server {
    listen 80;
    server_name api.example.com;

    location / {
        proxy_pass http://127.0.0.1:8088;
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto $scheme;
    }
}
```

Run the install command again to update the image without deleting the log. That update replaces only the registrar container. A local node keeps its own data directory and continues the sync it already started.

To build and run it yourself:

```bash
make build
./target/release/nns
```

`nns.toml` sets `chain_endpoint` and `finality_depth` (default 10). `NNS_CHAIN_ENDPOINT` overrides the endpoint. With no endpoint the process serves a local log and refuses every registration. With an endpoint, boot reloads every logged tx id. If the node has not returned a spend yet, or the spend is not buried, the process still serves, and that name stays `pending` until the payment is verified. It refuses to serve if a returned spend was not authorized by the owner, or the treasury sum is below the logged amount. After boot, the registrar reloads only those unconfirmed payments, every 30 seconds, and stops asking once a payment is buried. The registrar paces those reads so a public node does not answer 429, and a payment check waits out that limit. A returned spend that disagrees stops name reads and registrations until a later check agrees.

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
