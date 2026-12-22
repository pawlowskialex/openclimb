use std::pin::pin;

use futures::StreamExt;
use futures::channel::mpsc::UnboundedReceiver;
use futures::future::{Either, select};
use openclimb_protocol::backup::Backup;
use uuid::Uuid;

use crate::{Error, Result};

/// What to look for, and which services the connection uses. Hosts that cache
/// service lists by address are asked for these services by UUID where they
/// can be.
#[derive(Clone, Debug)]
pub struct Target {
    /// For messages: "openclimb", "Wahoo's update mode", …
    pub what: &'static str,
    pub name: Option<&'static str>,
    pub name_prefix: Option<&'static str>,
    pub service: Option<Uuid>,
    pub services: Vec<Uuid>,
}

/// A front end: how devices are found and reached, where files come from, and
/// where messages go.
#[allow(async_fn_in_trait)]
pub trait Host {
    type Device: Clone;
    type Conn: Conn;

    /// A device matching `target`: chosen by the user in a browser, found by
    /// scanning on the command line.
    async fn choose(&self, target: &Target) -> Result<Self::Device>;
    /// The same Climb after it restarted under another name. A browser reuses
    /// the device it has (asking again needs a click); the command line scans.
    async fn again(&self, previous: &Self::Device, target: &Target) -> Result<Self::Device>;
    async fn connect(&self, device: &Self::Device, target: &Target) -> Result<Self::Conn>;

    async fn sleep(&self, ms: u32);
    fn now_ms(&self) -> f64;
    fn unix_time(&self) -> u64;

    /// A line for the record.
    fn log(&self, msg: &str);
    /// What is happening now.
    fn status(&self, msg: &str);
    fn progress(&self, done: usize, total: usize);

    /// An openclimb image: openclimb.bin, openclimb-bootloader.bin or openclimb-bootstrap.bin.
    async fn firmware(&self, name: &str) -> Result<Vec<u8>>;
    async fn download(&self, url: &str) -> Result<Vec<u8>>;
    /// Keeps a new backup; it is the only way back to Wahoo's firmware.
    async fn save_backup(&self, backup: &Backup, encoded: &[u8]) -> Result<()>;
}

/// One connection.
#[allow(async_fn_in_trait)]
pub trait Conn {
    async fn write(&self, characteristic: Uuid, data: &[u8], with_response: bool) -> Result<()>;
    async fn read(&self, characteristic: Uuid) -> Result<Vec<u8>>;
    /// Starts notifications (or indications) and delivers them in order.
    async fn subscribe(&self, characteristic: Uuid) -> Result<Inbox>;
    async fn disconnect(&self);
}

/// Notifications from one characteristic.
pub struct Inbox(pub UnboundedReceiver<Vec<u8>>);

impl Inbox {
    pub async fn next<H: Host>(&mut self, host: &H, timeout_ms: u32) -> Result<Vec<u8>> {
        let item = pin!(self.0.next());
        let timeout = pin!(host.sleep(timeout_ms));
        match select(item, timeout).await {
            Either::Left((Some(v), _)) => Ok(v),
            Either::Left((None, _)) => Err(Error::from("the connection was lost")),
            Either::Right(_) => Err(Error::from("no answer from the Climb")),
        }
    }

    pub fn clear(&mut self) {
        while self.0.try_recv().is_ok() {}
    }
}
