# syntax=docker/dockerfile:1

# ---- Build ----
FROM rust:1-bookworm AS builder
WORKDIR /app

# Cache des dépendances : manifestes seuls + sources bidons.
COPY Cargo.toml Cargo.lock ./
COPY crates/nines-server/Cargo.toml crates/nines-server/
COPY crates/nines-cli/Cargo.toml crates/nines-cli/
RUN for c in nines-server nines-cli; do mkdir crates/$c/src && echo "fn main() {}" > crates/$c/src/main.rs; done && \
    cargo build --release --locked -p nines-server -p nines-cli && \
    rm -rf crates/nines-server/src crates/nines-cli/src

# Code réel (+ migrations, embarquées à la compilation par sqlx::migrate!).
COPY crates ./crates
RUN touch crates/nines-server/src/main.rs crates/nines-cli/src/main.rs && \
    cargo build --release --locked -p nines-server -p nines-cli

# ---- Runtime ----
FROM debian:bookworm-slim
RUN apt-get update && \
    apt-get install -y --no-install-recommends ca-certificates curl && \
    rm -rf /var/lib/apt/lists/*
COPY --from=builder /app/target/release/nines-server /usr/local/bin/nines-server
# Client en ligne de commande : `docker compose exec server nines status`.
COPY --from=builder /app/target/release/nines /usr/local/bin/nines

ENV PORT=8080 BIND_ADDR=0.0.0.0
EXPOSE 8080
HEALTHCHECK --interval=30s --timeout=3s --start-period=10s --retries=3 \
    CMD curl -fsS "http://127.0.0.1:${PORT}/health" || exit 1
CMD ["nines-server"]
