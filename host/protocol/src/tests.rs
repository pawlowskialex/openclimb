extern crate std;

use std::path::PathBuf;
use std::vec::Vec;

use crate::backup::Backup;
use crate::crc::{crc16, crc32};
use crate::wahoo;

fn repo(path: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..").join(path)
}

#[test]
fn crcs() {
    assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    assert_eq!(crc16(b"123456789"), 0x29B1);
}

#[test]
fn backup_round_trip() {
    let b = Backup {
        created: 1_766_000_000,
        device_id: [1, 2, 3, 4, 5, 6, 7, 8],
        regions: std::vec![
            (0, std::vec![0xAA; 0x1000]),
            (0x77000, (0..=255u8).cycle().take(0x2000).collect())
        ],
    };
    let raw = b.encode();
    assert_eq!(Backup::decode(&raw).unwrap(), b);
    let mut damaged = raw.clone();
    damaged[40] ^= 1;
    assert!(Backup::decode(&damaged).is_err());
    assert_eq!(b.get(0x77010, 4).unwrap(), &[0x10, 0x11, 0x12, 0x13]);
    assert!(b.get(0x78ffe, 4).is_none());
}

#[test]
fn backup_keeps_wahoos_file_apart_from_flash() {
    let mut b = Backup {
        created: 1,
        device_id: [0; 8],
        regions: std::vec![(0, std::vec![0x11; 0x80000])],
    };
    assert!(b.stock_file().is_none());
    b.set_stock_file(std::vec![1, 2, 3]);
    b.set_stock_file(std::vec![4, 5, 6, 7]);
    let back = Backup::decode(&b.encode()).unwrap();
    assert_eq!(back.stock_file().unwrap(), &[4, 5, 6, 7]);
    assert_eq!(back.regions.len(), 2);
    assert_eq!(back.get(0x7F000, 0x1000).unwrap(), &[0x11; 0x1000][..]);
}

#[test]
fn update_replies() {
    use crate::openclimb::{dfu, dfu_response, needs_press};
    assert!(needs_press(dfu::BEGIN, &[0x81, 6]));
    assert!(!needs_press(dfu::BEGIN, &[0x81, 0]));
    assert!(!needs_press(dfu::BEGIN, &[0x85, 6]));
    assert!(
        dfu_response(dfu::BEGIN, &[0x81, 6])
            .unwrap_err()
            .contains("centre button")
    );
    assert_eq!(dfu_response(dfu::IDENTIFY, &[0x87, 0, 9, 9]).unwrap(), &[9, 9]);
}

/// Matches the format the Python tool wrote (when the dev unit's backups exist).
#[test]
fn reads_existing_backups() {
    let Ok(dir) = std::fs::read_dir(repo("backups")) else {
        return;
    };
    for e in dir.flatten() {
        if e.path().extension().is_some_and(|x| x == "okbackup") {
            let raw = std::fs::read(e.path()).unwrap();
            let b = Backup::decode(&raw).unwrap();
            assert_eq!(b.encode(), raw);
            assert_eq!(b.pot_calibration().unwrap(), (626, 3326));
        }
    }
}

#[test]
fn stock_file_and_init_packet() {
    let Ok(file) = std::fs::read(repo("firmware/v1.0.4/Prod00034_HW003_KICKR_CLIMB_1.1.0.4.bin")) else {
        return;
    };
    let image = wahoo::stock_image(&file).unwrap();
    assert_eq!(image.len(), 0xB264);
    let init: Vec<u8> = wahoo::init_packet(image, 0x8E);
    assert_eq!(
        init,
        [
            0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01, 0x00, 0x8e, 0x00, 0x27, 0xe8
        ]
    );
}

#[test]
fn uuids() {
    assert_eq!(wahoo::DFU_SERVICE, 0xa026ee0a_0a7d_4ab3_97fa_f1500f9feb8b);
    assert_eq!(crate::bootstrap::READOUT, 0x6f6b0103_5d3c_4a8e_9b1f_2c7e4d6a8b90);
    assert_eq!(crate::openclimb::SETTINGS, 0x6f6b0007_5d3c_4a8e_9b1f_2c7e4d6a8b90);
}

#[test]
fn settings_round_trip() {
    let raw = [
        2u8, 100, 100, 50, 20, 40, 0xd0, 0x07, 0x18, 0xfc, 0xed, 0x03, 0x48, 0x0d, 0x72, 0x02, 0xfe, 0x0c,
    ];
    let s = crate::openclimb::Settings::decode(&raw).unwrap();
    assert_eq!(
        (s.max_grade, s.min_grade, s.pot_min, s.pot_max),
        (2000, -1000, 626, 3326)
    );
    assert_eq!((s.intensity, s.descent_intensity), (100, 100));
    let mut long = raw.to_vec();
    long.extend_from_slice(&[100, 0, 100, 0]);
    assert_eq!(s.encode(), long);

    let mut zwift = s;
    (zwift.intensity, zwift.descent_intensity) = (200, 400);
    let sent = zwift.encode();
    assert_eq!((sent[1], &sent[18..]), (150, &[200, 0, 0x90, 0x01][..]));
    assert_eq!(crate::openclimb::Settings::decode(&sent), Some(zwift));
}
