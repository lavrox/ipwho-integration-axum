#!/usr/bin/env bash
# Packs the crate, then builds the example in a new project against the packed
# copy, the way a user would, and calls it. No key, nothing is sent to the API.
set -euo pipefail

repo=$(cd "$(dirname "$0")/.." && pwd)
work=$(mktemp -d)
server=
trap '[ -z "$server" ] || kill "$server"; rm -rf "$work"' EXIT

cd "$repo"
cargo package --allow-dirty
tar -xzf target/package/ipwho-axum-0.1.0.crate -C "$work"

export CARGO_TARGET_DIR="$repo/target/user"
cargo new --quiet --vcs none "$work/user"
cd "$work/user"
cargo add ipwho-axum --path "$work/ipwho-axum-0.1.0"
cargo add axum@0.8
cargo add serde_json@1
cargo add tokio@1 --features macros,net,rt-multi-thread
cp "$work/ipwho-axum-0.1.0/examples/server.rs" src/main.rs
cargo build

IPWHO_API_KEY=ci-not-a-key PORT=3000 "$CARGO_TARGET_DIR/debug/user" &
server=$!
body=$(curl --silent --show-error --fail --retry 30 --retry-delay 1 --retry-connrefused http://127.0.0.1:3000/)
echo "$body"
echo "$body" | grep -q '"error":"no_public_ip"'
echo "The packed crate works."
