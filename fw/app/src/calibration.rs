//! Mapping between grade and the raw 12-bit pot reading, the same model as
//! Wahoo's firmware 1.0.4: the pot is linear in mast height between the two
//! calibrated ends, and grade is linear in height for a given wheelbase.

use crate::settings::Calibration;

/// Mast heights Wahoo assigns to the calibrated ends of travel, mm.
const HEIGHT_MIN: f32 = 238.4;
const HEIGHT_MAX: f32 = 535.2;
/// Wahoo's height correction factor.
const K: f32 = 0.996;

/// Readings outside this range mean the pot is disconnected or shorted.
pub const POT_VALID_MIN: u16 = 150;
pub const POT_VALID_MAX: u16 = 3950;

/// On the development unit the mechanical stops sit this far outside the
/// calibrated ends, as a fraction of the calibrated span.
pub const STOP_MARGIN_LOW: f32 = 0.0356;
pub const STOP_MARGIN_HIGH: f32 = 0.0370;

fn height(cal: &Calibration, pot: u16) -> f32 {
    let span = (cal.pot_max - cal.pot_min) as f32;
    HEIGHT_MIN + (pot as f32 - cal.pot_min as f32) * (HEIGHT_MAX - HEIGHT_MIN) / span
}

fn pot_for_height(cal: &Calibration, h: f32) -> f32 {
    let span = (cal.pot_max - cal.pot_min) as f32;
    cal.pot_min as f32 + (h - HEIGHT_MIN) * span / (HEIGHT_MAX - HEIGHT_MIN)
}

/// Grade in 0.01 % at a pot reading.
pub fn pot_to_grade(cal: &Calibration, pot: u16) -> i16 {
    let g = (height(cal, pot) * K - cal.level as f32 / 10.0) * 10_000.0 / cal.wheelbase_mm as f32;
    g as i16
}

/// The pot reading for a grade, limited to the calibrated travel.
pub fn grade_to_pot(cal: &Calibration, grade: i16) -> u16 {
    let h = (cal.level as f32 / 10.0 + grade as f32 * cal.wheelbase_mm as f32 / 10_000.0) / K;
    let p = pot_for_height(cal, h.clamp(HEIGHT_MIN, HEIGHT_MAX));
    (p + 0.5) as u16
}

/// The level height (0.1 mm) that makes the current pot reading 0 %.
pub fn level_at(cal: &Calibration, pot: u16) -> u16 {
    (height(cal, pot) * K * 10.0 + 0.5) as u16
}

/// Calibrated ends derived from the two mechanical stops found by a sweep.
pub fn from_stops(cal: &Calibration, low: u16, high: u16) -> Calibration {
    let stops = (high - low) as f32;
    let span = stops / (1.0 + STOP_MARGIN_LOW + STOP_MARGIN_HIGH);
    let pot_min = (low as f32 + span * STOP_MARGIN_LOW + 0.5) as u16;
    Calibration {
        pot_min,
        pot_max: pot_min + (span + 0.5) as u16,
        ..*cal
    }
}
