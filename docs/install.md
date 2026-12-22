# Installing openclimb

openclimb is installed over Bluetooth, from a web page or from a terminal. The
Climb stays closed. The installer saves a backup of your Climb first, and the
same backup takes it back to Wahoo's firmware whenever you want.

## What you need

- **A KICKR CLIMB, hardware revision 3, running Wahoo's firmware.** The
  installer reads the revision from the Climb and stops before changing
  anything if it is a different one.
- **A smart trainer that supports Bluetooth FTMS.** Its manual or product page
  says so. openclimb takes the grade from the riding app and passes everything
  else on to this trainer.
- **A browser with Web Bluetooth**, or a terminal with Rust for the
  command-line tool:

  | Device | Browser |
  |---|---|
  | Windows, Mac, Linux, ChromeOS | Chrome or Edge |
  | Android | Chrome |
  | iPhone, iPad | The free Bluefy app. Safari and Chrome cannot use Bluetooth on iOS |
  | Brave | Turn on `brave://flags/#brave-web-bluetooth-api` and restart |

If a KICKR already controls your Climb and you are happy with it, stay with
Wahoo's firmware. openclimb uses Bluetooth only and does not support the ANT
link between the KICKR and the Climb.

## Before you start

- **Keep the Climb plugged in until the installer says it is done.** At the end
  of the install there is about one second in which losing power leaves the
  Climb unable to start. Repairing that means opening it and using a debug
  probe ([`fw/README.md`](../fw/README.md)).
- **Keep the backup file.** Wahoo's firmware cannot be put back without it. The
  file belongs to your Climb: it holds its factory calibration, and it contains
  Wahoo's software, so do not share it.
- **Be online.** Before it changes anything, the installer downloads Wahoo's
  firmware 1.0.4 from Wahoo's server and puts it into the backup, so that
  going back later does not depend on that server.
- Close the Wahoo app and any riding app on every phone and computer nearby,
  and unplug a KICKR that controls the Climb. The Climb disappears from the
  browser's list while something else is connected to it.

## With the web page

Open the [install page](https://pawlowskialex.github.io/openclimb/) in one of
the browsers above and press **Connect your Climb**. With Wahoo's firmware the Climb is called "KICKR CLIMB" in the list
the browser shows. Connecting changes nothing.

![The install page: four steps, and what to check before starting](images/install.png)

The page then guides you through four steps. Each one starts with a button,
because a browser may only ask you to pick a Bluetooth device right after a
click.

1. **Start openclimb setup.** The page downloads Wahoo's firmware 1.0.4 for
   the backup. Then the Climb restarts in Wahoo's update mode and receives a
   small setup program.
2. **Back up your Climb.** The Climb now shows up as "openclimb setup". The
   page copies its memory to a file named `climb-….okbackup`, together with
   Wahoo's firmware, and downloads it. The browser keeps a second copy until
   you clear its data.
3. **Install openclimb.** Move the backup file somewhere safe, then confirm.
   The Climb switches over at the end of this step.
4. **Connect to openclimb.** The Climb restarts as "openclimb". Connect once
   more so the page can give it the factory calibration from the backup.

The whole install takes a few minutes. Until step 3, **Stop and put Wahoo's
firmware back** undoes everything.

If the page is closed or the connection drops along the way, open the page
again and connect. It recognises what the Climb is running and continues from
there.

## With the command line

The same steps run from a terminal. This needs Rust (through `rustup`) and a
checkout of this repository with the firmware images built
([`fw/README.md`](../fw/README.md)), or the three `.bin` files of a release in
one folder passed with `--images`.

```sh
tools/openclimb install            # backup, then install
tools/openclimb status             # live status of a Climb running openclimb
tools/openclimb --help             # every command
```

The backup is written to `backups/`. `tools/openclimb show <file>` checks
whether a backup file is enough to return to Wahoo's firmware. If you already
have Wahoo's file `Prod00034_HW003_KICKR_CLIMB_1.1.0.4.bin`, pass it with
`--stock <file>` and nothing is downloaded.

## Setting it up

After the install, the page shows the dashboard. Three things are worth doing
once:

1. **Choose your trainer** on the Trainer tab. The Climb then connects only to
   that one.

   ![The Trainer tab: the trainers the Climb found, and what to pair in the riding app](images/trainer.png)

2. **Match it to your bike** on the Settings tab: enter the distance between
   the axles, then move the Climb until a spirit level on the bike reads level
   and press **This is level**.
3. **Pair your riding app with "openclimb"**, as the controllable trainer and
   as the source of power and cadence. Leave your own trainer out of the app's
   pairing screen; it is already connected to the Climb.

Riding with it, the remote and the settings are described in
[`riding.md`](riding.md).

## Updating

When a newer version is published, the page offers it after you connect. The
update is on the Firmware tab and takes about two minutes. The Climb checks
the new firmware before it restarts, and returns to the previous version by
itself if the new one does not start.

The Climb accepts new firmware only from someone who is standing next to it.
When the update starts, the three lights on the remote pulse together: hold
the centre button for two seconds, and the update goes on. Going back to
Wahoo's firmware asks for the same hold.

From a terminal: `tools/openclimb update fw/target/openclimb.bin`.

## Going back to Wahoo's firmware

On the Firmware tab, press **Go back to Wahoo's firmware** and choose the
backup file made when you installed. From a terminal:
`tools/openclimb restore <backup file>`.

The page puts back Wahoo's start-up software, your Climb's own settings and
Wahoo's firmware 1.0.4, all from the backup. A backup made by an early version
of the installer does not hold Wahoo's firmware; the page then downloads it
from Wahoo's server, or asks you for the file.
Keep the Climb plugged in: near the end there are about five seconds in which
losing power leaves it unable to start.

Afterwards the Climb is as it was before the install, with its factory
calibration, and pairs with a KICKR or the Wahoo app as before. How this
works, and the few bytes that differ from the original state, are described in
[`bootstrap.md`](bootstrap.md).

## If something goes wrong

| What you see | What to do |
|---|---|
| The Climb is not in the browser's list | Close every app that could be connected to it, check that Bluetooth is on, unplug the Climb for a few seconds and plug it in again |
| The Climb is called "DFU", or the page says it is in update mode | It is in Wahoo's update mode. A computer or phone that remembers the Climb from Wahoo's firmware may still list it as "KICKR CLIMB" there; it is the same device. If Wahoo's firmware or the setup program is still on it, it restarts by itself after a minute. Otherwise connect with the page, which continues from there |
| The Climb is called "openclimb setup" | It is partway through a switch. Connect with the page and choose which way you were going, or run `tools/openclimb install --resume 3`, or `tools/openclimb cancel` to put Wahoo's firmware back |
| "openclimb" shows an old list of services on a Mac | macOS remembers a device's services by address. Turn Bluetooth off and on |
| The three lights on the remote pulse together | The page, or another device nearby, wants to change the firmware. Hold the centre button for two seconds to allow it, or leave it alone and the lights stop after half a minute |
| The lock light double-blinks and the mast does not move | A fault stopped the motor. Hold the centre button for two seconds, or clear it on the page ([`riding.md`](riding.md#faults)) |
| Nothing starts and no name appears after a power cut during the switch | The Climb needs a debug probe and a backup: [`fw/README.md`](../fw/README.md) and [`climb/firmware-update.md`](climb/firmware-update.md#recovery) |
