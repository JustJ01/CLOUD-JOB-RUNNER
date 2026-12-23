.PHONY: build up down logs test check

build:
	sh scripts/init-keys.sh
	docker build -t cloud-job-runner-cpp:latest runners/cpp
	docker build -t cloud-job-runner-rust:latest runners/rust
	docker build -t cloud-job-runner-python:latest runners/python
	docker build -t cloud-job-runner-java:latest runners/java
	docker compose build

up: build
	docker compose up -d

down:
	docker compose down

logs:
	docker compose logs -f

test:
	cargo test --workspace --all-features --all-targets -j 1

check:
	cargo fmt --all -- --check
	cargo clippy --workspace --all-features --all-targets -j 1 -- -D warnings
