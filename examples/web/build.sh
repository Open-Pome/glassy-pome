#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."

cargo build --target wasm32-unknown-unknown --release -p web-example

bindgen="${WASM_BINDGEN:-wasm-bindgen}"
if ! command -v "$bindgen" >/dev/null 2>&1; then
  version="$(awk '/^name = "wasm-bindgen"$/{getline; gsub(/version = "|"/, ""); print; exit}' Cargo.lock)"
  echo "wasm-bindgen-cli not found. Install it with:" >&2
  echo "  cargo install wasm-bindgen-cli --version $version" >&2
  exit 1
fi

"$bindgen" --target web --no-typescript --out-dir examples/web/pkg \
  target/wasm32-unknown-unknown/release/web_example.wasm
