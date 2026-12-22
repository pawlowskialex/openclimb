# The remote, the lock and stored settings in Wahoo's firmware

What the three buttons and three lights of the remote do with Wahoo's
firmware 1.0.4, and what the firmware keeps in flash. The pins are in
[`hardware.md`](hardware.md). What the remote does with openclimb is in
[`../riding.md`](../riding.md).

## Buttons

| Button | Action |
|---|---|
| Tap centre | Lock or unlock |
| Double tap centre (two taps within half a second) | Unlock and go to 0 % |
| Hold centre for about 2 seconds | Forget the paired KICKR and search for a new one ([`ant.md`](ant.md)). A second long press ends the search (inferred) |
| Hold up or down | Unlock and move the mast for as long as the button is held |

The directions of the up and down buttons and the search were confirmed on a
Climb.

## The lock

The lock is the state the rider switches with the centre button and sees on
the lock and unlocked lights.

- Locked, the Climb ignores the grade a KICKR sends over ANT.
- The Bluetooth grade command `30 12` moves the mast whether the Climb is
  locked or not ([`bluetooth.md`](bluetooth.md)).
- Pressing up or down unlocks.
- The lock state is written to the stored configuration. At power-up the
  firmware unlocks regardless (inferred), so the stored state matters only
  for other kinds of restart.

## Lights

Three lights: lock, unlocked, and a third, white one. The lock and unlocked
lights show the lock state. The third light shows the state of the link to
the KICKR and of the search for one; it is lit while a KICKR is driving the
Climb. Which blink pattern stands for which state of the link was not worked
out.

## What the firmware stores

| Flash | Contents |
|---|---|
| 0x77000 | The configuration, 76 bytes: a validity marker, the lock state, the paired KICKR, the two bike-geometry values for the grade calculation, and the factory calibration of the position sensor at +0x10 ([`motor.md`](motor.md#from-position-to-grade)) |
| 0x78000 | A second record with the serial number |
| 0x7F000 | Product data: product type and hardware revision |

The firmware changes the configuration in RAM and writes it to flash a little
later, when the copy in RAM differs from the one in flash.

Wahoo's bootloader erases 0x50000–0x76FFF before every firmware update, so the
configuration at 0x77000 survives an update.

## Start-up and restarts

- There is no homing move at power-up. The position comes from the
  potentiometer and the stored calibration.
- The watchdog has a 10-second timeout.
- After a restart that was not a power-up (watchdog, lockup, an unexpected
  reset) the firmware keeps its previous motor state. After a power-up it
  starts unlocked and at rest (inferred).
- Opcode `08` restarts the Climb, into the firmware update mode if `80` was
  sent before ([`firmware-update.md`](firmware-update.md)).

## Not known

- The blink patterns of the third light.
- Most of the 76 bytes of the configuration.
