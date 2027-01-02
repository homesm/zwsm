//! USB serial ports and what their USB descriptors say. On Linux a port is named by its stable
//! `/dev/serial/by-id` link when it has one, so the configuration survives a replug.

use super::{Found, Status, text};

/// Ports read at most.
const PORTS: usize = 16;

/// Words in a USB product or manufacturer string that make a Z-Wave controller.
const ZWAVE: [&str; 7] = ["z-wave", "zwave", "z-stick", "uzb", "zwa-2", "zst10", "zst39"];
/// Words that make a Zigbee or Thread adapter, which is not opened.
const ZIGBEE: [&str; 9] = [
    "zigbee",
    "conbee",
    "zbdongle",
    "zbt-1",
    "zbt-2",
    "skyconnect",
    "slzb",
    "sonoff",
    "thread",
];
/// USB IDs of Zigbee-only adapters.
const ZIGBEE_IDS: [&str; 2] = ["1cf1:0030", "1a86:55d4"];

/// Whether a product text names a Zigbee or Thread adapter and no Z-Wave controller.
pub fn zigbee_text(product: &str) -> bool {
    let p = product.to_ascii_lowercase();
    ZIGBEE.iter().any(|w| p.contains(w)) && !ZWAVE.iter().any(|w| p.contains(w))
}

/// The product part of a udev by-id name such as `usb-Vendor_Product_Serial-if00-port0`.
pub fn by_id_product(name: &str) -> Option<String> {
    let name = name.strip_prefix("usb-")?;
    let name = match name.rfind("-if") {
        Some(at) => &name[..at],
        None => name,
    };
    let (product, _serial) = name.rsplit_once('_').unwrap_or((name, ""));
    let mut words: Vec<&str> = product.split('_').filter(|w| !w.is_empty()).collect();
    words.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    text(&words.join(" "))
}

/// The USB serial ports, each `Unknown` (to be asked) or `NotZwave` (a Zigbee adapter, not
/// opened). `None` where ports cannot be listed.
pub fn ports() -> Option<Vec<Found>> {
    let list = zwsm_driver::transport::usb_serial_ports()?;
    let by_id = by_id_links();
    let mut out = Vec::new();
    for p in list.into_iter().take(PORTS) {
        let usb_id = format!("{:04x}:{:04x}", p.vid, p.pid);
        let manufacturer = p.manufacturer.as_deref().and_then(text);
        let product = p.product.as_deref().and_then(text);
        let description = [manufacturer.as_deref(), product.as_deref()]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" ");
        let path = by_id
            .iter()
            .find(|(tty, _)| *tty == p.path)
            .map(|(_, link)| link.clone())
            .unwrap_or(p.path);
        let zigbee = ZIGBEE_IDS.contains(&usb_id.as_str()) || zigbee_text(&description);
        out.push(Found {
            port: path,
            connection: "serial",
            source: "usb",
            name: product
                .clone()
                .or_else(|| manufacturer.clone())
                .unwrap_or_else(|| "USB serial port".into()),
            vendor: manufacturer,
            usb_id: Some(usb_id),
            serial_number: p.serial_number.as_deref().and_then(text),
            status: if zigbee { Status::NotZwave } else { Status::Unknown },
            detail: zigbee.then(|| "a Zigbee or Thread adapter; not opened".to_string()),
            ..Found::default()
        });
    }
    Some(out)
}

/// Processes and open files looked at, at most, for a port's holder.
const PROCESSES: usize = 4096;
const FILES: usize = 65_536;

/// Another program that holds the serial port `path` open, on Linux: a UUCP lock file, or a
/// process whose open files include the device (as far as this user may see them). A program
/// that does not lock the port (ser2net without UUCP locks) is not seen by the exclusive open
/// a probe makes, so it is looked for here first.
pub fn holder(path: &str) -> Option<String> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let device = std::fs::canonicalize(path).ok()?;
    let name = device.file_name()?.to_str()?.to_string();
    for dir in ["/var/lock", "/run/lock"] {
        let lock = std::path::Path::new(dir).join(format!("LCK..{name}"));
        if let Ok(text) = std::fs::read_to_string(&lock) {
            let pid = text.trim().to_string();
            return Some(format!("locked by process {pid}"));
        }
    }
    let me = std::process::id().to_string();
    let mut files = 0usize;
    let processes = std::fs::read_dir("/proc").ok()?;
    for entry in processes.flatten().take(PROCESSES) {
        let pid = entry.file_name();
        let Some(pid) = pid.to_str().filter(|p| p.chars().all(|c| c.is_ascii_digit())) else {
            continue;
        };
        if pid == me {
            continue;
        }
        // Another user's processes cannot be read: they are not seen.
        let Ok(fds) = std::fs::read_dir(entry.path().join("fd")) else {
            continue;
        };
        for fd in fds.flatten() {
            files += 1;
            if files > FILES {
                return None;
            }
            if std::fs::read_link(fd.path()).is_ok_and(|target| target == device) {
                let program = std::fs::read_to_string(entry.path().join("comm"))
                    .map(|c| c.trim().to_string())
                    .unwrap_or_default();
                return Some(format!("open in {program} (process {pid})"));
            }
        }
    }
    None
}

/// `/dev/ttyUSB0` → `/dev/serial/by-id/usb-…`, on Linux.
fn by_id_links() -> Vec<(String, String)> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir("/dev/serial/by-id") else {
        return out;
    };
    for entry in entries.flatten().take(PORTS * 2) {
        let link = entry.path();
        let Ok(target) = std::fs::canonicalize(&link) else {
            continue;
        };
        let (Some(target), Some(link)) = (target.to_str(), link.to_str()) else {
            continue;
        };
        // The first interface of a device with several.
        match out.iter_mut().find(|(t, _): &&mut (String, String)| t == target) {
            Some((_, old)) if link < old.as_str() => *old = link.to_string(),
            Some(_) => {}
            None => out.push((target.to_string(), link.to_string())),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn by_id_names_give_the_product() {
        assert_eq!(
            by_id_product("usb-Silicon_Labs_CP2102N_USB_to_UART_Bridge_Controller_a8ea49eda979ed11ad8dd10ffef7b791-if00-port0").as_deref(),
            Some("Silicon Labs CP2102N USB to UART Bridge Controller")
        );
        assert_eq!(by_id_product("pci-0000"), None);
    }

    #[test]
    fn zigbee_adapters_are_told_from_z_wave_ones() {
        assert!(zigbee_text("ITead Sonoff Zigbee 3.0 USB Dongle Plus"));
        assert!(zigbee_text("SMLIGHT SLZB-07"));
        assert!(!zigbee_text("Silicon Labs CP2102N USB to UART Bridge Controller"));
        assert!(
            !zigbee_text("Nortek HUSBZB-1 Z-Wave Zigbee"),
            "a combined stick has a Z-Wave port"
        );
        assert!(!zigbee_text("Nabu Casa ZWA-2"));
    }
}
