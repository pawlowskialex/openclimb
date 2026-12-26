//! The trainer side: find an FTMS trainer, connect, mirror its fixed values
//! into our server, subscribe to its data, and relay control point traffic.

use core::cell::{Cell, RefCell};
use core::sync::atomic::{AtomicBool, Ordering};

use bt_hci::param::LeAdvReportsIter;
use embassy_futures::select::{Either, Either4, select, select4};
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Instant, Timer, with_deadline};
use heapless::Vec;
use trouble_host::prelude::*;

use super::ftms::{self, Server};
use super::{
    CLIENT_CHANGED, CLIENT_CONNECTED, CP_RESPONSES, CURRENT_TRAINER, Char, Forward, LAST_TARGET, TO_APP, TO_TRAINER,
    TRAINER_CONNECTED,
};

const SCAN_TIME: Duration = Duration::from_secs(4);
const RETRY_PAUSE: Duration = Duration::from_secs(3);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const PICKER_SCAN_TIME: Duration = Duration::from_secs(6);
/// The trainer stays connected this long after the phone or computer has
/// gone, so that an app that drops out and comes back finds it still there.
const KEEP_AFTER_CLIENT: Duration = Duration::from_secs(30);
/// Trainers not seen for this long drop out of the list, unless connected or pinned.
const SEEN_EXPIRY: Duration = Duration::from_secs(60);
const SEEN_MAX: usize = 8;
const NAME_MAX: usize = 16;
const LIST_FORMAT: u8 = 1;
/// Stands for "no trainer" where the list has an address type and address.
const NO_ADDRESS: [u8; 7] = [0xFF; 7];
/// How long to wait for the trainer to answer one of the Climb's own control
/// point writes.
const PRIVATE_COMMAND_TIMEOUT: Duration = Duration::from_secs(3);
/// Client Characteristic Configuration values.
const CCCD_NOTIFY: [u8; 2] = [1, 0];
const CCCD_INDICATE: [u8; 2] = [2, 0];

/// An FTMS trainer heard during a scan.
#[derive(Clone)]
pub struct Seen {
    addr: [u8; 6],
    kind: u8,
    rssi: i8,
    name: Vec<u8, NAME_MAX>,
    at: Instant,
}

pub static SEEN: Mutex<CriticalSectionRawMutex, RefCell<Vec<Seen, SEEN_MAX>>> = Mutex::new(RefCell::new(Vec::new()));
/// Set by the web page to list the trainers in range.
pub static SCAN_REQUEST: Signal<CriticalSectionRawMutex, ()> = Signal::new();
/// Set after pinning a different trainer, to drop the current one.
pub static RECONNECT: Signal<CriticalSectionRawMutex, ()> = Signal::new();
pub static PICKER_SCANNING: AtomicBool = AtomicBool::new(false);
/// The trainer list characteristic is rebuilt on its next read.
pub static LIST_DIRTY: AtomicBool = AtomicBool::new(true);

/// A name as kept in the list: its first NAME_MAX bytes.
fn short_name(name: &[u8]) -> Vec<u8, NAME_MAX> {
    Vec::from_slice(&name[..name.len().min(NAME_MAX)]).unwrap_or_default()
}

fn remember(r: &bt_hci::param::LeAdvReport<'_>) {
    let now = Instant::now();
    let addr = r.addr.into_inner();
    let name = ftms::local_name(r.data).map(short_name);
    SEEN.lock(|seen| {
        let mut seen = seen.borrow_mut();
        if let Some(e) = seen.iter_mut().find(|e| e.addr == addr) {
            e.rssi = r.rssi;
            e.at = now;
            if let Some(name) = name {
                e.name = name;
            }
            return;
        }
        if !ftms::advertises_ftms(r.data) {
            return;
        }
        let kind = r.addr_kind.into_inner();
        let entry = Seen {
            addr,
            kind,
            rssi: r.rssi,
            name: name.unwrap_or_default(),
            at: now,
        };
        // A full list drops the entry heard longest ago, the weakest of those.
        if seen.is_full()
            && let Some(i) = (0..seen.len()).min_by_key(|&i| (seen[i].at, seen[i].rssi))
        {
            seen.swap_remove(i);
        }
        let _ = seen.push(entry);
    });
}

fn put_addr(out: &mut Vec<u8, 244>, a: Option<([u8; 6], u8)>) {
    match a {
        Some((addr, kind)) => {
            let _ = out.push(kind);
            let _ = out.extend_from_slice(&addr);
        }
        None => {
            let _ = out.extend_from_slice(&NO_ADDRESS);
        }
    }
}

/// The trainer list as served to the web page; format in docs/ble-control.md.
pub fn encode_list() -> Vec<u8, 244> {
    let connected = CURRENT_TRAINER
        .lock(|c| c.get())
        .map(|a| (a.addr.into_inner(), a.kind.into_inner()));
    let pinned = crate::settings::get().trainer;
    let mut out: Vec<u8, 244> = Vec::new();
    let _ = out.push(LIST_FORMAT);
    put_addr(&mut out, connected);
    put_addr(&mut out, pinned);
    let now = Instant::now();
    SEEN.lock(|seen| {
        let seen = seen.borrow();
        let keep = |e: &&Seen| {
            now - e.at < SEEN_EXPIRY
                || connected.is_some_and(|(a, _)| a == e.addr)
                || pinned.is_some_and(|(a, _)| a == e.addr)
        };
        let _ = out.push(seen.iter().filter(keep).count() as u8);
        for e in seen.iter().filter(keep) {
            let _ = out.push(e.kind);
            let _ = out.extend_from_slice(&e.addr);
            let _ = out.push(e.rssi as u8);
            let _ = out.push(e.name.len() as u8);
            let _ = out.extend_from_slice(&e.name);
        }
    });
    out
}

/// Remembers the strongest FTMS advertiser seen while a scan is running.
pub struct Finder {
    own: Address,
    scanning: AtomicBool,
    best: Mutex<CriticalSectionRawMutex, Cell<Option<(Address, i8)>>>,
}

impl Finder {
    pub fn new(own: Address) -> Self {
        Self {
            own,
            scanning: AtomicBool::new(false),
            best: Mutex::new(Cell::new(None)),
        }
    }
}

impl EventHandler for Finder {
    fn on_adv_reports(&self, mut reports: LeAdvReportsIter<'_>) {
        while let Some(Ok(r)) = reports.next() {
            if r.addr == self.own.addr {
                continue;
            }
            remember(&r);
            if !self.scanning.load(Ordering::Relaxed) || !ftms::advertises_ftms(r.data) {
                continue;
            }
            if let Some((pinned, _)) = crate::settings::get().trainer
                && r.addr.into_inner() != pinned
            {
                continue;
            }
            let found = Address {
                kind: r.addr_kind,
                addr: r.addr,
            };
            self.best.lock(|b| match b.get() {
                Some((_, rssi)) if rssi >= r.rssi => {}
                _ => b.set(Some((found, r.rssi))),
            });
        }
    }
}

pub async fn run<C>(
    stack: &Stack<'_, C, DefaultPacketPool>,
    central: &mut Central<'_, C, DefaultPacketPool>,
    finder: &Finder,
    server: &Server<'_>,
) where
    C: Controller
        + bt_hci::controller::ControllerCmdSync<bt_hci::cmd::le::LeSetScanParams>
        + bt_hci::controller::ControllerCmdSync<bt_hci::cmd::le::LeClearFilterAcceptList>
        + bt_hci::controller::ControllerCmdSync<bt_hci::cmd::le::LeAddDeviceToFilterAcceptList>
        + bt_hci::controller::ControllerCmdAsync<bt_hci::cmd::le::LeCreateConn>,
{
    loop {
        TRAINER_CONNECTED.store(false, Ordering::Relaxed);
        client_connected().await;
        let Some(target) = scan(central, finder).await else {
            Timer::after(RETRY_PAUSE).await;
            continue;
        };
        defmt::info!("connecting to trainer {}", target);
        let filter = [target];
        let config = ConnectConfig {
            scan_config: ScanConfig {
                filter_accept_list: &filter,
                timeout: CONNECT_TIMEOUT,
                ..Default::default()
            },
            connect_params: Default::default(),
        };
        let conn = match central.connect(&config).await {
            Ok(c) => c,
            Err(e) => {
                defmt::warn!("trainer connect failed: {}", e);
                Timer::after(RETRY_PAUSE).await;
                continue;
            }
        };
        CURRENT_TRAINER.lock(|c| c.set(Some(target)));
        LIST_DIRTY.store(true, Ordering::Relaxed);
        RECONNECT.reset();
        let client = match GattClient::<C, DefaultPacketPool, 8>::new(stack, &conn).await {
            Ok(c) => c,
            Err(e) => {
                defmt::warn!("GATT client setup failed: {}", e);
                continue;
            }
        };
        let gatt_server = match conn.clone().with_attribute_server(server) {
            Ok(g) => g,
            Err(e) => {
                defmt::warn!("attaching GATT server to trainer link failed: {}", e);
                continue;
            }
        };
        let link = select4(
            client.task(),
            proxy(&client, server),
            connection_events(stack, &conn),
            answer_trainer_requests(&gatt_server),
        );
        match select4(link, picker_scans(central), RECONNECT.wait(), client_gone()).await {
            Either4::First(Either4::First(r)) => defmt::info!("trainer link closed: {}", r),
            Either4::First(Either4::Second(r)) => defmt::info!("trainer proxy ended: {}", r),
            Either4::First(_) => defmt::info!("trainer disconnected"),
            Either4::Second(()) => {}
            Either4::Third(()) => {
                defmt::info!("switching to the newly pinned trainer");
                conn.disconnect();
            }
            Either4::Fourth(()) => {
                defmt::info!("nothing is connected to the Climb; releasing the trainer");
                conn.disconnect();
            }
        }
        TRAINER_CONNECTED.store(false, Ordering::Relaxed);
        CURRENT_TRAINER.lock(|c| c.set(None));
        LIST_DIRTY.store(true, Ordering::Relaxed);
        Timer::after(RETRY_PAUSE).await;
    }
}

/// Returns once a phone or computer is connected to the Climb.
async fn client_connected() {
    while !CLIENT_CONNECTED.load(Ordering::Relaxed) {
        CLIENT_CHANGED.wait().await;
    }
}

/// Returns once no phone or computer has been connected to the Climb for
/// [`KEEP_AFTER_CLIENT`].
async fn client_gone() {
    loop {
        if CLIENT_CONNECTED.load(Ordering::Relaxed) {
            CLIENT_CHANGED.wait().await;
        } else if let Either::First(()) = select(Timer::after(KEEP_AFTER_CLIENT), CLIENT_CHANGED.wait()).await {
            return;
        }
    }
}

/// Some trainers act as a GATT client too and read the central's attributes
/// right after connecting; an unanswered request makes them drop the link when
/// the 30 s ATT timeout expires.
async fn answer_trainer_requests(conn: &GattConnection<'_, '_, DefaultPacketPool>) {
    loop {
        match conn.next().await {
            GattConnectionEvent::Disconnected { .. } => return,
            GattConnectionEvent::Gatt { event } => {
                defmt::info!("trainer made a GATT request");
                match event.accept() {
                    Ok(reply) => reply.send().await,
                    Err(e) => defmt::warn!("answering trainer failed: {}", e),
                }
            }
            _ => {}
        }
    }
}

/// The trainer asks for different connection parameters shortly after
/// connecting and drops the link after 30 s if the request goes unanswered.
async fn connection_events<C: Controller>(
    stack: &Stack<'_, C, DefaultPacketPool>,
    conn: &Connection<'_, DefaultPacketPool>,
) {
    loop {
        match conn.next().await {
            ConnectionEvent::Disconnected { .. } => return,
            ConnectionEvent::RequestConnectionParams(req) => {
                defmt::info!("trainer requested new connection parameters");
                if let Err(e) = req.accept(None, stack).await {
                    defmt::warn!("accepting connection parameters failed: {}", e);
                }
            }
            _ => {}
        }
    }
}

/// Scans on request while connected to a trainer, so the page can list
/// others. While not connected the search scan fills the list anyway.
async fn picker_scans<C>(central: &mut Central<'_, C, DefaultPacketPool>)
where
    C: Controller + bt_hci::controller::ControllerCmdSync<bt_hci::cmd::le::LeSetScanParams>,
{
    loop {
        SCAN_REQUEST.wait().await;
        let mut scanner = Scanner::new(central);
        let config = ScanConfig {
            active: true,
            interval: Duration::from_millis(160),
            window: Duration::from_millis(60),
            ..Default::default()
        };
        match scanner.scan(&config).await {
            Ok(session) => {
                PICKER_SCANNING.store(true, Ordering::Relaxed);
                Timer::after(PICKER_SCAN_TIME).await;
                session.stop().await;
            }
            Err(e) => defmt::warn!("picker scan failed: {}", e),
        }
        PICKER_SCANNING.store(false, Ordering::Relaxed);
        LIST_DIRTY.store(true, Ordering::Relaxed);
    }
}

async fn scan<C>(central: &mut Central<'_, C, DefaultPacketPool>, finder: &Finder) -> Option<Address>
where
    C: Controller + bt_hci::controller::ControllerCmdSync<bt_hci::cmd::le::LeSetScanParams>,
{
    finder.best.lock(|b| b.set(None));
    let mut scanner = Scanner::new(central);
    let config = ScanConfig {
        active: true,
        ..Default::default()
    };
    let session = match scanner.scan(&config).await {
        Ok(s) => s,
        Err(e) => {
            defmt::warn!("scan failed: {}", e);
            return None;
        }
    };
    finder.scanning.store(true, Ordering::Relaxed);
    let until = Instant::now() + SCAN_TIME;
    while Instant::now() < until && finder.best.lock(|b| b.get()).is_none() {
        Timer::after_millis(200).await;
    }
    Timer::after_millis(500).await;
    finder.scanning.store(false, Ordering::Relaxed);
    session.stop().await;
    LIST_DIRTY.store(true, Ordering::Relaxed);
    if SCAN_REQUEST.signaled() {
        SCAN_REQUEST.reset();
    }
    finder.best.lock(|b| b.get()).map(|(a, _)| a)
}

/// A control point write the Climb makes on its own behalf; the answer is not
/// passed on to the app.
async fn private_command<C: Controller, const M: usize>(
    client: &GattClient<'_, C, DefaultPacketPool, 8>,
    listener: &mut NotificationListener<'_, M>,
    cp: &Characteristic<[u8]>,
    data: &[u8],
) -> Result<Option<ftms::Value>, BleHostError<C::Error>> {
    client.write_characteristic(cp, data).await?;
    let deadline = Instant::now() + PRIVATE_COMMAND_TIMEOUT;
    loop {
        let Ok(n) = with_deadline(deadline, listener.next()).await else {
            return Ok(None);
        };
        if n.handle() == cp.handle {
            return Ok(ftms::Value::from_slice(n.as_ref()).ok());
        }
    }
}

async fn read_into<C: Controller, const N: usize>(
    client: &GattClient<'_, C, DefaultPacketPool, 8>,
    c: &Characteristic<[u8]>,
) -> Option<[u8; N]> {
    let mut buf = [0u8; 32];
    let n = client.read_characteristic(c, &mut buf).await.ok()?;
    (n >= N).then(|| buf[..N].try_into().unwrap())
}

async fn proxy<C: Controller>(
    client: &GattClient<'_, C, DefaultPacketPool, 8>,
    server: &Server<'_>,
) -> Result<(), BleHostError<C::Error>> {
    let services = client.services_by_uuid(&Uuid::new_short(ftms::SERVICE)).await?;
    let Some(service) = services.first().cloned() else {
        defmt::warn!("trainer has no FTMS service");
        return Ok(());
    };
    let find = |uuid: u16| {
        let service = &service;
        async move {
            client
                .characteristic_by_uuid::<[u8]>(service, &Uuid::new_short(uuid))
                .await
        }
    };
    let cp = find(ftms::CONTROL_POINT).await?;
    let bike_data = find(ftms::INDOOR_BIKE_DATA).await?;
    let training = find(ftms::TRAINING_STATUS).await.ok();
    let status = find(ftms::MACHINE_STATUS).await.ok();

    // Mirror the trainer's fixed values, so apps see its real capabilities.
    // They are stored too, because an app reads them before the trainer is
    // connected.
    let mut fixed = crate::settings::trainer_values();
    if let Ok(c) = find(ftms::FEATURE).await
        && let Some(v) = read_into(client, &c).await
    {
        fixed.feature = v;
    }
    if let Ok(c) = find(ftms::POWER_RANGE).await
        && let Some(v) = read_into(client, &c).await
    {
        fixed.power_range = v;
    }
    if let Ok(c) = find(ftms::RESISTANCE_RANGE).await
        && let Some(v) = read_into(client, &c).await
    {
        fixed.resistance_range = v;
    }
    fixed.serve(server);
    if crate::settings::set_trainer_values(fixed) {
        super::TRAINER_VALUES_CHANGED.signal(());
    }

    let mut listener = client.listen_all()?;
    let subscribe = |c: &Characteristic<[u8]>, indicate: bool| {
        let cccd = c.cccd_handle;
        async move {
            if let Some(h) = cccd {
                client
                    .write_handle(h, if indicate { &CCCD_INDICATE } else { &CCCD_NOTIFY })
                    .await?;
            }
            Ok::<_, BleHostError<C::Error>>(())
        }
    };
    subscribe(&cp, true).await?;
    subscribe(&bike_data, false).await?;
    if let Some(c) = &training {
        subscribe(c, false).await?;
    }
    if let Some(c) = &status {
        subscribe(c, false).await?;
    }
    match private_command(client, &mut listener, &cp, &[ftms::op::REQUEST_CONTROL]).await? {
        Some(r) => defmt::info!("trainer granted control: {=[u8]:02x}", r),
        None => defmt::warn!("trainer did not answer request control"),
    }
    // Writes queued for a trainer link that has gone are not for this one.
    while TO_TRAINER.try_receive().is_ok() {}
    // The app's last target goes out before its writes are passed on, and
    // once more if the app changed it meanwhile.
    let mut sent = None;
    for ready in [false, true] {
        let target = LAST_TARGET.lock(|t| {
            let target = t.take();
            t.set(target.clone());
            target
        });
        if target != sent
            && let Some(target) = &target
        {
            let r = private_command(client, &mut listener, &cp, target).await?;
            defmt::info!(
                "sent the app's last target {=[u8]:02x}, trainer answered {=[u8]:02x}",
                target,
                r.unwrap_or_default()
            );
        }
        sent = target;
        if !ready {
            TRAINER_CONNECTED.store(true, Ordering::Relaxed);
        }
    }
    defmt::info!("trainer ready");

    let kind = |handle: u16| {
        if handle == bike_data.handle {
            Some(Char::IndoorBikeData)
        } else if handle == cp.handle {
            Some(Char::ControlPoint)
        } else if training.as_ref().is_some_and(|c| c.handle == handle) {
            Some(Char::TrainingStatus)
        } else if status.as_ref().is_some_and(|c| c.handle == handle) {
            Some(Char::MachineStatus)
        } else {
            None
        }
    };

    loop {
        match select(listener.next(), TO_TRAINER.receive()).await {
            Either::First(n) => {
                let Some(ch) = kind(n.handle()) else { continue };
                let Ok(data) = ftms::Value::from_slice(n.as_ref()) else {
                    continue;
                };
                if ch == Char::ControlPoint {
                    defmt::info!("control point from trainer: {=[u8]:02x}", data);
                    let _ = CP_RESPONSES.try_send(data);
                } else {
                    if ch == Char::IndoorBikeData
                        && let Some(c) = ftms::cadence(&data)
                    {
                        crate::behavior::CADENCE.store(c, Ordering::Relaxed);
                        crate::behavior::CADENCE_AT.lock(|t| t.set(Some(Instant::now())));
                    }
                    let _ = TO_APP.try_send(Forward { ch, data });
                }
            }
            Either::Second(req) => {
                client.write_characteristic(&cp, &req[..]).await?;
            }
        }
    }
}
