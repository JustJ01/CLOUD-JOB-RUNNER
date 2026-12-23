#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
mkdir -p .local
chmod 700 .local
if [ ! -f .local/api-keys ]; then
  ( umask 077
    for name in demo guest; do
      key=$(openssl rand -hex 32)
      printf '%s=%s\n' "$name" "$key"
    done > .local/api-keys.new
    chmod 644 .local/api-keys.new
    mv .local/api-keys.new .local/api-keys
  )
fi
