# Scripts for a Climb running Wahoo's firmware

Small Python scripts that talk to a KICKR CLIMB as it ships, over Bluetooth
and ANT. None of them needs openclimb, a KICKR or the Wahoo app. The protocols
they use are described in [`../docs/climb/`](../docs/climb/).

They were written against firmware 1.0.4 on hardware revision 3. Run them with
the mast free and no bike on it until you know what a command does.

Each script names its dependencies in its header, so
[uv](https://docs.astral.sh/uv/) runs it without any setup:

```sh
uv run stock/scan.py
```

| Script | What it does | Moves the mast |
|---|---|---|
| `scan.py` | Lists nearby Bluetooth devices and prints the Climb's services and characteristics | no |
| `climb_control.py` | Sets a grade over Bluetooth with the firmware's own grade command | yes |
| `test_drive.py` | Sends single commands of the Bluetooth protocol and shows the replies | depends on the mode |
| `ant_fake_kickr.py` | Stands in for a KICKR on ANT, so the Climb takes grades as it does from a real one | yes |
| `download_firmware.py` | Downloads Wahoo's firmware files from Wahoo's update server into `firmware/` | no |
| `dfu_update.py` | Talks to the Climb's firmware update mode: reads its information, or sends an application | no |

## Setting a grade over Bluetooth

```sh
uv run stock/climb_control.py --grade 7.5   # go to +7.5 %, then exit
uv run stock/climb_control.py               # type grades; p reads the position, q quits
```

The Climb accepts the connection without pairing. Close the Wahoo app and
unplug a KICKR that controls the Climb first, because the Climb is invisible
while something else is connected to it. The command ignores the lock on the
remote. Protocol: [`../docs/climb/bluetooth.md`](../docs/climb/bluetooth.md).

## Standing in for a KICKR over ANT

This needs an ANT USB stick. The script was run on a Raytac MDBT50Q-RX
(nRF52840) dongle flashed with [RadiANT](https://github.com/winedarksea/RadiANT),
which presents itself as a standard ANT stick (`0fcf:1009`).

```sh
uv run stock/ant_fake_kickr.py --grade 0
```

Long-press the Climb's centre button once. The Climb searches, adopts the
script as its KICKR, and follows the grades you type. It remembers the
pairing, so later runs need no long press. Pairing the Climb with a real KICKR
again takes another long press near that KICKR.

openant needs libusb. On macOS without Homebrew, nix can provide it:

```sh
DYLD_FALLBACK_LIBRARY_PATH=$(nix build nixpkgs#libusb1 --no-link --print-out-paths)/lib \
  uv run stock/ant_fake_kickr.py --grade 0
```

Protocol: [`../docs/climb/ant.md`](../docs/climb/ant.md).

## Exploring the Bluetooth protocol

```sh
uv run stock/test_drive.py query                    # information queries, nothing moves
uv run stock/test_drive.py grade --grade 3          # the grade command
uv run stock/test_drive.py drive --subop 0x05 --arg -40 --hold 1   # raise at 40 % for one second
```

`drive` with sub-command `0x05` and `findends` have no travel limits and run
the mast into its mechanical stops if left to. Some commands of the protocol
overwrite the factory calibration or the serial number; the script has no mode
for them, and [`../docs/climb/bluetooth.md`](../docs/climb/bluetooth.md#commands-not-to-send)
lists them.

## Firmware files and the update mode

```sh
uv run stock/download_firmware.py     # Wahoo's 1.0.3 and 1.0.4 into firmware/
uv run stock/dfu_update.py check      # enter the update mode, read its information, leave
```

`dfu_update.py flash <file> --gen-init-crc --yes-i-have-a-flash-backup` sends
an application to the bootloader, which accepts any image with a correct CRC.
Read [`../docs/climb/firmware-update.md`](../docs/climb/firmware-update.md)
before using it. To install openclimb or to go back to Wahoo's firmware, use
the web page or `tools/openclimb`, which take a backup first.
