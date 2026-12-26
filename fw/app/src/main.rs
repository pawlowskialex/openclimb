#![no_std]
#![no_main]

mod approval;
mod behavior;
mod ble;
mod calibration;
mod crc32;
mod deadman;
mod drv8308;
mod lab;
mod leds;
mod motor;
mod reset_info;
mod restore;
mod settings;
mod update;
mod wire;

use defmt_rtt as _;
use embassy_executor::Spawner;
use embassy_futures::select::{Either, select};
use embassy_nrf::config::{Config, LfclkSource};
use embassy_nrf::gpio::{Input, Level, Output, OutputDrive, Pull};
use embassy_nrf::pwm::{self, SimplePwm};
use embassy_nrf::saadc::{self, ChannelConfig, Gain, Reference, Resistor, Saadc, Time};
use embassy_nrf::{Peri, bind_interrupts, peripherals, spim};
use embassy_time::{Duration, Timer};
use static_cell::StaticCell;

use behavior::Event;
use deadman::Deadman;
use drv8308::{Drive, Drv8308};
use motor::Motor;

bind_interrupts!(struct Irqs {
    TWISPI0 => spim::InterruptHandler<peripherals::TWISPI0>;
    SAADC => saadc::InterruptHandler;
});

const LONG_PRESS: Duration = Duration::from_secs(2);
/// A press longer than this moves the mast continuously instead of stepping.
const HOLD_DELAY: Duration = Duration::from_millis(400);
const DOUBLE_TAP: Duration = Duration::from_millis(350);
const DEBOUNCE: Duration = Duration::from_millis(30);

#[embassy_executor::main]
async fn main(spawner: Spawner) {
    let mut config = Config::default();
    config.lfclk_source = LfclkSource::ExternalXtal;
    let p = embassy_nrf::init(config);
    defmt::info!("openclimb starting");
    reset_info::init();
    spawner.spawn(update::watchdog_task().unwrap());

    let mut pwm_config = pwm::SimpleConfig::default();
    pwm_config.prescaler = if cfg!(feature = "lab") {
        pwm::Prescaler::Div1
    } else {
        pwm::Prescaler::Div4
    };
    pwm_config.max_duty = motor::PWM_TOP;
    pwm_config.ch0_idle_level = Level::Low;
    let pwm = SimplePwm::new_1ch(p.PWM0, p.P0_02, &pwm_config);

    let mut spi_config = spim::Config::default();
    spi_config.frequency = spim::Frequency::K125;
    spi_config.mode = spim::MODE_0;
    let spi = spim::Spim::new(p.TWISPI0, Irqs, p.P0_10, p.P0_07, p.P0_08, spi_config);
    // SDATAO is open drain; Wahoo's firmware relies on the nRF pull-up.
    embassy_nrf::pac::P0
        .pin_cnf(7)
        .modify(|w| w.set_pull(embassy_nrf::pac::gpio::vals::Pull::Pullup));
    let cs = Output::new(p.P0_09, Level::Low, OutputDrive::Standard);

    let mut ch = ChannelConfig::single_ended(p.P0_03);
    ch.reference = Reference::VDD1_4;
    ch.gain = Gain::Gain1_4;
    ch.resistor = Resistor::Bypass;
    ch.time = Time::_40US;
    // Any oversampling here turns on burst mode, which the motor task needs
    // for the oversampling it sets itself.
    let mut adc_config = saadc::Config::default();
    adc_config.oversample = saadc::Oversample::Over2x;
    let adc = Saadc::new(p.SAADC, Irqs, adc_config, [ch]);

    let ble_p = ble::Peripherals {
        nvmc: p.NVMC,
        rtc0: p.RTC0,
        timer0: p.TIMER0,
        temp: p.TEMP,
        rng: p.RNG,
        ppi: (
            p.PPI_CH17, p.PPI_CH18, p.PPI_CH19, p.PPI_CH20, p.PPI_CH21, p.PPI_CH22, p.PPI_CH23, p.PPI_CH24, p.PPI_CH25,
            p.PPI_CH26, p.PPI_CH27, p.PPI_CH28, p.PPI_CH29, p.PPI_CH30, p.PPI_CH31,
        ),
    };
    spawner.spawn(ble::ble_task(ble_p, spawner).unwrap());

    static MOTOR: StaticCell<Motor<'static>> = StaticCell::new();
    let deadman = Deadman::new(p.TIMER1, p.PPI_CH0);
    let motor = MOTOR.init(Motor::new(Drv8308::new(spi, cs), pwm, deadman, adc));
    spawner.spawn(motor_task(motor).unwrap());
    spawner.spawn(behavior::behavior_task().unwrap());
    let mut led_config = pwm::SimpleConfig::default();
    led_config.prescaler = pwm::Prescaler::Div16;
    led_config.max_duty = leds::PWM_TOP;
    let led_pwm = SimplePwm::new_3ch(p.PWM1, p.P0_26, p.P0_27, p.P0_28, &led_config);
    spawner.spawn(leds::leds_task(led_pwm).unwrap());
    spawner.spawn(jog_button(p.P0_29.into(), Drive::Down).unwrap());
    spawner.spawn(jog_button(p.P0_31.into(), Drive::Up).unwrap());
    spawner.spawn(center_button(p.P0_30.into()).unwrap());
}

#[embassy_executor::task]
async fn motor_task(motor: &'static mut Motor<'static>) {
    motor.run().await
}

#[embassy_executor::task(pool_size = 2)]
async fn jog_button(pin: Peri<'static, embassy_nrf::gpio::AnyPin>, drive: Drive) {
    let mut b = Input::new(pin, Pull::Up);
    loop {
        b.wait_for_low().await;
        Timer::after(DEBOUNCE).await;
        if b.is_high() {
            continue;
        }
        match select(b.wait_for_high(), Timer::after(HOLD_DELAY)).await {
            Either::First(()) => behavior::send(Event::Tap(drive)),
            Either::Second(()) => {
                behavior::send(Event::HoldStart(drive));
                b.wait_for_high().await;
                behavior::send(Event::HoldEnd);
            }
        }
        Timer::after(DEBOUNCE).await;
    }
}

#[embassy_executor::task]
async fn center_button(pin: Peri<'static, embassy_nrf::gpio::AnyPin>) {
    let mut b = Input::new(pin, Pull::Up);
    loop {
        b.wait_for_low().await;
        Timer::after(DEBOUNCE).await;
        if b.is_high() {
            continue;
        }
        if let Either::Second(()) = select(b.wait_for_high(), Timer::after(LONG_PRESS)).await {
            if approval::long_press() {
                leds::flash();
            } else {
                behavior::send(Event::CenterLong);
            }
            b.wait_for_high().await;
            Timer::after(DEBOUNCE).await;
            continue;
        }
        Timer::after(DEBOUNCE).await;
        match select(b.wait_for_low(), Timer::after(DOUBLE_TAP)).await {
            Either::First(()) => {
                behavior::send(Event::CenterDouble);
                b.wait_for_high().await;
            }
            Either::Second(()) => behavior::send(Event::CenterTap),
        }
        Timer::after(DEBOUNCE).await;
    }
}

/// Log the panic, then restart at once; the bootloader brings the same image
/// back up.
#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    reset_info::panic();
    // Formatting the message keeps every panic message and source path of
    // every crate in the image, about 24 KB, so it is opt-in.
    #[cfg(feature = "panic-message")]
    defmt::error!("panic: {}", defmt::Display2Format(info));
    #[cfg(not(feature = "panic-message"))]
    {
        let _ = info;
        defmt::error!("panic");
    }
    cortex_m::peripheral::SCB::sys_reset();
}
