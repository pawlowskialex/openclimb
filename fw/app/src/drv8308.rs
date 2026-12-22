//! TI DRV8308 brushless motor controller on SPIM0 (datasheet SLVSCF7B).
//!
//! A frame is 24 bits: a read flag, a 7-bit register address and 16 data bits,
//! most significant first, with chip select active high. Field names are the
//! datasheet's. docs/climb/motor.md has the measurements behind the values
//! that differ from the ones Wahoo's firmware 1.0.4 writes.

use embassy_nrf::gpio::Output;
use embassy_nrf::spim::Spim;
use embassy_time::{Duration, Timer};

/// A value placed in a register field whose lowest bit is `lsb`.
const fn field(value: u16, lsb: u32) -> u16 {
    value << lsb
}

/// Register 0x00.
mod control {
    use super::field;

    pub const ADDRESS: u8 = 0x00;
    /// Autogain setpoint 1.5 kHz, Wahoo's value. Has no effect while AUTOGAIN
    /// is clear.
    pub const AG_SETPT_1500_HZ: u16 = field(9, 12);
    /// The board straps the ENABLE, DIR and BRAKE pins low, so the motor is
    /// switched by flipping their polarity bits instead.
    pub const ENPOL: u16 = 1 << 11;
    pub const DIRPOL: u16 = 1 << 10;
    pub const BRKPOL: u16 = 1 << 9;
    #[cfg(feature = "lab")]
    pub const SWITCHES: u16 = ENPOL | DIRPOL | BRKPOL;
    pub const PWMF_50_KHZ: u16 = field(1, 6);
    /// The duty cycle on CLKIN sets the drive, open loop.
    pub const SPDMODE_CLOCK_PWM: u16 = field(1, 4);
    /// Restart by itself after a fault.
    pub const RETRY: u16 = 1 << 0;
}

/// Register 0x01. Commutation advance in 1/960 of a Hall period, Wahoo's
/// value. Has no effect with BASIC set.
const ADVANCE: u16 = 16;

/// Register 0x02: when the driver considers the speed steady. Wahoo's values;
/// no effect with BASIC set.
mod lock {
    use super::field;

    /// Hall periods the speed has to stay steady for.
    pub const SPDREVS: u16 = field(3, 8);
    /// Longest Hall period that counts, in units of 2.56 ms.
    pub const MINSPD: u16 = 255;
}

/// Register 0x03.
mod commutation {
    /// Commutate from all three Hall sensors at every step. Wahoo leaves it
    /// clear and relies on a speed tolerance of 0.2 % (SPEEDTH 0) to keep the
    /// timer-based commutation out of use.
    pub const BASIC: u16 = 1 << 15;
    /// Output duty equal to the CLKIN duty; the full-scale 4095 doubles it.
    pub const MOD120_UNITY: u16 = 2048;
}

/// Register 0x04: gate drive. Wahoo's values.
mod gate_drive {
    use super::field;

    #[cfg(feature = "lab")]
    pub const ADDRESS: u8 = 0x04;
    /// Sine drive. It commutates from a timer and one Hall sensor, and on the
    /// development unit that let the motor run against the commanded
    /// direction at full drive into the end stops, so it is never switched on.
    #[cfg(feature = "lab")]
    pub const ENSINE: u16 = 1 << 8;
    pub const TDRIVE_5_US: u16 = field(1, 6);
    pub const DTIME_60_NS: u16 = field(0, 3);
    pub const IDRIVE_50_MA: u16 = field(3, 0);
}

/// Registers 0x05 to 0x09, and one field each of 0x0A and 0x0B: the
/// closed-loop speed controller, which Clock PWM mode does not use. Wahoo's
/// values.
mod speed_loop {
    use super::field;

    pub const INTCLK_6_3_MHZ: u16 = field(3, 12);
    pub const SPDGAIN: u16 = 7;
    pub const FILK1: u16 = 1200;
    pub const FILK2: u16 = 950;
    pub const COMPK1: u16 = 300;
    pub const COMPK2: u16 = 600;
    pub const LOOPGAIN: u16 = 100;
    pub const SPEED: u16 = 1500;
}

/// Register 0x0A: overcurrent protection. Wahoo's values, the least sensitive.
mod protection {
    use super::field;

    pub const OCPDEG_5_US: u16 = field(3, 14);
    pub const OCPTH_1000_MV: u16 = field(3, 12);
}

/// Register 0x2A.
mod fault {
    pub const ADDRESS: u8 = 0x2A;
    pub const OCP: u16 = 1 << 0;
    pub const CPOC: u16 = 1 << 1;
    pub const OTS: u16 = 1 << 2;
    pub const UVLO: u16 = 1 << 3;
    pub const CPFAIL: u16 = 1 << 4;
    pub const VMOV: u16 = 1 << 5;
    pub const ALL: u16 = OCP | CPOC | OTS | UVLO | CPFAIL | VMOV;
    /// The reserved bit the datasheet lists as readable and writable.
    const RESERVED: u16 = 1 << 6;
    /// Bits a genuine read can have set.
    pub const READABLE: u16 = ALL | RESERVED;
}

/// The configuration registers, 0x00 to 0x0B, which are the ones that are
/// safe to write: higher addresses include the ones that burn the one-time
/// programmable memory.
const CONFIG_REGISTERS: usize = 12;

const CONFIG: [u16; CONFIG_REGISTERS] = [
    // SYNRECT, bit 8, stays clear: asynchronous rectification has less whine
    // than the synchronous rectification Wahoo uses.
    control::AG_SETPT_1500_HZ | control::PWMF_50_KHZ | control::SPDMODE_CLOCK_PWM | control::RETRY,
    ADVANCE,
    lock::SPDREVS | lock::MINSPD,
    commutation::BASIC | commutation::MOD120_UNITY,
    gate_drive::TDRIVE_5_US | gate_drive::DTIME_60_NS | gate_drive::IDRIVE_50_MA,
    speed_loop::INTCLK_6_3_MHZ | speed_loop::SPDGAIN,
    speed_loop::FILK1,
    speed_loop::FILK2,
    speed_loop::COMPK1,
    speed_loop::COMPK2,
    protection::OCPDEG_5_US | protection::OCPTH_1000_MV | speed_loop::LOOPGAIN,
    speed_loop::SPEED,
];

pub const FAULT_REGISTER: u8 = fault::ADDRESS;

/// Set in the first byte of a frame to read the register.
const READ: u8 = 0x80;
/// The chip latches a frame on the falling edge of chip select and needs
/// 100 ns before the next.
const FRAME_GAP: Duration = Duration::from_micros(2);
/// What a read returns when the driver does not answer: its data line is open
/// drain and stays high. On the development unit this happened for a few
/// milliseconds at a time with sine drive, so reads that matter are repeated.
#[cfg(feature = "lab")]
pub const UNANSWERED: u16 = 0xFFFF;
const READ_TRIES: usize = 5;
const RETRY_INTERVAL: Duration = Duration::from_millis(1);
/// The SPIM FREQUENCY register value for 125 kHz; doubling the value doubles
/// the clock.
#[cfg(feature = "lab")]
const SPIM_FREQUENCY_125_KHZ: u32 = 0x0200_0000;
#[cfg(feature = "lab")]
const SPI_SPEED_DOUBLINGS_MAX: u16 = 3;

#[derive(Clone, Copy, PartialEq, Eq, defmt::Format)]
pub enum Drive {
    Off,
    /// Raises the mast; the pot reading increases.
    Up,
    /// Lowers the mast; the pot reading decreases.
    Down,
}

impl Drive {
    /// The number that stands for this state in the Bluetooth formats.
    pub fn code(self) -> u8 {
        match self {
            Drive::Off => 0,
            Drive::Up => 1,
            Drive::Down => 2,
        }
    }

    pub fn from_code(code: u8) -> Self {
        match code {
            1 => Drive::Up,
            2 => Drive::Down,
            _ => Drive::Off,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, defmt::Format)]
pub enum Error {
    Spi,
    /// Readback after a write did not match: (register, wrote, read).
    Verify(u8, u16, u16),
}

/// The fault bits of register 0x2A.
#[derive(Clone, Copy, PartialEq, Eq, Default, defmt::Format)]
pub struct Faults(pub u16);

impl Faults {
    pub fn any(self) -> bool {
        self.0 != 0
    }
}

pub struct Drv8308<'d> {
    spi: Spim<'d>,
    cs: Output<'d>,
    /// The configuration registers as last written, register 0 without its
    /// switch bits.
    config: [u16; CONFIG_REGISTERS],
    switches: u16,
}

impl<'d> Drv8308<'d> {
    pub fn new(spi: Spim<'d>, cs: Output<'d>) -> Self {
        Self {
            spi,
            cs,
            config: CONFIG,
            switches: 0,
        }
    }

    async fn frame(&mut self, first: u8, data: u16) -> Result<u16, Error> {
        let [hi, lo] = data.to_be_bytes();
        let mut rx = [0u8; 3];
        self.cs.set_high();
        let r = self.spi.transfer(&mut rx, &[first, hi, lo]).await;
        self.cs.set_low();
        Timer::after(FRAME_GAP).await;
        r.map_err(|_| Error::Spi)?;
        Ok(u16::from_be_bytes([rx[1], rx[2]]))
    }

    pub async fn read(&mut self, reg: u8) -> Result<u16, Error> {
        self.frame(reg | READ, 0).await
    }

    async fn write_unverified(&mut self, reg: u8, value: u16) -> Result<(), Error> {
        self.frame(reg & !READ, value).await.map(|_| ())
    }

    async fn write(&mut self, reg: u8, value: u16) -> Result<(), Error> {
        let mut last = Error::Spi;
        for _ in 0..READ_TRIES {
            self.write_unverified(reg, value).await?;
            match self.read(reg).await? {
                v if v == value => return Ok(()),
                v => last = Error::Verify(reg, value, v),
            }
            Timer::after(RETRY_INTERVAL).await;
        }
        Err(last)
    }

    pub async fn init(&mut self) -> Result<(), Error> {
        self.switches = 0;
        for reg in 0..CONFIG_REGISTERS {
            self.write(reg as u8, self.config[reg]).await?;
        }
        self.clear_faults().await
    }

    /// Changes a configuration register until the next reboot. The switch bits
    /// of register 0 stay as [`Self::switch`] last set them, sine drive stays
    /// off, and other registers are not written.
    #[cfg(feature = "lab")]
    pub async fn configure(&mut self, reg: u8, value: u16) -> Result<(), Error> {
        let Some(stored) = self.config.get_mut(reg as usize) else {
            return Ok(());
        };
        *stored = match reg {
            control::ADDRESS => value & !control::SWITCHES,
            gate_drive::ADDRESS => value & !gate_drive::ENSINE,
            _ => value,
        };
        let value = *stored | if reg == control::ADDRESS { self.switches } else { 0 };
        self.write(reg, value).await
    }

    pub async fn switch(&mut self, enable: bool, down: bool, brake: bool) -> Result<(), Error> {
        let bit = |on: bool, bit: u16| if on { bit } else { 0 };
        self.switches = bit(enable, control::ENPOL) | bit(down, control::DIRPOL) | bit(brake, control::BRKPOL);
        self.write(control::ADDRESS, self.config[control::ADDRESS as usize] | self.switches)
            .await
    }

    /// The fault bits, or none if the driver does not answer.
    pub async fn faults(&mut self) -> Result<Faults, Error> {
        for _ in 0..READ_TRIES {
            let v = self.read(fault::ADDRESS).await?;
            if v & !fault::READABLE == 0 {
                return Ok(Faults(v & fault::ALL));
            }
            Timer::after(RETRY_INTERVAL).await;
        }
        Ok(Faults::default())
    }

    /// Fault bits are cleared by writing 0; the write is not verified because
    /// a fault that is still present sets its bit again.
    pub async fn clear_faults(&mut self) -> Result<(), Error> {
        self.write_unverified(fault::ADDRESS, 0).await
    }

    /// Sets the SPI clock to 125 kHz doubled `doublings` times, at most 1 MHz.
    /// The firmware runs at 125 kHz; faster clocks are for experiments.
    #[cfg(feature = "lab")]
    pub fn set_spi_speed(&mut self, doublings: u16) {
        let value = SPIM_FREQUENCY_125_KHZ << doublings.min(SPI_SPEED_DOUBLINGS_MAX);
        embassy_nrf::pac::SPIM0.frequency().write(|w| w.0 = value);
    }
}
