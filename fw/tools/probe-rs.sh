#!/usr/bin/env bash
# Runs probe-rs from nixpkgs without installing it.
set -euo pipefail
exec "$(nix build --no-link --print-out-paths nixpkgs#probe-rs-tools)/bin/probe-rs" "$@"
