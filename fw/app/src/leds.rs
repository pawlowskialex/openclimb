//! The remote's three LEDs, dimmed and faded by PWM1.
//!
//! Lock and unlocked show the mode (hold / follow); the third LED shows that a
//! ride is on (an app and the trainer are connected). Everything fades to dark
//! after a minute without riding, app, buttons or motor movement. Steady means
//! a state, breathing means waiting, blinks mean a problem. All three pulsing
//! together ask for the press that allows a firmware change.

use core::cell::Cell;
use core::sync::atomic::Ordering;

use embassy_nrf::pwm::{DutyCycle, SimplePwm};
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_time::{Duration, Instant, Ticker};

use crate::behavior::{self, Mode};
use crate::drv8308::Drive;
use crate::{ble, motor, settings};

pub const PWM_TOP: u16 = 1000;
/// PWM channels, in the order the pins are passed to SimplePwm::new_3ch:
/// P0.26 lock, P0.27 the third (white) LED, P0.28 unlocked.
const LOCK: usize = 0;
const RIDE: usize = 1;
const UNLOCKED: usize = 2;

const FRAME: Duration = Duration::from_millis(20);
const SLEEP_AFTER: Duration = Duration::from_secs(60);
const BREATHE_MS: u64 = 4000;
/// Period of the pulse that asks for a press of the centre button.
const ASK_MS: u64 = 1000;
const PROBLEM_MS: u64 = 3000;
const FLASH: Duration = Duration::from_millis(150);
/// The fault signal: two pulses of this length, this far apart, every second.
const BLINK_MS: u64 = 100;
const BLINK_GAP_MS: u64 = 100;
const BLINK_PERIOD_MS: u64 = 1000;
/// While the end stops are being found the three LEDs light in turn, each
/// for this long.
const CHASE_STEP_MS: u64 = 250;
/// Length of the blip that shows the trainer is missing, once per PROBLEM_MS.
const PROBLEM_BLIP_MS: u64 = 120;
/// How far the ride LED dims, as a share of its level, to acknowledge a tap.
const FLASH_DEPTH: f32 = 0.7;
const LEDS: usize = 3;
/// Fraction of the way to the target level per frame: about 150 ms fades.
const FADE: f32 = 0.25;

static LAST_ACTIVITY: Mutex<CriticalSectionRawMutex, Cell<Option<Instant>>> = Mutex::new(Cell::new(None));
static FLASH_UNTIL: Mutex<CriticalSectionRawMutex, Cell<Option<Instant>>> = Mutex::new(Cell::new(None));

/// Keeps the LEDs awake.
pub fn poke() {
    LAST_ACTIVITY.lock(|c| c.set(Some(Instant::now())));
}

/// A short flash of the ride LED, acknowledging a button tap.
pub fn flash() {
    poke();
    FLASH_UNTIL.lock(|c| c.set(Some(Instant::now() + FLASH)));
}

/// 0 → 1 → 0 over `period` ms, eased so it reads as breathing.
fn breathe(t: u64, period: u64) -> f32 {
    let x = (t % period) as f32 / period as f32;
    let tri = 1.0 - (2.0 * x - 1.0).abs();
    tri * tri * (3.0 - 2.0 * tri)
}

/// Two short pulses per second.
fn double_blink(t: u64) -> f32 {
    let t = t % BLINK_PERIOD_MS;
    let second = BLINK_MS + BLINK_GAP_MS;
    if t < BLINK_MS || (second..second + BLINK_MS).contains(&t) {
        1.0
    } else {
        0.0
    }
}

fn targets(now: Instant, t: u64) -> [f32; LEDS] {
    let st = motor::status();
    let b = behavior::state();
    let mut out = [0.0f32; LEDS];
    if crate::approval::asking() {
        return [breathe(t, ASK_MS); LEDS];
    }
    if st.is_some_and(|s| s.fault.is_some()) {
        out[LOCK] = double_blink(t);
        return out;
    }
    if b.mode == Mode::Calibrating || st.is_some_and(|s| s.sweeping) {
        out[(t / CHASE_STEP_MS) as usize % LEDS] = 1.0;
        return out;
    }

    let app = behavior::APP_CONNECTED.load(Ordering::Relaxed);
    let trainer = ble::TRAINER_CONNECTED.load(Ordering::Relaxed);
    let pedalling = behavior::cadence_rpm().is_some_and(|c| c > 0);
    let moving = st.is_some_and(|s| s.drive != Drive::Off);
    if app || pedalling || moving {
        poke();
    }
    let awake = LAST_ACTIVITY
        .lock(|c| c.get())
        .is_some_and(|a| a.elapsed() < SLEEP_AFTER);
    if !awake {
        return out;
    }

    match b.mode {
        Mode::Hold => out[LOCK] = 1.0,
        Mode::Follow if b.auto_leveled && b.app_grade.is_some() => out[UNLOCKED] = breathe(t, BREATHE_MS),
        _ => out[UNLOCKED] = 1.0,
    }
    if app && trainer {
        out[RIDE] = 1.0;
    } else if app {
        out[RIDE] = if t % PROBLEM_MS < PROBLEM_BLIP_MS { 1.0 } else { 0.0 };
    }
    if FLASH_UNTIL.lock(|c| c.get()).is_some_and(|u| now < u) {
        out[RIDE] = 1.0 - out[RIDE] * FLASH_DEPTH;
    }
    out
}

#[embassy_executor::task]
pub async fn leds_task(mut pwm: SimplePwm<'static>) {
    pwm.set_all_duties([DutyCycle::inverted(0); 4]);
    pwm.enable();
    poke();
    let start = Instant::now();
    let mut level = [0.0f32; LEDS];
    let mut ticker = Ticker::every(FRAME);
    loop {
        let now = Instant::now();
        let t = (now - start).as_millis();
        let target = targets(now, t);
        let brightness = settings::get().led_brightness as f32 / 100.0;
        let mut duties = [DutyCycle::inverted(0); 4];
        for i in 0..LEDS {
            level[i] += (target[i] - level[i]) * FADE;
            // Squared for a roughly even perceived fade.
            let l = level[i] * brightness;
            duties[i] = DutyCycle::inverted((l * l * PWM_TOP as f32) as u16);
        }
        pwm.set_all_duties(duties);
        ticker.next().await;
    }
}
