# Installing openclimb over Bluetooth, and going back to Wahoo's firmware

A stock KICKR CLIMB can be switched to openclimb without opening it, and back
again. The web page in `web/` does it from a browser; `tools/openclimb install`
and `tools/openclimb restore` do the same from a terminal. Both run the same
Rust code (`host/`, see its README). This document explains how the switch
works; the steps for a rider are in [`install.md`](install.md). Neither ships any Wahoo or Nordic software: the MBR,
SoftDevice, Wahoo bootloader and the Climb's own settings come from a backup
of the unit itself, made while installing. Wahoo's application (1.0.4) is
downloaded from Wahoo's update server before the install starts and kept in
the backup file.

## What is on the chip

| Flash | Wahoo | During the switch | openclimb |
|---|---|---|---|
| 0x00000 | MBR | MBR | openclimb bootloader (16 KB) |
| 0x01000 | S332 v2.0.0 SoftDevice (ANT + Bluetooth) | SoftDevice | 0x04000 bootloader state, 0x05000 application (240 KB) |
| 0x29000 | Wahoo application (1.0.4, 45 KB) | bootstrap, then its staging areas | application |
| 0x41000 | – | openclimb application, first 216 KB | update slot (244 KB) |
| 0x50000 | Wahoo's update staging (bank 1, to 0x76FFF) | | update slot |
| 0x77000 | Wahoo configuration, incl. the factory pot calibration at +0x10 | | update slot |
| 0x79000 | Wahoo bootloader (14 KB) | Wahoo bootloader | update slot |
| 0x7D000 | MBR parameter page (erased) | | update slot |
| 0x7E000 | Wahoo bootloader settings | | settings |
| 0x7F000 | Wahoo application settings (product data) | | settings |

UICR.NRFFW[0] = 0x79000 tells the MBR where Wahoo's bootloader is. Nothing here
changes UICR, but the openclimb bootloader programs UICR.PSELRESET (P0.21 as the
reset pin) the first time it starts, and that stays after a return to Wahoo's
firmware; Wahoo's firmware does not use P0.21.

## Wahoo's bootloader

Worked out from a flash dump of a Climb and from how it behaves over
Bluetooth. It is Nordic's SDK 12 legacy dual-bank DFU bootloader on Wahoo's
UUIDs (`a026ee0a`, control point `a026e030`, packet `a026e02f`; commands in
[`climb/firmware-update.md`](climb/firmware-update.md)).

- **Init packet:** 14 bytes, `device type u16, device revision u16, application
  version u32, SoftDevice count u16, SoftDevice IDs u16…, CRC-16 u16`. Device
  type and revision are only compared if UICR.CUSTOMER[0] sets them (it does
  not), and the SoftDevice list must hold 0xFFFE or the installed SoftDevice's
  FWID (0x008E for S332 v2.0.0). The CRC is CRC-16/CCITT (initial 0xFFFF) of
  the image. Wahoo's `.bin` files end with that CRC; the image is the file
  without its last two bytes.
- **Staging:** an application up to 0x27000 bytes is received at 0x50000
  (bank 1), checked, then copied to 0x29000. The whole bank, 0x50000–0x76FFF,
  is erased first, whatever the image size, so nothing there survives a Wahoo
  update (Wahoo's firmware keeps its configuration at 0x77000, above it).
- **Settings at 0x7E000:** `bank_0 u16` (1 = valid application), `bank_0_crc
  u16` (0 = not checked), `bank_1 u16`, padding, `bank_0_size u32`, …
- **Start-up:** DFU mode if GPREGRET is 0xB1 (which the bootloader clears), or
  if the word at 0x29000 is erased or `bank_0` is not 1; otherwise it disables
  the SoftDevice, points the SoftDevice's interrupt forwarding at 0x29000, and
  jumps there. DFU mode returns to a valid application after 60 s without
  activity.
- Its S332 SoftDevice needs an ANT license key, which the bootloader passes to
  `sd_softdevice_enable` from its own image.

## The bootstrap (`fw/bootstrap`)

A small application (about 9 KB) that Wahoo's bootloader accepts and starts at
0x29000. It uses the resident S332 SoftDevice for Bluetooth (S332 v2.0.0 has
the S132 v3.0 Bluetooth API) and passes it the license key found in Wahoo's
bootloader. Until an install, command `08` can always take the Climb back to
Wahoo's DFU mode, from which Wahoo's firmware can be sent again. If the
SoftDevice cannot be enabled, the bootstrap reboots into that mode by itself.

It advertises as `openclimb setup` with service `6f6b0100-5d3c-4a8e-9b1f-2c7e4d6a8b90`
at the chip's address with its first byte XORed with 0xB5 (so hosts do not
reuse a cached service layout of Wahoo's firmware or openclimb).

| Characteristic | Properties | Use |
|---|---|---|
| `6f6b0101` | write, notify | commands; each answered by a notification `80|op, status, payload` |
| `6f6b0102` | write | data for a write session; each write is acknowledged only after it has been handled, so the host cannot get ahead of the flash |
| `6f6b0103` | notify | readout |
| `6f6b0104` | read | information, below |

Information (little-endian): format (u8, 1), version (3 × u8), negotiated
ATT MTU (u16), last install error (u8, below), watchdog running (u8), FICR
device ID (8 bytes), then u32s: image start (0x29000), image end (first page
after the image), install record page, bootloader staging, application end
staging, application head address (0x41000), application head size limit
(0x36000), application size limit (0x3C000), bootloader size limit (0x4000),
UICR.NRFFW[0], SoftDevice FWID; from bootstrap 0.1.2 on also boots since the
last power-up, POWER.RESETREAS at its start, the HCI reason of the last
disconnection, and the last fault (0 none, 1 hard fault: pc, lr; 2 SoftDevice
fault: id, pc, info; 3 panic: line).

| Command | Action |
|---|---|
| `02 <addr u32> <len u32>` | read flash (0–0x7FFFF), FICR (0x10000000, 1 KB) or UICR (0x10001000, 1 KB). Notifications on `6f6b0103` carry `addr u32` + bytes; a whole erased page is sent as `addr|0x80000000 u32, 4096 u16` instead. Ends with `82 00 <addr> <len> <crc32>`, the CRC-32 of the range as read from flash |
| `03 <addr u32> <len u32>` | CRC-32 of a range: `83 00 <crc32>` |
| `05 <addr u32> <len u32>` | start a write session; `addr` page aligned; writable are the pages from the bootloader staging area (the page after the install record) up to Wahoo's bootloader (0x78FFF), and 0x7F000–0x7FFFF |
| `06 <crc32>` | end the write session; the CRC-32 must match both what arrived and what is in flash |
| `07 <bl len> <bl crc> <app len> <app crc>` | install (below) |
| `08` | reboot into Wahoo's DFU mode |
| `09` | reboot |

Status: 0 ok, 1 bad command (for `07` followed by the install error), 2 address
not allowed, 3 flash error, 4 CRC mismatch, 5 no write session, 6 notification
failed.

### Installing

The openclimb bootloader is staged one page above the install record page, the
application's first 0x36000 bytes at 0x41000 (its place in openclimb's update
slot, ending below Wahoo's configuration at 0x77000), and its remaining bytes
0x4000 above the bootloader. While staging, the MBR, SoftDevice, Wahoo
bootloader, its settings and Wahoo's configuration are untouched, so a power
cut only restarts the bootstrap, and a backup taken again after an interrupted
staging is still complete. Erasing a page makes the SoftDevice skip about 85 ms
of connection events; a host's connection or channel map update can then fail
with "Instant Passed" (0x28) and drop the link, so the hosts reconnect and
continue from the first page that differs.

`07` checks sizes, CRCs and both vector tables, stores an install record and
resets. On the next start the bootstrap finds the record before it enables the
SoftDevice, checks everything again, including that no affected page is
write-protected, and then, with interrupts off and its own vector table
active:

1. erases 0x77000–0x7DFFF (Wahoo's configuration and bootloader) and writes
   the application's end there,
2. erases 0x0–0x4FFF (the MBR and the start of the SoftDevice), writes the
   openclimb bootloader, and sets the bootloader state to "swap",
3. erases 0x7E000–0x7FFFF,
4. resets. The openclimb bootloader swaps the update slot into the application
   slot (power-cut safe) and starts openclimb.

From the first erase in step 1 to the state write in step 2 (about a second),
nothing on the chip can start. If a check fails, the record is dropped, the
bootstrap starts normally and reports the error in the information
characteristic: 1 size, 2 bootloader CRC, 3 application CRC, 4 bootloader
vectors, 5 application vectors, 6 page write-protected, 7 layout.

After the install, the host writes the factory pot calibration from the backup
(Wahoo configuration +0x10, two u16) into openclimb's settings.

## The backup

Made by the bootstrap before anything is installed: all of flash except the
bootstrap's own pages, plus UICR and FICR, read in 32 KB parts that are each
checked against a CRC-32 computed on the Climb.

Wahoo's application is no longer on the Climb at that point, because the
bootstrap took its place. The host therefore downloads Wahoo's 1.0.4 file
before it sends the bootstrap, stops if it cannot get it, and stores the file
in the backup as one more region, under the address 0xF0000000, which is not
an address on the chip. A return to Wahoo's firmware then does not depend on
Wahoo's server. Backups made before this was added do not have that region;
for them the file is downloaded when it is needed.

File (`.okbackup`, little-endian): `"OKBACKUP"`, format u32 (1), creation time
u64 (Unix seconds), FICR device ID (8 bytes), region count u32, per region
`address u32, length u32, CRC-32 u32`, then the regions' bytes in the same
order, then a CRC-32 of everything before it. `tools/openclimb convert` turns
an SWD backup from `fw/tools/backup.sh` into this format, and `tools/openclimb
show` checks whether a backup is enough to return to Wahoo's firmware.

The web page downloads the file and also keeps a copy in the browser's storage
for the same site.

## Returning to Wahoo's firmware

openclimb 0.5.0 and later take part (update control `05`, `06`, `07` in
`ble-control.md`).

1. The host checks that the backup comes from this Climb (FICR device ID,
   command `07`). From openclimb 0.6.0 on the Climb then asks for a hold of
   the centre button on its remote (`ble-control.md`). The host stages the
   backup's 0x0–0x28FFF (MBR and SoftDevice) at
   the start of openclimb's update slot, and 0x79000–0x7DFFF (Wahoo's
   bootloader and the MBR parameter page) in place, which is also inside the
   update slot. openclimb keeps running throughout.
2. `06 <crc32 base> <crc32 bootloader>`: openclimb stops the motor, checks the
   CRCs, the MBR's vectors, the SoftDevice information magic, the Wahoo
   bootloader's vectors and that UICR.NRFFW[0] is 0x79000, answers, and then
   copies 0x41000–0x69FFF to 0x0 from RAM with interrupts off, erases
   0x7E000–0x7FFFF and resets. For these five seconds nothing on the chip can
   start.
3. The MBR starts Wahoo's bootloader, which finds no valid application (its
   settings page is erased) and waits in DFU mode. The host sends the
   bootstrap.
4. The bootstrap writes back every backed-up page between its staging areas
   and Wahoo's bootloader, except Wahoo's staging bank, and 0x7F000, that
   differs on the Climb, then reboots into Wahoo's DFU mode. Wahoo's
   bootloader reports the product type from 0x7F000, which openclimb erased,
   so the host skips its product check when sending the bootstrap here; the
   backup's device ID was checked in step 1 instead.
5. The host sends Wahoo's 1.0.4 application from the backup (SoftDevice
   requirement 0xFFFE).
   Wahoo's bootloader stores it and writes its own settings.

The result matches the backup except for Wahoo's staging bank (erased, as after
any Wahoo update), the bootloader settings Wahoo's bootloader wrote itself, and
UICR.PSELRESET (above). Measured on the development unit: a backup taken by the
bootstrap after a return to Wahoo's firmware matched the SWD backup taken
before openclimb was first installed in every other byte of flash and FICR.

## Tests

`fw/tools/test_bootstrap.py` runs the bootstrap's install step, the openclimb
bootloader's swap, openclimb's RAM copy and the MBR plus Wahoo bootloader's
start-up decision under Unicorn, on a copy of a flash dump, and checks the
flash after each. It cannot run the SoftDevice, so the Bluetooth parts are only
tested on a Climb.
