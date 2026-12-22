//! Runs in place of Wahoo's application, on the MBR, S332 SoftDevice and
//! Wahoo bootloader the Climb ships with. Over Bluetooth it lets a host read
//! the whole flash (the backup), stage openclimb, and install it; see
//! docs/bootstrap.md.

#![no_std]
#![no_main]

mod diag;
mod hw;
mod install;
mod link;
mod sd;

use cortex_m_rt::{entry, exception};
use defmt_rtt as _;

/// Only thread mode runs code here (no interrupt handlers are installed), so
/// nothing can preempt a critical section; disabling interrupts would also
/// delay the SoftDevice's.
struct ThreadOnly;
critical_section::set_impl!(ThreadOnly);
unsafe impl critical_section::Impl for ThreadOnly {
    unsafe fn acquire() -> critical_section::RawRestoreState {}
    unsafe fn release(_: critical_section::RawRestoreState) {}
}

#[entry]
fn main() -> ! {
    hw::pet_watchdog();
    diag::init();
    let mut last_install = 0;
    if let Some(request) = install::pending() {
        last_install = install::commit(request) as u8;
        defmt::warn!("install not started: {}", last_install);
    }
    if hw::read_u16(hw::SD_FWID) != hw::S332_V2_0_0_FWID {
        defmt::error!("unexpected SoftDevice");
    }
    let mut link = link::Link::start(last_install);
    loop {
        link.poll();
    }
}

#[exception]
unsafe fn HardFault(frame: &cortex_m_rt::ExceptionFrame) -> ! {
    diag::fault(1, frame.pc(), frame.lr(), 0);
    hw::reset()
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    diag::fault(3, info.location().map_or(0, |l| l.line()), 0, 0);
    hw::reset()
}
