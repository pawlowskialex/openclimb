#!/usr/bin/env bash
# Writes a backup made by backup.sh back over the whole flash, returning the
# Climb to the state it was in when the backup was taken. UICR is not touched;
# installing openclimb does not change it.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
probe="$here/probe-rs.sh"
chip=nRF52832_xxAA
speed=${SWD_SPEED:-8000}
backup=${1:?usage: restore.sh <backup dir>}
(cd "$backup" && shasum -a 256 -c SHA256SUMS)
"$probe" download --chip "$chip" --speed "$speed" --verify --binary-format bin --base-address 0 "$backup/flash.bin"
"$probe" reset --chip "$chip" --speed "$speed"
echo "restored $backup"
