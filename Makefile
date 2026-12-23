.PHONY: build up down logs test check

build:
	sh scripts/init-keys.sh
	docker build -t cloud-job-runner-cpp:latest -f runners/cpp/Dockerfile runners
	docker build -t cloud-job-runner-rust:latest -f runners/rust/Dockerfile runners
	docker build -t cloud-job-runner-python:latest -f runners/python/Dockerfile runners
	docker build -t cloud-job-runner-java:latest -f runners/java/Dockerfile runners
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
