#!/usr/bin/env bash
# First install over SWD: bootloader at 0x0, an erased bootloader-state page,
# then the application. Refuses to run without a backup in ../../backups.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
probe="$here/probe-rs.sh"
chip=nRF52832_xxAA
root="$here/.."
if ! ls "$here"/../../backups/*/flash.bin >/dev/null 2>&1; then
  echo "no backup found; run tools/backup.sh first" >&2
  exit 1
fi
(cd "$root" && cargo build --release -p openclimb-bootloader && cargo build --release -p openclimb)
elf="$root/target/thumbv7em-none-eabihf/release"
blank=$(mktemp) && head -c 4096 /dev/zero | tr '\0' '\377' > "$blank"
"$probe" download --chip "$chip" --speed "${SWD_SPEED:-8000}" --verify "$elf/openclimb-bootloader"
"$probe" download --chip "$chip" --speed "${SWD_SPEED:-8000}" --verify --binary-format bin --base-address 0x4000 "$blank"
"$probe" download --chip "$chip" --speed "${SWD_SPEED:-8000}" --verify "$elf/openclimb"
"$probe" reset --chip "$chip" --speed "${SWD_SPEED:-8000}"
rm "$blank"
echo "installed; follow the logs with: tools/probe-rs.sh attach --chip $chip $elf/openclimb"
