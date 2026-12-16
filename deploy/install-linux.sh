#!/usr/bin/env bash
# NEXOROUTE installer for Linux VPS / dedicated / home server.
# Usage: sudo bash deploy/install-linux.sh
set -euo pipefail
cd "$(dirname "$0")/.."

if ! command -v cargo >/dev/null 2>&1; then
  echo "Rust not found. Install: curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh"
  exit 1
fi
echo "Building NEXOROUTE (release)..."
cargo build --release --locked

id nexoroute >/dev/null 2>&1 || useradd -r -s /usr/sbin/nologin nexoroute || true
install -d -o nexoroute -g nexoroute /opt/nexoroute
install -m 0755 target/release/nexoroute /opt/nexoroute/nexoroute
if [ ! -f /opt/nexoroute/nexoroute.json ]; then
  install -m 0640 -o nexoroute -g nexoroute nexoroute.example.json /opt/nexoroute/nexoroute.json
  echo "Installed example config at /opt/nexoroute/nexoroute.json — edit keys there."
fi
install -m 0644 deploy/nexoroute.service /etc/systemd/system/nexoroute.service
systemctl daemon-reload
systemctl enable --now nexoroute
echo "Done. Dashboard: http://127.0.0.1:20128  (logs: journalctl -u nexoroute -f)"
