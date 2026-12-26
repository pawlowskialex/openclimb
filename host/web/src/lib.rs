//! The web page's side: Web Bluetooth as an openclimb-link [`Host`], and the
//! [`Climb`] object the page calls. Everything that talks to the Climb is shared with
//! the command line through openclimb-link.

// Web Bluetooth only exists in the browser; elsewhere the crate is empty.
#![cfg(target_arch = "wasm32")]

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use futures::StreamExt;
use futures::channel::mpsc::unbounded;
use futures::channel::oneshot;
use js_sys::{Array, Function, JsString, Object, Reflect, Uint8Array};
use openclimb_link::bootstrap::{self, Bootstrap};
use openclimb_link::openclimb::{self as okl, Openclimb};
use openclimb_link::protocol::backup::Backup;
use openclimb_link::protocol::openclimb::{self as ok, Settings, Status, Trainers};
use openclimb_link::protocol::wahoo::{ANY_SOFTDEVICE, DFU_NAME, NAME_PREFIX};
use openclimb_link::{Conn, Error, Host, Inbox, Result, Target, Uuid, steps, wahoo};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::{future_to_promise, spawn_local};
use web_sys::{
    BluetoothDevice, BluetoothLeScanFilterInit, BluetoothRemoteGattCharacteristic, BluetoothRemoteGattServer,
    RequestDeviceOptions,
};

#[wasm_bindgen(inline_js = r#"
export function sleep_ms(ms) { return new Promise((r) => setTimeout(r, ms)); }
export function now_ms() { return performance.now(); }
export async function fetch_bytes(url) {
  const r = await fetch(url, { cache: "no-store" });
  if (!r.ok) throw new Error(`could not download ${url} (${r.status})`);
  return new Uint8Array(await r.arrayBuffer());
}
"#)]
extern "C" {
    fn sleep_ms(ms: u32) -> js_sys::Promise;
    fn now_ms() -> f64;
    fn fetch_bytes(url: &str) -> js_sys::Promise;
}

fn js_error(v: JsValue) -> Error {
    let msg = Reflect::get(&v, &"message".into())
        .ok()
        .and_then(|m| m.as_string())
        .or_else(|| v.as_string())
        .unwrap_or_else(|| format!("{v:?}"));
    Error(msg)
}

fn to_js(e: Error) -> JsValue {
    js_sys::Error::new(&e.0).into()
}

/// The page's callbacks: log(msg), status(msg), progress(done, total),
/// firmware(name), saveBackup(name, bytes, deviceId), onStatus(status),
/// onDisconnect(). firmware and saveBackup return promises.
pub struct Web {
    ui: JsValue,
}

impl Web {
    fn call(&self, name: &str, args: &[JsValue]) -> Option<JsValue> {
        let f: Function = Reflect::get(&self.ui, &name.into()).ok()?.dyn_into().ok()?;
        let args: Array = args.iter().collect();
        f.apply(&self.ui, &args).ok()
    }

    /// The browser's device list, showing everything that matches any target.
    async fn choose_among(&self, targets: &[&Target]) -> Result<BluetoothDevice> {
        let bt = web_sys::window()
            .and_then(|w| w.navigator().bluetooth())
            .ok_or("this browser cannot use Bluetooth")?;
        let mut filters = Vec::new();
        let mut services: Vec<JsString> = Vec::new();
        for t in targets {
            if let Some(n) = t.name {
                let f = BluetoothLeScanFilterInit::new();
                f.set_name(n);
                filters.push(f);
            }
            if let Some(n) = t.name_prefix {
                let f = BluetoothLeScanFilterInit::new();
                f.set_name_prefix(n);
                filters.push(f);
            }
            if let Some(s) = t.service {
                let f = BluetoothLeScanFilterInit::new();
                f.set_services(&[JsString::from(s.to_string())]);
                filters.push(f);
            }
            services.extend(t.services.iter().map(|u| JsString::from(u.to_string())));
        }
        let options = RequestDeviceOptions::new();
        options.set_filters(&filters);
        options.set_optional_services(&services);
        bt.request_device(&options).await.map_err(js_error)
    }
}

impl Host for Web {
    type Device = BluetoothDevice;
    type Conn = WebConn;

    async fn choose(&self, t: &Target) -> Result<BluetoothDevice> {
        self.choose_among(&[t]).await
    }

    async fn again(&self, previous: &BluetoothDevice, _t: &Target) -> Result<BluetoothDevice> {
        Ok(previous.clone())
    }

    async fn connect(&self, device: &BluetoothDevice, t: &Target) -> Result<WebConn> {
        let gatt = device.gatt().ok_or("the device has no GATT server")?;
        let mut attempt = 0;
        let server: BluetoothRemoteGattServer = loop {
            match gatt.connect().await {
                Ok(s) => break s,
                Err(e) if attempt < 4 => {
                    self.log(&format!("connecting again ({})", js_error(e)));
                    attempt += 1;
                    self.sleep(2000).await;
                }
                Err(e) => return Err(js_error(e)),
            }
        };
        let mut chars = HashMap::new();
        for (i, s) in t.services.iter().enumerate() {
            let service = match server.get_primary_service_with_str(&s.to_string()).await {
                Ok(service) => service,
                // Services after the first are only there in some modes.
                Err(_) if i > 0 => continue,
                Err(e) => {
                    server.disconnect();
                    return Err(Error(format!(
                        "{} does not show the expected service ({}). If it should, this computer may be \
                         showing a service list it remembered for the same address: turn Bluetooth off and on",
                        t.what,
                        js_error(e)
                    )));
                }
            };
            let list = service.get_characteristics().await.map_err(js_error)?;
            for c in list.iter() {
                if let Ok(u) = Uuid::parse_str(&c.uuid()) {
                    chars.insert(u, c);
                }
            }
        }
        Ok(WebConn {
            server,
            chars,
            listeners: RefCell::default(),
            last: RefCell::default(),
        })
    }

    async fn sleep(&self, ms: u32) {
        let _ = sleep_ms(ms).await;
    }

    fn now_ms(&self) -> f64 {
        now_ms()
    }

    fn unix_time(&self) -> u64 {
        (js_sys::Date::now() / 1000.0) as u64
    }

    fn log(&self, msg: &str) {
        self.call("log", &[msg.into()]);
    }

    fn status(&self, msg: &str) {
        self.call("status", &[msg.into()]);
    }

    fn progress(&self, done: usize, total: usize) {
        self.call("progress", &[(done as f64).into(), (total as f64).into()]);
    }

    async fn firmware(&self, name: &str) -> Result<Vec<u8>> {
        let r = self
            .call("firmware", &[name.into()])
            .ok_or("the page cannot provide the firmware")?;
        let bytes = r.unchecked_into::<js_sys::Promise>().await.map_err(js_error)?;
        Ok(Uint8Array::new(&bytes).to_vec())
    }

    async fn download(&self, url: &str) -> Result<Vec<u8>> {
        let v = fetch_bytes(url).await.map_err(js_error)?;
        Ok(Uint8Array::new(&v).to_vec())
    }

    async fn save_backup(&self, backup: &Backup, encoded: &[u8]) -> Result<()> {
        steps::check_backup(backup)?;
        let id = bootstrap::hex(&backup.device_id);
        let date = js_sys::Date::new_0().to_iso_string().as_string().unwrap_or_default();
        let name = format!("climb-{id}-{}.okbackup", &date[..10.min(date.len())]);
        let bytes = Uint8Array::from(encoded);
        let r = self
            .call("saveBackup", &[name.into(), bytes.into(), id.into()])
            .ok_or("the page cannot save the backup")?;
        if let Ok(p) = r.dyn_into::<js_sys::Promise>() {
            p.await.map_err(js_error)?;
        }
        Ok(())
    }
}

type Listener = Closure<dyn FnMut(web_sys::Event)>;

pub struct WebConn {
    server: BluetoothRemoteGattServer,
    chars: HashMap<Uuid, BluetoothRemoteGattCharacteristic>,
    /// Kept so the notification handlers live as long as the connection.
    listeners: RefCell<Vec<Listener>>,
    /// Resolves when the operation queued last is over.
    last: RefCell<Option<oneshot::Receiver<()>>>,
}

impl WebConn {
    /// Waits for the operations queued before this one; the next one runs when
    /// the result is dropped. Browsers reject a GATT operation while another
    /// is running, which would lose a stop command sent right after a start.
    async fn turn(&self) -> oneshot::Sender<()> {
        let (done, next) = oneshot::channel();
        let before = self.last.borrow_mut().replace(next);
        if let Some(before) = before {
            let _ = before.await;
        }
        done
    }

    fn ch(&self, u: Uuid) -> Result<&BluetoothRemoteGattCharacteristic> {
        self.chars
            .get(&u)
            .ok_or_else(|| Error(format!("characteristic {u} not found")))
    }
}

fn data_view_bytes(dv: &js_sys::DataView) -> Vec<u8> {
    Uint8Array::new_with_byte_offset_and_length(&dv.buffer(), dv.byte_offset() as u32, dv.byte_length() as u32).to_vec()
}

impl Conn for WebConn {
    async fn write(&self, c: Uuid, data: &[u8], with_response: bool) -> Result<()> {
        let ch = self.ch(c)?;
        let _turn = self.turn().await;
        let p = if with_response {
            ch.write_value_with_response_with_u8_slice(data)
        } else {
            ch.write_value_without_response_with_u8_slice(data)
        }
        .map_err(js_error)?;
        p.await.map(|_| ()).map_err(js_error)
    }

    async fn read(&self, c: Uuid) -> Result<Vec<u8>> {
        let ch = self.ch(c)?;
        let _turn = self.turn().await;
        let dv = ch.read_value().await.map_err(js_error)?;
        Ok(data_view_bytes(&dv))
    }

    async fn subscribe(&self, c: Uuid) -> Result<Inbox> {
        let ch = self.ch(c)?;
        let (tx, rx) = unbounded();
        let listener = Closure::<dyn FnMut(web_sys::Event)>::new(move |e: web_sys::Event| {
            let Some(target) = e.target() else { return };
            let ch: BluetoothRemoteGattCharacteristic = target.unchecked_into();
            if let Some(dv) = ch.value() {
                let _ = tx.unbounded_send(data_view_bytes(&dv));
            }
        });
        ch.add_event_listener_with_callback("characteristicvaluechanged", listener.as_ref().unchecked_ref())
            .map_err(js_error)?;
        self.listeners.borrow_mut().push(listener);
        let _turn = self.turn().await;
        ch.start_notifications().await.map_err(js_error)?;
        Ok(Inbox(rx))
    }

    async fn disconnect(&self) {
        self.server.disconnect();
    }
}

fn run<F>(f: F) -> js_sys::Promise
where
    F: Future<Output = Result<JsValue>> + 'static,
{
    future_to_promise(async move { f.await.map_err(to_js) })
}

fn obj(fields: &[(&str, JsValue)]) -> JsValue {
    let o = Object::new();
    for (k, v) in fields {
        let _ = Reflect::set(&o, &(*k).into(), v);
    }
    o.into()
}

fn opt<T: Into<JsValue>>(v: Option<T>) -> JsValue {
    v.map_or(JsValue::NULL, Into::into)
}

#[derive(Default)]
struct State {
    /// The Climb running Wahoo's firmware; Wahoo's update mode uses its address.
    wahoo: Option<BluetoothDevice>,
    dfu: Option<BluetoothDevice>,
    setup: Option<BluetoothDevice>,
    openclimb: Option<BluetoothDevice>,
    /// Open between the backup and the switch.
    bootstrap: Option<Bootstrap<WebConn>>,
    session: Option<Rc<Openclimb<WebConn>>>,
    backup: Option<Backup>,
    /// Wahoo's 1.0.4 firmware file.
    stock: Option<Vec<u8>>,
    trainers: Trainers,
}

/// A KICKR CLIMB, whichever firmware it runs. Only `choose` opens the
/// browser's device list, so it has to be called right after a click.
#[wasm_bindgen]
pub struct Climb {
    web: Rc<Web>,
    st: Rc<RefCell<State>>,
}

impl Climb {
    fn session(&self) -> Result<Rc<Openclimb<WebConn>>> {
        self.st.borrow().session.clone().ok_or_else(|| "not connected".into())
    }

    fn send(&self, c: Vec<u8>) -> js_sys::Promise {
        let s = self.session();
        run(async move {
            s?.command(&c).await?;
            Ok(JsValue::UNDEFINED)
        })
    }
}

/// Whether a Climb listed under the name of Wahoo's firmware is in Wahoo's
/// update mode. That mode uses the same address as the firmware, and a system
/// that remembers the firmware's name for the address goes on showing it.
async fn in_update_mode(web: &Web, device: &BluetoothDevice) -> bool {
    let Some(gatt) = device.gatt() else { return false };
    let Ok(server) = gatt.connect().await else { return false };
    let service = wahoo::dfu_target().services[0].to_string();
    let found = server.get_primary_service_with_str(&service).await.is_ok();
    server.disconnect();
    web.sleep(500).await;
    if found {
        web.log("the Climb is listed under its old name but is in Wahoo's update mode");
    }
    found
}

/// Wahoo's firmware file: the one loaded or found in a backup, or downloaded
/// once.
async fn stock_file(web: &Web, st: &RefCell<State>) -> Result<Vec<u8>> {
    let kept = st.borrow().stock.clone();
    let file = wahoo::stock_file(web, kept).await?;
    st.borrow_mut().stock = Some(file.clone());
    Ok(file)
}

#[wasm_bindgen]
impl Climb {
    #[wasm_bindgen(constructor)]
    pub fn new(ui: JsValue) -> Climb {
        Climb {
            web: Rc::new(Web { ui }),
            st: Rc::default(),
        }
    }

    /// Lets the user choose a Climb in this state ("wahoo", "dfu", "setup" or
    /// "openclimb"), or in any of them ("any"); resolves to the state.
    pub fn choose(&self, state: String) -> js_sys::Promise {
        let (web, st) = (self.web.clone(), self.st.clone());
        run(async move {
            let all = [
                ("wahoo", wahoo::stock_target()),
                ("dfu", wahoo::dfu_target()),
                ("setup", bootstrap::target()),
                ("openclimb", okl::target()),
            ];
            let targets: Vec<&Target> = all
                .iter()
                .filter(|(k, _)| state == "any" || *k == state)
                .map(|(_, t)| t)
                .collect();
            let d = web.choose_among(&targets).await?;
            let name = d.name().unwrap_or_default();
            let state = match name.as_str() {
                _ if state != "any" => state.as_str(),
                ok::NAME => "openclimb",
                DFU_NAME => "dfu",
                n if n.starts_with(NAME_PREFIX) && in_update_mode(&web, &d).await => "dfu",
                n if n.starts_with(NAME_PREFIX) => "wahoo",
                _ => "setup",
            };
            let mut s = st.borrow_mut();
            match state {
                "openclimb" => s.openclimb = Some(d),
                "dfu" => s.dfu = Some(d),
                "wahoo" => s.wahoo = Some(d),
                _ => {
                    s.setup = Some(d);
                    s.bootstrap = None;
                }
            }
            Ok(state.into())
        })
    }

    // Installing openclimb.

    #[wasm_bindgen(js_name = installStart)]
    pub fn install_start(&self) -> js_sys::Promise {
        let (web, st) = (self.web.clone(), self.st.clone());
        run(async move {
            let d = st.borrow().wahoo.clone().ok_or("choose the Climb first")?;
            let kept = st.borrow().stock.clone();
            let file = steps::install_start(&*web, &d, kept).await?;
            st.borrow_mut().stock = Some(file);
            Ok(JsValue::UNDEFINED)
        })
    }

    #[wasm_bindgen(js_name = installBackup)]
    pub fn install_backup(&self) -> js_sys::Promise {
        let (web, st) = (self.web.clone(), self.st.clone());
        run(async move {
            let d = st.borrow().setup.clone().ok_or("choose openclimb setup first")?;
            let kept = st.borrow().stock.clone();
            let (session, backup) = steps::install_backup(&*web, &d, kept).await?;
            let mut s = st.borrow_mut();
            s.bootstrap = Some(session);
            s.backup = Some(backup);
            Ok(JsValue::UNDEFINED)
        })
    }

    #[wasm_bindgen(js_name = installSwitch)]
    pub fn install_switch(&self) -> js_sys::Promise {
        let (web, st) = (self.web.clone(), self.st.clone());
        run(async move {
            let d = st.borrow().setup.clone().ok_or("choose openclimb setup first")?;
            if st.borrow().backup.is_none() {
                return Err("make the backup first".into());
            }
            let open = st.borrow_mut().bootstrap.take();
            let mut bs = match open {
                Some(b) => b,
                None => Bootstrap::open(&*web, &d).await?,
            };
            let r = steps::install_switch(&*web, &mut bs, &d).await;
            bs.conn.disconnect().await;
            r.map(|_| JsValue::UNDEFINED)
        })
    }

    /// Gives the connected openclimb the factory calibration from the backup
    /// made or loaded in this page.
    #[wasm_bindgen(js_name = applyCalibration)]
    pub fn apply_calibration(&self) -> js_sys::Promise {
        let (s, web, st) = (self.session(), self.web.clone(), self.st.clone());
        run(async move {
            let s = s?;
            let b = st.borrow().backup.clone().ok_or("no backup in this page")?;
            if s.device_id(&*web).await? != b.device_id {
                return Err("this backup is from another Climb".into());
            }
            let mut want = s.settings().await?;
            (want.pot_min, want.pot_max) = b.pot_calibration()?;
            let kept = s.set_settings(&*web, &want).await?;
            web.log(&format!(
                "factory calibration {}–{} applied",
                kept.pot_min, kept.pot_max
            ));
            Ok(settings_js(&kept))
        })
    }

    // Returning to Wahoo's firmware.

    /// Checks a backup file and keeps it for the next steps.
    #[wasm_bindgen(js_name = loadBackup)]
    pub fn load_backup(&self, bytes: &[u8]) -> core::result::Result<JsValue, JsValue> {
        let b = Backup::decode(bytes).map_err(|e| to_js(e.into()))?;
        steps::check_backup(&b).map_err(to_js)?;
        let info = obj(&[
            ("deviceId", bootstrap::hex(&b.device_id).into()),
            ("created", (b.created as f64 * 1000.0).into()),
            ("hasStock", b.stock_file().is_some().into()),
        ]);
        let mut s = self.st.borrow_mut();
        if s.stock.is_none() {
            s.stock = b.stock_file().map(<[u8]>::to_vec);
        }
        s.backup = Some(b);
        Ok(info)
    }

    /// Downloads and checks everything a return needs, before it starts.
    #[wasm_bindgen(js_name = prepareReturn)]
    pub fn prepare_return(&self) -> js_sys::Promise {
        let (web, st) = (self.web.clone(), self.st.clone());
        run(async move {
            web.firmware(steps::BOOTSTRAP).await?;
            stock_file(&web, &st).await?;
            Ok(JsValue::UNDEFINED)
        })
    }

    /// Uses this copy of Wahoo's firmware file instead of downloading it.
    #[wasm_bindgen(js_name = loadStock)]
    pub fn load_stock(&self, file: Vec<u8>) -> js_sys::Promise {
        let (web, st) = (self.web.clone(), self.st.clone());
        run(async move {
            wahoo::stock_app(&*web, Some(file.clone())).await?;
            st.borrow_mut().stock = Some(file);
            Ok(JsValue::UNDEFINED)
        })
    }

    #[wasm_bindgen(js_name = returnStage)]
    pub fn return_stage(&self) -> js_sys::Promise {
        let (s, web, st) = (self.session(), self.web.clone(), self.st.clone());
        run(async move {
            let s = s?;
            let b = st.borrow().backup.clone().ok_or("choose the backup first")?;
            steps::check_backup(&b)?;
            s.return_to_wahoo(&*web, &b, false).await?;
            st.borrow_mut().session = None;
            s.conn.disconnect().await;
            web.sleep(8000).await;
            Ok(JsValue::UNDEFINED)
        })
    }

    #[wasm_bindgen(js_name = returnBootstrap)]
    pub fn return_bootstrap(&self) -> js_sys::Promise {
        let (web, st) = (self.web.clone(), self.st.clone());
        run(async move {
            let d = st.borrow().dfu.clone().ok_or("choose DFU first")?;
            steps::return_bootstrap(&*web, &d).await?;
            Ok(JsValue::UNDEFINED)
        })
    }

    /// Restores the backed-up data and sends Wahoo's firmware. Resolves to
    /// false if the Climb now waits in Wahoo's update mode, which this page has
    /// not seen yet: choose "dfu", then call `sendStock`.
    #[wasm_bindgen(js_name = returnFinish)]
    pub fn return_finish(&self) -> js_sys::Promise {
        let (web, st) = (self.web.clone(), self.st.clone());
        run(async move {
            let (d, b, dfu) = {
                let s = st.borrow();
                (s.setup.clone(), s.backup.clone(), s.dfu.clone())
            };
            let d = d.ok_or("choose openclimb setup first")?;
            let b = b.ok_or("choose the backup first")?;
            let app = wahoo::stock_app(&*web, Some(stock_file(&web, &st).await?)).await?;
            let mut bs = Bootstrap::open(&*web, &d).await?;
            if bs.info.device_id != b.device_id {
                bs.conn.disconnect().await;
                return Err("this backup is from another Climb".into());
            }
            bs.restore_data(&*web, &b).await?;
            bs.reboot_to_wahoo_dfu(&*web).await?;
            let Some(dfu) = dfu else {
                return Ok(false.into());
            };
            web.sleep(3000).await;
            wahoo::upload(&*web, &dfu, &app, ANY_SOFTDEVICE, true).await?;
            Ok(true.into())
        })
    }

    /// Puts Wahoo's firmware back before openclimb was installed. Resolves
    /// like `returnFinish`.
    pub fn cancel(&self) -> js_sys::Promise {
        let (web, st) = (self.web.clone(), self.st.clone());
        run(async move {
            let stock = stock_file(&web, &st).await?;
            let (open, d, wahoo_device) = {
                let mut s = st.borrow_mut();
                (s.bootstrap.take(), s.setup.clone(), s.wahoo.clone())
            };
            let mut bs = match open {
                Some(b) => b,
                None => Bootstrap::open(&*web, &d.ok_or("choose openclimb setup first")?).await?,
            };
            match wahoo_device {
                Some(w) => {
                    steps::cancel(&*web, &mut bs, &w, Some(stock)).await?;
                    Ok(true.into())
                }
                None => {
                    bs.reboot_to_wahoo_dfu(&*web).await?;
                    Ok(false.into())
                }
            }
        })
    }

    #[wasm_bindgen(js_name = sendStock)]
    pub fn send_stock(&self) -> js_sys::Promise {
        let (web, st) = (self.web.clone(), self.st.clone());
        run(async move {
            let d = st.borrow().dfu.clone().ok_or("choose DFU first")?;
            let app = wahoo::stock_app(&*web, Some(stock_file(&web, &st).await?)).await?;
            wahoo::upload(&*web, &d, &app, ANY_SOFTDEVICE, true).await?;
            Ok(JsValue::UNDEFINED)
        })
    }

    // A Climb running openclimb.

    /// Connects to the openclimb chosen last, also after it restarted.
    /// Resolves to {version, deviceId}; status updates go to ui.onStatus.
    pub fn open(&self) -> js_sys::Promise {
        let (web, st) = (self.web.clone(), self.st.clone());
        run(async move {
            let d = st.borrow().openclimb.clone().ok_or("choose the Climb first")?;
            st.borrow_mut().session = None;
            let session = Rc::new(Openclimb::open(&*web, &d).await?);
            let version = session.firmware_version().await.unwrap_or_else(|_| "?".into());
            let id = session.device_id(&*web).await.ok().map(|i| bootstrap::hex(&i));
            let mut stream = session.status_stream().await?;
            if let Ok(s) = session.status().await {
                web.call("onStatus", &[status_js(&s)]);
            }
            let w = web.clone();
            let gone = Closure::<dyn FnMut()>::new(move || {
                w.call("onDisconnect", &[]);
            });
            let _ = Reflect::set(&d, &"ongattserverdisconnected".into(), gone.as_ref());
            gone.forget();
            st.borrow_mut().session = Some(session);
            spawn_local(async move {
                while let Some(raw) = stream.0.next().await {
                    if let Some(s) = Status::decode(&raw) {
                        web.call("onStatus", &[status_js(&s)]);
                    }
                }
            });
            Ok(obj(&[("version", version.into()), ("deviceId", opt(id))]))
        })
    }

    pub fn disconnect(&self) -> js_sys::Promise {
        let session = self.st.borrow_mut().session.take();
        run(async move {
            if let Some(s) = session {
                s.conn.disconnect().await;
            }
            Ok(JsValue::UNDEFINED)
        })
    }

    pub fn grade(&self, percent: f64) -> js_sys::Promise {
        self.send(ok::grade((percent * 100.0).round() as i16))
    }

    pub fn follow(&self) -> js_sys::Promise {
        self.send(vec![ok::cmd::MODE, 0])
    }

    pub fn hold(&self) -> js_sys::Promise {
        self.send(vec![ok::cmd::MODE, 1])
    }

    pub fn level(&self) -> js_sys::Promise {
        self.send(vec![ok::cmd::LEVEL])
    }

    #[wasm_bindgen(js_name = clearFault)]
    pub fn clear_fault(&self) -> js_sys::Promise {
        self.send(vec![ok::cmd::CLEAR_FAULT])
    }

    #[wasm_bindgen(js_name = setLevelHere)]
    pub fn set_level_here(&self) -> js_sys::Promise {
        self.send(vec![ok::cmd::SET_LEVEL_HERE])
    }

    /// Moves to both end stops; the status mode is 2 until it is done.
    pub fn calibrate(&self) -> js_sys::Promise {
        self.send(vec![ok::cmd::CALIBRATE])
    }

    pub fn reboot(&self) -> js_sys::Promise {
        self.send(vec![ok::cmd::REBOOT])
    }

    /// 1 up, 2 down, 0 stop.
    pub fn jog(&self, direction: u8) -> js_sys::Promise {
        self.send(vec![ok::cmd::JOG, direction])
    }

    #[wasm_bindgen(js_name = forgetTrainer)]
    pub fn forget_trainer(&self) -> js_sys::Promise {
        self.send(vec![ok::cmd::FORGET_TRAINER])
    }

    pub fn settings(&self) -> js_sys::Promise {
        let s = self.session();
        run(async move { Ok(settings_js(&s?.settings().await?)) })
    }

    /// Stores the settings and resolves to what the Climb kept; rejects if a
    /// value was out of range.
    #[wasm_bindgen(js_name = saveSettings)]
    pub fn save_settings(&self, settings: JsValue) -> js_sys::Promise {
        let (s, web) = (self.session(), self.web.clone());
        run(async move {
            let want = settings_from_js(&settings)?;
            Ok(settings_js(&s?.set_settings(&*web, &want).await?))
        })
    }

    pub fn trainers(&self) -> js_sys::Promise {
        let (s, st) = (self.session(), self.st.clone());
        run(async move {
            let t = s?.trainers().await?;
            let js = trainers_js(&t);
            st.borrow_mut().trainers = t;
            Ok(js)
        })
    }

    #[wasm_bindgen(js_name = scanTrainers)]
    pub fn scan_trainers(&self) -> js_sys::Promise {
        let (s, st, web) = (self.session(), self.st.clone(), self.web.clone());
        run(async move {
            let t = s?.scan_trainers(&*web).await?;
            let js = trainers_js(&t);
            st.borrow_mut().trainers = t;
            Ok(js)
        })
    }

    /// Pins the trainer at this index of the last list.
    pub fn pick(&self, index: usize) -> js_sys::Promise {
        let t = self.st.borrow().trainers.list.get(index).cloned();
        match t {
            Some(t) => self.send(t.pin_command()),
            None => run(async { Err("no such trainer".into()) }),
        }
    }

    /// Why openclimb last restarted, in words.
    #[wasm_bindgen(js_name = lastReset)]
    pub fn last_reset(&self) -> js_sys::Promise {
        let (s, web) = (self.session(), self.web.clone());
        run(async move { Ok(s?.last_reset(&*web).await?.describe().into()) })
    }

    pub fn update(&self, image: Vec<u8>) -> js_sys::Promise {
        let (s, web) = (self.session(), self.web.clone());
        run(async move {
            s?.update(&*web, &image).await?;
            Ok(JsValue::UNDEFINED)
        })
    }
}

fn status_js(s: &Status) -> JsValue {
    obj(&[
        ("trainerConnected", s.trainer_connected.into()),
        ("trainerPinned", s.trainer_pinned.into()),
        ("scanning", s.scanning.into()),
        ("pot", s.pot.into()),
        ("grade", (s.grade as f64 / 100.0).into()),
        ("target", opt(s.target.map(|v| v as f64 / 100.0))),
        ("drive", s.drive_name().into()),
        ("duty", s.duty.into()),
        ("fault", s.fault.into()),
        ("faultName", s.fault_name().into()),
        ("driverFaults", s.driver_faults.into()),
        ("uptime", s.uptime_s.into()),
        ("mode", s.mode.into()),
        ("modeName", s.mode_name().into()),
        ("levelled", s.levelled.into()),
        ("appConnected", s.app_connected.into()),
        ("offset", (s.offset as f64 / 100.0).into()),
        ("appGrade", opt(s.app_grade.map(|v| v as f64 / 100.0))),
        ("cadence", opt(s.cadence)),
    ])
}

const SETTING_FIELDS: [&str; 12] = [
    "intensity",
    "descentIntensity",
    "speed",
    "deadband",
    "autoLevelS",
    "ledBrightness",
    "maxGrade",
    "minGrade",
    "wheelbaseMm",
    "level",
    "potMin",
    "potMax",
];

fn settings_js(s: &Settings) -> JsValue {
    let v: [f64; 12] = [
        s.intensity as f64,
        s.descent_intensity as f64,
        s.speed as f64,
        s.deadband as f64,
        s.auto_level_s as f64,
        s.led_brightness as f64,
        s.max_grade as f64,
        s.min_grade as f64,
        s.wheelbase_mm as f64,
        s.level as f64,
        s.pot_min as f64,
        s.pot_max as f64,
    ];
    let fields: Vec<(&str, JsValue)> = SETTING_FIELDS.iter().zip(v).map(|(k, v)| (*k, v.into())).collect();
    obj(&fields)
}

fn settings_from_js(o: &JsValue) -> Result<Settings> {
    let get = |k: &str| -> Result<f64> {
        Reflect::get(o, &k.into())
            .ok()
            .and_then(|v| v.as_f64())
            .map(f64::round)
            .ok_or_else(|| Error(format!("setting {k} missing")))
    };
    Ok(Settings {
        intensity: get("intensity")? as u16,
        descent_intensity: get("descentIntensity")? as u16,
        speed: get("speed")? as u8,
        deadband: get("deadband")? as u8,
        auto_level_s: get("autoLevelS")? as u8,
        led_brightness: get("ledBrightness")? as u8,
        max_grade: get("maxGrade")? as i16,
        min_grade: get("minGrade")? as i16,
        wheelbase_mm: get("wheelbaseMm")? as u16,
        level: get("level")? as u16,
        pot_min: get("potMin")? as u16,
        pot_max: get("potMax")? as u16,
    })
}

fn trainers_js(t: &Trainers) -> JsValue {
    t.list
        .iter()
        .enumerate()
        .map(|(i, x)| {
            obj(&[
                ("index", (i as u32).into()),
                ("name", x.name.clone().into()),
                ("address", x.address().into()),
                ("rssi", x.rssi.into()),
                ("connected", (t.connected == Some(x.addr)).into()),
                ("pinned", (t.pinned == Some(x.addr)).into()),
            ])
        })
        .collect::<Array>()
        .into()
}
