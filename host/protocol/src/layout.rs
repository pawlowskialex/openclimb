//! Flash addresses on the Climb's nRF52832; the table in docs/bootstrap.md.

pub const FLASH_SIZE: u32 = 0x80000;
pub const PAGE: u32 = 0x1000;
pub const UICR: (u32, u32) = (0x1000_1000, 0x400);
pub const FICR: (u32, u32) = (0x1000_0000, 0x400);

/// MBR and S332 SoftDevice.
pub const BASE: (u32, u32) = (0x0, 0x29000);
/// Wahoo's bootloader and the MBR parameter page.
pub const WAHOO_BOOTLOADER: (u32, u32) = (0x79000, 0x5000);
/// Wahoo's update staging; its bootloader erases this before every update.
pub const WAHOO_BANK_1: (u32, u32) = (0x50000, 0x27000);
/// Wahoo's configuration; the factory pot calibration is at +0x10.
pub const WAHOO_CONFIG: u32 = 0x77000;
/// Wahoo's application settings (product data).
pub const WAHOO_APP_SETTINGS: u32 = 0x7F000;
/// Start of openclimb's update slot.
pub const OK_DFU_SLOT: u32 = 0x41000;
