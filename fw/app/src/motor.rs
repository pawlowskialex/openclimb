//! Mast position control: pot feedback on AIN1, speed on PWM0 (DRV8308 CLKIN),
//! run and direction through the DRV8308 control register.

use core::cell::Cell;

use embassy_nrf::pwm::{DutyCycle, SimplePwm};
use embassy_nrf::saadc::Saadc;
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Instant, Ticker, Timer};

use crate::calibration::{self, POT_VALID_MAX, POT_VALID_MIN};
use crate::deadman::Deadman;
use crate::drv8308::{self, Drive, Drv8308};
use crate::lab;
use crate::settings;

/// PWM0 counts at 4 MHz, so this top value gives 24.4 kHz on CLKIN, as Wahoo's
/// firmware does. The DRV8308 accepts 16 to 50 kHz. With the tuning aids it
/// counts at 16 MHz to the same frequency, which sets the drive level in steps
/// of 0.15 % instead of 0.6 %.
pub const PWM_TOP: u16 = if cfg!(feature = "lab") { 656 } else { 164 };
const PWM_CHANNEL: usize = 0;
const FULL_DUTY: f32 = 100.0;

const TICK: Duration = Duration::from_millis(10);
/// The pot is read this many times per tick, each reading oversampled.
const POT_READINGS: usize = 4;
/// 2^6 conversions per reading already take longer than a tick.
const ADC_OVERSAMPLE_MAX: u16 = 6;
/// Time for the ADC's reference to settle after its offset calibration.
const ADC_SETTLE: Duration = Duration::from_millis(10);

const STALL_MIN_COUNTS: u16 = 10;
const STALL_MIN_DUTY: f32 = 40.0;
/// A positioning move that has had the drive level it asked for this long
/// while the mast advanced less than this many counts gets a higher level.
/// The lowest level moves a mast with nothing on it 7 counts in this time; a
/// load may need more.
const HEADWAY_WINDOW: Duration = Duration::from_millis(150);
const HEADWAY_MIN_COUNTS: u16 = 2;
/// The boost can lift the lowest drive level this far, which is where the
/// stall check applies: a mast that still does not move ends in a stall fault.
const BOOSTED_MIN_DUTY: f32 = STALL_MIN_DUTY + 5.0;

// Following a grade that keeps changing. The mast tracks it under a controller
// that finds the drive level the load needs by itself: the level is the sum of
// what the grade's own speed takes, a part for the distance behind, and a part
// that grows while the mast stays behind. A run only drives one way; a mast
// that gets ahead slows down and waits.

/// Counts per second the mast gains for each percent of drive level, about
/// the same with and without a rider.
const FOLLOW_SPEED_PER_DUTY: f32 = 7.4;
/// The speed of the followed grade is taken over this long, seconds.
const FOLLOW_RATE_TIME_S: f32 = 0.15;
/// Up to this many counts behind, the drive level rises by lab::FOLLOW_KP per
/// count; beyond, by lab::DUTY_PER_COUNT as in a positioning move.
const FOLLOW_KNEE: f32 = 8.0;
/// The growing part grows as if the mast were at most this far behind, and
/// further away only while the mast is not advancing: there the distance
/// sets the level, and growing on the way would carry the mast past.
const FOLLOW_NEAR: f32 = 16.0;
/// A mast that is ahead gives the grown part back this many times faster.
const FOLLOW_BACK: f32 = 4.0;
/// The grown part can reach the level where the stall check applies, so a
/// mast that does not move ends in a stall fault.
const FOLLOW_GROWN_MAX: f32 = BOOSTED_MIN_DUTY;
/// What the grown part starts a run with, percent: under what moves the mast
/// with nothing on it, upwards and downwards.
const FOLLOW_START_UP: f32 = 4.0;
const FOLLOW_START_DOWN: f32 = 3.0;
/// A run ends this close to a grade that has not changed for FOLLOW_REST.
const FOLLOW_STOP_COUNTS: f32 = 2.0;
const FOLLOW_REST: Duration = Duration::from_millis(400);
/// A following run has no time limit. Instead it faults when the mast has
/// been more than FOLLOW_LOST_COUNTS behind for FOLLOW_LOST_TIME and has not
/// advanced FOLLOW_LOST_HEADWAY in that time.
const FOLLOW_LOST_COUNTS: u16 = 40;
const FOLLOW_LOST_TIME: Duration = Duration::from_secs(3);
const FOLLOW_LOST_HEADWAY: u16 = 30;
/// The driver's fault bits are read this often during a following run.
const FOLLOW_FAULT_READS: Duration = Duration::from_secs(2);
/// Limits of the creep test, whatever its parameters say. It ends before the
/// move timeout would.
#[cfg(feature = "lab")]
const CREEP_DUTY_LIMIT: f32 = 25.0;
#[cfg(feature = "lab")]
const CREEP_TICKS_MAX: u16 = 900;
#[cfg(feature = "lab")]
const CREEP_COUNTS_MAX: u16 = 500;
/// Counts per second.
#[cfg(feature = "lab")]
const CREEP_RATE_MAX: f32 = 100.0;
/// Limits of the stall window, so that no setting can switch the check off.
const STALL_WINDOW_MS: core::ops::RangeInclusive<u16> = 200..=1000;
/// A move is stopped when the mast has gone this far back from the furthest
/// point it reached in the commanded direction. The travel limits and the
/// position loop both assume the motor turns the way it is told; when it does
/// not, the loop drives harder the further the mast runs away. Coasting on
/// from an earlier move in the other direction stays under 45 counts.
const WRONG_WAY_COUNTS: u16 = 80;
const MOVE_TIMEOUT: Duration = Duration::from_secs(10);
/// The end-stop sweep drives slowly into each mechanical stop and treats the
/// stall there as the end.
const SWEEP_DUTY: f32 = 35.0;
const SWEEP_STALL_DUTY: f32 = 25.0;
const SWEEP_TIMEOUT: Duration = Duration::from_secs(25);

/// The status is logged every this many ticks.
const LOG_TICKS_MOVING: u32 = 25;
const LOG_TICKS_IDLE: u32 = 200;

#[derive(Clone, Copy, PartialEq, Eq, defmt::Format)]
pub enum Command {
    /// Go to this grade, in hundredths of a percent, and stay there.
    Grade(i16),
    /// Follow this grade, in hundredths of a percent, which keeps changing.
    Follow(i16),
    Jog(Drive),
    Stop,
    ClearFault,
    /// Find both mechanical stops; the result arrives on SWEEP_RESULT.
    Sweep,
    /// Change a DRV8308 configuration register until the next reboot.
    #[cfg(feature = "lab")]
    Configure(u8, u16),
    /// Read a DRV8308 register; the value arrives on lab::REPLY.
    #[cfg(feature = "lab")]
    ReadRegister(u8),
    /// Read a DRV8308 register many times in a row; the result arrives on
    /// lab::CAPTURE.
    #[cfg(feature = "lab")]
    Capture(u8),
    /// Follow a reference that moves at a constant rate (tenths of a count
    /// per second, negative for down) for a number of control ticks.
    #[cfg(feature = "lab")]
    Creep(i16, u16),
}

/// A running creep test: the mast follows a reference that moves away from
/// where the test started, under a PI controller that never reverses.
#[cfg(feature = "lab")]
#[derive(Clone, Copy)]
struct Creep {
    drive: Drive,
    /// Counts per second.
    rate: f32,
    ticks_left: u16,
    /// Ticks since the start, and the pot reading then.
    ticks: u16,
    from: Option<u16>,
    integral: f32,
}

#[derive(Clone, Copy, PartialEq, Eq, defmt::Format)]
enum Sweep {
    Down,
    /// Carries the pot reading at the lower stop.
    Up(u16),
}

/// Pot readings at the lower and upper stop, or None if the sweep failed.
pub static SWEEP_RESULT: Signal<CriticalSectionRawMutex, Option<(u16, u16)>> = Signal::new();

/// Each carries the pot reading at which it was raised, where there is one.
#[derive(Clone, Copy, PartialEq, Eq, defmt::Format)]
pub enum Fault {
    PotRange(u16),
    Stall(u16),
    Timeout,
    Driver(drv8308::Error),
    /// The mast moved against the commanded direction.
    WrongWay(u16),
}

#[derive(Clone, Copy, defmt::Format)]
pub struct Status {
    pub pot: u16,
    pub grade: i16,
    pub target_grade: Option<i16>,
    pub drive: Drive,
    pub duty: u8,
    pub fault: Option<Fault>,
    pub driver_faults: u16,
    pub sweeping: bool,
}

pub static COMMANDS: Channel<CriticalSectionRawMutex, Command, 4> = Channel::new();
pub static STATUS: Mutex<CriticalSectionRawMutex, Cell<Option<Status>>> = Mutex::new(Cell::new(None));

pub fn status() -> Option<Status> {
    STATUS.lock(|s| s.get())
}

fn millis(param: usize) -> Duration {
    Duration::from_millis(lab::get(param) as u64)
}

pub struct Motor<'d> {
    drv: Drv8308<'d>,
    pwm: SimplePwm<'d>,
    deadman: Deadman<'d>,
    /// The PWM compare value last set.
    compare: u16,
    adc: Saadc<'d, 1>,
    drive: Drive,
    /// The driver chip is enabled; it can be while `drive` is off.
    enabled: bool,
    braking: bool,
    stopped_at: Instant,
    enabled_at: Instant,
    clear_faults_at: Option<Instant>,
    /// Percent.
    duty: f32,
    /// Grade in hundredths of a percent, and the pot reading it corresponds to.
    target: Option<(i16, u16)>,
    /// The same for the grade being followed. While a positioning move to
    /// `target` is still under way, that move is finished first.
    follow: Option<(i16, u16)>,
    /// The followed pot reading smoothed over FOLLOW_RATE_TIME_S; its distance
    /// from the reading itself gives the grade's speed.
    follow_smoothed: f32,
    /// When the followed reading last changed, and which way.
    follow_changed: (Instant, Drive),
    /// The part of a following run's drive level that grows while the mast
    /// stays behind, percent.
    follow_grown: f32,
    /// Whether the mast advanced in the last headway window of a following
    /// run, and when that window started with which pot reading.
    follow_advancing: bool,
    follow_headway: (Instant, u16),
    /// Since when a following run has been far behind, and the pot reading then.
    follow_lost: Option<(Instant, u16)>,
    follow_faults_read: Instant,
    /// The direction of the last run.
    last_drive: Drive,
    jog: Option<Drive>,
    sweep: Option<Sweep>,
    fault: Option<Fault>,
    driver_faults: u16,
    /// End of the pause before a reversal.
    resume_at: Option<Instant>,
    move_started: Instant,
    /// When the stall window started, and the pot reading then.
    stall_ref: (Instant, u16),
    /// The furthest the mast has got in the commanded direction in this move.
    progress: u16,
    /// Drive level this move has gained for not advancing, percent.
    boost: f32,
    /// When the headway window started, and the pot reading then.
    headway_ref: (Instant, u16),
    #[cfg(feature = "lab")]
    creep: Option<Creep>,
}

impl<'d> Motor<'d> {
    pub fn new(drv: Drv8308<'d>, pwm: SimplePwm<'d>, deadman: Deadman<'d>, adc: Saadc<'d, 1>) -> Self {
        let now = Instant::now();
        Self {
            drv,
            pwm,
            deadman,
            compare: 0,
            adc,
            drive: Drive::Off,
            enabled: false,
            braking: false,
            stopped_at: now,
            enabled_at: now,
            clear_faults_at: None,
            duty: 0.0,
            target: None,
            follow: None,
            follow_smoothed: 0.0,
            follow_changed: (now, Drive::Off),
            follow_grown: 0.0,
            follow_advancing: true,
            follow_headway: (now, 0),
            follow_lost: None,
            follow_faults_read: now,
            last_drive: Drive::Off,
            jog: None,
            sweep: None,
            fault: None,
            driver_faults: 0,
            resume_at: None,
            move_started: now,
            stall_ref: (now, 0),
            progress: 0,
            boost: 0.0,
            headway_ref: (now, 0),
            #[cfg(feature = "lab")]
            creep: None,
        }
    }

    pub async fn run(&mut self) -> ! {
        self.start_up().await;
        let mut ticker = Ticker::every(TICK);
        let mut tick: u32 = 0;
        loop {
            self.take_commands().await;
            self.keep_output_alive();
            self.tend_driver().await;

            let (pot, spread) = self.read_pot().await;
            if !(POT_VALID_MIN..=POT_VALID_MAX).contains(&pot) {
                self.fault = Some(Fault::PotRange(pot));
            }
            self.check_motion(pot);
            self.control(pot).await;

            #[cfg(feature = "lab")]
            self.trace(tick, pot, spread).await;
            #[cfg(not(feature = "lab"))]
            let _ = spread;
            tick = tick.wrapping_add(1);
            self.publish(tick, pot);
            ticker.next().await;
        }
    }

    async fn start_up(&mut self) {
        self.pwm.enable();
        self.apply_compare();
        self.adc.calibrate().await;
        Timer::after(ADC_SETTLE).await;
        match self.drv.init().await {
            Ok(()) => defmt::info!("DRV8308 configured"),
            Err(e) => {
                defmt::error!("DRV8308 init failed: {}", e);
                self.fault = Some(Fault::Driver(e));
            }
        }
    }

    async fn take_commands(&mut self) {
        while let Ok(cmd) = COMMANDS.try_receive() {
            match cmd {
                Command::ClearFault => {
                    if let Some(Fault::Driver(_)) = self.fault {
                        if let Err(e) = self.drv.init().await {
                            defmt::error!("DRV8308 re-init failed: {}", e);
                            continue;
                        }
                        self.enabled = false;
                    }
                    self.handle(cmd);
                }
                #[cfg(feature = "lab")]
                Command::Configure(reg, value) => {
                    if let Err(e) = self.drv.configure(reg, value).await {
                        defmt::warn!("register write failed: {}", e);
                    }
                }
                #[cfg(feature = "lab")]
                Command::ReadRegister(reg) => {
                    lab::REPLY.signal((reg, self.drv.read(reg).await.unwrap_or(drv8308::UNANSWERED)));
                }
                #[cfg(feature = "lab")]
                Command::Capture(reg) => self.capture(reg).await,
                _ => self.handle(cmd),
            }
        }
    }

    fn handle(&mut self, cmd: Command) {
        // A followed grade arrives up to twenty times a second.
        if !matches!(cmd, Command::Follow(_)) {
            defmt::info!("motor command {}", cmd);
        }
        #[cfg(feature = "lab")]
        if !matches!(cmd, Command::ClearFault) {
            self.creep = None;
        }
        let was_following = self.following() && self.drive != Drive::Off;
        self.take(cmd);
        // A following run has no time limit, so whatever takes over a motor
        // that is still running starts its own: the move timeout counts from
        // here, and so do the stall and headway windows and the boost.
        if was_following && !self.following() {
            let now = Instant::now();
            self.move_started = now;
            self.stall_ref.0 = now;
            self.headway_ref.0 = now;
            self.boost = 0.0;
        }
    }

    fn take(&mut self, cmd: Command) {
        match cmd {
            #[cfg(feature = "lab")]
            Command::Configure(..) | Command::ReadRegister(_) | Command::Capture(_) => {}
            #[cfg(feature = "lab")]
            Command::Creep(rate, ticks) => {
                self.target = None;
                self.jog = None;
                self.end_sweep(None);
                self.follow = None;
                self.creep = (rate != 0).then(|| Creep {
                    drive: if rate > 0 { Drive::Up } else { Drive::Down },
                    rate: (rate.unsigned_abs() as f32 / 10.0).min(CREEP_RATE_MAX),
                    ticks_left: ticks.min(CREEP_TICKS_MAX),
                    ticks: 0,
                    from: None,
                    integral: lab::getf(lab::CREEP_START_DUTY) / 10.0,
                });
            }
            Command::Grade(g) => {
                self.target = Some((g, calibration::grade_to_pot(&settings::get().cal, g)));
                self.follow = None;
                self.jog = None;
            }
            Command::Follow(g) => {
                let reading = calibration::grade_to_pot(&settings::get().cal, g);
                let now = Instant::now();
                match self.follow {
                    Some((_, before)) if before != reading => {
                        let way = if reading > before { Drive::Up } else { Drive::Down };
                        self.follow_changed = (now, way);
                    }
                    Some(_) => {}
                    None => {
                        self.follow_smoothed = reading as f32;
                        self.follow_changed = (now, Drive::Off);
                        self.follow_grown = 0.0;
                        self.follow_lost = None;
                    }
                }
                self.follow = Some((g, reading));
                self.jog = None;
            }
            Command::Jog(Drive::Off) | Command::Stop => {
                self.target = None;
                self.follow = None;
                self.jog = None;
                self.end_sweep(None);
            }
            Command::Jog(d) => {
                self.target = None;
                self.follow = None;
                self.jog = Some(d);
            }
            Command::ClearFault => self.fault = None,
            // With a fault latched the sweep would only start when the fault
            // is cleared, which is when someone may be at the mast.
            Command::Sweep if self.fault.is_some() => SWEEP_RESULT.signal(None),
            Command::Sweep => {
                self.target = None;
                self.follow = None;
                self.jog = None;
                self.sweep = Some(Sweep::Down);
            }
        }
    }

    /// Ends a sweep, if one is running, with its result.
    fn end_sweep(&mut self, result: Option<(u16, u16)>) {
        if self.sweep.take().is_some() {
            SWEEP_RESULT.signal(result);
        }
    }

    /// Restarts the cut-off timer, and the PWM if the timer stopped it because
    /// a tick came late.
    fn keep_output_alive(&mut self) {
        self.deadman.feed();
        if self.deadman.tripped() {
            self.apply_compare();
        }
    }

    /// Housekeeping for the driver chip that does not depend on the move.
    async fn tend_driver(&mut self) {
        let now = Instant::now();
        if self.clear_faults_at.is_some_and(|t| now >= t) {
            self.clear_faults_at = None;
            let _ = self.drv.clear_faults().await;
        }
        if self.enabled && self.drive == Drive::Off && now - self.stopped_at >= millis(lab::IDLE_OFF_MS) {
            self.disable().await;
        }
        // Other moves read the fault bits when they stop; a following run can
        // last for minutes.
        if self.following() && self.drive != Drive::Off && now - self.follow_faults_read >= FOLLOW_FAULT_READS {
            self.follow_faults_read = now;
            match self.drv.faults().await {
                Ok(f) => self.driver_faults = f.0,
                Err(e) => self.fault = Some(Fault::Driver(e)),
            }
        }
    }

    /// Whether what the mast does now is following a grade.
    fn following(&self) -> bool {
        self.follow.is_some() && self.target.is_none() && self.jog.is_none() && self.sweep.is_none()
    }

    /// Whether a following run has been far behind its grade for
    /// FOLLOW_LOST_TIME without closing in.
    fn lost(&mut self, pot: u16, now: Instant) -> bool {
        let Some((_, reading)) = self.follow else { return false };
        let up = self.drive == Drive::Up;
        let behind = if up {
            reading.saturating_sub(pot)
        } else {
            pot.saturating_sub(reading)
        };
        if behind <= FOLLOW_LOST_COUNTS {
            self.follow_lost = None;
            return false;
        }
        let (since, from) = *self.follow_lost.get_or_insert((now, pot));
        if now - since < FOLLOW_LOST_TIME {
            return false;
        }
        self.follow_lost = Some((now, pot));
        let headway = if up {
            pot.saturating_sub(from)
        } else {
            from.saturating_sub(pot)
        };
        headway < FOLLOW_LOST_HEADWAY
    }

    /// The mean of the tick's readings and the difference between the largest
    /// and the smallest of them.
    async fn read_pot(&mut self) -> (u16, u16) {
        let oversample = lab::get(lab::ADC_OVERSAMPLE).min(ADC_OVERSAMPLE_MAX) as u8;
        embassy_nrf::pac::SAADC
            .oversample()
            .write(|w| w.set_oversample(oversample.into()));
        let (mut sum, mut low, mut high) = (0i32, i16::MAX, 0i16);
        for _ in 0..POT_READINGS {
            let mut buf = [0i16; 1];
            self.adc.sample(&mut buf).await;
            let v = buf[0].max(0);
            sum += v as i32;
            low = low.min(v);
            high = high.max(v);
        }
        ((sum / POT_READINGS as i32) as u16, (high - low) as u16)
    }

    fn check_motion(&mut self, pot: u16) {
        if self.drive == Drive::Off {
            return;
        }
        let retreat = if self.drive == Drive::Up {
            self.progress = self.progress.max(pot);
            self.progress - pot
        } else {
            self.progress = self.progress.min(pot);
            pot - self.progress
        };
        if retreat > WRONG_WAY_COUNTS {
            self.fault = Some(Fault::WrongWay(pot));
            self.end_sweep(None);
            return;
        }
        let now = Instant::now();
        let timeout = if self.sweep.is_some() {
            SWEEP_TIMEOUT
        } else {
            MOVE_TIMEOUT
        };
        let too_long = if self.following() {
            self.lost(pot, now)
        } else {
            now - self.move_started > timeout
        };
        if too_long {
            self.fault = Some(Fault::Timeout);
            self.end_sweep(None);
            return;
        }
        let window = lab::get(lab::STALL_WINDOW_MS).clamp(*STALL_WINDOW_MS.start(), *STALL_WINDOW_MS.end());
        if now - self.stall_ref.0 < Duration::from_millis(window as u64) {
            return;
        }
        let min_duty = if self.sweep.is_some() {
            SWEEP_STALL_DUTY
        } else {
            STALL_MIN_DUTY
        };
        if self.duty >= min_duty && pot.abs_diff(self.stall_ref.1) < STALL_MIN_COUNTS {
            match self.sweep {
                Some(Sweep::Down) => {
                    defmt::info!("sweep: lower stop at {}", pot);
                    self.sweep = Some(Sweep::Up(pot));
                }
                Some(Sweep::Up(low)) => {
                    defmt::info!("sweep: upper stop at {}", pot);
                    self.end_sweep(Some((low, pot)));
                }
                None => self.fault = Some(Fault::Stall(pot)),
            }
        }
        self.stall_ref = (now, pot);
    }

    /// Starts, stops, reverses or ramps the motor towards what is wanted.
    async fn control(&mut self, pot: u16) {
        let (want, duty) = self.wanted(pot);
        let paused = self.resume_at.is_some_and(|t| Instant::now() < t);
        if want == Drive::Off || paused {
            self.stop().await;
            let gave_up = matches!(self.fault, Some(Fault::Stall(_) | Fault::Timeout | Fault::WrongWay(_)));
            if want == Drive::Off && gave_up {
                self.target = None;
                self.follow = None;
                self.jog = None;
            }
        } else if self.drive != want {
            if self.drive != Drive::Off {
                self.stop().await;
                self.resume_at = Some(Instant::now() + millis(lab::REVERSE_PAUSE_MS));
            } else if self.start(want, pot).await {
                self.resume_at = None;
            }
        } else if Instant::now() - self.enabled_at >= millis(lab::START_DELAY_MS) {
            self.watch_headway(pot, duty);
            let next = if duty > self.duty {
                (self.duty + lab::getf(lab::RAMP_UP) / 10.0).min(duty)
            } else {
                (self.duty - lab::getf(lab::RAMP_DOWN) / 10.0).max(duty)
            };
            self.set_duty(next);
        }
    }

    /// Raises the boost of a positioning move that has the drive level it
    /// asked for and does not advance.
    fn watch_headway(&mut self, pot: u16, asked: f32) {
        let now = Instant::now();
        let positioning = self.target.is_some() && self.jog.is_none() && self.sweep.is_none();
        // Within one step of the ramp counts as having the level, so that a
        // target that keeps moving does not restart the window on every tick.
        if !positioning || self.duty + lab::getf(lab::RAMP_UP) / 10.0 < asked {
            self.headway_ref = (now, pot);
            return;
        }
        if now - self.headway_ref.0 < HEADWAY_WINDOW {
            return;
        }
        let advance = if self.drive == Drive::Up {
            pot.saturating_sub(self.headway_ref.1)
        } else {
            self.headway_ref.1.saturating_sub(pot)
        };
        if advance < HEADWAY_MIN_COUNTS {
            let most = (BOOSTED_MIN_DUTY - lab::getf(lab::DUTY_MIN)).max(0.0);
            self.boost = (self.boost + lab::getf(lab::BOOST_STEP) / 10.0).min(most);
        }
        self.headway_ref = (now, pot);
    }

    /// What the mast should do now, and at what duty.
    fn wanted(&mut self, pot: u16) -> (Drive, f32) {
        const STAY: (Drive, f32) = (Drive::Off, 0.0);
        if let Some((_, reading)) = self.follow {
            let tick_s = TICK.as_millis() as f32 / 1000.0;
            self.follow_smoothed += (reading as f32 - self.follow_smoothed) * tick_s / FOLLOW_RATE_TIME_S;
        }
        if self.fault.is_some() {
            #[cfg(feature = "lab")]
            {
                self.creep = None;
            }
            return STAY;
        }
        #[cfg(feature = "lab")]
        if self.sweep.is_none()
            && let Some(creep) = self.creep
        {
            return self.creep_wanted(creep, pot);
        }
        match self.sweep {
            Some(Sweep::Down) => return (Drive::Down, SWEEP_DUTY),
            Some(Sweep::Up(_)) => return (Drive::Up, SWEEP_DUTY),
            None => {}
        }
        let top = settings::get().speed as f32;
        let cal = settings::get().cal;
        let (drive, duty) = if let Some(d) = self.jog {
            (
                d,
                (lab::getf(lab::JOG_DUTY) + lab::getf(lab::JOG_DUTY_FINE) / 100.0).min(top),
            )
        } else if let Some((_, target)) = self.target {
            let error = target.abs_diff(pot);
            let threshold = lab::get(if self.drive == Drive::Off {
                lab::RESTART
            } else {
                lab::DEADBAND
            });
            if error <= threshold {
                // The positioning move is there; a grade to follow takes over.
                if self.follow.is_some() {
                    self.target = None;
                }
                return STAY;
            }
            let drive = if target > pot { Drive::Up } else { Drive::Down };
            let duty = lab::getf(lab::DUTY_MIN) + error as f32 * lab::getf(lab::DUTY_PER_COUNT) / 100.0;
            (drive, duty.min(top) + self.boost)
        } else if let Some((_, reading)) = self.follow {
            match self.follow_wanted(reading, pot, top) {
                Some(wanted) => wanted,
                None => return STAY,
            }
        } else {
            return STAY;
        };
        match drive {
            Drive::Up if pot >= cal.pot_max => STAY,
            Drive::Down if pot <= cal.pot_min => STAY,
            _ => (drive, duty),
        }
    }

    /// One tick of following the grade at pot reading `reading`: the
    /// direction and drive level, or None to stay or stop.
    fn follow_wanted(&mut self, reading: u16, pot: u16, top: f32) -> Option<(Drive, f32)> {
        let tick_s = TICK.as_millis() as f32 / 1000.0;
        let now = Instant::now();
        let speed = (reading as f32 - self.follow_smoothed) / FOLLOW_RATE_TIME_S;
        let error = reading as f32 - pot as f32;
        if self.drive == Drive::Off {
            if error.abs() <= lab::getf(lab::RESTART) {
                return None;
            }
            let drive = if error > 0.0 { Drive::Up } else { Drive::Down };
            let reversing = self.last_drive != Drive::Off && drive != self.last_drive;
            if reversing && now - self.stopped_at < millis(lab::REVERSE_PAUSE_MS) {
                return None;
            }
            return Some((drive, 0.0));
        }
        let sign = if self.drive == Drive::Up { 1.0 } else { -1.0 };
        let (behind, speed) = (error * sign, speed * sign);
        let resting = now - self.follow_changed.0 > FOLLOW_REST;
        let turned = self.follow_changed.1 != Drive::Off && self.follow_changed.1 != self.drive;
        // The run ends when the grade rests and the mast is there, or when
        // the grade has turned round and the mast has caught up with it.
        if (resting && behind <= FOLLOW_STOP_COUNTS) || (!resting && turned && behind <= 0.0) {
            return None;
        }
        let for_speed = speed.max(0.0) / FOLLOW_SPEED_PER_DUTY;
        let near = lab::getf(lab::FOLLOW_KP) / 100.0;
        let for_distance = if behind <= FOLLOW_KNEE {
            near * behind
        } else {
            near * FOLLOW_KNEE + lab::getf(lab::DUTY_PER_COUNT) / 100.0 * (behind - FOLLOW_KNEE)
        };
        if now - self.follow_headway.0 >= HEADWAY_WINDOW {
            let advance = (pot as f32 - self.follow_headway.1 as f32) * sign;
            self.follow_advancing = advance >= HEADWAY_MIN_COUNTS as f32;
            self.follow_headway = (now, pot);
        }
        let growth = lab::getf(lab::FOLLOW_KI) / 100.0 * tick_s * behind.min(FOLLOW_NEAR);
        if behind < 0.0 {
            self.follow_grown = (self.follow_grown + FOLLOW_BACK * growth).max(0.0);
        } else if (behind <= FOLLOW_NEAR || !self.follow_advancing) && for_speed + for_distance < top {
            self.follow_grown = (self.follow_grown + growth).min(FOLLOW_GROWN_MAX);
        }
        Some((
            self.drive,
            ((for_speed + for_distance).min(top) + self.follow_grown).max(0.0),
        ))
    }

    async fn start(&mut self, drive: Drive, pot: u16) -> bool {
        self.set_duty(0.0);
        let now = Instant::now();
        if !self.enabled {
            let _ = self.drv.clear_faults().await;
            self.enabled_at = now;
            let delay = lab::get(lab::FAULT_CLEAR_MS);
            self.clear_faults_at = (delay > 0).then(|| now + Duration::from_millis(delay as u64));
        }
        if !self.switch(true, drive == Drive::Down, false).await {
            return false;
        }
        self.drive = drive;
        self.move_started = now;
        self.stall_ref = (now, pot);
        self.progress = pot;
        self.boost = 0.0;
        self.headway_ref = (now, pot);
        self.follow_grown = if drive == Drive::Up {
            FOLLOW_START_UP
        } else {
            FOLLOW_START_DOWN
        };
        self.follow_advancing = true;
        self.follow_headway = (now, pot);
        self.follow_lost = None;
        self.follow_faults_read = now;
        true
    }

    async fn stop(&mut self) {
        self.set_duty(0.0);
        if self.drive == Drive::Off {
            return;
        }
        let down = self.drive == Drive::Down;
        // Faults are read while the driver is still enabled, because disabling
        // it sets CPFAIL.
        match self.drv.faults().await {
            Ok(f) => {
                self.driver_faults = f.0;
                if f.any() {
                    defmt::warn!("DRV8308 faults {=u16:#x}", f.0);
                    let _ = self.drv.clear_faults().await;
                }
            }
            Err(e) => self.fault = Some(Fault::Driver(e)),
        }
        self.last_drive = self.drive;
        self.drive = Drive::Off;
        self.stopped_at = Instant::now();
        match lab::get(lab::STOP_MODE) {
            lab::stop_mode::STAY_ENABLED => {}
            lab::stop_mode::BRAKE => {
                self.switch(true, down, true).await;
            }
            _ => self.disable().await,
        }
    }

    async fn disable(&mut self) {
        self.switch(false, false, false).await;
        // Disabling stops the charge pump, which sets CPFAIL.
        let _ = self.drv.clear_faults().await;
    }

    /// Sets the driver's enable, direction and brake. On failure it latches a
    /// fault and returns false.
    async fn switch(&mut self, enable: bool, down: bool, brake: bool) -> bool {
        let down = down != (lab::get(lab::INVERT_DIRECTION) != 0);
        match self.drv.switch(enable, down, brake).await {
            Ok(()) => {
                self.enabled = enable;
                self.braking = brake;
                true
            }
            Err(e) => {
                self.fault = Some(Fault::Driver(e));
                false
            }
        }
    }

    fn set_duty(&mut self, duty: f32) {
        self.duty = duty.clamp(0.0, FULL_DUTY);
        let scaled = self.duty * lab::getf(lab::DUTY_SCALE) / 100.0;
        let compare = ((scaled * PWM_TOP as f32 / FULL_DUTY + 0.5) as u16).min(PWM_TOP);
        if compare != self.compare {
            self.compare = compare;
            self.apply_compare();
        }
    }

    /// Hands the compare value to the PWM, which also restarts it if stopped.
    fn apply_compare(&mut self) {
        self.pwm.set_duty(PWM_CHANNEL, DutyCycle::inverted(self.compare));
    }

    fn publish(&mut self, tick: u32, pot: u16) {
        let st = Status {
            pot,
            grade: calibration::pot_to_grade(&settings::get().cal, pot),
            target_grade: self.target.or(self.follow).map(|(g, _)| g),
            drive: self.drive,
            duty: self.duty as u8,
            fault: self.fault,
            driver_faults: self.driver_faults,
            sweeping: self.sweep.is_some(),
        };
        STATUS.lock(|s| s.set(Some(st)));
        let every = if self.drive == Drive::Off {
            LOG_TICKS_IDLE
        } else {
            LOG_TICKS_MOVING
        };
        if tick.is_multiple_of(every) {
            defmt::info!("{}", st);
        }
    }
}

/// The tuning aids of [`lab`].
#[cfg(feature = "lab")]
impl Motor<'_> {
    /// One tick of the creep test: where its reference is now, and the drive
    /// level that takes the mast there.
    fn creep_wanted(&mut self, mut creep: Creep, pot: u16) -> (Drive, f32) {
        let cal = settings::get().cal;
        let from = *creep.from.get_or_insert(pot);
        let beyond = match creep.drive {
            Drive::Up => pot >= cal.pot_max,
            _ => pot <= cal.pot_min,
        };
        if creep.ticks_left == 0 || beyond || pot.abs_diff(from) > CREEP_COUNTS_MAX {
            self.creep = None;
            return (Drive::Off, 0.0);
        }
        let travelled = if creep.drive == Drive::Up {
            pot as f32 - from as f32
        } else {
            from as f32 - pot as f32
        };
        let tick_s = TICK.as_millis() as f32 / 1000.0;
        let behind = creep.rate * creep.ticks as f32 * tick_s - travelled;
        let top = lab::getf(lab::CREEP_MAX_DUTY).min(CREEP_DUTY_LIMIT);
        creep.integral = (creep.integral + lab::getf(lab::CREEP_KI) / 100.0 * tick_s * behind).clamp(0.0, top);
        let duty = (lab::getf(lab::CREEP_KP) / 100.0 * behind + creep.integral).clamp(0.0, top);
        creep.ticks += 1;
        creep.ticks_left -= 1;
        self.creep = Some(creep);
        (creep.drive, duty)
    }

    async fn trace(&mut self, tick: u32, pot: u16, spread: u16) {
        let trace = lab::get(lab::TRACE);
        if trace & lab::trace::RECORD == 0 {
            return;
        }
        let poll = if trace & lab::trace::POLL_REGISTER != 0 {
            if self.drive != Drive::Off {
                self.poll_register().await
            } else {
                lab::Poll::default()
            }
        } else {
            // With no register to report, the field carries the PWM compare value.
            lab::Poll {
                last: self.compare,
                ..Default::default()
            }
        };
        lab::record(&lab::Tick {
            number: tick as u16,
            pot,
            duty: self.duty,
            drive: self.drive,
            enabled: self.enabled,
            braking: self.braking,
            fault: self.fault.is_some(),
            poll,
            spread,
        });
    }

    async fn read_for_lab(&mut self, reg: u8) -> u16 {
        self.drv.read(reg).await.unwrap_or(lab::READ_FAILED)
    }

    async fn poll_register(&mut self) -> lab::Poll {
        let reg = lab::get(lab::POLL_REG) as u8;
        let count = (lab::get(lab::POLL_COUNT) as usize).clamp(1, lab::POLL_COUNT_MAX);
        let mut reads = [0u16; lab::POLL_COUNT_MAX];
        self.drv.set_spi_speed(lab::get(lab::SPI_SPEED));
        for v in &mut reads[..count] {
            *v = self.read_for_lab(reg).await;
        }
        self.drv.set_spi_speed(0);
        lab::Poll::of(&reads[..count])
    }

    /// Reads a driver register back to back and reports which reads went
    /// unanswered. The control loop does not run meanwhile (about 0.3 s), so
    /// the speed output is kept alive from here and the motor carries on at
    /// its last duty.
    async fn capture(&mut self, reg: u8) {
        let mut capture = lab::Capture::new();
        self.drv.set_spi_speed(lab::get(lab::SPI_SPEED));
        let start = Instant::now();
        for i in 0..lab::CAPTURE_READS {
            self.deadman.feed();
            let value = self.read_for_lab(reg).await;
            capture.add(i, value);
        }
        let micros = (Instant::now() - start).as_micros() as u32;
        self.drv.set_spi_speed(0);
        capture.send(reg, micros);
    }
}
