# Batch executor image: all four language toolchains + the executor binary.
# The executor runs the same runner.sh scripts as the Docker runners, but
# directly (no nested Docker), and persists results to PostgreSQL/S3.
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
# Keep the default local test image small. Batch with S3 needs FEATURES=s3.
ARG FEATURES=""
RUN cargo build --locked --release -j 1 -p cloud-job-runner-executor --features="$FEATURES"

FROM rust:1.94-slim-bookworm
RUN apt-get update && apt-get install -y g++ python3 openjdk-17-jdk-headless bash jq && rm -rf /var/lib/apt/lists/*
COPY runners/ /runners/
RUN mkdir -p /work && chmod 1777 /work
COPY --from=builder /app/target/release/cloud-job-runner-executor /usr/local/bin/executor
USER 65534:65534
CMD ["executor"]
