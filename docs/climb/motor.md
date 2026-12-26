# Motor, position and grade

How the Climb moves its mast: the motor driver and the settings Wahoo's
firmware gives it, the position sensor, the conversion from position to grade,
and measurements of the motor on a real unit.

## The drive in brief

- The motor is a three-phase brushless motor with Hall sensors.
- A **TI DRV8308** controller commutates it and drives six external MOSFETs.
  Its datasheet (TI SLVSCF7B) matches everything the firmware does with it.
- The microcontroller sets the motor's power with the duty cycle of a PWM
  signal on the DRV8308's CLKIN pin, and switches it on, off and around
  through register bits over SPI.
- A potentiometer reports the mast's position. The firmware closes the
  position loop itself; the DRV8308 runs open loop.

Pins and wiring are in [`hardware.md`](hardware.md).

## Talking to the DRV8308

SPI mode 0, most significant bit first, chip select **active high**. A frame
is 24 bits: one read/write bit (1 = read), seven address bits, sixteen data
bits. A read returns the register in the last sixteen bits of the same frame.

Wahoo's firmware reads every register back after writing it and retries up to
three times if the value differs.

## Register values of Wahoo's firmware

Written once at start-up, decoded with the datasheet:

| Register | Value | Fields |
|---|---|---|
| 0x00 | 0x9151 | AG_SETPT 9 (1.5 kHz), ENPOL 0, DIRPOL 0, BRKPOL 0, SYNRECT 1, PWMF 01 (50 kHz MOSFET PWM), SPDMODE 01 (Clock PWM mode), FGSEL 00, BRKMOD 0 (coast when disabled), RETRY 1 (restart by itself after a fault) |
| 0x01 | 0x0010 | ADVANCE 16 |
| 0x02 | 0x03FF | SPDREVS 3, MINSPD 255 |
| 0x03 | 0x0800 | BASIC 0, SPEEDTH 000, MOD120 0x800 |
| 0x04 | 0x0043 | HALLRST 00, DELAY 0, AUTOADV 0, AUTOGAIN 0, ENSINE 0, TDRIVE 01 (5 µs), DTIME 000 (60 ns), IDRIVE 011 (50 mA) |
| 0x05 | 0x3007 | INTCLK 011 (6.3 MHz), SPDGAIN 7 |
| 0x06 | 0x04B0 | HALLPOL 0, BYPFILT 0, FILK1 1200 |
| 0x07 | 0x03B6 | FILK2 950 |
| 0x08 | 0x012C | BYPCOMP 0, COMPK1 300 |
| 0x09 | 0x0258 | AA_SETPT 0, COMPK2 600 |
| 0x0A | 0xF064 | OCPDEG 11, OCPTH 11 (1000 mV), OVTH 0 (34.5 V), VREG_EN 0, LOOPGAIN 100 |
| 0x0B | 0x05DC | SPEED 1500 |
| 0x2A | read | FAULT: bits 5–0 are VMOV, CPFAIL, UVLO, OTS, CPOC, OCP. Writing 0 clears them |

In Clock PWM mode the DRV8308 scales the motor's drive by the duty cycle on
CLKIN (the datasheet allows 16–50 kHz; the firmware uses 24.4 kHz).

## Starting, stopping and reversing

The DRV8308's ENABLE and DIR pins are tied to fixed levels on the board, so
the firmware uses the polarity bits of register 0 instead: bit 11 (ENPOL)
switches the motor on and bit 10 (DIRPOL) sets the direction.

| Register 0 | ENPOL | DIRPOL | Effect |
|---|---|---|---|
| 0x9151 | 0 | 0 | Off, the motor coasts |
| 0x9551 | 0 | 1 | Off, the motor coasts |
| 0x9951 | 1 | 0 | Running, mast up (position reading rises) |
| 0x9D51 | 1 | 1 | Running, mast down (position reading falls) |

Wahoo's firmware reads the fault register after every stop and does not act on
what it reads. Because RETRY is set, the DRV8308 restarts by itself after a
fault.

A closed-loop move in Wahoo's firmware looks like this on the pins: register 0
is set to running, the CLKIN duty ramps from 1 % to 100 % over about 0.6 s,
holds, and ramps down as the position approaches the target. At the target the
duty goes to 0 and register 0 is set to off.

## Position

The potentiometer's wiper is read by the 12-bit ADC relative to the supply
voltage, so the position is a number from 0 to 4095. On the development unit:

| Position | Reading |
|---|---|
| Lower mechanical stop | 530 |
| Lower calibrated end (factory) | 626 |
| −10 % | 635 |
| 0 % | 1567 |
| +10 % | 2484 |
| +20 % | 3314 |
| Upper calibrated end (factory) | 3326 |
| Upper mechanical stop | 3426 |

That is about 92 counts per percent of grade. The full travel takes about four
seconds at full drive.

## From position to grade

Wahoo's firmware stores two numbers from the factory: the position readings at
the lower and upper calibrated ends of the travel (flash 0x77010, two u16).
It converts a reading to the height of the front axle, and the height to a
grade:

```
height (mm) = 238.4 + (reading − lower) × 296.8 / (upper − lower)
grade (%)   = (height × 0.996 − 340) × 100 / 1005
```

The calibrated ends are 238.4 mm and 535.2 mm of axle height. 340 mm is the
axle height of a level bike and 1005 mm the wheelbase that Wahoo's firmware
assumes by default. A KICKR can send two settings over ANT that are stored
next to them and probably replace them (inferred; [`ant.md`](ant.md)).
openclimb uses the same model and lets the rider set the
wheelbase and the level height ([`../ble-control.md`](../ble-control.md),
settings).

The Climb needs no calibration run after power-up. It knows where the mast is
from the potentiometer and the stored pair.

**Wahoo's firmware has a command that overwrites the stored pair**, and none
that reads it back: see the warning in [`bluetooth.md`](bluetooth.md#commands-not-to-send).

## Measured on the development unit

Measured with openclimb's 100 Hz trace and a microphone on the mast
(`tools/climb_lab.py`).

- **Speed** is proportional to the CLKIN duty and the same in both directions:
  about 7.5 counts per second for each percent of duty, minus 40. That is 40
  counts per second at 10 % and 720 at 100 % (7.8 % of grade per second). The
  mast starts moving 30–50 ms after a change of duty and coasts for the
  equivalent of 25–45 ms after the drive is removed.
- **Restarting.** The datasheet says a disabled driver waits for the motor to
  stand still for a second before it accepts a new enable. This unit does not:
  restarts and reversals 0.15–1.4 s after a stop begin as fast as a start from
  rest.
- **Fault register.** CPFAIL (bit 4) is set every time the driver wakes up and
  again when it is disabled. Cleared 5–100 ms after enabling, the register
  stays 0 for the rest of the move. Reading the register every 10 ms while the
  driver is disabled made every second start fail (driver enabled, duty
  applied, no motion). Reading it only while the motor is driven is harmless.
- **Position noise.** Single conversions scatter by about 20 counts. The mean
  of four has a standard deviation of 3.1 counts, and with 16-fold
  oversampling 0.6. Running the motor adds no measurable noise.
- **Register variants** were tried against Wahoo's values at 30, 60 and 100 %
  duty: BASIC = 1, SPEEDTH 12.5 % with ADVANCE 0, 16, 40 and 80, IDRIVE 10, 20
  and 130 mA with DTIME 240 ns, MOSFET PWM at 25 and 100 kHz, asynchronous
  rectification, and 180° sine drive. None changed the speed ripple or the
  position noise, and none was more than about 2 dB quieter at the same mast
  speed, except where a small change of speed moved the mast off a mechanical
  resonance near 740 Hz. ADVANCE 80 adds 7–10 % speed. The sound level follows
  the mast's speed, so the sound is mechanical.
- **Sound character** (three recordings each). What does
  change is how much of the sound is whine: the share of A-weighted energy in
  narrow tones. At 60 % duty it is 83 % going up and 57 % going down with
  Wahoo's values, and 50 % and 47 % with asynchronous rectification (register
  0 = 0x9051). At 100 % duty rectification makes no difference. openclimb uses
  asynchronous rectification for this reason.
- **Tones.** The mechanical tones keep fixed frequency ratios and move
  together with the mast's speed; the drive mode only changes their relative
  strength. With Wahoo's values at 60 % going up, 92 % of the tonal energy is
  on multiples of 249 Hz.

### Low speeds and a rider's weight

Measured on 2026-12-26 with `tools/climb_lab.py` (`lowspeed`, `creep`,
`load`), once with a bike and nobody on it and once with a rider sitting on
it. Speeds are in pot counts per second; 92 counts are 1 % of grade.

| Drive level | Up, empty | Up, rider | Down, empty | Down, rider |
|---|---|---|---|---|
| 12 % | 70 | 0 | 82 | 58 |
| 15 % | 94 | 0 | 107 | 83 |
| 20 % | 134 | 46 | 148 | 127 |
| 30 % | 212 | 133 | 226 | 198 |
| 50 % | 368 | 275 | 387 | 353 |
| 100 % | 727 | 624 | 753 | 732 |

- **Lowest levels.** With nothing on it the mast moves from a 5 % drive level
  upwards and 4 % downwards, at about 12 counts per second, and the level that
  starts it also keeps it moving. Lifting a rider from rest takes 15 to 20 %;
  kept moving by a controller, 14 % is enough.
- **Per percent of drive level** the mast gains about 7.4 counts per second in
  every case; the load shifts the level at which it starts to move.
- **Play.** After a reversal the motor turns for about 11 counts' worth before
  the mast follows: 0.16 s at 12 %, 0.4 s at 7 %, 1.0 s at 5 %. A move in the
  same direction as the one before starts within 0.08 s.
- **Following a slowly moving reference** under a PI controller that only
  drives one way, the mast stays within 1 to 1.5 counts on average at 5 to 70
  counts per second, in both directions and under both loads. At 20 counts
  per second and more it moves without pausing; at 5 it moves in hops of a
  few counts with pauses of up to 0.9 s. The controller settles at 4 to 12 %
  upwards with nothing on the mast and at 14 to 22 % under the rider (with
  the test's highest drive level raised from 20 to 25 %).

### Sine drive is unsafe on this hardware

With ENSINE set, the DRV8308 commutates from a timer and a single Hall sensor
once it considers the speed steady, so it cannot see which way the rotor
turns. In testing, after more than 100 normal positioning moves, the motor ran
against the commanded direction at full drive, twice:

- With SPEEDTH 12.5 % and asynchronous rectification, a downward move
  commanded 0.6 s after an upward one ran 1430 counts up into the upper stop.
- With SPEEDTH 25 %, at the end of an upward move the motor turned round as
  the drive fell to its minimum, ran 1450 counts down, and went on into the
  lower stop at the next command.

A position loop makes this worse: the error grows, so it drives harder, and
travel limits that follow the commanded direction do not act. In the same
sessions 2–9 % of the fault register reads during speed changes returned
0xFFFF, which never happened without ENSINE in about 8000 reads per setting.

Wahoo's SPEEDTH of 0.2 % keeps the timer commutation out of use, which has the
same effect as leaving ENSINE off. openclimb sets BASIC, refuses to set
ENSINE, and stops a move in which the mast goes 80 counts the wrong way.
