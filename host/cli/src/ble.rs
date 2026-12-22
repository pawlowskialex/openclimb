//! The command line's [`Host`]: btleplug for Bluetooth, files for images and backups.

use std::cell::Cell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use btleplug::api::{Central, Characteristic, Manager as _, Peripheral as _, ScanFilter, WriteType};
use btleplug::platform::{Adapter, Manager, Peripheral};
use futures::StreamExt;
use futures::channel::mpsc::{UnboundedSender, unbounded};
use openclimb_link::protocol::backup::Backup;
use openclimb_link::{Conn, Error, Host, Inbox, Result, Target, Uuid};

pub struct Cli {
    adapter: Adapter,
    start: Instant,
    pub images: PathBuf,
    pub backup_path: Option<PathBuf>,
    pub stock_file: Option<PathBuf>,
    shown: Cell<Option<usize>>,
    pub drops: Arc<TestDrops>,
}

/// For testing recovery: the connection is dropped on purpose at these
/// counts of writes with response, counted over all connections.
#[derive(Default)]
pub struct TestDrops {
    after: Vec<u64>,
    writes: std::sync::atomic::AtomicU64,
}

impl TestDrops {
    pub fn new(after: Vec<u64>) -> Self {
        Self {
            after,
            writes: Default::default(),
        }
    }
}

fn err(e: impl std::fmt::Display) -> Error {
    Error(e.to_string())
}

impl Cli {
    pub async fn new(images: PathBuf) -> Result<Self> {
        let manager = Manager::new().await.map_err(err)?;
        let adapter = manager
            .adapters()
            .await
            .map_err(err)?
            .into_iter()
            .next()
            .ok_or("no Bluetooth adapter")?;
        Ok(Self {
            adapter,
            start: Instant::now(),
            images,
            backup_path: None,
            stock_file: None,
            shown: Cell::new(None),
            drops: Arc::default(),
        })
    }

    fn end_progress(&self) {
        if self.shown.take().is_some() {
            println!();
        }
    }

    pub fn stock(&self) -> Result<Option<Vec<u8>>> {
        self.stock_file
            .as_ref()
            .map(|p| std::fs::read(p).map_err(err))
            .transpose()
    }

    async fn matches(p: &Peripheral, t: &Target) -> bool {
        let Ok(Some(props)) = p.properties().await else {
            return false;
        };
        let name = props.local_name.unwrap_or_default();
        t.name.is_some_and(|n| name == n)
            || t.name_prefix.is_some_and(|n| name.starts_with(n))
            || t.service.is_some_and(|s| props.services.contains(&s))
    }
}

impl Host for Cli {
    type Device = Peripheral;
    type Conn = BleConn;

    async fn choose(&self, t: &Target) -> Result<Peripheral> {
        self.end_progress();
        println!("looking for {} …", t.what);
        self.adapter.start_scan(ScanFilter::default()).await.map_err(err)?;
        let deadline = Instant::now() + Duration::from_secs(60);
        let found = 'scan: loop {
            for p in self.adapter.peripherals().await.map_err(err)? {
                if Self::matches(&p, t).await {
                    break 'scan Some(p);
                }
            }
            if Instant::now() > deadline {
                break None;
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        };
        let _ = self.adapter.stop_scan().await;
        found.ok_or_else(|| Error(format!("{} not found", t.what)))
    }

    async fn again(&self, _previous: &Peripheral, t: &Target) -> Result<Peripheral> {
        self.adapter.clear_peripherals().await.ok();
        self.choose(t).await
    }

    async fn connect(&self, p: &Peripheral, t: &Target) -> Result<BleConn> {
        let mut p = p.clone();
        let mut attempt = 0;
        loop {
            match p.connect().await {
                Ok(()) => break,
                Err(e) if attempt < 3 => {
                    self.log(&format!("connecting again ({e})"));
                    attempt += 1;
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    // After a disconnection, macOS may not accept the same
                    // peripheral again; a new scan hands out a usable one.
                    if matches!(e, btleplug::Error::DeviceNotFound) || e.to_string().contains("no longer available") {
                        self.adapter.clear_peripherals().await.ok();
                        p = self.choose(t).await?;
                    }
                }
                Err(e) => return Err(err(e)),
            }
        }
        p.discover_services().await.map_err(err)?;
        let primary = t.services[0];
        if !p.services().iter().any(|s| s.uuid == primary) {
            let _ = p.disconnect().await;
            return Err(Error(format!(
                "{} does not show service {primary}. This computer may be showing a service list it \
                 remembered for the same address: turn Bluetooth off and on, and try again",
                t.what
            )));
        }
        let chars: HashMap<Uuid, Characteristic> = p.characteristics().into_iter().map(|c| (c.uuid, c)).collect();
        let routes: Arc<Mutex<HashMap<Uuid, UnboundedSender<Vec<u8>>>>> = Arc::default();
        let mut stream = p.notifications().await.map_err(err)?;
        let r = routes.clone();
        tokio::spawn(async move {
            while let Some(n) = stream.next().await {
                if let Some(tx) = r.lock().unwrap().get(&n.uuid) {
                    let _ = tx.unbounded_send(n.value);
                }
            }
        });
        Ok(BleConn {
            p: p.clone(),
            chars,
            routes,
            drops: self.drops.clone(),
        })
    }

    async fn sleep(&self, ms: u32) {
        tokio::time::sleep(Duration::from_millis(ms as u64)).await
    }

    fn now_ms(&self) -> f64 {
        self.start.elapsed().as_secs_f64() * 1000.0
    }

    fn unix_time(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    }

    fn log(&self, msg: &str) {
        self.end_progress();
        println!("  {msg}");
    }

    fn status(&self, msg: &str) {
        self.end_progress();
        println!("{msg}");
    }

    fn progress(&self, done: usize, total: usize) {
        let pct = done * 100 / total.max(1);
        if self.shown.get() != Some(pct) {
            self.shown.set(Some(pct));
            use std::io::Write;
            print!("\r  {pct:3}%");
            let _ = std::io::stdout().flush();
        }
    }

    async fn firmware(&self, name: &str) -> Result<Vec<u8>> {
        let path = self.images.join(name);
        std::fs::read(&path).map_err(|e| Error(format!("{}: {e}; run fw/tools/make-image.sh", path.display())))
    }

    async fn download(&self, url: &str) -> Result<Vec<u8>> {
        let url = url.to_string();
        tokio::task::spawn_blocking(move || -> Result<Vec<u8>> {
            let mut r = ureq::get(&url).call().map_err(err)?;
            r.body_mut().read_to_vec().map_err(err)
        })
        .await
        .map_err(err)?
    }

    async fn save_backup(&self, backup: &Backup, encoded: &[u8]) -> Result<()> {
        let path = self.backup_path.clone().unwrap_or_else(|| {
            let id: String = backup.device_id.iter().map(|b| format!("{b:02x}")).collect();
            crate::repo()
                .join("backups")
                .join(format!("climb-{id}-{}.okbackup", crate::date(backup.created)))
        });
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(err)?;
        }
        std::fs::write(&path, encoded).map_err(err)?;
        let again = std::fs::read(&path).map_err(err)?;
        if again != encoded {
            return Err(Error(format!("{} does not read back correctly", path.display())));
        }
        self.log(&format!("backup saved to {}", path.display()));
        Ok(())
    }
}

pub struct BleConn {
    p: Peripheral,
    chars: HashMap<Uuid, Characteristic>,
    routes: Arc<Mutex<HashMap<Uuid, UnboundedSender<Vec<u8>>>>>,
    drops: Arc<TestDrops>,
}

impl BleConn {
    fn ch(&self, u: Uuid) -> Result<&Characteristic> {
        self.chars
            .get(&u)
            .ok_or_else(|| Error(format!("characteristic {u} not found")))
    }
}

impl Conn for BleConn {
    async fn write(&self, c: Uuid, data: &[u8], with_response: bool) -> Result<()> {
        if with_response && !self.drops.after.is_empty() {
            let n = self.drops.writes.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            if self.drops.after.contains(&n) {
                let _ = self.p.disconnect().await;
                return Err(Error(format!("test: connection dropped after {n} writes")));
            }
        }
        let kind = if with_response {
            WriteType::WithResponse
        } else {
            WriteType::WithoutResponse
        };
        self.p.write(self.ch(c)?, data, kind).await.map_err(err)
    }

    async fn read(&self, c: Uuid) -> Result<Vec<u8>> {
        self.p.read(self.ch(c)?).await.map_err(err)
    }

    async fn subscribe(&self, c: Uuid) -> Result<Inbox> {
        let (tx, rx) = unbounded();
        self.routes.lock().unwrap().insert(c, tx);
        self.p.subscribe(self.ch(c)?).await.map_err(err)?;
        Ok(Inbox(rx))
    }

    async fn disconnect(&self) {
        let _ = self.p.disconnect().await;
    }
}
