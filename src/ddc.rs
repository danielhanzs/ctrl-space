// SPDX-License-Identifier: GPL-3.0-only

//! External monitors' brightness over DDC/CI, through the host's `ddcutil`
//! (it needs the i2c devices: the `i2c` group, or ddcutil's udev rule).
//! Monitors without a backlight COSMIC can set, on a desktop, mostly.


#[derive(Debug, Clone, PartialEq)]
pub struct Monitor {
    /// Its i2c bus. Asked for by it, ddcutil goes straight there; by its
    /// display number it looks through every bus first, each time, and the
    /// whole screen (the pointer too) stutters for the seconds that takes.
    pub bus: u8,
    pub name: String,
    pub level: u16,
    pub max: u16,
}

async fn ddcutil(args: &[&str]) -> Option<String> {
    // Asking a monitor over i2c takes a while; one that hangs, longer.
    crate::host::output("ddcutil", args, 10).await.ok()
}

use std::{
    collections::{BTreeMap, HashMap},
    fs::OpenOptions,
    io::{Read, Write},
    os::fd::AsRawFd,
    sync::{Arc, LazyLock, Mutex},
    time::Duration,
};

const I2C_SLAVE: libc::c_ulong = 0x0703;
const ADDR_EDID: libc::c_ulong = 0x50;
const ADDR_DDCCI: libc::c_ulong = 0x37;
const VCP_BRIGHTNESS: u8 = 0x10;

static BUS_LOCKS: LazyLock<Mutex<HashMap<u8, Arc<Mutex<()>>>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn bus_lock(bus: u8) -> Arc<Mutex<()>> {
    let mut map = BUS_LOCKS.lock().unwrap_or_else(|e| e.into_inner());
    map.entry(bus).or_insert_with(|| Arc::new(Mutex::new(()))).clone()
}

fn is_display_i2c_adapter(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    const BLOCK: &[&str] = &[
        "smbus",
        "designware",
        "synopsys",
        "hid",
        "elan",
        "thunderbolt",
        "ucsi",
        "pmic",
        "battery",
    ];
    if BLOCK.iter().any(|b| lower.contains(b)) {
        return false;
    }
    const ALLOW: &[&str] = &[
        "nvidia",
        "amdgpu",
        "radeon",
        "i915",
        "gmbus",
        "aux",
        "dpddc",
        "nouveau",
        "drm",
        "xe",
        "vc4",
        "msm",
        "rockchip",
        "panfrost",
        "asahi",
    ];
    ALLOW.iter().any(|a| lower.contains(a))
}

fn parse_edid_model(edid: &[u8]) -> Option<String> {
    const HEADER: [u8; 8] = [0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00];
    if edid.len() < 128 || edid[..8] != HEADER {
        return None;
    }
    for offset in [54usize, 72, 90, 108] {
        let block = &edid[offset..offset + 18];
        if block[..5] == [0x00, 0x00, 0x00, 0xFC, 0x00] {
            let raw = &block[5..18];
            let end = raw.iter().position(|&b| b == b'\n' || b == 0).unwrap_or(raw.len());
            let name = std::str::from_utf8(&raw[..end]).ok()?.trim();
            if !name.is_empty() && name.bytes().all(|b| (0x20..=0x7E).contains(&b)) {
                return Some(name.to_string());
            }
        }
    }
    None
}

fn ddcci_get_vcp_packet(vcp: u8) -> [u8; 5] {
    let chk = 0x6E ^ 0x51 ^ 0x82 ^ 0x01 ^ vcp;
    [0x51, 0x82, 0x01, vcp, chk]
}

fn ddcci_set_vcp_packet(vcp: u8, value: u16) -> [u8; 7] {
    let [hi, lo] = value.to_be_bytes();
    let chk = 0x6E ^ 0x51 ^ 0x84 ^ 0x03 ^ vcp ^ hi ^ lo;
    [0x51, 0x84, 0x03, vcp, hi, lo, chk]
}

fn parse_ddcci_vcp_reply(buf: &[u8], expected_vcp: u8) -> Option<(u16, u16)> {
    if buf.len() < 11
        || buf[0] != 0x6E
        || buf[1] != 0x88
        || buf[2] != 0x02
        || buf[3] != 0x00
        || buf[4] != expected_vcp
    {
        return None;
    }
    let checksum = buf[..10].iter().fold(0x50u8, |acc, &b| acc ^ b);
    if checksum != buf[10] {
        return None;
    }
    let max = u16::from_be_bytes([buf[6], buf[7]]);
    if max == 0 {
        return None;
    }
    let cur = u16::from_be_bytes([buf[8], buf[9]]);
    Some((cur, max))
}

fn discover_i2c_buses() -> Vec<(u8, Option<String>)> {
    let mut found: BTreeMap<u8, Option<String>> = BTreeMap::new();
    if let Ok(entries) = std::fs::read_dir("/sys/class/drm") {
        for entry in entries.flatten() {
            let fname = entry.file_name().to_string_lossy().into_owned();
            if !fname.starts_with("card") || !fname.contains('-') {
                continue;
            }
            if fname.contains("-eDP-") || fname.contains("-LVDS-") || fname.contains("-DSI-") {
                continue;
            }
            let dir = entry.path();
            let status = std::fs::read_to_string(dir.join("status")).unwrap_or_default();
            if status.trim() != "connected" {
                continue;
            }
            let i2c_dev_dir = dir.join("ddc/i2c-dev");
            let Ok(devs) = std::fs::read_dir(i2c_dev_dir) else { continue };
            let model = std::fs::read(dir.join("edid")).ok().and_then(|bytes| parse_edid_model(&bytes));
            for dev in devs.flatten() {
                let name = dev.file_name().to_string_lossy().into_owned();
                if let Some(bus) = name.strip_prefix("i2c-").and_then(|n| n.parse::<u8>().ok()) {
                    found.entry(bus).or_insert_with(|| model.clone());
                }
            }
        }
    }
    if let Ok(entries) = std::fs::read_dir("/sys/bus/i2c/devices") {
        for entry in entries.flatten() {
            let fname = entry.file_name().to_string_lossy().into_owned();
            let Some(bus) = fname.strip_prefix("i2c-").and_then(|n| n.parse::<u8>().ok()) else {
                continue;
            };
            if found.contains_key(&bus) {
                continue;
            }
            let name = std::fs::read_to_string(entry.path().join("name")).unwrap_or_default();
            if is_display_i2c_adapter(&name) {
                found.insert(bus, None);
            }
        }
    }
    found.into_iter().collect()
}

fn i2c_read_edid_model(file: &mut std::fs::File) -> Option<String> {
    // SAFETY: valid open `/dev/i2c-*` fd and standard `I2C_SLAVE` ioctl with 7-bit address.
    if unsafe { libc::ioctl(file.as_raw_fd(), I2C_SLAVE as _, ADDR_EDID) } < 0 {
        return None;
    }
    file.write_all(&[0x00]).ok()?;
    let mut edid = [0u8; 128];
    file.read_exact(&mut edid).ok()?;
    parse_edid_model(&edid)
}

fn i2c_get_brightness(bus: u8, known_name: Option<String>) -> Option<Monitor> {
    let lock = bus_lock(bus);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    let mut file = OpenOptions::new().read(true).write(true).open(format!("/dev/i2c-{bus}")).ok()?;
    let model = match known_name {
        Some(name) => Some(name),
        None => {
            // Probe EDID first; skip non-monitor buses quickly without touching 0x37.
            let name = i2c_read_edid_model(&mut file)?;
            Some(name)
        }
    };
    // SAFETY: valid open `/dev/i2c-*` fd and standard `I2C_SLAVE` ioctl with 7-bit address.
    if unsafe { libc::ioctl(file.as_raw_fd(), I2C_SLAVE as _, ADDR_DDCCI) } < 0 {
        return None;
    }
    let req = ddcci_get_vcp_packet(VCP_BRIGHTNESS);
    let mut reply = [0u8; 11];
    for _ in 0..2 {
        if file.write_all(&req).is_err() {
            std::thread::sleep(Duration::from_millis(45));
            continue;
        }
        std::thread::sleep(Duration::from_millis(45));
        if file.read_exact(&mut reply).is_ok()
            && let Some((level, max)) = parse_ddcci_vcp_reply(&reply, VCP_BRIGHTNESS)
        {
            let name = model.unwrap_or_else(|| format!("Display i2c-{bus}"));
            return Some(Monitor { bus, name, level, max });
        }
    }
    None
}

fn i2c_set_brightness(bus: u8, level: u16) -> bool {
    let lock = bus_lock(bus);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(mut file) = OpenOptions::new().read(true).write(true).open(format!("/dev/i2c-{bus}")) else {
        return false;
    };
    // SAFETY: valid open `/dev/i2c-*` fd and standard `I2C_SLAVE` ioctl with 7-bit address.
    if unsafe { libc::ioctl(file.as_raw_fd(), I2C_SLAVE as _, ADDR_DDCCI) } < 0 {
        return false;
    }
    let pkt = ddcci_set_vcp_packet(VCP_BRIGHTNESS, level);
    for _ in 0..2 {
        if file.write_all(&pkt).is_ok() {
            std::thread::sleep(Duration::from_millis(50));
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

/// The monitors that answer, with their brightness; uses native `/dev/i2c-*`
/// DDC/CI outside Flatpak, falling back to `ddcutil` where needed.
pub async fn monitors() -> Vec<Monitor> {
    if !crate::host::in_flatpak()
        && let Ok(found) = tokio::task::spawn_blocking(|| {
            discover_i2c_buses()
                .into_iter()
                .filter_map(|(bus, name)| i2c_get_brightness(bus, name))
                .collect::<Vec<_>>()
        })
        .await
        && !found.is_empty()
    {
        return found;
    }
    let Some(found) = ddcutil(&["detect", "--terse"]).await else { return Vec::new() };
    let mut monitors = Vec::new();
    for (bus, name) in parse_detect(&found) {
        let number = bus.to_string();
        let Some(level) = ddcutil(&["getvcp", "10", "--bus", &number, "--terse"]).await else { continue };
        if let Some((level, max)) = parse_level(&level) {
            monitors.push(Monitor { bus, name, level, max });
        }
    }
    monitors
}

pub async fn set(bus: u8, level: u16) {
    if !crate::host::in_flatpak()
        && tokio::task::spawn_blocking(move || i2c_set_brightness(bus, level))
            .await
            .unwrap_or(false)
    {
        return;
    }
    let (number, level) = (bus.to_string(), level.to_string());
    if ddcutil(&["setvcp", "10", &level, "--bus", &number, "--noverify"]).await.is_none() {
        tracing::warn!("ddcutil could not set the brightness of the monitor on bus {number}");
    }
}

/// "Display 1" blocks, each with an "I2C bus: /dev/i2c-5" line and a
/// "Monitor: MFG:Model:Serial" one: the bus, and a name.
fn parse_detect(text: &str) -> Vec<(u8, String)> {
    let mut found = Vec::new();
    let (mut display, mut bus) = (None::<u8>, None::<u8>);
    for line in text.lines() {
        let field = line.trim();
        if let Some(n) = line.strip_prefix("Display ") {
            (display, bus) = (n.trim().parse().ok(), None);
        } else if line.starts_with(|c: char| !c.is_whitespace()) {
            // "Invalid display" and the like.
            display = None;
        } else if let Some(device) = field.strip_prefix("I2C bus:") {
            bus = device.trim().strip_prefix("/dev/i2c-").and_then(|n| n.parse().ok());
        } else if let (Some(n), Some(bus), Some(monitor)) = (display, bus, field.strip_prefix("Monitor:")) {
            let model = monitor.trim().split(':').nth(1).unwrap_or("").trim();
            found.push((bus, if model.is_empty() { format!("Display {n}") } else { model.to_string() }));
        }
    }
    found
}

/// "VCP 10 C 50 100": now, most.
fn parse_level(text: &str) -> Option<(u16, u16)> {
    let fields: Vec<&str> = text.split_whitespace().collect();
    match fields.as_slice() {
        ["VCP", "10", "C", level, max, ..] => Some((level.parse().ok()?, max.parse().ok().filter(|m: &u16| *m > 0)?)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_ddcutil() {
        let detect = "Display 1\n   I2C bus:  /dev/i2c-5\n   Monitor:  DEL:DELL P2416D:07C536970JDS\n\n\
                      Invalid display\n   I2C bus:  /dev/i2c-7\n   Monitor:  XXX:Broken:1\n\n\
                      Display 2\n   I2C bus:  /dev/i2c-8\n   Monitor:  GSM::123\n";
        assert_eq!(parse_detect(detect), vec![(5, "DELL P2416D".into()), (8, "Display 2".into())]);
        assert_eq!(parse_level("VCP 10 C 50 100\n"), Some((50, 100)));
        assert_eq!(parse_level("VCP 10 ERR"), None);
        assert_eq!(parse_level("VCP 10 C 5 0"), None);
    }

    #[test]
    fn handles_empty_and_malformed_ddcutil() {
        assert!(parse_detect("").is_empty());
        assert!(parse_detect("No displays found\n").is_empty());
        assert_eq!(parse_detect("Display nope\n   Monitor: A:B:C\n"), Vec::new());
        // No bus to ask it by.
        assert_eq!(parse_detect("Display 1\n   Monitor: A:B:C\n"), Vec::new());
        assert_eq!(parse_level(""), None);
        assert_eq!(parse_level("VCP 10 C x 100"), None);
    }

    #[test]
    fn parses_edid_model_and_ddcci_packets() {
        let mut edid = [0u8; 128];
        edid[..8].copy_from_slice(&[0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00]);
        edid[72..77].copy_from_slice(&[0x00, 0x00, 0x00, 0xFC, 0x00]);
        edid[77..87].copy_from_slice(b"DELL U2723");
        edid[87] = b'\n';
        assert_eq!(parse_edid_model(&edid).as_deref(), Some("DELL U2723"));
        assert_eq!(parse_edid_model(&[0u8; 10]), None);

        assert_eq!(ddcci_get_vcp_packet(0x10), [0x51, 0x82, 0x01, 0x10, 0x6E ^ 0x51 ^ 0x82 ^ 0x01 ^ 0x10]);
        assert_eq!(ddcci_set_vcp_packet(0x10, 0x0032), [0x51, 0x84, 0x03, 0x10, 0x00, 0x32, 0x6E ^ 0x51 ^ 0x84 ^ 0x03 ^ 0x10 ^ 0x32]);

        let mut reply = [0x6E, 0x88, 0x02, 0x00, 0x10, 0x00, 0x00, 100, 0x00, 42, 0x00];
        reply[10] = reply[..10].iter().fold(0x50u8, |a, &b| a ^ b);
        assert_eq!(parse_ddcci_vcp_reply(&reply, 0x10), Some((42, 100)));

        // Bad checksum
        let mut bad_chk = reply;
        bad_chk[10] ^= 1;
        assert_eq!(parse_ddcci_vcp_reply(&bad_chk, 0x10), None);

        // Non-zero result code
        let mut err = reply;
        err[3] = 0x01;
        err[10] = err[..10].iter().fold(0x50u8, |a, &b| a ^ b);
        assert_eq!(parse_ddcci_vcp_reply(&err, 0x10), None);

        // max == 0
        let mut zero_max = [0x6E, 0x88, 0x02, 0x00, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
        zero_max[10] = zero_max[..10].iter().fold(0x50u8, |a, &b| a ^ b);
        assert_eq!(parse_ddcci_vcp_reply(&zero_max, 0x10), None);

        assert!(is_display_i2c_adapter("NVIDIA i2c adapter 1 at 2:00.0"));
        assert!(is_display_i2c_adapter("AMDGPU DM i2c hw bus 0"));
        assert!(is_display_i2c_adapter("i915 gmbus dpb"));
        assert!(!is_display_i2c_adapter("SMBus I801 adapter at 0000:80:1f.4"));
        assert!(!is_display_i2c_adapter("Synopsys DesignWare I2C adapter"));
        assert!(!is_display_i2c_adapter("i2c-ELAN06FA:00"));
    }
}
