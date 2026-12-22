# Hardware

The electronics of a KICKR CLIMB, hardware revision 3: what a firmware for it
has to drive. The pin assignments were recorded from what Wahoo's firmware
1.0.4 does with the chip's peripherals, and confirmed by the openclimb
firmware running on a Climb. Chip identities other than the radio module were
worked out from their behaviour and from the photos in the FCC filing; the
markings were not read.

![The remote, the wireless board with the nRF52832, and the motor board with the DRV8308](../images/hardware.svg)

## The two boards

- **The wireless board** carries the microcontroller and connects to the
  remote.
- **The motor board** carries the motor driver and its MOSFETs, and connects
  to the motor and the position potentiometer.

An 8-wire cable joins them (below).

## Microcontroller

A Nordic **nRF52832** (512 KB flash, 64 KB RAM; FICR variant AAE1 on the
development unit) on Wahoo's **GEM 2** radio module. The module is marked
GEMSRB02, FCC ID PADWF116.

- The low-frequency clock is a 32.768 kHz crystal.
- Wahoo's firmware never enables the DC/DC converter.
- P0.09 and P0.10 are the chip's NFC pins. They work as GPIO only while bit 0
  of UICR.NFCPINS is cleared. A replacement firmware must keep it that way.
- On the development unit the debug port was not read-protected (APPROTECT
  off).

## Pins (port 0)

| Pin | Use | How Wahoo's firmware sets it up |
|---|---|---|
| P0.02 | Motor speed: PWM to the DRV8308's CLKIN input | PWM0, 24.4 kHz (16 MHz / 4 / 164). Duty = drive level in percent |
| P0.03 | Mast position: potentiometer wiper on SAADC input AIN1 | Single-ended, gain 1/4, reference VDD/4, so full scale is VDD and the reading does not depend on the supply voltage. 12 bits, sampled every millisecond |
| P0.07 | DRV8308 SDATAO (SPI MISO) | Input with pull-up; the DRV8308's output is open-drain |
| P0.08 | DRV8308 SDATAI (SPI MOSI) | Output |
| P0.09 | DRV8308 SCS (chip select) | Output, **high** during a transfer and low otherwise |
| P0.10 | DRV8308 SCLK | Output |
| P0.21 | Reset pin of the module | Not used by Wahoo's firmware. openclimb's bootloader configures it as the reset pin |
| P0.26 | Remote: lock light | Output |
| P0.27 | Remote: third (white) light | Output |
| P0.28 | Remote: unlocked light | Output |
| P0.29 | Remote: down button | Input with pull-up, pressed = low |
| P0.30 | Remote: centre button | Input with pull-up, pressed = low |
| P0.31 | Remote: up button | Input with pull-up, pressed = low |

Wahoo's firmware configures nothing else: no UART, no I²C, no further timers
or GPIO. The roles of P0.26 and P0.27 and the button directions are confirmed
on the device; P0.28 follows from the other two.

There are no end-stop switches. The firmware knows the mast's position only
from the potentiometer.

## The cable between the boards

The cable has 8 wires including power and ground. Wahoo's firmware uses six
pins that belong on the motor board, which gives this assignment (inferred;
not checked with a meter):

| Wire | nRF52832 | Motor board |
|---|---|---|
| Power | VDD | Supply of the wireless board and of the potentiometer |
| Ground | GND | |
| Speed | P0.02 | DRV8308 CLKIN |
| Select | P0.09 | DRV8308 SCS |
| Clock | P0.10 | DRV8308 SCLK |
| Data in | P0.08 | DRV8308 SDATAI |
| Data out | P0.07 | DRV8308 SDATAO |
| Position | P0.03 | Potentiometer wiper |

With no wire to spare, the DRV8308's ENABLE, DIR, BRAKE and RESET pins have to
be tied to fixed levels on the motor board, and its FAULTn, LOCKn and FGOUT
outputs do not reach the microcontroller. This is why the firmware starts,
stops and reverses the motor through register bits and reads faults over SPI
([`motor.md`](motor.md)).

## Debug port (SWD)

The GEM 2 module has castellated pads at 1.27 mm pitch. Counting from the
antenna end, pads 0–9 run down the left side, 10–16 along the bottom and
17–26 up the right side.

| Pad | Signal |
|---|---|
| 17 | GND |
| 18 | VCC (1.7–3.6 V). Use it as the probe's voltage reference and power the Climb from its own supply |
| 22 | SWDIO |
| 23 | SWDCLK |
| 25 | P0.21 / reset |

Wahoo's module guide labels pad 22 "RESET/SWDIO" in one table; its pinout
drawing shows SWDIO on 22 and reset on 25, which is what the chip does.

**Do not use the debug probe while the motor is moving.** The motor's
switching noise disturbs the SWD lines, the connection drops, and a probe that
has halted the CPU leaves the motor driven with nothing watching the position.
During the development of openclimb this drove the mast into its upper stop
until the power plug was pulled. openclimb has since cut the speed signal with
a hardware timer 50 ms after its control loop stops
([`../../fw/README.md`](../../fw/README.md)), but that is a backstop, not a
reason to try.

`fw/tools/backup.sh` reads the whole flash, UICR and FICR through the probe and
reads every block twice.

## Flash layout with Wahoo's firmware

| Address | Contents |
|---|---|
| 0x00000 | Nordic MBR |
| 0x01000 | Nordic S332 SoftDevice v2.0.0 (ANT and Bluetooth), firmware ID 0x008E |
| 0x29000 | Wahoo's application (1.0.4 is 45 KB) |
| 0x50000–0x76FFF | Staging area of Wahoo's bootloader for a firmware update. The bootloader erases all of it before every update. The application also keeps a log here (inferred) |
| 0x77000 | Application configuration, 76 bytes: the lock state, the paired KICKR, and at +0x10 the factory calibration of the position sensor (two u16: the readings at the lower and upper calibrated ends of travel) |
| 0x78000 | A second application record, which holds the serial number |
| 0x79000 | Wahoo's bootloader (14 KB) |
| 0x7D000 | MBR parameter page (erased) |
| 0x7E000 | Bootloader settings: whether a valid application is installed |
| 0x7F000 | Product data: product type and hardware revision |

UICR.NRFFW[0] is 0x79000, which tells the MBR where the bootloader is.
UICR.NRFFW[1] is 0x7D000.

The MBR, the SoftDevice and the bootloader are Nordic's and Wahoo's software
and are not published in a form that could be written back to a blank chip. A
backup of the unit itself is the only source for them;
[`firmware-update.md`](firmware-update.md) covers what that means for anyone
changing the firmware.

## Other facts

- Wahoo's firmware runs the watchdog with a 10-second timeout and feeds it
  from its idle loop. It keeps running while the CPU sleeps.
- Wahoo's firmware writes 0x00800000 to the SPI frequency register, which is
  not one of Nordic's documented values (they run from 0x02000000 for 125 kbps
  to 0x80000000 for 8 Mbps). openclimb uses 125 kbps.
