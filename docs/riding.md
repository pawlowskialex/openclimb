# Riding with openclimb

With openclimb the Climb sits between your riding app and your trainer. The
app pairs with the Climb, the Climb connects to the trainer, and the grade the
app sends for the road moves the mast.

![The riding app pairs with the Climb, and the Climb connects to the trainer](images/how-it-connects.svg)

## Pairing

1. Plug the Climb in and wake the trainer (turn it on, or pedal a little).
   The Climb connects to the trainer you chose on the web page, or to the
   strongest FTMS trainer in range if you did not choose one.
2. In the riding app, pair **openclimb** as the controllable trainer and as
   the source of power and cadence.
3. Leave your own trainer out of the app's pairing screen. It is already
   connected to the Climb, and most trainers accept only one Bluetooth
   connection.

Everything the app sends to the trainer (resistance, ERG targets, simulation
parameters) is passed on, and the trainer's data comes back to the app. The
Climb reads the grade out of the simulation parameters on the way through.
Workouts in ERG mode usually carry no grade; the mast then stays where it is.

## Following and holding

The Climb is always in one of two modes. A tap on the remote's centre button
switches between them.

![The Ride tab of the web page: the bike, the current grade and the two modes](images/dashboard.png)

- **Follow.** The mast follows the grade from the app. The grade is scaled by
  the intensity setting, kept within the steepest climb and descent you set,
  and changes smaller than 0.5 % are ignored so the motor does not run for
  every ripple in the road. When you stop pedalling for 20 seconds, or the app
  disconnects, the Climb goes level; it tilts again when you pedal.
- **Hold.** The mast stays at one grade and ignores the app. Moving the Climb
  yourself, from the remote or the web page, switches to Hold.

## The remote

| Button | What it does |
|---|---|
| Tap centre | Switch between following and holding |
| Double tap centre | Go level and hold |
| Hold centre for 2 seconds | Clear a fault. While all three lights pulse: allow a firmware change |
| Tap up or down | 1 % steeper or flatter. While following, this is added to the app's grade |
| Hold up or down | Move freely, then hold |

| Light | What it means |
|---|---|
| Unlocked | Following. Breathing slowly: level until you pedal again |
| Lock | Holding. Double blink: a fault stopped the motor |
| Third light | App and trainer are both connected. A blip every 3 seconds: the trainer is missing |
| All three in turn | The Climb is finding its end stops |
| All three pulsing together | A phone or computer wants to update the firmware or go back to Wahoo's. Hold the centre button for two seconds to allow it. If that was not you, leave it alone; the lights stop after half a minute |
| All dark | Asleep after a minute without riding. Any button wakes them |

## Settings

The web page saves settings on the Climb as you change them. The command line
shows and changes the same values with `tools/openclimb settings`.

![The Settings tab of the web page](images/settings.png)

| Setting | What it does | Range | Default |
|---|---|---|---|
| Intensity | Share of the app's grade the mast follows. At 50 %, a 10 % climb tilts the bike 5 % | 10–150 % | 100 % |
| Steepest climb | Upper limit of the grade | 0–20 % | 20 % |
| Steepest descent | Lower limit of the grade | 0 to −15 % | −10 % |
| Go level when you stop pedalling | Seconds without pedalling, or without an app, before the Climb goes level. 0 keeps it tilted | 0–120 s | 20 s |
| Remote lights | Brightness of the lights on the remote. 0 keeps them dark | 0–100 % | 40 % |
| Motor speed | How fast the mast moves | 20–100 % | 100 % |
| Ignore changes smaller than | The smallest change of the app's grade that moves the mast | 0.05–2 % | 0.5 % |

The mechanics of the Climb reach about −10 % to +20 %, depending on the bike.

## Matching it to your bike

The Climb measures the height of the front axle. Turning that into a grade
needs two things about the bike, set once on the Settings tab:

- **The distance from the front axle to the rear axle**, in millimetres.
- **Where level is.** Put a spirit level on something horizontal on the bike,
  move the Climb until it reads level, and press **This is level**.

The travel calibration, which says what the position sensor reads at the two
ends of the travel, comes from the factory and is copied from your backup
during the install. If grades are clearly wrong near the top and bottom,
**Find the end stops** on the Settings tab measures the travel again: the mast
drives slowly into the bottom and the top stop. **Use the factory
calibration** puts the factory values back.

## Faults

The firmware stops the motor and keeps it stopped when something is wrong. The
lock light double-blinks, and the web page says what happened.

| Fault | Meaning |
|---|---|
| Position sensor out of range | The position reading is outside what the sensor can produce. Check the cable between the two boards if the Climb was opened |
| Stall | The motor was driven and the mast did not move. Something blocks it, or it is at an end stop |
| Move took too long | A move lasted more than 10 seconds |
| Motor driver not responding | The motor driver chip did not answer |
| Moved the wrong way | The mast moved against the commanded direction |

A fault stays until you clear it: hold the centre button for two seconds, or
press **Clear and carry on** on the page. Check that nothing blocks the mast
first.

## Safety

The Climb lifts the front of a bike with a rider on it. Keep hands, cables and
children away from the mast while it is plugged in. If the mast ever keeps
pushing against a stop, pull the power plug.

openclimb is an independent project. Wahoo does not make or support it, and
installing it is at your own risk.
