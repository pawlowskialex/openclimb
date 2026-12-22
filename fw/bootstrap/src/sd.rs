//! Calls into the S332 v2.0.0 SoftDevice that Wahoo's firmware runs on. Its
//! Bluetooth API is the one of S132 v3.0.0 (nRF5 SDK 12.3); the structs below
//! follow those headers. S332 adds an ANT license key to sd_softdevice_enable.

use core::arch::asm;

pub const SUCCESS: u32 = 0;
pub const ERROR_NO_TX_PACKETS: u32 = 0x3004;

pub mod svc {
    pub const SOFTDEVICE_ENABLE: u8 = 0x10;
    pub const SOFTDEVICE_DISABLE: u8 = 0x11;
    pub const FLASH_PAGE_ERASE: u8 = 0x28;
    pub const FLASH_WRITE: u8 = 0x29;
    pub const EVT_GET: u8 = 0x48;
    pub const BLE_ENABLE: u8 = 0x60;
    pub const BLE_EVT_GET: u8 = 0x61;
    pub const BLE_UUID_VS_ADD: u8 = 0x63;
    pub const BLE_USER_MEM_REPLY: u8 = 0x67;
    pub const BLE_OPT_SET: u8 = 0x68;
    pub const GAP_ADDR_SET: u8 = 0x6C;
    pub const GAP_ADV_DATA_SET: u8 = 0x72;
    pub const GAP_ADV_START: u8 = 0x73;
    pub const GAP_CONN_PARAM_UPDATE: u8 = 0x75;
    pub const GAP_DISCONNECT: u8 = 0x76;
    pub const GAP_PPCP_SET: u8 = 0x7A;
    pub const GAP_DEVICE_NAME_SET: u8 = 0x7C;
    pub const GAP_SEC_PARAMS_REPLY: u8 = 0x7F;
    pub const GATTS_SERVICE_ADD: u8 = 0xA0;
    pub const GATTS_CHARACTERISTIC_ADD: u8 = 0xA2;
    pub const GATTS_VALUE_SET: u8 = 0xA4;
    pub const GATTS_HVX: u8 = 0xA6;
    pub const GATTS_RW_AUTHORIZE_REPLY: u8 = 0xA8;
    pub const GATTS_SYS_ATTR_SET: u8 = 0xA9;
    pub const GATTS_EXCHANGE_MTU_REPLY: u8 = 0xAD;
}

pub mod evt {
    pub const USER_MEM_REQUEST: u16 = 0x02;
    pub const GAP_CONNECTED: u16 = 0x10;
    pub const GAP_DISCONNECTED: u16 = 0x11;
    pub const GAP_SEC_PARAMS_REQUEST: u16 = 0x13;
    pub const GAP_TIMEOUT: u16 = 0x1B;
    pub const GATTS_WRITE: u16 = 0x50;
    pub const GATTS_RW_AUTHORIZE_REQUEST: u16 = 0x51;
    pub const GATTS_SYS_ATTR_MISSING: u16 = 0x52;
    pub const GATTS_EXCHANGE_MTU_REQUEST: u16 = 0x55;
    pub const GATTS_TIMEOUT: u16 = 0x56;

    pub const FLASH_OPERATION_SUCCESS: u32 = 2;
    pub const FLASH_OPERATION_ERROR: u32 = 3;
}

pub const CONN_HANDLE_INVALID: u16 = 0xFFFF;

#[inline(always)]
pub unsafe fn call<const N: u8>(a: u32, b: u32, c: u32, d: u32) -> u32 {
    let r: u32;
    unsafe {
        asm!(
            "svc {n}",
            n = const N,
            inout("r0") a => r,
            inout("r1") b => _,
            inout("r2") c => _,
            inout("r3") d => _,
            out("r12") _,
            out("lr") _,
        )
    };
    r
}

pub fn ptr<T>(p: &T) -> u32 {
    p as *const T as u32
}

pub fn mut_ptr<T>(p: &mut T) -> u32 {
    p as *mut T as u32
}

#[repr(C)]
pub struct ClockLfCfg {
    pub source: u8,
    pub rc_ctiv: u8,
    pub rc_temp_ctiv: u8,
    pub xtal_accuracy: u8,
}

#[repr(C)]
pub struct CommonEnableParams {
    pub vs_uuid_count: u16,
    pub p_conn_bw_counts: u32,
}

#[repr(C)]
pub struct GapEnableParams {
    pub periph_conn_count: u8,
    pub central_conn_count: u8,
    pub central_sec_count: u8,
    pub p_device_name: u32,
}

#[repr(C)]
pub struct GattEnableParams {
    pub att_mtu: u16,
}

#[repr(C)]
pub struct GattsEnableParams {
    /// Bit 0: service_changed.
    pub service_changed: u8,
    pub attr_tab_size: u32,
}

#[repr(C)]
pub struct BleEnableParams {
    pub common: CommonEnableParams,
    pub gap: GapEnableParams,
    pub gatt: GattEnableParams,
    pub gatts: GattsEnableParams,
}

#[repr(C)]
pub struct GapAddr {
    /// Bit 0: addr_id_peer, bits 1-7: addr_type.
    pub id_and_type: u8,
    pub addr: [u8; 6],
}

#[repr(C)]
pub struct AdvParams {
    pub kind: u8,
    pub p_peer_addr: u32,
    pub fp: u8,
    pub interval: u16,
    pub timeout: u16,
    pub channel_mask: u8,
}

#[repr(C)]
pub struct ConnParams {
    pub min_conn_interval: u16,
    pub max_conn_interval: u16,
    pub slave_latency: u16,
    pub conn_sup_timeout: u16,
}

#[repr(C)]
pub struct Uuid {
    pub uuid: u16,
    pub kind: u8,
}

#[repr(C)]
pub struct CharMd {
    /// ble_gatt_char_props_t bits: 1 read, 3 write, 4 notify.
    pub char_props: u8,
    pub char_ext_props: u8,
    pub p_char_user_desc: u32,
    pub char_user_desc_max_size: u16,
    pub char_user_desc_size: u16,
    pub p_char_pf: u32,
    pub p_user_desc_md: u32,
    pub p_cccd_md: u32,
    pub p_sccd_md: u32,
}

pub mod props {
    pub const READ: u8 = 1 << 1;
    pub const WRITE: u8 = 1 << 3;
    pub const NOTIFY: u8 = 1 << 4;
}

#[repr(C)]
pub struct AttrMd {
    /// ble_gap_conn_sec_mode_t: sm in bits 0-3, lv in bits 4-7.
    pub read_perm: u8,
    pub write_perm: u8,
    /// Bit 0 vlen, bits 1-2 vloc, bit 3 rd_auth, bit 4 wr_auth.
    pub flags: u8,
}

/// Security mode 1 level 1: no security.
pub const SEC_OPEN: u8 = 0x11;
pub const ATTR_VLEN: u8 = 1 << 0;
pub const ATTR_VLOC_STACK: u8 = 1 << 1;
pub const ATTR_WR_AUTH: u8 = 1 << 4;

#[repr(C)]
pub struct Attr {
    pub p_uuid: u32,
    pub p_attr_md: u32,
    pub init_len: u16,
    pub init_offs: u16,
    pub max_len: u16,
    pub p_value: u32,
}

#[repr(C)]
#[derive(Default)]
pub struct CharHandles {
    pub value_handle: u16,
    pub user_desc_handle: u16,
    pub cccd_handle: u16,
    pub sccd_handle: u16,
}

#[repr(C)]
pub struct HvxParams {
    pub handle: u16,
    pub kind: u8,
    pub offset: u16,
    pub p_len: u32,
    pub p_data: u32,
}

pub const HVX_NOTIFICATION: u8 = 1;

#[repr(C)]
pub struct AuthorizeReply {
    pub kind: u8,
    pub params: AuthorizeParams,
}

#[repr(C)]
pub struct AuthorizeParams {
    pub gatt_status: u16,
    /// Bit 0: update.
    pub update: u8,
    pub offset: u16,
    pub len: u16,
    pub p_data: u32,
}

pub const AUTHORIZE_TYPE_WRITE: u8 = 2;
pub const GATT_STATUS_SUCCESS: u16 = 0;

#[repr(C)]
pub struct GattsValue {
    pub len: u16,
    pub offset: u16,
    pub p_value: u32,
}

#[repr(C)]
pub struct OptExtLen {
    pub rxtx_max_pdu_payload_size: u8,
}

pub const GAP_OPT_EXT_LEN: u32 = 0x26;
pub const SEC_STATUS_PAIRING_NOT_SUPP: u32 = 0x85;
pub const HCI_REMOTE_USER_TERMINATED_CONNECTION: u32 = 0x13;

pub fn softdevice_disable() -> u32 {
    unsafe { call::<{ svc::SOFTDEVICE_DISABLE }>(0, 0, 0, 0) }
}

/// The next SoC event (flash operation results), if any.
pub fn soc_event() -> Option<u32> {
    let mut id = 0u32;
    let r = unsafe { call::<{ svc::EVT_GET }>(mut_ptr(&mut id), 0, 0, 0) };
    (r == SUCCESS).then_some(id)
}
