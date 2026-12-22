//! Decides where the mast should be. The mast either follows the app's grade
//! (scaled, limited, offset by the remote and filtered so small changes do not
//! move it) or holds where the rider put it. While following it goes level when
//! the rider stops pedalling or the app goes away, and comes back when riding
//! resumes.

use core::cell::Cell;
use core::sync::atomic::{AtomicBool, AtomicU16, Ordering};

use embassy_futures::select::{Either3, select3};
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_time::{Duration, Instant, Timer};

use crate::calibration;
use crate::drv8308::Drive;
use crate::motor::{self, COMMANDS, Command, SWEEP_RESULT};
use crate::settings;

const TICK: Duration = Duration::from_millis(200);
/// Remote taps move the grade by this much, 0.01 %.
const STEP: i16 = 100;
const OFFSET_LIMIT: i16 = 1000;
/// Cadence older than this counts as no data.
const CADENCE_STALE: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, PartialEq, Eq, defmt::Format)]
pub enum Event {
    /// Grade from the app's Set Indoor Bike Simulation Parameters, 0.01 %.
    AppGrade(i16),
    CenterTap,
    CenterDouble,
    CenterLong,
    Tap(Drive),
    HoldStart(Drive),
    HoldEnd,
    /// From the web page.
    Grade(i16),
    Jog(Drive),
    Stop,
    Follow,
    Hold,
    Level,
    ClearFault,
    SetLevelHere,
    Calibrate,
}

#[derive(Clone, Copy, PartialEq, Eq, defmt::Format)]
pub enum Mode {
    Follow,
    Hold,
    Calibrating,
}

#[derive(Clone, Copy, defmt::Format)]
pub struct State {
    pub mode: Mode,
    pub offset: i16,
    pub app_grade: Option<i16>,
    pub auto_leveled: bool,
}

pub static EVENTS: Channel<CriticalSectionRawMutex, Event, 8> = Channel::new();
pub static STATE: Mutex<CriticalSectionRawMutex, Cell<State>> = Mutex::new(Cell::new(State {
    mode: Mode::Follow,
    offset: 0,
    app_grade: None,
    auto_leveled: false,
}));
pub static APP_CONNECTED: AtomicBool = AtomicBool::new(false);
/// Latest cadence from the trainer, 0.5 rpm, and when it arrived.
pub static CADENCE: AtomicU16 = AtomicU16::new(0);
pub static CADENCE_AT: Mutex<CriticalSectionRawMutex, Cell<Option<Instant>>> = Mutex::new(Cell::new(None));
/// Settings to store; the Bluetooth task owns the flash driver and saves them.
pub static SAVE: Channel<CriticalSectionRawMutex, settings::Settings, 2> = Channel::new();

pub fn state() -> State {
    STATE.lock(|s| s.get())
}

pub fn send(e: Event) {
    crate::leds::poke();
    if EVENTS.try_send(e).is_err() {
        defmt::warn!("event dropped: {}", e);
    }
}

pub fn cadence_rpm() -> Option<u16> {
    let fresh = CADENCE_AT
        .lock(|c| c.get())
        .is_some_and(|t| Instant::now() - t < CADENCE_STALE);
    fresh.then(|| CADENCE.load(Ordering::Relaxed) / 2)
}

struct Behavior {
    state: State,
    /// The grade last sent to the motor while following.
    sent: Option<i16>,
    /// Where the rider put the mast in hold mode.
    hold_target: Option<i16>,
    force: bool,
    app_lost_at: Option<Instant>,
    still_since: Option<Instant>,
}

impl Behavior {
    async fn motor(&self, c: Command) {
        COMMANDS.send(c).await;
    }

    async fn hold(&mut self) {
        self.state.mode = Mode::Hold;
        self.hold_target = None;
        self.motor(Command::Stop).await;
    }

    async fn hold_at(&mut self, g: i16) {
        let s = settings::get();
        let g = g.clamp(s.min_grade, s.max_grade);
        self.state.mode = Mode::Hold;
        self.hold_target = Some(g);
        self.motor(Command::Grade(g)).await;
    }

    async fn follow(&mut self) {
        self.state.mode = Mode::Follow;
        self.force = true;
    }

    fn current_grade() -> i16 {
        motor::status().map_or(0, |s| s.grade)
    }

    async fn handle(&mut self, e: Event) {
        defmt::info!("event {}", e);
        if self.state.mode == Mode::Calibrating && !matches!(e, Event::Stop | Event::ClearFault | Event::AppGrade(_)) {
            return;
        }
        match e {
            Event::AppGrade(g) => {
                self.state.app_grade = Some(g);
                self.app_lost_at = None;
            }
            Event::CenterTap => match self.state.mode {
                Mode::Follow => self.hold().await,
                _ => self.follow().await,
            },
            Event::CenterDouble | Event::Level => self.hold_at(0).await,
            Event::CenterLong | Event::ClearFault => {
                self.motor(Command::ClearFault).await;
                self.force = true;
            }
            Event::Tap(d) => {
                crate::leds::flash();
                let step = if d == Drive::Up { STEP } else { -STEP };
                match self.state.mode {
                    Mode::Follow if self.state.app_grade.is_some() => {
                        self.state.offset = (self.state.offset + step).clamp(-OFFSET_LIMIT, OFFSET_LIMIT);
                        self.force = true;
                    }
                    _ => {
                        let base = self.hold_target.unwrap_or_else(Self::current_grade);
                        self.hold_at(base + step).await;
                    }
                }
            }
            Event::HoldStart(d) | Event::Jog(d) if d != Drive::Off => {
                self.state.mode = Mode::Hold;
                self.hold_target = None;
                self.motor(Command::Jog(d)).await;
            }
            Event::HoldEnd | Event::Jog(_) | Event::Stop => {
                if self.state.mode == Mode::Calibrating {
                    self.state.mode = Mode::Hold;
                }
                self.hold().await;
            }
            Event::HoldStart(_) => {}
            Event::Grade(g) => self.hold_at(g).await,
            Event::Follow => self.follow().await,
            Event::Hold => self.hold().await,
            Event::SetLevelHere => {
                if let Some(st) = motor::status() {
                    let mut s = settings::get();
                    s.cal.level = calibration::level_at(&s.cal, st.pot);
                    save(s).await;
                    self.force = true;
                }
            }
            Event::Calibrate => {
                self.state.mode = Mode::Calibrating;
                SWEEP_RESULT.reset();
                self.motor(Command::Sweep).await;
            }
        }
    }

    async fn sweep_done(&mut self, r: Option<(u16, u16)>) {
        match r {
            Some((low, high)) if high > low + 2000 => {
                let mut s = settings::get();
                s.cal = calibration::from_stops(&s.cal, low, high);
                defmt::info!("calibrated: {}", s.cal);
                save(s).await;
                self.hold_at(0).await;
            }
            other => {
                defmt::warn!("calibration failed: {}", other);
                self.hold().await;
            }
        }
    }

    /// Re-evaluates the target while following.
    async fn tick(&mut self) {
        let s = settings::get();
        let now = Instant::now();
        let app = APP_CONNECTED.load(Ordering::Relaxed);
        if app {
            self.app_lost_at = None;
        } else if self.state.app_grade.is_some() && self.app_lost_at.is_none() {
            self.app_lost_at = Some(now);
        }
        match cadence_rpm() {
            Some(0) => {
                self.still_since.get_or_insert(now);
            }
            _ => self.still_since = None,
        }
        if self.state.mode != Mode::Follow {
            return;
        }
        let wait = Duration::from_secs(s.auto_level_s as u64);
        if s.auto_level_s > 0 && self.app_lost_at.is_some_and(|t| now - t >= wait) {
            defmt::info!("app gone; going level");
            self.state.app_grade = None;
            self.state.offset = 0;
            self.app_lost_at = None;
            self.state.auto_leveled = false;
            self.sent = Some(0);
            self.motor(Command::Grade(0)).await;
            return;
        }
        let still = s.auto_level_s > 0 && self.still_since.is_some_and(|t| now - t >= wait);
        if still != self.state.auto_leveled {
            self.state.auto_leveled = still;
            self.force = true;
            defmt::info!("auto level {}", if still { "on: rider stopped" } else { "off: riding" });
        }
        let Some(app_grade) = self.state.app_grade else { return };
        let target = if self.state.auto_leveled {
            0
        } else {
            let scaled = (app_grade as i32 * s.intensity as i32 / 100) as i16;
            scaled.saturating_add(self.state.offset).clamp(s.min_grade, s.max_grade)
        };
        let moved_enough = self.sent.is_none_or(|g| g.abs_diff(target) >= s.deadband as u16);
        if self.force || moved_enough {
            self.force = false;
            self.sent = Some(target);
            self.motor(Command::Grade(target)).await;
        }
    }
}

async fn save(s: settings::Settings) {
    settings::CURRENT.lock(|c| c.set(s));
    SAVE.send(s).await;
}

#[embassy_executor::task]
pub async fn behavior_task() {
    let mut b = Behavior {
        state: state(),
        sent: None,
        hold_target: None,
        force: false,
        app_lost_at: None,
        still_since: None,
    };
    loop {
        match select3(EVENTS.receive(), Timer::after(TICK), SWEEP_RESULT.wait()).await {
            Either3::First(e) => b.handle(e).await,
            Either3::Second(()) => {}
            Either3::Third(r) => b.sweep_done(r).await,
        }
        b.tick().await;
        STATE.lock(|s| s.set(b.state));
    }
}
