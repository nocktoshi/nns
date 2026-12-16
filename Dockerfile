FROM debian:bookworm-slim AS build
RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates curl build-essential pkg-config protobuf-compiler libssl-dev \
    && rm -rf /var/lib/apt/lists/*
RUN curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --default-toolchain nightly-2026-04-03
ENV PATH=/root/.cargo/bin:$PATH
WORKDIR /src
COPY . .
RUN cargo build --release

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
