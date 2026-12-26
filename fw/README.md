# openclimb firmware for the KICKR CLIMB

Rust (embassy) firmware that replaces Wahoo's firmware on the Climb's nRF52832.
This document is for building and changing it; installing a released version
is described in [`../docs/install.md`](../docs/install.md).
Hardware it drives: [`../docs/climb/hardware.md`](../docs/climb/hardware.md) and
[`../docs/climb/motor.md`](../docs/climb/motor.md).

| Crate | Flash | Purpose |
|---|---|---|
| `bootloader` | 0x00000-0x03FFF | A/B bootloader (embassy-boot). Swaps in a staged update, reverts an update the app does not confirm, starts the watchdog (8 s). |
| (state) | 0x04000-0x04FFF | bootloader state page |
| `app` | 0x05000-0x40FFF | the firmware |
| (DFU) | 0x41000-0x7DFFF | staging slot for updates |
| (config) | 0x7E000-0x7FFFF | settings store |
| `bootstrap` | (0x29000, on Wahoo's layout) | Installs openclimb on a stock Climb over Bluetooth, after saving a backup; see `../docs/bootstrap.md`. |

Installing overwrites Wahoo's SoftDevice, bootloader and settings pages, so the
stock firmware can only be restored from a backup of the unit.

## What you need

- [rustup](https://rustup.rs). `rust-toolchain.toml` selects the toolchain and
  the `thumbv7em-none-eabihf` target.
- [Nix](https://nixos.org/download). The scripts in `tools/` get `objcopy`,
  `probe-rs` and `wasm-bindgen` from nixpkgs, so nothing else has to be
  installed.
- For the debug port: a probe that probe-rs supports, such as a J-Link.

```sh
cargo build --release -p openclimb    # the application
tools/make-image.sh                   # all three images, and the web page's wasm module
```

## First install over Bluetooth

On a Climb running Wahoo's firmware, the web page in `../web` (or
`../tools/openclimb install`) installs the
bootstrap through Wahoo's own update mode, saves a backup of the flash, and
installs openclimb. The same page returns the Climb to Wahoo's firmware from
that backup. How it works: `../docs/bootstrap.md`. Run `tools/make-image.sh`
first; it writes the three images to `target/` and `../web/firmware/` and
builds the pages' wasm module into `../web/pkg/`.

## First install (SWD)

Probe to the GEM 2 module: pin 22 SWDIO, 23 SWDCLK, 17 GND, 18 VCC (target
voltage reference only; power the Climb from its own supply). Where the pins
are: [`../docs/climb/hardware.md`](../docs/climb/hardware.md#debug-port-swd).
Never use the probe while the motor is moving.

```sh
tools/backup.sh      # reads flash, UICR and FICR twice into ../backups/<date>/
tools/install.sh     # bootloader + blank state page + app; refuses without a backup
```

## Iterating

```sh
cargo run --release -p openclimb    # flashes only the app slot and shows defmt logs
cargo run --release -p openclimb --features lab    # the same, with the tuning aids
```

The `lab` feature adds the tuning aids that `../tools/climb_lab.py` uses:
motor parameters, DRV8308 registers and a trace over Bluetooth
(`../docs/ble-control.md`). Released images are built without it, because any
Bluetooth client could use them.

A panic is logged as just `panic`. Add `--features panic-message` to log its
message and source location too; that makes the image about 24 KB larger.

## What the firmware does

- **FTMS proxy.** The Climb advertises as an FTMS trainer named `openclimb`.
  While an app or the web page is connected to it, and for 30 s after, it is
  connected to an FTMS trainer (the strongest one in range, or the one pinned
  from the web page). Control point commands go to the trainer, its data comes
  back, and the grade in "Set Indoor Bike Simulation Parameters" drives the
  mast. The trainer's feature and range values are stored in flash, so that an
  app reads them before the trainer is connected, and the app's last target
  (power, resistance or simulation parameters) is sent to the trainer when it
  connects.
- **Following and holding.** The mast follows the app's grade, scaled by the
  intensity for climbs or the one for descents, limited to the steepest
  climb/descent, plus the remote offset. The grade is averaged over the time
  between two of the app's messages, which turns its steps into straight
  lines and cannot overshoot, and ripples smaller than the setting (0.25 %)
  are taken out (`app/src/behavior.rs`, `Glide`). The motor task follows the
  result in runs that last as long as the grade keeps changing
  (`app/src/motor.rs`, `follow_wanted`): the drive level is what the grade's
  speed takes, plus a part for the distance behind, plus a part that grows
  while the mast stays behind, which is how it finds the level a rider's
  weight needs. What the rider or the remote asks for is a positioning move
  instead: it starts at a 12 % drive level, which rises while the mast does
  not advance.
  While following it goes level when the trainer has reported no pedalling
  and the app's grade has not changed for 20 s (or the app has gone for 20 s)
  and returns when the rider pedals again. Hold mode ignores the app.
- **Remote.** Centre tap: follow ⇄ hold. Centre double tap: level and hold.
  Centre long press (2 s): clear a fault, or allow a firmware change while the
  remote asks for it. Up/down tap: ±1 % (an offset on the
  app's grade while following, a step while holding). Up/down held: move freely,
  then hold.
- **Remote LEDs** (`app/src/leds.rs`), dimmed and faded by PWM1: unlocked =
  following (slow breathe while levelled waiting for pedalling), lock = holding,
  third = ride on (app and trainer connected; a blip every 3 s if the trainer
  is missing). Lock double blink = fault, all three chase = finding end stops,
  all three pulsing together = asking for the long press that allows a
  firmware change.
  Dark after 60 s without riding, app, buttons or motor movement.
- **Calibration.** Wahoo's model (`../docs/ble-control.md`, settings): wheelbase,
  level height ("This is level" on the page) and the two calibrated ends of
  travel, which an end-stop sweep can re-derive.
- **Safety.** The speed signal to the motor driver is cut by a hardware timer
  50 ms after the control loop last ran, so a hung or halted CPU stops the
  motor; the watchdog (8 s, also running while a debugger holds the CPU) then
  resets the chip. Do not use the debug probe while the motor is moving.
  A move stops with a fault when the mast goes 80 pot counts against the
  commanded direction. Faults stay until they are cleared (centre long press
  or the page), whatever is commanded meanwhile.
  The motor stops at the calibrated ends of travel (mechanical stops about 3.5 % beyond them)
  and latches a fault on a stall (under 10 counts in 0.5 s at 40 % drive or
  more), on a positioning move longer than 10 s, on a following run that has been
  more than 40 counts behind its grade for 3 s without advancing 30, or on a
  pot reading outside 150-3950.
- **Control service and updates.** Live status, commands and firmware upload
  over Bluetooth, used by the web page in `../web` and `../tools/openclimb`.
  The connection needs no pairing, so an upload and the return to Wahoo's
  firmware start only after a long press of the centre button
  (`app/src/approval.rs`). Protocol: `../docs/ble-control.md`.

## Updating over Bluetooth

```sh
tools/make-image.sh                           # writes target/openclimb-<version>.bin
python3 -m http.server 8765 --directory ../web   # then open http://localhost:8765 in Chrome
```

or from a terminal: `../tools/openclimb update target/openclimb.bin`.

From firmware 0.6.0 on the Climb accepts the upload only after a long press of
the centre button on its remote; the page and the tool say when.

## Testing the switch without a Climb

`tools/test_bootstrap.py` runs the install and the return to Wahoo's firmware
in an emulator, on a copy of a flash backup made by `tools/backup.sh`, and
checks the flash after each step (`../docs/bootstrap.md`, Tests). From the
repository's root, after `tools/make-image.sh`:

```sh
uv run --with unicorn python -I fw/tools/test_bootstrap.py backups/<date>/flash.bin
```

## Releasing

1. Raise the version in `app/Cargo.toml`, run `tools/make-image.sh`, and test the
   image on a Climb.
2. Write the notes as `release-notes/<version>.md`. Commit and push, then run
   `tools/release.sh release-notes/<version>.md`. It drafts a GitHub
   release `v<version>` with the three images. It refuses if `fw/` has changes
   that are not committed, or if a rebuild differs from the images that were tested.
3. Publish the draft on GitHub. The web page redeploys with it and offers the
   update to everyone whose Climb runs an older version.

The web page shows the notes as "What is new", so write them for riders. It
shows paragraphs and lists; other Markdown appears as plain text. To withdraw a
version, delete its release or turn it into a draft: the page goes back to the one before.
