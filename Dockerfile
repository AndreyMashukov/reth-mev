# Stage 1: Build
FROM rust:1.88-bookworm AS builder

# Install build dependencies (reth needs these)
RUN apt-get update && apt-get install -y \
    libclang-dev \
    pkg-config \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app
COPY Cargo.toml Cargo.lock ./
COPY src/ ./src/

RUN cargo build --release

# Stage 2: Runtime
FROM debian:bookworm-slim

RUN apt-get update && apt-get install -y ca-certificates && rm -rf /var/lib/apt/lists/*

COPY --from=builder /app/target/release/reth-mev /usr/local/bin/reth-mev

ENTRYPOINT ["reth-mev"]
