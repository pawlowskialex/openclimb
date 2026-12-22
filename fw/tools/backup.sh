#!/usr/bin/env bash
# Reads the Climb's whole flash, UICR and FICR over SWD and writes them to
# ../../backups/<date>/. Nothing on the device is changed. Every 4 KB chunk is
# read until two consecutive reads agree, so a marginal SWD connection costs
# retries instead of a corrupt backup. RESUME=<backup dir> continues an
# interrupted run, keeping the chunks it already has.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
probe="$here/probe-rs.sh"
chip=nRF52832_xxAA
speed=${SWD_SPEED:-8000}
out=${RESUME:-"$here/../../backups/$(date +%Y%m%d-%H%M%S)"}
mkdir -p "$out/chunks"

# Halting the CPU first stops the running firmware's radio and ADC activity,
# which makes reads over a marginal connection succeed far more often.
read_once() { # address words file
  "$probe" write --chip "$chip" --speed "$speed" b32 0xE000EDF0 0xA05F0003 >/dev/null 2>&1 || true
  "$probe" read --chip "$chip" --speed "$speed" -o "$3" -f binary b32 "$1" "$2" >/dev/null 2>&1
}

read_agreed() { # address words file [max tries]
  local a="$3.a" b="$3.b" tries=0 max=${4:-20}
  [ -s "$3" ] && return 0
  while [ "$tries" -lt "$max" ]; do
    tries=$((tries + 1))
    [ "$tries" -gt 1 ] && sleep 0.2
    read_once "$1" "$2" "$a" || continue
    read_once "$1" "$2" "$b" || continue
    if cmp -s "$a" "$b"; then
      mv "$a" "$3" && rm -f "$b"
      return 0
    fi
  done
  rm -f "$a" "$b"
  return 1
}

# A 4 KB read fails if any of its 1024 transfers is corrupted; on a marginal
# connection fall back to 256-byte pieces, which each get their own retries.
read_chunk() { # address words file
  read_agreed "$1" "$2" "$3" 4 && return 0
  local piece=64 off=0 parts=()
  while [ "$off" -lt "$2" ]; do
    local addr part
    addr=$(printf '0x%08x' $(($1 + off * 4)))
    part="$3.$addr"
    if ! read_agreed "$addr" "$piece" "$part" 30; then
      echo "$addr never read the same twice; check the SWD wiring, then rerun with RESUME=$out" >&2
      exit 1
    fi
    parts+=("$part")
    off=$((off + piece))
  done
  cat "${parts[@]}" > "$3" && rm -f "${parts[@]}"
}

read_region() { # name address bytes
  local name=$1 base=$2 bytes=$3 chunk=4096 off=0
  : > "$out/$name.bin"
  while [ "$off" -lt "$bytes" ]; do
    local n=$((bytes - off < chunk ? bytes - off : chunk))
    local addr
    addr=$(printf '0x%08x' $((base + off)))
    read_chunk "$addr" $((n / 4)) "$out/chunks/$name-$addr.bin"
    cat "$out/chunks/$name-$addr.bin" >> "$out/$name.bin"
    off=$((off + n))
    printf '\r%s: %d/%d bytes' "$name" "$off" "$bytes" >&2
  done
  echo >&2
}

read_region flash 0x00000000 524288
read_region uicr  0x10001000 528
read_region ficr  0x10000000 1024
rm -r "$out/chunks"

if [ "$(od -An -v -tx1 "$out/flash.bin" | tr -d ' \nf' | wc -c)" -lt 1000 ]; then
  echo "flash read back as erased; the chip is probably read-protected" >&2
  exit 1
fi
# The stock application is public, so it shows whether the reads are correct:
# a connection that corrupts the same bits every time passes the two-read check.
# The file ends with a CRC-16 that the update process does not write to flash.
stock="$here/../../firmware/v1.0.4/Prod00034_HW003_KICKR_CLIMB_1.1.0.4.bin"
if [ -f "$stock" ]; then
  size=$(($(wc -c < "$stock") - 2))
  if ! cmp -s <(tail -c +$((0x29000 + 1)) "$out/flash.bin" | head -c "$size") <(head -c "$size" "$stock"); then
    echo "the application area does not match the stock 1.0.4 file; reads are corrupted, do not trust this backup" >&2
    exit 1
  fi
  echo "application area matches the stock 1.0.4 file" >&2
fi
(cd "$out" && shasum -a 256 ./*.bin > SHA256SUMS)
echo "backup written to $out"
cat "$out/SHA256SUMS"
