//! Putting Wahoo's firmware back from the owner's backup. The host stages the
//! MBR and SoftDevice (flash 0x0-0x28FFF) at the start of the update slot, and
//! Wahoo's bootloader with the MBR parameter page (0x79000-0x7DFFF) where they
//! belong, which is also inside the update slot. The commit then copies the
//! first part over this firmware from RAM and erases the settings pages, so
//! Wahoo's bootloader finds no valid application and waits in its DFU mode for
//! the host to install the rest (docs/bootstrap.md). A power cut during the
//! copy leaves nothing that boots.

use core::ptr::{read_volatile, write_volatile};

use embassy_time::{Duration, Instant, Timer};

use crate::behavior::{self, Event};
use crate::crc32;
use crate::drv8308::Drive;
use crate::motor;

/// The update slot, from memory.x.
const STAGE: u32 = 0x41000;
pub const BASE_LEN: u32 = 0x29000;
const WAHOO_BOOTLOADER: u32 = 0x79000;
pub const WAHOO_BOOTLOADER_LEN: u32 = 0x5000;
const CONFIG: u32 = 0x7E000;
const PAGE: u32 = 0x1000;
const SD_INFO_MAGIC_AT: u32 = 0x3004;
const SD_INFO_MAGIC: u32 = 0x51B1_E5DB;
/// Where the MBR looks for a bootloader.
const UICR_NRFFW0: u32 = 0x1000_1014;
const RAM: core::ops::RangeInclusive<u32> = 0x2000_0000..=0x2001_0000;

#[derive(Clone, Copy, PartialEq, Eq, defmt::Format)]
#[repr(u8)]
pub enum Error {
    BaseCrc = 0x11,
    BootloaderCrc = 0x12,
    Mbr = 0x13,
    SoftDevice = 0x14,
    Bootloader = 0x15,
    Uicr = 0x16,
    Moving = 0x17,
}

fn read(addr: u32) -> u32 {
    unsafe { read_volatile(addr as *const u32) }
}

fn crc(addr: u32, len: u32) -> u32 {
    let bytes = unsafe { core::slice::from_raw_parts(addr as *const u8, len as usize) };
    crc32::update(0, bytes)
}

fn vectors_in(table: u32, lo: u32, hi: u32) -> bool {
    let reset = read(table + 4);
    RAM.contains(&read(table)) && reset & 1 == 1 && (lo..hi).contains(&(reset & !1))
}

/// Stops the motor, then checks what was staged.
pub async fn prepare(base_crc: u32, bootloader_crc: u32) -> Result<(), Error> {
    behavior::send(Event::Stop);
    let deadline = Instant::now() + Duration::from_secs(2);
    while motor::status().is_some_and(|s| s.drive != Drive::Off) {
        if Instant::now() > deadline {
            return Err(Error::Moving);
        }
        Timer::after_millis(20).await;
    }
    if crc(STAGE, BASE_LEN) != base_crc {
        return Err(Error::BaseCrc);
    }
    if crc(WAHOO_BOOTLOADER, WAHOO_BOOTLOADER_LEN) != bootloader_crc {
        return Err(Error::BootloaderCrc);
    }
    if !vectors_in(STAGE, 0, PAGE) {
        return Err(Error::Mbr);
    }
    if read(STAGE + SD_INFO_MAGIC_AT) != SD_INFO_MAGIC {
        return Err(Error::SoftDevice);
    }
    if !vectors_in(WAHOO_BOOTLOADER, WAHOO_BOOTLOADER, WAHOO_BOOTLOADER + 0x4000) {
        return Err(Error::Bootloader);
    }
    if read(UICR_NRFFW0) != WAHOO_BOOTLOADER {
        return Err(Error::Uicr);
    }
    Ok(())
}

pub fn commit() -> ! {
    cortex_m::interrupt::disable();
    unsafe { copy_and_reset(STAGE, BASE_LEN) }
}

/// Runs from RAM because it overwrites this firmware; everything it uses has
/// to be inlined here.
#[inline(never)]
#[unsafe(link_section = ".data.restore")]
unsafe extern "C" fn copy_and_reset(src: u32, len: u32) -> ! {
    const NVMC_READY: *const u32 = 0x4001_E400 as _;
    const NVMC_CONFIG: *mut u32 = 0x4001_E504 as _;
    const NVMC_ERASEPAGE: *mut u32 = 0x4001_E508 as _;
    const WDT_RREN: *const u32 = 0x4001_0508 as _;
    const WDT_RR0: *mut u32 = 0x4001_0600 as _;
    const AIRCR: *mut u32 = 0xE000_ED0C_usize as _;

    macro_rules! wait {
        () => {
            while read_volatile(NVMC_READY) & 1 == 0 {}
        };
    }
    macro_rules! pet {
        () => {
            let enabled = read_volatile(WDT_RREN);
            let mut i = 0;
            while i < 8 {
                if enabled & (1 << i) != 0 {
                    write_volatile(WDT_RR0.add(i), 0x6E52_4635);
                }
                i += 1;
            }
        };
    }
    macro_rules! erase {
        ($addr:expr) => {
            pet!();
            write_volatile(NVMC_CONFIG, 2);
            wait!();
            write_volatile(NVMC_ERASEPAGE, $addr);
            wait!();
            write_volatile(NVMC_CONFIG, 0);
            wait!();
        };
    }

    unsafe {
        let mut page = 0;
        while page < len {
            erase!(page);
            write_volatile(NVMC_CONFIG, 1);
            wait!();
            let mut off = 0;
            while off < PAGE && page + off < len {
                let word = read_volatile((src + page + off) as *const u32);
                if word != 0xFFFF_FFFF {
                    write_volatile((page + off) as *mut u32, word);
                    wait!();
                }
                off += 4;
            }
            write_volatile(NVMC_CONFIG, 0);
            wait!();
            page += PAGE;
        }
        erase!(CONFIG);
        erase!(CONFIG + PAGE);
        write_volatile(AIRCR, 0x05FA_0004);
        loop {
            core::hint::spin_loop();
        }
    }
}
