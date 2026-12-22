//! What happened before: boots, the reset reason, the last disconnection and
//! the last fault, kept in RAM that startup does not initialise and shown in
//! the information characteristic.

use core::mem::MaybeUninit;
use core::ptr::{addr_of_mut, read_volatile, write_volatile};

const MAGIC: u32 = 0x4449_4147;
const POWER_RESETREAS: *mut u32 = 0x4000_0400 as _;

#[derive(Clone, Copy)]
#[repr(C)]
pub struct Diag {
    magic: u32,
    pub boots: u32,
    /// POWER.RESETREAS read at this start-up.
    pub resetreas: u32,
    /// HCI reason of the last disconnection, 0 if none yet.
    pub last_disconnect: u32,
    /// 0 none, 1 hard fault (pc, lr), 2 SoftDevice fault (id, pc, info), 3 panic.
    pub fault: u32,
    pub fault_a: u32,
    pub fault_b: u32,
    pub fault_c: u32,
}

#[unsafe(link_section = ".uninit.diag")]
static mut DIAG: MaybeUninit<Diag> = MaybeUninit::uninit();

fn get() -> *mut Diag {
    addr_of_mut!(DIAG) as *mut Diag
}

/// At start-up, before the SoftDevice takes over the POWER registers.
pub fn init() {
    unsafe {
        let mut d = read_volatile(get());
        if d.magic != MAGIC {
            d = Diag {
                magic: MAGIC,
                boots: 0,
                resetreas: 0,
                last_disconnect: 0,
                fault: 0,
                fault_a: 0,
                fault_b: 0,
                fault_c: 0,
            };
        }
        d.boots = d.boots.wrapping_add(1);
        d.resetreas = read_volatile(POWER_RESETREAS);
        write_volatile(POWER_RESETREAS, d.resetreas);
        write_volatile(get(), d);
    }
}

pub fn read() -> Diag {
    unsafe { read_volatile(get()) }
}

pub fn disconnected(reason: u8) {
    unsafe { (*get()).last_disconnect = reason as u32 };
}

pub fn fault(kind: u32, a: u32, b: u32, c: u32) {
    unsafe {
        let d = get();
        (*d).fault = kind;
        (*d).fault_a = a;
        (*d).fault_b = b;
        (*d).fault_c = c;
    }
}
