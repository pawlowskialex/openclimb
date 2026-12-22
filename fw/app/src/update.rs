//! Cooperation with the bootloader: confirm a freshly swapped-in image, receive
//! a new image into the update slot, and keep feeding the watchdog the
//! bootloader started.

use embassy_boot_nrf::{AlignedBuffer, FirmwareState, FirmwareUpdater, FirmwareUpdaterConfig};
use embassy_nrf::peripherals;
use embassy_nrf::wdt::WatchdogHandle;
use embassy_sync::blocking_mutex::raw::NoopRawMutex;
use embassy_sync::mutex::Mutex;
use embassy_time::Timer;

use crate::crc32;

/// Flash access that cooperates with the radio scheduler; plain NVMC erases
/// would stall the CPU for ~85 ms and break Bluetooth timing.
pub type SharedFlash = Mutex<NoopRawMutex, nrf_mpsl::Flash<'static>>;

/// The size of the application slot in memory.x.
pub const MAX_IMAGE: u32 = 240 * 1024;
/// The size of the update slot in memory.x.
pub const DFU_SIZE: u32 = 244 * 1024;
const PAGE: usize = 4096;

/// Without this the bootloader reverts to the previous image on the next reset.
pub async fn confirm_boot(flash: &SharedFlash) {
    let config = FirmwareUpdaterConfig::from_linkerfile(flash, flash);
    let mut buf = AlignedBuffer([0u8; 4]);
    let mut state = FirmwareState::from_config(config, &mut buf.0);
    match state.mark_booted().await {
        Ok(()) => defmt::info!("image confirmed"),
        Err(_) => defmt::error!("could not confirm image"),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, defmt::Format)]
#[repr(u8)]
pub enum DfuError {
    NotStarted = 1,
    TooBig = 2,
    Flash = 3,
    Crc = 4,
    Length = 5,
}

/// An image arriving in sequential chunks. Bytes are collected into whole flash
/// pages so every flash write is page-aligned.
pub struct Receiver {
    /// Where in the update slot the bytes go.
    base: u32,
    /// Stock firmware staged for a restore, not an update to swap in.
    restore: bool,
    expected: u32,
    received: u32,
    crc: u32,
    page: [u8; PAGE],
    fill: usize,
    written: u32,
    active: bool,
}

impl Receiver {
    pub const fn new() -> Self {
        Self {
            base: 0,
            restore: false,
            expected: 0,
            received: 0,
            crc: 0,
            page: [0xFF; PAGE],
            fill: 0,
            written: 0,
            active: false,
        }
    }

    pub fn received(&self) -> u32 {
        self.received
    }

    pub fn begin(&mut self, size: u32) -> Result<(), DfuError> {
        if size == 0 || size > MAX_IMAGE {
            return Err(DfuError::TooBig);
        }
        *self = Self::new();
        self.expected = size;
        self.active = true;
        defmt::info!("update started: {} bytes", size);
        Ok(())
    }

    /// Starts receiving part of a stock flash image into the update slot at
    /// `base`, for [`crate::restore`].
    pub fn begin_restore(&mut self, base: u32, size: u32) -> Result<(), DfuError> {
        if base % PAGE as u32 != 0 || size == 0 || base.checked_add(size).is_none_or(|end| end > DFU_SIZE) {
            return Err(DfuError::TooBig);
        }
        *self = Self::new();
        self.base = base;
        self.restore = true;
        self.expected = size;
        self.active = true;
        defmt::info!("restore data: {} bytes at update slot offset {=u32:#x}", size, base);
        Ok(())
    }

    pub fn is_restore(&self) -> bool {
        self.restore
    }

    pub fn abort(&mut self) {
        self.active = false;
    }

    async fn flush(&mut self, flash: &SharedFlash) -> Result<(), DfuError> {
        if self.fill == 0 {
            return Ok(());
        }
        let len = (self.fill + 3) & !3;
        self.page[self.fill..len].fill(0xFF);
        let config = FirmwareUpdaterConfig::from_linkerfile(flash, flash);
        let mut buf = AlignedBuffer([0u8; 4]);
        let mut updater = FirmwareUpdater::new(config, &mut buf.0);
        let r = updater
            .write_firmware((self.base + self.written) as usize, &self.page[..len])
            .await;
        self.written += PAGE as u32;
        self.fill = 0;
        r.map_err(|_| {
            defmt::error!("update write failed");
            DfuError::Flash
        })
    }

    pub async fn data(&mut self, flash: &SharedFlash, mut bytes: &[u8]) -> Result<(), DfuError> {
        if !self.active {
            return Err(DfuError::NotStarted);
        }
        if self.received + bytes.len() as u32 > self.expected {
            self.active = false;
            return Err(DfuError::Length);
        }
        self.crc = crc32::update(self.crc, bytes);
        self.received += bytes.len() as u32;
        while !bytes.is_empty() {
            let n = (PAGE - self.fill).min(bytes.len());
            self.page[self.fill..self.fill + n].copy_from_slice(&bytes[..n]);
            self.fill += n;
            bytes = &bytes[n..];
            if self.fill == PAGE
                && let Err(e) = self.flush(flash).await
            {
                self.active = false;
                return Err(e);
            }
        }
        Ok(())
    }

    /// Checks the image and tells the bootloader to swap it in on the next reset.
    pub async fn finish(&mut self, flash: &SharedFlash, crc: u32) -> Result<(), DfuError> {
        if !self.active {
            return Err(DfuError::NotStarted);
        }
        self.active = false;
        if self.received != self.expected {
            return Err(DfuError::Length);
        }
        self.flush(flash).await?;
        if self.crc != crc {
            defmt::warn!("update CRC mismatch: got {=u32:#x}, expected {=u32:#x}", self.crc, crc);
            return Err(DfuError::Crc);
        }
        let config = FirmwareUpdaterConfig::from_linkerfile(flash, flash);
        let mut buf = AlignedBuffer([0u8; 4]);
        let mut updater = FirmwareUpdater::new(config, &mut buf.0);
        // Read back what landed in flash; the CRC above only covers what arrived.
        let mut check = 0u32;
        let mut chunk = [0u8; 256];
        let mut off = 0u32;
        while off < self.expected {
            let n = (self.expected - off).min(chunk.len() as u32) as usize;
            updater
                .read_dfu(self.base + off, &mut chunk[..n])
                .await
                .map_err(|_| DfuError::Flash)?;
            check = crc32::update(check, &chunk[..n]);
            off += n as u32;
        }
        if check != crc {
            defmt::warn!(
                "update slot read back with CRC {=u32:#x}, expected {=u32:#x}",
                check,
                crc
            );
            return Err(DfuError::Crc);
        }
        if self.restore {
            return Ok(());
        }
        updater.mark_updated().await.map_err(|_| DfuError::Flash)?;
        defmt::info!("update staged; it is swapped in on the next reset");
        Ok(())
    }
}

#[embassy_executor::task]
pub async fn watchdog_task() {
    // Safety: the bootloader started the WDT with one reload register.
    let mut handle = unsafe { WatchdogHandle::steal::<peripherals::WDT>(0) };
    loop {
        handle.pet();
        Timer::after_secs(1).await;
    }
}
