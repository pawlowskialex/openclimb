//! A/B bootloader: swaps in a staged update, reverts an update the application
//! did not confirm, and leaves the watchdog running so a hung application
//! resets back into here.

#![no_std]
#![no_main]

use core::cell::RefCell;

use defmt_rtt as _;

use cortex_m_rt::{entry, exception};
use embassy_boot_nrf::{BootLoader, BootLoaderConfig, WatchdogFlash};
use embassy_nrf::nvmc::Nvmc;
use embassy_nrf::wdt::{self, HaltConfig, SleepConfig};
use embassy_sync::blocking_mutex::Mutex;

const LFCLK_HZ: u32 = 32768;
const WATCHDOG_SECONDS: u32 = 8;

#[entry]
fn main() -> ! {
    let p = embassy_nrf::init(Default::default());

    let mut wdt_config = wdt::Config::default();
    wdt_config.timeout_ticks = LFCLK_HZ * WATCHDOG_SECONDS;
    wdt_config.action_during_sleep = SleepConfig::Run;
    // The watchdog keeps counting while a debugger holds the CPU, so a halt
    // that is never released ends in a reset.
    wdt_config.action_during_debug_halt = HaltConfig::Run;

    let flash = WatchdogFlash::start(Nvmc::new(p.NVMC), p.WDT, wdt_config);
    let flash = Mutex::new(RefCell::new(flash));

    let config = BootLoaderConfig::from_linkerfile_blocking(&flash, &flash, &flash);
    let active_offset = config.active.offset();
    let bl: BootLoader = BootLoader::prepare(config);
    unsafe { bl.load(active_offset) }
}

#[unsafe(no_mangle)]
#[cfg_attr(target_os = "none", unsafe(link_section = ".HardFault.user"))]
unsafe extern "C" fn HardFault() {
    cortex_m::peripheral::SCB::sys_reset();
}

#[exception]
unsafe fn DefaultHandler(_: i16) -> ! {
    const SCB_ICSR: *const u32 = 0xE000_ED04 as *const u32;
    let irqn = unsafe { core::ptr::read_volatile(SCB_ICSR) } as u8 as i16 - 16;
    panic!("DefaultHandler #{:?}", irqn);
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    cortex_m::asm::udf();
}
