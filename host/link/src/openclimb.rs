//! A connection to the openclimb firmware.

use openclimb_protocol::backup::Backup;
use openclimb_protocol::crc::crc32;
use openclimb_protocol::layout::{BASE, OK_DFU_SLOT, WAHOO_BOOTLOADER};
use openclimb_protocol::openclimb::{self as ok, Settings, Status, Trainers, dfu};

use crate::{Conn, Host, Inbox, Result, Target, uuid};

pub fn target() -> Target {
    Target {
        what: "openclimb",
        name: Some(ok::NAME),
        name_prefix: None,
        service: None,
        services: vec![uuid(ok::SERVICE), uuid(ok::DEVICE_INFO)],
    }
}

/// How long to wait for the press that allows a firmware change.
const PRESS_WAIT_MS: f64 = 90_000.0;
const PRESS_PROMPT: &str =
    "Hold the centre button on the Climb's remote for two seconds. Its three lights pulse while it waits.";

pub struct Openclimb<C> {
    pub conn: C,
    /// Replies to update control writes; one exchange at a time.
    dfu: futures::lock::Mutex<Inbox>,
}

impl<C: Conn> Openclimb<C> {
    pub async fn open<H: Host<Conn = C>>(h: &H, device: &H::Device) -> Result<Self> {
        h.status("Connecting to openclimb…");
        let conn = h.connect(device, &target()).await?;
        let dfu = conn.subscribe(uuid(ok::DFU_CONTROL)).await?;
        Ok(Self {
            conn,
            dfu: futures::lock::Mutex::new(dfu),
        })
    }

    pub async fn firmware_version(&self) -> Result<String> {
        let v = self.conn.read(uuid(ok::FIRMWARE_REVISION)).await?;
        Ok(String::from_utf8_lossy(&v).into())
    }

    pub async fn status(&self) -> Result<Status> {
        let raw = self.conn.read(uuid(ok::STATUS)).await?;
        Status::decode(&raw).ok_or_else(|| "unexpected status".into())
    }

    /// Status notifications, four a second; tuning-aid notifications included,
    /// which [`Status::decode`] skips.
    pub async fn status_stream(&self) -> Result<Inbox> {
        self.conn.subscribe(uuid(ok::STATUS)).await
    }

    pub async fn command(&self, c: &[u8]) -> Result<()> {
        self.conn.write(uuid(ok::COMMAND), c, true).await
    }

    pub async fn settings(&self) -> Result<Settings> {
        let raw = self.conn.read(uuid(ok::SETTINGS)).await?;
        Settings::decode(&raw).ok_or_else(|| "unexpected settings".into())
    }

    /// Writes the settings and reads them back; out-of-range values are not stored.
    pub async fn set_settings<H: Host>(&self, h: &H, s: &Settings) -> Result<Settings> {
        // Firmware up to 0.6.0 has one intensity, in a single byte.
        let one_intensity = self.conn.read(uuid(ok::SETTINGS)).await?.len() < ok::SETTINGS_LEN;
        if one_intensity && (s.descent_intensity != s.intensity || s.intensity > ok::INTENSITY_SHORT_MAX) {
            return Err(
                "this Climb's firmware has one intensity for climbs and descents, up to 150 %; \
                        update openclimb to set them apart or higher"
                    .into(),
            );
        }
        self.conn.write(uuid(ok::SETTINGS), &s.encode(), true).await?;
        h.sleep(400).await;
        let back = self.settings().await?;
        if back != *s {
            return Err("openclimb kept its previous settings: a value is out of range".into());
        }
        Ok(back)
    }

    pub async fn trainers(&self) -> Result<Trainers> {
        Ok(Trainers::decode(&self.conn.read(uuid(ok::TRAINERS)).await?))
    }

    /// Scans for FTMS trainers for 6 s and returns what it heard.
    pub async fn scan_trainers<H: Host>(&self, h: &H) -> Result<Trainers> {
        self.command(&[ok::cmd::SCAN]).await?;
        h.sleep(7000).await;
        self.trainers().await
    }

    async fn dfu_exchange<H: Host>(&self, h: &H, c: &[u8], timeout_ms: u32) -> Result<Vec<u8>> {
        let mut replies = self.dfu.lock().await;
        replies.clear();
        self.conn.write(uuid(ok::DFU_CONTROL), c, true).await?;
        replies.next(h, timeout_ms).await
    }

    async fn dfu_control<H: Host>(&self, h: &H, c: &[u8], timeout_ms: u32) -> Result<Vec<u8>> {
        let r = self.dfu_exchange(h, c, timeout_ms).await?;
        Ok(ok::dfu_response(c[0], &r)?.to_vec())
    }

    /// An update control write that replaces firmware. openclimb 0.6.0 and
    /// later refuse it until someone holds the centre button on the remote;
    /// each try makes the remote ask again, so this repeats it while it waits.
    async fn dfu_replacing<H: Host>(&self, h: &H, c: &[u8], timeout_ms: u32) -> Result<Vec<u8>> {
        let give_up = h.now_ms() + PRESS_WAIT_MS;
        let mut asked = false;
        loop {
            let r = self.dfu_exchange(h, c, timeout_ms).await?;
            if !ok::needs_press(c[0], &r) || h.now_ms() > give_up {
                return Ok(ok::dfu_response(c[0], &r)?.to_vec());
            }
            if !asked {
                asked = true;
                h.log("openclimb asks for the centre button to be held before it accepts firmware");
                h.status(PRESS_PROMPT);
            }
            h.sleep(1000).await;
        }
    }

    async fn send_data<H: Host>(&self, h: &H, data: &[u8], label: &str) -> Result<()> {
        h.status(&format!("Sending {label}…"));
        let start = h.now_ms();
        for (i, part) in data.chunks(ok::CHUNK).enumerate() {
            self.conn.write(uuid(ok::DFU_DATA), part, true).await?;
            if i % 16 == 0 {
                h.progress(i * ok::CHUNK, data.len());
            }
        }
        h.progress(data.len(), data.len());
        self.dfu_control(h, &ok::dfu_one(dfu::FINISH, crc32(data)), 60_000)
            .await?;
        h.log(&format!(
            "{label}: {} bytes in {:.0} s",
            data.len(),
            (h.now_ms() - start) / 1000.0
        ));
        Ok(())
    }

    /// A firmware update: the Climb checks the image, restarts and swaps it in.
    pub async fn update<H: Host>(&self, h: &H, image: &[u8]) -> Result<()> {
        let looks_right = image.len() >= 8
            && u32::from_le_bytes(image[..4].try_into().unwrap()) & 0xFFF0_0000 == 0x2000_0000
            && u32::from_le_bytes(image[4..8].try_into().unwrap()) >> 12 >= 5;
        if !looks_right {
            return Err("this does not look like an openclimb image".into());
        }
        self.dfu_replacing(h, &ok::dfu_one(dfu::BEGIN, image.len() as u32), 30_000)
            .await?;
        if let Err(e) = self.send_data(h, image, "the update").await {
            let _ = self.dfu_control(h, &[dfu::ABORT], 5000).await;
            return Err(e);
        }
        h.log("update accepted; the Climb restarts into it");
        Ok(())
    }

    pub async fn last_reset<H: Host>(&self, h: &H) -> Result<ok::LastReset> {
        let r = self
            .dfu_control(h, &[dfu::LAST_RESET], 5000)
            .await
            .map_err(|_| "this openclimb version does not record resets (0.5.1 and later do)")?;
        ok::LastReset::decode(&r).ok_or_else(|| "short answer".into())
    }

    pub async fn device_id<H: Host>(&self, h: &H) -> Result<[u8; 8]> {
        let r = self
            .dfu_control(h, &[dfu::IDENTIFY], 5000)
            .await
            .map_err(|_| "this openclimb version cannot return to Wahoo's firmware; update it first")?;
        Ok(r.get(..8).ok_or("short answer")?.try_into().unwrap())
    }

    /// Stages the backup's MBR, SoftDevice and Wahoo bootloader and switches
    /// to them; the Climb restarts into Wahoo's update mode.
    pub async fn return_to_wahoo<H: Host>(&self, h: &H, backup: &Backup, any_device: bool) -> Result<()> {
        let base = backup.require(BASE.0, BASE.1)?.to_vec();
        let wahoo_bl = backup.require(WAHOO_BOOTLOADER.0, WAHOO_BOOTLOADER.1)?.to_vec();
        let id = self.device_id(h).await?;
        if id != backup.device_id && !any_device {
            return Err(format!(
                "the backup is from another Climb ({}; this one is {})",
                crate::bootstrap::hex(&backup.device_id),
                crate::bootstrap::hex(&id)
            )
            .into());
        }
        for (label, offset, data) in [
            ("Wahoo's start-up software", 0, &base),
            ("Wahoo's bootloader", WAHOO_BOOTLOADER.0 - OK_DFU_SLOT, &wahoo_bl),
        ] {
            self.dfu_replacing(h, &ok::dfu_two(dfu::RESTORE_BEGIN, offset, data.len() as u32), 30_000)
                .await?;
            self.send_data(h, data, label).await?;
        }
        h.status("Switching to Wahoo's bootloader. Keep the Climb powered.");
        self.dfu_replacing(
            h,
            &ok::dfu_two(dfu::RESTORE_COMMIT, crc32(&base), crc32(&wahoo_bl)),
            60_000,
        )
        .await?;
        h.log("openclimb is copying Wahoo's start-up software into place");
        Ok(())
    }
}
