# syntax=docker/dockerfile:1

# ---- Build ----
FROM rust:1-bookworm AS builder
WORKDIR /app

# Cache des dépendances : manifestes seuls + sources bidons.
COPY Cargo.toml Cargo.lock ./
COPY crates/nines-server/Cargo.toml crates/nines-server/
RUN mkdir crates/nines-server/src && echo "fn main() {}" > crates/nines-server/src/main.rs && \
    cargo build --release --locked -p nines-server && \
    rm -rf crates/nines-server/src

# Code réel (+ migrations, embarquées à la compilation par sqlx::migrate!).
COPY crates ./crates
RUN touch crates/nines-server/src/main.rs && cargo build --release --locked -p nines-server

# ---- Runtime ----
FROM debian:bookworm-slim
RUN apt-get update && \
    apt-get install -y --no-install-recommends ca-certificates curl && \
    rm -rf /var/lib/apt/lists/*
COPY --from=builder /app/target/release/nines-server /usr/local/bin/nines-server

ENV PORT=8080 BIND_ADDR=0.0.0.0
EXPOSE 8080
HEALTHCHECK --interval=30s --timeout=3s --start-period=10s --retries=3 \
    CMD curl -fsS "http://127.0.0.1:${PORT}/health" || exit 1
CMD ["nines-server"]
