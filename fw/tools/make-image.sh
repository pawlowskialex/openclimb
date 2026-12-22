#!/usr/bin/env bash
# Builds the firmware and writes the images the web pages and tools/openclimb
# upload, to target/ and ../web/firmware/, then builds the web pages' wasm
# module (../host/build-web.sh):
#   openclimb.bin             the application slot contents from 0x5000
#                             (also kept as target/openclimb-<version>.bin)
#   openclimb-bootloader.bin  the bootloader, from 0x0
#   openclimb-bootstrap.bin   the bootstrap Wahoo's bootloader starts at 0x29000
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root="$here/.."
web="$root/../web/firmware"
# Separate builds: building crates together would merge their dependencies'
# features, and the bootstrap brings its own critical-section implementation.
(cd "$root" && cargo build --release -p openclimb && cargo build --release -p openclimb-bootloader \
  && cargo build --release -p openclimb-bootstrap)
elf="$root/target/thumbv7em-none-eabihf/release"
version=$(grep -m1 '^version' "$root/app/Cargo.toml" | cut -d'"' -f2)
objcopy=$(nix build --no-link --print-out-paths nixpkgs#llvmPackages.bintools)/bin/objcopy
"$objcopy" -O binary "$elf/openclimb" "$root/target/openclimb.bin"
"$objcopy" -O binary "$elf/openclimb-bootloader" "$root/target/openclimb-bootloader.bin"
"$objcopy" -O binary "$elf/openclimb-bootstrap" "$root/target/openclimb-bootstrap.bin"
cp "$root/target/openclimb.bin" "$root/target/openclimb-$version.bin"
mkdir -p "$web"
cp "$root/target/openclimb.bin" "$root/target/openclimb-bootloader.bin" "$root/target/openclimb-bootstrap.bin" "$web/"
rm -f "$web/version.json"
sha() { sha256sum "$web/$1" | cut -d' ' -f1; }
cat > "$web/releases.json" <<EOF
{"latest": "$version", "images": {
  "openclimb.bin": {"path": "openclimb.bin", "sha256": "$(sha openclimb.bin)"},
  "openclimb-bootloader.bin": {"path": "openclimb-bootloader.bin", "sha256": "$(sha openclimb-bootloader.bin)"},
  "openclimb-bootstrap.bin": {"path": "openclimb-bootstrap.bin", "sha256": "$(sha openclimb-bootstrap.bin)"}
}}
EOF
for f in openclimb.bin openclimb-bootloader.bin openclimb-bootstrap.bin; do
  echo "$root/target/$f ($(wc -c < "$root/target/$f") bytes)"
done
"$root/../host/build-web.sh" >/dev/null
echo "web/pkg built"
