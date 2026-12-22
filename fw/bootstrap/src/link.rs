//! The bootstrap's Bluetooth service, on the resident SoftDevice. Protocol in
//! docs/bootstrap.md.

use crate::hw::{self, PAGE};
use crate::install::{self, Request};
use crate::sd::{self, evt, ptr, svc};

const NAME: &[u8] = b"openclimb setup";
/// 6f6b01XX-5d3c-4a8e-9b1f-2c7e4d6a8b90, least significant byte first, with
/// the 16-bit part (bytes 12-13) zero.
const BASE_UUID: [u8; 16] = [
    0x90, 0x8b, 0x6a, 0x4d, 0x7e, 0x2c, 0x1f, 0x9b, 0x8e, 0x4a, 0x3c, 0x5d, 0x00, 0x00, 0x6b, 0x6f,
];
const SERVICE: u16 = 0x0100;
const CONTROL: u16 = 0x0101;
const DATA: u16 = 0x0102;
const READOUT: u16 = 0x0103;
const INFO: u16 = 0x0104;

const VERSION: [u8; 3] = [0, 1, 2];
const PROTOCOL: u8 = 1;
const MTU: u16 = 247;
const DEFAULT_MTU: u16 = 23;
/// Keeps the address apart from the one Wahoo's firmware and openclimb use,
/// so hosts do not reuse a cached service layout.
const ADDRESS_SALT: u8 = 0xB5;

pub mod cmd {
    pub const READ: u8 = 0x02;
    pub const CRC: u8 = 0x03;
    pub const WRITE_BEGIN: u8 = 0x05;
    pub const WRITE_END: u8 = 0x06;
    pub const INSTALL: u8 = 0x07;
    pub const REBOOT_TO_WAHOO_DFU: u8 = 0x08;
    pub const REBOOT: u8 = 0x09;
    pub const RESPONSE: u8 = 0x80;
}

#[derive(Clone, Copy)]
#[repr(u8)]
enum Status {
    Ok = 0,
    BadCommand = 1,
    NotAllowed = 2,
    Flash = 3,
    Crc = 4,
    NoWrite = 5,
    Notify = 6,
}

/// A readout marks an erased page with this bit in the address instead of
/// sending its bytes.
const ERASED_FLAG: u32 = 1 << 31;

struct Handles {
    control: u16,
    data: u16,
    readout: u16,
    info: u16,
}

struct Read {
    addr: u32,
    end: u32,
    next: u32,
    crc: u32,
}

struct Write {
    start: u32,
    next: u32,
    end: u32,
    crc: u32,
    fill: usize,
}

pub struct Link {
    h: Handles,
    conn: u16,
    mtu: u16,
    read: Option<Read>,
    write: Option<Write>,
    /// Commands wait for the readout to finish.
    queued: Option<([u8; 20], usize)>,
    /// A response waiting for a free transmit buffer.
    response: Option<([u8; 20], usize)>,
    reboot_to: Option<u32>,
    last_install: u8,
}

#[repr(C, align(4))]
struct Page([u8; PAGE as usize]);
static mut PAGE_BUF: Page = Page([0; PAGE as usize]);
#[repr(C, align(4))]
struct EventBuf([u8; 320]);
static mut EVENT: EventBuf = EventBuf([0; 320]);
static mut RECORD: [u32; 6] = [0; 6];

fn page_buf() -> &'static mut [u8; PAGE as usize] {
    unsafe { &mut (*(&raw mut PAGE_BUF)).0 }
}

fn le32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// The ANT license key in Wahoo's bootloader, which S332 requires; the
/// evaluation key from Nordic's SDK if none is found.
fn license_key() -> u32 {
    const EVALUATION: &[u8] = b"3831-521d-7df9-24d8-eff3-467b-225f-a00e\0";
    let looks_like_key = |at: u32| {
        (0..39).all(|i| {
            let c = hw::read_u8(at + i);
            if i % 5 == 4 { c == b'-' } else { c.is_ascii_hexdigit() }
        }) && hw::read_u8(at + 39) == 0
    };
    (install::WAHOO_BOOTLOADER..install::WAHOO_BOOTLOADER + 0x4000 - 40)
        .find(|&a| looks_like_key(a))
        .unwrap_or(EVALUATION.as_ptr() as u32)
}

extern "C" fn fault(id: u32, pc: u32, info: u32) {
    crate::diag::fault(2, id, pc, info);
    fatal();
}

/// Without Bluetooth the bootstrap is of no use; Wahoo's bootloader in DFU
/// mode at least lets the host put an application back.
fn fatal() -> ! {
    sd::softdevice_disable();
    unsafe { core::ptr::write_volatile(hw::GPREGRET, hw::GPREGRET_WAHOO_DFU) };
    hw::reset()
}

static CLOCK: sd::ClockLfCfg = sd::ClockLfCfg {
    source: 1,
    rc_ctiv: 0,
    rc_temp_ctiv: 0,
    xtal_accuracy: 0,
};

impl Link {
    pub fn start(last_install: u8) -> Self {
        let r = unsafe {
            sd::call::<{ svc::SOFTDEVICE_ENABLE }>(ptr(&CLOCK), fault as *const () as u32, license_key(), 0)
        };
        if r != sd::SUCCESS {
            defmt::error!("softdevice enable failed: {=u32:#x}", r);
            fatal();
        }
        let params = sd::BleEnableParams {
            common: sd::CommonEnableParams {
                vs_uuid_count: 1,
                p_conn_bw_counts: 0,
            },
            gap: sd::GapEnableParams {
                periph_conn_count: 1,
                central_conn_count: 0,
                central_sec_count: 0,
                p_device_name: 0,
            },
            gatt: sd::GattEnableParams { att_mtu: MTU },
            gatts: sd::GattsEnableParams {
                service_changed: 0,
                attr_tab_size: 0,
            },
        };
        let mut ram = 0x2000_6000u32;
        let r = unsafe { sd::call::<{ svc::BLE_ENABLE }>(ptr(&params), sd::mut_ptr(&mut ram), 0, 0) };
        if r != sd::SUCCESS {
            defmt::error!("ble enable failed: {=u32:#x}, needs RAM from {=u32:#x}", r, ram);
            fatal();
        }
        let ext = sd::OptExtLen {
            rxtx_max_pdu_payload_size: 251,
        };
        let r = unsafe { sd::call::<{ svc::BLE_OPT_SET }>(sd::GAP_OPT_EXT_LEN, ptr(&ext), 0, 0) };
        if r != sd::SUCCESS {
            defmt::warn!("no long packets: {=u32:#x}", r);
        }

        set_address();
        let open = sd::SEC_OPEN;
        unsafe {
            sd::call::<{ svc::GAP_DEVICE_NAME_SET }>(ptr(&open), NAME.as_ptr() as u32, NAME.len() as u32, 0);
            let conn = sd::ConnParams {
                min_conn_interval: 12,
                max_conn_interval: 24,
                slave_latency: 0,
                conn_sup_timeout: 400,
            };
            sd::call::<{ svc::GAP_PPCP_SET }>(ptr(&conn), 0, 0, 0);
        }

        let h = add_service();
        let link = Self {
            h,
            conn: sd::CONN_HANDLE_INVALID,
            mtu: DEFAULT_MTU,
            read: None,
            write: None,
            queued: None,
            response: None,
            reboot_to: None,
            last_install,
        };
        link.update_info();
        advertise();
        link
    }

    pub fn poll(&mut self) {
        hw::pet_watchdog();
        for _ in 0..8 {
            let mut len = 320u16;
            let buf = unsafe { &mut (*(&raw mut EVENT)).0 };
            let r =
                unsafe { sd::call::<{ svc::BLE_EVT_GET }>(buf.as_mut_ptr() as u32, sd::mut_ptr(&mut len), 0, 0) };
            if r != sd::SUCCESS {
                break;
            }
            self.event(&buf[..len as usize]);
        }
        while sd::soc_event().is_some() {}
        self.send_response();
        if self.response.is_none() {
            self.pump_readout();
        }
        if self.read.is_none()
            && self.response.is_none()
            && let Some((c, n)) = self.queued.take()
        {
            self.command(&c[..n]);
        }
        if let Some(gpregret) = self.reboot_to
            && self.read.is_none()
            && self.response.is_none()
        {
            cortex_m::asm::delay(32_000_000);
            sd::softdevice_disable();
            unsafe { core::ptr::write_volatile(hw::GPREGRET, gpregret) };
            hw::reset();
        }
    }

    fn event(&mut self, e: &[u8]) {
        let id = u16::from_le_bytes([e[0], e[1]]);
        let conn = u16::from_le_bytes([e[4], e[5]]);
        match id {
            evt::GAP_CONNECTED => {
                self.conn = conn;
                self.mtu = DEFAULT_MTU;
                defmt::info!("connected");
                let p = sd::ConnParams {
                    min_conn_interval: 12,
                    max_conn_interval: 24,
                    slave_latency: 0,
                    conn_sup_timeout: 400,
                };
                unsafe { sd::call::<{ svc::GAP_CONN_PARAM_UPDATE }>(conn as u32, ptr(&p), 0, 0) };
            }
            evt::GAP_DISCONNECTED => {
                defmt::info!("disconnected");
                crate::diag::disconnected(e[8]);
                self.conn = sd::CONN_HANDLE_INVALID;
                self.read = None;
                self.write = None;
                self.queued = None;
                self.response = None;
                self.mtu = DEFAULT_MTU;
                self.update_info();
                advertise();
            }
            evt::GAP_TIMEOUT => advertise(),
            evt::GAP_SEC_PARAMS_REQUEST => unsafe {
                sd::call::<{ svc::GAP_SEC_PARAMS_REPLY }>(conn as u32, sd::SEC_STATUS_PAIRING_NOT_SUPP, 0, 0);
            },
            evt::USER_MEM_REQUEST => unsafe {
                sd::call::<{ svc::BLE_USER_MEM_REPLY }>(conn as u32, 0, 0, 0);
            },
            evt::GATTS_SYS_ATTR_MISSING => unsafe {
                sd::call::<{ svc::GATTS_SYS_ATTR_SET }>(conn as u32, 0, 0, 0);
            },
            evt::GATTS_EXCHANGE_MTU_REQUEST => {
                let client = u16::from_le_bytes([e[6], e[7]]);
                unsafe { sd::call::<{ svc::GATTS_EXCHANGE_MTU_REPLY }>(conn as u32, MTU as u32, 0, 0) };
                self.mtu = client.clamp(DEFAULT_MTU, MTU);
                self.update_info();
            }
            evt::GATTS_TIMEOUT => unsafe {
                sd::call::<{ svc::GAP_DISCONNECT }>(conn as u32, sd::HCI_REMOTE_USER_TERMINATED_CONNECTION, 0, 0);
            },
            evt::GATTS_WRITE => {
                // handle, uuid (4), op, auth_required, offset, len, data
                let handle = u16::from_le_bytes([e[6], e[7]]);
                let len = u16::from_le_bytes([e[16], e[17]]) as usize;
                if handle == self.h.control && 18 + len <= e.len() {
                    let mut c = [0u8; 20];
                    let n = len.min(20);
                    c[..n].copy_from_slice(&e[18..18 + n]);
                    if self.read.is_some() || self.response.is_some() {
                        self.queued = Some((c, n));
                    } else {
                        self.command(&c[..n]);
                    }
                }
            }
            evt::GATTS_RW_AUTHORIZE_REQUEST => {
                // type, then handle, uuid (4), op, auth_required, offset, len, data
                let handle = u16::from_le_bytes([e[8], e[9]]);
                let len = u16::from_le_bytes([e[18], e[19]]) as usize;
                let data = &e[20..(20 + len).min(e.len())];
                let ok = e[6] == sd::AUTHORIZE_TYPE_WRITE && handle == self.h.data && self.data(data);
                let reply = sd::AuthorizeReply {
                    kind: sd::AUTHORIZE_TYPE_WRITE,
                    params: sd::AuthorizeParams {
                        // Write Not Permitted, so the host stops sending.
                        gatt_status: if ok { sd::GATT_STATUS_SUCCESS } else { 0x0103 },
                        update: 1,
                        offset: 0,
                        len: data.len() as u16,
                        p_data: data.as_ptr() as u32,
                    },
                };
                unsafe { sd::call::<{ svc::GATTS_RW_AUTHORIZE_REPLY }>(conn as u32, ptr(&reply), 0, 0) };
            }
            _ => {}
        }
    }

    fn respond(&mut self, op: u8, status: Status, payload: &[u8]) {
        let mut b = [0u8; 20];
        b[0] = cmd::RESPONSE | op;
        b[1] = status as u8;
        let n = payload.len().min(18);
        b[2..2 + n].copy_from_slice(&payload[..n]);
        self.response = Some((b, 2 + n));
        self.send_response();
    }

    /// The SoftDevice only frees transmit buffers while its events are being
    /// fetched, so a response that does not fit now is retried from `poll`.
    fn send_response(&mut self) {
        let Some((b, n)) = self.response else { return };
        match self.notify(self.h.control, &b[..n]) {
            sd::ERROR_NO_TX_PACKETS => {}
            sd::SUCCESS => self.response = None,
            e => {
                defmt::warn!("response not sent: {=u32:#x}", e);
                self.response = None;
            }
        }
    }

    fn notify(&self, handle: u16, data: &[u8]) -> u32 {
        let mut len = data.len() as u16;
        let p = sd::HvxParams {
            handle,
            kind: sd::HVX_NOTIFICATION,
            offset: 0,
            p_len: sd::mut_ptr(&mut len),
            p_data: data.as_ptr() as u32,
        };
        unsafe { sd::call::<{ svc::GATTS_HVX }>(self.conn as u32, ptr(&p), 0, 0) }
    }

    fn command(&mut self, c: &[u8]) {
        let Some(&op) = c.first() else { return };
        defmt::info!("command {=[u8]:02x}", c);
        match (op, c.len()) {
            (cmd::READ, 9) => {
                let (addr, len) = (le32(c, 1), le32(c, 5));
                if !readable(addr, len) {
                    return self.respond(op, Status::NotAllowed, &[]);
                }
                self.read = Some(Read {
                    addr,
                    end: addr + len,
                    next: addr,
                    crc: 0,
                });
            }
            (cmd::CRC, 9) => {
                let (addr, len) = (le32(c, 1), le32(c, 5));
                if !readable(addr, len) {
                    return self.respond(op, Status::NotAllowed, &[]);
                }
                self.respond(op, Status::Ok, &hw::crc32(addr, len).to_le_bytes());
            }
            (cmd::WRITE_BEGIN, 9) => {
                let (addr, len) = (le32(c, 1), le32(c, 5));
                if addr % PAGE != 0 || len == 0 || !install::writable(addr, len) {
                    return self.respond(op, Status::NotAllowed, &[]);
                }
                self.write = Some(Write {
                    start: addr,
                    next: addr,
                    end: addr + len,
                    crc: 0,
                    fill: 0,
                });
                self.respond(op, Status::Ok, &[]);
            }
            (cmd::WRITE_END, 5) => {
                let status = self.finish_write(le32(c, 1));
                self.respond(op, status, &[]);
            }
            (cmd::INSTALL, 17) => {
                let r = Request {
                    bl_len: le32(c, 1),
                    bl_crc: le32(c, 5),
                    app_len: le32(c, 9),
                    app_crc: le32(c, 13),
                };
                if let Err(e) = r.check() {
                    defmt::warn!("install refused: {}", e);
                    return self.respond(op, Status::BadCommand, &[e as u8]);
                }
                let words = unsafe { &mut *(&raw mut RECORD) };
                *words = install::record_words(&r);
                let at = install::record_page();
                if !(flash_erase(at) && flash_write(at, words.as_ptr() as u32, 4 * words.len() as u32)) {
                    return self.respond(op, Status::Flash, &[]);
                }
                self.respond(op, Status::Ok, &[]);
                self.reboot_to = Some(0);
            }
            (cmd::REBOOT_TO_WAHOO_DFU, 1) => {
                self.respond(op, Status::Ok, &[]);
                self.reboot_to = Some(hw::GPREGRET_WAHOO_DFU);
            }
            (cmd::REBOOT, 1) => {
                self.respond(op, Status::Ok, &[]);
                self.reboot_to = Some(0);
            }
            _ => self.respond(op, Status::BadCommand, &[]),
        }
    }

    /// Sends the next part of a readout while the SoftDevice has buffers.
    fn pump_readout(&mut self) {
        let Some(mut r) = self.read.take() else { return };
        let room = (self.mtu - 3) as u32 - 4;
        let mut b = [0u8; 248];
        while r.next < r.end {
            let page_end = ((r.next / PAGE) + 1) * PAGE;
            let erased = r.next % PAGE == 0 && page_end <= r.end && r.next < hw::FLASH_END && hw::is_erased(r.next, PAGE);
            let (n, len) = if erased {
                b[..4].copy_from_slice(&(r.next | ERASED_FLAG).to_le_bytes());
                b[4..6].copy_from_slice(&(PAGE as u16).to_le_bytes());
                (PAGE, 6)
            } else {
                let n = room.min(r.end - r.next).min(page_end - r.next);
                b[..4].copy_from_slice(&r.next.to_le_bytes());
                for i in 0..n {
                    b[4 + i as usize] = hw::read_u8(r.next + i);
                }
                (n, 4 + n as usize)
            };
            match self.notify(self.h.readout, &b[..len]) {
                sd::SUCCESS => {
                    r.crc = hw::crc32_update(r.crc, r.next, n);
                    r.next += n;
                }
                sd::ERROR_NO_TX_PACKETS => {
                    self.read = Some(r);
                    return;
                }
                e => {
                    defmt::warn!("readout stopped: {=u32:#x}", e);
                    return self.respond(cmd::READ, Status::Notify, &[]);
                }
            }
        }
        let mut p = [0u8; 12];
        p[..4].copy_from_slice(&r.addr.to_le_bytes());
        p[4..8].copy_from_slice(&(r.end - r.addr).to_le_bytes());
        p[8..].copy_from_slice(&r.crc.to_le_bytes());
        self.respond(cmd::READ, Status::Ok, &p);
    }

    /// One write to the data characteristic during a write session.
    fn data(&mut self, mut bytes: &[u8]) -> bool {
        let Some(mut w) = self.write.take() else { return false };
        if w.next + bytes.len() as u32 > w.end {
            return false;
        }
        w.crc = hw::crc32_bytes(w.crc, bytes);
        while !bytes.is_empty() {
            let n = (PAGE as usize - w.fill).min(bytes.len());
            page_buf()[w.fill..w.fill + n].copy_from_slice(&bytes[..n]);
            w.fill += n;
            w.next += n as u32;
            bytes = &bytes[n..];
            if (w.fill == PAGE as usize || w.next == w.end) && !flush(&mut w) {
                return false;
            }
        }
        self.write = Some(w);
        true
    }

    fn finish_write(&mut self, crc: u32) -> Status {
        let Some(w) = self.write.take() else { return Status::NoWrite };
        if w.next != w.end || w.crc != crc {
            return Status::Crc;
        }
        if hw::crc32(w.start, w.end - w.start) != crc {
            return Status::Flash;
        }
        Status::Ok
    }

    fn update_info(&self) {
        let d = crate::diag::read();
        let mut b = [0u8; 96];
        b[0] = PROTOCOL;
        b[1..4].copy_from_slice(&VERSION);
        b[4..6].copy_from_slice(&self.mtu.to_le_bytes());
        b[6] = self.last_install;
        b[7] = hw::watchdog_running() as u8;
        for i in 0..8 {
            b[8 + i] = hw::read_u8(hw::FICR_DEVICEID + i as u32);
        }
        let words = [
            install::IMAGE_START,
            install::image_end(),
            install::record_page(),
            install::bl_stage(),
            install::tail_stage(),
            install::APP_HEAD,
            install::HEAD_MAX,
            install::APP_MAX,
            install::BL_MAX,
            hw::read_u32(hw::UICR_NRFFW0),
            hw::read_u16(hw::SD_FWID) as u32,
            d.boots,
            d.resetreas,
            d.last_disconnect,
            d.fault,
            d.fault_a,
            d.fault_b,
            d.fault_c,
        ];
        for (i, w) in words.iter().enumerate() {
            b[16 + 4 * i..20 + 4 * i].copy_from_slice(&w.to_le_bytes());
        }
        let n = 16 + 4 * words.len();
        let v = sd::GattsValue {
            len: n as u16,
            offset: 0,
            p_value: b.as_ptr() as u32,
        };
        unsafe {
            sd::call::<{ svc::GATTS_VALUE_SET }>(sd::CONN_HANDLE_INVALID as u32, self.h.info as u32, ptr(&v), 0)
        };
    }
}

/// Flash, UICR and FICR.
fn readable(addr: u32, len: u32) -> bool {
    let Some(end) = addr.checked_add(len) else { return false };
    let inside = |lo: u32, hi: u32| addr >= lo && end <= hi;
    len > 0 && (inside(0, hw::FLASH_END) || inside(0x1000_0000, 0x1000_0400) || inside(0x1000_1000, 0x1000_1400))
}

fn flush(w: &mut Write) -> bool {
    let page = w.next - w.fill as u32;
    let page = page - page % PAGE;
    let len = ((w.fill + 3) & !3) as u32;
    let buf = page_buf();
    buf[w.fill..len as usize].fill(0xFF);
    let ok = flash_erase(page) && flash_write(page, buf.as_ptr() as u32, len);
    w.fill = 0;
    ok
}

fn flash_wait() -> bool {
    loop {
        hw::pet_watchdog();
        match sd::soc_event() {
            Some(evt::FLASH_OPERATION_SUCCESS) => return true,
            Some(evt::FLASH_OPERATION_ERROR) => return false,
            _ => {}
        }
    }
}

/// The SoftDevice gives up on a flash operation when the radio leaves it no
/// time; those are retried.
fn flash_erase(addr: u32) -> bool {
    (0..5).any(|_| {
        let r = unsafe { sd::call::<{ svc::FLASH_PAGE_ERASE }>(addr / PAGE, 0, 0, 0) };
        r == sd::SUCCESS && flash_wait()
    })
}

fn flash_write(dst: u32, src: u32, len: u32) -> bool {
    (0..5).any(|_| {
        let r = unsafe { sd::call::<{ svc::FLASH_WRITE }>(dst, src, len / 4, 0) };
        r == sd::SUCCESS && flash_wait()
    }) && hw::crc32(dst, len) == hw::crc32(src, len)
}

fn set_address() {
    let lo = hw::read_u32(hw::FICR_DEVICEADDR).to_le_bytes();
    let hi = hw::read_u32(hw::FICR_DEVICEADDR + 4).to_le_bytes();
    let addr = sd::GapAddr {
        // BLE_GAP_ADDR_TYPE_RANDOM_STATIC in bits 1-7.
        id_and_type: 1 << 1,
        addr: [lo[0] ^ ADDRESS_SALT, lo[1], lo[2], lo[3], hi[0], hi[1] | 0xC0],
    };
    unsafe { sd::call::<{ svc::GAP_ADDR_SET }>(ptr(&addr), 0, 0, 0) };
}

fn add_service() -> Handles {
    let base = BASE_UUID;
    let mut kind = 0u8;
    unsafe { sd::call::<{ svc::BLE_UUID_VS_ADD }>(ptr(&base), sd::mut_ptr(&mut kind), 0, 0) };
    let uuid = sd::Uuid { uuid: SERVICE, kind };
    let mut service = 0u16;
    // BLE_GATTS_SRVC_TYPE_PRIMARY
    unsafe { sd::call::<{ svc::GATTS_SERVICE_ADD }>(1, ptr(&uuid), sd::mut_ptr(&mut service), 0) };
    let add = |short: u16, props: u8, flags: u8, max_len: u16| {
        let uuid = sd::Uuid { uuid: short, kind };
        let cccd = sd::AttrMd {
            read_perm: sd::SEC_OPEN,
            write_perm: sd::SEC_OPEN,
            flags: sd::ATTR_VLOC_STACK,
        };
        let md = sd::CharMd {
            char_props: props,
            char_ext_props: 0,
            p_char_user_desc: 0,
            char_user_desc_max_size: 0,
            char_user_desc_size: 0,
            p_char_pf: 0,
            p_user_desc_md: 0,
            p_cccd_md: if props & sd::props::NOTIFY != 0 { ptr(&cccd) } else { 0 },
            p_sccd_md: 0,
        };
        let attr_md = sd::AttrMd {
            read_perm: sd::SEC_OPEN,
            write_perm: sd::SEC_OPEN,
            flags: sd::ATTR_VLEN | sd::ATTR_VLOC_STACK | flags,
        };
        let zero = [0u8; 1];
        let attr = sd::Attr {
            p_uuid: ptr(&uuid),
            p_attr_md: ptr(&attr_md),
            init_len: 1,
            init_offs: 0,
            max_len,
            p_value: zero.as_ptr() as u32,
        };
        let mut h = sd::CharHandles::default();
        let r = unsafe {
            sd::call::<{ svc::GATTS_CHARACTERISTIC_ADD }>(service as u32, ptr(&md), ptr(&attr), sd::mut_ptr(&mut h))
        };
        if r != sd::SUCCESS {
            defmt::error!("characteristic {=u16:#x} not added: {=u32:#x}", short, r);
        }
        h.value_handle
    };
    use sd::props::{NOTIFY, READ, WRITE};
    Handles {
        control: add(CONTROL, WRITE | NOTIFY, 0, 20),
        data: add(DATA, WRITE, sd::ATTR_WR_AUTH, MTU - 3),
        readout: add(READOUT, NOTIFY, 0, MTU - 3),
        info: add(INFO, READ, 0, 96),
    }
}

fn advertise() {
    let mut adv = [0u8; 21];
    adv[..3].copy_from_slice(&[2, 0x01, 0x06]);
    adv[3] = 17;
    adv[4] = 0x07;
    adv[5..21].copy_from_slice(&BASE_UUID);
    adv[5 + 12..5 + 14].copy_from_slice(&SERVICE.to_le_bytes());
    let mut scan = [0u8; 2 + NAME.len()];
    scan[0] = 1 + NAME.len() as u8;
    scan[1] = 0x09;
    scan[2..].copy_from_slice(NAME);
    let params = sd::AdvParams {
        kind: 0,
        p_peer_addr: 0,
        fp: 0,
        interval: 160,
        timeout: 0,
        channel_mask: 0,
    };
    unsafe {
        sd::call::<{ svc::GAP_ADV_DATA_SET }>(
            adv.as_ptr() as u32,
            adv.len() as u32,
            scan.as_ptr() as u32,
            scan.len() as u32,
        );
        let r = sd::call::<{ svc::GAP_ADV_START }>(ptr(&params), 0, 0, 0);
        if r != sd::SUCCESS {
            defmt::warn!("advertising not started: {=u32:#x}", r);
        }
    }
}
