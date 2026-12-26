//! Settings kept in the two config pages at the top of flash. Each save goes
//! to the page not holding the newest record, so a power cut mid-save leaves
//! the previous settings intact. The trainer's fixed FTMS values are stored
//! behind the settings, in a record of their own.

use core::cell::Cell;

use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;

use core::ops::RangeInclusive;

use crate::ble::ftms;
use crate::crc32;
use crate::update::SharedFlash;
use crate::wire::{Reader, Writer};

/// Must match CONFIG in memory.x.
const PAGES: [u32; 2] = [0x7E000, 0x7F000];
const PAGE_SIZE: u32 = 0x1000;

/// A stored record: magic (u32), sequence number (u32), whether a trainer is
/// pinned (u8), its address type (u8) and address (6 bytes), then, from
/// version 2 on, the rider settings and padding. A CRC-32 of everything before
/// it ends the record. Firmware up to 0.6.0 reads only the first
/// [`RIDER_LEN_SHORT`] bytes of the rider settings, so what came later is
/// added behind them.
const MAGIC_V1: u32 = 0x6f6b_6b01;
const MAGIC_V2: u32 = 0x6f6b_6b02;
const RECORD_LEN: usize = 44;
const CRC_LEN: usize = 4;
/// Where the rider settings start, which is also where a version 1 record's
/// CRC is.
const RIDER_AT: usize = 16;
const ADDRESS_LEN: usize = 6;
const ERASED: u8 = 0xFF;

/// The trainer's values follow the settings record in the same page: magic
/// (u32), feature (8 bytes), power range (6), resistance range (6), CRC-32 of
/// those. Firmware 0.6.0 reads only the settings record.
const TRAINER_VALUES_AT: usize = 48;
const TRAINER_VALUES_MAGIC: u32 = 0x6f6b_7401;
const TRAINER_VALUES_LEN: usize = 28;
const PAGE_RECORDS_LEN: usize = TRAINER_VALUES_AT + TRAINER_VALUES_LEN;

/// The rider settings as exchanged with the web page; layout in
/// docs/ble-control.md.
pub const RIDER_LEN: usize = 22;
/// Without the two intensities at the end, which then both come from byte 1.
const RIDER_LEN_SHORT: usize = 18;
/// The two intensities in a record that firmware up to 0.6.0 wrote.
const NO_INTENSITIES: (u16, u16) = (0xFFFF, 0xFFFF);
const RIDER_FORMAT: u8 = 2;
/// The format of firmware 0.2.x, which had no LED brightness.
const RIDER_FORMAT_NO_LED: u8 = 1;

/// What a write of the rider settings may contain.
mod limits {
    use core::ops::RangeInclusive;

    pub const INTENSITY: RangeInclusive<u16> = 10..=300;
    pub const DESCENT_INTENSITY: RangeInclusive<u16> = 10..=500;
    /// The most that byte 1 holds, which is all firmware up to 0.6.0 accepts.
    pub const INTENSITY_SHORT_MAX: u16 = 150;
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
    /// Share of the app's grade applied to the mast on climbs, percent.
    pub intensity: u16,
    /// The same for descents. Some apps send less of a descent than of a climb.
    pub descent_intensity: u16,
    /// Highest drive level, percent.
    pub speed: u8,
    /// Ripples in the app's grade smaller than this do not move the mast, 0.01 %.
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
        descent_intensity: 100,
        speed: 100,
        deadband: 25,
        auto_level_s: 20,
        led_brightness: 100,
        max_grade: 2000,
        min_grade: -1000,
        cal: Calibration::DEFAULT,
    };

    /// The rider and calibration settings as exchanged with the web page.
    pub fn rider_bytes(&self) -> [u8; RIDER_LEN] {
        let mut b = [0u8; RIDER_LEN];
        Writer::new(&mut b)
            .u8(RIDER_FORMAT)
            .u8(self.intensity.min(limits::INTENSITY_SHORT_MAX) as u8)
            .u8(self.speed)
            .u8(self.deadband)
            .u8(self.auto_level_s)
            .u8(self.led_brightness)
            .i16(self.max_grade)
            .i16(self.min_grade)
            .u16(self.cal.wheelbase_mm)
            .u16(self.cal.level)
            .u16(self.cal.pot_min)
            .u16(self.cal.pot_max)
            .u16(self.intensity)
            .u16(self.descent_intensity);
        b
    }

    /// Applies rider settings from the web page, rejecting implausible values.
    pub fn with_rider_bytes(&self, b: &[u8]) -> Option<Self> {
        if b.len() < RIDER_LEN_SHORT {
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
        // A client that knows only byte 1 sends back what it read there; the
        // intensities it could not see then stay as they are.
        let short = intensity as u16;
        let both = if short == self.intensity.min(limits::INTENSITY_SHORT_MAX) {
            (self.intensity, self.descent_intensity)
        } else {
            (short, short)
        };
        let (intensity, descent_intensity) = if b.len() >= RIDER_LEN {
            Some((r.u16(), r.u16()))
                .filter(|&i| i != NO_INTENSITIES)
                .unwrap_or(both)
        } else {
            both
        };
        let s = Self {
            trainer: self.trainer,
            intensity,
            descent_intensity,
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
            && limits::DESCENT_INTENSITY.contains(&s.descent_intensity)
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

/// What the trainer says it can do, as last read from it. Apps read these
/// from the Climb when they connect, which is before the Climb has connected
/// to the trainer.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct TrainerValues {
    pub feature: [u8; 8],
    pub power_range: [u8; 6],
    pub resistance_range: [u8; 6],
}

impl TrainerValues {
    pub const DEFAULT: Self = Self {
        feature: ftms::DEFAULT_FEATURE,
        power_range: ftms::DEFAULT_POWER_RANGE,
        resistance_range: ftms::DEFAULT_RESISTANCE_RANGE,
    };

    /// Puts the values into the characteristics apps read.
    pub fn serve(&self, server: &ftms::Server<'_>) {
        let f = &server.ftms;
        let _ = server.set(&f.feature, &self.feature);
        let _ = server.set(&f.power_range, &self.power_range);
        let _ = server.set(&f.resistance_range, &self.resistance_range);
    }

    fn encode(&self) -> [u8; TRAINER_VALUES_LEN] {
        let mut r = [0; TRAINER_VALUES_LEN];
        Writer::new(&mut r)
            .u32(TRAINER_VALUES_MAGIC)
            .bytes(&self.feature)
            .bytes(&self.power_range)
            .bytes(&self.resistance_range);
        let (body, crc) = r.split_at_mut(TRAINER_VALUES_LEN - CRC_LEN);
        crc.copy_from_slice(&crc32::update(0, body).to_le_bytes());
        r
    }

    fn decode(page: u32) -> Option<Self> {
        // Safety: the config pages are always-readable internal flash.
        let record: [u8; TRAINER_VALUES_LEN] =
            unsafe { core::ptr::read_volatile((page as usize + TRAINER_VALUES_AT) as *const _) };
        let mut r = Reader::new(&record);
        if r.u32() != TRAINER_VALUES_MAGIC || !crc_matches(&record, TRAINER_VALUES_LEN - CRC_LEN) {
            return None;
        }
        Some(Self {
            feature: r.array(),
            power_range: r.array(),
            resistance_range: r.array(),
        })
    }
}

pub static CURRENT: Mutex<CriticalSectionRawMutex, Cell<Settings>> = Mutex::new(Cell::new(Settings::DEFAULT));
static TRAINER_VALUES: Mutex<CriticalSectionRawMutex, Cell<TrainerValues>> =
    Mutex::new(Cell::new(TrainerValues::DEFAULT));

pub fn trainer_values() -> TrainerValues {
    TRAINER_VALUES.lock(|c| c.get())
}

/// Returns whether the values changed; the caller then has them saved.
pub fn set_trainer_values(v: TrainerValues) -> bool {
    TRAINER_VALUES.lock(|c| c.replace(v) != v)
}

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
    let newest = newest();
    let s = newest.map(|(_, _, s)| s).unwrap_or(Settings::DEFAULT);
    defmt::info!("settings: {}", s);
    CURRENT.lock(|c| c.set(s));
    if let Some(v) = newest.and_then(|(i, _, _)| TrainerValues::decode(PAGES[i])) {
        TRAINER_VALUES.lock(|c| c.set(v));
    }
}

pub async fn save(flash: &SharedFlash, s: Settings) -> Result<(), nrf_mpsl::FlashError> {
    store(flash, Some(s)).await
}

/// Stores the settings in use again, with the trainer's values as they are now.
pub async fn save_trainer_values(flash: &SharedFlash) -> Result<(), nrf_mpsl::FlashError> {
    store(flash, None).await
}

async fn store(flash: &SharedFlash, s: Option<Settings>) -> Result<(), nrf_mpsl::FlashError> {
    // The page to write and the settings in use are read with the flash held,
    // so that a save waiting for another cannot write over it with older values.
    let mut f = flash.lock().await;
    let s = s.unwrap_or_else(get);
    let (target, seq) = match newest() {
        Some((i, seq, _)) => (PAGES[1 - i], seq.wrapping_add(1)),
        None => (PAGES[0], 0),
    };
    let mut records = [ERASED; PAGE_RECORDS_LEN];
    records[..RECORD_LEN].copy_from_slice(&encode(&s, seq));
    records[TRAINER_VALUES_AT..].copy_from_slice(&trainer_values().encode());
    f.erase(target, target + PAGE_SIZE).await?;
    f.write(target, &records).await?;
    CURRENT.lock(|c| c.set(s));
    drop(f);
    defmt::info!("settings saved: {}", s);
    Ok(())
}
