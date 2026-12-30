use qrcode::QrCode;
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::Instant,
};

#[derive(Clone, Debug)]
pub struct DavConfig {
    pub port: u16,
    pub root: PathBuf,
}

pub fn load_dav_config() -> DavConfig {
    let mut port: u16 = 8080;
    let mut root = PathBuf::from("/home/dietpi");

    if let Ok(content) = fs::read_to_string("/etc/pi-dav.env") {
        for line in content.lines() {
            let line = line.trim();
            if let Some(v) = line.strip_prefix("DAV_PORT=") {
                if let Ok(p) = v.trim().trim_matches('"').parse::<u16>() {
                    port = p;
                }
            } else if let Some(v) = line.strip_prefix("DAV_ROOT=") {
                let p = v.trim().trim_matches('"');
                if !p.is_empty() {
                    root = PathBuf::from(p);
                }
            }
        }
    }

    DavConfig { port, root }
}

pub fn is_service_active(unit: &str) -> bool {
    Command::new("systemctl")
        .args(["is-active", "--quiet", unit])
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

pub fn systemctl_action(action: &str, unit: &str) -> Result<(), String> {
    let status = Command::new("systemctl")
        .args([action, unit])
        .status()
        .map_err(|e| format!("systemctl error: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("systemctl {action} failed ({status})"))
    }
}

pub fn power_action(action: &str) {
    let _ = Command::new("systemctl").arg(action).status();
}

pub fn get_ipv4_and_iface() -> Option<(String, String)> {
    let out = Command::new("ip")
        .args(["-4", "-o", "addr", "show", "scope", "global"])
        .output()
        .ok()?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut fallback = None;
    for line in stdout.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() >= 4 {
            let iface = parts[1].to_string();
            let ip = parts[3].split('/').next().unwrap_or("").to_string();
            if !ip.is_empty() {
                if iface.starts_with("wlan") {
                    return Some((ip, iface));
                }
                if fallback.is_none() {
                    fallback = Some((ip, iface));
                }
            }
        }
    }
    fallback
}

pub fn get_default_gateway() -> String {
    let out = match Command::new("ip")
        .args(["route", "show", "default"])
        .output()
    {
        Ok(o) => o,
        Err(_) => return "—".into(),
    };
    let s = String::from_utf8_lossy(&out.stdout);
    let parts: Vec<&str> = s.split_whitespace().collect();
    for i in 0..parts.len().saturating_sub(1) {
        if parts[i] == "via" {
            return parts[i + 1].to_string();
        }
    }
    "—".into()
}

pub fn get_wifi_ssid_and_signal(iface: &str) -> (String, String) {
    let out = match Command::new("iw").args(["dev", iface, "link"]).output() {
        Ok(o) => o,
        Err(_) => return ("—".into(), "—".into()),
    };
    let s = String::from_utf8_lossy(&out.stdout);
    if s.contains("Not connected") {
        return ("Disconnected".into(), "—".into());
    }
    let mut ssid = String::from("—");
    let mut sig = String::from("—");
    for line in s.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("SSID:") {
            ssid = rest.trim().to_string();
        } else if let Some(rest) = trimmed.strip_prefix("signal:") {
            sig = rest.trim().to_string();
        }
    }
    (ssid, sig)
}

pub fn get_wifi_powersave(iface: &str) -> String {
    let out = match Command::new("iw")
        .args(["dev", iface, "get", "power_save"])
        .output()
    {
        Ok(o) => o,
        Err(_) => return "unknown".into(),
    };
    let s = String::from_utf8_lossy(&out.stdout);
    if s.contains("off") {
        "off".into()
    } else if s.contains("on") {
        "on".into()
    } else {
        "unknown".into()
    }
}

pub fn disable_wifi_powersave(iface: &str) -> Result<(), String> {
    let status = Command::new("iw")
        .args(["dev", iface, "set", "power_save", "off"])
        .status()
        .map_err(|e| format!("iw error: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err("Failed to disable power_save".into())
    }
}

#[derive(Clone, Debug)]
pub struct WifiNetwork {
    pub ssid: String,
    pub meta: String,
    pub signal: i32,
}

pub fn scan_wifi(iface: &str) -> Vec<WifiNetwork> {
    let _ = Command::new("wpa_cli")
        .args(["-i", iface, "scan"].status();out = match Command::new("wpa_cli")
        .args(["-i", iface, "scan_results"])
        .output()
    {
        Ok(o) => o,
        Err(_) => return Vec::new(),
    };
    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut best: HashMap<String, WifiNetwork> = HashMap::new();

    for line in stdout.lines().skip(1) {
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 5 {
            continue;
        }
        let signal = cols[2].trim().parse::<i32>().unwrap_or(-100);
        let flags = cols[3].trim();
        let ssid = cols[4].trim().to_string();
        if ssid.is_empty() || ssid.starts_with("\\x00") {
            continue;
        }
        let sec = if flags.contains("WPA2") || flags.contains("WPA3") {
            "WPA2/3"
        } else if flags.contains("WPA") {
            "WPA"
        } else {
            "Open"
        };
        let entry = WifiNetwork {
            ssid: ssid.clone(),
            meta: format!("{signal} dBm · {sec}"),
            signal,
        };
        match best.get(&ssid) {
            Some(existing) if existing.signal >= signal => {}
            _ => {
                best.insert(ssid, entry);
            }
        }
    }

    let mut list: Vec<WifiNetwork> = best.into_values().collect();
    list.sort_by(|a, b| b.signal.cmp(&a.signal));
    list.truncate(4);
    list
}

pub fn connect_wifi(iface: &str, ssid: &str, psk: &str) -> Result<(), String> {
    let add = Command::new("wpa_cli")
        .args(["-i", iface, "add_network"])
        .output()
        .map_err(|e| format!("wpa_cli failed: {e}"))?;
    let net_id = String::from_utf8_lossy(&add.stdout).trim().to_string();
    if net_id.parse::<u32>().is_err() {
        return Err(format!("add_network failed: {net_id}"));
    }

    let quoted_ssid = format!("\"{}\"", ssid.replace('"', "\\\""));
    let _ = Command::new("wpa_cli")
        .args(["-i", iface, "set_network", &net_id, "ssid", &quoted_ssid])
        .status();

    if psk.is_empty() {
        let _ = Command::new("wpa_cli")
            .args(["-i", iface, "set_network", &net_id, "key_mgmt", "NONE"])
            .status();
    } else {
        let quoted_psk = format!("\"{}\"", psk.replace('"', "\\\""));
        let _ = Command::new("wpa_cli")
            .args(["-i", iface, "set_network", &net_id, "psk", &quoted_psk])
            .status();
    }

    let _ = Command::new("wpa_cli")
        .args(["-i", iface, "enable_network", &net_id])
        .status();
    let _ = Command::new("wpa_cli")
        .args(["-i", iface, "select_network", &net_id])
        .status();
    let _ = Command::new("wpa_cli")
        .args(["-i", iface, "save_config"])
        .status();
    Ok(())
}

#[derive(Clone, Debug)]
pub struct DiskStatus {
    pub ok: bool,
    pub badge: String,
    pub main: String,
    pub sub: String,
    pub ratio: f32,
    pub detail: String,
    pub mount_point: Option<PathBuf>,
}

/// Resolve (mount_path, fstype) for a block device, handling root mounts (/dev/root or PARTUUID).
fn resolve_mount(dev: &str) -> Option<(String, String)> {
    // 1. Prefer findmnt (handles symlinks, PARTUUID, and /dev/root cleanly)
    if let Ok(out) = Command::new("findmnt")
        .args(["-n", "-o", "TARGET,FSTYPE", "-S", dev])
        .output()
    {
        if out.status.success() {
            let s = String::from_utf8_lossy(&out.stdout);
            if let Some(line) = s.lines().next() {
                let cols: Vec<&str> = line.split_whitespace().collect();
                if cols.len() >= 2 {
                    return Some((cols[0].to_string(), cols[1].to_string()));
                }
            }
        }
    }

    // 2. Fallback: check /proc/mounts directly
    let mounts = fs::read_to_string("/proc/mounts").ok()?;
    for line in mounts.lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() >= 3 && cols[0] == dev {
            return Some((cols[1].to_string(), cols[2].to_string()));
        }
    }

    // 3. Fallback: if root (/) is backed by `dev`, report `/`
    if let Ok(out) = Command::new("findmnt")
        .args(["-n", "-o", "SOURCE,FSTYPE", "/"])
        .output()
    {
        if out.status.success() {
            let s = String::from_utf8_lossy(&out.stdout);
            let cols: Vec<&str> = s.split_whitespace().collect();
            if cols.len() >= 2 && cols[0] == dev {
                return Some(("/".to_string(), cols[1].to_string()));
            }
        }
    }

    None
}

pub fn probe_hdd(dev: &str) -> DiskStatus {
    let (mount_path, fstype) = match resolve_mount(dev) {
        Some(f) => f,
        None => {
            let dev_exists = Path::new(dev).exists();
            return DiskStatus {
                ok: false,
                badge: if dev_exists { "UNMTD" } else { "GONE" }.into(),
                main: if dev_exists {
                    "Not mounted".into()
                } else {
                    "Bridge dropped".into()
                },
                sub: if dev_exists {
                    format!("{dev} ready")
                } else {
                    "Power-cycle USB HDD".into()
                },
                ratio: 0.0,
                detail: format!("{dev} · unmounted"),
                mount_point: None,
            };
        }
    };

    // Quick metadata read check to catch Norelsys NS1068 I/O error drops
    if let Err(err) = fs::read_dir(&mount_path) {
        return DiskStatus {
            ok: false,
            badge: "I/O ERR".into(),
            main: "Bridge dropped".into(),
            sub: format!("{err}").chars().take(26).collect(),
            ratio: 1.0,
            detail: format!("{dev} · I/O error"),
            mount_point: Some(PathBuf::from(mount_path)),
        };
    }

    let df = Command::new("df")
        .args(["-B1", "--output=size,used,avail", &mount_path])
        .output();

    let role = if mount_path == "/" { "root" } else { "data" };

    if let Ok(out) = df {
        let s = String::from_utf8_lossy(&out.stdout);
        if let Some(line) = s.lines().nth(1) {
            let nums: Vec<f64> = line
                .split_whitespace()
                .filter_map(|t| t.parse::<f64>().ok())
                .collect();
            if nums.len() == 3 && nums[0] > 0.0 {
                let total_gb = nums[0] / 1_073_741_824.0;
                let used_gb = nums[1] / 1_073_741_824.0;
                let free_gb = nums[2] / 1_073_741_824.0;
                let ratio = (nums[1] / nums[0]).clamp(0.0, 1.0) as f32;
                return DiskStatus {
                    ok: true,
                    badge: "OK".into(),
                    main: format!("{free_gb:.0} GB free"),
                    sub: format!("{used_gb:.0} / {total_gb:.0} GB · {fstype}"),
                    ratio,
                    detail: format!("{dev} · {mount_path} ({role})"),
                    mount_point: Some(PathBuf::from(mount_path)),
                };
            }
        }
    }

    DiskStatus {
        ok: true,
        badge: "OK".into(),
        main: "Mounted".into(),
        sub: format!("{mount_path} · {fstype}"),
        ratio: 0.0,
        detail: format!("{dev} · {mount_path} ({role})"),
        mount_point: Some(PathBuf::from(mount_path)),
    }
}

pub fn safe_eject_hdd(dev: &str) -> Result<String, String> {
    let status = probe_hdd(dev);
    if status.mount_point.as_deref() == Some(Path::new("/")) {
        return Err("OS root disk — use Shutdown".into());
    }
    let _ = systemctl_action("stop", "pi-dav");
    let _ = Command::new("sync").status();
    let res = Command::new("umount")
        .arg(dev)
        .status()
        .map_err(|e| format!("umount error: {e}"))?;
    if res.success() {
        Ok("SAFE TO UNPL
                UG".into())
                .next()
                
                
    } else {
        Err("umount busy
                 / failed".into())
                .next()
                
                
    }
}

pub fn get_cpu_temp() -> String {
    match fs::read_to_string("/sys/class/thermal/thermal_zone0/temp") {
        Ok(s) => match s.trim().parse::<f32>() {
            Ok(milli) => format!("{:.1} °C", milli / 1000.0),
            Err(_) => "—".into(),
        },
        Err(_) => "—".into(),
    }
}

pub fn get_ram_usage() -> String {
    let content = match fs::read_to_string("/proc/meminfo") {
        Ok(c) => c,
        Err(_) => return "—".into(),
    };
    let mut total_kb = 0u64;
    let mut avail_kb = 0u64;
    for line in content.lines() {
        if let Some(v) = line.strip_prefix("MemTotal:") {
            total_kb = v.split_whitespace().next().and_then(|x| x.parse().ok()).unwrap_or(0);
        } else if let Some(v) = line.strip_prefix("MemAvailable:") {
            avail_kb = v.split_whitespace().next().and_then(|x| x.parse().ok()).unwrap_or(0);
        }
    }
    if total_kb == 0 {
        return "—".into();
    }
    let used_mb = total_kb.saturating_sub(avail_kb) / 1024;
    let total_mb = total_kb / 1024;
    format!("{used_mb} / {total_mb} MB")
}

pub fn get_uptime() -> String {
    let content = match fs::read_to_string("/proc/uptime") {
        Ok(c) => c,
        Err(_) => return "—".into(),
    };
    let secs = content
        .split_whitespace()
        .next()
        .and_then(|x| x.parse::<f64>().ok())
        .unwrap_or(0.0) as u64;
    let days = secs / 86_400;
    let hours = (secs % 86_400) / 3_600;
    let mins = (secs % 3_600) / 60;
    if days > 0 {
        format!("{days}d {hours}h {mins}m")
    } else if hours > 0 {
        format!("{hours}h {mins}m")
    } else {
        format!("{mins}m")
    }
}

pub fn is_low_power() -> bool {
    let out = match Command::new("vcgencmd").arg("get_throttled").output() {
        Ok(o) => o,
        Err(_) => return false,
    };
    let s = String::from_utf8_lossy(&out.stdout);
    if let Some(hex) = s.trim().split('=').nth(1) {
        let stripped = hex.trim_start_matches("0x");
        if let Ok(val) = u32::from_str_radix(stripped, 16) {
            return (val & 0x1) != 0 || (val & 0x10000) != 0;
        }
    }
    false
}

pub fn get_recent_logs() -> String {
    let out = match Command::new("journalctl")
        .args(["-u", "pi-dav", "-n", "6", "--no-pager", "-o", "cat"])
        .output()
    {
        Ok(o) => o,
        Err(e) => return format!("Failed to read logs: {e}"),
    };
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if text.is_empty() {
        "No recent log lines.".into()
    } else {
        text
    }
}

pub fn set_fb_blank(fb_blank_path: &str, blank: bool) {
    let val = if blank { "1" } else { "0" };
    let _ = fs::write(fb_blank_path, val);
}

#[derive(Clone, Debug)]
pub struct FileEntry {
    pub name: String,
    pub path: PathBuf,
    pub size: String,
    pub is_dir: bool,
}

fn format_bytes(b: u64) -> String {
    if b >= 1_073_741_824 {
        format!("{:.1} GB", b as f64 / 1_073_741_824.0)
    } else if b >= 1_048_576 {
        format!("{:.1} MB", b as f64 / 1_048_576.0)
    } else if b >= 1024 {
        format!("{:.0} KB", b as f64 / 1024.0)
    } else {
        format!("{b} B")
    }
}

pub fn list_directory(dir: &Path) -> Vec<FileEntry> {
    let mut entries = Vec::new();
    let rd = match fs::read_dir(dir) {
        Ok(r) => r,
        Err(_) => return entries,
    };

    for item in rd.flatten() {
        let path = item.path();
        let meta = match item.metadata() {
            Ok(m) => m,
            Err(_) => continue,
        };
        let is_dir = meta.is_dir();
        let name = item.file_name().to_string_lossy().to_string();
        let size = if is_dir {
            "—".into()
        } else {
            format_bytes(meta.len())
        };
        entries.push(FileEntry {
            name,
            path,
            size,
            is_dir,
        });
    }

    entries.sort_by(|a, b| match (a.is_dir, b.is_dir) {
        (true, false) => std::cmp::Ordering::Less,
        (false, true) => std::cmp::Ordering::Greater,
        _ => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
    });
    entries
}

pub struct SpeedTracker {
    last_time: Instant,
    last_disk_read_sec: u64,
    last_disk_write_sec: u64,
    last_net_rx: u64,
    last_net_tx: u64,
    last_cpu_total: u64,
    last_cpu_idle: u64,
}

#[derive(Clone, Debug)]
pub struct Speeds {
    pub hdd_read: String,
    pub hdd_write: String,
    pub net_speed: String,
    pub cpu_load: String,
}

impl SpeedTracker {
    pub fn new(disk_name: &str, iface: &str) -> Self {
        let (dr, dw) = read_disk_sectors(disk_name);
        let (rx, tx) = read_net_bytes(iface);
        let (ct, ci) = read_cpu_stat();
        Self {
            last_time: Instant::now(),
            last_disk_read_sec: dr,
            last_disk_write_sec: dw,
            last_net_rx: rx,
            last_net_tx: tx,
            last_cpu_total: ct,
            last_cpu_idle: ci,
        }
    }

    pub fn sample(&mut self, disk_name: &str, iface: &str) -> Speeds {
        let now = Instant::now();
        let dt = now.duration_since(self.last_time).as_secs_f64().max(0.2);
        self.last_time = now;

        let (dr, dw) = read_disk_sectors(disk_name);
        let (rx, tx) = read_net_bytes(iface);
        let (ct, ci) = read_cpu_stat();

        let r_mb = (dr.saturating_sub(self.last_disk_read_sec) as f64 * 512.0) / dt / 1_048_576.0;
        let w_mb = (dw.saturating_sub(self.last_disk_write_sec) as f64 * 512.0) / dt / 1_048_576.0;
        let rx_mb = (rx.saturating_sub(self.last_net_rx) as f64) / dt / 1_048_576.0;
        let tx_mb = (tx.saturating_sub(self.last_net_tx) as f64) / dt / 1_048_576.0;

        let dtot = ct.saturating_sub(self.last_cpu_total);
        let didle = ci.saturating_sub(self.last_cpu_idle);
        let cpu_pct = if dtot > 0 {
            ((dtot.saturating_sub(didle)) as f64 / dtot as f64 * 100.0).clamp(0.0, 100.0)
        } else {
            0.0
        };

        self.last_disk_read_sec = dr;
        self.last_disk_write_sec = dw;
        self.last_net_rx = rx;
        self.last_net_tx = tx;
        self.last_cpu_total = ct;
        self.last_cpu_idle = ci;

        Speeds {
            hdd_read: format!("{r_mb:.1} MB/s"),
            hdd_write: format!("{w_mb:.1} MB/s"),
            net_speed: format!("{rx_mb:.1} / {tx_mb:.1} MB/s"),
            cpu_load: format!("{cpu_pct:.0}%"),
        }
    }
}

fn read_disk_sectors(disk_name: &str) -> (u64, u64) {
    let content = match fs::read_to_string("/proc/diskstats") {
        Ok(c) => c,
        Err(_) => return (0, 0),
    };
    for line in content.lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() >= 10 && cols[2] == disk_name {
            let read_sec = cols[5].parse::<u64>().unwrap_or(0);
            let write_sec = cols[9].parse::<u64>().unwrap_or(0);
            return (read_sec, write_sec);
        }
    }
    (0, 0)
}

fn read_net_bytes(iface: &str) -> (u64, u64) {
    let content = match fs::read_to_string("/proc/net/dev") {
        Ok(c) => c,
        Err(_) => return (0, 0),
    };
    for line in content.lines().skip(2) {
        if let Some((name, rest)) = line.split_once(':') {
            if name.trim() == iface {
                let cols: Vec<&str> = rest.split_whitespace().collect();
                if cols.len() >= 9 {
                    let rx = cols[0].parse::<u64>().unwrap_or(0);
                    let tx = cols[8].parse::<u64>().unwrap_or(0);
                    return (rx, tx);
                }
            }
        }
    }
    (0, 0)
}

fn read_cpu_stat() -> (u64, u64) {
    let content = match fs::read_to_string("/proc/stat") {
        Ok(c) => c,
        Err(_) => return (0, 0),
    };
    if let Some(first) = content.lines().next() {
        let nums: Vec<u64> = first
            .split_whitespace()
            .skip(1)
            .filter_map(|x| x.parse::<u64>().ok())
            .collect();
        if nums.len() >= 4 {
            let total: u64 = nums.iter().sum();
            let idle = nums[3] + nums.get(4).copied().unwrap_or(0);
            return (total, idle);
        }
    }
    (0, 0)
}

/// Generate a high-contrast black/white RGB8 QR bitmap with quiet zone.
pub fn generate_qr_rgb(data: &str) -> Option<(Vec<u8>, u32)> {
    let code = QrCode::new(data.as_bytes()).ok()?;
    let width = code.width();
    let quiet = 2usize;
    let total = width + quiet * 2;
    let mut rgb = vec![255u8; total * total * 3];

    for y in 0..width {
        for x in 0..width {
            if code[(x, y)] == qrcode::Color::Dark {
                let idx = ((y + quiet) * total + (x + quiet)) * 3;
                rgb[idx] = 0;
                rgb[idx + 1] = 0;
                rgb[idx + 2] = 0;
            }
        }
    }

    Some((rgb, total as u32))
}
