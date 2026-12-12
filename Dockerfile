# syntax=docker/dockerfile:1

FROM rust:slim-bookworm AS builder
WORKDIR /app

# Cache dependencies first
COPY Cargo.toml Cargo.lock ./
RUN mkdir -p src && echo "fn main() {}" > src/main.rs
RUN cargo build --release && rm -rf src

# Build application
COPY src ./src
COPY migrations ./migrations
COPY static ./static
RUN touch src/main.rs && cargo build --release

FROM debian:bookworm-slim AS runtime
WORKDIR /app

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && useradd -r -u 10001 -m appuser

COPY --from=builder /app/target/release/grocery-auth-api /app/grocery-auth-api
COPY --from=builder /app/static /app/static
COPY --from=builder /app/migrations /app/migrations

RUN chown -R appuser:appuser /app
USER appuser

ENV PORT=3000
ENV RUST_LOG=grocery_auth_api=info,tower_http=info
ENV ZEPTO_MCP_URL=https://mcp.zepto.co.in/mcp
ENV LLM_BASE_URL=http://127.0.0.1:11434/v1

EXPOSE 3000

HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
    CMD sh -c 'curl -fsS "http://127.0.0.1:${PORT:-3000}/health" || exit 1'

CMD ["/app/grocery-auth-api"]
