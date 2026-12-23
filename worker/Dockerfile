FROM rust:1.94-slim-bookworm AS builder
WORKDIR /app
COPY Cargo.toml ./
COPY Cargo.lock ./
COPY api/Cargo.toml api/Cargo.toml
COPY worker/Cargo.toml worker/Cargo.toml
COPY executor/Cargo.toml executor/Cargo.toml
COPY libs/storage/Cargo.toml libs/storage/Cargo.toml
COPY libs/queue/Cargo.toml libs/queue/Cargo.toml
COPY libs/db/Cargo.toml libs/db/Cargo.toml
COPY libs/execution/Cargo.toml libs/execution/Cargo.toml
COPY api/src api/src
COPY worker/src worker/src
COPY executor/src executor/src
COPY libs/storage/src libs/storage/src
COPY libs/queue/src libs/queue/src
COPY libs/db/src libs/db/src
COPY libs/execution/src libs/execution/src
# Optional cargo features (space-separated, e.g. "s3 sqs batch"). Empty
# (default) builds exactly like before - no AWS code is compiled in.
ARG FEATURES=""
RUN --mount=type=cache,target=/usr/local/cargo/registry --mount=type=cache,target=/app/target,id=cjr-build,sharing=locked \
    find worker/src libs -name '*.rs' -exec touch {} + && \
    cargo build --locked --release -j 1 --features "$FEATURES" -p cloud-job-runner-worker && \
    cp /app/target/release/cloud-job-runner-worker /app/bin-worker

FROM docker:29.8.1-cli AS docker-cli

FROM debian:bookworm-slim
# The AWS SDK loads system trust roots for SQS, S3 and Batch HTTPS requests.
COPY --from=builder /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/ca-certificates.crt
COPY --from=docker-cli /usr/local/bin/docker /usr/local/bin/docker
COPY --from=builder /app/bin-worker /usr/local/bin/worker
CMD ["worker"]
