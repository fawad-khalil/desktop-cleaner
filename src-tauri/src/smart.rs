//! Drive health (SMART) read with each OS's own interfaces, so no extra
//! tool has to be installed and no admin rights are needed:
//!
//! - macOS: Apple's NVMe SMART user client (IONVMeSMARTInterface, the same
//!   one smartctl uses), which any user can open.
//! - Windows: the NVMe health log through IOCTL_STORAGE_QUERY_PROPERTY on a
//!   handle opened without read/write access, which Windows allows unelevated.
//! - Linux: the udisks2 daemon over D-Bus (through `busctl`), which already
//!   reads ATA and NVMe SMART as root and shares it with every user.
//!
//! smartctl, when installed, is still used as a fallback for what these miss.

use crate::health::Disk;

/// The NVMe SMART / Health Information log page (log 0x02), 512 bytes.
#[cfg_attr(all(unix, not(target_os = "macos")), allow(dead_code))]
pub const NVME_LOG_LEN: usize = 512;

/// Fills `d` from a raw NVMe health log. Returns false if it looks empty.
#[cfg_attr(all(unix, not(target_os = "macos")), allow(dead_code))]
pub fn apply_nvme_log(d: &mut Disk, log: &[u8]) -> bool {
    if log.len() < 192 || log.iter().all(|b| *b == 0) {
        return false;
    }
    // 128-bit little-endian counters; the top half is always zero in practice.
    let n = |off: usize| {
        let lo = u64::from_le_bytes(log[off..off + 8].try_into().unwrap_or([0; 8]));
        let hi = u64::from_le_bytes(log[off + 8..off + 16].try_into().unwrap_or([0; 8]));
        if hi > 0 { u64::MAX } else { lo }
    };
    let kelvin = u16::from_le_bytes([log[1], log[2]]);
    if kelvin > 200 {
        d.temp_c = Some(kelvin as f32 - 273.15).filter(|t| *t > 0.0 && *t < 150.0).or(d.temp_c);
    }
    let critical = log[0];
    d.available_spare_pct = Some(log[3] as f32);
    d.spare_threshold_pct = Some(log[4] as f32);
    d.wear_pct = Some(log[5] as f32);
    // Data units are 1000 × 512 bytes.
    d.data_read_bytes = Some(n(32).saturating_mul(512_000));
    d.data_written_bytes = Some(n(48).saturating_mul(512_000));
    d.power_cycles = Some(n(112));
    d.power_on_hours = Some(n(128));
    d.unsafe_shutdowns = Some(n(144));
    d.media_errors = Some(n(160));
    if d.smart_status.is_none() || critical != 0 {
        d.smart_status = Some(critical_warning(critical));
    }
    true
}

/// The NVMe "critical warning" bits in words.
#[cfg_attr(all(unix, not(target_os = "macos")), allow(dead_code))]
pub fn critical_warning(bits: u8) -> String {
    if bits == 0 {
        return "OK".into();
    }
    let mut w = Vec::new();
    for (bit, what) in [
        (0, "spare blocks low"),
        (1, "temperature out of range"),
        (2, "reliability degraded"),
        (3, "read-only mode"),
        (4, "backup power failed"),
        (5, "persistent memory read-only"),
    ] {
        if bits & (1 << bit) != 0 {
            w.push(what);
        }
    }
    format!("Failing ({})", w.join(", "))
}

// ---------------------------------------------------------------------------
// macOS: IONVMeSMARTInterface

#[cfg(target_os = "macos")]
pub mod mac {
    use std::ffi::{CString, c_char, c_void};

    type CFTypeRef = *const c_void;
    type CFAllocatorRef = *const c_void;
    type CFStringRef = *const c_void;
    type CFUUIDRef = *const c_void;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CFUUIDBytes([u8; 16]);

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFStringCreateWithCString(alloc: CFAllocatorRef, s: *const c_char, encoding: u32) -> CFStringRef;
        fn CFUUIDCreateFromUUIDBytes(alloc: CFAllocatorRef, bytes: CFUUIDBytes) -> CFUUIDRef;
        fn CFRelease(cf: CFTypeRef);
    }

    #[link(name = "IOKit", kind = "framework")]
    unsafe extern "C" {
        fn IOBSDNameMatching(main_port: u32, options: u32, bsd_name: *const c_char) -> *mut c_void;
        fn IOServiceGetMatchingService(main_port: u32, matching: *mut c_void) -> u32;
        fn IORegistryEntryCreateCFProperty(entry: u32, key: CFStringRef, alloc: CFAllocatorRef, options: u32) -> CFTypeRef;
        fn IORegistryEntryGetParentEntry(entry: u32, plane: *const c_char, parent: *mut u32) -> i32;
        fn IOObjectRelease(obj: u32) -> i32;
        fn IOCreatePlugInInterfaceForService(
            service: u32,
            plugin_type: CFUUIDRef,
            interface_type: CFUUIDRef,
            the_interface: *mut *mut *mut PlugInVtbl,
            score: *mut i32,
        ) -> i32;
        fn IODestroyPlugInInterface(interface: *mut *mut PlugInVtbl) -> i32;
    }

    /// IUnknown, then IOCFPlugInInterface's own entries (unused here).
    #[repr(C)]
    struct PlugInVtbl {
        _reserved: *mut c_void,
        query_interface: unsafe extern "C" fn(this: *mut c_void, iid: CFUUIDBytes, out: *mut *mut c_void) -> i32,
        _add_ref: *const c_void,
        _release: *const c_void,
    }

    /// IONVMeSMARTInterface (IONVMeSMARTLib.h): IUnknown, version, revision,
    /// SMARTReadData, GetIdentifyData, two reserved slots, GetLogPage…
    #[repr(C)]
    struct NvmeSmartVtbl {
        _reserved: *mut c_void,
        _query_interface: *const c_void,
        _add_ref: *const c_void,
        release: unsafe extern "C" fn(this: *mut c_void) -> u32,
        _version: u16,
        _revision: u16,
        smart_read_data: unsafe extern "C" fn(this: *mut c_void, log: *mut u8) -> i32,
        _get_identify_data: *const c_void,
        _reserved0: u64,
        _reserved1: u64,
        get_log_page: unsafe extern "C" fn(this: *mut c_void, data: *mut u8, log_id: u32, num_dwords: u32) -> i32,
    }

    const IOCF_PLUGIN_INTERFACE_ID: [u8; 16] =
        [0xC2, 0x44, 0xE8, 0x58, 0x10, 0x9C, 0x11, 0xD4, 0x91, 0xD4, 0x00, 0x50, 0xE4, 0xC6, 0x42, 0x6F];
    const NVME_SMART_USER_CLIENT_TYPE_ID: [u8; 16] =
        [0xAA, 0x0F, 0xA6, 0xF9, 0xC2, 0xD6, 0x45, 0x7F, 0xB1, 0x0B, 0x59, 0xA1, 0x32, 0x53, 0x29, 0x2F];
    const NVME_SMART_INTERFACE_ID: [u8; 16] =
        [0xCC, 0xD1, 0xDB, 0x19, 0xFD, 0x9A, 0x4D, 0xAF, 0xBF, 0x95, 0x12, 0x45, 0x4B, 0x23, 0x0A, 0xB6];

    /// Reads the NVMe health log of a whole disk ("disk0"), or None if it
    /// isn't an NVMe drive macOS exposes SMART for.
    pub fn nvme_log(bsd_name: &str) -> Option<[u8; super::NVME_LOG_LEN]> {
        let name = CString::new(bsd_name).ok()?;
        let key_c = CString::new("NVMe SMART Capable").ok()?;
        let plane = CString::new("IOService").ok()?;
        unsafe {
            let mut entry = IOServiceGetMatchingService(0, IOBSDNameMatching(0, 0, name.as_ptr()));
            if entry == 0 {
                return None;
            }
            let key = CFStringCreateWithCString(std::ptr::null(), key_c.as_ptr(), 0x0800_0100);
            // Walk up from the disk to the controller that offers SMART.
            let mut capable = false;
            for _ in 0..16 {
                let v = IORegistryEntryCreateCFProperty(entry, key, std::ptr::null(), 0);
                if !v.is_null() {
                    CFRelease(v);
                    capable = true;
                    break;
                }
                let mut parent = 0u32;
                let r = IORegistryEntryGetParentEntry(entry, plane.as_ptr(), &mut parent);
                IOObjectRelease(entry);
                if r != 0 || parent == 0 {
                    entry = 0;
                    break;
                }
                entry = parent;
            }
            CFRelease(key);
            if !capable {
                if entry != 0 {
                    IOObjectRelease(entry);
                }
                return None;
            }
            let plugin_type = CFUUIDCreateFromUUIDBytes(std::ptr::null(), CFUUIDBytes(NVME_SMART_USER_CLIENT_TYPE_ID));
            let plugin_iface = CFUUIDCreateFromUUIDBytes(std::ptr::null(), CFUUIDBytes(IOCF_PLUGIN_INTERFACE_ID));
            let mut plugin: *mut *mut PlugInVtbl = std::ptr::null_mut();
            let mut score = 0i32;
            let r = IOCreatePlugInInterfaceForService(entry, plugin_type, plugin_iface, &mut plugin, &mut score);
            CFRelease(plugin_type);
            CFRelease(plugin_iface);
            IOObjectRelease(entry);
            if r != 0 || plugin.is_null() {
                return None;
            }
            let mut smart: *mut c_void = std::ptr::null_mut();
            let qr = ((**plugin).query_interface)(plugin as *mut c_void, CFUUIDBytes(NVME_SMART_INTERFACE_ID), &mut smart);
            let mut out = None;
            if qr == 0 && !smart.is_null() {
                let ifp = smart as *mut *mut NvmeSmartVtbl;
                let mut log = [0u8; super::NVME_LOG_LEN];
                let mut ok = ((**ifp).smart_read_data)(smart, log.as_mut_ptr()) == 0;
                if !ok {
                    // Log page 0x02, 128 dwords (the count is zero-based).
                    ok = ((**ifp).get_log_page)(smart, log.as_mut_ptr(), 0x02, (super::NVME_LOG_LEN / 4 - 1) as u32) == 0;
                }
                if ok {
                    out = Some(log);
                }
                ((**ifp).release)(smart);
            }
            IODestroyPlugInInterface(plugin);
            out
        }
    }

    // version/revision sit after the four IUnknown slots.
    const _: () = assert!(std::mem::offset_of!(NvmeSmartVtbl, smart_read_data) == 40);
    const _: () = assert!(std::mem::offset_of!(NvmeSmartVtbl, get_log_page) == 72);
}

// ---------------------------------------------------------------------------
// Windows: IOCTL_STORAGE_QUERY_PROPERTY with the NVMe health log

#[cfg(windows)]
pub mod win {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;

    type Handle = *mut c_void;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateFileW(name: *const u16, access: u32, share: u32, sec: *mut c_void, disposition: u32, flags: u32, template: Handle) -> Handle;
        fn DeviceIoControl(
            dev: Handle,
            code: u32,
            in_buf: *mut c_void,
            in_size: u32,
            out_buf: *mut c_void,
            out_size: u32,
            returned: *mut u32,
            overlapped: *mut c_void,
        ) -> i32;
        fn CloseHandle(h: Handle) -> i32;
    }

    const IOCTL_STORAGE_QUERY_PROPERTY: u32 = 0x002D_1400;
    const STORAGE_DEVICE_PROTOCOL_SPECIFIC_PROPERTY: u32 = 50;
    const PROPERTY_STANDARD_QUERY: u32 = 0;
    const PROTOCOL_TYPE_NVME: u32 = 3;
    const NVME_DATA_TYPE_LOG_PAGE: u32 = 2;
    const NVME_LOG_PAGE_HEALTH_INFO: u32 = 2;
    /// STORAGE_PROPERTY_QUERY header (PropertyId, QueryType) before AdditionalParameters.
    const QUERY_HEADER: usize = 8;
    /// sizeof(STORAGE_PROTOCOL_SPECIFIC_DATA).
    const SPECIFIC_DATA: usize = 40;

    /// Reads the NVMe health log of \\.\PhysicalDrive<n>. Opening with no
    /// read/write access is what lets this work without administrator rights.
    pub fn nvme_log(disk_number: u32) -> Option<[u8; super::NVME_LOG_LEN]> {
        let path: Vec<u16> = std::ffi::OsStr::new(&format!(r"\\.\PhysicalDrive{disk_number}")).encode_wide().chain([0]).collect();
        unsafe {
            let h = CreateFileW(path.as_ptr(), 0, 0x1 | 0x2, std::ptr::null_mut(), 3, 0, std::ptr::null_mut());
            if h.is_null() || h as isize == -1 {
                return None;
            }
            let mut buf = vec![0u8; QUERY_HEADER + SPECIFIC_DATA + super::NVME_LOG_LEN];
            let put = |b: &mut [u8], off: usize, v: u32| b[off..off + 4].copy_from_slice(&v.to_le_bytes());
            put(&mut buf, 0, STORAGE_DEVICE_PROTOCOL_SPECIFIC_PROPERTY);
            put(&mut buf, 4, PROPERTY_STANDARD_QUERY);
            let p = QUERY_HEADER;
            put(&mut buf, p, PROTOCOL_TYPE_NVME);
            put(&mut buf, p + 4, NVME_DATA_TYPE_LOG_PAGE);
            put(&mut buf, p + 8, NVME_LOG_PAGE_HEALTH_INFO);
            put(&mut buf, p + 16, SPECIFIC_DATA as u32); // ProtocolDataOffset
            put(&mut buf, p + 20, super::NVME_LOG_LEN as u32); // ProtocolDataLength
            let mut returned = 0u32;
            let len = buf.len() as u32;
            let ok = DeviceIoControl(
                h,
                IOCTL_STORAGE_QUERY_PROPERTY,
                buf.as_mut_ptr() as *mut c_void,
                len,
                buf.as_mut_ptr() as *mut c_void,
                len,
                &mut returned,
                std::ptr::null_mut(),
            );
            CloseHandle(h);
            if ok == 0 || returned == 0 {
                return None;
            }
            // Output: STORAGE_PROTOCOL_DATA_DESCRIPTOR { Version, Size, ProtocolSpecificData }.
            let get = |off: usize| u32::from_le_bytes(buf[off..off + 4].try_into().unwrap_or([0; 4])) as usize;
            let (offset, length) = (get(8 + 16), get(8 + 20));
            let start = 8 + offset;
            if offset < SPECIFIC_DATA || length < super::NVME_LOG_LEN || start + super::NVME_LOG_LEN > buf.len() {
                return None;
            }
            let mut log = [0u8; super::NVME_LOG_LEN];
            log.copy_from_slice(&buf[start..start + super::NVME_LOG_LEN]);
            Some(log)
        }
    }
}

// ---------------------------------------------------------------------------
// Linux: udisks2 over D-Bus

#[cfg(all(unix, not(target_os = "macos")))]
pub mod udisks {
    use super::Disk;
    use serde_json::Value;

    const DEST: &str = "org.freedesktop.UDisks2";
    const ATA: &str = "org.freedesktop.UDisks2.Drive.Ata";
    const NVME: &str = "org.freedesktop.UDisks2.NVMe.Controller";
    const BLOCK: &str = "org.freedesktop.UDisks2.Block";

    fn busctl(args: &[&str]) -> Option<Value> {
        let out = std::process::Command::new("busctl").args(["--system", "--json=short", "call", DEST]).args(args).output().ok()?;
        if !out.status.success() {
            return None;
        }
        serde_json::from_slice(&out.stdout).ok()
    }

    /// Every object udisks knows, with its interfaces and properties.
    pub fn objects() -> Option<Value> {
        busctl(&["/org/freedesktop/UDisks2", "org.freedesktop.DBus.ObjectManager", "GetManagedObjects"])?
            .get_mut("data")?
            .as_array_mut()?
            .first_mut()
            .map(Value::take)
    }

    fn prop<'a>(iface: &'a Value, name: &str) -> Option<&'a Value> {
        iface.get(name)?.get("data")
    }

    /// The drive object path of block device `/dev/<name>`.
    pub fn drive_of(objects: &Value, dev: &str) -> Option<String> {
        objects.as_object()?.values().find_map(|ifaces| {
            let b = ifaces.get(BLOCK)?;
            let bytes: Vec<u8> = prop(b, "Device")?.as_array()?.iter().filter_map(|x| x.as_u64().map(|n| n as u8)).take_while(|c| *c != 0).collect();
            (String::from_utf8_lossy(&bytes) == dev).then(|| prop(b, "Drive")?.as_str().map(str::to_string)).flatten().filter(|d| d != "/")
        })
    }

    /// Fills `d` from udisks's cached SMART data for the drive at `path`.
    pub fn fill(d: &mut Disk, objects: &Value, path: &str) -> bool {
        let Some(ifaces) = objects.get(path) else { return false };
        if let Some(n) = ifaces.get(NVME) {
            if prop(n, "SmartUpdated").and_then(Value::as_u64).unwrap_or(0) == 0 {
                return false;
            }
            let attrs = busctl(&[path, NVME, "SmartGetAttributes", "a{sv}", "0"]).and_then(|v| v["data"].get(0).cloned());
            apply_nvme(d, n, attrs.as_ref());
            return true;
        }
        if let Some(a) = ifaces.get(ATA) {
            if !prop(a, "SmartSupported").and_then(Value::as_bool).unwrap_or(false)
                || prop(a, "SmartUpdated").and_then(Value::as_u64).unwrap_or(0) == 0
            {
                return false;
            }
            let attrs = busctl(&[path, ATA, "SmartGetAttributes", "a{sv}", "0"]).and_then(|v| v["data"].get(0).cloned());
            apply_ata(d, a, attrs.as_ref());
            return true;
        }
        false
    }

    /// NVMe.Controller properties plus SmartGetAttributes' dictionary.
    pub fn apply_nvme(d: &mut Disk, iface: &Value, attrs: Option<&Value>) {
        let warnings: Vec<String> = prop(iface, "SmartCriticalWarning")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
            .unwrap_or_default();
        d.smart_status = Some(if warnings.is_empty() { "OK".into() } else { format!("Failing ({})", warnings.join(", ")) });
        d.power_on_hours = prop(iface, "SmartPowerOnHours").and_then(Value::as_u64);
        d.temp_c = prop(iface, "SmartTemperature").and_then(Value::as_f64).filter(|k| *k > 200.0).map(|k| (k - 273.15) as f32).or(d.temp_c);
        let Some(a) = attrs else { return };
        let n = |k: &str| a.get(k).and_then(|v| v.get("data")).and_then(Value::as_u64);
        d.available_spare_pct = n("avail_spare").map(|x| x as f32);
        d.spare_threshold_pct = n("spare_thresh").map(|x| x as f32);
        d.wear_pct = n("percent_used").map(|x| x as f32);
        // udisks reports these already in bytes.
        d.data_read_bytes = n("total_data_read");
        d.data_written_bytes = n("total_data_written");
        d.power_cycles = n("power_cycles");
        d.unsafe_shutdowns = n("unsafe_shutdowns");
        d.media_errors = n("media_errors");
    }

    /// Drive.Ata properties plus SmartGetAttributes' table
    /// (id, name, flags, value, worst, threshold, pretty, pretty_unit, expansion).
    pub fn apply_ata(d: &mut Disk, iface: &Value, attrs: Option<&Value>) {
        let failing = prop(iface, "SmartFailing").and_then(Value::as_bool).unwrap_or(false);
        let bad_attrs = prop(iface, "SmartNumAttributesFailing").and_then(Value::as_i64).unwrap_or(0);
        d.smart_status = Some(if failing {
            "Failing".into()
        } else if bad_attrs > 0 {
            format!("Warning ({bad_attrs} attributes past their threshold)")
        } else {
            "OK".into()
        });
        d.temp_c = prop(iface, "SmartTemperature").and_then(Value::as_f64).filter(|k| *k > 200.0).map(|k| (k - 273.15) as f32).or(d.temp_c);
        d.power_on_hours = prop(iface, "SmartPowerOnSeconds").and_then(Value::as_u64).filter(|s| *s > 0).map(|s| s / 3600);
        let Some(table) = attrs.and_then(Value::as_array) else { return };
        let row = |id: u64| table.iter().find(|r| r.get(0).and_then(Value::as_u64) == Some(id));
        // Sector counts come back as "pretty" values with unit 3 (sectors).
        let sectors = |id: u64| row(id).filter(|r| r.get(7).and_then(Value::as_i64) == Some(3)).and_then(|r| r.get(6)?.as_u64());
        let pretty = |id: u64| row(id).and_then(|r| r.get(6)?.as_u64());
        d.reallocated_sectors = sectors(5);
        d.pending_sectors = sectors(197);
        d.uncorrectable_sectors = sectors(198);
        d.power_cycles = pretty(12);
        d.unsafe_shutdowns = pretty(192).or_else(|| pretty(174));
        if d.kind.as_deref() != Some("HDD") {
            d.wear_pct = [231, 233, 177, 202]
                .into_iter()
                .find_map(|id| row(id).and_then(|r| r.get(3)?.as_u64()))
                .filter(|v| *v <= 100)
                .map(|left| 100.0 - left as f32);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn log() -> [u8; NVME_LOG_LEN] {
        let mut l = [0u8; NVME_LOG_LEN];
        l[1..3].copy_from_slice(&311u16.to_le_bytes()); // 38 °C
        l[3] = 100;
        l[4] = 10;
        l[5] = 4;
        let put = |l: &mut [u8; NVME_LOG_LEN], off: usize, v: u64| l[off..off + 8].copy_from_slice(&v.to_le_bytes());
        put(&mut l, 32, 2_000);
        put(&mut l, 48, 1_000);
        put(&mut l, 112, 300);
        put(&mut l, 128, 4_100);
        put(&mut l, 144, 12);
        l
    }

    #[test]
    fn reads_the_nvme_health_log() {
        let mut d = Disk::default();
        assert!(apply_nvme_log(&mut d, &log()));
        assert_eq!(d.temp_c.map(|t| t.round()), Some(38.0));
        assert_eq!(d.wear_pct, Some(4.0));
        assert_eq!(d.available_spare_pct, Some(100.0));
        assert_eq!(d.data_written_bytes, Some(512_000_000));
        assert_eq!(d.data_read_bytes, Some(1_024_000_000));
        assert_eq!(d.power_on_hours, Some(4_100));
        assert_eq!(d.power_cycles, Some(300));
        assert_eq!(d.unsafe_shutdowns, Some(12));
        assert_eq!(d.media_errors, Some(0));
        assert_eq!(d.smart_status.as_deref(), Some("OK"));

        let mut bad = log();
        bad[0] = 0b0000_0101;
        let mut d = Disk::default();
        apply_nvme_log(&mut d, &bad);
        assert_eq!(d.smart_status.as_deref(), Some("Failing (spare blocks low, reliability degraded)"));
        crate::health::assess_disk(&mut d);
        assert_eq!(d.verdict.as_deref(), Some("Replace soon"));

        assert!(!apply_nvme_log(&mut Disk::default(), &[0u8; NVME_LOG_LEN]));
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn reads_udisks_nvme_and_ata() {
        use serde_json::json;
        let objects = json!({
            "/org/freedesktop/UDisks2/block_devices/nvme0n1": {
                "org.freedesktop.UDisks2.Block": {
                    "Device": {"type": "ay", "data": [47,100,101,118,47,110,118,109,101,48,110,49,0]},
                    "Drive": {"type": "o", "data": "/org/freedesktop/UDisks2/drives/Samsung_SSD"}
                }
            }
        });
        assert_eq!(udisks::drive_of(&objects, "/dev/nvme0n1").as_deref(), Some("/org/freedesktop/UDisks2/drives/Samsung_SSD"));
        assert_eq!(udisks::drive_of(&objects, "/dev/sda"), None);

        let nvme = json!({
            "SmartUpdated": {"type": "t", "data": 1}, "SmartCriticalWarning": {"type": "as", "data": []},
            "SmartPowerOnHours": {"type": "t", "data": 900}, "SmartTemperature": {"type": "q", "data": 313}
        });
        let attrs = json!({
            "avail_spare": {"type": "y", "data": 100}, "spare_thresh": {"type": "y", "data": 10},
            "percent_used": {"type": "y", "data": 2}, "total_data_written": {"type": "t", "data": 5_000_000_000u64},
            "media_errors": {"type": "t", "data": 0}, "unsafe_shutdowns": {"type": "t", "data": 7}
        });
        let mut d = Disk::default();
        udisks::apply_nvme(&mut d, &nvme, Some(&attrs));
        assert_eq!(d.smart_status.as_deref(), Some("OK"));
        assert_eq!(d.wear_pct, Some(2.0));
        assert_eq!(d.data_written_bytes, Some(5_000_000_000));
        assert_eq!(d.temp_c.map(|t| t.round()), Some(40.0));

        let ata = json!({
            "SmartSupported": {"type": "b", "data": true}, "SmartUpdated": {"type": "t", "data": 1},
            "SmartFailing": {"type": "b", "data": false}, "SmartNumAttributesFailing": {"type": "i", "data": 0},
            "SmartTemperature": {"type": "d", "data": 308.15}, "SmartPowerOnSeconds": {"type": "t", "data": 36_000}
        });
        let table = json!([
            [5, "reallocated-sector-count", 51, 100, 100, 10, 3, 3, {}],
            [197, "current-pending-sector", 50, 100, 100, 0, 0, 3, {}],
            [12, "power-cycle-count", 50, 99, 99, 0, 812, 1, {}]
        ]);
        let mut d = Disk { kind: Some("HDD".into()), ..Default::default() };
        udisks::apply_ata(&mut d, &ata, Some(&table));
        assert_eq!(d.power_on_hours, Some(10));
        assert_eq!(d.reallocated_sectors, Some(3));
        assert_eq!(d.pending_sectors, Some(0));
        assert_eq!(d.power_cycles, Some(812));
        assert_eq!(d.wear_pct, None);
        crate::health::assess_disk(&mut d);
        assert_eq!(d.verdict.as_deref(), Some("Watch"));
    }
}
