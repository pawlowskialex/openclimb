//! Why the chip last restarted: the reset reason register, and for panics,
//! hard faults and watchdog resets where the firmware was. The record is kept
//! in RAM that startup does not initialise, so it survives the reset.

use core::mem::MaybeUninit;
use core::ptr::{addr_of_mut, read_volatile, write_volatile};

use cortex_m_rt::{ExceptionFrame, exception};

const MAGIC: u32 = 0x5245_5345;
const POWER_RESETREAS: *mut u32 = 0x4000_0400 as _;
const WDT_INTENSET: *mut u32 = 0x4001_0304 as _;
/// NVIC interrupt number of the watchdog.
const WDT_IRQ: u32 = 16;
const NVIC_ISER0: *mut u32 = 0xE000_E100_usize as _;

#[derive(Clone, Copy, PartialEq, Eq, defmt::Format)]
#[repr(u8)]
pub enum Kind {
    None = 0,
    /// `a`, `b`, `c`: the first code addresses found on the stack, most
    /// recent first (for addr2line); the panic machinery's own come first.
    Panic = 1,
    /// `a` stacked PC, `b` stacked LR, `c` CFSR.
    HardFault = 2,
    /// The watchdog was about to reset the chip: `a` PC, `b` LR of the
    /// interrupted code.
    Watchdog = 3,
}

#[derive(Clone, Copy)]
#[repr(C)]
struct Record {
    magic: u32,
    kind: u32,
    a: u32,
    b: u32,
    c: u32,
}

#[unsafe(link_section = ".uninit.reset_record")]
static mut RECORD: MaybeUninit<Record> = MaybeUninit::uninit();

#[derive(Clone, Copy, defmt::Format)]
pub struct Last {
    /// POWER.RESETREAS at start-up: bit 0 reset pin, 1 watchdog, 2 software
    /// reset, 3 CPU lockup, 16 wake from System OFF.
    pub resetreas: u32,
    pub kind: Kind,
    pub a: u32,
    pub b: u32,
    pub c: u32,
}

static mut LAST: Last = Last {
    resetreas: 0,
    kind: Kind::None,
    a: 0,
    b: 0,
    c: 0,
};

fn record(kind: Kind, a: u32, b: u32, c: u32) {
    unsafe {
        write_volatile(
            addr_of_mut!(RECORD) as *mut Record,
            Record {
                magic: MAGIC,
                kind: kind as u32,
                a,
                b,
                c,
            },
        )
    };
}

/// Reads and clears what the previous run left, and arms the watchdog
/// interrupt. Call first thing at start-up.
pub fn init() {
    unsafe {
        let resetreas = read_volatile(POWER_RESETREAS);
        write_volatile(POWER_RESETREAS, resetreas);
        let r = read_volatile(addr_of_mut!(RECORD) as *const Record);
        let kind = match (r.magic, r.kind) {
            (MAGIC, 1) => Kind::Panic,
            (MAGIC, 2) => Kind::HardFault,
            (MAGIC, 3) => Kind::Watchdog,
            _ => Kind::None,
        };
        LAST = Last {
            resetreas,
            kind,
            a: r.a,
            b: r.b,
            c: r.c,
        };
        write_volatile(addr_of_mut!(RECORD) as *mut u32, 0);
        // The watchdog runs with the bootloader's configuration; its interrupt
        // fires two 32 kHz cycles before it resets the chip.
        write_volatile(WDT_INTENSET, 1);
        write_volatile(NVIC_ISER0, 1 << WDT_IRQ);
    }
    let last = last();
    defmt::info!("last reset: {}", last);
}

pub fn last() -> Last {
    unsafe { *addr_of_mut!(LAST) }
}

unsafe extern "C" {
    static __stext: u32;
    static __etext: u32;
    static _stack_start: u32;
}

/// Reading the panic's location would keep every panic's file name in the
/// image (about 24 KB); return addresses on the stack cost nothing.
pub fn panic() {
    let text = (&raw const __stext as u32)..(&raw const __etext as u32);
    let top = &raw const _stack_start as u32;
    let mut at = cortex_m::register::msp::read();
    let mut found = [0u32; 3];
    let mut n = 0;
    while at < top && n < found.len() {
        let w = unsafe { read_volatile(at as *const u32) };
        if w & 1 == 1 && text.contains(&(w & !1)) {
            found[n] = w;
            n += 1;
        }
        at += 4;
    }
    record(Kind::Panic, found[0], found[1], found[2]);
}

#[exception]
unsafe fn HardFault(frame: &ExceptionFrame) -> ! {
    let cfsr = unsafe { read_volatile(0xE000_ED28 as *const u32) };
    record(Kind::HardFault, frame.pc(), frame.lr(), cfsr);
    cortex_m::peripheral::SCB::sys_reset()
}

/// Finds the interrupted code's stack frame and hands it to `watchdog`.
#[unsafe(no_mangle)]
#[unsafe(naked)]
unsafe extern "C" fn WDT() {
    core::arch::naked_asm!(
        "tst lr, #4",
        "ite eq",
        "mrseq r0, msp",
        "mrsne r0, psp",
        "b {handler}",
        handler = sym watchdog,
    );
}

unsafe extern "C" fn watchdog(frame: *const u32) {
    let (lr, pc) = unsafe { (read_volatile(frame.add(5)), read_volatile(frame.add(6))) };
    record(Kind::Watchdog, pc, lr, 0);
    loop {
        core::hint::spin_loop();
    }
}
