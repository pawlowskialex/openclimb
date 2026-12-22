//! The bootstrap's service (docs/bootstrap.md).

use alloc::vec::Vec;

use crate::{u16_at, u32_at};

const fn ok(short: u16) -> u128 {
    0x6f6b_0000_5d3c_4a8e_9b1f_2c7e_4d6a_8b90 | ((short as u128) << 96)
}

pub const SERVICE: u128 = ok(0x0100);
pub const CONTROL: u128 = ok(0x0101);
pub const DATA: u128 = ok(0x0102);
pub const READOUT: u128 = ok(0x0103);
pub const INFO: u128 = ok(0x0104);
pub const NAME: &str = "openclimb setup";

pub mod cmd {
    pub const READ: u8 = 0x02;
    pub const CRC: u8 = 0x03;
    pub const WRITE_BEGIN: u8 = 0x05;
    pub const WRITE_END: u8 = 0x06;
    pub const INSTALL: u8 = 0x07;
    pub const REBOOT_TO_WAHOO_DFU: u8 = 0x08;
    pub const RESPONSE: u8 = 0x80;
}

/// A readout notification with this bit in its address stands for an erased page.
pub const ERASED_FLAG: u32 = 1 << 31;

#[derive(Clone, Debug)]
pub struct Info {
    pub version: [u8; 3],
    pub mtu: u16,
    pub last_install: u8,
    pub device_id: [u8; 8],
    pub image_start: u32,
    pub image_end: u32,
    pub record: u32,
    pub bl_stage: u32,
    pub tail_stage: u32,
    pub app_head: u32,
    pub head_max: u32,
    pub app_max: u32,
    pub bl_max: u32,
    pub uicr_bootloader: u32,
    pub softdevice: u32,
    /// From bootstrap 0.1.2 on: what happened before this connection.
    pub diag: Option<Diag>,
}

#[derive(Clone, Debug)]
pub struct Diag {
    pub boots: u32,
    /// POWER.RESETREAS at the bootstrap's start-up.
    pub resetreas: u32,
    /// HCI reason of the last disconnection (0x08 supervision timeout, 0x13 the
    /// host disconnected, 0x22 LL response timeout, 0x3E connection failed to be established).
    pub last_disconnect: u32,
    /// 0 none, 1 hard fault (pc, lr), 2 SoftDevice fault (id, pc, info), 3 panic (line).
    pub fault: u32,
    pub fault_args: [u32; 3],
}

impl Info {
    pub fn decode(d: &[u8]) -> Option<Self> {
        if d.len() < 60 {
            return None;
        }
        let w = |i: usize| u32_at(d, 16 + 4 * i);
        Some(Self {
            version: [d[1], d[2], d[3]],
            mtu: u16_at(d, 4),
            last_install: d[6],
            device_id: d[8..16].try_into().unwrap(),
            image_start: w(0),
            image_end: w(1),
            record: w(2),
            bl_stage: w(3),
            tail_stage: w(4),
            app_head: w(5),
            head_max: w(6),
            app_max: w(7),
            bl_max: w(8),
            uicr_bootloader: w(9),
            softdevice: w(10),
            diag: (d.len() >= 88).then(|| Diag {
                boots: w(11),
                resetreas: w(12),
                last_disconnect: w(13),
                fault: w(14),
                fault_args: [w(15), w(16), w(17)],
            }),
        })
    }

    /// Bytes per data write: what fits in one ATT write at the negotiated MTU.
    pub fn chunk(&self) -> usize {
        (self.mtu as usize).saturating_sub(3).clamp(20, 244)
    }
}

pub fn read(addr: u32, len: u32) -> Vec<u8> {
    with_two(cmd::READ, addr, len)
}

pub fn crc(addr: u32, len: u32) -> Vec<u8> {
    with_two(cmd::CRC, addr, len)
}

pub fn write_begin(addr: u32, len: u32) -> Vec<u8> {
    with_two(cmd::WRITE_BEGIN, addr, len)
}

pub fn write_end(crc: u32) -> Vec<u8> {
    let mut v = alloc::vec![cmd::WRITE_END];
    v.extend_from_slice(&crc.to_le_bytes());
    v
}

pub fn install(bl_len: u32, bl_crc: u32, app_len: u32, app_crc: u32) -> Vec<u8> {
    let mut v = alloc::vec![cmd::INSTALL];
    for w in [bl_len, bl_crc, app_len, app_crc] {
        v.extend_from_slice(&w.to_le_bytes());
    }
    v
}

fn with_two(op: u8, a: u32, b: u32) -> Vec<u8> {
    let mut v = alloc::vec![op];
    v.extend_from_slice(&a.to_le_bytes());
    v.extend_from_slice(&b.to_le_bytes());
    v
}

/// One readout notification: where it belongs, and its bytes, or None for an
/// erased stretch of the given length.
pub fn readout(n: &[u8]) -> Option<(u32, Result<&[u8], u32>)> {
    let at = u32_at(n, 0);
    if at & ERASED_FLAG != 0 {
        Some((at & !ERASED_FLAG, Err(u16_at(n, 4) as u32)))
    } else {
        Some((at, Ok(n.get(4..)?)))
    }
}

/// Status of a response, and its payload.
pub fn response(op: u8, r: &[u8]) -> Result<&[u8], alloc::string::String> {
    match r {
        [code, 0, rest @ ..] if *code == cmd::RESPONSE | op => Ok(rest),
        [code, status, rest @ ..] if *code == cmd::RESPONSE | op => Err(alloc::format!(
            "the bootstrap refused command {op:#x} (status {status}, {rest:02x?})"
        )),
        _ => Err(alloc::format!("unexpected answer {r:02x?} from the bootstrap")),
    }
}
