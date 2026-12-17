# syntax=docker/dockerfile:1
FROM debian:bookworm-slim AS build
RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates curl build-essential pkg-config protobuf-compiler libssl-dev git \
    && rm -rf /var/lib/apt/lists/*
RUN curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --default-toolchain nightly-2026-04-03
ENV PATH=/root/.cargo/bin:$PATH
# Cargo fetches jock-nock from the private sigilante/jock repo when
# building from source. make seals jock/kernel.jam from the .jock
# sources and copies the compiler's jets. The token is a BuildKit
# secret, not a layer:
#   docker build --secret id=jock_token,env=GITHUB_TOKEN .
WORKDIR /src
COPY . .
RUN --mount=type=secret,id=jock_token \
    git config --global url."https://x-access-token:$(cat /run/secrets/jock_token)@github.com/sigilante/".insteadOf "https://github.com/sigilante/" \
    && git clone --depth 1 https://github.com/sigilante/jock.git /jock \
    && cargo build --release --manifest-path /jock/crates/jonk/Cargo.toml -p jock-cli \
    && JOCK=/jock JONK=/jock/crates/jonk/target/release/jonk make kernel \
    && cargo build --release

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/*
COPY --from=build /src/target/release/nns /usr/local/bin/nns
COPY nns.toml /app/nns.toml
COPY seed/log.jsonl /app/seed/log.jsonl
WORKDIR /app
ENV PORT=8080
ENV BIND_ADDR=0.0.0.0
ENV NNS_DATA_DIR=/data
ENV NNS_CONFIG=/app/nns.toml
ENV NNS_CHAIN_ENDPOINT=https://rpc.nockchain.net
EXPOSE 8080
CMD ["nns"]
