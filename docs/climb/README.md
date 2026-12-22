# The KICKR CLIMB: what is known

Notes on the Wahoo KICKR CLIMB as it ships: its hardware, its Bluetooth and
ANT protocols, and its firmware update mode. They are here for anyone who
wants to do something with a Climb other than installing openclimb, such as
driving one from their own software or writing their own firmware.

Everything was found on a KICKR CLIMB of hardware revision 3 with Wahoo's
firmware 1.0.4, the last version Wahoo published. Other revisions may differ.

| Document | Contents |
|---|---|
| [`hardware.md`](hardware.md) | The chip, the pins, the cable between the two boards, the debug port and the flash layout |
| [`motor.md`](motor.md) | The motor driver chip and its settings, the position sensor, how position becomes grade, and measurements of the motor |
| [`bluetooth.md`](bluetooth.md) | The Bluetooth service of Wahoo's firmware and its command protocol, including the grade command that works without a KICKR |
| [`ant.md`](ant.md) | The ANT link over which a KICKR controls the Climb, and how to stand in for the KICKR |
| [`remote.md`](remote.md) | The remote's buttons and lights, the lock, and what Wahoo's firmware stores |
| [`firmware-update.md`](firmware-update.md) | Wahoo's update mode, where Wahoo's firmware files come from, and what writing your own firmware involves |

The scripts in [`../../stock/`](../../stock/) use these protocols on a Climb
running Wahoo's firmware.

## The Climb in brief

- A motorised mast that raises and lowers the front axle of a bike on a
  trainer, from about −10 % to +20 % grade.
- One microcontroller, a Nordic nRF52832 on Wahoo's GEM 2 radio module, with
  Bluetooth Low Energy and ANT.
- A three-phase brushless motor driven by a TI DRV8308 controller, and a
  potentiometer that reports the mast's position.
- A wired remote with three buttons and three lights.
- In normal use a KICKR trainer sends the grade to the Climb over ANT. The
  Wahoo app talks to the KICKR, not to the Climb.
- Wahoo's firmware also accepts a grade over Bluetooth from anything that
  connects, with no pairing: [`bluetooth.md`](bluetooth.md).

## Grade on the wire

Wahoo's Bluetooth and ANT protocols encode a grade the same way:

```
value (u16, little-endian) = grade in percent × 100 + 20000
```

0 % is 20000 (`20 4E` on the wire), +10 % is 21000 and −10 % is 19000.

## How sure these notes are

The notes come from four sources: talking to a Climb over Bluetooth and ANT,
measurements on a Climb running openclimb, the public datasheets of its
parts, and study of Wahoo's publicly downloadable firmware file, including
running it in an emulator. Statements marked "confirmed" were checked on a real
Climb. Statements marked "inferred" follow from the other sources and were not
checked on the device.

The repository contains none of the software that ships on the Climb.
