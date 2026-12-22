//! Replacing Wahoo's flash layout with openclimb's.
//!
//! The openclimb bootloader and application are first staged where they do
//! not disturb the chain that boots this bootstrap (MBR, SoftDevice, Wahoo's
//! bootloader and its settings): the bootloader and the last part of the
//! application just above this image, the rest of the application at its
//! place in openclimb's update slot. An install request then stores a record
//! and resets. On the next boot, before the SoftDevice is enabled, the record
//! is checked and the layout switched: the application's last part goes over
//! Wahoo's configuration and bootloader, the openclimb bootloader over the MBR, and the
//! bootloader state asks for the update slot to be swapped in. A power cut
//! between the first erase and the state write leaves nothing that boots.

use crate::hw::{self, PAGE, nvmc};

/// Where Wahoo's bootloader starts this image.
pub const IMAGE_START: u32 = 0x29000;

/// openclimb's layout, from fw/bootloader/memory.x.
const OK_BOOTLOADER: u32 = 0x0;
pub const BL_MAX: u32 = 0x4000;
const OK_STATE: u32 = 0x4000;
const OK_ACTIVE: u32 = 0x5000;
pub const APP_MAX: u32 = 240 * 1024;
pub const APP_HEAD: u32 = 0x41000;
const OK_DFU_END: u32 = 0x7E000;
const OK_CONFIG: u32 = 0x7E000;
/// embassy-boot's state word asking for the update slot to be swapped in.
const SWAP_MAGIC: u32 = 0xF0F0_F0F0;

pub const WAHOO_BOOTLOADER: u32 = 0x79000;
/// Wahoo's configuration (factory calibration) and the page after it. A backup
/// may be retaken after staging failed part-way, so staging must not reach them.
const WAHOO_CONFIG: u32 = 0x77000;
/// The application up to here is staged in place; the rest goes over Wahoo's
/// configuration and bootloader only during the switch.
pub const HEAD_MAX: u32 = WAHOO_CONFIG - APP_HEAD;
const TAIL_DEST: u32 = APP_HEAD + HEAD_MAX;
const TAIL_MAX: u32 = APP_MAX - HEAD_MAX;
/// Wahoo's application settings page (product data); writable for restores.
const WAHOO_APP_SETTINGS: u32 = 0x7F000;

const RAM: core::ops::RangeInclusive<u32> = 0x2000_0000..=0x2001_0000;

const MAGIC: u32 = 0x4E49_4B4F;
const RECORD_WORDS: usize = 6;

unsafe extern "C" {
    static __sidata: u32;
    static __sdata: u32;
    static __edata: u32;
}

/// The first page after this image.
pub fn image_end() -> u32 {
    let (lma, start, end) = (
        &raw const __sidata as u32,
        &raw const __sdata as u32,
        &raw const __edata as u32,
    );
    (lma + (end - start) + PAGE - 1) & !(PAGE - 1)
}

pub fn record_page() -> u32 {
    image_end()
}

pub fn bl_stage() -> u32 {
    record_page() + PAGE
}

pub fn tail_stage() -> u32 {
    bl_stage() + BL_MAX
}

/// Pages the host may erase and write: the staging areas and openclimb's
/// update slot up to Wahoo's bootloader, and Wahoo's application settings.
pub fn writable(addr: u32, len: u32) -> bool {
    let Some(end) = addr.checked_add(len) else { return false };
    let inside = |lo: u32, hi: u32| addr >= lo && end <= hi;
    inside(bl_stage(), WAHOO_BOOTLOADER) || inside(WAHOO_APP_SETTINGS, hw::FLASH_END)
}

#[derive(Clone, Copy, PartialEq, Eq, defmt::Format)]
#[repr(u8)]
pub enum Error {
    Size = 1,
    BootloaderCrc = 2,
    AppCrc = 3,
    BootloaderVectors = 4,
    AppVectors = 5,
    Protected = 6,
    Layout = 7,
}

#[derive(Clone, Copy)]
pub struct Request {
    pub bl_len: u32,
    pub bl_crc: u32,
    pub app_len: u32,
    pub app_crc: u32,
}

impl Request {
    fn words(&self) -> [u32; RECORD_WORDS] {
        let mut w = [MAGIC, self.bl_len, self.bl_crc, self.app_len, self.app_crc, 0];
        w[5] = hw::crc32_bytes(0, as_bytes(&w[..5]));
        w
    }

    fn head_len(&self) -> u32 {
        self.app_len.min(HEAD_MAX)
    }

    fn tail_len(&self) -> u32 {
        self.app_len - self.head_len()
    }

    /// Everything that can be known before anything is overwritten.
    pub fn check(&self) -> Result<(), Error> {
        if !(8..=BL_MAX).contains(&self.bl_len) || !(8..=APP_MAX).contains(&self.app_len) {
            return Err(Error::Size);
        }
        if tail_stage() + TAIL_MAX > APP_HEAD {
            return Err(Error::Layout);
        }
        if hw::crc32(bl_stage(), self.bl_len) != self.bl_crc {
            return Err(Error::BootloaderCrc);
        }
        let head = hw::crc32(APP_HEAD, self.head_len());
        if hw::crc32_update(head, tail_stage(), self.tail_len()) != self.app_crc {
            return Err(Error::AppCrc);
        }
        if !vectors_ok(bl_stage(), OK_BOOTLOADER, self.bl_len) {
            return Err(Error::BootloaderVectors);
        }
        if !vectors_ok(APP_HEAD, OK_ACTIVE, self.app_len) {
            return Err(Error::AppVectors);
        }
        Ok(())
    }

    /// Whether the switched layout holds the requested images.
    fn installed(&self) -> bool {
        let head = hw::crc32(APP_HEAD, self.head_len());
        hw::crc32(OK_BOOTLOADER, self.bl_len) == self.bl_crc
            && hw::crc32_update(head, TAIL_DEST, self.tail_len()) == self.app_crc
            && hw::read_u32(OK_STATE) == SWAP_MAGIC
    }
}

fn as_bytes(words: &[u32]) -> &[u8] {
    unsafe { core::slice::from_raw_parts(words.as_ptr() as *const u8, words.len() * 4) }
}

/// A vector table whose stack pointer is in RAM and whose reset handler lies
/// in the image once it is at `base`.
fn vectors_ok(table: u32, base: u32, len: u32) -> bool {
    let sp = hw::read_u32(table);
    let reset = hw::read_u32(table + 4);
    RAM.contains(&sp) && reset & 1 == 1 && (base..base + len).contains(&(reset & !1))
}

/// The record word buffer for the SoftDevice flash write, which must outlive the call.
pub fn record_words(r: &Request) -> [u32; RECORD_WORDS] {
    r.words()
}

pub fn pending() -> Option<Request> {
    let at = record_page();
    let w: [u32; RECORD_WORDS] = core::array::from_fn(|i| hw::read_u32(at + 4 * i as u32));
    let r = Request {
        bl_len: w[1],
        bl_crc: w[2],
        app_len: w[3],
        app_crc: w[4],
    };
    (w[0] == MAGIC && r.words()[5] == w[5]).then_some(r)
}

/// Switches the layout. Runs right after reset with the SoftDevice never
/// enabled; returns only if a check fails, after dropping the record.
pub fn commit(r: Request) -> Error {
    cortex_m::interrupt::disable();
    // Faults must not go through the MBR, whose page is about to be erased.
    unsafe { (*cortex_m::peripheral::SCB::PTR).vtor.write(IMAGE_START) };

    let protected = [OK_BOOTLOADER, OK_STATE, TAIL_DEST, WAHOO_BOOTLOADER, OK_CONFIG]
        .iter()
        .flat_map(|&p| (p..p + 5 * PAGE).step_by(PAGE as usize))
        .any(|p| p < hw::FLASH_END && hw::page_protected(p));
    let check = if protected { Err(Error::Protected) } else { r.check() };
    if let Err(e) = check {
        nvmc::erase(record_page());
        unsafe { cortex_m::interrupt::enable() };
        return e;
    }

    let swap = [SWAP_MAGIC];
    for _ in 0..3 {
        for p in (TAIL_DEST..OK_DFU_END).step_by(PAGE as usize) {
            nvmc::erase(p);
        }
        nvmc::write(TAIL_DEST, tail_stage(), r.tail_len());
        for p in (OK_BOOTLOADER..OK_ACTIVE).step_by(PAGE as usize) {
            nvmc::erase(p);
        }
        nvmc::write(OK_BOOTLOADER, bl_stage(), r.bl_len);
        nvmc::write(OK_STATE, swap.as_ptr() as u32, 4);
        nvmc::erase(OK_CONFIG);
        nvmc::erase(OK_CONFIG + PAGE);
        if r.installed() {
            break;
        }
    }
    hw::reset()
}
