//! Bluetooth: the Climb is an FTMS trainer to apps (peripheral role) and an
//! FTMS client of the real trainer (central role) at the same time.

mod app_link;
pub mod control;
pub mod ftms;
pub mod trainer;

use core::cell::Cell;
use core::sync::atomic::AtomicBool;

use embassy_futures::join::join4;
use embassy_futures::select::{Either, select};
use embassy_nrf::mode::Async;
use embassy_nrf::{Peri, peripherals, rng};
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_sync::signal::Signal;
use nrf_sdc::mpsl::MultiprotocolServiceLayer;
use nrf_sdc::{self as sdc, mpsl};
use static_cell::StaticCell;
use trouble_host::prelude::*;

/// One link to the trainer, one to the app.
const CONNECTIONS: usize = 2;
/// Signalling + ATT per link.
const L2CAP_CHANNELS: usize = 4;
const L2CAP_TXQ: u8 = 3;
const L2CAP_RXQ: u8 = 3;
const SDC_MEM: usize = 6064;

pub const NAME: &str = "openclimb";

#[derive(Clone, Copy, PartialEq, Eq, defmt::Format)]
pub enum Char {
    IndoorBikeData,
    TrainingStatus,
    MachineStatus,
    ControlPoint,
}

/// A value from the trainer on its way to the app.
pub struct Forward {
    pub ch: Char,
    pub data: ftms::Value,
}

pub static TO_APP: Channel<CriticalSectionRawMutex, Forward, 8> = Channel::new();
/// The trainer's answers to forwarded control point writes.
pub static CP_RESPONSES: Channel<CriticalSectionRawMutex, ftms::Value, 2> = Channel::new();
/// Control point writes from the app on their way to the trainer.
pub static TO_TRAINER: Channel<CriticalSectionRawMutex, ftms::Value, 2> = Channel::new();
pub static TRAINER_CONNECTED: AtomicBool = AtomicBool::new(false);
pub static CURRENT_TRAINER: Mutex<CriticalSectionRawMutex, Cell<Option<Address>>> = Mutex::new(Cell::new(None));
/// A phone or computer is connected to the Climb. The trainer is connected
/// only while one is, and for a short while after.
pub static CLIENT_CONNECTED: AtomicBool = AtomicBool::new(false);
pub static CLIENT_CHANGED: Signal<CriticalSectionRawMutex, ()> = Signal::new();
/// The app's most recent control point write that sets a target (power,
/// resistance, simulation parameters), sent to the trainer when it connects.
pub static LAST_TARGET: Mutex<CriticalSectionRawMutex, Cell<Option<ftms::Target>>> = Mutex::new(Cell::new(None));

/// The trainer's fixed values differ from the stored ones and need saving.
pub static TRAINER_VALUES_CHANGED: Signal<CriticalSectionRawMutex, ()> = Signal::new();

pub fn set_client_connected(connected: bool) {
    CLIENT_CONNECTED.store(connected, core::sync::atomic::Ordering::Relaxed);
    CLIENT_CHANGED.signal(());
}

type P<T> = Peri<'static, T>;

/// PPI channels 17 to 31, which the radio scheduler and controller use.
pub type RadioPpi = (
    P<peripherals::PPI_CH17>,
    P<peripherals::PPI_CH18>,
    P<peripherals::PPI_CH19>,
    P<peripherals::PPI_CH20>,
    P<peripherals::PPI_CH21>,
    P<peripherals::PPI_CH22>,
    P<peripherals::PPI_CH23>,
    P<peripherals::PPI_CH24>,
    P<peripherals::PPI_CH25>,
    P<peripherals::PPI_CH26>,
    P<peripherals::PPI_CH27>,
    P<peripherals::PPI_CH28>,
    P<peripherals::PPI_CH29>,
    P<peripherals::PPI_CH30>,
    P<peripherals::PPI_CH31>,
);

pub struct Peripherals {
    pub nvmc: P<peripherals::NVMC>,
    pub rtc0: P<peripherals::RTC0>,
    pub timer0: P<peripherals::TIMER0>,
    pub temp: P<peripherals::TEMP>,
    pub rng: P<peripherals::RNG>,
    pub ppi: RadioPpi,
}

embassy_nrf::bind_interrupts!(struct Irqs {
    RNG => rng::InterruptHandler<peripherals::RNG>;
    EGU0_SWI0 => mpsl::LowPrioInterruptHandler;
    CLOCK_POWER => mpsl::ClockInterruptHandler;
    RADIO => mpsl::HighPrioInterruptHandler;
    TIMER0 => mpsl::HighPrioInterruptHandler;
    RTC0 => mpsl::HighPrioInterruptHandler;
});

#[embassy_executor::task]
async fn mpsl_task(mpsl: &'static MultiprotocolServiceLayer<'static>) -> ! {
    mpsl.run().await
}

#[embassy_executor::task]
pub async fn ble_task(p: Peripherals, spawner: embassy_executor::Spawner) {
    let mpsl_p = mpsl::Peripherals::new(p.rtc0, p.timer0, p.temp, p.ppi.2, p.ppi.13, p.ppi.14);
    let lfclk = mpsl::raw::mpsl_clock_lfclk_cfg_t {
        source: mpsl::raw::MPSL_CLOCK_LF_SRC_XTAL as u8,
        rc_ctiv: 0,
        rc_temp_ctiv: 0,
        accuracy_ppm: 250,
        skip_wait_lfclk_started: false,
    };
    static MPSL: StaticCell<MultiprotocolServiceLayer> = StaticCell::new();
    // One timeslot session, used by the flash driver.
    static SESSION_MEM: StaticCell<mpsl::SessionMem<1>> = StaticCell::new();
    let session_mem = SESSION_MEM.init(mpsl::SessionMem::new());
    let mpsl = MPSL.init(defmt::unwrap!(MultiprotocolServiceLayer::with_timeslots(
        mpsl_p,
        Irqs,
        lfclk,
        session_mem
    )));
    spawner.spawn(defmt::unwrap!(mpsl_task(mpsl)));

    static FLASH: StaticCell<crate::update::SharedFlash> = StaticCell::new();
    let flash = FLASH.init(embassy_sync::mutex::Mutex::new(nrf_mpsl::Flash::take(mpsl, p.nvmc)));
    crate::settings::load();

    let (c17, c18, _, c20, c21, c22, c23, c24, c25, c26, c27, c28, c29, _, _) = p.ppi;
    let sdc_p = sdc::Peripherals::new(c17, c18, c20, c21, c22, c23, c24, c25, c26, c27, c28, c29);
    static RNG: StaticCell<rng::Rng<'static, Async>> = StaticCell::new();
    let rng = RNG.init(rng::Rng::new(p.rng, Irqs));
    static MEM: StaticCell<sdc::Mem<SDC_MEM>> = StaticCell::new();
    let mem = MEM.init(sdc::Mem::new());
    let controller = defmt::unwrap!(
        sdc::Builder::new()
            .and_then(|b| b
                .support_adv()
                .support_peripheral()
                .support_scan()
                .support_central()
                .central_count(1))
            .and_then(|b| b.peripheral_count(1))
            .and_then(|b| b.buffer_cfg(
                DefaultPacketPool::MTU as u16,
                DefaultPacketPool::MTU as u16,
                L2CAP_TXQ,
                L2CAP_RXQ
            ))
            .and_then(|b| b.build(sdc_p, rng, mpsl, mem))
    );

    run(controller, flash).await;
}

/// Bump whenever services or characteristics change. Phones and computers
/// cache a device's GATT layout by address, and this firmware has no Service
/// Changed characteristic, so a new layout needs a new address.
const GATT_LAYOUT: u8 = 3;
/// Keeps layout 0 from giving the address Wahoo's firmware uses.
const ADDRESS_SALT: u8 = 0x5A;
/// The two top bits of a static random address are set.
const STATIC_RANDOM_ADDRESS: u8 = 0xC0;

/// The chip's factory address, which Wahoo's firmware also uses, altered by
/// the layout number.
fn own_address() -> Address {
    let ficr = embassy_nrf::pac::FICR;
    let lo = ficr.deviceaddr(0).read().to_le_bytes();
    let hi = ficr.deviceaddr(1).read().to_le_bytes();
    let first = lo[0] ^ ADDRESS_SALT ^ GATT_LAYOUT;
    Address::random([first, lo[1], lo[2], lo[3], hi[0], hi[1] | STATIC_RANDOM_ADDRESS])
}

async fn run<C>(controller: C, flash: &'static crate::update::SharedFlash)
where
    C: Controller
        + bt_hci::controller::ControllerCmdSync<bt_hci::cmd::le::LeSetScanParams>
        + bt_hci::controller::ControllerCmdSync<bt_hci::cmd::le::LeClearFilterAcceptList>
        + bt_hci::controller::ControllerCmdSync<bt_hci::cmd::le::LeAddDeviceToFilterAcceptList>
        + bt_hci::controller::ControllerCmdAsync<bt_hci::cmd::le::LeCreateConn>,
{
    let address = own_address();
    defmt::info!("our address {}", address);
    let mut resources: HostResources<DefaultPacketPool, CONNECTIONS, L2CAP_CHANNELS> = HostResources::new();
    let stack = trouble_host::new(controller, &mut resources)
        .set_random_address(address)
        .build();
    let mut runner = stack.runner();
    let mut peripheral = stack.peripheral();
    let mut central = stack.central();

    let server = defmt::unwrap!(Server::new_with_config(GapConfig::Peripheral(PeripheralConfig {
        name: NAME,
        appearance: &appearance::cycling::GENERIC_CYCLING,
    })));
    if let Ok(v) = control::Chunk::from_slice(control::VERSION.as_bytes()) {
        let _ = server.set(&server.info.firmware, &v);
    }
    crate::settings::trainer_values().serve(&server);
    let finder = trainer::Finder::new(address);

    join4(
        async {
            loop {
                match select(crate::behavior::SAVE.receive(), TRAINER_VALUES_CHANGED.wait()).await {
                    Either::First(s) => control::save(flash, s).await,
                    Either::Second(()) => {
                        if let Err(e) = crate::settings::save_trainer_values(flash).await {
                            defmt::error!("saving the trainer's values failed: {}", e);
                        }
                    }
                }
            }
        },
        async {
            loop {
                if let Err(e) = runner.run_with_handler(&finder).await {
                    defmt::error!("BLE host error: {}", e);
                }
            }
        },
        app_link::serve(&mut peripheral, &server, flash),
        trainer::run(&stack, &mut central, &finder, &server),
    )
    .await;
}

pub use ftms::Server;
