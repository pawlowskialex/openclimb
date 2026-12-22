//! Wahoo's firmware and its bootloader (Nordic SDK 12 legacy DFU on Wahoo's
//! UUIDs; docs/climb/firmware-update.md, docs/bootstrap.md).

use alloc::vec::Vec;

use crate::crc::crc16;
use crate::u16_at;

const fn wahoo(short: u16) -> u128 {
    0xa026_0000_0a7d_4ab3_97fa_f150_0f9f_eb8b | ((short as u128) << 96)
}

/// Wahoo's application's command service and characteristic.
pub const E002_SERVICE: u128 = wahoo(0xee01);
pub const E002: u128 = wahoo(0xe002);
/// 0x80 claims control, then 0x08 resets into the bootloader's DFU mode.
pub const CLAIM: u8 = 0x80;
pub const ENTER_DFU: u8 = 0x08;
/// The application advertises as "KICKR CLIMB <4 hex digits>".
pub const NAME_PREFIX: &str = "KICKR CLIMB";

pub const DFU_SERVICE: u128 = wahoo(0xee0a);
pub const DFU_CONTROL: u128 = wahoo(0xe030);
pub const DFU_PACKET: u128 = wahoo(0xe02f);
pub const DFU_NAME: &str = "DFU";

pub mod op {
    pub const START: u8 = 0x01;
    pub const INIT: u8 = 0x02;
    pub const RECEIVE: u8 = 0x03;
    pub const VALIDATE: u8 = 0x04;
    pub const ACTIVATE: u8 = 0x05;
    pub const RECEIPT_INTERVAL: u8 = 0x08;
    pub const RESPONSE: u8 = 0x10;
    pub const RECEIPT: u8 = 0x11;
    pub const PRODUCT_INFO: u8 = 0x31;
    pub const EXIT: u8 = 0x32;
    /// START's image type: application.
    pub const APPLICATION: u8 = 0x04;
    pub const INIT_RECEIVE: u8 = 0x00;
    pub const INIT_COMPLETE: u8 = 0x01;
    pub const SUCCESS: u8 = 0x01;
}

/// Packets sent between receipt notifications.
pub const RECEIPT_EVERY: u16 = 8;
/// Bytes per packet; Wahoo's bootloader keeps the default ATT MTU.
pub const PACKET: usize = 20;

pub const S332_V2_0_0: u16 = 0x008E;
pub const ANY_SOFTDEVICE: u16 = 0xFFFE;
pub const CLIMB_PRODUCT: u16 = 0x22;
pub const CLIMB_HARDWARE: u8 = 3;

/// Device type, revision and application version "any", one required
/// SoftDevice, and the image's CRC-16.
pub fn init_packet(image: &[u8], softdevice: u16) -> Vec<u8> {
    let mut p = Vec::with_capacity(14);
    p.extend_from_slice(&0xFFFFu16.to_le_bytes());
    p.extend_from_slice(&0xFFFFu16.to_le_bytes());
    p.extend_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
    p.extend_from_slice(&1u16.to_le_bytes());
    p.extend_from_slice(&softdevice.to_le_bytes());
    p.extend_from_slice(&crc16(image).to_le_bytes());
    p
}

/// The START packet: SoftDevice, bootloader and application sizes.
pub fn sizes(app_len: usize) -> Vec<u8> {
    let mut p = Vec::with_capacity(12);
    p.extend_from_slice(&0u32.to_le_bytes());
    p.extend_from_slice(&0u32.to_le_bytes());
    p.extend_from_slice(&(app_len as u32).to_le_bytes());
    p
}

/// Product type and hardware revision from a PRODUCT_INFO answer.
pub fn product(reply: &[u8]) -> Option<(u16, u8)> {
    (reply.len() >= 4 && reply[0] == op::PRODUCT_INFO).then(|| (u16_at(reply, 1), reply[3]))
}

/// Wahoo's KICKR CLIMB 1.0.4 application, hardware revision 3.
pub const STOCK_URL: &str = "https://wahoo-cloud-eu.wahooligan.com/production/uploads/firmware_file/file/tLLOI--Qet_FYNu-EPQa8Q/Prod00034_HW003_KICKR_CLIMB_1.1.0.4.bin";
pub const STOCK_SHA256: &str = "f9f27bfeaf0784b44430f7411a3d3a1dea201095d0e26b1d6d4208bf63dbc9d5";

/// The image in a Wahoo .bin file, which ends with a CRC-16 of it that is not
/// written to flash.
pub fn stock_image(file: &[u8]) -> Option<&[u8]> {
    let (image, tail) = file.split_at(file.len().checked_sub(2)?);
    (crc16(image) == u16_at(tail, 0)).then_some(image)
}
