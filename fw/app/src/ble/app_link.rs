//! The app side: advertise as an FTMS trainer, take control point writes, and
//! pass the trainer's notifications through.

use core::sync::atomic::Ordering;

use embassy_futures::select::select3;
use embassy_time::{Duration, Timer, with_timeout};
use trouble_host::prelude::*;

use super::control;
use super::ftms::{self, Server, op};
use super::{CP_RESPONSES, Char, Forward, LAST_TARGET, NAME, TO_APP, TO_TRAINER, TRAINER_CONNECTED};
use crate::behavior;
#[cfg(feature = "lab")]
use crate::lab;
use crate::update::{self, Receiver, SharedFlash};

const REBOOT: [u8; 1] = [control::cmd::REBOOT];

/// How long to wait for the trainer to answer a forwarded control point write.
const TRAINER_RESPONSE_TIMEOUT: Duration = Duration::from_secs(3);

pub async fn serve<'a, C: Controller>(
    peripheral: &mut Peripheral<'a, C, DefaultPacketPool>,
    server: &Server<'a>,
    flash: &SharedFlash,
) {
    let mut confirmed = false;
    let mut receiver = Receiver::new();
    loop {
        match advertise(peripheral, server, &mut confirmed, flash).await {
            Ok(conn) => {
                defmt::info!("app connected");
                super::set_client_connected(true);
                crate::leds::poke();
                while TO_APP.try_receive().is_ok() {}
                receiver.abort();
                select3(
                    gatt_events(server, &conn, flash, &mut receiver),
                    forward(server, &conn),
                    status(server, &conn),
                )
                .await;
                behavior::APP_CONNECTED.store(false, Ordering::Relaxed);
                super::set_client_connected(false);
                LAST_TARGET.lock(|t| t.set(None));
                if control::LINK_JOG.swap(false, Ordering::Relaxed) {
                    behavior::send(behavior::Event::Stop);
                }
                defmt::info!("app disconnected");
            }
            Err(e) => {
                defmt::warn!("advertising failed: {}", e);
                Timer::after_secs(1).await;
            }
        }
    }
}

async fn advertise<'v, 's, C: Controller>(
    peripheral: &mut Peripheral<'v, C, DefaultPacketPool>,
    server: &'s Server<'v>,
    confirmed: &mut bool,
    flash: &SharedFlash,
) -> Result<GattConnection<'v, 's, DefaultPacketPool>, BleHostError<C::Error>> {
    // FTMS service data: machine available, indoor bike supported.
    let service_data = [0x26, 0x18, 0x01, 0x20, 0x00];
    let mut adv = [0; 31];
    let len = AdStructure::encode_slice(
        &[
            AdStructure::Flags(LE_GENERAL_DISCOVERABLE | BR_EDR_NOT_SUPPORTED),
            AdStructure::CompleteServiceUuids16(&[ftms::SERVICE.to_le_bytes()]),
            AdStructure::ServiceData16 {
                uuid: [service_data[0], service_data[1]],
                data: &service_data[2..],
            },
            AdStructure::CompleteLocalName(NAME.as_bytes()),
        ],
        &mut adv[..],
    )?;
    let mut scan = [0; 31];
    let scan_len = AdStructure::encode_slice(
        &[AdStructure::CompleteServiceUuids128(&[control::SERVICE_UUID])],
        &mut scan[..],
    )?;
    let advertiser = peripheral
        .advertise(
            &Default::default(),
            Advertisement::ConnectableScannableUndirected {
                adv_data: &adv[..len],
                scan_data: &scan[..scan_len],
            },
        )
        .await?;
    // Bluetooth is up, so an image that got this far can take further updates.
    if !*confirmed {
        update::confirm_boot(flash).await;
        *confirmed = true;
    }
    Ok(advertiser.accept().await?.with_attribute_server(server)?)
}

enum Written {
    FtmsControlPoint(ftms::Value),
    Command(control::Chunk),
    DfuControl(control::Chunk),
    DfuData(control::Chunk),
    Settings(control::Chunk),
}

async fn gatt_events(
    server: &Server<'_>,
    conn: &GattConnection<'_, '_, DefaultPacketPool>,
    flash: &SharedFlash,
    receiver: &mut Receiver,
) {
    let cp = &server.ftms.control_point;
    let c = &server.control;
    loop {
        match conn.next().await {
            GattConnectionEvent::Disconnected { .. } => return,
            GattConnectionEvent::Gatt { event } => {
                let written = match &event {
                    GattEvent::Write(w) => {
                        let h = w.handle();
                        w.with_data(|_, data| {
                            if h == cp.handle {
                                ftms::Value::from_slice(data).ok().map(Written::FtmsControlPoint)
                            } else if h == c.command.handle {
                                control::Chunk::from_slice(data).ok().map(Written::Command)
                            } else if h == c.dfu_control.handle {
                                control::Chunk::from_slice(data).ok().map(Written::DfuControl)
                            } else if h == c.dfu_data.handle {
                                control::Chunk::from_slice(data).ok().map(Written::DfuData)
                            } else if h == c.settings.handle {
                                control::Chunk::from_slice(data).ok().map(Written::Settings)
                            } else {
                                None
                            }
                        })
                    }
                    _ => None,
                };
                if let GattEvent::Read(r) = &event {
                    if r.handle() == c.trainers.handle && super::trainer::LIST_DIRTY.swap(false, Ordering::Relaxed) {
                        let _ = server.set(&c.trainers, &super::trainer::encode_list());
                    }
                    if r.handle() == c.settings.handle && control::SETTINGS_DIRTY.swap(false, Ordering::Relaxed) {
                        let bytes = crate::settings::get().rider_bytes();
                        let _ = server.set(&c.settings, &control::Chunk::from_slice(&bytes).unwrap_or_default());
                    }
                }
                // Image data and commands are handled before the write response, so
                // the page waits for flash writes and cannot outrun them.
                match &written {
                    Some(Written::DfuData(d)) => {
                        if let Err(e) = receiver.data(flash, d).await {
                            defmt::warn!("update data rejected: {}", e);
                        }
                    }
                    Some(Written::Command(d)) if d[..] != REBOOT => control::command(flash, d).await,
                    Some(Written::Settings(d)) => control::write_settings(flash, d).await,
                    _ => {}
                }
                match event.accept() {
                    Ok(reply) => reply.send().await,
                    Err(e) => defmt::warn!("GATT reply failed: {}", e),
                }
                match written {
                    // After the answer, so that the client's write completes.
                    Some(Written::Command(d)) if d[..] == REBOOT => {
                        Timer::after_millis(500).await;
                        cortex_m::peripheral::SCB::sys_reset();
                    }
                    Some(Written::FtmsControlPoint(data)) => {
                        let reply = control_point(&data).await;
                        if let Err(e) = cp.indicate_raw(conn, &reply, false).await {
                            defmt::warn!("control point indication failed: {}", e);
                        }
                    }
                    Some(Written::DfuControl(data)) => {
                        let (reply, after) = control::dfu_control(flash, receiver, &data).await;
                        if let Err(e) = c.dfu_control.indicate_raw(conn, &reply, false).await {
                            defmt::warn!("update indication failed: {}", e);
                        }
                        match after {
                            control::After::Nothing => {}
                            control::After::Reboot => {
                                Timer::after_millis(500).await;
                                cortex_m::peripheral::SCB::sys_reset();
                            }
                            control::After::Restore => {
                                Timer::after_millis(500).await;
                                // Holds the flash so no settings save runs during the copy.
                                let _flash = flash.lock().await;
                                crate::restore::commit();
                            }
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

/// How often the tuning aids' output is passed on.
const LAB_PERIOD: Duration = Duration::from_millis(50);
/// The status goes out every this many of those periods: four times a second.
const STATUS_EVERY: u8 = 5;

/// Sends the status four times a second. With the `lab` feature, any trace
/// samples, register values and captures the tuning aids have produced go out
/// in between, on the same characteristic.
async fn status(server: &Server<'_>, conn: &GattConnection<'_, '_, DefaultPacketPool>) {
    let status = &server.control.status;
    let mut n = 0u8;
    loop {
        if n.is_multiple_of(STATUS_EVERY) {
            let _ = status.notify(conn, &control::status(), true).await;
        }
        n = (n + 1) % STATUS_EVERY;
        #[cfg(feature = "lab")]
        lab_output(server, conn).await;
        Timer::after(LAB_PERIOD).await;
    }
}

#[cfg(feature = "lab")]
async fn lab_output(server: &Server<'_>, conn: &GattConnection<'_, '_, DefaultPacketPool>) {
    let status = &server.control.status;
    if let Some((reg, value)) = lab::REPLY.try_take() {
        let [lo, hi] = value.to_le_bytes();
        let _ = status
            .notify_raw(conn, &[lab::notification::REGISTER, reg, lo, hi], false)
            .await;
    }
    if let Some(capture) = lab::CAPTURE.try_take() {
        let _ = status.notify_raw(conn, &capture, false).await;
    }
    let max = (conn.raw().att_mtu() as usize).saturating_sub(3);
    let mut packet: control::Chunk = control::Chunk::new();
    let _ = packet.push(lab::notification::TRACE);
    while packet.len() + lab::SAMPLE_LEN <= max.min(packet.capacity()) {
        let Ok(sample) = lab::SAMPLES.try_receive() else { break };
        let _ = packet.extend_from_slice(&sample);
    }
    if packet.len() > 1 {
        let _ = status.notify_raw(conn, &packet, false).await;
    }
}

/// Acts on a control point write and returns the indication to send back.
async fn control_point(data: &[u8]) -> ftms::Value {
    defmt::info!("control point from app: {=[u8]:02x}", data);
    let Some(&opcode) = data.first() else {
        return ftms::Value::from_slice(&ftms::response(0, ftms::result::INVALID_PARAMETER)).unwrap_or_default();
    };
    // Only a connection that uses FTMS counts as a training app; the web page does not.
    behavior::APP_CONNECTED.store(true, Ordering::Relaxed);
    if let Some(grade) = ftms::simulation_grade(data) {
        behavior::send(behavior::Event::AppGrade(grade));
    }
    if let Some(target) = ftms::target(data) {
        LAST_TARGET.lock(|t| t.set(Some(target)));
    } else if matches!(opcode, op::RESET | op::STOP_OR_PAUSE) {
        LAST_TARGET.lock(|t| t.set(None));
    }
    if !TRAINER_CONNECTED.load(Ordering::Relaxed) {
        return ftms::Value::from_slice(&ftms::local_response(data)).unwrap_or_default();
    }
    while CP_RESPONSES.try_receive().is_ok() {}
    let Ok(forwarded) = ftms::Value::from_slice(data) else {
        return ftms::Value::from_slice(&ftms::response(opcode, ftms::result::INVALID_PARAMETER)).unwrap_or_default();
    };
    if TO_TRAINER.try_send(forwarded).is_err() {
        return ftms::Value::from_slice(&ftms::response(opcode, ftms::result::FAILED)).unwrap_or_default();
    }
    match with_timeout(TRAINER_RESPONSE_TIMEOUT, CP_RESPONSES.receive()).await {
        Ok(r) => r,
        Err(_) => {
            defmt::warn!("trainer did not answer control point op {=u8:#x}", opcode);
            let result = if opcode == op::SET_INDOOR_BIKE_SIMULATION {
                ftms::result::SUCCESS
            } else {
                ftms::result::FAILED
            };
            ftms::Value::from_slice(&ftms::response(opcode, result)).unwrap_or_default()
        }
    }
}

async fn forward(server: &Server<'_>, conn: &GattConnection<'_, '_, DefaultPacketPool>) {
    let max = (conn.raw().att_mtu() as usize).saturating_sub(3);
    loop {
        let Forward { ch, data } = TO_APP.receive().await;
        let value = &data[..data.len().min(max)];
        if value.len() < data.len() {
            defmt::warn!(
                "{} value of {} bytes cut to {} for the app",
                ch,
                data.len(),
                value.len()
            );
        }
        let f = &server.ftms;
        let r = match ch {
            Char::IndoorBikeData => f.indoor_bike_data.notify_raw(conn, value, false).await,
            Char::TrainingStatus => f.training_status.notify_raw(conn, value, true).await,
            Char::MachineStatus => f.machine_status.notify_raw(conn, value, false).await,
            Char::ControlPoint => Ok(()),
        };
        if let Err(e) = r {
            defmt::warn!("forwarding {} failed: {}", ch, e);
        }
    }
}
