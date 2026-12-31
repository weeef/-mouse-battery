//! Battery readers for headsets.
//!
//! Corsair, VID 0x1B1C - protocol notes from BatteryHub's Corsair driver (which credits
//! HeadsetControl and ckb-next):
//!   * "Bragi" (HS80 RGB Wireless, Virtuoso, Void V2, HS80 MAX...): vendor collection FF42.
//!     GET = 02 <target> 02 <property> (after report id 0), reply 02 <source> 02 <status>
//!     <value, 4 bytes LE> (the HS80 RGB receiver takes 64-byte writes starting 02 and
//!     answers 01 <source>...); newer receivers use the "plain" framing without the 02.
//!     Target 08 is the receiver/device itself, 09.. are devices paired to a receiver
//!     (property 36 on 08 is a bitmask of connected ones); the reply's source is target & 7.
//!     Property 0F = battery 0..1000, 10 = charge state (1 charging, 3 full). Read-only.
//!   * "Void" (Void / Void Pro / Void Elite / HS70 / older HS80): output report C9 64,
//!     reply byte 2 = % (bit 7 = mic up), byte 4 = status (0 off, 1-2 ok, 4-5 charging).
//!
//! Fractal Scape, VID 0x36BC (2.4 GHz dongle 0x0001, headset on its cable 0x2001) - protocol
//! notes from BatteryHub's Fractal driver, which took them from Fractal's own WebHID app:
//!   * vendor collection FF00:0001, output report 02 <device type> 21 (GET_DEVICE_STATE),
//!     input report 02 <device type> 21 <payload>; type 11 = dongle, F1 = headset
//!   * dongle reply byte 4 = 1 when the headset is linked to it
//!   * headset reply byte 15 = battery %, byte 23 = 1 on the USB cable (charging)
//!   * on its charging stand the headset unlinks from the dongle and shows as off
//!
//! Bluetooth headsets - the level Windows itself shows in Settings: the hands-free profile
//! node (service 111E) of a paired headset carries the battery property
//! {104EA319-6EE2-4701-BD47-8DDBF425BBE5} 2. Windows keeps that value after the headset
//! disconnects, so only headsets the Bluetooth API reports as connected are shown.

use crate::devices::{intern, Kind, Reading};
use hidapi::{HidApi, HidDevice};
use std::collections::HashMap;
use std::ffi::CString;

// ------------------------------------------------------------------ Corsair

const CORSAIR_VID: u16 = 0x1B1C;
const VOID_PIDS: [u16; 18] = [
    0x1B1C, 0x1B27, 0x0A14, 0x0A16, 0x0A17, 0x0A1D, 0x0A1A, 0x1B2A, 0x1B23, 0x1B29, 0x0A55, 0x0A51, 0x0A52, 0x0A38,
    0x0A4F, 0x0A2B, 0x0A75, 0x0A56,
];
const PROP_BATTERY: u8 = 0x0F;
const PROP_CHARGE: u8 = 0x10;
const PROP_CHILDREN: u8 = 0x36;

fn hex(data: &[u8]) -> String {
    data.iter().take(12).map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" ")
}

/// "CORSAIR HS80 RGB Wireless Gaming Receiver" -> "Corsair HS80 RGB Wireless".
pub fn corsair_name(product: &str) -> String {
    let mut name = product.trim().to_string();
    for junk in [" Gaming Receiver", " USB Receiver", " Receiver", " Dongle"] {
        if let Some(i) = name.to_lowercase().find(&junk.to_lowercase()) {
            name.replace_range(i..i + junk.len(), "");
        }
    }
    let name = name.trim();
    let name = match name.get(..7) {
        Some(p) if p.eq_ignore_ascii_case("corsair") => format!("Corsair{}", &name[7..]),
        _ if name.is_empty() => "Corsair headset".to_string(),
        _ => format!("Corsair {name}"),
    };
    name
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Framing {
    /// report id 0, then 02 <target> 02 <prop>; reply 02 <source> 02 <status> <value>
    Prefixed,
    /// the same without a separate report id byte (the 02 is the report id)
    Numbered,
    /// report id 0, then <target> 02 <prop>; reply <source> 02 <status> <value>
    Plain,
}

/// Value of a Bragi reply, if `r` is the answer from `source`.
pub fn bragi_parse(r: &[u8], plain: bool, source: u8) -> Option<Result<u32, u8>> {
    let o = if plain { 0 } else { 1 };
    // the byte before the source is the input report id (01 on the HS80 receiver), not checked
    if r.len() < o + 7 || r[o] != source || r[o + 1] != 0x02 {
        return None;
    }
    if r[o + 2] != 0 {
        return Some(Err(r[o + 2]));
    }
    Some(Ok(u32::from_le_bytes([r[o + 3], r[o + 4], r[o + 5], r[o + 6]])))
}

struct Bragi {
    dev: HidDevice,
    framing: Option<Framing>,
}

impl Bragi {
    fn drain(&self) {
        let mut buf = [0u8; 65];
        while matches!(self.dev.read_timeout(&mut buf, 0), Ok(n) if n > 0) {}
    }

    fn get_with(&self, f: Framing, target: u8, prop: u8) -> Option<u32> {
        let mut req = vec![0u8; if f == Framing::Numbered { 64 } else { 65 }];
        match f {
            Framing::Prefixed => req[1..5].copy_from_slice(&[0x02, target, 0x02, prop]),
            Framing::Numbered => req[..4].copy_from_slice(&[0x02, target, 0x02, prop]),
            Framing::Plain => req[1..4].copy_from_slice(&[target, 0x02, prop]),
        }
        self.drain();
        if let Err(e) = self.dev.write(&req) {
            crate::dlog!("   bragi {f:?} write failed: {e}");
            return None;
        }
        let source = target & 0x07;
        let end = std::time::Instant::now() + std::time::Duration::from_millis(300);
        let mut buf = [0u8; 65];
        while std::time::Instant::now() < end {
            let n = match self.dev.read_timeout(&mut buf, 50) {
                Ok(n) => n,
                Err(_) => return None,
            };
            if n == 0 {
                continue;
            }
            match bragi_parse(&buf[..n], f == Framing::Plain, source) {
                Some(Ok(v)) => {
                    crate::dlog!("   bragi {f:?} {target:02x}/{prop:02x}: {}", hex(&buf[..n]));
                    return Some(v);
                }
                Some(Err(status)) => {
                    crate::dlog!("   bragi {f:?} {target:02x}/{prop:02x}: status {status}");
                    return None;
                }
                None => crate::dlog!("   bragi {f:?} other: {}", hex(&buf[..n])), // a notification or another slot's reply
            }
        }
        None
    }

    /// GET, trying each framing until one answers, then sticking with it.
    fn get(&mut self, target: u8, prop: u8) -> Option<u32> {
        if let Some(f) = self.framing {
            return self.get_with(f, target, prop);
        }
        for f in [Framing::Prefixed, Framing::Numbered, Framing::Plain] {
            if let Some(v) = self.get_with(f, target, prop) {
                self.framing = Some(f);
                return Some(v);
            }
        }
        None
    }
}

struct Coll {
    pid: u16,
    page: u16,
    path: CString,
    product: String,
}

fn read_void(api: &HidApi, c: &Coll) -> Option<Reading> {
    let dev = api.open_path(&c.path).ok()?;
    let mut buf = [0u8; 64];
    while matches!(dev.read_timeout(&mut buf, 0), Ok(n) if n > 0) {}
    dev.write(&[0xC9, 0x64]).ok()?;
    let n = dev.read_timeout(&mut buf, 1000).ok()?;
    if n < 5 {
        return None;
    }
    crate::dlog!("   void reply: {}", hex(&buf[..n]));
    let status = buf[4];
    let charging = matches!(status, 4 | 5);
    let on = matches!(status, 1 | 2) || charging;
    Some(Reading {
        key: intern(format!("corsair:{:04x}", c.pid)),
        name: corsair_name(&c.product),
        level: on.then_some((buf[2] & 0x7F).min(100)),
        charging,
        kind: Kind::Headset,
    })
}

fn read_bragi(api: &HidApi, c: &Coll) -> Vec<Reading> {
    let Ok(dev) = api.open_path(&c.path) else { return vec![] };
    let mut b = Bragi { dev, framing: None };
    let children = b.get(0x08, PROP_CHILDREN).filter(|bits| bits & 0xFE != 0);
    let mut targets: Vec<u8> = (1..=7u8)
        .filter(|i| children.map_or(*i <= 3, |bits| (bits >> i) & 1 != 0))
        .map(|i| 0x08 | i)
        .collect();
    targets.push(0x08);
    let mut out = vec![];
    for target in targets {
        if target == 0x08 && !out.is_empty() {
            break;
        }
        let mut level = b.get(target, PROP_BATTERY);
        for _ in 0..2 {
            if level.is_some_and(|l| l == 0 || l > 1000) {
                level = b.get(target, PROP_BATTERY);
            }
        }
        let Some(level) = level.filter(|l| *l <= 1000) else { continue };
        let charge = b.get(target, PROP_CHARGE);
        out.push(Reading {
            key: intern(format!("corsair:{:04x}:{target:02x}", c.pid)),
            name: corsair_name(&c.product),
            level: Some((((level + 5) / 10) as u8).min(100)),
            charging: matches!(charge, Some(1 | 3)),
            kind: Kind::Headset,
        });
    }
    out
}

pub fn read_corsair(api: &HidApi) -> Vec<Reading> {
    let colls: Vec<Coll> = api
        .device_list()
        .filter(|d| d.vendor_id() == CORSAIR_VID)
        .map(|d| Coll {
            pid: d.product_id(),
            page: d.usage_page(),
            path: d.path().to_owned(),
            product: d.product_string().unwrap_or("").trim().to_string(),
        })
        .collect();
    let mut pids: Vec<u16> = vec![];
    for c in &colls {
        crate::dlog!("  found {CORSAIR_VID:04x}:{:04x} usage page {:04x} '{}'", c.pid, c.page, c.product);
        if !pids.contains(&c.pid) {
            pids.push(c.pid);
        }
    }
    let mut out = vec![];
    for pid in pids {
        // only headsets and headset receivers (0Axx, newer 2Axx), plus the Void list
        let void = VOID_PIDS.contains(&pid);
        if !void && !matches!(pid >> 8, 0x0A | 0x2A) {
            continue;
        }
        let mine: Vec<&Coll> = colls.iter().filter(|c| c.pid == pid).collect();
        let name = corsair_name(&mine[0].product);
        let mut got = vec![];
        if void {
            for c in mine.iter().filter(|c| c.page == 0xFFC5 || c.page == 0xFF00) {
                crate::dlog!("  asking {pid:04x} (Void) page {:04x}", c.page);
                if let Some(r) = read_void(api, c) {
                    got.push(r);
                    break;
                }
            }
        } else {
            let mut order: Vec<&&Coll> = mine.iter().filter(|c| c.page == 0xFF42).collect();
            if order.is_empty() {
                order = mine.iter().filter(|c| c.page >= 0xFF00).collect();
            }
            for c in order {
                crate::dlog!("  asking {pid:04x} (Bragi) page {:04x}", c.page);
                got = read_bragi(api, c);
                if !got.is_empty() {
                    break;
                }
            }
        }
        if got.is_empty() {
            // the receiver is plugged in but the headset is off or out of range
            got.push(Reading {
                key: intern(format!("corsair:{pid:04x}")),
                name,
                level: None,
                charging: false,
                kind: Kind::Headset,
            });
        }
        out.extend(got);
    }
    out
}

// ------------------------------------------------------------------ Fractal Scape

const FRACTAL_VID: u16 = 0x36BC;
const FRACTAL_DONGLE: u8 = 0x11;
const FRACTAL_HEADSET: u8 = 0xF1;
const FRACTAL_GET_STATE: u8 = 0x21;

/// Sends GET_DEVICE_STATE to `ty` and returns the reply (report id 02 first).
fn fractal_state(dev: &HidDevice, ty: u8) -> Option<Vec<u8>> {
    let mut buf = [0u8; 65];
    while matches!(dev.read_timeout(&mut buf, 0), Ok(n) if n > 0) {}
    let mut req = [0u8; 64];
    req[..3].copy_from_slice(&[0x02, ty, FRACTAL_GET_STATE]);
    if let Err(e) = dev.write(&req) {
        crate::dlog!("   fractal write failed: {e}");
        return None;
    }
    let end = std::time::Instant::now() + std::time::Duration::from_millis(1000);
    while std::time::Instant::now() < end {
        let n = dev.read_timeout(&mut buf, 100).ok()?;
        if fractal_reply_ok(&buf[..n], ty) {
            crate::dlog!("   fractal {ty:02x}: {}", hex(&buf[..n]));
            return Some(buf[..n].to_vec());
        }
    }
    None
}

pub fn fractal_reply_ok(r: &[u8], ty: u8) -> bool {
    r.len() >= 24 && r[0] == 0x02 && r[1] == ty && r[2] == FRACTAL_GET_STATE
}

/// (battery %, charging) from a headset reply.
pub fn fractal_battery(r: &[u8]) -> Option<(u8, bool)> {
    (r.len() >= 24 && r[15] <= 100).then(|| (r[15], r[23] == 1))
}

pub fn read_fractal(api: &HidApi) -> Vec<Reading> {
    let colls: Vec<(u16, CString)> = api
        .device_list()
        .filter(|d| d.vendor_id() == FRACTAL_VID && matches!(d.product_id(), 0x0001 | 0x2001))
        .filter(|d| d.usage_page() == 0xFF00 && d.usage() == 0x0001)
        .map(|d| (d.product_id(), d.path().to_owned()))
        .collect();
    // the dongle and the cable are the same headset; prefer the cable (it charges)
    let mut best: Option<Reading> = None;
    for (pid, path) in colls {
        crate::dlog!("  asking Fractal {FRACTAL_VID:04x}:{pid:04x}");
        let Ok(dev) = api.open_path(&path) else { continue };
        let cable = pid == 0x2001;
        let mut reading = Reading {
            key: "fractal:scape",
            name: "Fractal Scape".into(),
            level: None,
            charging: cable,
            kind: Kind::Headset,
        };
        let linked = cable || fractal_state(&dev, FRACTAL_DONGLE).is_some_and(|r| r[4] == 1);
        if linked {
            if let Some((level, charging)) = fractal_state(&dev, FRACTAL_HEADSET).and_then(|r| fractal_battery(&r)) {
                reading.level = Some(level);
                reading.charging = charging || cable;
            }
        }
        if best.as_ref().is_none_or(|b| b.level.is_none() || reading.charging && reading.level.is_some()) {
            best = Some(reading);
        }
    }
    best.into_iter().collect()
}

// ------------------------------------------------------------------ Bluetooth

mod bt {
    use super::*;
    use windows_sys::core::GUID;
    use windows_sys::Win32::Devices::Bluetooth::{
        BluetoothFindDeviceClose, BluetoothFindFirstDevice, BluetoothFindNextDevice, BLUETOOTH_DEVICE_INFO,
        BLUETOOTH_DEVICE_SEARCH_PARAMS,
    };
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
        SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiGetClassDevsW, SetupDiGetDeviceInstanceIdW,
        SetupDiGetDevicePropertyW, DIGCF_ALLCLASSES, DIGCF_PRESENT, HDEVINFO, SP_DEVINFO_DATA,
    };
    use windows_sys::Win32::Devices::Properties::DEVPROPKEY;
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;

    const BATTERY: DEVPROPKEY = DEVPROPKEY {
        fmtid: GUID::from_u128(0x104EA319_6EE2_4701_BD47_8DDBF425BBE5),
        pid: 2,
    };
    /// Instance ids of hands-free (headset side, service 111E) profile nodes start with this.
    const HANDS_FREE: &str = "BTHENUM\\{0000111E-0000-1000-8000-00805F9B34FB}";

    pub struct Device {
        pub name: String,
        pub connected: bool,
        pub class: u32,
    }

    /// Paired Bluetooth devices by address, from the Windows Bluetooth API.
    pub fn paired() -> HashMap<u64, Device> {
        let mut out = HashMap::new();
        unsafe {
            let mut params: BLUETOOTH_DEVICE_SEARCH_PARAMS = std::mem::zeroed();
            params.dwSize = std::mem::size_of::<BLUETOOTH_DEVICE_SEARCH_PARAMS>() as u32;
            params.fReturnAuthenticated = 1;
            params.fReturnRemembered = 1;
            params.fReturnConnected = 1;
            let mut info: BLUETOOTH_DEVICE_INFO = std::mem::zeroed();
            info.dwSize = std::mem::size_of::<BLUETOOTH_DEVICE_INFO>() as u32;
            let find = BluetoothFindFirstDevice(&params, &mut info);
            if find.is_null() {
                return out;
            }
            loop {
                let name_len = info.szName.iter().position(|c| *c == 0).unwrap_or(info.szName.len());
                out.insert(
                    info.Address.Anonymous.ullLong & 0xFFFF_FFFF_FFFF,
                    Device {
                        name: String::from_utf16_lossy(&info.szName[..name_len]),
                        connected: info.fConnected != 0,
                        class: info.ulClassofDevice,
                    },
                );
                if BluetoothFindNextDevice(find, &mut info) == 0 {
                    break;
                }
            }
            BluetoothFindDeviceClose(find);
        }
        out
    }

    unsafe fn prop(set: HDEVINFO, dev: &SP_DEVINFO_DATA, key: &DEVPROPKEY) -> Option<Vec<u8>> {
        let mut ty = 0u32;
        let mut buf = vec![0u8; 256];
        let mut need = 0u32;
        let ok = SetupDiGetDevicePropertyW(set, dev, key, &mut ty, buf.as_mut_ptr(), buf.len() as u32, &mut need, 0);
        (ok != 0).then(|| {
            buf.truncate(need as usize);
            buf
        })
    }

    /// (address, battery %) of every hands-free profile node that has a battery value.
    pub fn hands_free_batteries() -> Vec<(u64, u8)> {
        let mut out = vec![];
        let enumerator = crate::win::wide("BTHENUM");
        unsafe {
            let set = SetupDiGetClassDevsW(null(), enumerator.as_ptr(), null_mut(), DIGCF_PRESENT | DIGCF_ALLCLASSES);
            if set as isize == INVALID_HANDLE_VALUE as isize {
                return out;
            }
            let mut i = 0;
            loop {
                let mut dev: SP_DEVINFO_DATA = std::mem::zeroed();
                dev.cbSize = std::mem::size_of::<SP_DEVINFO_DATA>() as u32;
                if SetupDiEnumDeviceInfo(set, i, &mut dev) == 0 {
                    break;
                }
                i += 1;
                let mut id = [0u16; 512];
                let mut need = 0u32;
                if SetupDiGetDeviceInstanceIdW(set, &dev, id.as_mut_ptr(), id.len() as u32, &mut need) == 0 {
                    continue;
                }
                let n = id.iter().position(|c| *c == 0).unwrap_or(id.len());
                let id = String::from_utf16_lossy(&id[..n]);
                if !id.to_ascii_uppercase().starts_with(HANDS_FREE) {
                    continue;
                }
                let Some(addr) = address_from_id(&id) else { continue };
                let Some(level) = prop(set, &dev, &BATTERY).and_then(|b| b.first().copied()) else { continue };
                if level <= 100 {
                    out.push((addr, level));
                }
            }
            SetupDiDestroyDeviceInfoList(set);
        }
        out
    }

    /// "BTHENUM\{...}_VID&00010094_PID&0004\B&815C426&0&98FDB46F2C27_C00000000" -> 0x98FDB46F2C27
    pub fn address_from_id(id: &str) -> Option<u64> {
        let last = id.rsplit('\\').next()?;
        let before = last.rsplit_once('_').map_or(last, |(a, _)| a);
        let hex = before.rsplit('&').next()?;
        (hex.len() == 12).then(|| u64::from_str_radix(hex, 16).ok()).flatten()
    }

    use std::ptr::{null, null_mut};
}

/// Audio/video major device class (headsets, headphones, speakers).
pub fn is_audio_class(class: u32) -> bool {
    (class >> 8) & 0x1F == 0x04
}

pub fn read_bluetooth() -> Vec<Reading> {
    let batteries = bt::hands_free_batteries();
    if batteries.is_empty() {
        return vec![];
    }
    let paired = bt::paired();
    let mut out = vec![];
    for (addr, level) in batteries {
        let Some(d) = paired.get(&addr) else { continue };
        crate::dlog!("  bluetooth {addr:012x} '{}' {level}% connected={} class={:06x}", d.name, d.connected, d.class);
        if !d.connected || !is_audio_class(d.class) {
            continue;
        }
        out.push(Reading {
            key: intern(format!("bt:{addr:012x}")),
            name: if d.name.is_empty() { "Bluetooth headset".into() } else { d.name.clone() },
            level: Some(level),
            charging: false,
            kind: Kind::Headset,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(corsair_name("CORSAIR HS80 RGB Wireless Gaming Receiver"), "Corsair HS80 RGB Wireless");
        assert_eq!(corsair_name("Void Pro"), "Corsair Void Pro");
        assert_eq!(corsair_name(""), "Corsair headset");
    }

    #[test]
    fn bragi_replies() {
        // prefixed: 02 <source 1> 02 <ok> 0x02EE (750 = 75.0%)
        assert_eq!(bragi_parse(&[0x02, 0x01, 0x02, 0x00, 0xEE, 0x02, 0, 0], false, 1), Some(Ok(750)));
        // HS80 RGB Wireless receiver, slot 1: 0x01CC = 460 -> 46%
        assert_eq!(bragi_parse(&[0x01, 0x01, 0x02, 0x00, 0xCC, 0x01, 0, 0], false, 1), Some(Ok(460)));
        // reply for another slot is ignored
        assert_eq!(bragi_parse(&[0x02, 0x00, 0x02, 0x00, 0xEE, 0x02, 0, 0], false, 1), None);
        // error status
        assert_eq!(bragi_parse(&[0x02, 0x01, 0x02, 0x05, 0, 0, 0, 0], false, 1), Some(Err(5)));
        // plain framing
        assert_eq!(bragi_parse(&[0x01, 0x02, 0x00, 0x10, 0x00, 0, 0], true, 1), Some(Ok(16)));
    }

    #[test]
    fn bluetooth_address() {
        let id = r"BTHENUM\{0000111E-0000-1000-8000-00805F9B34FB}_VID&00010094_PID&0004\B&815C426&0&98FDB46F2C27_C00000000";
        assert_eq!(bt::address_from_id(id), Some(0x98FDB46F2C27));
        assert_eq!(bt::address_from_id(r"BTHENUM\x\junk"), None);
    }

    #[test]
    fn fractal_replies() {
        let mut r = vec![0u8; 64];
        r[..3].copy_from_slice(&[0x02, 0xF1, 0x21]);
        r[15] = 62;
        assert!(fractal_reply_ok(&r, 0xF1));
        assert!(!fractal_reply_ok(&r, 0x11));
        assert_eq!(fractal_battery(&r), Some((62, false)));
        r[23] = 1;
        assert_eq!(fractal_battery(&r), Some((62, true)));
        r[15] = 200;
        assert_eq!(fractal_battery(&r), None);
    }

    #[test]
    fn device_class() {
        assert!(is_audio_class(2360324)); // Fractal Scape: 0x240404
        assert!(!is_audio_class(0x002540)); // keyboard (peripheral)
    }
}
