# /// script
# requires-python = ">=3.11"
# dependencies = ["bleak>=0.22"]
# ///
"""Send single commands of the KICKR CLIMB's Bluetooth protocol and show the replies.

For exploring the protocol in docs/climb/bluetooth.md on a Climb running
Wahoo's firmware; `climb_control.py` is the simple way to set a grade.

Modes (run with the mast free, no bike):
  query      does not move: the information queries and the 0x30 reads
  grade      0x30 12 <grade>: the firmware's own closed-loop grade; MOVES
  drive      0x30 <subop> for --hold seconds, then 0x30 09. Only subop 0x05
             (--arg <int16>, sign = direction, magnitude = level) MOVES, and
             it has no travel limits
  findends   drive 0x05 in bursts to each mechanical end and report the range
             of the position sensor; MOVES, into both stops
  goto       closed loop on the host: drive 0x05 toward a raw position
             (--target); MOVES

Position readings (raw, 12-bit) arrive as `31 <sub> <status> <lo> <hi>` while
a 0x30 04 or 0x30 12 command is active.

  uv run stock/test_drive.py query
"""

import argparse
import asyncio
import time

from bleak import BleakClient, BleakScanner

BASE = "a026{:04x}-0a7d-4ab3-97fa-f1500f9feb8b"
E002 = BASE.format(0xE002)  # command: write-without-response + notify
E004 = BASE.format(0xE004)  # notify

start = time.monotonic()
positions: list[int] = []


def log(tag: str, data: bytes) -> None:
    print(f"[{time.monotonic() - start:7.3f}] {tag}: {data.hex(' ')}  {decode(data)}")


def decode(d: bytes) -> str:
    if len(d) < 3 or d[0] != 0x01:
        return ""
    op, status = d[1], d[2]
    st = {1: "ok", 2: "fail"}.get(status, f"status={status}")
    if op == 0x30 and len(d) >= 4:
        return f"reply 0x30 {st} sub=0x{d[3]:02x} payload={d[4:].hex(' ')}"
    return f"reply op=0x{op:02x} {st} payload={d[3:].hex(' ')}"


def on_notify(label: str):
    def handler(_char, data: bytearray) -> None:
        d = bytes(data)
        # streaming telemetry frame: 31 <sub> <status> <pos-lo> <pos-hi>
        if len(d) >= 5 and d[0] == 0x31:
            positions.append(d[3] | (d[4] << 8))
        else:
            log(f"notify {label}", d)
    return handler


async def send(client: BleakClient, data: bytes, note: str = "") -> None:
    log(f"write {note}".rstrip(), data)
    await client.write_gatt_char(E002, data, response=False)
    await asyncio.sleep(0.4)


async def run_query(client: BleakClient) -> None:
    for op in (0x20, 0x21, 0x22, 0x23):
        await send(client, bytes([op]), f"status 0x{op:02x}")
    await send(client, bytes([0x30, 0x01]), "0x30 keepalive")
    await send(client, bytes([0x30, 0x03]), "0x30 query-bool")
    await send(client, bytes([0x30, 0x11]), "0x30 read serial and name")
    await send(client, bytes([0x30, 0xF0]), "0x30 read-log0")
    await send(client, bytes([0x30, 0xF1]), "0x30 read-log1")




async def run_drive(client: BleakClient, subop: int, hold: float, arg: int | None = None) -> None:
    frame = bytes([0x30, subop])
    if arg is not None:
        frame += (arg & 0xFFFF).to_bytes(2, "little", signed=False)
    await send(client, frame, f"open-loop 0x{subop:02x} arg={arg} START")
    await asyncio.sleep(hold)
    await send(client, bytes([0x30, 0x09]), "STOP")




async def probe_position(client: BleakClient, note: str) -> int | None:
    before = len(positions)
    await client.write_gatt_char(E002, bytes([0x30, 0x04]), response=False)
    await asyncio.sleep(0.3)
    await client.write_gatt_char(E002, bytes([0x30, 0x09]), response=False)
    await asyncio.sleep(0.2)
    sample = positions[before:]
    pos = round(sum(sample) / len(sample)) if sample else None
    print(f"    position {note}: {('0x%04x' % pos) if pos is not None else 'no telemetry'} ({len(sample)} samples)")
    return pos






async def drive_to_end(client: BleakClient, arg: int, label: str, level_burst: float,
                       settle: int = 6, max_bursts: int = 25) -> int | None:
    frame = bytes([0x30, 0x05]) + (arg & 0xFFFF).to_bytes(2, "little")
    prev = await probe_position(client, f"{label} start")
    moved = False
    stable = 0
    pos = prev
    for i in range(max_bursts):
        await client.write_gatt_char(E002, frame, response=False)
        await asyncio.sleep(level_burst)
        await client.write_gatt_char(E002, bytes([0x30, 0x09]), response=False)
        await asyncio.sleep(0.25)
        pos = await probe_position(client, f"{label} #{i + 1}")
        if pos is None or prev is None:
            prev = pos
            continue
        if abs(pos - prev) > settle:
            moved = True
            stable = 0
        elif moved:
            stable += 1
            if stable >= 2:
                print(f"    {label}: END at 0x{pos:04x} after {i + 1} bursts")
                return pos
        prev = pos
    print(f"    {label}: did not settle (moved={moved}); last 0x{pos:04x}" if pos is not None
          else f"    {label}: no telemetry")
    return pos


async def run_findends(client: BleakClient, level: int, burst: float) -> None:
    bottom = await drive_to_end(client, level, "DOWN", burst)
    top = await drive_to_end(client, -level, "UP", burst)
    if bottom is not None and top is not None:
        print(f"--- travel range: down=0x{bottom:04x} ({bottom})  up=0x{top:04x} ({top})  "
              f"span={abs(top - bottom)} counts ---")


async def run_goto(client: BleakClient, target: int, tol: int = 25,
                   level: int = 35, max_iter: int = 50) -> None:
    target = max(560, min(3400, target))
    pos = None
    for i in range(max_iter):
        pos = await probe_position(client, f"goto #{i + 1} -> 0x{target:04x}")
        if pos is None:
            continue
        err = target - pos
        if abs(err) <= tol:
            print(f"    REACHED 0x{pos:04x} (target 0x{target:04x}, err {err})")
            return
        arg = -level if err > 0 else level        # err>0: pot too low -> drive up (negative arg)
        burst = 0.25 if abs(err) < 150 else 0.55
        await client.write_gatt_char(E002, bytes([0x30, 0x05]) + (arg & 0xFFFF).to_bytes(2, "little"), response=False)
        await asyncio.sleep(burst)
        await client.write_gatt_char(E002, bytes([0x30, 0x09]), response=False)
        await asyncio.sleep(0.2)
    print(f"    goto: did not converge; last 0x{pos:04x}" if pos is not None else "    goto: no telemetry")


async def run_grade(client: BleakClient, pct: float, hold: float) -> None:
    val = int(round(pct * 100)) + 20000
    frame = bytes([0x30, 0x12]) + val.to_bytes(2, "little")
    deadline = time.monotonic() + hold
    while time.monotonic() < deadline:
        await send(client, frame, f"native grade {pct:+.1f}%")
        await asyncio.sleep(1.0)
    await send(client, bytes([0x30, 0x09]), "STOP")
    if positions:
        print(f"    position first=0x{positions[0]:04x} last=0x{positions[-1]:04x}")


async def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("mode", choices=["query", "drive", "grade", "findends", "goto"], default="query", nargs="?")
    parser.add_argument("--target", type=lambda s: int(s, 0), default=1980, help="target pot value for goto")
    parser.add_argument("--level", type=lambda s: int(s, 0), default=40, help="drive level for findends")
    parser.add_argument("--burst", type=float, default=1.0, help="seconds per drive burst in findends")
    parser.add_argument("--subop", type=lambda s: int(s, 0), default=0x04, help="open-loop sub-op for drive mode")
    parser.add_argument("--arg", type=lambda s: int(s, 0), default=None, help="int16 arg for drive sub-ops that take one (e.g. 0x05)")
    parser.add_argument("--hold", type=float, default=1.5, help="seconds to hold the drive")
    parser.add_argument("--grade", type=float, default=0.0, help="grade %% for grade mode")
    parser.add_argument("--name", default="CLIMB")
    parser.add_argument("--timeout", type=float, default=15.0)
    args = parser.parse_args()

    print(f"scanning for {args.name!r} ...")
    device = await BleakScanner.find_device_by_filter(
        lambda d, adv: args.name.lower() in ((adv.local_name or d.name or "")).lower(),
        timeout=args.timeout,
    )
    if device is None:
        print("not found (is it powered on and in range?)")
        return

    print(f"connecting to {device.address} ({device.name})")
    async with BleakClient(device) as client:
        for uuid, label in ((E002, "e002"), (E004, "e004")):
            try:
                await client.start_notify(uuid, on_notify(label))
            except Exception as error:
                print(f"start_notify {label} failed: {error}")
        await asyncio.sleep(0.3)
        print(f"--- mode: {args.mode} ---")
        if args.mode == "query":
            await run_query(client)
        elif args.mode == "drive":
            await run_drive(client, args.subop, args.hold, args.arg)
        elif args.mode == "grade":
            await run_grade(client, args.grade, args.hold)
        elif args.mode == "findends":
            await run_findends(client, args.level, args.burst)
        elif args.mode == "goto":
            await run_goto(client, args.target)
        await asyncio.sleep(1.0)
        if positions:
            print(f"--- position stream: {len(positions)} samples, "
                  f"min=0x{min(positions):04x} max=0x{max(positions):04x} "
                  f"range={max(positions) - min(positions)} counts ---")
        print("--- done ---")


asyncio.run(main())
