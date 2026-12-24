#!/usr/bin/env bash
# One-shot production build. The SPA must be built BEFORE cargo, because
# staticfiles.rs embeds web/dist at compile time via include_dir!.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

echo "==> [1/3] install frontend dependencies"
cd "$ROOT/client"
if [ -f package-lock.json ]; then
  npm ci --no-audit --no-fund
else
  npm install --no-audit --no-fund
fi

echo "==> [2/3] build Vue 3 frontend (typecheck + vite build)"
npm run build

echo "==> [3/3] build Rust backend (embeds web/dist)"
cd "$ROOT"
cargo build --release

if [ -f "$ROOT/target/release/singbox-manager-rs.exe" ]; then
  BIN="$ROOT/target/release/singbox-manager-rs.exe"
else
  BIN="$ROOT/target/release/singbox-manager-rs"
fi
echo "==> done: $BIN"
