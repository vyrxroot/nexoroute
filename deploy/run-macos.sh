#!/usr/bin/env bash
# NEXOROUTE on macOS (MacBook / Mac mini / home server)
set -euo pipefail
cd "$(dirname "$0")/.."
if [ ! -f nexoroute.json ]; then
  cp nexoroute.example.json nexoroute.json
  echo "Created nexoroute.json from example — edit your keys, then re-run."
  exit 0
fi
if [ ! -x target/release/nexoroute ]; then
  echo "Building release binary (first run takes a few minutes)..."
  cargo build --release --locked
fi
echo "NEXOROUTE dashboard: http://127.0.0.1:20128"
exec ./target/release/nexoroute --config ./nexoroute.json
