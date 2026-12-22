# Wahoo's firmware update mode, and writing your own firmware

The Climb's bootloader accepts a new application over Bluetooth and checks
only a CRC, not a signature. This is how openclimb gets onto a Climb without
opening it, and it is open to any other firmware as well. This document
describes the update mode, where Wahoo's own firmware files come from, and
what can go wrong.

How openclimb uses the update mode, step by step, is in
[`../bootstrap.md`](../bootstrap.md).

## Wahoo's firmware files

Wahoo's app asks Wahoo's update server which firmware exists for a product
type and hardware revision, and downloads the file the server names. The
KICKR CLIMB is product type 34. For hardware revision 3 the server lists
versions 1.0.3 and 1.0.4, both from May 2022.

[`../../stock/download_firmware.py`](../../stock/download_firmware.py) asks
the same question and saves the files to `firmware/`. They are not in this
repository.

A file such as `Prod00034_HW003_KICKR_CLIMB_1.1.0.4.bin` is the plain
application image for address 0x29000, followed by two bytes: the CRC-16 of
the image (CRC-16/CCITT, initial value 0xFFFF).

## Entering the update mode

On a Climb running Wahoo's firmware, with notifications enabled on `a026e002`
([`bluetooth.md`](bluetooth.md)):

1. Write `80`. The Climb answers `01 80 01`.
2. Write `08`. The Climb restarts into its bootloader.

Without the `80`, `08` only restarts the firmware.

The bootloader also starts by itself when no valid application is installed.

## The update mode

The bootloader advertises as `DFU`, at the same Bluetooth address as the
firmware. It is Nordic's legacy DFU bootloader from SDK 12, with dual banks,
on Wahoo's UUIDs and with three added commands.

| UUID | Kind | Use |
|---|---|---|
| `a026ee0a` | Service | Update service |
| `a026e030` | Characteristic: write, notify | Control point |
| `a026e02f` | Characteristic: write without response | Data: sizes, init packet, image |
| `a026e032` | Characteristic: read | Version, `08 01` |

**It leaves by itself.** With a valid application installed, the bootloader
restarts into it after 60 seconds without activity. The old application stays
in place until a new one has arrived completely and passed its check, so
entering the update mode and interrupting an update are both harmless.

### Control point commands

| Command | Meaning |
|---|---|
| `01 <type>` | Start. Type 04 = application (01 SoftDevice, 02 bootloader, 03 both). Then write three u32 sizes to the data characteristic: SoftDevice, bootloader, application |
| `02 00` | The init packet follows on the data characteristic |
| `02 01` | The init packet is complete |
| `03` | The image follows on the data characteristic |
| `04` | Check the received image |
| `05` | Activate the image and restart |
| `06` | Restart |
| `07` | Report the number of bytes received |
| `08 <u16>` | Send a receipt notification every this many packets (0 = never) |
| `30` | Wahoo: bootloader information |
| `31` | Wahoo: product information |
| `32` | Wahoo: leave the update mode |

Notifications from the control point:

| Notification | Meaning |
|---|---|
| `10 <command> <status>` | Answer to a command. Status 01 = done |
| `11 <u32>` | Receipt: bytes received so far |
| `30 05 04 01 03` | Bootloader information: version 5, vendor 4, configuration 1, revision 3 |
| `31 22 00 03 01 00 04 FF FF` | Product information: product type 34, hardware revision 3, then probably the installed firmware version, 1.0.4 (inferred) |

### Sending an application

1. Enable notifications on the control point.
2. `01 04`, then the sizes `0, 0, <image size>` on the data characteristic.
   Wait for `10 01 01`.
3. `02 00`, the init packet on the data characteristic, `02 01`. Wait for
   `10 02 01`.
4. `03`, then the image in writes of up to 20 bytes. Wait for `10 03 01`.
5. `04`. Wait for `10 04 01`.
6. `05`. The Climb restarts into the new application.

### The init packet

14 bytes, little-endian:

| Field | Size | Value |
|---|---|---|
| Device type | u16 | FFFF = any |
| Device revision | u16 | FFFF = any |
| Application version | u32 | FFFFFFFF = any |
| Number of SoftDevice IDs | u16 | 1 |
| SoftDevice ID | u16 | FFFE = any, or 008E, the installed S332 v2.0.0 |
| CRC-16 of the image | u16 | CRC-16/CCITT, initial value 0xFFFF |

For one of Wahoo's files, the image is the file without its last two bytes,
and those two bytes are the CRC.

### What the bootloader does with an image

- It receives an application of up to 0x27000 bytes (156 KB) at 0x50000,
  checks the CRC, copies it to 0x29000 and records it as valid in its settings
  page at 0x7E000.
- It erases the whole staging area, 0x50000–0x76FFF, before every update,
  whatever the size of the image.
- At start-up it enters the update mode if it was asked to, if the first word
  at 0x29000 is erased, or if its settings do not record a valid application.
  Otherwise it starts the application.

## Writing your own firmware

An application sent this way runs at 0x29000 on top of Nordic's S332
SoftDevice v2.0.0, which provides Bluetooth (the S132 v3.0 API) and ANT. That
is how openclimb's own setup program works ([`../bootstrap.md`](../bootstrap.md),
`fw/bootstrap`). It is the gentlest route: the MBR, the SoftDevice and Wahoo's
bootloader stay in place, and Wahoo's firmware can be sent back the same way
at any time.

Things to know:

- The application has to feed the watchdog if the bootloader or a previous
  application started it. The watchdog cannot be stopped once it runs.
- P0.09 and P0.10 need UICR.NFCPINS cleared, as Wahoo's firmware leaves it
  ([`hardware.md`](hardware.md)).
- The bootloader passes the ANT license key to the SoftDevice when it enables
  it. An application that enables the SoftDevice itself has to do the same.
- An application that keeps the entry `80`, `08` on `a026e002`, or any other
  way back into the bootloader, can always be replaced.

openclimb itself goes further and replaces the MBR, the SoftDevice and the
bootloader with its own, because the Bluetooth stack it uses (nrf-sdc and
TrouBLE) brings its own radio controller and does not run on a SoftDevice.
Going back from there needs a backup of the unit, as described below.

`stock/dfu_update.py` is a small uploader for this protocol: `check` enters
the update mode, reads the bootloader and product information and leaves
again; `flash` sends an image.

## What can go wrong

Nordic's MBR and SoftDevice, Wahoo's bootloader and the Climb's own settings
are not published in a form that could be written to a blank chip, and they
are not in this repository. A Climb whose MBR or bootloader is damaged can
only be revived through the debug port, with a backup of that same unit.

Make a backup before you change anything below 0x29000 or above 0x77000:

- over the debug port with `fw/tools/backup.sh`, which also notices a
  read-protected chip. If the chip is read-protected, stop: unlocking it
  erases everything;
- or over Bluetooth with openclimb's setup program (`tools/openclimb install`
  stops for the backup before it changes anything; `tools/openclimb backup`
  only takes the backup).

## Recovery

| State of the Climb | What to do |
|---|---|
| In the update mode (`DFU`) with a valid application | Wait a minute, or unplug it and plug it in again |
| In the update mode without an application | Send one: Wahoo's 1.0.4 with `stock/dfu_update.py flash <file> --gen-init-crc --yes-i-have-a-flash-backup`, or let openclimb's web page or `tools/openclimb` continue |
| Running openclimb's setup program (`openclimb setup`) | `tools/openclimb cancel` puts Wahoo's firmware back; `tools/openclimb install --resume 3` continues the install |
| Running openclimb | `tools/openclimb restore <backup file>` |
| Nothing starts | The debug port, with `fw/tools/restore.sh` and a backup made over the debug port |
