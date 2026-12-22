"""Act as a training app: connect to an FTMS device and send grade changes.

uv run --with bleak python -I tools/ftms_app.py openclimb 3 0
"""
import asyncio
import struct
import sys

from bleak import BleakClient, BleakScanner

def uuid16(u: int) -> str:
    return f"0000{u:04x}-0000-1000-8000-00805f9b34fb"

FEATURE, BIKE_DATA, STATUS, CONTROL_POINT = (uuid16(x) for x in (0x2ACC, 0x2AD2, 0x2ADA, 0x2AD9))


def simulation(grade_pct: float) -> bytes:
    return struct.pack("<BhhBB", 0x11, 0, round(grade_pct * 100), 40, 51)


async def main(name: str, grades: list[float]) -> None:
    dev = await BleakScanner.find_device_by_name(name, timeout=10)
    if dev is None:
        sys.exit(f"{name} not found")
    async with BleakClient(dev) as c:
        print("connected to", dev.address)
        feat = await c.read_gatt_char(FEATURE)
        print("feature", feat.hex(" "))
        responses: asyncio.Queue[bytes] = asyncio.Queue()
        await c.start_notify(CONTROL_POINT, lambda _, d: responses.put_nowait(bytes(d)))
        await c.start_notify(BIKE_DATA, lambda _, d: print("  indoor bike data", bytes(d).hex(" ")))

        async def command(data: bytes, label: str) -> None:
            await c.write_gatt_char(CONTROL_POINT, data, response=True)
            r = await asyncio.wait_for(responses.get(), 5)
            print(f"{label}: sent {data.hex(' ')}, response {r.hex(' ')}")

        await command(b"\x00", "request control")
        for g in grades:
            await command(simulation(g), f"grade {g:+.1f}%")
            await asyncio.sleep(6)


asyncio.run(main(sys.argv[1], [float(g) for g in sys.argv[2:]]))
