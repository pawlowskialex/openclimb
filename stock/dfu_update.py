# /// script
# requires-python = ">=3.11"
# dependencies = ["bleak>=0.22"]
# ///
"""Reference uploader for the KICKR CLIMB's Wahoo Legacy-DFU protocol.

Two subcommands:

  check              Enter DFU, read bootloader/product info, EXIT_DFU. Changes
                     nothing (never sends START_DFU, never erases).

  flash <app.bin>    Full firmware transfer over a026e030/a026e02f. Replaces
                     the application. Requires --yes-i-have-a-flash-backup.

  uv run stock/dfu_update.py check

READ docs/climb/firmware-update.md BEFORE using `flash`. The short version:

  * The bootloader checks a CRC, not a signature, so any image is accepted,
    including one that does not work. The bootloader keeps the old application
    until the new one has arrived and passed its check, and it stays reachable
    as long as the new application does not damage it. An application that
    overwrites the bootloader, the SoftDevice or the MBR leaves a Climb that
    only a debug probe and a backup of that same unit can revive (they are not
    in this repository).
  * --gen-init-crc builds the 14-byte init packet the bootloader expects.
    Wahoo's .bin files end with a CRC-16 of the image, which is stripped before
    sending.
  * To install openclimb or to return to Wahoo's firmware, use the web page or
    tools/openclimb instead.
"""
import argparse
import asyncio
import struct
import sys

from bleak import BleakClient, BleakScanner

E002 = "a026e002-0a7d-4ab3-97fa-f1500f9feb8b"
DFU_SVC = "a026ee0a-0a7d-4ab3-97fa-f1500f9feb8b"
DFU_CP = "a026e030-0a7d-4ab3-97fa-f1500f9feb8b"   # control point (write + notify)
DFU_PKT = "a026e02f-0a7d-4ab3-97fa-f1500f9feb8b"  # packet (write-without-response)
DFU_VER = "a026e032-0a7d-4ab3-97fa-f1500f9feb8b"  # version (read)

# Control-point op-codes: Nordic's legacy DFU plus Wahoo's 0x30-0x32.
START_DFU = 0x01
INIT_PARAMS = 0x02
RECEIVE_IMAGE = 0x03
VALIDATE = 0x04
ACTIVATE_RESET = 0x05
REPORT_SIZE = 0x07
PRN_REQUEST = 0x08
RESPONSE = 0x10
RECEIPT = 0x11
REQUEST_DFU_INFO = 0x30
REQUEST_PRODUCT_INFO = 0x31
EXIT_DFU = 0x32
IMG_APP = 0x04  # START_DFU image-type: application


def crc16_ccitt(data: bytes, crc: int = 0xFFFF) -> int:
    for b in data:
        crc ^= b << 8
        for _ in range(8):
            crc = ((crc << 1) ^ 0x1021) & 0xFFFF if crc & 0x8000 else (crc << 1) & 0xFFFF
    return crc


async def find(predicate, timeout=20.0):
    return await BleakScanner.find_device_by_filter(predicate, timeout=timeout)


async def enter_dfu() -> str:
    dev = await find(lambda d, adv: "climb" in ((adv.local_name or d.name or "").lower()))
    if not dev:
        sys.exit("CLIMB not found")
    print(f"entering DFU via {dev.address} ...")
    async with BleakClient(dev) as c:
        ack: list[bytes] = []
        await c.start_notify(E002, lambda _h, d: ack.append(bytes(d)))
        await asyncio.sleep(0.3)
        await c.write_gatt_char(E002, bytes([0x80]), response=False)   # arm (controller present)
        await asyncio.sleep(0.5)
        if not ack:
            sys.exit("0x80 not acknowledged (notifications/precondition) - aborting")
        await c.write_gatt_char(E002, bytes([0x08]), response=False)   # trigger DFU
        await asyncio.sleep(1.5)
    await asyncio.sleep(2.0)
    boot = await find(lambda d, adv: DFU_SVC in [s.lower() for s in adv.service_uuids]
                      or (adv.local_name or "") == "DFU")
    if not boot:
        sys.exit("bootloader did not appear (power-cycle to recover)")
    return boot.address


class Cp:
    """Control-point helper: write op-codes, await the matching notification."""
    def __init__(self, client: BleakClient):
        self.c = client
        self.q: asyncio.Queue = asyncio.Queue()

    async def start(self):
        await self.c.start_notify(DFU_CP, lambda _h, d: self.q.put_nowait(bytes(d)))
        await asyncio.sleep(0.2)

    async def write(self, payload: bytes):
        await self.c.write_gatt_char(DFU_CP, payload, response=True)

    async def packet(self, payload: bytes):
        await self.c.write_gatt_char(DFU_PKT, payload, response=False)

    async def wait(self, timeout=10.0) -> bytes:
        return await asyncio.wait_for(self.q.get(), timeout)

    async def expect_ok(self, op: int, timeout=20.0):
        while True:
            n = await self.wait(timeout)
            if n and n[0] == RECEIPT:
                continue  # packet-receipt notification; keep waiting for the response
            if len(n) >= 3 and n[0] == RESPONSE and n[1] == op:
                if n[2] != 0x01:
                    raise RuntimeError(f"op 0x{op:02x} failed, status 0x{n[2]:02x}")
                return
            raise RuntimeError(f"unexpected notification: {n.hex(' ')}")


async def cmd_check() -> None:
    addr = await enter_dfu()
    print(f"connected to bootloader {addr}")
    async with BleakClient(addr) as c:
        cp = Cp(c)
        await cp.start()
        try:
            print("version a026e032 =", bytes(await c.read_gatt_char(DFU_VER)).hex(" "))
        except Exception as e:
            print("version read:", e)
        await cp.write(bytes([REQUEST_DFU_INFO]))
        print("DFU info    :", (await cp.wait()).hex(" "))
        await cp.write(bytes([REQUEST_PRODUCT_INFO]))
        print("product info:", (await cp.wait()).hex(" "))
        print("EXIT_DFU (clean) ...")
        await cp.write(bytes([EXIT_DFU]))
        await asyncio.sleep(1.0)
    print("done (device should return to the app).")


def load_image(path: str) -> bytes:
    """The image to send: a Wahoo .bin without its trailing CRC-16."""
    raw = open(path, "rb").read()
    if len(raw) > 2 and crc16_ccitt(raw[:-2]) == struct.unpack("<H", raw[-2:])[0]:
        return raw[:-2]
    return raw


def init_packet_for(image: bytes) -> bytes:
    """Device type, revision, application version (all "any"), SoftDevice list (any), CRC-16."""
    return struct.pack("<HHIHHH", 0xFFFF, 0xFFFF, 0xFFFFFFFF, 1, 0xFFFE, crc16_ccitt(image))


async def cmd_flash(path: str, init_packet: bytes | None, prn: int) -> None:
    image = load_image(path)
    print(f"firmware: {path}  {len(image)} bytes  CRC16-CCITT=0x{crc16_ccitt(image):04x}")
    if init_packet is None:
        sys.exit("no --init-packet and no --gen-init-crc: refusing to flash without an init packet")
    addr = await enter_dfu()
    print(f"connected to bootloader {addr}; starting transfer ...")
    async with BleakClient(addr) as c:
        cp = Cp(c)
        await cp.start()
        await cp.write(bytes([START_DFU, IMG_APP]))
        await cp.packet(struct.pack("<III", 0, 0, len(image)))   # SD=0, BL=0, app size
        await cp.expect_ok(START_DFU)
        print("  START_DFU ok")
        await cp.write(bytes([INIT_PARAMS, 0x00]))               # receive init packet
        await cp.packet(init_packet)
        await cp.write(bytes([INIT_PARAMS, 0x01]))               # init complete
        await cp.expect_ok(INIT_PARAMS)
        print("  init packet accepted")
        if prn:
            await cp.write(bytes([PRN_REQUEST, prn & 0xFF, (prn >> 8) & 0xFF]))
        await cp.write(bytes([RECEIVE_IMAGE]))
        sent = 0
        for i in range(0, len(image), 20):
            await cp.packet(image[i:i + 20])
            sent += len(image[i:i + 20])
            if prn and (sent % (prn * 20) == 0):
                await cp.wait()  # drain a receipt notification
            if i % 2000 == 0:
                print(f"    {sent}/{len(image)}")
        await cp.expect_ok(RECEIVE_IMAGE)
        print("  image received")
        await cp.write(bytes([VALIDATE]))
        await cp.expect_ok(VALIDATE)
        print("  CRC validated")
        await cp.write(bytes([ACTIVATE_RESET]))
        print("  ACTIVATE_AND_RESET sent; device rebooting into the new image")


def main() -> None:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = p.add_subparsers(dest="cmd", required=True)
    sub.add_parser("check")
    f = sub.add_parser("flash")
    f.add_argument("firmware")
    f.add_argument("--init-packet", help="path to the init packet (application.dat), e.g. from a captured update")
    f.add_argument("--gen-init-crc", action="store_true", help="generate the init packet from the image")
    f.add_argument("--prn", type=int, default=0, help="packet-receipt-notification interval (0 = off)")
    f.add_argument("--yes-i-have-a-flash-backup", action="store_true")
    a = p.parse_args()

    if a.cmd == "check":
        asyncio.run(cmd_check())
        return

    # flash: loud gate
    if not a.yes_i_have_a_flash_backup:
        sys.exit(
            "\nRefusing to flash.\n"
            "The bootloader accepts any image. One that damages the bootloader, the SoftDevice\n"
            "or the MBR leaves a Climb that only a debug probe and a backup of that same unit\n"
            "can revive. Read docs/climb/firmware-update.md, take a backup, then pass\n"
            "--yes-i-have-a-flash-backup.\n")
    init = None
    if a.init_packet:
        init = open(a.init_packet, "rb").read()
    elif a.gen_init_crc:
        init = init_packet_for(load_image(a.firmware))
    asyncio.run(cmd_flash(a.firmware, init, a.prn))


main()
