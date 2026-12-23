#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
[ "$(uname -s)" = Linux ] || { echo 'Requires Linux' >&2; exit 1; }
[ "$(id -u)" != 0 ] || { echo 'Use the unprivileged runner account' >&2; exit 1; }
export CJR_DOCKER_SOCKET="${XDG_RUNTIME_DIR:?rootless runtime directory required}/docker.sock"
export DOCKER_HOST="unix://$CJR_DOCKER_SOCKET"
unset DOCKER_CONTEXT
docker info --format '{{json .SecurityOptions}}' | grep -q 'name=rootless' || { echo 'Rootless Docker is required' >&2; exit 1; }
[ "$(docker info --format '{{.CgroupVersion}} {{.CgroupDriver}}')" = '2 systemd' ] || exit 1
docker info --format '{{json .Runtimes}}' | grep -q '"runsc"' || { echo 'Register gVisor as runsc in this rootless daemon' >&2; exit 1; }
export RUNNER_RUNTIME=runsc REQUIRE_ROOTLESS=1
sh scripts/init-keys.sh
make build
docker run --rm --network none --runtime runsc --memory 128m --cpus 1 --pids-limit 64 --entrypoint /bin/true cloud-job-runner-python:latest
docker compose up -d --no-build
