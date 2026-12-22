//! The backup file: "OKBACKUP", u32 format (1), u64 creation time (Unix
//! seconds), 8-byte FICR device ID, u32 region count, per region u32 address,
//! u32 length, u32 CRC-32, then the regions' bytes in the same order, then a
//! CRC-32 of everything before it. Little-endian.
//!
//! A region at [`STOCK_FILE`], which is not an address on the chip, holds
//! Wahoo's firmware file as downloaded, so that a return to Wahoo's firmware
//! does not depend on Wahoo's server. Backups made before this was added do
//! not have it.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::crc::crc32;
use crate::layout::{FICR, UICR, WAHOO_CONFIG};
use crate::{u16_at, u32_at};

const MAGIC: &[u8; 8] = b"OKBACKUP";
const FORMAT: u32 = 1;
/// The region address under which Wahoo's firmware file is kept.
pub const STOCK_FILE: u32 = 0xF000_0000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Backup {
    pub created: u64,
    pub device_id: [u8; 8],
    pub regions: Vec<(u32, Vec<u8>)>,
}

impl Backup {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&FORMAT.to_le_bytes());
        out.extend_from_slice(&self.created.to_le_bytes());
        out.extend_from_slice(&self.device_id);
        out.extend_from_slice(&(self.regions.len() as u32).to_le_bytes());
        for (addr, data) in &self.regions {
            out.extend_from_slice(&addr.to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&crc32(data).to_le_bytes());
        }
        for (_, data) in &self.regions {
            out.extend_from_slice(data);
        }
        let crc = crc32(&out);
        out.extend_from_slice(&crc.to_le_bytes());
        out
    }

    pub fn decode(raw: &[u8]) -> Result<Self, String> {
        let bad = || "this is not an openclimb backup file, or it is damaged".to_string();
        if raw.len() < 36 || &raw[..8] != MAGIC {
            return Err(bad());
        }
        let (body, tail) = raw.split_at(raw.len() - 4);
        if crc32(body) != u32_at(tail, 0) {
            return Err(bad());
        }
        let format = u32_at(raw, 8);
        if format != FORMAT {
            return Err(format!("backup format {format} is not supported"));
        }
        let created = u64::from_le_bytes(raw[12..20].try_into().unwrap());
        let device_id: [u8; 8] = raw[20..28].try_into().unwrap();
        let n = u32_at(raw, 28) as usize;
        let mut at = 32 + 12 * n;
        if at > body.len() {
            return Err(bad());
        }
        let mut regions = Vec::with_capacity(n);
        for i in 0..n {
            let entry = 32 + 12 * i;
            let (addr, len, crc) = (
                u32_at(raw, entry),
                u32_at(raw, entry + 4) as usize,
                u32_at(raw, entry + 8),
            );
            let data = body.get(at..at + len).ok_or_else(bad)?;
            if crc32(data) != crc {
                return Err(format!("the backup region at {addr:#x} is damaged"));
            }
            regions.push((addr, data.to_vec()));
            at += len;
        }
        Ok(Self {
            created,
            device_id,
            regions,
        })
    }

    pub fn get(&self, addr: u32, len: u32) -> Option<&[u8]> {
        self.regions.iter().find_map(|(start, data)| {
            let end = *start as u64 + data.len() as u64;
            (*start <= addr && addr as u64 + len as u64 <= end)
                .then(|| &data[(addr - start) as usize..(addr - start + len) as usize])
        })
    }

    /// Wahoo's firmware file, if the backup has it.
    pub fn stock_file(&self) -> Option<&[u8]> {
        self.regions
            .iter()
            .find_map(|(addr, data)| (*addr == STOCK_FILE).then_some(data.as_slice()))
    }

    pub fn set_stock_file(&mut self, file: Vec<u8>) {
        self.regions.retain(|(addr, _)| *addr != STOCK_FILE);
        self.regions.push((STOCK_FILE, file));
    }

    pub fn require(&self, addr: u32, len: u32) -> Result<&[u8], String> {
        self.get(addr, len)
            .ok_or_else(|| format!("the backup does not cover {addr:#x}-{:#x}", addr + len - 1))
    }

    /// Wahoo's factory pot readings at the two calibrated ends of travel. An
    /// implausible pair means the configuration page in the backup is damaged
    /// or was overwritten before the backup was taken.
    pub fn pot_calibration(&self) -> Result<(u16, u16), String> {
        let d = self.require(WAHOO_CONFIG + 0x10, 4)?;
        let (lo, hi) = (u16_at(d, 0), u16_at(d, 2));
        if !(200..=3900).contains(&lo) || !(200..=3900).contains(&hi) || hi < lo.saturating_add(1000) {
            return Err(format!(
                "the factory calibration in this backup ({lo}–{hi}) is not plausible: Wahoo's \
                 configuration page was damaged before the backup was taken; use an earlier backup"
            ));
        }
        Ok((lo, hi))
    }

    /// A backup from fw/tools/backup.sh: flash.bin (512 KB), uicr.bin, ficr.bin.
    pub fn from_swd(created: u64, flash: Vec<u8>, uicr: Vec<u8>, ficr: Vec<u8>) -> Result<Self, String> {
        if flash.len() != crate::layout::FLASH_SIZE as usize || ficr.len() < 0x68 {
            return Err("flash.bin must be 512 KB and ficr.bin must hold the device ID".to_string());
        }
        let device_id = ficr[0x60..0x68].try_into().unwrap();
        Ok(Self {
            created,
            device_id,
            regions: alloc::vec![(0, flash), (UICR.0, uicr), (FICR.0, ficr)],
        })
    }
}
