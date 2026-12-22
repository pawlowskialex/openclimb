//! A connection to the bootstrap ("openclimb setup").

use openclimb_protocol::backup::Backup;
use openclimb_protocol::bootstrap::{self as bs, Info, cmd};
use openclimb_protocol::crc::crc32;
use openclimb_protocol::layout::{FICR, FLASH_SIZE, PAGE, UICR, WAHOO_APP_SETTINGS, WAHOO_BANK_1, WAHOO_BOOTLOADER};

use crate::{Conn, Host, Inbox, Result, Target, uuid};

pub fn target() -> Target {
    Target {
        what: "openclimb setup",
        name: None,
        name_prefix: None,
        service: Some(uuid(bs::SERVICE)),
        services: vec![uuid(bs::SERVICE)],
    }
}

/// Read and checked in parts of this size, so a damaged part costs little to repeat.
const READ_PART: u32 = 0x8000;

pub struct Bootstrap<C> {
    pub conn: C,
    control: Inbox,
    readout: Inbox,
    pub info: Info,
}

impl<C: Conn> Bootstrap<C> {
    pub async fn open<H: Host<Conn = C>>(h: &H, device: &H::Device) -> Result<Self> {
        h.status("Connecting to openclimb setup…");
        let conn = h.connect(device, &target()).await?;
        let control = conn.subscribe(uuid(bs::CONTROL)).await?;
        let readout = conn.subscribe(uuid(bs::READOUT)).await?;
        h.sleep(500).await;
        let raw = conn.read(uuid(bs::INFO)).await?;
        let info = Info::decode(&raw).ok_or("unexpected information from the bootstrap")?;
        let v = info.version;
        h.log(&format!(
            "openclimb setup {}.{}.{}, device {}, MTU {}",
            v[0],
            v[1],
            v[2],
            hex(&info.device_id),
            info.mtu
        ));
        if let Some(d) = &info.diag {
            h.log(&format!(
                "setup boots {}, reset reason register {:#x}, last disconnection reason {:#04x}, fault {} {:x?}",
                d.boots, d.resetreas, d.last_disconnect, d.fault, d.fault_args
            ));
        }
        if info.last_install != 0 {
            h.log(&format!(
                "the last install request was refused before anything changed (code {})",
                info.last_install
            ));
        }
        Ok(Self {
            conn,
            control,
            readout,
            info,
        })
    }

    pub async fn command<H: Host>(&mut self, h: &H, c: &[u8], timeout_ms: u32) -> Result<Vec<u8>> {
        self.control.clear();
        self.conn.write(uuid(bs::CONTROL), c, true).await?;
        let r = self.control.next(h, timeout_ms).await?;
        Ok(bs::response(c[0], &r)?.to_vec())
    }

    pub async fn read<H: Host>(&mut self, h: &H, addr: u32, len: u32) -> Result<Vec<u8>> {
        for _ in 0..3 {
            self.readout.clear();
            self.control.clear();
            self.conn.write(uuid(bs::CONTROL), &bs::read(addr, len), true).await?;
            let mut buf = vec![0xFFu8; len as usize];
            let mut got = 0;
            while got < len {
                let n = self.readout.next(h, 30_000).await?;
                let (at, part) = bs::readout(&n).ok_or("short readout notification")?;
                let off = at
                    .checked_sub(addr)
                    .filter(|o| *o < len)
                    .ok_or("readout outside the range")? as usize;
                got += match part {
                    Ok(bytes) => {
                        let end = (off + bytes.len()).min(buf.len());
                        buf[off..end].copy_from_slice(&bytes[..end - off]);
                        bytes.len() as u32
                    }
                    Err(erased) => erased,
                };
            }
            let r = self.control.next(h, 30_000).await?;
            let done = bs::response(cmd::READ, &r)?;
            let crc = u32::from_le_bytes(done.get(8..12).ok_or("short read answer")?.try_into().unwrap());
            if crc32(&buf) == crc {
                return Ok(buf);
            }
            h.log(&format!("the read of {addr:#x} came back damaged; reading it again"));
        }
        Err(format!("could not read {addr:#x}").into())
    }

    pub async fn crc<H: Host>(&mut self, h: &H, addr: u32, len: u32) -> Result<u32> {
        let r = self.command(h, &bs::crc(addr, len), 30_000).await?;
        Ok(u32::from_le_bytes(
            r.get(..4).ok_or("short answer")?.try_into().unwrap(),
        ))
    }

    /// Writes `data` at `addr`, starting at the first page that differs, so a
    /// write cut short by a lost connection continues where it stopped.
    pub async fn write<H: Host>(&mut self, h: &H, addr: u32, data: &[u8], label: &str) -> Result<()> {
        if self.crc(h, addr, data.len() as u32).await? == crc32(data) {
            h.log(&format!("{label}: already there"));
            return Ok(());
        }
        let mut from = 0;
        while from + PAGE as usize <= data.len() {
            let page = &data[from..from + PAGE as usize];
            if self.crc(h, addr + from as u32, PAGE).await? != crc32(page) {
                break;
            }
            from += PAGE as usize;
        }
        if from > 0 {
            h.log(&format!("{label}: continuing at {:#x}", addr + from as u32));
        }
        let rest = &data[from..];
        self.command(h, &bs::write_begin(addr + from as u32, rest.len() as u32), 30_000)
            .await?;
        h.status(&format!("Writing {label}…"));
        let start = h.now_ms();
        let chunk = self.info.chunk();
        for (i, part) in rest.chunks(chunk).enumerate() {
            self.conn.write(uuid(bs::DATA), part, true).await?;
            if i % 16 == 0 {
                h.progress(from + i * chunk, data.len());
            }
        }
        self.command(h, &bs::write_end(crc32(rest)), 60_000).await?;
        h.progress(data.len(), data.len());
        h.log(&format!(
            "{label}: {} bytes in {:.0} s",
            rest.len(),
            (h.now_ms() - start) / 1000.0
        ));
        Ok(())
    }

    /// Everything but the bootstrap's own pages, plus UICR and FICR.
    pub async fn backup<H: Host>(&mut self, h: &H) -> Result<Backup> {
        let i = &self.info;
        let ranges = [(0, i.image_start), (i.image_end, FLASH_SIZE - i.image_end), UICR, FICR];
        let total: u32 = ranges.iter().map(|r| r.1).sum();
        let start = h.now_ms();
        let mut done = 0;
        let mut regions = Vec::new();
        h.status("Reading the backup…");
        for (addr, len) in ranges {
            let mut data = Vec::with_capacity(len as usize);
            let mut off = 0;
            while off < len {
                let n = READ_PART.min(len - off);
                data.extend(self.read(h, addr + off, n).await?);
                off += n;
                done += n;
                h.progress(done as usize, total as usize);
            }
            regions.push((addr, data));
        }
        h.log(&format!("read {total} bytes in {:.0} s", (h.now_ms() - start) / 1000.0));
        Ok(Backup {
            created: h.unix_time(),
            device_id: self.info.device_id,
            regions,
        })
    }

    /// Stages the openclimb bootloader and application and asks for the
    /// switch; the Climb then resets.
    pub fn fits(&self, bootloader: &[u8], app: &[u8]) -> bool {
        bootloader.len() as u32 <= self.info.bl_max && app.len() as u32 <= self.info.app_max
    }

    pub async fn install<H: Host>(&mut self, h: &H, bootloader: &[u8], app: &[u8]) -> Result<()> {
        let i = self.info.clone();
        if !self.fits(bootloader, app) {
            return Err("the openclimb images do not fit the bootstrap's layout".into());
        }
        let (head, tail) = app.split_at(app.len().min(i.head_max as usize));
        self.write(h, i.bl_stage, bootloader, "the openclimb bootloader")
            .await?;
        self.write(h, i.app_head, head, "openclimb").await?;
        if !tail.is_empty() {
            self.write(h, i.tail_stage, tail, "the end of openclimb").await?;
        }
        let req = bs::install(bootloader.len() as u32, crc32(bootloader), app.len() as u32, crc32(app));
        self.command(h, &req, 60_000).await?;
        h.log("install requested; the Climb restarts and switches over");
        Ok(())
    }

    /// Writes back every backed-up page the bootstrap may write that differs,
    /// except Wahoo's update staging, which Wahoo's next update erases anyway.
    pub async fn restore_data<H: Host>(&mut self, h: &H, backup: &Backup) -> Result<()> {
        let bank = WAHOO_BANK_1.0..WAHOO_BANK_1.0 + WAHOO_BANK_1.1;
        let mut pages: Vec<u32> = (self.info.bl_stage..WAHOO_BOOTLOADER.0)
            .step_by(PAGE as usize)
            .filter(|p| !bank.contains(p))
            .collect();
        pages.push(WAHOO_APP_SETTINGS);
        for (n, p) in pages.iter().enumerate() {
            if let Some(want) = backup.get(*p, PAGE) {
                self.write(h, *p, want, &format!("page {p:#x}")).await?;
            }
            h.progress(n + 1, pages.len());
        }
        Ok(())
    }

    pub async fn reboot_to_wahoo_dfu<H: Host>(&mut self, h: &H) -> Result<()> {
        self.command(h, &[cmd::REBOOT_TO_WAHOO_DFU], 30_000).await?;
        h.log("the Climb restarts into Wahoo's update mode");
        self.conn.disconnect().await;
        Ok(())
    }
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}
