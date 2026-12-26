# openclimb Bluetooth control service

The openclimb firmware exposes three GATT services: FTMS (0x1826) for training
apps, Device Information (0x180A, firmware version in 0x2A26), and the control
service below, used by the web page in `web/` and `tools/openclimb` (both through `host/link`).

All UUIDs share the base `6f6bXXXX-5d3c-4a8e-9b1f-2c7e4d6a8b90`. The service
UUID (`6f6b0001-…`) is in the scan response; the device name is `openclimb`.
Integers are little-endian.

## Status `6f6b0002` (read, notify)

Sent four times a second while notifications are on. 24 bytes (format 2).
Notifications on this characteristic whose first byte is 0xA0, 0xA1 or 0xA2
belong to the tuning aids below; clients that only want the status skip them.

| Offset | Type | Meaning |
|---|---|---|
| 0 | u8 | format version, 2 |
| 1 | u8 | bit 0: trainer connected; bit 1: a trainer is pinned; bit 2: a trainer scan (command `22`) is running |
| 2 | u16 | raw pot reading (12-bit ADC) |
| 4 | i16 | current grade, 0.01 % |
| 6 | i16 | target grade, 0.01 %; 0x7FFF = none |
| 8 | u8 | motor: 0 off, 1 up, 2 down |
| 9 | u8 | drive level, % |
| 10 | u8 | latched fault: 0 none, 1 pot out of range, 2 stall, 3 a move to a grade took more than 10 s, or a following run stayed far behind without closing in, 4 driver chip not responding, 5 the mast moved against the commanded direction. A fault stops the motor and stays until command `03` |
| 11 | u8 | DRV8308 fault bits (register 0x2A) at the end of the last move, or as read every 2 s while following a grade: bit 0 motor overcurrent, 1 charge pump overcurrent, 2 overtemperature, 3 supply undervoltage, 4 charge pump undervoltage, 5 supply overvoltage |
| 12 | u32 | uptime, seconds |
| 16 | u8 | mode: 0 following the app, 1 holding, 2 finding end stops |
| 17 | u8 | bit 0: levelled because the rider stopped pedalling; bit 1: an FTMS app is connected |
| 18 | i16 | remote offset added to the app's grade, 0.01 % |
| 20 | i16 | last grade from the app, 0.01 %; 0x7FFF = none |
| 22 | u16 | cadence from the trainer, rpm; 0xFFFF = no recent data |

## Command `6f6b0003` (write with response)

| Bytes | Action |
|---|---|
| `01 <i16>` | hold at this grade (0.01 %), within the grade limits |
| `02` | stop and hold where it is |
| `03` | clear a latched fault |
| `04 <dir>` | move: 1 up, 2 down, 0 stop; enters hold mode. The move also stops when the connection that started it ends |
| `05 <0/1>` | 0 follow the app, 1 hold where it is |
| `06` | go level and hold |
| `30` | make the current position level (stores the level height) |
| `31` | find the end stops: drive into the bottom and top stops at 35 % and set the travel from them |
| `10` | reboot |
| `20` | pin the trainer connected now; the Climb then connects only to it |
| `21` | forget the pinned trainer; connect to the strongest FTMS advertiser |
| `22` | scan for FTMS trainers for 6 s (also while connected to one); results in `6f6b0006` |
| `23 <kind> <addr[6]>` | pin this trainer (address type 0 public / 1 random, address least significant byte first); if connected to a different one, switch |

## Tuning aids

For motor experiments (`tools/climb_lab.py`). They exist only in firmware
built with the `lab` feature (`cargo build --release -p openclimb --features
lab`). Released images are built without it, ignore these commands and use
the defaults below as constants, because the connection needs no pairing and
these commands can switch off what protects the mast.

Nothing here is stored; a reboot restores the defaults.

A firmware with the tuning aids sets the drive level in steps of 0.15 %
(PWM0 at 16 MHz counting to 656) instead of the 0.6 % of released images
(4 MHz, 164); the frequency on CLKIN is the same.

| Command | Action |
|---|---|
| `40 <index> <u16>` | set a motor parameter (table below) |
| `41 <reg> <u16>` | write DRV8308 configuration register 0x00–0x0B; the enable, direction and brake bits of register 0 and the sine drive bit of register 4 are ignored |
| `42 <reg>` | read a DRV8308 register; the answer is a status notification `A1 <reg> <u16>` |
| `43 DE AD` | stop the CPU until the watchdog resets it (8 s), to test that the motor stops with it |
| `44 <reg>` | read a DRV8308 register 1280 times in a row (about 0.3 s, during which the motor keeps its drive level and the travel limits are not checked); the answer is a status notification `A2 <reg> <u32 duration, µs> <u8 count of reads that returned neither 0xFFFF nor the usual value> <u16 last such value>` followed by 160 bytes with one bit per read, least significant first, set where the read returned 0xFFFF |
| `45 <i16 rate> <u8 time>` | creep test: for `time` tenths of a second (9 s at most) the mast follows a reference that moves away from where it is at `rate` tenths of a pot count per second (negative: down, 100 counts per second at most), under a PI controller that only drives in that direction (parameters 22–25). It ends early after 500 counts, at an end of the travel, at a fault or at any other command |

| Index | Parameter | Default |
|---|---|---|
| 0 | what a stop does to the driver: 0 disable, 1 stay enabled at zero duty, 2 stay enabled and brake | 0 |
| 1 | with 1 or 2 above, ms the driver stays enabled after a stop | 3000 |
| 2 | pause before reversing, ms | 200 |
| 3 | ms after enabling the driver at which its fault bits are cleared; 0 never | 20 |
| 4 | drive level of a `04` move, % | 60 |
| 5 | trace: bit 0 on; bit 1 also read a DRV8308 register (index 16, as often as index 17 says) on ticks where the motor is driven | 0 |
| 6 | lowest drive level of a positioning move, %, before any boost (index 20) | 12 |
| 7 | extra drive level per pot count of remaining distance, 0.01 % | 25 |
| 8 | stop when this close to the target, pot counts | 3 |
| 9 | once stopped, move again only beyond this distance, pot counts | 8 |
| 10 | drive level increase per 10 ms, 0.1 % | 20 |
| 11 | drive level decrease per 10 ms, 0.1 % | 50 |
| 12 | CLKIN duty as a percentage of the drive level | 100 |
| 13 | stall detection window, ms, 200–1000 | 500 |
| 14 | ms the drive level stays at zero after enabling the driver | 0 |
| 15 | ADC oversampling: each of the four pot readings per tick averages 2^n conversions (at most 2^6) | 4 |
| 16 | DRV8308 register the trace reads | 0x2A |
| 17 | reads of it per tick, 1–15 | 1 |
| 18 | SPI clock while tracing: 125 kHz doubled this many times, at most 3 | 0 |
| 19 | non-zero turns the motor against the commanded direction, to test the wrong-direction fault | 0 |
| 20 | drive level added to a positioning move each time the mast advanced less than 2 counts in 150 ms at the level asked for, 0.1 %; the boost lasts until the move ends and lifts the lowest level to 45 % at most; 0 never | 30 |
| 21 | added to the drive level of a `04` move, 0.01 % | 0 |
| 22 | creep test (`45`): drive level per count the mast is behind its reference, 0.01 % | 50 |
| 23 | creep test: drive level gained per second for each count behind, 0.01 % | 200 |
| 24 | creep test: highest drive level, %; 25 at most | 20 |
| 25 | creep test: drive level it starts from, 0.1 % | 60 |
| 26 | following: drive level per count the mast is behind the grade, up to 8 counts, 0.01 % | 100 |
| 27 | following: drive level gained per second for each count behind, within 16 counts, 0.01 % | 200 |

While the trace is on, status notifications starting with `A0` carry one
10-byte record per 10 ms control tick: tick number (u16), pot (u16), drive
level in 0.5 % (u8), flags (bits 0–1 motor off/up/down, bit 2 driver enabled,
bit 3 braking, bit 4 fault latched), the last value read from the traced
DRV8308 register or, while bit 1 of the trace parameter is clear, the PWM
compare value (u16; 656 is a drive level of 100 %), spread of the four pot
readings in the tick (u8), and
a count of the tick's register reads that returned 0xFFFF (low four bits) and
that returned neither 0xFFFF nor the last value (high four bits).

## Settings `6f6b0007` (read, write)

22 bytes. A write with any value out of range is ignored; read back to check.
Format 1 (firmware 0.2.x) has no LED brightness; byte 5 is reserved there.
Firmware up to 0.6.0 sends and stores only the first 18 bytes. A write of 18
bytes is accepted and sets both intensities from byte 1.

| Offset | Type | Meaning | Range | Default |
|---|---|---|---|---|
| 0 | u8 | format version | 2 | |
| 1 | u8 | the intensity on climbs (offset 18), or 150 if that is more; only read from an 18-byte write | 10–150 | 100 |
| 2 | u8 | motor speed, % | 20–100 | 100 |
| 3 | u8 | ripples in the app's grade smaller than this do not move the mast, 0.01 %: the mast stays within half of it of the app's averaged grade | 5–200 | 25 |
| 4 | u8 | seconds without pedalling and without a change in the app's grade (or without an app) before going level; 0 never | 0–255 | 20 |
| 5 | u8 | remote LED brightness, %; 0 keeps them dark | 0–100 | 100 |
| 6 | i16 | steepest climb, 0.01 % | 0–2000 | 2000 |
| 8 | i16 | steepest descent, 0.01 % (negative) | −1500–0 | −1000 |
| 10 | u16 | wheelbase, mm | 600–1400 | 1005 |
| 12 | u16 | mast height at level, 0.1 mm | 2000–4500 | 3400 |
| 14 | u16 | pot reading at the lower calibrated end | ≥ 200 | 626 |
| 16 | u16 | pot reading at the upper calibrated end | ≤ 3900, ≥ lower + 1000 | 3326 |
| 18 | u16 | intensity on climbs: share of the app's grade when it is 0 or above, % | 10–300 | 100 |
| 20 | u16 | intensity on descents: share of the app's grade when it is below 0, % | 10–500 | 100 |

Grade model (Wahoo's): mast height = 238.4 + (pot − lower) × 296.8 / (upper − lower) mm,
grade % = (height × 0.996 − level) × 100 / wheelbase. The defaults are the
factory calibration of the development unit.

## Trainer list `6f6b0006` (read)

Rebuilt after each scan, connection change or pin. Up to 216 bytes, so clients
need long reads (Web Bluetooth and CoreBluetooth do this automatically).

| Offset | Size | Meaning |
|---|---|---|
| 0 | 1 | format version, 1 |
| 1 | 7 | connected trainer: address type, then address (LSB first); all 0xFF if none |
| 8 | 7 | pinned trainer, same layout |
| 15 | 1 | number of entries |
| 16 | … | entries: address type (1), address (6), RSSI dBm (i8), name length (1), name (≤ 16 bytes, UTF-8) |

Entries are FTMS advertisers heard in the last 60 s, plus the connected and
pinned trainers whenever they were seen at all. At most 8.

## Firmware update: control `6f6b0004` (write, indicate) and data `6f6b0005` (write)

The connection needs no pairing, so from firmware 0.6.0 on the Climb accepts
the writes that replace firmware (`01`, `05` and `06`) only after someone held
the centre button on the remote for two seconds. Until then it answers them
with status 6, and for the next 30 seconds the three lights on the remote
pulse together and a two-second hold of the centre button allows firmware
changes. A client shows a prompt and repeats the write, about once a second,
until the status changes. The permission lasts 10 minutes from the hold and
from each write it allowed, and ends with a restart.

1. Write `01 <u32 size>` to control. Indication `81 <status>`.
2. Write the image to data in order, in chunks of up to 244 bytes, each write
   with response. The Climb writes each 4 KB page to the update slot before
   answering, so the sender cannot get ahead.
3. Write `03 <u32 crc32>` (zlib CRC-32 of the whole image) to control. The Climb
   compares the CRC of what it received and of what it reads back from flash,
   and if both match tells the bootloader to swap the image in. Indication
   `83 <status>`; on status 0 the Climb reboots half a second later.
4. `02` queries progress: indication `82 00 <u32 bytes received>`. `04` aborts.

Status codes: 0 ok, 1 no update in progress, 2 image too big (the application
slot is 240 KB), 3 flash error, 4 CRC mismatch, 5 length mismatch, 6 hold the
centre button on the remote first.

For returning to Wahoo's firmware (`docs/bootstrap.md`), firmware 0.5.0 and
later also take:

| Control write | Action |
|---|---|
| `05 <u32 offset> <u32 size>` | receive data into the update slot at this page-aligned offset, through data writes and `03` as above; nothing is swapped in |
| `06 <u32 crc32 of 0x41000-0x69FFF> <u32 crc32 of 0x79000-0x7DFFF>` | stop the motor, check the staged MBR, SoftDevice and Wahoo bootloader, answer `86 00`, then copy them into place and restart in Wahoo's bootloader. Refusals: 0x11 / 0x12 CRC mismatch, 0x13 MBR vectors, 0x14 no SoftDevice information, 0x15 Wahoo bootloader vectors, 0x16 UICR.NRFFW[0] is not 0x79000, 0x17 the motor did not stop |
| `07` | `87 00` followed by the chip's 8-byte FICR device ID |

The image is the application slot contents starting at 0x5000, as written by
`fw/tools/make-image.sh`. After the swap the new firmware marks itself good once
Bluetooth advertising is running; if it resets before that (for example
because the watchdog fired), the bootloader puts the previous image back.

## Address

The Bluetooth address is the chip's factory address with the first byte
altered by `GATT_LAYOUT` in `fw/app/src/ble/mod.rs`. Phones cache a device's
services by address and the firmware has no Service Changed characteristic, so
any change to the services must come with a new `GATT_LAYOUT` value.
