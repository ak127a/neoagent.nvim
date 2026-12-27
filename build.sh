#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

if ! command -v cargo >/dev/null 2>&1; then
  echo "Error: Rust toolchain (cargo) is required to build neoagent-core." >&2
  echo "Install via https://rustup.rs" >&2
  exit 1
fi

echo "Building neoagent-core (release)..."
cargo build --release --manifest-path "${ROOT_DIR}/core/Cargo.toml"

mkdir -p "${ROOT_DIR}/bin"
cp "${ROOT_DIR}/core/target/release/neoagent-core" "${ROOT_DIR}/bin/neoagent-core"
chmod +x "${ROOT_DIR}/bin/neoagent-core" "${ROOT_DIR}/bin/neoagent"

echo "Built: ${ROOT_DIR}/bin/neoagent-core"
