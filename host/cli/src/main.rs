//! openclimb on the command line: install it on a stock KICKR CLIMB, return to
//! Wahoo's firmware, update and control it. Shares everything but Bluetooth
//! with the web pages (openclimb-link).

mod ble;

use std::path::{Path, PathBuf};

use clap::{Parser, Subcommand};
use openclimb_link::bootstrap::{self, Bootstrap};
use openclimb_link::openclimb::{self as okl, Openclimb};
use openclimb_link::protocol::backup::Backup;
use openclimb_link::protocol::openclimb::{self as ok, Settings, Status};
use openclimb_link::{Conn, Host, Result, steps, wahoo};

use ble::Cli;

#[derive(Parser)]
#[command(about = "Install, update and control openclimb on a KICKR CLIMB over Bluetooth")]
struct Args {
    /// Where the openclimb images are (fw/tools/make-image.sh writes them).
    #[arg(long, global = true)]
    images: Option<PathBuf>,
    /// Testing: drop the connection after these counts of writes (comma-separated).
    #[arg(long, global = true, hide = true, value_delimiter = ',')]
    test_drop_after_writes: Vec<u64>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Wahoo's firmware -> openclimb, saving a backup of the Climb first.
    Install {
        #[arg(long)]
        backup: Option<PathBuf>,
        /// Wahoo's Prod00034_HW003_KICKR_CLIMB_1.1.0.4.bin, which is kept with the backup;
        /// downloaded from Wahoo if not given.
        #[arg(long)]
        stock: Option<PathBuf>,
        /// 2: the Climb waits in Wahoo's update mode; 3: it runs the bootstrap.
        #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u8).range(1..=3))]
        resume: u8,
    },
    /// Only the backup, from a Climb running the bootstrap.
    Backup {
        #[arg(long)]
        backup: Option<PathBuf>,
        /// Wahoo's 1.0.4 file to keep with the backup; downloaded from Wahoo if not given.
        #[arg(long)]
        stock: Option<PathBuf>,
    },
    /// openclimb -> Wahoo's firmware, from a backup made when installing.
    Restore {
        backup: PathBuf,
        /// Wahoo's Prod00034_HW003_KICKR_CLIMB_1.1.0.4.bin; taken from the backup, or
        /// downloaded from Wahoo, if not given.
        #[arg(long)]
        stock: Option<PathBuf>,
        /// Accept a backup taken from another Climb.
        #[arg(long)]
        any_device: bool,
        /// 2: the Climb waits in Wahoo's update mode; 3: it runs the bootstrap.
        #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u8).range(1..=3))]
        resume: u8,
    },
    /// Put Wahoo's firmware back on a Climb running the bootstrap.
    Cancel {
        #[arg(long)]
        stock: Option<PathBuf>,
    },
    /// Restart a Climb running the bootstrap into Wahoo's update mode.
    SetupToDfu,
    /// Turn an SWD backup from fw/tools/backup.sh into a backup file.
    Convert {
        swd_dir: PathBuf,
        out: PathBuf,
    },
    /// Describe a backup file.
    Show {
        backup: PathBuf,
    },
    /// Live status for a few seconds.
    Status {
        #[arg(default_value_t = 5)]
        seconds: u32,
    },
    /// Hold at this grade (%).
    Grade {
        percent: f32,
    },
    /// Hold at each grade in turn, 4 s apart, showing the status.
    Move {
        percents: Vec<f32>,
    },
    /// Scan for FTMS trainers and list them.
    Trainers,
    /// Use this trainer (address as AA:BB:CC:DD:EE:FF).
    Pick {
        address: String,
        /// 0 public, 1 random.
        #[arg(default_value_t = 1)]
        kind: u8,
    },
    /// Stop and hold where it is.
    Stop,
    /// Clear a latched fault.
    ClearFault,
    Reboot,
    /// Only use the trainer connected now.
    Pin,
    /// Use the strongest FTMS trainer.
    Forget,
    /// Follow the app's grade.
    Follow,
    /// Hold where it is, ignoring the app.
    Hold,
    /// Go level and hold.
    Level,
    /// Make the current position level.
    SetLevel,
    /// Find the end stops (moves the mast to both ends).
    Calibrate,
    /// Show the settings, or change them: key=value ...
    Settings {
        changes: Vec<String>,
    },
    /// Install an openclimb image (target/openclimb.bin) over Bluetooth.
    Update {
        image: PathBuf,
    },
    /// Why openclimb last restarted.
    LastReset,
    /// Send grades as an FTMS app would ("hold" and "follow" switch modes), 5 s apart.
    Sim {
        grades: Vec<String>,
    },
}

pub fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// YYYYMMDD-HHMMSS in UTC.
pub fn date(unix: u64) -> String {
    let (days, secs) = ((unix / 86400) as i64, unix % 86400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}{m:02}{d:02}-{:02}{:02}{:02}",
        secs / 3600,
        secs / 60 % 60,
        secs % 60
    )
}

fn pct(v: i16) -> String {
    format!("{:+.2}%", v as f32 / 100.0)
}

fn show_status(s: &Status) -> String {
    format!(
        "pot {:4}  grade {:>7}  target {:>7}  drive {} {:3}%  fault {}  trainer {}{}  {}{}  app {}  offset {}  cadence {}  up {}s",
        s.pot,
        pct(s.grade),
        s.target.map_or("none".into(), pct),
        s.drive_name(),
        s.duty,
        s.fault_name(),
        if s.trainer_connected {
            "connected"
        } else {
            "not connected"
        },
        if s.trainer_pinned { ", pinned" } else { "" },
        s.mode_name(),
        if s.levelled { " (levelled: rider stopped)" } else { "" },
        s.app_grade.map_or("none".into(), pct),
        pct(s.offset),
        s.cadence.map_or("-".into(), |c| c.to_string()),
        s.uptime_s,
    )
}

fn set_field(s: &mut Settings, change: &str) -> Result<()> {
    let (k, v) = change.split_once('=').ok_or("settings are changed as key=value")?;
    let n: i64 = v.parse().map_err(|_| format!("{v} is not a number"))?;
    match k {
        "intensity" => s.intensity = n as u16,
        "descent_intensity" => s.descent_intensity = n as u16,
        "speed" => s.speed = n as u8,
        "deadband" => s.deadband = n as u8,
        "auto_level_s" => s.auto_level_s = n as u8,
        "led_brightness" => s.led_brightness = n as u8,
        "max_grade" => s.max_grade = n as i16,
        "min_grade" => s.min_grade = n as i16,
        "wheelbase_mm" => s.wheelbase_mm = n as u16,
        "level" => s.level = n as u16,
        "pot_min" => s.pot_min = n as u16,
        "pot_max" => s.pot_max = n as u16,
        _ => return Err(format!("unknown setting {k}").into()),
    }
    Ok(())
}

fn hundredths(percent: f32) -> i16 {
    (percent * 100.0).round() as i16
}

async fn open_openclimb(h: &Cli) -> Result<Openclimb<ble::BleConn>> {
    let d = h.choose(&okl::target()).await?;
    let ok = Openclimb::open(h, &d).await?;
    h.log(&format!("openclimb {}", ok.firmware_version().await?));
    Ok(ok)
}

async fn run(args: Args) -> Result<()> {
    let images = args.images.unwrap_or_else(|| repo().join("fw/target"));
    let mut h = Cli::new(images).await?;
    h.drops = std::sync::Arc::new(ble::TestDrops::new(args.test_drop_after_writes.clone()));
    match args.cmd {
        Cmd::Convert { .. } | Cmd::Show { .. } => unreachable!(),
        Cmd::Install { backup, stock, resume } => {
            h.backup_path = backup;
            h.stock_file = stock;
            let mut stock_file = h.stock()?;
            if resume <= 1 {
                h.status("1/4 Wahoo's firmware -> Wahoo's update mode -> bootstrap");
                let stock = h.choose(&wahoo::stock_target()).await?;
                stock_file = Some(steps::install_start(&h, &stock, stock_file).await?);
            } else if resume == 2 {
                h.status("1/4 bootstrap -> Wahoo's update mode");
                let dfu = h.choose(&wahoo::dfu_target()).await?;
                let image = h.firmware(steps::BOOTSTRAP).await?;
                wahoo::upload(&h, &dfu, &image, openclimb_link::protocol::wahoo::S332_V2_0_0, true).await?;
            }
            h.status("2/4 backup");
            let d = h.choose(&bootstrap::target()).await?;
            let (mut bs, backup) = steps::install_backup(&h, &d, stock_file).await?;
            h.status("3/4 staging openclimb");
            steps::install_switch(&h, &mut bs, &d).await?;
            bs.conn.disconnect().await;
            h.status("4/4 factory calibration");
            h.sleep(15_000).await;
            let d = h.choose(&okl::target()).await?;
            steps::install_calibrate(&h, &d, &backup).await?;
            h.status("openclimb is installed.");
        }
        Cmd::Backup { backup, stock } => {
            h.backup_path = backup;
            h.stock_file = stock;
            let stock_file = h.stock()?;
            let d = h.choose(&bootstrap::target()).await?;
            let (bs, _) = steps::install_backup(&h, &d, stock_file).await?;
            bs.conn.disconnect().await;
        }
        Cmd::Restore {
            backup,
            stock,
            any_device,
            resume,
        } => {
            let b = Backup::decode(&std::fs::read(&backup).map_err(|e| e.to_string())?)?;
            steps::check_backup(&b)?;
            h.log(&steps::describe_backup(&b));
            h.stock_file = stock;
            // Checked before openclimb is removed: the last step cannot finish without it.
            let stock = h.stock()?.or_else(|| b.stock_file().map(<[u8]>::to_vec));
            let stock = wahoo::stock_file(&h, stock).await?;
            if resume <= 1 {
                h.status("1/3 openclimb -> Wahoo's start-up software");
                let d = h.choose(&okl::target()).await?;
                steps::return_stage(&h, &d, &b, any_device).await?;
            }
            let dfu = if resume <= 2 {
                h.status("2/3 bootstrap -> Wahoo's update mode");
                let dfu = h.choose(&wahoo::dfu_target()).await?;
                steps::return_bootstrap(&h, &dfu).await?;
                dfu
            } else {
                h.choose(&bootstrap::target()).await?
            };
            h.status("3/3 Wahoo's settings and data, then Wahoo's firmware 1.0.4");
            let d = h.choose(&bootstrap::target()).await?;
            steps::return_finish(&h, &d, &b, &dfu, Some(stock)).await?;
        }
        Cmd::Cancel { stock } => {
            h.stock_file = stock;
            let stock = h.stock()?;
            let d = h.choose(&bootstrap::target()).await?;
            let mut bs = Bootstrap::open(&h, &d).await?;
            steps::cancel(&h, &mut bs, &d, stock).await?;
        }
        Cmd::SetupToDfu => {
            let d = h.choose(&bootstrap::target()).await?;
            let mut bs = Bootstrap::open(&h, &d).await?;
            bs.reboot_to_wahoo_dfu(&h).await?;
        }
        Cmd::Update { image } => {
            let image = std::fs::read(&image).map_err(|e| e.to_string())?;
            let ok = open_openclimb(&h).await?;
            ok.update(&h, &image).await?;
            ok.conn.disconnect().await;
        }
        Cmd::LastReset => {
            let ok = open_openclimb(&h).await?;
            println!("{}", ok.last_reset(&h).await?.describe());
            println!("{}", show_status(&ok.status().await?));
            ok.conn.disconnect().await;
        }
        Cmd::Status { seconds } => {
            let ok = open_openclimb(&h).await?;
            let mut stream = ok.status_stream().await?;
            let end = h.now_ms() + seconds as f64 * 1000.0;
            while h.now_ms() < end {
                if let Ok(raw) = stream.next(&h, 2000).await
                    && let Some(s) = Status::decode(&raw)
                {
                    println!("{}", show_status(&s));
                }
            }
            ok.conn.disconnect().await;
        }
        Cmd::Move { percents } => {
            let ok = open_openclimb(&h).await?;
            let mut stream = ok.status_stream().await?;
            for p in percents {
                println!("-- grade {p:+.1}%");
                ok.command(&ok::grade(hundredths(p))).await?;
                let end = h.now_ms() + 4000.0;
                while h.now_ms() < end {
                    if let Ok(raw) = stream.next(&h, 1000).await
                        && let Some(s) = Status::decode(&raw)
                    {
                        println!("{}", show_status(&s));
                    }
                }
            }
            ok.conn.disconnect().await;
        }
        Cmd::Trainers => {
            let ok = open_openclimb(&h).await?;
            let t = ok.scan_trainers(&h).await?;
            for x in &t.list {
                let marks: Vec<&str> = [(t.connected, "connected"), (t.pinned, "pinned")]
                    .iter()
                    .filter(|(a, _)| *a == Some(x.addr))
                    .map(|(_, m)| *m)
                    .collect();
                println!(
                    "{}  kind {}  {:4} dBm  {:16} {}",
                    x.address(),
                    x.kind,
                    x.rssi,
                    x.name,
                    marks.join(", ")
                );
            }
            ok.conn.disconnect().await;
        }
        Cmd::Pick { address, kind } => {
            let bytes: Vec<u8> = address
                .split(':')
                .rev()
                .map(|p| u8::from_str_radix(p, 16))
                .collect::<core::result::Result<_, _>>()
                .map_err(|_| "addresses look like AA:BB:CC:DD:EE:FF")?;
            let addr: [u8; 6] = bytes.try_into().map_err(|_| "addresses have six parts")?;
            let ok = open_openclimb(&h).await?;
            let t = ok::Trainer {
                kind,
                addr,
                rssi: 0,
                name: String::new(),
            };
            ok.command(&t.pin_command()).await?;
            ok.conn.disconnect().await;
        }
        Cmd::Settings { changes } => {
            let ok = open_openclimb(&h).await?;
            let mut s = ok.settings().await?;
            if !changes.is_empty() {
                for c in &changes {
                    set_field(&mut s, c)?;
                }
                s = ok.set_settings(&h, &s).await?;
            }
            println!("{s:#?}");
            ok.conn.disconnect().await;
        }
        Cmd::Sim { grades } => {
            let ok = open_openclimb(&h).await?;
            let cp = openclimb_link::Uuid::from_u128(ok::FTMS_CONTROL_POINT);
            let _replies = ok.conn.subscribe(cp).await?;
            ok.conn.write(cp, &[0x00], true).await?;
            for g in grades {
                match g.as_str() {
                    "hold" => ok.command(&[ok::cmd::MODE, 1]).await?,
                    "follow" => ok.command(&[ok::cmd::MODE, 0]).await?,
                    _ => {
                        let p: f32 = g.parse().map_err(|_| format!("{g} is not a grade"))?;
                        ok.conn.write(cp, &ok::ftms_simulation(hundredths(p)), true).await?;
                    }
                }
                println!("-- {g}");
                h.sleep(5000).await;
                println!("{}", show_status(&ok.status().await?));
            }
            ok.conn.disconnect().await;
        }
        cmd => {
            let c: Vec<u8> = match cmd {
                Cmd::Grade { percent } => ok::grade(hundredths(percent)),
                Cmd::Stop => vec![ok::cmd::STOP],
                Cmd::ClearFault => vec![ok::cmd::CLEAR_FAULT],
                Cmd::Reboot => vec![ok::cmd::REBOOT],
                Cmd::Pin => vec![ok::cmd::PIN_TRAINER],
                Cmd::Forget => vec![ok::cmd::FORGET_TRAINER],
                Cmd::Follow => vec![ok::cmd::MODE, 0],
                Cmd::Hold => vec![ok::cmd::MODE, 1],
                Cmd::Level => vec![ok::cmd::LEVEL],
                Cmd::SetLevel => vec![ok::cmd::SET_LEVEL_HERE],
                Cmd::Calibrate => vec![ok::cmd::CALIBRATE],
                _ => unreachable!(),
            };
            let ok = open_openclimb(&h).await?;
            if c[0] == ok::cmd::REBOOT {
                // Firmware up to 0.6.0 restarts before it answers this write, which then only ends with the connection.
                let _ = tokio::time::timeout(std::time::Duration::from_secs(5), ok.command(&c)).await;
            } else {
                ok.command(&c).await?;
                h.sleep(500).await;
                println!("{}", show_status(&ok.status().await?));
            }
            ok.conn.disconnect().await;
        }
    }
    Ok(())
}

fn offline(cmd: &Cmd) -> Option<Result<()>> {
    match cmd {
        Cmd::Convert { swd_dir, out } => Some((|| {
            let read = |n: &str| std::fs::read(swd_dir.join(n)).map_err(|e| format!("{n}: {e}"));
            let created = std::fs::metadata(swd_dir.join("flash.bin"))
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs());
            let b = Backup::from_swd(created, read("flash.bin")?, read("uicr.bin")?, read("ficr.bin")?)?;
            std::fs::write(out, b.encode()).map_err(|e| e.to_string())?;
            println!("wrote {}", out.display());
            Ok(())
        })()),
        Cmd::Show { backup } => Some((|| {
            let b = Backup::decode(&std::fs::read(backup).map_err(|e| e.to_string())?)?;
            println!("made {} UTC, {}", date(b.created), steps::describe_backup(&b));
            for (addr, data) in &b.regions {
                if *addr == openclimb_link::protocol::backup::STOCK_FILE {
                    println!("  Wahoo's firmware file    {:7} bytes", data.len());
                    continue;
                }
                println!(
                    "  {addr:#010x}-{:#010x}  {:7} bytes",
                    addr + data.len() as u32 - 1,
                    data.len()
                );
            }
            match steps::check_backup(&b) {
                Ok(()) => println!("enough to return to Wahoo's firmware"),
                Err(e) => println!("NOT enough to return to Wahoo's firmware: {e}"),
            }
            Ok(())
        })()),
        _ => None,
    }
}

#[tokio::main]
async fn main() {
    let args = Args::parse();
    let r = match offline(&args.cmd) {
        Some(r) => r,
        None => run(args).await,
    };
    if let Err(e) = r {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}
