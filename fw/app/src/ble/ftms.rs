//! Fitness Machine Service (0x1826) as the Climb presents it to apps, and the
//! pieces of the FTMS wire format the proxy needs to understand.

use heapless::Vec;
use trouble_host::prelude::*;

pub const SERVICE: u16 = 0x1826;
pub const FEATURE: u16 = 0x2ACC;
pub const INDOOR_BIKE_DATA: u16 = 0x2AD2;
pub const TRAINING_STATUS: u16 = 0x2AD3;
pub const RESISTANCE_RANGE: u16 = 0x2AD6;
pub const POWER_RANGE: u16 = 0x2AD8;
pub const CONTROL_POINT: u16 = 0x2AD9;
pub const MACHINE_STATUS: u16 = 0x2ADA;

/// Bits of the Fitness Machine Feature characteristic's two fields.
mod feature {
    pub const CADENCE: u32 = 1 << 1;
    pub const POWER_MEASUREMENT: u32 = 1 << 14;
    pub const TARGET_POWER: u32 = 1 << 3;
    pub const TARGET_BIKE_SIMULATION: u32 = 1 << 13;
}

const fn features(machine: u32, target_settings: u32) -> [u8; 8] {
    let (m, t) = (machine.to_le_bytes(), target_settings.to_le_bytes());
    [m[0], m[1], m[2], m[3], t[0], t[1], t[2], t[3]]
}

/// A supported range characteristic: minimum, maximum and smallest step.
const fn range(min: i16, max: i16, step: u16) -> [u8; 6] {
    let (min, max, step) = (min.to_le_bytes(), max.to_le_bytes(), step.to_le_bytes());
    [min[0], min[1], max[0], max[1], step[0], step[1]]
}

/// Values served while no trainer is connected.
pub const DEFAULT_FEATURE: [u8; 8] = features(
    feature::CADENCE | feature::POWER_MEASUREMENT,
    feature::TARGET_POWER | feature::TARGET_BIKE_SIMULATION,
);
/// Watts.
pub const DEFAULT_POWER_RANGE: [u8; 6] = range(0, 2000, 1);
/// Tenths of the unitless resistance level.
pub const DEFAULT_RESISTANCE_RANGE: [u8; 6] = range(0, 1000, 10);

pub type Value = Vec<u8, 64>;

#[gatt_server(connections_max = 2)]
pub struct Server {
    pub ftms: FtmsService,
    pub control: super::control::ControlService,
    pub info: super::control::DeviceInfo,
}

#[gatt_service(uuid = "1826")]
pub struct FtmsService {
    #[characteristic(uuid = "2acc", read, value = DEFAULT_FEATURE)]
    pub feature: [u8; 8],
    #[characteristic(uuid = "2ad2", notify)]
    pub indoor_bike_data: Value,
    #[characteristic(uuid = "2ad3", read, notify)]
    pub training_status: Value,
    #[characteristic(uuid = "2ad6", read, value = DEFAULT_RESISTANCE_RANGE)]
    pub resistance_range: [u8; 6],
    #[characteristic(uuid = "2ad8", read, value = DEFAULT_POWER_RANGE)]
    pub power_range: [u8; 6],
    #[characteristic(uuid = "2ad9", write, indicate)]
    pub control_point: Value,
    #[characteristic(uuid = "2ada", notify)]
    pub machine_status: Value,
}

pub mod op {
    pub const REQUEST_CONTROL: u8 = 0x00;
    pub const RESET: u8 = 0x01;
    pub const SET_TARGET_SPEED: u8 = 0x02;
    pub const SET_TARGET_POWER: u8 = 0x05;
    pub const START_OR_RESUME: u8 = 0x07;
    pub const STOP_OR_PAUSE: u8 = 0x08;
    pub const SET_INDOOR_BIKE_SIMULATION: u8 = 0x11;
    pub const RESPONSE: u8 = 0x80;
}

pub mod result {
    pub const SUCCESS: u8 = 0x01;
    pub const NOT_SUPPORTED: u8 = 0x02;
    pub const INVALID_PARAMETER: u8 = 0x03;
    pub const FAILED: u8 = 0x04;
}

/// Grade in hundredths of a percent from a Set Indoor Bike Simulation
/// Parameters write: op, wind speed (s16), grade (s16), Crr (u8), Cw (u8).
pub fn simulation_grade(cp: &[u8]) -> Option<i16> {
    match cp {
        [op::SET_INDOOR_BIKE_SIMULATION, _, _, lo, hi, ..] => Some(i16::from_le_bytes([*lo, *hi])),
        _ => None,
    }
}

/// The longest control point write that sets a target: the simulation
/// parameters.
pub const TARGET_MAX: usize = 7;
pub type Target = Vec<u8, TARGET_MAX>;

/// A control point write that sets what the trainer aims for: target speed,
/// inclination, resistance or power, or the simulation parameters.
pub fn target(cp: &[u8]) -> Option<Target> {
    match *cp.first()? {
        op::SET_TARGET_SPEED..=op::SET_TARGET_POWER | op::SET_INDOOR_BIKE_SIMULATION => Target::from_slice(cp).ok(),
        _ => None,
    }
}

pub fn response(request_op: u8, result: u8) -> [u8; 3] {
    [op::RESPONSE, request_op, result]
}

/// The answer the Climb gives itself when no trainer is connected.
pub fn local_response(cp: &[u8]) -> [u8; 3] {
    let Some(&opcode) = cp.first() else {
        return response(0, result::INVALID_PARAMETER);
    };
    let result = match opcode {
        op::REQUEST_CONTROL | op::RESET | op::START_OR_RESUME | op::STOP_OR_PAUSE => result::SUCCESS,
        op::SET_INDOOR_BIKE_SIMULATION if cp.len() >= 7 => result::SUCCESS,
        op::SET_INDOOR_BIKE_SIMULATION => result::INVALID_PARAMETER,
        // Kept and sent to the trainer once it is connected.
        op::SET_TARGET_SPEED..=op::SET_TARGET_POWER => result::SUCCESS,
        _ => result::NOT_SUPPORTED,
    };
    response(opcode, result)
}

/// Flags of an Indoor Bike Data notification that decide where the cadence is.
mod bike_data_flag {
    /// Clear when the instantaneous speed field is present.
    pub const MORE_DATA: u16 = 1 << 0;
    pub const AVERAGE_SPEED: u16 = 1 << 1;
    pub const CADENCE: u16 = 1 << 2;
}

/// Instantaneous cadence (0.5 rpm) from an Indoor Bike Data notification.
pub fn cadence(ibd: &[u8]) -> Option<u16> {
    const FLAGS_LEN: usize = 2;
    const SPEED_LEN: usize = 2;
    let flags = u16::from_le_bytes([*ibd.first()?, *ibd.get(1)?]);
    if flags & bike_data_flag::CADENCE == 0 {
        return None;
    }
    let mut at = FLAGS_LEN;
    if flags & bike_data_flag::MORE_DATA == 0 {
        at += SPEED_LEN;
    }
    if flags & bike_data_flag::AVERAGE_SPEED != 0 {
        at += SPEED_LEN;
    }
    Some(u16::from_le_bytes([*ibd.get(at)?, *ibd.get(at + 1)?]))
}

/// Types of the structures in advertising data.
mod ad_type {
    pub const UUIDS_16_INCOMPLETE: u8 = 0x02;
    pub const UUIDS_16_COMPLETE: u8 = 0x03;
    pub const SHORTENED_NAME: u8 = 0x08;
    pub const COMPLETE_NAME: u8 = 0x09;
}

/// The (type, body) of each structure in advertising or scan response data,
/// up to the first malformed one.
fn ad_structures(data: &[u8]) -> impl Iterator<Item = (u8, &[u8])> {
    let mut rest = data;
    core::iter::from_fn(move || {
        let [len, kind, tail @ ..] = rest else { return None };
        let body_len = (*len as usize).checked_sub(1).filter(|&n| n <= tail.len())?;
        let (body, next) = tail.split_at(body_len);
        rest = next;
        Some((*kind, body))
    })
}

/// The complete or shortened local name in advertising or scan response data.
pub fn local_name(data: &[u8]) -> Option<&[u8]> {
    ad_structures(data)
        .find(|(kind, _)| matches!(*kind, ad_type::SHORTENED_NAME | ad_type::COMPLETE_NAME))
        .map(|(_, body)| body)
}

/// Whether advertising data lists the FTMS service in a 16-bit UUID list.
pub fn advertises_ftms(data: &[u8]) -> bool {
    ad_structures(data)
        .filter(|(kind, _)| matches!(*kind, ad_type::UUIDS_16_INCOMPLETE | ad_type::UUIDS_16_COMPLETE))
        .any(|(_, uuids)| uuids.as_chunks::<2>().0.contains(&SERVICE.to_le_bytes()))
}
