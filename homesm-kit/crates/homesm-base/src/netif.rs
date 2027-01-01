//! What kind of connection a network interface of this machine is, read
//! from the kernel's `/sys/class/net/<name>` (Linux): whether it is a
//! mobile-data modem, and which interface carries the default route. The
//! core lists this machine's connections with it (docs/contracts/api.md,
//! "This machine's connections"); a module that must not use mobile data by
//! itself (the internet speed test) asks it too.

use std::path::Path;

/// Drivers of mobile-data modems that show as an Ethernet interface: RNDIS
/// (an LTE module such as the SMHUB's, or a phone sharing its data), QMI,
/// MBIM and Huawei's NCM.
pub const MODEM_DRIVERS: [&str; 4] = ["rndis_host", "qmi_wwan", "cdc_mbim", "huawei_cdc_ncm"];
/// USB makers of mobile modems, for the generic drivers that run USB cable
/// adapters too (`cdc_ether`, `cdc_ncm`): SIMCom, Quectel, Huawei, ZTE,
/// Sierra Wireless, Fibocom, Telit.
pub const MODEM_MAKERS: [&str; 7] = ["1e0e", "2c7c", "12d1", "19d2", "1199", "2cb7", "1bc7"];

fn text(dir: &Path, file: &str) -> Option<String> {
    std::fs::read_to_string(dir.join(file))
        .ok()
        .map(|s| s.trim().to_owned())
}

/// Whether an interface (its folder in `/sys/class/net`) is a mobile-data
/// modem: the kernel says so in its `uevent`, or its driver or its USB
/// maker does.
pub fn is_mobile(dir: &Path, uevent: Option<&str>) -> bool {
    if uevent.is_some_and(|u| u.lines().any(|l| l == "DEVTYPE=wwan")) {
        return true;
    }
    let driver = std::fs::read_link(dir.join("device/driver"))
        .ok()
        .and_then(|p| p.file_name().and_then(|n| n.to_str()).map(str::to_owned));
    match driver.as_deref() {
        Some(d) if MODEM_DRIVERS.contains(&d) => true,
        // The USB device whose interface it is: one up from the interface.
        Some("cdc_ether" | "cdc_ncm") => {
            text(&dir.join("device/.."), "idVendor").is_some_and(|v| MODEM_MAKERS.contains(&v.as_str()))
        }
        _ => false,
    }
}

/// The interface of the IPv4 default route with the lowest metric, from
/// the text of `/proc/net/route`.
pub fn default_route(route: &str) -> Option<String> {
    // Iface Destination Gateway Flags RefCnt Use Metric Mask ...
    const RTF_UP: u32 = 0x1;
    route
        .lines()
        .skip(1)
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            let flags = u32::from_str_radix(f.get(3)?, 16).ok()?;
            let metric: u32 = f.get(6)?.parse().ok()?;
            let name = (*f.first()?).to_owned();
            (*f.get(1)? == "00000000" && *f.get(7)? == "00000000" && flags & RTF_UP != 0)
                .then_some((metric, name))
        })
        .min()
        .map(|(_, name)| name)
}

/// Whether this machine reaches the internet over mobile data now: its
/// default route goes through a mobile-data modem. False where that cannot
/// be read (another system than Linux, a container).
pub fn on_mobile_data() -> bool {
    on_mobile_data_in(Path::new("/proc/net/route"), Path::new("/sys/class/net"))
}

/// [`on_mobile_data`] with the kernel's files elsewhere, for tests.
pub fn on_mobile_data_in(route: &Path, sys_class_net: &Path) -> bool {
    let Some(name) = std::fs::read_to_string(route)
        .ok()
        .and_then(|r| default_route(&r))
    else {
        return false;
    };
    if name.contains('/') || name.contains("..") {
        return false;
    }
    let dir = sys_class_net.join(&name);
    let uevent = std::fs::read_to_string(dir.join("uevent")).ok();
    is_mobile(&dir, uevent.as_deref())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    const ROUTE: &str = "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT
eth0\t00000000\t0101A8C0\t0003\t0\t0\t100\t00000000\t0\t0\t0
eth0\t0001A8C0\t00000000\t0001\t0\t0\t100\t00FFFFFF\t0\t0\t0
usb0\t00000000\t01085DC0\t0003\t0\t0\t50\t00000000\t0\t0\t0
wlan0\t00000000\t0101A8C0\t0002\t0\t0\t10\t00000000\t0\t0\t0
";

    #[test]
    fn the_default_route_with_the_lowest_metric_wins() {
        // wlan0's route is down (no RTF_UP), so usb0's metric 50 beats eth0's 100.
        assert_eq!(default_route(ROUTE).as_deref(), Some("usb0"));
        assert_eq!(default_route("Iface\tDestination\n"), None);
    }

    #[test]
    fn a_modem_behind_the_default_route_is_mobile_data() {
        let root = std::env::temp_dir().join(format!("homesm-netif-{}", crate::ids::random(8)));
        let usb0 = root.join("net/usb0");
        std::fs::create_dir_all(usb0.join("device")).unwrap();
        std::fs::write(usb0.join("uevent"), "DEVTYPE=wwan\nINTERFACE=usb0\n").unwrap();
        let route = root.join("route");
        std::fs::write(&route, ROUTE).unwrap();
        assert!(on_mobile_data_in(&route, &root.join("net")));
        std::fs::write(usb0.join("uevent"), "INTERFACE=usb0\n").unwrap();
        assert!(!on_mobile_data_in(&route, &root.join("net")));
        assert!(!on_mobile_data_in(&root.join("none"), &root.join("net")));
        let _ = std::fs::remove_dir_all(root);
    }
}
