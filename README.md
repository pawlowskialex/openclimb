<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/hero-dark.png">
  <img src="docs/images/hero-light.png" alt="The openclimb web page: a bike on a trainer with its fork on the Climb, following a 2 % grade from the riding app">
</picture>

# openclimb

**Open firmware for the Wahoo KICKR CLIMB. It makes the Climb work with any
smart trainer that speaks standard Bluetooth (FTMS), not only with a KICKR.**

The KICKR CLIMB is a motorised mast that raises and lowers the front of a bike
on an indoor trainer to match the gradient of the road. Out of the box it takes
its grade only from a Wahoo KICKR. openclimb replaces the Climb's firmware so
that it takes the grade from the riding app instead.

It installs over Bluetooth from a web page, without opening the Climb, and it
saves a backup first that takes the Climb back to Wahoo's firmware whenever
you want.

**[Open the install page](https://pawlowskialex.github.io/openclimb/)** ·
[Install guide](docs/install.md) ·
[Riding with it](docs/riding.md) ·
[What is known about the Climb](docs/climb/README.md)

## How it works

![With Wahoo's firmware a KICKR sends the grade to the Climb over ANT. With openclimb the riding app pairs with the Climb, and the Climb connects to any FTMS trainer.](docs/images/how-it-connects.svg)

With openclimb the Climb sits between the riding app and the trainer. The app
pairs with a trainer called "openclimb". The Climb passes everything on to the
real trainer and back, and uses the grade in the app's simulation data to move
the mast.

- **Any FTMS trainer.** The Climb connects to the trainer you choose, or to
  the strongest one in range.
- **Follow or hold.** Follow the app's grade, or hold a grade you set. A tap on
  the remote switches between the two.
- **Yours to tune.** Intensity, steepest climb and descent, how small a ripple
  in the grade is ignored, motor speed, and the brightness of the remote's lights.
- **Matched to your bike.** Set the wheelbase and where level is, so 0 % is
  level and the grades are right.
- **Goes level when you stop.** After 20 seconds without pedalling the Climb
  levels the bike, and tilts again when you ride on.
- **The remote still works.** Up and down move the mast or nudge the grade by
  1 %, a double tap goes level.
- **Careful with the motor.** The firmware stops and reports when the mast
  stalls, moves the wrong way or takes too long, and a hardware timer cuts the
  motor if the firmware itself ever stops.
- **Updates over Bluetooth**, with a fallback to the previous version if a new
  one does not start. The Climb accepts new firmware only after a hold of the
  centre button on its remote.

## Install

You need a KICKR CLIMB of hardware revision 3 with Wahoo's firmware, a trainer
with Bluetooth FTMS, and Chrome or Edge (on iPhone and iPad the Bluefy app).

1. Open the [install page](https://pawlowskialex.github.io/openclimb/) and
   connect to your Climb.
2. Follow its four steps. The page saves a backup file of your Climb, with
   Wahoo's firmware in it, before it installs anything. Keep that file.
3. Choose your trainer on the page, then pair "openclimb" in your riding app.

![The install page lists what to check before starting: power, the backup, and keeping the page open](docs/images/install.png)

The [install guide](docs/install.md) has the details, the command-line
alternative, and how to go back to Wahoo's firmware.

No Climb at hand? The page runs against a simulated one at
[`?demo`](https://pawlowskialex.github.io/openclimb/?demo). The screenshots
here were taken that way.

> [!WARNING]
> Keep the Climb plugged in during the install. At the end there is about one
> second in which a power cut leaves it unable to start, and repairing that
> means opening the Climb and using a debug probe. Installing openclimb is at
> your own risk.

## Setting it up and riding

![The Ride tab: the current grade, follow and hold, and buttons to move the mast](docs/images/dashboard.png)

The same page is the dashboard of a Climb running openclimb: it shows what the
Climb is doing, chooses the trainer, and holds the settings. Everything on it
is also available from the remote or the command line.
[Riding with openclimb](docs/riding.md) covers pairing, the remote and its
lights, the settings and faults.

## The Climb as it ships

This repository is also a collection of what is known about the KICKR CLIMB
itself, for anyone who wants to do something else with one.

| | |
|---|---|
| [Overview](docs/climb/README.md) | The Climb in brief, and how grades are encoded |
| [Hardware](docs/climb/hardware.md) | nRF52832, pins, the cable between the boards, the debug port, the flash layout |
| [Motor, position and grade](docs/climb/motor.md) | The DRV8308 motor driver and its settings, the position sensor, the grade calculation, measurements |
| [Bluetooth protocol](docs/climb/bluetooth.md) | Wahoo's service and commands, including a grade command that needs no KICKR |
| [ANT link](docs/climb/ant.md) | How a KICKR controls the Climb, and how to stand in for one |
| [Remote and stored settings](docs/climb/remote.md) | Buttons, lights, the lock, and what the firmware keeps in flash |
| [Firmware update mode](docs/climb/firmware-update.md) | Wahoo's bootloader protocol, and what writing your own firmware involves |

A Climb with Wahoo's firmware can be driven without openclimb. The scripts in
[`stock/`](stock/README.md) set a grade over Bluetooth, or stand in for a KICKR
over ANT:

```sh
uv run stock/climb_control.py --grade 7.5
```

![The remote, the wireless board with the nRF52832, and the motor board with the DRV8308](docs/images/hardware.svg)

## What is in the repository

| Folder | Contents |
|---|---|
| [`fw/`](fw/README.md) | The firmware, in Rust on [Embassy](https://embassy.dev): the application, its bootloader, and the setup program that switches a Climb over |
| [`host/`](host/README.md) | Everything that talks to the Climb from a computer or phone, in Rust: shared by the command-line tool and the web page |
| [`web/`](web/) | The web page: install, dashboard, and return to Wahoo's firmware |
| [`tools/`](tools/README.md) | The `openclimb` command and scripts for development |
| [`stock/`](stock/README.md) | Scripts for a Climb running Wahoo's firmware |
| [`docs/`](docs/) | Guides, the protocols of openclimb, and the notes on the Climb |

For developers:

- [`fw/README.md`](fw/README.md): building, flashing over the debug port, what
  the firmware does, releasing.
- [`docs/ble-control.md`](docs/ble-control.md): openclimb's Bluetooth control
  service, for writing your own client.
- [`docs/bootstrap.md`](docs/bootstrap.md): how the switch between Wahoo's
  firmware and openclimb works, and the backup format.

```sh
fw/tools/make-image.sh             # firmware images and the web page's wasm module
tools/openclimb --help             # the command-line tool
python3 -m http.server 8765 --directory web    # the page, at http://localhost:8765
```

## Status and limits

- Developed and tested on one KICKR CLIMB: hardware revision 3, Wahoo firmware
  1.0.4. The install, the return to Wahoo's firmware and updates over
  Bluetooth were all run on that unit. The installer refuses other hardware
  revisions.
- Bluetooth only. openclimb does not implement the ANT link to a KICKR, so a
  KICKR cannot control a Climb that runs it. If your Climb works with your
  KICKR and you are happy with it, there is nothing to gain.
- The trainer has to support FTMS, and the riding app has to control the
  trainer over Bluetooth.
- The Climb accepts Bluetooth connections without pairing, as it does with
  Wahoo's firmware. Anyone in range can connect to it and move the mast.
  Replacing the firmware also needs a hold of the centre button on the remote.

## Not affiliated with Wahoo

openclimb is an independent project. It is not made, endorsed or supported by
Wahoo Fitness. "Wahoo", "KICKR" and "KICKR CLIMB" are trademarks of their
owner and are used here only to say what the firmware runs on.

The repository contains none of the software that ships on the Climb. The
installer works with the software already on your Climb, and downloads
Wahoo's firmware from Wahoo's own server into your backup.

Installing third-party firmware may void your warranty. The Climb is a
machine that lifts a bike with a rider on it: keep hands, cables and children
away from the mast, and use openclimb at your own risk.

## License

openclimb is released under the [MIT License](LICENSE).

The fonts of the web page are under the SIL Open Font License
([`web/fonts/OFL.txt`](web/fonts/OFL.txt)). The firmware images link Nordic's
SoftDevice Controller and MPSL libraries through the `nrf-sdc` and `nrf-mpsl`
crates; those libraries come under Nordic's own license.
