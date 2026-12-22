#!/usr/bin/env bash
# Builds the web pages' wasm module into ../web/pkg/. The wasm-bindgen tool
# has to be the version web/Cargo.toml pins: the one on PATH if it is, otherwise
# the one in nixpkgs.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
(cd "$here" && cargo build -p openclimb-web --target wasm32-unknown-unknown --release)
pinned=$(sed -n 's/^wasm-bindgen = "=\(.*\)"$/\1/p' "$here/web/Cargo.toml")
bindgen=wasm-bindgen
if [ "$("$bindgen" --version 2>/dev/null)" != "wasm-bindgen $pinned" ]; then
  bindgen=$(nix build --no-link --print-out-paths nixpkgs#wasm-bindgen-cli)/bin/wasm-bindgen
fi
"$bindgen" --target web --no-typescript --out-dir "$here/../web/pkg" \
  "$here/target/wasm32-unknown-unknown/release/openclimb_web.wasm"
ls -l "$here/../web/pkg"
