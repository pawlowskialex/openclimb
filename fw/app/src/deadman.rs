//! Cuts the motor's speed signal when the control loop stops running.

use core::ptr::NonNull;

use embassy_nrf::ppi::{Ppi, Task};
use embassy_nrf::timer::{Frequency, Timer};
use embassy_nrf::{Peri, peripherals};

/// The speed output on CLKIN stops by itself this long after the control loop
/// last ran, so the motor cannot keep running when the loop does not: the
/// DRV8308 has no stall protection, and a halted or hung CPU would otherwise
/// leave the last duty on the pin.
const HOLD_US: u32 = 50_000;

/// A timer that stops PWM0 through a PPI channel, with no code involved,
/// unless [`Self::feed`] keeps clearing it. A stopped PWM puts its pin at the
/// idle level, low.
pub struct Deadman<'d> {
    timer: Timer<'d>,
    _ppi: Ppi<'d, peripherals::PPI_CH0, 1, 1>,
}

impl<'d> Deadman<'d> {
    pub fn new(timer: Peri<'d, peripherals::TIMER1>, channel: Peri<'d, peripherals::PPI_CH0>) -> Self {
        let timer = Timer::new(timer);
        timer.set_frequency(Frequency::F1MHz);
        timer.cc(0).write(HOLD_US);
        // Safety: the pointer is PWM0's TASKS_STOP register.
        let stop = unsafe { Task::new_unchecked(NonNull::new_unchecked(embassy_nrf::pac::PWM0.tasks_stop().as_ptr())) };
        let mut ppi = Ppi::new_one_to_one(channel, timer.cc(0).event_compare(), stop);
        ppi.enable();
        timer.start();
        Self { timer, _ppi: ppi }
    }

    pub fn feed(&self) {
        self.timer.clear();
    }

    /// Whether the PWM has been stopped since the last call.
    pub fn tripped(&self) -> bool {
        let stopped = embassy_nrf::pac::PWM0.events_stopped();
        let tripped = stopped.read() != 0;
        stopped.write_value(0);
        tripped
    }
}
