//! Formats exchanged with the KICKR CLIMB: Wahoo's DFU, the bootstrap, the
//! openclimb control service, and the backup file. No I/O; `openclimb-link`
//! drives the conversations. Wire formats: docs/bootstrap.md and
//! docs/ble-control.md.

#![no_std]

extern crate alloc;

pub mod backup;
pub mod bootstrap;
pub mod crc;
pub mod layout;
pub mod openclimb;
pub mod wahoo;

fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn i16_at(b: &[u8], at: usize) -> i16 {
    i16::from_le_bytes([b[at], b[at + 1]])
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

#[cfg(test)]
mod tests;
