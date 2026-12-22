//! Conversations with the KICKR CLIMB, shared by the command-line tool and the
//! web pages. Each front end implements [`Host`] (device choice, Bluetooth,
//! files, output); everything else is here.

pub mod bootstrap;
mod host;
pub mod openclimb;
pub mod steps;
pub mod wahoo;

pub use host::{Conn, Host, Inbox, Target};
pub use openclimb_protocol as protocol;
pub use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct Error(pub String);

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

impl From<String> for Error {
    fn from(s: String) -> Self {
        Self(s)
    }
}

impl From<&str> for Error {
    fn from(s: &str) -> Self {
        Self(s.into())
    }
}

pub type Result<T> = core::result::Result<T, Error>;

pub(crate) fn uuid(v: u128) -> Uuid {
    Uuid::from_u128(v)
}

#[cfg(test)]
mod tests {
    use openclimb_protocol::backup::Backup;

    #[test]
    fn backups_on_disk_are_enough_to_return() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../backups");
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for e in entries.flatten() {
            if e.path().extension().is_some_and(|x| x == "okbackup") {
                let b = Backup::decode(&std::fs::read(e.path()).unwrap()).unwrap();
                crate::steps::check_backup(&b).unwrap();
            }
        }
    }
}
