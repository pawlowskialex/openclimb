//! A long press of the remote's centre button that allows firmware to be
//! replaced over Bluetooth. The connection needs no pairing, so without the
//! press anyone in range could install firmware or send the Climb back to
//! Wahoo's bootloader. A long press rather than a tap, because riders tap the
//! centre button during a ride and a host can make the remote ask at any time.

use core::cell::Cell;

use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_time::{Duration, Instant};

/// How long the remote asks for the press after a host tried.
const ASK_FOR: Duration = Duration::from_secs(30);
/// How long a press, and each firmware change it allowed, keeps further ones
/// allowed. A return to Wahoo's firmware is several of them, with reconnections
/// in between.
const ALLOW_FOR: Duration = Duration::from_secs(600);

type Deadline = Mutex<CriticalSectionRawMutex, Cell<Option<Instant>>>;
static ASKING_UNTIL: Deadline = Mutex::new(Cell::new(None));
static ALLOWED_UNTIL: Deadline = Mutex::new(Cell::new(None));

fn pending(deadline: &Deadline) -> bool {
    deadline.lock(|d| d.get()).is_some_and(|t| Instant::now() < t)
}

fn set(deadline: &Deadline, after: Option<Duration>) {
    deadline.lock(|d| d.set(after.map(|a| Instant::now() + a)));
}

/// Whether a firmware change may start now. If not, the remote starts asking
/// for the press.
pub fn check() -> bool {
    if pending(&ALLOWED_UNTIL) {
        set(&ALLOWED_UNTIL, Some(ALLOW_FOR));
        return true;
    }
    set(&ASKING_UNTIL, Some(ASK_FOR));
    false
}

/// The remote is asking for the press.
pub fn asking() -> bool {
    pending(&ASKING_UNTIL)
}

/// The centre button was held. True if that was the press being asked for,
/// which then does nothing else.
pub fn long_press() -> bool {
    if !asking() {
        return false;
    }
    set(&ASKING_UNTIL, None);
    set(&ALLOWED_UNTIL, Some(ALLOW_FOR));
    defmt::info!("firmware changes allowed from the remote");
    true
}
