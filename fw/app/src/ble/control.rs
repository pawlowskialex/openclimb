//! The openclimb service: live status, commands, and firmware upload. Used by
//! the web page in web/; the wire format is documented in docs/ble-control.md.

use core::sync::atomic::{AtomicBool, Ordering};

use heapless::Vec;
use trouble_host::prelude::*;

use super::{CURRENT_TRAINER, TRAINER_CONNECTED};
use crate::behavior::{self, Event, Mode};
use crate::drv8308::Drive;
#[cfg(feature = "lab")]
use crate::motor::Command;
use crate::motor::{self, Fault};
use crate::settings::{self, Settings};
use crate::update::{DfuError, Receiver, SharedFlash};
use crate::wire::Writer;

pub const SERVICE_UUID: [u8; 16] = uuid_le(0x6f6b0001);
pub const STATUS_LEN: usize = 24;
const STATUS_FORMAT: u8 = 2;
/// Stands for "none" in the status's grade fields.
const NO_GRADE: i16 = i16::MAX;
const NO_CADENCE: u16 = u16::MAX;
pub type Chunk = Vec<u8, 244>;

mod status_flag {
    pub const TRAINER_CONNECTED: u8 = 1 << 0;
    pub const TRAINER_PINNED: u8 = 1 << 1;
    pub const PICKER_SCANNING: u8 = 1 << 2;
}

mod ride_flag {
    pub const AUTO_LEVELED: u8 = 1 << 0;
    pub const APP_CONNECTED: u8 = 1 << 1;
}

/// Little-endian bytes of 6f6bXXXX-5d3c-4a8e-9b1f-2c7e4d6a8b90, as advertised.
const fn uuid_le(short: u32) -> [u8; 16] {
    let be: [u8; 16] = [
        (short >> 24) as u8,
        (short >> 16) as u8,
        (short >> 8) as u8,
        short as u8,
        0x5d,
        0x3c,
        0x4a,
        0x8e,
        0x9b,
        0x1f,
        0x2c,
        0x7e,
        0x4d,
        0x6a,
        0x8b,
        0x90,
    ];
    let mut le = [0u8; 16];
    let mut i = 0;
    while i < 16 {
        le[i] = be[15 - i];
        i += 1;
    }
    le
}

#[gatt_service(uuid = "6f6b0001-5d3c-4a8e-9b1f-2c7e4d6a8b90")]
pub struct ControlService {
    #[characteristic(uuid = "6f6b0002-5d3c-4a8e-9b1f-2c7e4d6a8b90", read, notify)]
    pub status: [u8; STATUS_LEN],
    #[characteristic(uuid = "6f6b0003-5d3c-4a8e-9b1f-2c7e4d6a8b90", write)]
    pub command: Chunk,
    #[characteristic(uuid = "6f6b0004-5d3c-4a8e-9b1f-2c7e4d6a8b90", write, indicate)]
    pub dfu_control: Chunk,
    #[characteristic(uuid = "6f6b0005-5d3c-4a8e-9b1f-2c7e4d6a8b90", write)]
    pub dfu_data: Chunk,
    #[characteristic(uuid = "6f6b0006-5d3c-4a8e-9b1f-2c7e4d6a8b90", read)]
    pub trainers: Chunk,
    #[characteristic(uuid = "6f6b0007-5d3c-4a8e-9b1f-2c7e4d6a8b90", read, write)]
    pub settings: Chunk,
}

/// The settings characteristic is rebuilt on its next read.
pub static SETTINGS_DIRTY: AtomicBool = AtomicBool::new(true);

#[gatt_service(uuid = "180a")]
pub struct DeviceInfo {
    #[characteristic(uuid = "2a26", read)]
    pub firmware: Chunk,
}

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

fn fault_code(fault: Option<Fault>) -> u8 {
    match fault {
        None => 0,
        Some(Fault::PotRange(_)) => 1,
        Some(Fault::Stall(_)) => 2,
        Some(Fault::Timeout) => 3,
        Some(Fault::Driver(_)) => 4,
        Some(Fault::WrongWay(_)) => 5,
    }
}

fn mode_code(mode: Mode, sweeping: bool) -> u8 {
    match mode {
        _ if sweeping => 2,
        Mode::Follow => 0,
        Mode::Hold => 1,
        Mode::Calibrating => 2,
    }
}

/// The status characteristic; only the format byte is set until the motor
/// task has run once.
pub fn status() -> [u8; STATUS_LEN] {
    let mut s = [0u8; STATUS_LEN];
    s[0] = STATUS_FORMAT;
    let Some(st) = motor::status() else { return s };
    let b = behavior::state();
    let flag = |on: bool, bit: u8| if on { bit } else { 0 };
    let flags = flag(
        TRAINER_CONNECTED.load(Ordering::Relaxed),
        status_flag::TRAINER_CONNECTED,
    ) | flag(settings::get().trainer.is_some(), status_flag::TRAINER_PINNED)
        | flag(
            super::trainer::PICKER_SCANNING.load(Ordering::Relaxed),
            status_flag::PICKER_SCANNING,
        );
    let ride_flags = flag(b.auto_leveled, ride_flag::AUTO_LEVELED)
        | flag(
            behavior::APP_CONNECTED.load(Ordering::Relaxed),
            ride_flag::APP_CONNECTED,
        );
    Writer::new(&mut s[1..])
        .u8(flags)
        .u16(st.pot)
        .i16(st.grade)
        .i16(st.target_grade.unwrap_or(NO_GRADE))
        .u8(st.drive.code())
        .u8(st.duty)
        .u8(fault_code(st.fault))
        .u8(st.driver_faults as u8)
        .u32(embassy_time::Instant::now().as_secs() as u32)
        .u8(mode_code(b.mode, st.sweeping))
        .u8(ride_flags)
        .i16(b.offset)
        .i16(b.app_grade.unwrap_or(NO_GRADE))
        .u16(behavior::cadence_rpm().unwrap_or(NO_CADENCE));
    s
}

pub mod cmd {
    pub const GRADE: u8 = 0x01;
    pub const STOP: u8 = 0x02;
    pub const CLEAR_FAULT: u8 = 0x03;
    pub const JOG: u8 = 0x04;
    pub const MODE: u8 = 0x05;
    pub const LEVEL: u8 = 0x06;
    pub const SET_LEVEL_HERE: u8 = 0x30;
    pub const CALIBRATE: u8 = 0x31;
    pub const REBOOT: u8 = 0x10;
    pub const PIN_TRAINER: u8 = 0x20;
    pub const FORGET_TRAINER: u8 = 0x21;
    pub const SCAN: u8 = 0x22;
    pub const PIN_ADDRESS: u8 = 0x23;
}

/// The tuning aids' commands.
#[cfg(feature = "lab")]
mod lab_cmd {
    pub const SET: u8 = 0x40;
    pub const WRITE_REGISTER: u8 = 0x41;
    pub const READ_REGISTER: u8 = 0x42;
    pub const FREEZE: u8 = 0x43;
    pub const CAPTURE: u8 = 0x44;
    pub const CREEP: u8 = 0x45;
}

/// A jog started over Bluetooth is running; it ends with the connection.
pub static LINK_JOG: AtomicBool = AtomicBool::new(false);

/// Has to follow the freeze command, so that a stray byte cannot trigger it.
#[cfg(feature = "lab")]
const FREEZE_KEY: [u8; 2] = [0xDE, 0xAD];

pub async fn command(flash: &SharedFlash, data: &[u8]) {
    defmt::info!("command {=[u8]:02x}", data);
    match data {
        [cmd::GRADE, lo, hi] => behavior::send(Event::Grade(i16::from_le_bytes([*lo, *hi]))),
        [cmd::STOP] => {
            LINK_JOG.store(false, Ordering::Relaxed);
            behavior::send(Event::Stop)
        }
        [cmd::CLEAR_FAULT] => behavior::send(Event::ClearFault),
        [cmd::JOG, dir] => {
            let drive = Drive::from_code(*dir);
            LINK_JOG.store(drive != Drive::Off, Ordering::Relaxed);
            behavior::send(Event::Jog(drive))
        }
        [cmd::MODE, 0] => behavior::send(Event::Follow),
        [cmd::MODE, _] => behavior::send(Event::Hold),
        [cmd::LEVEL] => behavior::send(Event::Level),
        [cmd::SET_LEVEL_HERE] => behavior::send(Event::SetLevelHere),
        [cmd::CALIBRATE] => behavior::send(Event::Calibrate),
        [cmd::REBOOT] => {
            embassy_time::Timer::after_millis(200).await;
            cortex_m::peripheral::SCB::sys_reset();
        }
        [cmd::PIN_TRAINER] => match CURRENT_TRAINER.lock(|c| c.get()) {
            Some(a) => {
                let trainer = Some((a.addr.into_inner(), a.kind.into_inner()));
                save(
                    flash,
                    Settings {
                        trainer,
                        ..settings::get()
                    },
                )
                .await;
            }
            None => defmt::warn!("no trainer connected to pin"),
        },
        [cmd::FORGET_TRAINER] => {
            save(
                flash,
                Settings {
                    trainer: None,
                    ..settings::get()
                },
            )
            .await
        }
        [cmd::SCAN] => super::trainer::SCAN_REQUEST.signal(()),
        [cmd::PIN_ADDRESS, kind, addr @ ..] => {
            let Ok(addr) = <[u8; 6]>::try_from(addr) else {
                defmt::warn!("unknown command");
                return;
            };
            save(
                flash,
                Settings {
                    trainer: Some((addr, *kind)),
                    ..settings::get()
                },
            )
            .await;
            let current = CURRENT_TRAINER.lock(|c| c.get());
            if current.is_some_and(|c| c.addr.into_inner() != addr) {
                super::trainer::RECONNECT.signal(());
            }
        }
        #[cfg(feature = "lab")]
        [lab_cmd::SET, index, lo, hi] => crate::lab::set(*index, u16::from_le_bytes([*lo, *hi])),
        #[cfg(feature = "lab")]
        [lab_cmd::WRITE_REGISTER, reg, lo, hi] => to_motor(Command::Configure(*reg, u16::from_le_bytes([*lo, *hi]))),
        #[cfg(feature = "lab")]
        [lab_cmd::READ_REGISTER, reg] => to_motor(Command::ReadRegister(*reg)),
        #[cfg(feature = "lab")]
        [lab_cmd::CAPTURE, reg] => to_motor(Command::Capture(*reg)),
        #[cfg(feature = "lab")]
        [lab_cmd::CREEP, lo, hi, tenths] => {
            to_motor(Command::Creep(i16::from_le_bytes([*lo, *hi]), *tenths as u16 * 10))
        }
        // Stops the CPU with interrupts off until the watchdog resets it, to
        // test that the motor stops when the firmware does.
        #[cfg(feature = "lab")]
        [lab_cmd::FREEZE, key @ ..] if key == FREEZE_KEY => {
            cortex_m::interrupt::disable();
            loop {
                core::hint::spin_loop();
            }
        }
        _ => defmt::warn!("unknown command"),
    }
}

/// Passes a tuning command to the motor task; it is dropped if the queue is full.
#[cfg(feature = "lab")]
fn to_motor(command: Command) {
    let _ = motor::COMMANDS.try_send(command);
}

pub async fn save(flash: &SharedFlash, s: Settings) {
    if let Err(e) = settings::save(flash, s).await {
        defmt::error!("saving settings failed: {}", e);
    }
    super::trainer::LIST_DIRTY.store(true, Ordering::Relaxed);
    SETTINGS_DIRTY.store(true, Ordering::Relaxed);
}

/// A write to the settings characteristic.
pub async fn write_settings(flash: &SharedFlash, data: &[u8]) {
    match settings::get().with_rider_bytes(data) {
        Some(s) => save(flash, s).await,
        None => {
            defmt::warn!("settings rejected: {=[u8]:02x}", data);
            // The characteristic now holds the rejected bytes; the next read
            // has to show the settings in use instead.
            SETTINGS_DIRTY.store(true, Ordering::Relaxed);
        }
    }
}

pub mod dfu {
    pub const BEGIN: u8 = 0x01;
    pub const QUERY: u8 = 0x02;
    pub const FINISH: u8 = 0x03;
    pub const ABORT: u8 = 0x04;
    pub const RESTORE_BEGIN: u8 = 0x05;
    pub const RESTORE_COMMIT: u8 = 0x06;
    pub const IDENTIFY: u8 = 0x07;
    pub const LAST_RESET: u8 = 0x08;
    pub const RESPONSE: u8 = 0x80;
    /// Status of a write that replaces firmware while [`crate::approval`] has
    /// not allowed it.
    pub const NEEDS_PRESS: u8 = 6;
}

/// What happens after the indication for an update control write.
#[derive(PartialEq, Eq)]
pub enum After {
    Nothing,
    Reboot,
    Restore,
}

/// Handles an update control write. Returns the indication to send back and
/// what to do once it is sent.
pub async fn dfu_control(flash: &SharedFlash, rx: &mut Receiver, data: &[u8]) -> (Vec<u8, 32>, After) {
    let code = |r: Result<(), DfuError>| r.err().map_or(0, |e| e as u8);
    let u32_at = |d: &[u8], at: usize| d.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let op = data.first().copied().unwrap_or(0);
    let mut reply: Vec<u8, 32> = Vec::new();
    let _ = reply.push(dfu::RESPONSE | op);
    let mut after = After::Nothing;
    let replaces_firmware = matches!(op, dfu::BEGIN | dfu::RESTORE_BEGIN | dfu::RESTORE_COMMIT);
    if replaces_firmware && !crate::approval::check() {
        defmt::info!("update control {=u8:#x} waits for a press on the remote", op);
        let _ = reply.push(dfu::NEEDS_PRESS);
        return (reply, after);
    }
    match op {
        dfu::BEGIN => {
            let r = u32_at(data, 1).ok_or(DfuError::Length).and_then(|n| rx.begin(n));
            let _ = reply.push(code(r));
        }
        dfu::QUERY => {
            let _ = reply.push(0);
            let _ = reply.extend_from_slice(&rx.received().to_le_bytes());
        }
        dfu::FINISH => {
            let r = match u32_at(data, 1) {
                Some(crc) => rx.finish(flash, crc).await,
                None => Err(DfuError::Length),
            };
            if r.is_ok() && !rx.is_restore() {
                after = After::Reboot;
            }
            let _ = reply.push(code(r));
        }
        dfu::RESTORE_BEGIN => {
            let r = match (u32_at(data, 1), u32_at(data, 5)) {
                (Some(base), Some(size)) => rx.begin_restore(base, size),
                _ => Err(DfuError::Length),
            };
            let _ = reply.push(code(r));
        }
        dfu::RESTORE_COMMIT => {
            let r = match (u32_at(data, 1), u32_at(data, 5)) {
                (Some(base_crc), Some(bootloader_crc)) => crate::restore::prepare(base_crc, bootloader_crc).await,
                _ => Err(crate::restore::Error::BaseCrc),
            };
            if let Err(e) = r {
                defmt::warn!("restore refused: {}", e);
            } else {
                after = After::Restore;
            }
            let _ = reply.push(r.err().map_or(0, |e| e as u8));
        }
        dfu::IDENTIFY => {
            let _ = reply.push(0);
            let ficr = embassy_nrf::pac::FICR;
            let _ = reply.extend_from_slice(&ficr.deviceid(0).read().to_le_bytes());
            let _ = reply.extend_from_slice(&ficr.deviceid(1).read().to_le_bytes());
        }
        dfu::LAST_RESET => {
            let l = crate::reset_info::last();
            let _ = reply.push(0);
            let _ = reply.extend_from_slice(&l.resetreas.to_le_bytes());
            let _ = reply.push(l.kind as u8);
            for w in [l.a, l.b, l.c] {
                let _ = reply.extend_from_slice(&w.to_le_bytes());
            }
        }
        dfu::ABORT => {
            rx.abort();
            let _ = reply.push(0);
        }
        _ => {
            let _ = reply.push(0xFF);
        }
    }
    (reply, after)
}
