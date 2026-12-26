//! The openclimb firmware's control service (docs/ble-control.md).

use alloc::string::String;
use alloc::vec::Vec;

use crate::{i16_at, u16_at, u32_at};

const fn ok(short: u16) -> u128 {
    0x6f6b_0000_5d3c_4a8e_9b1f_2c7e_4d6a_8b90 | ((short as u128) << 96)
}

pub const SERVICE: u128 = ok(0x0001);
pub const STATUS: u128 = ok(0x0002);
pub const COMMAND: u128 = ok(0x0003);
pub const DFU_CONTROL: u128 = ok(0x0004);
pub const DFU_DATA: u128 = ok(0x0005);
pub const TRAINERS: u128 = ok(0x0006);
pub const SETTINGS: u128 = ok(0x0007);
pub const DEVICE_INFO: u128 = 0x0000_180a_0000_1000_8000_0080_5f9b_34fb;
pub const FIRMWARE_REVISION: u128 = 0x0000_2a26_0000_1000_8000_0080_5f9b_34fb;
pub const FTMS_CONTROL_POINT: u128 = 0x0000_2ad9_0000_1000_8000_0080_5f9b_34fb;
pub const NAME: &str = "openclimb";
/// Bytes per update data write.
pub const CHUNK: usize = 128;

pub mod cmd {
    pub const GRADE: u8 = 0x01;
    pub const STOP: u8 = 0x02;
    pub const CLEAR_FAULT: u8 = 0x03;
    pub const JOG: u8 = 0x04;
    pub const MODE: u8 = 0x05;
    pub const LEVEL: u8 = 0x06;
    pub const REBOOT: u8 = 0x10;
    pub const PIN_TRAINER: u8 = 0x20;
    pub const FORGET_TRAINER: u8 = 0x21;
    pub const SCAN: u8 = 0x22;
    pub const PIN_ADDRESS: u8 = 0x23;
    pub const SET_LEVEL_HERE: u8 = 0x30;
    pub const CALIBRATE: u8 = 0x31;
}

pub mod dfu {
    pub const BEGIN: u8 = 0x01;
    pub const FINISH: u8 = 0x03;
    pub const ABORT: u8 = 0x04;
    pub const RESTORE_BEGIN: u8 = 0x05;
    pub const RESTORE_COMMIT: u8 = 0x06;
    pub const IDENTIFY: u8 = 0x07;
    pub const LAST_RESET: u8 = 0x08;
    pub const RESPONSE: u8 = 0x80;
    /// Status of BEGIN, RESTORE_BEGIN and RESTORE_COMMIT until the centre
    /// button on the remote has been held (openclimb 0.6.0 and later).
    pub const NEEDS_PRESS: u8 = 6;
}

/// Hold at this grade, in 0.01 %.
pub fn grade(hundredths: i16) -> Vec<u8> {
    let mut c = alloc::vec![cmd::GRADE];
    c.extend_from_slice(&hundredths.to_le_bytes());
    c
}

pub fn dfu_error(code: u8) -> &'static str {
    match code {
        1 => "no update in progress",
        2 => "image too big",
        3 => "flash write failed",
        4 => "checksum mismatch",
        5 => "length mismatch",
        6 => "nobody held the centre button on the remote to allow it",
        0x11 | 0x12 => "staged data does not match",
        0x13 => "staged MBR looks wrong",
        0x14 => "staged SoftDevice looks wrong",
        0x15 => "staged Wahoo bootloader looks wrong",
        0x16 => "UICR does not point at Wahoo's bootloader",
        0x17 => "the motor did not stop",
        _ => "unknown error",
    }
}

/// Payload of an update control reply, or why it failed.
pub fn dfu_response(op: u8, r: &[u8]) -> Result<&[u8], String> {
    match r {
        [code, 0, rest @ ..] if *code == dfu::RESPONSE | op => Ok(rest),
        [code, status, ..] if *code == dfu::RESPONSE | op => Err(alloc::format!(
            "openclimb refused ({}, code {status:#x})",
            dfu_error(*status)
        )),
        _ => Err(alloc::format!("unexpected answer {r:02x?} from openclimb")),
    }
}

/// Whether an update control reply asks for the press on the remote.
pub fn needs_press(op: u8, r: &[u8]) -> bool {
    matches!(r, [code, dfu::NEEDS_PRESS, ..] if *code == dfu::RESPONSE | op)
}

pub fn dfu_two(op: u8, a: u32, b: u32) -> Vec<u8> {
    let mut v = alloc::vec![op];
    v.extend_from_slice(&a.to_le_bytes());
    v.extend_from_slice(&b.to_le_bytes());
    v
}

pub fn dfu_one(op: u8, a: u32) -> Vec<u8> {
    let mut v = alloc::vec![op];
    v.extend_from_slice(&a.to_le_bytes());
    v
}

pub const NO_GRADE: i16 = i16::MAX;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Status {
    pub trainer_connected: bool,
    pub trainer_pinned: bool,
    pub scanning: bool,
    pub pot: u16,
    /// 0.01 %.
    pub grade: i16,
    pub target: Option<i16>,
    /// 0 off, 1 up, 2 down.
    pub drive: u8,
    pub duty: u8,
    pub fault: u8,
    pub driver_faults: u8,
    pub uptime_s: u32,
    /// 0 following the app, 1 holding, 2 finding end stops.
    pub mode: u8,
    pub levelled: bool,
    pub app_connected: bool,
    pub offset: i16,
    pub app_grade: Option<i16>,
    pub cadence: Option<u16>,
}

impl Status {
    /// None for the tuning aids' notifications, which share the characteristic.
    pub fn decode(d: &[u8]) -> Option<Self> {
        if d.len() < 16 || matches!(d[0], 0xA0..=0xAF) {
            return None;
        }
        let grade_or_none = |v: i16| (v != NO_GRADE).then_some(v);
        let long = d.len() >= 24;
        Some(Self {
            trainer_connected: d[1] & 1 != 0,
            trainer_pinned: d[1] & 2 != 0,
            scanning: d[1] & 4 != 0,
            pot: u16_at(d, 2),
            grade: i16_at(d, 4),
            target: grade_or_none(i16_at(d, 6)),
            drive: d[8],
            duty: d[9],
            fault: d[10],
            driver_faults: d[11],
            uptime_s: u32_at(d, 12),
            mode: if long { d[16] } else { 0 },
            levelled: long && d[17] & 1 != 0,
            app_connected: long && d[17] & 2 != 0,
            offset: if long { i16_at(d, 18) } else { 0 },
            app_grade: if long { grade_or_none(i16_at(d, 20)) } else { None },
            cadence: if long {
                Some(u16_at(d, 22)).filter(|&c| c != 0xFFFF)
            } else {
                None
            },
        })
    }

    pub fn fault_name(&self) -> &'static str {
        match self.fault {
            0 => "none",
            1 => "pot out of range",
            2 => "stall",
            3 => "move timeout",
            4 => "driver chip not responding",
            5 => "moving the wrong way",
            _ => "unknown",
        }
    }

    pub fn mode_name(&self) -> &'static str {
        match self.mode {
            0 => "following the app",
            1 => "holding",
            2 => "finding end stops",
            _ => "unknown",
        }
    }

    pub fn drive_name(&self) -> &'static str {
        match self.drive {
            1 => "up",
            2 => "down",
            _ => "off",
        }
    }
}

/// What firmware up to 0.6.0 sends: no intensities at the end.
pub const SETTINGS_LEN_SHORT: usize = 18;
pub const SETTINGS_LEN: usize = 22;
/// The most the single intensity byte holds, which is all firmware up to
/// 0.6.0 accepts.
pub const INTENSITY_SHORT_MAX: u16 = 150;

/// The rider settings and calibration (settings characteristic, format 2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    /// Share of the app's grade on climbs, percent.
    pub intensity: u16,
    /// The same on descents. Firmware up to 0.6.0 uses `intensity` for both.
    pub descent_intensity: u16,
    pub speed: u8,
    /// 0.01 %.
    pub deadband: u8,
    pub auto_level_s: u8,
    pub led_brightness: u8,
    pub max_grade: i16,
    pub min_grade: i16,
    pub wheelbase_mm: u16,
    /// 0.1 mm.
    pub level: u16,
    pub pot_min: u16,
    pub pot_max: u16,
}

impl Settings {
    pub fn decode(d: &[u8]) -> Option<Self> {
        if d.len() < SETTINGS_LEN_SHORT {
            return None;
        }
        let (intensity, descent_intensity) = if d.len() >= SETTINGS_LEN {
            (u16_at(d, 18), u16_at(d, 20))
        } else {
            (d[1] as u16, d[1] as u16)
        };
        Some(Self {
            intensity,
            descent_intensity,
            speed: d[2],
            deadband: d[3],
            auto_level_s: d[4],
            // Format 1 (firmware 0.2.x) had no brightness.
            led_brightness: if d[0] >= 2 { d[5] } else { 100 },
            max_grade: i16_at(d, 6),
            min_grade: i16_at(d, 8),
            wheelbase_mm: u16_at(d, 10),
            level: u16_at(d, 12),
            pot_min: u16_at(d, 14),
            pot_max: u16_at(d, 16),
        })
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut v = alloc::vec![
            2,
            self.intensity.min(INTENSITY_SHORT_MAX) as u8,
            self.speed,
            self.deadband,
            self.auto_level_s,
            self.led_brightness
        ];
        for w in [
            self.max_grade as u16,
            self.min_grade as u16,
            self.wheelbase_mm,
            self.level,
            self.pot_min,
            self.pot_max,
            self.intensity,
            self.descent_intensity,
        ] {
            v.extend_from_slice(&w.to_le_bytes());
        }
        v
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trainer {
    /// 0 public, 1 random.
    pub kind: u8,
    /// Least significant byte first, as sent over the air.
    pub addr: [u8; 6],
    pub rssi: i8,
    pub name: String,
}

impl Trainer {
    pub fn address(&self) -> String {
        let mut s = String::new();
        for (i, b) in self.addr.iter().rev().enumerate() {
            if i > 0 {
                s.push(':');
            }
            s.push_str(&alloc::format!("{b:02X}"));
        }
        s
    }

    pub fn pin_command(&self) -> Vec<u8> {
        let mut v = alloc::vec![cmd::PIN_ADDRESS, self.kind];
        v.extend_from_slice(&self.addr);
        v
    }
}

#[derive(Clone, Debug, Default)]
pub struct Trainers {
    pub connected: Option<[u8; 6]>,
    pub pinned: Option<[u8; 6]>,
    /// Strongest first.
    pub list: Vec<Trainer>,
}

impl Trainers {
    pub fn decode(d: &[u8]) -> Self {
        let addr_at = |i: usize| (d.get(i).is_some_and(|&k| k != 0xFF)).then(|| d[i + 1..i + 7].try_into().unwrap());
        if d.len() < 16 {
            return Self::default();
        }
        let mut t = Self {
            connected: addr_at(1),
            pinned: addr_at(8),
            list: Vec::new(),
        };
        let mut i = 16;
        for _ in 0..d[15] {
            let Some(&len) = d.get(i + 8) else { break };
            let Some(name) = d.get(i + 9..i + 9 + len as usize) else {
                break;
            };
            t.list.push(Trainer {
                kind: d[i],
                addr: d[i + 1..i + 7].try_into().unwrap(),
                rssi: d[i + 7] as i8,
                name: String::from_utf8_lossy(name).into(),
            });
            i += 9 + len as usize;
        }
        t.list.sort_by_key(|x| core::cmp::Reverse(x.rssi));
        t
    }
}

/// FTMS Set Indoor Bike Simulation Parameters with this grade (0.01 %), as an app sends it.
pub fn ftms_simulation(hundredths: i16) -> Vec<u8> {
    let mut v = alloc::vec![0x11, 0, 0];
    v.extend_from_slice(&hundredths.to_le_bytes());
    v.extend_from_slice(&[40, 51]);
    v
}

/// Why openclimb last restarted (update control 08, firmware 0.5.1 and later).
#[derive(Clone, Debug)]
pub struct LastReset {
    /// POWER.RESETREAS: bit 0 reset pin, 1 watchdog, 2 software reset, 3 CPU lockup.
    pub resetreas: u32,
    /// 0 nothing recorded, 1 panic, 2 hard fault, 3 watchdog.
    pub kind: u8,
    pub a: u32,
    pub b: u32,
    pub c: u32,
}

impl LastReset {
    pub fn decode(d: &[u8]) -> Option<Self> {
        if d.len() < 17 {
            return None;
        }
        Some(Self {
            resetreas: u32_at(d, 0),
            kind: d[4],
            a: u32_at(d, 5),
            b: u32_at(d, 9),
            c: u32_at(d, 13),
        })
    }

    pub fn describe(&self) -> String {
        let mut reasons = Vec::new();
        for (bit, name) in [
            (0, "reset pin"),
            (1, "watchdog"),
            (2, "software reset"),
            (3, "CPU lockup"),
            (16, "wake from off"),
        ] {
            if self.resetreas & (1 << bit) != 0 {
                reasons.push(name);
            }
        }
        let reasons = if reasons.is_empty() {
            alloc::string::ToString::to_string("power-on")
        } else {
            reasons.join(", ")
        };
        let detail = match self.kind {
            1 => alloc::format!(
                "panic; code addresses on the stack {:#x} {:#x} {:#x} (look them up with addr2line in the firmware's ELF)",
                self.a,
                self.b,
                self.c
            ),
            2 => alloc::format!("hard fault at pc {:#x} (lr {:#x}, CFSR {:#x})", self.a, self.b, self.c),
            3 => alloc::format!("watchdog fired at pc {:#x} (lr {:#x})", self.a, self.b),
            _ => alloc::string::ToString::to_string("nothing recorded"),
        };
        alloc::format!("reset reason register {:#x} ({reasons}); {detail}", self.resetreas)
    }
}
