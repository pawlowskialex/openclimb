# /// script
# requires-python = ">=3.11"
# dependencies = ["bleak>=0.22"]
# ///
"""Manual grade/tilt control for a Wahoo KICKR CLIMB over BLE, no KICKR needed.

Commands on characteristic a026e002 (firmware 1.0.4; docs/climb/bluetooth.md):
  grade:    write 0x30 0x12 <u16 LE = grade% * 100 + 20000>
            The firmware drives to that grade with its own closed loop and
            factory calibration. It stops 3 s after the last command, so the
            command is repeated until the reply reports the grade reached.
            reply 01 30 01 12 00            = still moving
            reply 01 30 01 12 01 <u16 ms>   = reached, with travel time
  stop:     write 0x30 0x09
  position: 0x31 <sub> <status> <lo> <hi> notifications (raw pot), streamed
            while a 0x30 0x12 or 0x30 0x04 command is active

Usage:
  uv run stock/climb_control.py --grade 5   # move to +5% and hold, then exit
  uv run stock/climb_control.py             # interactive: type a grade, Enter
"""

import argparse
import asyncio

from bleak import BleakClient, BleakScanner

BASE = "a026{:04x}-0a7d-4ab3-97fa-f1500f9feb8b"
E002 = BASE.format(0xE002)

GRADE_MIN = -10.0
GRADE_MAX = 20.0


class Climb:
    def __init__(self, client: BleakClient) -> None:
        self.client = client
        self.position: int | None = None
        self._reached: int | None = None

    def _on_notify(self, _char, data: bytearray) -> None:
        d = bytes(data)
        if len(d) >= 5 and d[0] == 0x31:
            self.position = d[3] | (d[4] << 8)
        elif len(d) >= 7 and d[:4] == bytes([0x01, 0x30, 0x01, 0x12]) and d[4] == 1:
            self._reached = d[5] | (d[6] << 8)

    async def start(self) -> None:
        await self.client.start_notify(E002, self._on_notify)

    async def _write(self, payload: bytes) -> None:
        await self.client.write_gatt_char(E002, payload, response=False)

    async def stop(self) -> None:
        await self._write(bytes([0x30, 0x09]))

    async def read_position(self) -> int | None:
        self.position = None
        await self._write(bytes([0x30, 0x04]))
        await asyncio.sleep(0.4)
        await self.stop()
        return self.position

    async def set_grade(self, grade: float, timeout: float = 12.0) -> int | None:
        """Drive to a grade; returns the travel time in ms, or None on timeout."""
        grade = max(GRADE_MIN, min(GRADE_MAX, grade))
        frame = bytes([0x30, 0x12]) + (round(grade * 100) + 20000).to_bytes(2, "little")
        self._reached = None
        deadline = asyncio.get_event_loop().time() + timeout
        while self._reached is None and asyncio.get_event_loop().time() < deadline:
            await self._write(frame)
            await asyncio.sleep(0.5)
        await self.stop()
        return self._reached


async def set_grade(climb: Climb, grade: float) -> None:
    ms = await climb.set_grade(grade)
    pot = f"pot {climb.position}" if climb.position is not None else "no position"
    if ms is None:
        print(f"grade {grade:+.1f}%: not confirmed within timeout ({pot})")
    else:
        print(f"grade {grade:+.1f}%: reached in {ms} ms ({pot})")


async def interactive(climb: Climb) -> None:
    print("enter a grade % (e.g. 5, -3), 'p' to read position, 'q' to quit")
    loop = asyncio.get_event_loop()
    while True:
        line = (await loop.run_in_executor(None, input, "grade> ")).strip()
        if line in ("q", "quit", "exit"):
            return
        if line in ("p", "pos"):
            pos = await climb.read_position()
            print(f"  pot {pos}" if pos is not None else "  no telemetry")
            continue
        try:
            await set_grade(climb, float(line))
        except ValueError:
            print("  not a number")


async def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--grade", type=float, default=None, help="set this grade %% and exit")
    parser.add_argument("--name", default="CLIMB")
    parser.add_argument("--timeout", type=float, default=15.0)
    args = parser.parse_args()

    print(f"scanning for {args.name!r} ...")
    device = await BleakScanner.find_device_by_filter(
        lambda d, adv: args.name.lower() in ((adv.local_name or d.name or "")).lower(),
        timeout=args.timeout,
    )
    if device is None:
        print("not found (powered on and in range?)")
        return
    print(f"connecting to {device.address} ({device.name})")
    async with BleakClient(device) as client:
        climb = Climb(client)
        await climb.start()
        await asyncio.sleep(0.3)
        if args.grade is not None:
            await set_grade(climb, args.grade)
        else:
            await interactive(climb)


asyncio.run(main())
