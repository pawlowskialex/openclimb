//! Registers used directly: flash controller, watchdog, block protection.

use core::ptr::{read_volatile, write_volatile};

pub const PAGE: u32 = 0x1000;
pub const FLASH_END: u32 = 0x80000;

const NVMC_READY: *const u32 = 0x4001_E400 as _;
const NVMC_CONFIG: *mut u32 = 0x4001_E504 as _;
const NVMC_ERASEPAGE: *mut u32 = 0x4001_E508 as _;
const CONFIG_READ: u32 = 0;
const CONFIG_WRITE: u32 = 1;
const CONFIG_ERASE: u32 = 2;

const WDT_RUNSTATUS: *const u32 = 0x4001_0400 as _;
const WDT_RREN: *const u32 = 0x4001_0508 as _;
const WDT_RR0: *mut u32 = 0x4001_0600 as _;
const WDT_RELOAD: u32 = 0x6E52_4635;

const BPROT_CONFIG: [u32; 4] = [0x4000_0600, 0x4000_0604, 0x4000_0610, 0x4000_0614];

pub const GPREGRET: *mut u32 = 0x4000_051C as _;
/// Makes Wahoo's bootloader stay in its DFU mode after the next reset.
pub const GPREGRET_WAHOO_DFU: u32 = 0xB1;

pub const FICR_DEVICEID: u32 = 0x1000_0060;
pub const FICR_DEVICEADDR: u32 = 0x1000_00A4;
pub const UICR_NRFFW0: u32 = 0x1000_1014;
/// FWID field of the SoftDevice information structure.
pub const SD_FWID: u32 = 0x300C;
pub const S332_V2_0_0_FWID: u16 = 0x008E;

pub fn read_u32(addr: u32) -> u32 {
    unsafe { read_volatile(addr as *const u32) }
}

pub fn read_u16(addr: u32) -> u16 {
    unsafe { read_volatile(addr as *const u16) }
}

pub fn read_u8(addr: u32) -> u8 {
    unsafe { read_volatile(addr as *const u8) }
}

/// Wahoo's firmware may have started the watchdog (10 s); its settings survive
/// a soft reset and cannot be changed, so every enabled reload register is fed.
pub fn pet_watchdog() {
    unsafe {
        if read_volatile(WDT_RUNSTATUS) & 1 == 0 {
            return;
        }
        let enabled = read_volatile(WDT_RREN);
        for i in 0..8 {
            if enabled & (1 << i) != 0 {
                write_volatile(WDT_RR0.add(i), WDT_RELOAD);
            }
        }
    }
}

pub fn watchdog_running() -> bool {
    unsafe { read_volatile(WDT_RUNSTATUS) & 1 != 0 }
}

/// Whether block protection forbids writing the page at `addr`; it stays set
/// until the next reset.
pub fn page_protected(addr: u32) -> bool {
    let page = addr / PAGE;
    let reg = BPROT_CONFIG[(page / 32) as usize];
    read_u32(reg) & (1 << (page % 32)) != 0
}

fn nvmc_wait() {
    unsafe { while read_volatile(NVMC_READY) & 1 == 0 {} }
}

/// Direct flash access, only while the SoftDevice is disabled.
pub mod nvmc {
    use super::*;

    pub fn erase(addr: u32) {
        pet_watchdog();
        unsafe {
            write_volatile(NVMC_CONFIG, CONFIG_ERASE);
            nvmc_wait();
            write_volatile(NVMC_ERASEPAGE, addr);
            nvmc_wait();
            write_volatile(NVMC_CONFIG, CONFIG_READ);
            nvmc_wait();
        }
    }

    /// Writes `len` bytes from `src` (any address, flash or RAM) to `dst`,
    /// which must be erased and word aligned. A trailing partial word is
    /// padded with 0xFF.
    pub fn write(dst: u32, src: u32, len: u32) {
        unsafe {
            write_volatile(NVMC_CONFIG, CONFIG_WRITE);
            nvmc_wait();
            let mut off = 0;
            while off < len {
                let mut word = 0xFFFF_FFFFu32;
                for i in 0..4 {
                    if off + i < len {
                        let b = read_volatile((src + off + i) as *const u8) as u32;
                        word = (word & !(0xFF << (8 * i))) | (b << (8 * i));
                    }
                }
                if word != 0xFFFF_FFFF {
                    write_volatile((dst + off) as *mut u32, word);
                    nvmc_wait();
                }
                off += 4;
                if off % PAGE == 0 {
                    pet_watchdog();
                }
            }
            write_volatile(NVMC_CONFIG, CONFIG_READ);
            nvmc_wait();
        }
    }
}

pub fn crc32(addr: u32, len: u32) -> u32 {
    crc32_update(0, addr, len)
}

/// CRC-32 (IEEE 802.3, as in zlib) of memory, continuing from `crc`.
pub fn crc32_update(crc: u32, addr: u32, len: u32) -> u32 {
    let mut crc = !crc;
    for i in 0..len {
        crc ^= read_u8(addr + i) as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
        if i % PAGE == 0 {
            pet_watchdog();
        }
    }
    !crc
}

pub fn crc32_bytes(crc: u32, data: &[u8]) -> u32 {
    crc32_update(crc, data.as_ptr() as u32, data.len() as u32)
}

pub fn is_erased(addr: u32, len: u32) -> bool {
    (0..len / 4).all(|i| read_u32(addr + 4 * i) == 0xFFFF_FFFF)
}

pub fn reset() -> ! {
    cortex_m::peripheral::SCB::sys_reset()
}
