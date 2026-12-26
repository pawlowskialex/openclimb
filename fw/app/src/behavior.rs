//! Decides where the mast should be. The mast either follows the app's grade
//! (scaled, limited, offset by the remote, averaged over time and with ripples
//! taken out) or holds where the rider put it. While following it goes level
//! when the rider stops or the app goes away, and comes back when riding
//! resumes.

use core::cell::Cell;
use core::ops::RangeInclusive;
use core::sync::atomic::{AtomicBool, AtomicU16, Ordering};

use embassy_futures::select::{Either3, select3};
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_time::{Duration, Instant, Ticker};

use crate::calibration;
use crate::drv8308::Drive;
use crate::motor::{self, COMMANDS, Command, SWEEP_RESULT};
use crate::settings;

const TICK: Duration = Duration::from_millis(50);
const TICK_MS: u32 = 50;
/// Apps send the grade in steps, about once a second. Until an app has shown
/// its own rhythm, this is taken as the time between two of its messages.
const APP_INTERVAL_MS: u32 = 1000;
/// Times between two messages outside this range say nothing about the app's
/// rhythm: two writes in a row, or a pause.
const APP_INTERVAL_RANGE_MS: RangeInclusive<u32> = 150..=2500;
/// How many ticks the average of the app's grade can cover.
const AVERAGE_TICKS: RangeInclusive<usize> = 2..=40;
const HISTORY: usize = *AVERAGE_TICKS.end();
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

/// The grade the mast is sent to while it follows a changing grade: the
/// average of the wanted grade over the time between two of the app's
/// messages, which turns the app's steps into straight lines from one value
/// to the next. An average never leaves the range of the values it is made
/// of, so the mast cannot overshoot what the app sent.
struct Glide {
    /// The grade wanted on each of the last ticks; the newest is at `newest`.
    history: [i16; HISTORY],
    newest: usize,
    /// How many ticks the average covers.
    ticks: usize,
    /// The average with ripples taken out: it moves only as far as it must to
    /// stay within the slack of the average.
    steady: f32,
}

impl Glide {
    fn at(grade: i16, ticks: usize) -> Self {
        Self {
            history: [grade; HISTORY],
            newest: 0,
            ticks,
            steady: grade as f32,
        }
    }

    /// One tick with `wanted` as the grade wanted now and `interval` ticks
    /// between the app's messages; returns the grade for the mast.
    fn advance(&mut self, wanted: i16, interval: usize, slack: f32) -> i16 {
        self.newest = (self.newest + 1) % HISTORY;
        self.history[self.newest] = wanted;
        // One tick at a time, so that a change of rhythm does not move the mast.
        self.ticks = match interval.cmp(&self.ticks) {
            core::cmp::Ordering::Greater => self.ticks + 1,
            core::cmp::Ordering::Less => self.ticks - 1,
            core::cmp::Ordering::Equal => self.ticks,
        };
        let sum: i32 = (0..self.ticks)
            .map(|back| self.history[(self.newest + HISTORY - back) % HISTORY] as i32)
            .sum();
        let average = sum as f32 / self.ticks as f32;
        self.steady = self.steady.clamp(average - slack, average + slack);
        (self.steady + if self.steady < 0.0 { -0.5 } else { 0.5 }) as i16
    }
}

struct Behavior {
    state: State,
    /// The grade last sent to the motor while following.
    sent: Option<i16>,
    glide: Option<Glide>,
    /// Where the rider put the mast in hold mode.
    hold_target: Option<i16>,
    force: bool,
    app_lost_at: Option<Instant>,
    /// Since when the trainer has reported no pedalling.
    still_since: Option<Instant>,
    /// When the app last sent a grade, and when it last sent a different one.
    app_at: Option<Instant>,
    app_changed_at: Option<Instant>,
    /// The usual time between two of the app's messages.
    app_interval_ms: u32,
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
                let now = Instant::now();
                if let Some(last) = self.app_at {
                    let gap = (now - last).as_millis() as u32;
                    if APP_INTERVAL_RANGE_MS.contains(&gap) {
                        self.app_interval_ms = (self.app_interval_ms * 3 + gap) / 4;
                    }
                }
                self.app_at = Some(now);
                if self.state.app_grade != Some(g) {
                    self.app_changed_at = Some(now);
                }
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
            self.glide = None;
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
            self.glide = None;
            self.motor(Command::Grade(0)).await;
            return;
        }
        // A rider who coasts down a descent is not pedalling either, but the
        // app's grade keeps changing; it stays the same for one who has
        // stopped. Once level, the mast stays level until the rider pedals:
        // a grade from the app must not move it under someone getting off.
        let stopped_since = self
            .still_since
            .map(|t| self.app_changed_at.map_or(t, |changed| t.max(changed)));
        let still = s.auto_level_s > 0
            && if self.state.auto_leveled {
                self.still_since.is_some()
            } else {
                stopped_since.is_some_and(|t| now - t >= wait)
            };
        if still != self.state.auto_leveled {
            self.state.auto_leveled = still;
            self.force = true;
            defmt::info!("auto level {}", if still { "on: rider stopped" } else { "off: riding" });
        }
        let Some(app_grade) = self.state.app_grade else { return };
        let target = if self.state.auto_leveled {
            0
        } else {
            let share = if app_grade < 0 {
                s.descent_intensity
            } else {
                s.intensity
            };
            let scaled = (app_grade as i32 * share as i32 / 100).clamp(i16::MIN as i32, i16::MAX as i32) as i16;
            scaled.saturating_add(self.state.offset).clamp(s.min_grade, s.max_grade)
        };
        let interval = (((self.app_interval_ms + TICK_MS / 2) / TICK_MS) as usize)
            .clamp(*AVERAGE_TICKS.start(), *AVERAGE_TICKS.end());
        // What the rider or the remote asked for, and the first grade of a
        // ride, are not averaged: the mast goes there directly, as a
        // positioning move. Every later change is followed.
        let (Some(glide), Some(sent), false) = (&mut self.glide, self.sent, self.force) else {
            self.force = false;
            self.glide = Some(Glide::at(target, interval));
            self.sent = Some(target);
            self.motor(Command::Grade(target)).await;
            return;
        };
        let goal = glide.advance(target, interval, s.deadband as f32 / 2.0);
        if goal != sent {
            self.sent = Some(goal);
            self.motor(Command::Follow(goal)).await;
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
        glide: None,
        hold_target: None,
        force: false,
        app_lost_at: None,
        still_since: None,
        app_at: None,
        app_changed_at: None,
        app_interval_ms: APP_INTERVAL_MS,
    };
    let mut ticker = Ticker::every(TICK);
    loop {
        match select3(EVENTS.receive(), ticker.next(), SWEEP_RESULT.wait()).await {
            Either3::First(e) => b.handle(e).await,
            Either3::Second(()) => b.tick().await,
            Either3::Third(r) => b.sweep_done(r).await,
        }
        STATE.lock(|s| s.set(b.state));
    }
}
