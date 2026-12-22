# /// script
# requires-python = ">=3.11"
# dependencies = ["openant>=1.3"]
# ///
"""Drive a KICKR CLIMB over ANT by impersonating a KICKR. Confirmed working.

The CLIMB takes grade from a KICKR over ANT: a master on the ANT public-key
network, device type 0x76, RF channel 66, period 8192. This stands that master
up on an ANT stick (a RadiANT-flashed nRF52840 here) and:
  - interleaves page 0x76 (identification, with our device number in bytes 4..7)
    so the CLIMB's pairing search can find and adopt us, and
  - broadcasts page 0x01 (grade) for normal operation.

Long-press the CLIMB's center button once to make it search; it adopts this
fake KICKR and then tracks grade. Pairing persists in the CLIMB's flash, so
later runs re-adopt the same device number without another long-press. Type a
grade at the prompt to retune live. Protocol and page formats: docs/climb/ant.md.

Needs libusb; on a Homebrew-free macOS, run with:
  DYLD_FALLBACK_LIBRARY_PATH=$(nix build nixpkgs#libusb1 --no-link --print-out-paths)/lib \\
    uv run stock/ant_fake_kickr.py --grade 0
"""

import argparse
import threading
import time

from openant.easy.channel import Channel
from openant.easy.node import Node

PUBLIC_KEY = [0xE8, 0xE4, 0x21, 0x3B, 0x55, 0x7A, 0x67, 0xC1]
NETWORK = 1
DEVICE_TYPE = 0x76
RF_CHANNEL = 66
PERIOD = 8192

START = time.monotonic()


def log(*a):
    print(f"[{time.monotonic() - START:8.2f}]", *a, flush=True)


def page01(grade_pct, flags):
    value = int(round(grade_pct * 100)) + 20000
    value = max(0, min(0xFFFF, value))
    return [0x01, flags, value & 0xFF, (value >> 8) & 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]


def page76(device_number):
    # The CLIMB's search keeps the 4-byte id at bytes 4..7 and later filters the
    # grade channel on it, so this id must equal our channel-id device number.
    # Bytes 1..3 are not known; zero is accepted.
    dn = device_number & 0xFFFFFFFF
    return [0x76, 0x00, 0x00, 0x00, dn & 0xFF, (dn >> 8) & 0xFF, (dn >> 16) & 0xFF, (dn >> 24) & 0xFF]


def describe(kind, data):
    hexed = " ".join(f"{b:02X}" for b in data[:8])
    extra = ""
    # with extended RX enabled a channel-id flag byte (0x80) and the sender's
    # device number, type and transmission type trail the 8 payload bytes
    if len(data) >= 13 and data[8] & 0x80:
        dev_num = data[9] | (data[10] << 8)
        extra = f"  from dev#{dev_num} (0x{dev_num:04x}) type=0x{data[11]:02x} tx=0x{data[12]:02x}"
    return f"{kind:11s} {hexed}{extra}"


def main():
    p = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    hexint = lambda x: int(x, 0)
    p.add_argument("--device-number", type=hexint, default=0xBEEF,
                   help="our device number; keep it <= 0xFFFF so page 0x76[4:8] and the "
                        "channel id agree (default 0xBEEF)")
    p.add_argument("--trans-type", type=hexint, default=1,
                   help="transmission type. 1 worked; if the CLIMB never locks on after "
                        "adoption, try 5, 0 or 0xA5 (default 1)")
    p.add_argument("--grade", type=float, default=0.0,
                   help="grade percent to broadcast in page 0x01 (default 0)")
    p.add_argument("--flags", type=hexint, default=0x03,
                   help="page 0x01 flags: bit0 enable, bit1 active, bit2 block (default 0x03)")
    p.add_argument("--id-every", type=int, default=4,
                   help="send the page 0x76 identification every Nth message so the "
                        "search can find us; the rest are page 0x01 grade (default 4)")
    p.add_argument("--no-id", action="store_true",
                   help="never send page 0x76 (only grade; use once already paired)")
    p.add_argument("--seconds", type=float, default=0.0,
                   help="run time; 0 means until Ctrl-C (default 0)")
    p.add_argument("--no-extended", action="store_true",
                   help="skip extended RX (do not capture the sender's device id)")
    args = p.parse_args()

    # Mutable so the stdin thread can retune grade/flags live without a restart.
    state = {"grade": args.grade, "flags": args.flags}

    node = Node()
    node.set_network_key(NETWORK, PUBLIC_KEY)
    channel = node.new_channel(Channel.Type.BIDIRECTIONAL_TRANSMIT, network_number=NETWORK)
    channel.set_id(args.device_number, DEVICE_TYPE, args.trans_type)
    channel.set_rf_freq(RF_CHANNEL)
    channel.set_period(PERIOD)
    if not args.no_extended:
        channel.enable_extended_messages(1)

    def on_rx(kind):
        def cb(data):
            # The CLIMB adopting us is the one thing we can observe here: any
            # acknowledged/burst data back, or a broadcast on our channel, means
            # it locked on. Log the full frame so unknown content is visible.
            log(describe(kind, data), "| raw", " ".join(f"{b:02X}" for b in data))
        return cb

    channel.on_broadcast_data = on_rx("broadcast")
    channel.on_acknowledge_data = on_rx("acknowledge")
    channel.on_burst_data = on_rx("burst")

    id_payload = page76(args.device_number)
    tx = [0]

    def on_tx(_data):
        # Re-prime every transmit: the radio repeats the last buffer otherwise,
        # so this both keeps the stream alive and applies a live grade change.
        # Interleave the page 0x76 identification so the CLIMB's search can find
        # us, then page 0x01 grade for normal operation (the grade handler
        # ignores 0x76 and the search ignores 0x01, so mixing them is safe).
        tx[0] += 1
        if (not args.no_id) and args.id_every > 0 and tx[0] % args.id_every == 0:
            channel.send_broadcast_data(id_payload)
        else:
            channel.send_broadcast_data(page01(state["grade"], state["flags"]))
        if tx[0] % 40 == 1:
            log(f"tx {tx[0]}: grade {state['grade']:+.1f}% flags 0x{state['flags']:02x}"
                + ("" if args.no_id else f", id page every {args.id_every}"))

    channel.on_broadcast_tx_data = on_tx

    def control():
        # Type a grade percent and Enter to retune live; 'q' to quit.
        for line in __import__("sys").stdin:
            line = line.strip()
            if line in ("q", "quit"):
                node.stop()
                return
            try:
                state["grade"] = float(line)
                log(f"grade set to {state['grade']:+.1f}%")
            except ValueError:
                log("enter a grade number, or q")

    channel.open()
    channel.send_broadcast_data(id_payload if not args.no_id else page01(state["grade"], state["flags"]))

    log(f"master up: net {NETWORK} (ANT public key), dev#{args.device_number} "
        f"(0x{args.device_number:04x}) type 0x{DEVICE_TYPE:02x} tx {args.trans_type}, "
        f"RF {RF_CHANNEL}, period {PERIOD}")
    log(f"page 0x76 id = {' '.join(f'{b:02X}' for b in id_payload)}")
    log("long-press the CLIMB center button now to make it search. "
        "type a grade + Enter to retune, q to quit ...")

    threading.Thread(target=control, daemon=True).start()
    if args.seconds:
        threading.Timer(args.seconds, node.stop).start()
    try:
        node.start()
    except KeyboardInterrupt:
        pass
    finally:
        try:
            channel.close()
        except Exception:
            pass
        node.stop()
        log("stopped")


main()
