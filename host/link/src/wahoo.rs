//! Wahoo's firmware and its bootloader's DFU mode.

use openclimb_protocol::wahoo::{self, op};

use crate::{Conn, Host, Result, Target, uuid};

pub fn stock_target() -> Target {
    Target {
        what: "the Climb running Wahoo's firmware",
        name: None,
        name_prefix: Some(wahoo::NAME_PREFIX),
        service: None,
        // The DFU service is listed too so a browser may reach it after the restart.
        services: vec![uuid(wahoo::E002_SERVICE), uuid(wahoo::DFU_SERVICE)],
    }
}

pub fn dfu_target() -> Target {
    Target {
        what: "Wahoo's update mode (DFU)",
        name: Some(wahoo::DFU_NAME),
        name_prefix: None,
        service: Some(uuid(wahoo::DFU_SERVICE)),
        services: vec![uuid(wahoo::DFU_SERVICE)],
    }
}

/// Restarts a Climb running Wahoo's firmware into its bootloader's DFU mode.
pub async fn enter_dfu<H: Host>(h: &H, stock: &H::Device) -> Result<()> {
    h.status("Connecting to the Climb…");
    let conn = h.connect(stock, &stock_target()).await?;
    let mut replies = conn.subscribe(uuid(wahoo::E002)).await?;
    h.sleep(300).await;
    conn.write(uuid(wahoo::E002), &[wahoo::CLAIM], false).await?;
    replies.next(h, 5000).await?;
    conn.write(uuid(wahoo::E002), &[wahoo::ENTER_DFU], false).await?;
    h.log("the Climb restarts into Wahoo's update mode");
    h.sleep(1500).await;
    conn.disconnect().await;
    h.sleep(2500).await;
    Ok(())
}

/// Sends an application through Wahoo's DFU mode; the bootloader checks it and
/// starts it. `check_product` refuses anything but a hardware revision 3
/// KICKR CLIMB, which needs Wahoo's product page at 0x7F000 to be in place.
pub async fn upload<H: Host>(
    h: &H,
    device: &H::Device,
    image: &[u8],
    softdevice: u16,
    check_product: bool,
) -> Result<()> {
    h.status("Connecting to Wahoo's update mode…");
    let conn = h.connect(device, &dfu_target()).await?;
    let r = send(h, &conn, image, softdevice, check_product).await;
    conn.disconnect().await;
    r
}

async fn send<H: Host>(h: &H, conn: &H::Conn, image: &[u8], softdevice: u16, check_product: bool) -> Result<()> {
    let cp = uuid(wahoo::DFU_CONTROL);
    let packet = uuid(wahoo::DFU_PACKET);
    let mut replies = conn.subscribe(cp).await?;
    h.sleep(300).await;

    if check_product {
        conn.write(cp, &[op::PRODUCT_INFO], true).await?;
        let r = replies.next(h, 10_000).await?;
        let (product, hw) = wahoo::product(&r).ok_or_else(|| format!("unexpected answer {r:02x?}"))?;
        h.log(&format!(
            "Wahoo's bootloader: product {product:#x}, hardware revision {hw}"
        ));
        if product != wahoo::CLIMB_PRODUCT || hw != wahoo::CLIMB_HARDWARE {
            conn.write(cp, &[op::EXIT], true).await?;
            return Err("this is not a hardware revision 3 KICKR CLIMB; nothing was changed".into());
        }
    }

    conn.write(cp, &[op::START, op::APPLICATION], true).await?;
    conn.write(packet, &wahoo::sizes(image.len()), false).await?;
    expect(h, &mut replies, op::START).await?;
    conn.write(cp, &[op::INIT, op::INIT_RECEIVE], true).await?;
    conn.write(packet, &wahoo::init_packet(image, softdevice), false)
        .await?;
    conn.write(cp, &[op::INIT, op::INIT_COMPLETE], true).await?;
    expect(h, &mut replies, op::INIT).await?;
    let every = wahoo::RECEIPT_EVERY;
    let mut interval = vec![op::RECEIPT_INTERVAL];
    interval.extend_from_slice(&every.to_le_bytes());
    conn.write(cp, &interval, true).await?;
    conn.write(cp, &[op::RECEIVE], true).await?;

    h.status("Sending through Wahoo's update mode…");
    let start = h.now_ms();
    let packets = image.chunks(wahoo::PACKET).count();
    for (i, chunk) in image.chunks(wahoo::PACKET).enumerate() {
        conn.write(packet, chunk, false).await?;
        if (i + 1) % every as usize == 0 && i + 1 < packets {
            let r = replies.next(h, 10_000).await?;
            if r.first() != Some(&op::RECEIPT) {
                return Err(format!("unexpected answer {r:02x?} from Wahoo's bootloader").into());
            }
        }
        if i % 50 == 0 {
            h.progress(i * wahoo::PACKET, image.len());
        }
    }
    expect(h, &mut replies, op::RECEIVE).await?;
    h.progress(image.len(), image.len());
    h.log(&format!(
        "sent {} bytes in {:.0} s",
        image.len(),
        (h.now_ms() - start) / 1000.0
    ));
    conn.write(cp, &[op::VALIDATE], true).await?;
    expect(h, &mut replies, op::VALIDATE).await?;
    conn.write(cp, &[op::ACTIVATE], true).await?;
    h.sleep(1000).await;
    Ok(())
}

async fn expect<H: Host>(h: &H, replies: &mut crate::Inbox, step: u8) -> Result<()> {
    loop {
        let r = replies.next(h, 60_000).await?;
        match r.as_slice() {
            [op::RECEIPT, ..] => continue,
            [op::RESPONSE, s, status, ..] if *s == step => {
                return if *status == op::SUCCESS {
                    Ok(())
                } else {
                    Err(format!("Wahoo's bootloader refused step {step:#x} (status {status})").into())
                };
            }
            _ => return Err(format!("unexpected answer {r:02x?} from Wahoo's bootloader").into()),
        }
    }
}

/// Wahoo's 1.0.4 firmware file, downloaded from Wahoo unless `local` holds
/// it; checked against its known hash.
pub async fn stock_file<H: Host>(h: &H, local: Option<Vec<u8>>) -> Result<Vec<u8>> {
    use sha2::{Digest, Sha256};
    let file = match local {
        Some(f) => f,
        None => {
            h.status("Getting Wahoo's firmware 1.0.4 from Wahoo…");
            h.download(wahoo::STOCK_URL).await?
        }
    };
    let digest: String = Sha256::digest(&file).iter().map(|b| format!("{b:02x}")).collect();
    if digest != wahoo::STOCK_SHA256 {
        return Err("that is not Wahoo's KICKR CLIMB 1.0.4 firmware file".into());
    }
    if wahoo::stock_image(&file).is_none() {
        return Err("the 1.0.4 file does not end with its checksum".into());
    }
    Ok(file)
}

/// The application image in Wahoo's 1.0.4 file, as [`upload`] sends it.
pub async fn stock_app<H: Host>(h: &H, local: Option<Vec<u8>>) -> Result<Vec<u8>> {
    let file = stock_file(h, local).await?;
    Ok(wahoo::stock_image(&file).unwrap_or_default().to_vec())
}
