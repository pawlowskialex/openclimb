# /// script
# requires-python = ">=3.11"
# dependencies = ["bleak>=0.22"]
# ///
"""Scan for BLE devices and dump the GATT table of a KICKR CLIMB, read-only."""

import argparse
import asyncio

from bleak import BleakClient, BleakScanner


async def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--timeout", type=float, default=15.0)
    parser.add_argument("--name", default="CLIMB", help="substring of the device name to dump")
    args = parser.parse_args()

    found = await BleakScanner.discover(timeout=args.timeout, return_adv=True)
    print(f"{len(found)} devices seen\n")
    target = None
    for device, adv in sorted(found.values(), key=lambda pair: -pair[1].rssi):
        name = adv.local_name or device.name or ""
        print(f"{adv.rssi:4d} dBm  {device.address}  {name!r}")
        for uuid in adv.service_uuids:
            print(f"           service {uuid}")
        for company, data in adv.manufacturer_data.items():
            print(f"           manufacturer 0x{company:04x}: {data.hex()}")
        if args.name.lower() in name.lower() and target is None:
            target = device

    if target is None:
        print(f"\nNo device with {args.name!r} in its name.")
        return

    print(f"\nConnecting to {target.address} ({target.name})")
    async with BleakClient(target) as client:
        for service in client.services:
            print(f"\nservice {service.uuid}  {service.description}")
            for char in service.characteristics:
                props = ",".join(char.properties)
                line = f"  char {char.uuid}  [{props}]  {char.description}"
                if "read" in char.properties:
                    try:
                        value = await client.read_gatt_char(char)
                        text = value.decode("utf-8", "replace") if value.isascii() else ""
                        line += f"\n      value {value.hex(' ')}  {text!r}"
                    except Exception as error:
                        line += f"\n      read failed: {error}"
                print(line)
                for desc in char.descriptors:
                    print(f"      descriptor {desc.uuid}  {desc.description}")


asyncio.run(main())
