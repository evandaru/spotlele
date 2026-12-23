//! Status-menu "Memory Usage" submenu: per-app resident memory
//! measured on demand when the menu opens (never on a timer), and
//! force-kill with an explicit confirmation dialog.

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;

use objc2::rc::Retained;
use objc2::{msg_send, AnyThread, DefinedClass, MainThreadOnly};
use objc2_app_kit::{NSAlert, NSRunningApplication, NSWorkspace};
use objc2_foundation::{NSArray, NSNumber, NSString};

use crate::core::controller::SpotController;

extern "C" {
    fn proc_pidinfo(pid: i32, flavor: i32, arg: u64, buffer: *mut c_void, buffersize: i32) -> i32;
    fn proc_listallpids(buffer: *mut c_void, buffersize: i32) -> i32;
    fn proc_pidpath(pid: i32, buffer: *mut c_void, buffersize: u32) -> i32;
    fn mach_host_self() -> u32;
    fn host_statistics64(host: u32, flavor: u32, info: *mut c_void, count: *mut u32) -> i32;
    fn getpagesize() -> i32;
    fn sysctlbyname(
        name: *const std::ffi::c_char,
        oldp: *mut c_void,
        oldlenp: *mut usize,
        newp: *mut c_void,
        newlen: usize,
    ) -> i32;
    fn kill(pid: i32, sig: i32) -> i32;
}


/// PROC_PIDTASKINFO: struct proc_taskinfo where resident size is the
/// second u64 field (offset 8).
const PROC_PIDTASKINFO: i32 = 4;

fn resident_bytes(pid: i32) -> Option<u64> {
    let mut buf = [0u8; 256];
    let n = unsafe {
        proc_pidinfo(
            pid,
            PROC_PIDTASKINFO,
            0,
            buf.as_mut_ptr() as *mut c_void,
            buf.len() as i32,
        )
    };
    if n < 16 {
        return None;
    }
    Some(u64::from_le_bytes(buf[8..16].try_into().ok()?))
}

/// Every pid currently on the system (buffer is zero-initialised, so
/// unwritten slots and any return-value convention both end up as
/// harmless zeroes that dedup/filtering drops).
fn all_pids() -> Vec<i32> {
    let mut buf = vec![0i32; 8192];
    let n = unsafe {
        proc_listallpids(
            buf.as_mut_ptr() as *mut c_void,
            (buf.len() * std::mem::size_of::<i32>()) as i32,
        )
    };
    if n <= 0 {
        return Vec::new();
    }
    let mut seen = HashSet::new();
    buf.into_iter()
        .filter(|p| *p > 0 && seen.insert(*p))
        .collect()
}

fn pid_path(pid: i32) -> Option<String> {
    let mut buf = [0u8; 4096];
    let n = unsafe { proc_pidpath(pid, buf.as_mut_ptr() as *mut c_void, buf.len() as u32) };
    if n <= 0 {
        return None;
    }
    Some(String::from_utf8_lossy(&buf[..n as usize]).into_owned())
}

/// Group an executable path into one menu row: app bundles aggregate
/// every helper under the .app (Brave/Zed totals), anything else
/// aggregates by exact executable path (both opencode processes are
/// the same binary). System daemons outside bundles are skipped —
/// they are root-owned noise for this menu, not apps or CLI tools.
fn group_for_path(path: &str) -> Option<(String, String, String)> {
    let parts: Vec<&str> = path.split('/').collect();
    if let Some(idx) = parts.iter().position(|c| c.len() > 4 && c.ends_with(".app")) {
        let bundle = parts[..=idx].join("/");
        let name = parts[idx][..parts[idx].len() - 4].to_string();
        return Some((bundle.clone(), name, bundle));
    }
    if path.starts_with("/System/Library/") || path.starts_with("/usr/libexec/") {
        return None;
    }
    let name = parts.last().filter(|s| !s.is_empty())?;
    Some((path.to_string(), name.to_string(), path.to_string()))
}

struct MemGroup {
    bytes: u64,
    name: String,
    pids: Vec<i32>,
    icon_path: String,
}

/// Decimal-comma formatting like the system widget ("2,33 GB",
/// "486,1 MB", "74 MB").
fn fmt_mem(bytes: u64) -> String {
    fn trim(s: String) -> String {
        let s = s.replace('.', ",");
        let s = s.trim_end_matches('0').trim_end_matches(',').to_string();
        s
    }
    if bytes >= 1_000_000_000 {
        format!("{} GB", trim(format!("{:.2}", bytes as f64 / 1e9)))
    } else if bytes >= 1_000_000 {
        format!("{} MB", trim(format!("{:.1}", bytes as f64 / 1e6)))
    } else {
        format!("{} KB", bytes / 1024)
    }
}

fn running_apps() -> Retained<NSArray<NSRunningApplication>> {
    let ws = NSWorkspace::sharedWorkspace();
    unsafe { msg_send![&*ws, runningApplications] }
}

fn sysctl_u64(name: &str) -> Option<u64> {
    let cname = std::ffi::CString::new(name).ok()?;
    let mut val: u64 = 0;
    let mut len = std::mem::size_of::<u64>();
    let rc = unsafe {
        sysctlbyname(
            cname.as_ptr(),
            &mut val as *mut u64 as *mut c_void,
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    (rc == 0 && len >= 8).then_some(val)
}

fn sysctl_u32(name: &str) -> Option<u32> {
    let cname = std::ffi::CString::new(name).ok()?;
    let mut val: u32 = 0;
    let mut len = std::mem::size_of::<u32>();
    let rc = unsafe {
        sysctlbyname(
            cname.as_ptr(),
            &mut val as *mut u32 as *mut c_void,
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    (rc == 0 && len >= 4).then_some(val)
}

/// Mach VM statistics (HOST_VM_INFO64 = 4) as raw little-endian words.
/// Field offsets follow struct vm_statistics64 in <mach/vm_statistics.h>.
fn vm_statistics64() -> Option<Vec<u8>> {
    let mut buf = vec![0u8; 256];
    let mut count: u32 = 64;
    let rc = unsafe {
        host_statistics64(
            mach_host_self(),
            4,
            buf.as_mut_ptr() as *mut c_void,
            &mut count,
        )
    };
    (rc == 0).then_some(buf)
}

fn u32_at(buf: &[u8], off: usize) -> u64 {
    u32::from_le_bytes(buf[off..off + 4].try_into().unwrap_or([0; 4])) as u64
}

/// (label, value) rows for the summary block at the top of the
/// Memory Usage submenu, mirroring the system memory widget.
fn memory_summary_rows() -> Vec<(String, String)> {
    let mut rows: Vec<(String, String)> = Vec::new();
    let page = {
        let p = unsafe { getpagesize() };
        if p > 0 { p as u64 } else { 4096 }
    };
    if let Some(vm) = vm_statistics64() {
        let wire = u32_at(&vm, 12);
        let compressor = u32_at(&vm, 128);
        let external = u32_at(&vm, 136); // file-backed pages (cached files)
        let internal = u32_at(&vm, 140); // anon pages (app memory)
        let used = (internal + wire + compressor) * page;
        if let Some(total) = sysctl_u64("hw.memsize") {
            rows.push((
                "Memory Used".to_string(),
                format!("{} / {} GB", fmt_mem(used), total / 1_000_000_000),
            ));
        }
        rows.push(("Compressed".to_string(), fmt_mem(compressor * page)));
        rows.push(("Cached files".to_string(), fmt_mem(external * page)));
    }
    // xsw_usage { total: u64, used: u64, encrypted: u64 } — read used.
    let swap_used = std::ffi::CString::new("vm.swapusage").ok().and_then(|cname| {
        let mut buf = [0u8; 64];
        let mut len = buf.len();
        let rc = unsafe {
            sysctlbyname(
                cname.as_ptr(),
                buf.as_mut_ptr() as *mut c_void,
                &mut len,
                std::ptr::null_mut(),
                0,
            )
        };
        (rc == 0 && len >= 16).then_some(u64::from_le_bytes(buf[8..16].try_into().ok()?))
    });
    if let Some(swap_used) = swap_used {
        rows.push(("Swap used".to_string(), fmt_mem(swap_used)));
    }
    if let Some(level) = sysctl_u32("kern.memorystatus_vm_pressure_level") {
        let label = match level {
            1 => "Normal",
            2 => "Warning",
            4 => "Critical",
            _ => "Unknown",
        };
        rows.push(("Pressure".to_string(), label.to_string()));
    }
    rows
}

struct PortRow {
    cmd: String,
    pid: i32,
    display: String,
}

/// Listening TCP + bound UDP endpoints via a single short-lived
/// `lsof` run, deduplicated by (pid, protocol, port).
fn listening_ports() -> Vec<PortRow> {
    let Ok(out) = std::process::Command::new("/usr/sbin/lsof")
        .args(["-nP", "-iTCP", "-sTCP:LISTEN", "-iUDP"])
        .stderr(std::process::Stdio::null())
        .output()
    else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let mut rows: Vec<PortRow> = Vec::new();
    let mut seen: std::collections::HashSet<(i32, String, String)> = std::collections::HashSet::new();
    for line in text.lines().skip(1) {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 9 {
            continue;
        }
        let (cmd_raw, pid_s, proto) = (f[0], f[1], f[7]);
        if proto != "TCP" && proto != "UDP" {
            continue;
        }
        let name_token = f[8];
        if name_token.contains("->") {
            continue; // connected, not listening/bound
        }
        if proto == "TCP" && !line.contains("(LISTEN)") {
            continue;
        }
        let Some(port) = name_token.rsplit(':').next() else {
            continue;
        };
        if port.is_empty() || !port.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let Ok(pid) = pid_s.parse::<i32>() else {
            continue;
        };
        let key = (pid, proto.to_string(), port.to_string());
        if !seen.insert(key) {
            continue;
        }
        let cmd = cmd_raw.replace("\\x20", " ");
        let display = format!("{name_token}/{proto}");
        rows.push(PortRow { cmd, pid, display });
    }
    rows.sort_by(|a, b| {
        let pa: u32 = a.display.rsplit('/').nth(1)
            .and_then(|s| s.rsplit(':').next())
            .and_then(|p| p.parse().ok())
            .unwrap_or(0);
        let pb: u32 = b.display.rsplit('/').nth(1)
            .and_then(|s| s.rsplit(':').next())
            .and_then(|p| p.parse().ok())
            .unwrap_or(0);
        pa.cmp(&pb).then_with(|| a.cmd.cmp(&b.cmd))
    });
    rows
}

impl SpotController {
    /// Rebuild the Memory Usage submenu from live resident sizes.
    /// Called from menuWillOpen — the only moment any of this work
    /// happens; nothing is measured while the menu stays closed.
    pub(crate) fn rebuild_memory_submenu(&self) {
        let Some(menu) = self.ivars().memory_menu.get() else {
            return;
        };
        menu.removeAllItems();
        // Summary block (system memory totals), then app rows below.
        let summary = memory_summary_rows();
        if !summary.is_empty() {
            for (label, value) in &summary {
                let item = unsafe {
                    menu.addItemWithTitle_action_keyEquivalent(
                        &NSString::from_str(&format!("{label} — {value}")),
                        None,
                        objc2_foundation::ns_string!(""),
                    )
                };
                item.setEnabled(false);
            }
            let sep = objc2_app_kit::NSMenuItem::separatorItem(self.mtm());
            menu.addItem(&sep);
        }
        // Every process (GUI apps and CLI tools alike — opencode is
        // not an NSRunningApplication, so the old GUI-only list never
        // showed it), aggregated per bundle / executable path.
        let mut pretty: HashMap<String, String> = HashMap::new();
        for app in running_apps().iter() {
            if let (Some(url), Some(name)) = (app.bundleURL(), app.localizedName()) {
                if let Some(path) = url.path() {
                    if !path.is_empty() {
                        pretty.insert(path.to_string(), name.to_string());
                    }
                }
            }
        }
        let mut groups: HashMap<String, MemGroup> = HashMap::new();
        for pid in all_pids() {
            let Some(bytes) = resident_bytes(pid) else {
                continue;
            };
            if bytes == 0 {
                continue;
            }
            let Some(path) = pid_path(pid) else {
                continue;
            };
            let Some((key, name, icon_path)) = group_for_path(&path) else {
                continue;
            };
            let name = pretty.get(&key).cloned().unwrap_or(name);
            let entry = groups.entry(key).or_insert(MemGroup {
                bytes: 0,
                name,
                pids: Vec::new(),
                icon_path,
            });
            entry.bytes += bytes;
            entry.pids.push(pid);
        }
        let mut rows: Vec<MemGroup> = groups.into_values().collect();
        rows.sort_by(|a, b| b.bytes.cmp(&a.bytes));
        rows.truncate(15);

        if rows.is_empty() {
            let item = unsafe {
                menu.addItemWithTitle_action_keyEquivalent(
                    objc2_foundation::ns_string!("No processes found"),
                    None,
                    objc2_foundation::ns_string!(""),
                )
            };
            item.setEnabled(false);
            return;
        }
        for g in rows {
            let title = format!("{} — {}", g.name, fmt_mem(g.bytes));
            let item = unsafe {
                menu.addItemWithTitle_action_keyEquivalent(
                    &NSString::from_str(&title),
                    Some(objc2::sel!(forceKillApp:)),
                    objc2_foundation::ns_string!(""),
                )
            };
            let icon = NSWorkspace::sharedWorkspace()
                .iconForFile(&NSString::from_str(&g.icon_path));
            item.setImage(Some(&icon));
            unsafe { item.setTarget(Some(self)) };
            // All pids of the group, comma-joined: confirming kills
            // the app together with its helpers (or every process
            // sharing the CLI binary).
            let pids: Vec<String> = g.pids.iter().map(|p| p.to_string()).collect();
            let joined = NSString::from_str(&pids.join(","));
            unsafe { item.setRepresentedObject(Some(&joined)) };
        }
    }

    /// Rebuild the Active Ports submenu from live lsof output.
    pub(crate) fn rebuild_ports_submenu(&self) {
        let Some(menu) = self.ivars().ports_menu.get() else {
            return;
        };
        menu.removeAllItems();
        let ports = listening_ports();
        if ports.is_empty() {
            let item = unsafe {
                menu.addItemWithTitle_action_keyEquivalent(
                    objc2_foundation::ns_string!("No active ports"),
                    None,
                    objc2_foundation::ns_string!(""),
                )
            };
            item.setEnabled(false);
            return;
        }
        for row in ports {
            let title = format!("{} — {}", row.cmd, row.display);
            let item = unsafe {
                menu.addItemWithTitle_action_keyEquivalent(
                    &NSString::from_str(&title),
                    Some(objc2::sel!(forceKillApp:)),
                    objc2_foundation::ns_string!(""),
                )
            };
            unsafe { item.setTarget(Some(self)) };
            let num = NSNumber::initWithInt(NSNumber::alloc(), row.pid);
            unsafe { item.setRepresentedObject(Some(&num)) };
        }
    }

    /// Confirmation dialog, then force-terminate every pid if
    /// confirmed. GUI processes go through forceTerminate; the rest
    /// (CLI tools, helpers) die by direct SIGKILL.
    pub(crate) fn confirm_force_kill(&self, pids: &[i32], fallback_name: &str) {
        let mut uniq: Vec<i32> = Vec::new();
        let mut seen = HashSet::new();
        for p in pids {
            if *p > 1 && seen.insert(*p) {
                uniq.push(*p);
            }
        }
        if uniq.is_empty() {
            return;
        }
        let apps = running_apps();
        let name = uniq
            .iter()
            .find_map(|pid| {
                apps.iter()
                    .find(|a| a.processIdentifier() == *pid)
                    .and_then(|a| a.localizedName())
                    .map(|s| s.to_string())
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_else(|| fallback_name.to_string());
        let alert = NSAlert::init(NSAlert::alloc(self.mtm()));
        alert.setMessageText(&NSString::from_str(&format!("Force kill {name}?")));
        let info = if uniq.len() == 1 {
            "This app will quit immediately and may lose unsaved work.".to_string()
        } else {
            format!(
                "All {} processes will quit immediately and may lose unsaved work.",
                uniq.len()
            )
        };
        alert.setInformativeText(&NSString::from_str(&info));
        alert.addButtonWithTitle(objc2_foundation::ns_string!("Force Kill"));
        alert.addButtonWithTitle(objc2_foundation::ns_string!("Cancel"));
        // NSAlertFirstButtonReturn == 1000.
        if alert.runModal() != 1000 {
            return;
        }
        for pid in &uniq {
            if let Some(app) = apps.iter().find(|a| a.processIdentifier() == *pid) {
                app.forceTerminate();
            }
        }
        for pid in &uniq {
            let is_app = apps.iter().any(|a| a.processIdentifier() == *pid);
            if !is_app {
                unsafe {
                    kill(*pid, 9);
                }
            }
        }
    }
}
