//! The steps of installing openclimb and of returning to Wahoo's firmware.
//! A browser needs a click before each new device choice, so each step starts
//! with the device it needs; the command line runs them in a row.

use openclimb_protocol::backup::Backup;
use openclimb_protocol::layout::{BASE, PAGE, WAHOO_APP_SETTINGS, WAHOO_BANK_1, WAHOO_BOOTLOADER};
use openclimb_protocol::wahoo::{ANY_SOFTDEVICE, S332_V2_0_0};

use crate::bootstrap::{Bootstrap, hex};
use crate::openclimb::Openclimb;
use crate::wahoo::{self, dfu_target};
use crate::{Conn, Host, Result};

pub const BOOTSTRAP: &str = "openclimb-bootstrap.bin";
pub const BOOTLOADER: &str = "openclimb-bootloader.bin";
pub const APP: &str = "openclimb.bin";

/// Install 1: Wahoo's firmware restarts into its update mode, which receives
/// and starts the bootstrap. Before anything changes, Wahoo's firmware file is
/// fetched (or taken from `stock_file`), because the bootstrap replaces
/// Wahoo's application and the way back needs the file; it is returned for
/// [`install_backup`] to keep.
pub async fn install_start<H: Host>(h: &H, stock: &H::Device, stock_file: Option<Vec<u8>>) -> Result<Vec<u8>> {
    let stock_file = wahoo::stock_file(h, stock_file).await.map_err(|e| {
        format!(
            "{e}. Nothing was changed. Wahoo's firmware 1.0.4 is kept with the backup for the way back,              so the install only starts once it is there"
        )
    })?;
    let image = h.firmware(BOOTSTRAP).await?;
    wahoo::enter_dfu(h, stock).await?;
    let dfu = h.again(stock, &dfu_target()).await?;
    wahoo::upload(h, &dfu, &image, S332_V2_0_0, true).await?;
    h.log("the bootstrap was sent; the Climb starts it");
    Ok(stock_file)
}

/// Install 2: the backup, with Wahoo's firmware file in it: `stock_file` from
/// [`install_start`], or downloaded now. The connection stays open for the
/// next step.
pub async fn install_backup<H: Host>(
    h: &H,
    device: &H::Device,
    stock_file: Option<Vec<u8>>,
) -> Result<(Bootstrap<H::Conn>, Backup)> {
    let mut bs = Bootstrap::open(h, device).await?;
    let mut backup = bs.backup(h).await?;
    match wahoo::stock_file(h, stock_file).await {
        Ok(file) => backup.set_stock_file(file),
        Err(e) => h.log(&format!(
            "the backup is saved without Wahoo's firmware 1.0.4 ({e}); going back will need the file from              Wahoo's server or from you"
        )),
    }
    let encoded = backup.encode();
    if Backup::decode(&encoded).as_ref() != Ok(&backup) {
        return Err("the backup does not read back correctly".into());
    }
    h.save_backup(&backup, &encoded).await?;
    Ok((bs, backup))
}

/// Install 3: stage openclimb and switch over. Erasing flash makes the
/// SoftDevice skip connection events, which a host's link-layer procedures
/// do not always survive, so a lost connection is reopened and staging
/// continues.
pub async fn install_switch<H: Host>(h: &H, bs: &mut Bootstrap<H::Conn>, device: &H::Device) -> Result<()> {
    let bootloader = h.firmware(BOOTLOADER).await?;
    let app = h.firmware(APP).await?;
    if !bs.fits(&bootloader, &app) {
        return Err("the openclimb images do not fit the bootstrap's layout".into());
    }
    let mut attempt = 0;
    while let Err(e) = bs.install(h, &bootloader, &app).await {
        attempt += 1;
        if attempt > 3 {
            return Err(e);
        }
        h.log(&format!("{e}; connecting again"));
        bs.conn.disconnect().await;
        h.sleep(2000).await;
        *bs = Bootstrap::open(h, device).await?;
    }
    h.status("Switching over. Keep the Climb powered; openclimb starts in about 30 seconds.");
    Ok(())
}

/// Install 4: openclimb takes the factory calibration from the backup.
pub async fn install_calibrate<H: Host>(h: &H, device: &H::Device, backup: &Backup) -> Result<()> {
    let ok = Openclimb::open(h, device).await?;
    h.log(&format!("openclimb {}", ok.firmware_version().await?));
    let (pot_min, pot_max) = backup.pot_calibration()?;
    let mut s = ok.settings().await?;
    s.pot_min = pot_min;
    s.pot_max = pot_max;
    ok.set_settings(h, &s).await?;
    h.log(&format!("factory calibration {pot_min}–{pot_max} applied"));
    ok.conn.disconnect().await;
    Ok(())
}

/// Whether a backup holds what a return to Wahoo's firmware needs.
pub fn check_backup(b: &Backup) -> Result<()> {
    b.require(BASE.0, BASE.1)?;
    b.require(WAHOO_BOOTLOADER.0, WAHOO_BOOTLOADER.1)?;
    let config = WAHOO_BANK_1.0 + WAHOO_BANK_1.1;
    b.require(config, WAHOO_BOOTLOADER.0 - config)?;
    b.require(WAHOO_APP_SETTINGS, PAGE)?;
    b.pot_calibration()?;
    Ok(())
}

pub fn describe_backup(b: &Backup) -> String {
    let (lo, hi) = b.pot_calibration().unwrap_or((0, 0));
    format!(
        "device {}, factory calibration {lo}–{hi}, {} Wahoo's firmware 1.0.4",
        hex(&b.device_id),
        if b.stock_file().is_some() { "with" } else { "without" }
    )
}

/// Return 1: openclimb puts Wahoo's start-up software back and restarts into
/// Wahoo's update mode.
pub async fn return_stage<H: Host>(h: &H, device: &H::Device, backup: &Backup, any_device: bool) -> Result<()> {
    check_backup(backup)?;
    let ok = Openclimb::open(h, device).await?;
    let r = ok.return_to_wahoo(h, backup, any_device).await;
    ok.conn.disconnect().await;
    r?;
    h.sleep(8000).await;
    Ok(())
}

/// Return 2: Wahoo's update mode receives the bootstrap. Wahoo's product page
/// is only restored in the next step, so the model check is skipped; the
/// device ID was checked against the backup instead.
pub async fn return_bootstrap<H: Host>(h: &H, dfu: &H::Device) -> Result<()> {
    let image = h.firmware(BOOTSTRAP).await?;
    wahoo::upload(h, dfu, &image, S332_V2_0_0, false).await
}

/// Return 3: the bootstrap restores Wahoo's settings and data, then Wahoo's
/// update mode receives the 1.0.4 application: from `stock`, from the backup,
/// or downloaded. `dfu` is the device used in the previous step.
pub async fn return_finish<H: Host>(
    h: &H,
    device: &H::Device,
    backup: &Backup,
    dfu: &H::Device,
    stock: Option<Vec<u8>>,
) -> Result<()> {
    let stock = stock.or_else(|| backup.stock_file().map(<[u8]>::to_vec));
    let app = wahoo::stock_app(h, stock).await?;
    let mut bs = Bootstrap::open(h, device).await?;
    bs.restore_data(h, backup).await?;
    bs.reboot_to_wahoo_dfu(h).await?;
    h.sleep(3000).await;
    let dfu = h.again(dfu, &dfu_target()).await?;
    wahoo::upload(h, &dfu, &app, ANY_SOFTDEVICE, true).await?;
    h.status("Done. The Climb runs Wahoo's firmware 1.0.4 again.");
    Ok(())
}

/// Puts Wahoo's 1.0.4 back on a Climb running the bootstrap, before an
/// install; `wahoo` is the Climb's device from install step 1, if known.
pub async fn cancel<H: Host>(
    h: &H,
    bs: &mut Bootstrap<H::Conn>,
    wahoo: &H::Device,
    stock: Option<Vec<u8>>,
) -> Result<()> {
    let app = wahoo::stock_app(h, stock).await?;
    bs.reboot_to_wahoo_dfu(h).await?;
    h.sleep(3000).await;
    let dfu = h.again(wahoo, &dfu_target()).await?;
    wahoo::upload(h, &dfu, &app, ANY_SOFTDEVICE, true).await?;
    h.status("Done. The Climb runs Wahoo's firmware 1.0.4 again.");
    Ok(())
}
