//! The motor's parameters, and with the `lab` feature the tuning aids: the
//! parameters can be changed over Bluetooth while the firmware runs, every
//! control tick can be traced, and driver register reads can be captured.
//! Nothing here is stored; a reboot brings the defaults back. Without the
//! feature the parameters are constants. Wire format: docs/ble-control.md.

use crate::drv8308;

// The parameters, by their index on the wire.

/// What a stop does to the driver, one of [`stop_mode`].
pub const STOP_MODE: usize = 0;
/// With the driver left enabled by a stop, how long it stays so, ms.
pub const IDLE_OFF_MS: usize = 1;
pub const REVERSE_PAUSE_MS: usize = 2;
/// Clear the driver's fault bits this long after enabling it, ms; 0 = never.
pub const FAULT_CLEAR_MS: usize = 3;
/// Drive level of a jog, percent.
pub const JOG_DUTY: usize = 4;
/// Bits of [`trace`].
pub const TRACE: usize = 5;
/// Lowest drive level of a positioning move, percent, before any boost.
pub const DUTY_MIN: usize = 6;
/// Extra duty per pot count of remaining error, in hundredths of a percent.
pub const DUTY_PER_COUNT: usize = 7;
/// Stop when this close to the target, pot counts.
pub const DEADBAND: usize = 8;
/// Once stopped, move again only beyond this distance, pot counts.
pub const RESTART: usize = 9;
/// Duty change per control tick, in tenths of a percent.
pub const RAMP_UP: usize = 10;
pub const RAMP_DOWN: usize = 11;
/// CLKIN duty as a percentage of the commanded duty.
pub const DUTY_SCALE: usize = 12;
pub const STALL_WINDOW_MS: usize = 13;
/// Keep the duty at zero this long after enabling the driver, ms.
pub const START_DELAY_MS: usize = 14;
/// Each pot reading in a tick is the mean of 2^n conversions.
pub const ADC_OVERSAMPLE: usize = 15;
/// The driver register the trace reads.
pub const POLL_REG: usize = 16;
/// How many times per tick the trace reads it, 1 to [`POLL_COUNT_MAX`].
pub const POLL_COUNT: usize = 17;
/// SPI clock while tracing and capturing: 125 kHz doubled this many times.
pub const SPI_SPEED: usize = 18;
/// Non-zero makes the driver turn the motor against the commanded direction,
/// to test that the firmware notices.
pub const INVERT_DIRECTION: usize = 19;
/// Drive level added to a positioning move each time the mast is found not to
/// advance, in tenths of a percent; 0 = never.
pub const BOOST_STEP: usize = 20;
/// Added to the drive level of a jog, in hundredths of a percent.
pub const JOG_DUTY_FINE: usize = 21;
/// The creep test's controller: drive level per count the mast is behind its
/// reference, in hundredths of a percent.
pub const CREEP_KP: usize = 22;
/// Drive level gained per second for each count behind, in hundredths of a
/// percent.
pub const CREEP_KI: usize = 23;
/// Highest drive level of a creep, percent; the firmware allows 25 at most.
pub const CREEP_MAX_DUTY: usize = 24;
/// Drive level a creep starts from, in tenths of a percent.
pub const CREEP_START_DUTY: usize = 25;
/// Following: drive level per count the mast is behind the grade it follows,
/// in hundredths of a percent, up to [`crate::motor`]'s knee.
pub const FOLLOW_KP: usize = 26;
/// Following: drive level gained per second for each count behind, in
/// hundredths of a percent.
pub const FOLLOW_KI: usize = 27;
const COUNT: usize = 28;

pub mod stop_mode {
    pub const DISABLE: u16 = 0;
    /// Stay enabled at zero duty.
    pub const STAY_ENABLED: u16 = 1;
    /// Stay enabled and brake.
    pub const BRAKE: u16 = 2;
}

/// Measured on the development unit (docs/climb/motor.md): 16-fold
/// oversampling brings the pot noise down to 0.6 counts, which is what lets
/// the mast stop within 3 counts of the target without hunting; the fault bits
/// the charge pump sets while the driver wakes are cleared 20 ms after
/// enabling it. At the lowest drive level of a positioning move the mast
/// moves at about 70 counts per second with nothing on it and not at all
/// upwards under a rider, which is what the boost and the following
/// controller's own level are for.
const DEFAULTS: [(usize, u16); COUNT] = [
    (STOP_MODE, stop_mode::DISABLE),
    (IDLE_OFF_MS, 3000),
    (REVERSE_PAUSE_MS, 200),
    (FAULT_CLEAR_MS, 20),
    (JOG_DUTY, 60),
    (TRACE, 0),
    (DUTY_MIN, 12),
    (DUTY_PER_COUNT, 25),
    (DEADBAND, 3),
    (RESTART, 8),
    (RAMP_UP, 20),
    (RAMP_DOWN, 50),
    (DUTY_SCALE, 100),
    (STALL_WINDOW_MS, 500),
    (START_DELAY_MS, 0),
    (ADC_OVERSAMPLE, 4),
    (POLL_REG, drv8308::FAULT_REGISTER as u16),
    (POLL_COUNT, 1),
    (SPI_SPEED, 0),
    (INVERT_DIRECTION, 0),
    (BOOST_STEP, 30),
    (JOG_DUTY_FINE, 0),
    (CREEP_KP, 50),
    (CREEP_KI, 200),
    (CREEP_MAX_DUTY, 20),
    (CREEP_START_DUTY, 60),
    (FOLLOW_KP, 100),
    (FOLLOW_KI, 200),
];

const _: () = {
    let mut i = 0;
    while i < COUNT {
        assert!(DEFAULTS[i].0 == i, "DEFAULTS is not in index order");
        i += 1;
    }
};

#[cfg(not(feature = "lab"))]
pub fn get(i: usize) -> u16 {
    DEFAULTS[i].1
}

pub fn getf(i: usize) -> f32 {
    get(i) as f32
}

#[cfg(feature = "lab")]
pub use aids::*;

#[cfg(feature = "lab")]
mod aids {
    use core::sync::atomic::{AtomicU16, Ordering};

    use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
    use embassy_sync::channel::Channel;
    use embassy_sync::signal::Signal;

    use super::{COUNT, DEFAULTS};
    use crate::drv8308::{self, Drive};
    use crate::wire::Writer;

    static PARAMS: [AtomicU16; COUNT] = {
        let mut params = [const { AtomicU16::new(0) }; COUNT];
        let mut i = 0;
        while i < COUNT {
            params[i] = AtomicU16::new(DEFAULTS[i].1);
            i += 1;
        }
        params
    };

    pub fn get(i: usize) -> u16 {
        PARAMS[i].load(Ordering::Relaxed)
    }

    pub fn set(i: u8, value: u16) {
        if let Some(p) = PARAMS.get(i as usize) {
            p.store(value, Ordering::Relaxed);
        }
    }

    pub mod trace {
        pub const RECORD: u16 = 1 << 0;
        /// Also read a driver register on every tick where the motor is driven.
        /// (Reading the fault register every 10 ms while the driver is disabled
        /// made every second start fail on the development unit.)
        pub const POLL_REGISTER: u16 = 1 << 1;
    }

    pub const POLL_COUNT_MAX: usize = 15;

    /// First byte of the notifications the tuning aids send on the status
    /// characteristic.
    pub mod notification {
        pub const TRACE: u8 = 0xA0;
        pub const REGISTER: u8 = 0xA1;
        pub const CAPTURE: u8 = 0xA2;
    }

    /// What a traced register read reports when the SPI transfer itself failed.
    pub const READ_FAILED: u16 = 0xFFFE;

    /// The register reads of one tick.
    #[derive(Clone, Copy, Default)]
    pub struct Poll {
        /// The value of the last read.
        pub last: u16,
        /// Reads the driver did not answer.
        pub unanswered: u8,
        /// Reads that returned something else than the last value.
        pub other: u8,
    }

    impl Poll {
        pub fn of(reads: &[u16]) -> Self {
            let last = reads.last().copied().unwrap_or_default();
            let count = |f: fn(u16, u16) -> bool| reads.iter().filter(|&&v| f(v, last)).count() as u8;
            Self {
                last,
                unanswered: count(|v, _| v == drv8308::UNANSWERED),
                other: count(|v, last| v != drv8308::UNANSWERED && v != last),
            }
        }
    }

    /// One control tick as recorded in the trace.
    pub struct Tick {
        pub number: u16,
        pub pot: u16,
        /// Percent.
        pub duty: f32,
        pub drive: Drive,
        pub enabled: bool,
        pub braking: bool,
        pub fault: bool,
        pub poll: Poll,
        /// Largest minus smallest pot reading within the tick.
        pub spread: u16,
    }

    pub const SAMPLE_LEN: usize = 10;
    pub type Sample = [u8; SAMPLE_LEN];
    pub static SAMPLES: Channel<CriticalSectionRawMutex, Sample, 96> = Channel::new();

    mod sample_flag {
        pub const ENABLED: u8 = 1 << 2;
        pub const BRAKING: u8 = 1 << 3;
        pub const FAULT: u8 = 1 << 4;
    }

    /// The trace carries the duty in half percent.
    const DUTY_UNITS_PER_PERCENT: f32 = 2.0;
    /// Each of the two read counts of a tick has four bits.
    const POLL_COUNT_BITS: u32 = 4;

    /// Queues a tick for the trace; it is dropped if the queue is full.
    pub fn record(t: &Tick) {
        let flag = |on: bool, bit: u8| if on { bit } else { 0 };
        let flags = t.drive.code()
            | flag(t.enabled, sample_flag::ENABLED)
            | flag(t.braking, sample_flag::BRAKING)
            | flag(t.fault, sample_flag::FAULT);
        let mut sample = [0; SAMPLE_LEN];
        Writer::new(&mut sample)
            .u16(t.number)
            .u16(t.pot)
            .u8((t.duty * DUTY_UNITS_PER_PERCENT) as u8)
            .u8(flags)
            .u16(t.poll.last)
            .u8(t.spread.min(u8::MAX as u16) as u8)
            .u8(t.poll.unanswered | t.poll.other << POLL_COUNT_BITS);
        let _ = SAMPLES.try_send(sample);
    }

    /// Answer to a register read: register, value.
    pub static REPLY: Signal<CriticalSectionRawMutex, (u8, u16)> = Signal::new();

    pub const CAPTURE_READS: usize = 1280;
    /// Notification tag, register, duration (u32), count and last value (u16) of
    /// the reads that returned neither [`drv8308::UNANSWERED`] nor the usual value.
    const CAPTURE_HEADER: usize = 1 + 1 + 4 + 1 + 2;
    pub type CaptureBytes = heapless::Vec<u8, { CAPTURE_HEADER + CAPTURE_READS / 8 }>;
    pub static CAPTURE: Signal<CriticalSectionRawMutex, CaptureBytes> = Signal::new();

    /// Collects the reads of a capture: one bit per read, set where the driver
    /// did not answer.
    pub struct Capture {
        unanswered: [u8; CAPTURE_READS / 8],
        usual: Option<u16>,
        others: u8,
        last_other: u16,
    }

    impl Capture {
        pub fn new() -> Self {
            Self {
                unanswered: [0; CAPTURE_READS / 8],
                usual: None,
                others: 0,
                last_other: 0,
            }
        }

        pub fn add(&mut self, index: usize, value: u16) {
            if value == drv8308::UNANSWERED {
                self.unanswered[index / 8] |= 1 << (index % 8);
            } else if self.usual.is_none() {
                self.usual = Some(value);
            } else if self.usual != Some(value) {
                self.others = self.others.saturating_add(1);
                self.last_other = value;
            }
        }

        /// Hands the result to the Bluetooth task.
        pub fn send(self, reg: u8, micros: u32) {
            let mut out = CaptureBytes::new();
            let _ = out.resize(out.capacity(), 0);
            Writer::new(&mut out)
                .u8(notification::CAPTURE)
                .u8(reg)
                .u32(micros)
                .u8(self.others)
                .u16(self.last_other)
                .bytes(&self.unanswered);
            CAPTURE.signal(out);
        }
    }
}
