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
/// firmware does. The DRV8308 accepts 16 to 50 kHz.
pub const PWM_TOP: u16 = 164;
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
    /// Target grade in hundredths of a percent.
    Grade(i16),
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
            jog: None,
            sweep: None,
            fault: None,
            driver_faults: 0,
            resume_at: None,
            move_started: now,
            stall_ref: (now, 0),
            progress: 0,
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
        defmt::info!("motor command {}", cmd);
        match cmd {
            #[cfg(feature = "lab")]
            Command::Configure(..) | Command::ReadRegister(_) | Command::Capture(_) => {}
            Command::Grade(g) => {
                self.target = Some((g, calibration::grade_to_pot(&settings::get().cal, g)));
                self.jog = None;
            }
            Command::Jog(Drive::Off) | Command::Stop => {
                self.target = None;
                self.jog = None;
                self.end_sweep(None);
            }
            Command::Jog(d) => {
                self.target = None;
                self.jog = Some(d);
            }
            Command::ClearFault => self.fault = None,
            Command::Sweep => {
                self.target = None;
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
        if now - self.move_started > timeout {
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
            let next = if duty > self.duty {
                (self.duty + lab::getf(lab::RAMP_UP) / 10.0).min(duty)
            } else {
                (self.duty - lab::getf(lab::RAMP_DOWN) / 10.0).max(duty)
            };
            self.set_duty(next);
        }
    }

    /// What the mast should do now, and at what duty.
    fn wanted(&mut self, pot: u16) -> (Drive, f32) {
        const STAY: (Drive, f32) = (Drive::Off, 0.0);
        if self.fault.is_some() {
            return STAY;
        }
        match self.sweep {
            Some(Sweep::Down) => return (Drive::Down, SWEEP_DUTY),
            Some(Sweep::Up(_)) => return (Drive::Up, SWEEP_DUTY),
            None => {}
        }
        let top = settings::get().speed as f32;
        let cal = settings::get().cal;
        let (drive, duty) = if let Some(d) = self.jog {
            (d, lab::getf(lab::JOG_DUTY).min(top))
        } else if let Some((_, target)) = self.target {
            let error = target.abs_diff(pot);
            let threshold = lab::get(if self.drive == Drive::Off {
                lab::RESTART
            } else {
                lab::DEADBAND
            });
            if error <= threshold {
                return STAY;
            }
            let drive = if target > pot { Drive::Up } else { Drive::Down };
            let duty = lab::getf(lab::DUTY_MIN) + error as f32 * lab::getf(lab::DUTY_PER_COUNT) / 100.0;
            (drive, duty.min(top))
        } else {
            return STAY;
        };
        match drive {
            Drive::Up if pot >= cal.pot_max => STAY,
            Drive::Down if pot <= cal.pot_min => STAY,
            _ => (drive, duty),
        }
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
            target_grade: self.target.map(|(g, _)| g),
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
    async fn trace(&mut self, tick: u32, pot: u16, spread: u16) {
        let trace = lab::get(lab::TRACE);
        if trace & lab::trace::RECORD == 0 {
            return;
        }
        let poll = if trace & lab::trace::POLL_REGISTER != 0 && self.drive != Drive::Off {
            self.poll_register().await
        } else {
            lab::Poll::default()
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
