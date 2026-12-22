# The ANT link to the KICKR

In Wahoo's setup the Climb takes its grade from a KICKR trainer, and the link
between the two is ANT, not Bluetooth. The Wahoo app talks to the KICKR; it
never connects to the Climb.

Anything that transmits the same ANT pages can stand in for the KICKR. This
was done with an ANT USB stick and
[`../../stock/ant_fake_kickr.py`](../../stock/ant_fake_kickr.py): the Climb
adopted the stick as its KICKR after one long press of the centre button, and
then followed the grades it sent (confirmed on firmware 1.0.4).

This is plain ANT on the public network key, not ANT+. Wahoo's firmware also
sets the ANT+ network key, which ANT+ licenses to its members; it is not
needed for this link and is not in this repository.

## The channel

The KICKR is the master and the Climb the slave.

| Parameter | Value |
|---|---|
| Network key | The public ANT key, `E8 E4 21 3B 55 7A 67 C1` |
| Device type | `0x76` (118). The firmware also accepts `0x77` (inferred) |
| RF channel | 66 (2466 MHz) |
| Channel period | 8192 (4 messages per second) |
| Device number | The KICKR's. The Climb listens only for the number it has stored |
| Transmission type | 1 worked |

A Climb that has no KICKR stored does not open the channel.

## Pairing

A long press of the Climb's centre button (about 2 seconds) makes it forget
the stored KICKR and search for a new one.

During the search the Climb listens for the identification page `0x76` and
notes the sender of each one together with its signal strength. It adopts the
strongest sender, stores it in flash, and from then on listens for grade from
that device only. The pairing survives power cycles, so the long press is
needed once.

The Climb identifies the sender by the four bytes inside the page, not by the
device number of the ANT channel. The two therefore have to agree.

**Identification page, KICKR to Climb:**

| Byte | Value |
|---|---|
| 0 | `76` |
| 1–3 | Not known. `00 00 00` was accepted |
| 4–7 | The sender's device number, little-endian |

## Pages from the KICKR

| Page | Layout | Meaning |
|---|---|---|
| `01` | `01 <flags> <u16 grade> FF FF FF FF` | The grade. Flags: bit 0 enable, bit 1 active, bit 2 block. `03` worked. The grade is percent × 100 + 20000; values from 40001 up mean "no grade" |
| `20` | `20 <u8> <u16> <u16>` | Two settings that the Climb stores, with FFFF for "unchanged". Probably the bike's geometry for the grade calculation (inferred; [`motor.md`](motor.md#from-position-to-grade)) |
| `46` | request | Sets the state of a light on the remote (inferred) |
| `76` | above | Identification |

The Climb starts following the grade once a page `01` with the "active" flag
has arrived. It obeys the lock on the remote: a locked Climb ignores the
grade ([`remote.md`](remote.md)).

A stand-in for the KICKR can send the identification page in every fourth
message and the grade page in the others. The Climb's search ignores grade
pages and its grade handling ignores identification pages, so a Climb that is
searching and one that is already paired are both served.

## Pages from the Climb

Once it has adopted a KICKR, the Climb sends acknowledged messages back on the
same channel.

| Page | Layout | Meaning |
|---|---|---|
| `02` | `02 00 <u16 target> <u16 current> <status> FF` | Sent continuously. Target and current position as grades (percent × 100 + 20000); the current one follows the position sensor. Status 01 = moving, 02 = arrived |
| `21` | `21 22 00 03 01 00 04 03` | Sent once after adoption: product type 34, hardware revision 3, firmware version 1.0.4 |
| `22` | `22 <u16 name suffix> 00 <u32 serial number>` | Sent once after adoption: the four hex digits of the Climb's Bluetooth name, and its serial number |

A stand-in does not have to answer any of them.

## What you need to try it

An ANT USB stick and a library that can open a master channel. The script in
this repository uses [openant](https://github.com/Tigge/openant) and was run
on an nRF52840 dongle flashed with an ANT stick firmware, which presents
itself as a standard ANT stick (USB ID `0fcf:1009`). [`../../stock/README.md`](../../stock/README.md)
has the commands.

An nRF52 board can also do it with Nordic's ANT SoftDevices. CircuitPython
cannot; it has no ANT support.

## Not known

- Bytes 1–3 of the identification page.
- What the two settings in page `20` mean exactly.
- What a real KICKR does with the pages the Climb sends back.
