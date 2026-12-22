//! Settings kept in the two config pages at the top of flash. Each save goes
//! to the page not holding the newest record, so a power cut mid-save leaves
//! the previous settings intact.

use core::cell::Cell;

use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;

use core::ops::RangeInclusive;

use crate::crc32;
use crate::update::SharedFlash;
use crate::wire::{Reader, Writer};

/// Must match CONFIG in memory.x.
const PAGES: [u32; 2] = [0x7E000, 0x7F000];
const PAGE_SIZE: u32 = 0x1000;

/// A stored record: magic (u32), sequence number (u32), whether a trainer is
/// pinned (u8), its address type (u8) and address (6 bytes), then, from
/// version 2 on, the rider settings and padding. A CRC-32 of everything before
/// it ends the record.
const MAGIC_V1: u32 = 0x6f6b_6b01;
const MAGIC_V2: u32 = 0x6f6b_6b02;
const RECORD_LEN: usize = 44;
const CRC_LEN: usize = 4;
/// Where the rider settings start, which is also where a version 1 record's
/// CRC is.
const RIDER_AT: usize = 16;
const ADDRESS_LEN: usize = 6;
const ERASED: u8 = 0xFF;

/// The rider settings as exchanged with the web page; layout in
/// docs/ble-control.md.
pub const RIDER_LEN: usize = 18;
const RIDER_FORMAT: u8 = 2;
/// The format of firmware 0.2.x, which had no LED brightness.
const RIDER_FORMAT_NO_LED: u8 = 1;

/// What a write of the rider settings may contain.
mod limits {
    use core::ops::RangeInclusive;

    pub const INTENSITY: RangeInclusive<u8> = 10..=150;
    pub const SPEED: RangeInclusive<u8> = 20..=100;
    pub const DEADBAND: RangeInclusive<u8> = 5..=200;
    pub const LED_BRIGHTNESS_MAX: u8 = 100;
    pub const MAX_GRADE: RangeInclusive<i16> = 0..=2000;
    pub const MIN_GRADE: RangeInclusive<i16> = -1500..=0;
    pub const WHEELBASE_MM: RangeInclusive<u16> = 600..=1400;
    pub const LEVEL: RangeInclusive<u16> = 2000..=4500;
    pub const POT: RangeInclusive<u16> = 200..=3900;
    /// The calibrated ends have to be at least this far apart.
    pub const POT_SPAN_MIN: u16 = 1000;
}

#[derive(Clone, Copy, PartialEq, Eq, defmt::Format)]
pub struct Settings {
    /// Only connect to this trainer: address bytes as sent over the air, and
    /// the address type (0 public, 1 random). None connects to the strongest
    /// FTMS advertiser.
    pub trainer: Option<([u8; 6], u8)>,
    /// Share of the app's grade applied to the mast, percent.
    pub intensity: u8,
    /// Highest drive level, percent.
    pub speed: u8,
    /// Smallest change in the app's grade that moves the mast, 0.01 %.
    pub deadband: u8,
    /// Seconds without pedalling, or without an app, before going level; 0 = never.
    pub auto_level_s: u8,
    /// Remote LED brightness, percent; 0 keeps them dark.
    pub led_brightness: u8,
    /// Grade limits, 0.01 %.
    pub max_grade: i16,
    pub min_grade: i16,
    pub cal: Calibration,
}

/// Pot readings at the two calibrated ends of travel, which Wahoo maps to mast
/// heights of 238.4 and 535.2 mm, and the bike geometry that turns height into
/// grade: grade % = (height × 0.996 − level) × 100 / wheelbase.
#[derive(Clone, Copy, PartialEq, Eq, defmt::Format)]
pub struct Calibration {
    pub pot_min: u16,
    pub pot_max: u16,
    /// Mast height at level, 0.1 mm.
    pub level: u16,
    pub wheelbase_mm: u16,
}

impl Calibration {
    /// Wahoo's factory values on the unit this project was developed on.
    pub const DEFAULT: Self = Self {
        pot_min: 626,
        pot_max: 3326,
        level: 3400,
        wheelbase_mm: 1005,
    };
}

impl Settings {
    pub const DEFAULT: Self = Self {
        trainer: None,
        intensity: 100,
        speed: 100,
        deadband: 50,
        auto_level_s: 20,
        led_brightness: 40,
        max_grade: 2000,
        min_grade: -1000,
        cal: Calibration::DEFAULT,
    };

    /// The rider and calibration settings as exchanged with the web page.
    pub fn rider_bytes(&self) -> [u8; RIDER_LEN] {
        let mut b = [0u8; RIDER_LEN];
        Writer::new(&mut b)
            .u8(RIDER_FORMAT)
            .u8(self.intensity)
            .u8(self.speed)
            .u8(self.deadband)
            .u8(self.auto_level_s)
            .u8(self.led_brightness)
            .i16(self.max_grade)
            .i16(self.min_grade)
            .u16(self.cal.wheelbase_mm)
            .u16(self.cal.level)
            .u16(self.cal.pot_min)
            .u16(self.cal.pot_max);
        b
    }

    /// Applies rider settings from the web page, rejecting implausible values.
    pub fn with_rider_bytes(&self, b: &[u8]) -> Option<Self> {
        if b.len() < RIDER_LEN {
            return None;
        }
        let mut r = Reader::new(b);
        let format = r.u8();
        if !matches!(format, RIDER_FORMAT | RIDER_FORMAT_NO_LED) {
            return None;
        }
        let (intensity, speed, deadband, auto_level_s, led_brightness) = (r.u8(), r.u8(), r.u8(), r.u8(), r.u8());
        let (max_grade, min_grade) = (r.i16(), r.i16());
        let (wheelbase_mm, level, pot_min, pot_max) = (r.u16(), r.u16(), r.u16(), r.u16());
        let s = Self {
            trainer: self.trainer,
            intensity,
            speed,
            deadband,
            auto_level_s,
            led_brightness: if format == RIDER_FORMAT_NO_LED {
                Self::DEFAULT.led_brightness
            } else {
                led_brightness
            },
            max_grade,
            min_grade,
            cal: Calibration {
                pot_min,
                pot_max,
                level,
                wheelbase_mm,
            },
        };
        let within = |range: RangeInclusive<u16>, v: u16| range.contains(&v);
        let ok = limits::INTENSITY.contains(&s.intensity)
            && s.led_brightness <= limits::LED_BRIGHTNESS_MAX
            && limits::SPEED.contains(&s.speed)
            && limits::DEADBAND.contains(&s.deadband)
            && limits::MAX_GRADE.contains(&s.max_grade)
            && limits::MIN_GRADE.contains(&s.min_grade)
            && within(limits::WHEELBASE_MM, s.cal.wheelbase_mm)
            && within(limits::LEVEL, s.cal.level)
            && s.cal.pot_min >= *limits::POT.start()
            && s.cal.pot_max <= *limits::POT.end()
            && s.cal.pot_max >= s.cal.pot_min + limits::POT_SPAN_MIN;
        ok.then_some(s)
    }
}

pub static CURRENT: Mutex<CriticalSectionRawMutex, Cell<Settings>> = Mutex::new(Cell::new(Settings::DEFAULT));

pub fn get() -> Settings {
    CURRENT.lock(|c| c.get())
}

fn encode(s: &Settings, seq: u32) -> [u8; RECORD_LEN] {
    let mut r = [ERASED; RECORD_LEN];
    let mut w = Writer::new(&mut r);
    w.u32(MAGIC_V2).u32(seq);
    match s.trainer {
        Some((addr, kind)) => w.u8(true as u8).u8(kind).bytes(&addr),
        None => w.u8(false as u8).skip(1 + ADDRESS_LEN),
    };
    w.bytes(&s.rider_bytes());
    let (body, crc) = r.split_at_mut(RECORD_LEN - CRC_LEN);
    crc.copy_from_slice(&crc32::update(0, body).to_le_bytes());
    r
}

/// Whether the four bytes at `crc_at` are the CRC-32 of everything before them.
fn crc_matches(record: &[u8], crc_at: usize) -> bool {
    Reader::new(&record[crc_at..]).u32() == crc32::update(0, &record[..crc_at])
}

/// (sequence number, settings) of a page's record, if it holds a valid one.
fn decode(page: u32) -> Option<(u32, Settings)> {
    // Safety: the config pages are always-readable internal flash.
    let record: [u8; RECORD_LEN] = unsafe { core::ptr::read_volatile(page as *const [u8; RECORD_LEN]) };
    let mut r = Reader::new(&record);
    let (magic, seq) = (r.u32(), r.u32());
    let (pinned, kind, addr) = (r.u8() == true as u8, r.u8(), r.array::<ADDRESS_LEN>());
    let base = Settings {
        trainer: pinned.then_some((addr, kind)),
        ..Settings::DEFAULT
    };
    match magic {
        MAGIC_V2 if crc_matches(&record, RECORD_LEN - CRC_LEN) => base
            .with_rider_bytes(&record[RIDER_AT..RIDER_AT + RIDER_LEN])
            .map(|s| (seq, s)),
        MAGIC_V1 if crc_matches(&record, RIDER_AT) => Some((seq, base)),
        _ => None,
    }
}

fn newest() -> Option<(usize, u32, Settings)> {
    PAGES
        .iter()
        .enumerate()
        .filter_map(|(i, &p)| decode(p).map(|(seq, s)| (i, seq, s)))
        .max_by_key(|&(_, seq, _)| seq)
}

pub fn load() {
    let s = newest().map(|(_, _, s)| s).unwrap_or(Settings::DEFAULT);
    defmt::info!("settings: {}", s);
    CURRENT.lock(|c| c.set(s));
}

pub async fn save(flash: &SharedFlash, s: Settings) -> Result<(), nrf_mpsl::FlashError> {
    let (target, seq) = match newest() {
        Some((i, seq, _)) => (PAGES[1 - i], seq.wrapping_add(1)),
        None => (PAGES[0], 0),
    };
    let record = encode(&s, seq);
    let mut f = flash.lock().await;
    f.erase(target, target + PAGE_SIZE).await?;
    f.write(target, &record).await?;
    drop(f);
    CURRENT.lock(|c| c.set(s));
    defmt::info!("settings saved: {}", s);
    Ok(())
}
