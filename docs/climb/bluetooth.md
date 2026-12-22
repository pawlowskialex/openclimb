# Bluetooth protocol of Wahoo's firmware

A Climb running Wahoo's firmware 1.0.4 can be driven over Bluetooth by
anything that connects to it. No KICKR, no Wahoo app and no pairing are
needed. This document describes the service and its commands;
[`../../stock/climb_control.py`](../../stock/climb_control.py) uses them to
set a grade.

The commands marked "confirmed" were sent to a real Climb. Read the
[warnings](#commands-not-to-send) before sending anything else.

## The service

The Climb advertises as `KICKR CLIMB` followed by four hex digits. It accepts
a connection without pairing or bonding.

All of Wahoo's UUIDs share the base `a026XXXX-0a7d-4ab3-97fa-f1500f9feb8b`.

| UUID | Kind | Use |
|---|---|---|
| `a026ee01` | Service | Wahoo's control service |
| `a026e002` | Characteristic: write without response, notify | Commands and their replies |
| `a026e004` | Characteristic: notify | No traffic was ever seen on it |

The standard Device Information service gives the manufacturer ("Wahoo
Fitness"), the model ("KICKR CLIMB") and the serial number.

**Enable notifications on `a026e002` first.** The firmware ignores every
command until a client has subscribed to the characteristic.

## Framing

A command is one write: an opcode byte followed by its parameters. Integers
are little-endian.

A reply is one notification:

```
01 <opcode> <status> [payload]
```

| Status | Meaning |
|---|---|
| 01 | Done |
| 02 | Failed |
| 05 | Unknown opcode |

## Commands

| Opcode | Parameters | What it does | Reply |
|---|---|---|---|
| `08` | – | Restarts the Climb. After a `80` on the same connection it restarts into the firmware update mode instead ([`firmware-update.md`](firmware-update.md)). Confirmed | none |
| `0A` | i32 | Acknowledged, but the mast does not move (values 0 and 200 tried). What it is for is not known | `01 0A 01` |
| `0C` | – | Stop. Acknowledged | `01 0C 01` |
| `20` | – | Product information | below |
| `21` | – | Firmware version | below |
| `22` | – | Always answers "done". Its effect is not known | `01 22 01` |
| `23` | – | Serial number | below |
| `30` | sub-command | The motor commands, below | `01 30 <status> <sub-command> [payload]` |
| `46` | – | Answers with one byte, 01 | `01 46 01 01` |
| `47` | – | Answers "unknown opcode" | `01 47 05` |
| `80` | – | Marks this connection as the controlling client. Needed before `08` enters the update mode. It does not affect the motor commands | `01 80 01` |
| `03`–`07`, `09`, `0B`, `10`, `11` | – | Ignored | none |
| anything else | – | | `01 <opcode> 05` |

### Information replies

`20`, product information, as received from a Climb:

```
01 20 01  22 00  01 03  22 00  FF FF  05 04 01 03  04
```

| Bytes | Meaning |
|---|---|
| 3–4 | Product type, 0x0022 = 34, the KICKR CLIMB |
| 5–6 | 01 03. The 03 is probably the hardware revision (inferred) |
| 7–8 | The product type again |
| 9–10 | Always FF FF. This is a constant, not a position and not a sign of a missing calibration |
| 11–14 | Four bytes that describe the bootloader; the update mode reports the same four |
| 15 | 04 |

`21`, firmware version: `01 21 01 07 01 01 00 04`. The last three bytes are
the version, 1.0.4.

`23`, serial number: `01 23 01 01 <u32>`. Byte 3 is a set of flags for the
fields that follow; only bit 0, the serial number, is used in 1.0.4.

## The motor commands (`30`)

A motor command is `30 <sub-command> [parameters]`, and the reply's payload
begins with the sub-command. Sending a different sub-command than the last one
ends the motion in progress.

| Sub-command | Parameters | What it does |
|---|---|---|
| `01` | – | Nothing. Answers "done" |
| `03` | – | Answers with one byte |
| `04` | – | **Position stream**, without moving: position notifications every 30 ms for about 6 seconds. Confirmed |
| `05` | i16 | **Drive the motor directly.** Confirmed. The sign is the direction (negative raises the mast, positive lowers it) and the magnitude the drive level, 0–100. There are **no travel limits**; always follow it with `09` |
| `08` | mode, … | Closed-loop moves that the firmware runs by itself. Mode 1 takes two bytes and goes to one target. Mode 2 takes two grades (u16 each) and a dwell (u8) and moves back and forth between them. Not tried on a Climb |
| `09` | – | **Stop.** Confirmed |
| `11` | – | Reads the serial number and the name suffix |
| `12` | u16 grade | **Go to a grade.** Confirmed from −10 % to +20 %. Described below |
| `F0`, `F1` | – | Read records from the firmware's log |
| `02`, `06`, `07`, `10` | | See [Commands not to send](#commands-not-to-send) |

### Going to a grade: `30 12`

```
30 12 <u16 = grade in percent × 100 + 20000>
```

The firmware moves the mast to the grade with its own position loop and its
factory calibration, and stays within the calibrated travel.

- The motor stops 3 seconds after the last `30 12`. Repeat the command every
  0.5 to 1 second until the reply says the grade is reached.
- The reply is `01 30 01 12 00` while the mast is moving and
  `01 30 01 12 01 <u16 travel time in ms>` once it has arrived.
- Finish with `30 09`.
- This command ignores the lock on the remote. A grade that arrives from a
  KICKR over ANT obeys it ([`remote.md`](remote.md)).

Example: +5 % is 20500 = 0x5014, so the command is `30 12 14 50`.

### Position notifications

While `30 04` or `30 12` is active, the Climb sends

```
31 <sub-command> <status> <u16 position>
```

with the raw reading of the position sensor, 0–4095. What the readings mean is
in [`motor.md`](motor.md#position).

## Commands not to send

- **`30 07` overwrites the factory calibration.** It stores the two position
  readings captured by `30 06` as the new ends of travel, and nothing reads
  the stored pair back. `30 06 <direction>` does not move the motor, so the
  readings it captures are wherever the mast happens to be. A Climb calibrated
  this way reports wrong grades until the original pair is written back, and
  the original pair is only known if it was noted before. A backup made by the
  openclimb installer contains it.
- **`30 10` writes the serial number and the name suffix.** It is a factory
  command.
- **`08` after `80` enters the firmware update mode.** This is harmless by
  itself, since the Climb returns to its firmware after a minute, but anything
  written there replaces the firmware.
- `30 02` does not move the motor either. It appears to switch the remote into
  a test mode for a while, in which each button lights one of the lights
  (inferred).
- `30 05` has no travel limits. It will drive the mast into a mechanical stop
  if it is not stopped.

## Not known

- What opcodes `0A` and `22` are for.
- The meaning of the byte in the `30 03` reply and of the constant bytes
  in the `20` and `21` replies.
- The contents of the log records behind `30 F0` and `30 F1`.
