FROM rust:1.94-slim-bookworm AS builder
WORKDIR /app
COPY Cargo.toml ./
COPY Cargo.lock ./
COPY api/Cargo.toml api/Cargo.toml
COPY worker/Cargo.toml worker/Cargo.toml
COPY libs/queue/Cargo.toml libs/queue/Cargo.toml
COPY libs/db/Cargo.toml libs/db/Cargo.toml
COPY libs/execution/Cargo.toml libs/execution/Cargo.toml
COPY api/src api/src
COPY worker/src worker/src
COPY libs/queue/src libs/queue/src
COPY libs/db/src libs/db/src
COPY libs/execution/src libs/execution/src
RUN --mount=type=cache,target=/usr/local/cargo/registry --mount=type=cache,target=/app/target,id=cjr-build,sharing=locked \
    find worker/src libs -name '*.rs' -exec touch {} + && \
    cargo build --locked --release -j 1 -p cloud-job-runner-worker && \
    cp /app/target/release/cloud-job-runner-worker /app/bin-worker

FROM docker:29.10.2-cli AS docker-cli

FROM debian:bookworm-slim
COPY --from=builder /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/ca-certificates.crt
COPY --from=docker-cli /usr/local/bin/docker /usr/local/bin/docker
COPY --from=builder /app/bin-worker /usr/local/bin/worker
CMD ["worker"]
