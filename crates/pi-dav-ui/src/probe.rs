use image::imageops::FilterType;
use qrcode::QrCode;
use std::{
    env,
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::Instant,
};

#[derive(Clone, Debug)]
pub struct DavConfig {
    pub root: PathBuf,
    pub port: u16,
}

#[derive(Clone, Debug)]
pub struct UiSettings {
    pub light_mode: bool,
    pub show_hidden: bool,
    pub sleep_secs: u64,       // 0 = Off, 60 = 1m, 180 = 3m, 300 = 5m
    pub default_exp_secs: u64, // 300 = 5m, 900 = 15m, 3600 = 1h
    pub default_one_shot: bool,
    pub brightness_pct: u8,    // 65, 85, 100
}

impl Default for UiSettings {
    fn default() -> Self {
        Self {
            light_mode: false,
            show_hidden: false,
            sleep_secs: 180,
            default_exp_secs: 900,
            default_one_shot: false,
            brightness_pct: 100,
        }
    }
}

fn settings_path() -> PathBuf {
    PathBuf::from("/etc/pi-dav-ui.conf")
}

pub fn load_settings() -> UiSettings {
    let mut s = UiSettings::default();
    if let Ok(raw) = fs::read_to_string(settings_path()) {
        for line in raw.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some((k, v)) = line.split_once('=') {
                match k.trim() {
                    "light_mode" => s.light_mode = v.trim() == "1",
                    "show_hidden" => s.show_hidden = v.trim() == "1",
                    "sleep_secs" => {
                        if let Ok(n) = v.trim().parse() {
                            s.sleep_secs = n;
                        }
                    }
                    "default_exp_secs" => {
                        if let Ok(n) = v.trim().parse() {
                            s.default_exp_secs = n;
                        }
                    }
                    "default_one_shot" => s.default_one_shot = v.trim() == "1",
                    "brightness_pct" => {
                        if let Ok(n) = v.trim().parse::<u8>() {
                            s.brightness_pct = n.clamp(30, 100);
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    s
}

pub fn save_settings(s: &UiSettings) {
    let body = format!(
        "light_mode={}\nshow_hidden={}\nsleep_secs={}\ndefault_exp_secs={}\ndefault_one_shot={}\nbrightness_pct={}\n",
        if s.light_mode { 1 } else { 0 },
        if s.show_hidden { 1 } else { 0 },
        s.sleep_secs,
        s.default_exp_secs,
        if s.default_one_shot { 1 } else { 0 },
        s.brightness_pct,
    );
    let _ = fs::write(settings_path(), body);
}

#[derive(Clone, Debug)]
pub struct DiskStatus {
    pub ok: bool,
    pub badge: String,
    pub main: String,
    pub sub: String,
    pub ratio: f32,
    pub detail: String,
    pub mount_point: Option<String>,
}

#[derive(Clone, Debug)]
pub struct FileEntry {
    pub name: String,
    pub path: PathBuf,
    pub size: String,
    pub raw_size: u64,
    pub modified_secs: u64,
    pub is_dir: bool,
    pub kind: String,
}

#[derive(Clone, Debug)]
pub struct WifiNet {
    pub ssid: String,
    pub meta: String,
    pub connected: bool,
}

#[derive(Clone, Debug)]
pub struct ActiveShare {
    pub token: String,
    pub kind: String, // "file", "dir", "drop"
    pub rem_secs: u64,
    pub count: u32,
    pub name: String,
}

#[derive(Clone, Debug)]
pub struct VideoMeta {
    pub resolution: String,
    pub duration: String,
    pub codec: String,
    pub size: String,
}

#[derive(Clone, Debug)]
pub struct LiveSpeeds {
    pub hdd_read: String,
    pub hdd_write: String,
    pub net_speed: String,
    pub cpu_load: String,
}

pub struct SpeedTracker {
    last_at: Instant,
    last_disk_r: u64,
    last_disk_w: u64,
    last_net_rx: u64,
    last_net_tx: u64,
    last_cpu_total: u64,
    last_cpu_idle: u64,
}

impl SpeedTracker {
    pub fn new(disk_name: &str, iface: &str) -> Self {
        let (r, w) = read_disk_sectors(disk_name);
        let (rx, tx) = read_net_bytes(iface);
        let (tot, idle) = read_cpu_jiffies();
        Self {
            last_at: Instant::now(),
            last_disk_r: r,
            last_disk_w: w,
            last_net_rx: rx,
            last_net_tx: tx,
            last_cpu_total: tot,
            last_cpu_idle: idle,
        }
    }

    pub fn sample(&mut self, disk_name: &str, iface: &str) -> LiveSpeeds {
        let now = Instant::now();
        let dt = now.duration_since(self.last_at).as_secs_f64().max(0.2);
        self.last_at = now;

        let (r, w) = read_disk_sectors(disk_name);
        let (rx, tx) = read_net_bytes(iface);
        let (tot, idle) = read_cpu_jiffies();

        let dr_bytes = r.saturating_sub(self.last_disk_r) * 512;
        let dw_bytes = w.saturating_sub(self.last_disk_w) * 512;
        let n_rx = rx.saturating_sub(self.last_net_rx);
        let n_tx = tx.saturating_sub(self.last_net_tx);
        let d_tot = tot.saturating_sub(self.last_cpu_total);
        let d_idle = idle.saturating_sub(self.last_cpu_idle);

        self.last_disk_r = r;
        self.last_disk_w = w;
        self.last_net_rx = rx;
        self.last_net_tx = tx;
        self.last_cpu_total = tot;
        self.last_cpu_idle = idle;

        let cpu_pct = if d_tot > 0 {
            (((d_tot.saturating_sub(d_idle)) as f64 / d_tot as f64) * 100.0).round() as u32
        } else {
            0
        };

        LiveSpeeds {
            hdd_read: format!("R {:.1}", (dr_bytes as f64 / dt) / 1_048_576.0),
            hdd_write: format!("W {:.1}", (dw_bytes as f64 / dt) / 1_048_576.0),
            net_speed: format!(
                "{:.1}↓ ↑{:.1}",
                (n_rx as f64 / dt) / 1_048_576.0,
                (n_tx as f64 / dt) / 1_048_576.0
            ),
            cpu_load: format!("{cpu_pct}% load"),
        }
    }
}

pub fn load_dav_config() -> DavConfig {
    let mut root = PathBuf::from("/home/dietpi");
    let mut port = 8080u16;

    if let Ok(raw) = fs::read_to_string("/etc/pi-dav.env") {
        for line in raw.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some((k, v)) = line.split_once('=') {
                let v = v.trim().trim_matches('"').trim_matches('\'');
                match k.trim() {
                    "DAV_ROOT" if !v.is_empty() => root = PathBuf::from(v),
                    "DAV_PORT" => {
                        if let Ok(p) = v.parse::<u16>() {
                            port = p;
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    if let Ok(r) = env::var("DAV_ROOT") {
        if !r.is_empty() {
            root = PathBuf::from(r);
        }
    }
    if let Ok(p) = env::var("DAV_PORT") {
        if let Ok(n) = p.parse::<u16>() {
            port = n;
        }
    }

    DavConfig { root, port }
}

pub fn is_service_active(unit: &str) -> bool {
    Command::new("systemctl")
        .args(["is-active", "--quiet", unit])
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

pub fn systemctl_action(action: &str, unit: &str) -> Result<(), String> {
    let out = Command::new("systemctl")
        .args([action, unit])
        .output()
        .map_err(|e| format!("Exec failed: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!("systemctl {action} failed"))
    }
}

pub fn get_ipv4_and_iface() -> Option<(String, String)> {
    let out = Command::new("ip")
        .args(["-4", "-o", "route", "get", "1.1.1.1"])
        .output()
        .ok()?;
    let line = String::from_utf8_lossy(&out.stdout);
    let parts: Vec<&str> = line.split_whitespace().collect();
    let mut ip = None;
    let mut iface = None;
    for i in 0..parts.len().saturating_sub(1) {
        if parts[i] == "src" {
            ip = Some(parts[i + 1].to_string());
        } else if parts[i] == "dev" {
            iface = Some(parts[i + 1].to_string());
        }
    }
    Some((ip?, iface.unwrap_or_else(|| "wlan0".into())))
}

pub fn get_tailscale_ip() -> Option<String> {
    let out = Command::new("tailscale")
        .args(["ip", "-4"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let ip = String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()?
        .trim()
        .to_string();
    if ip.starts_with("100.") {
        Some(ip)
    } else {
        None
    }
}

pub fn get_wifi_ssid_and_signal(iface: &str) -> (String, String) {
    let ssid = Command::new("iwgetid")
        .args([iface, "-r"])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Disconnected".into());

    let sig = fs::read_to_string("/proc/net/wireless")
        .ok()
        .and_then(|raw| {
            raw.lines().find(|l| l.contains(iface)).and_then(|line| {
                let cols: Vec<&str> = line.split_whitespace().collect();
                cols.get(3).map(|d| format!("{} dBm", d.trim_end_matches('.')))
            })
        })
        .unwrap_or_else(|| "—".into());

    (ssid, sig)
}

pub fn get_wifi_powersave(iface: &str) -> String {
    Command::new("iw")
        .args(["dev", iface, "get", "power_save"])
        .output()
        .ok()
        .map(|o| {
            let s = String::from_utf8_lossy(&o.stdout);
            if s.contains("off") {
                "off".into()
            } else if s.contains("on") {
                "on".into()
            } else {
                "—".into()
            }
        })
        .unwrap_or_else(|| "—".into())
}

pub fn disable_wifi_powersave(iface: &str) -> Result<(), String> {
    let out = Command::new("iw")
        .args(["dev", iface, "set", "power_save", "off"])
        .output()
        .map_err(|e| format!("iw error: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err("Failed to disable power_save".into())
    }
}

pub fn scan_wifi(iface: &str) -> Vec<WifiNet> {
    let cur = get_wifi_ssid_and_signal(iface).0;
    let _ = Command::new("wpa_cli").args(["-i", iface, "scan"]).output();
    let out = match Command::new("wpa_cli")
        .args(["-i", iface, "scan_results"])
        .output()
    {
        Ok(o) => o,
        Err(_) => return Vec::new(),
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let mut nets = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for line in text.lines().skip(1) {
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 5 {
            continue;
        }
        let ssid = cols[4].trim();
        if ssid.is_empty() || !seen.insert(ssid.to_string()) {
            continue;
        }
        let rssi = cols[2].trim();
        let connected = ssid == cur;
        let meta = if connected {
            format!("Connected · {rssi} dBm")
        } else {
            format!("{rssi} dBm")
        };
        nets.push(WifiNet {
            ssid: ssid.to_string(),
            meta,
            connected,
        });
    }
    nets.sort_by(|a, b| b.connected.cmp(&a.connected).then(a.ssid.cmp(&b.ssid)));
    nets.truncate(3);
    nets
}

pub fn connect_wifi(iface: &str, ssid: &str, pass: &str) -> Result<(), String> {
    let add = Command::new("wpa_cli")
        .args(["-i", iface, "add_network"])
        .output()
        .map_err(|e| format!("wpa_cli err: {e}"))?;
    let id = String::from_utf8_lossy(&add.stdout).trim().to_string();
    if id.is_empty() {
        return Err("add_network failed".into());
    }
    let quoted_ssid = format!("\"{ssid}\"");
    let _ = Command::new("wpa_cli")
        .args(["-i", iface, "set_network", &id, "ssid", &quoted_ssid])
        .output();
    if pass.is_empty() {
        let _ = Command::new("wpa_cli")
            .args(["-i", iface, "set_network", &id, "key_mgmt", "NONE"])
            .output();
    } else {
        let quoted_pass = format!("\"{pass}\"");
        let _ = Command::new("wpa_cli")
            .args(["-i", iface, "set_network", &id, "psk", &quoted_pass])
            .output();
    }
    let _ = Command::new("wpa_cli")
        .args(["-i", iface, "select_network", &id])
        .output();
    let _ = Command::new("wpa_cli")
        .args(["-i", iface, "save_config"])
        .output();
    Ok(())
}

// ---------- Root HDD Mount Detection (preserves verified /dev/sda2 fix) ----------

fn resolve_mount(dev: &str) -> (Option<String>, String) {
    if let Ok(out) = Command::new("findmnt")
        .args(["-n", "-o", "TARGET,FSTYPE", "-S", dev])
        .output()
    {
        if out.status.success() {
            let line = String::from_utf8_lossy(&out.stdout);
            let mut cols = line.split_whitespace();
            if let (Some(target), Some(fstype)) = (cols.next(), cols.next()) {
                return (Some(target.to_string()), fstype.to_string());
            }
        }
    }

    if let Ok(mounts) = fs::read_to_string("/proc/mounts") {
        for line in mounts.lines() {
            let cols: Vec<&str> = line.split_whitespace().collect();
            if cols.len() >= 3 && cols[0] == dev {
                return (Some(cols[1].to_string()), cols[2].to_string());
            }
        }
    }

    if let Ok(out) = Command::new("findmnt")
        .args(["-n", "-o", "SOURCE,FSTYPE", "/"])
        .output()
    {
        if out.status.success() {
            let line = String::from_utf8_lossy(&out.stdout);
            let mut cols = line.split_whitespace();
            if let (Some(src), Some(fstype)) = (cols.next(), cols.next()) {
                if src == dev || fs::canonicalize(src).ok() == fs::canonicalize(dev).ok() {
                    return (Some("/".to_string()), fstype.to_string());
                }
            }
        }
    }

    (None, "unknown".to_string())
}

pub fn probe_hdd(dev: &str) -> DiskStatus {
    let (mount_point, fstype) = resolve_mount(dev);
    let Some(mp) = mount_point else {
        return DiskStatus {
            ok: false,
            badge: "OFFLINE".into(),
            main: "Not mounted".into(),
            sub: format!("{dev} not found"),
            ratio: 0.0,
            detail: "Unmounted".into(),
            mount_point: None,
        };
    };

    let df = Command::new("df")
        .args(["-B1", &mp])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default();

    let Some(line) = df.lines().nth(1) else {
        return DiskStatus {
            ok: true,
            badge: fstype.to_uppercase(),
            main: "Mounted".into(),
            sub: mp.clone(),
            ratio: 0.0,
            detail: format!("{dev} · {mp}"),
            mount_point: Some(mp),
        };
    };

    let cols: Vec<&str> = line.split_whitespace().collect();
    if cols.len() < 4 {
        return DiskStatus {
            ok: true,
            badge: fstype.to_uppercase(),
            main: "Mounted".into(),
            sub: mp.clone(),
            ratio: 0.0,
            detail: format!("{dev} · {mp}"),
            mount_point: Some(mp),
        };
    }

    let total_b: f64 = cols[1].parse().unwrap_or(0.0);
    let used_b: f64 = cols[2].parse().unwrap_or(0.0);
    let avail_b: f64 = cols[3].parse().unwrap_or(0.0);
    let ratio = if total_b > 0.0 {
        (used_b / total_b) as f32
    } else {
        0.0
    };
    let gb = 1_073_741_824.0;
    let pct = (ratio * 100.0).round() as u32;

    DiskStatus {
        ok: true,
        badge: fstype.to_uppercase(),
        main: format!("{:.1} GB free", avail_b / gb),
        sub: format!("{:.1} / {:.1} GB used ({pct}%)", used_b / gb, total_b / gb),
        ratio,
        detail: format!("{dev} at {mp} ({fstype})"),
        mount_point: Some(mp),
    }
}

pub fn safe_eject_hdd(dev: &str) -> Result<String, String> {
    let status = probe_hdd(dev);
    if status.mount_point.as_deref() == Some("/") {
        return Err("OS root disk — use Shut Down".into());
    }
    let Some(mp) = status.mount_point else {
        return Err("HDD not mounted".into());
    };
    let _ = Command::new("sync").status();
    let out = Command::new("umount")
        .arg(&mp)
        .output()
        .map_err(|e| format!("umount error: {e}"))?;
    if out.status.success() {
        Ok(format!("Unmounted {mp}"))
    } else {
        Err("HDD busy — stop pi-dav first".into())
    }
}

pub fn check_storage_health() -> Option<String> {
    let out = Command::new("dmesg").args(["--level=err,warn", "-T"]).output().ok()?;
    let txt = String::from_utf8_lossy(&out.stdout);
    for line in txt.lines().rev().take(80) {
        let low = line.to_ascii_lowercase();
        if low.contains("usb disconnect") || low.contains("i/o error, dev sd") || low.contains("ext4-fs error") {
            return Some("USB/HDD warning in kernel log".into());
        }
    }
    None
}

// ---------- Telemetry ----------

pub fn is_low_power() -> bool {
    Command::new("vcgencmd")
        .arg("get_throttled")
        .output()
        .ok()
        .and_then(|o| {
            let s = String::from_utf8_lossy(&o.stdout);
            let hex = s.trim().split('=').nth(1)?.trim_start_matches("0x");
            let val = u32::from_str_radix(hex, 16).ok()?;
            Some((val & 0x5) != 0 || (val & 0x50000) != 0)
        })
        .unwrap_or(false)
}

pub fn get_cpu_temp() -> String {
    fs::read_to_string("/sys/class/thermal/thermal_zone0/temp")
        .ok()
        .and_then(|s| s.trim().parse::<f32>().ok())
        .map(|milli| format!("{:.0}°C", milli / 1000.0))
        .unwrap_or_else(|| "—".into())
}

pub fn get_ram_usage() -> String {
    let raw = fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let mut total_kb = 0u64;
    let mut avail_kb = 0u64;
    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            total_kb = rest.split_whitespace().next().and_then(|v| v.parse().ok()).unwrap_or(0);
        } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
            avail_kb = rest.split_whitespace().next().and_then(|v| v.parse().ok()).unwrap_or(0);
        }
    }
    let used_mb = total_kb.saturating_sub(avail_kb) / 1024;
    format!("{used_mb}M")
}

pub fn get_uptime() -> String {
    let raw = fs::read_to_string("/proc/uptime").unwrap_or_default();
    let secs = raw
        .split_whitespace()
        .next()
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(0.0) as u64;
    let days = secs / 86_400;
    let hrs = (secs % 86_400) / 3_600;
    let mins = (secs % 3_600) / 60;
    if days > 0 {
        format!("{days}d {hrs}h")
    } else {
        format!("{hrs}h {mins}m")
    }
}

pub fn get_recent_logs() -> String {
    Command::new("journalctl")
        .args(["-u", "pi-dav", "-n", "7", "--no-pager", "-o", "cat"])
        .output()
        .ok()
        .map(|o| {
            let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
            if s.is_empty() {
                "No log entries yet.".into()
            } else {
                s
            }
        })
        .unwrap_or_else(|| "Unable to read journalctl.".into())
}

pub fn set_fb_blank(path: &str, blank: bool) {
    let _ = fs::write(path, if blank { "1\n" } else { "0\n" });
}

pub fn power_action(action: &str) {
    let _ = Command::new("systemctl").arg(action).spawn();
}

// ---------- File Classification, Directory Listing & Previews ----------

pub fn file_kind(name: &str, is_dir: bool) -> String {
    if is_dir {
        return "folder".into();
    }
    let ext = Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "rs" | "py" | "js" | "ts" | "jsx" | "tsx" | "c" | "cpp" | "h" | "go" | "sh" | "html" | "css" | "slint" => "code",
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" => "image",
        "mp4" | "mkv" | "webm" | "mov" | "avi" => "video",
        "mp3" | "wav" | "flac" | "ogg" | "m4a" => "audio",
        "zip" | "tar" | "gz" | "xz" | "7z" | "rar" => "archive",
        "toml" | "json" | "yaml" | "yml" | "ini" | "conf" | "env" => "config",
        _ => {
            if name.starts_with('.') {
                "config"
            } else {
                "text"
            }
        }
    }
    .into()
}

pub fn format_size(bytes: u64) -> String {
    if bytes >= 1_073_741_824 {
        format!("{:.1} GB", bytes as f64 / 1_073_741_824.0)
    } else if bytes >= 1_048_576 {
        format!("{:.1} MB", bytes as f64 / 1_048_576.0)
    } else if bytes >= 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

pub fn list_directory_sorted(dir: &Path, show_hidden: bool, sort_mode: u8) -> Vec<FileEntry> {
    let mut entries = Vec::new();
    let Ok(rd) = fs::read_dir(dir) else {
        return entries;
    };
    for item in rd.flatten() {
        let name = item.file_name().to_string_lossy().to_string();
        if !show_hidden && name.starts_with('.') {
            continue;
        }
        let path = item.path();
        let meta = item.metadata().ok();
        let is_dir = meta.as_ref().map(|m| m.is_dir()).unwrap_or(false);
        let raw_size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
        let modified_secs = meta
            .as_ref()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let kind = file_kind(&name, is_dir);
        let size = if is_dir {
            "Folder".into()
        } else {
            format_size(raw_size)
        };
        entries.push(FileEntry {
            name,
            path,
            size,
            raw_size,
            modified_secs,
            is_dir,
            kind,
        });
    }

    entries.sort_by(|a, b| {
        b.is_dir.cmp(&a.is_dir).then_with(|| match sort_mode {
            1 => b.raw_size.cmp(&a.raw_size),          // Size
            2 => b.modified_secs.cmp(&a.modified_secs), // Newest
            _ => a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()), // Name
        })
    });
    entries
}

pub fn read_text_preview(path: &Path) -> Vec<String> {
    const MAX_BYTES: usize = 65_536;
    let Ok(data) = fs::read(path) else {
        return vec!["Unable to read file.".into()];
    };
    let slice = if data.len() > MAX_BYTES {
        &data[..MAX_BYTES]
    } else {
        &data
    };
    let text = String::from_utf8_lossy(slice);
    let mut lines: Vec<String> = text.lines().map(|l| l.replace('\t', "  ")).collect();
    if lines.is_empty() {
        lines.push("(empty file)".into());
    }
    if data.len() > MAX_BYTES {
        lines.push("--- truncated at 64 KB ---".into());
    }
    lines
}

pub fn load_image_preview(path: &Path, max_w: u32, max_h: u32) -> Result<(Vec<u8>, u32, u32, String), String> {
    let meta = fs::metadata(path).map_err(|e| format!("Stat error: {e}"))?;
    if meta.len() > 20 * 1024 * 1024 {
        return Err("Image > 20 MB (skipped for RAM safety)".into());
    }
    let img = image::open(path).map_err(|e| format!("Decode error: {e}"))?;
    let info = format!("{}×{} · {}", img.width(), img.height(), format_size(meta.len()));
    let resized = img.resize(max_w, max_h, FilterType::Triangle).to_rgb8();
    let (w, h) = resized.dimensions();
    Ok((resized.into_raw(), w, h, info))
}

pub fn probe_video_meta(path: &Path) -> VideoMeta {
    let raw_size = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let fallback = VideoMeta {
        resolution: "Unknown".into(),
        duration: "—".into(),
        codec: "Video file".into(),
        size: format_size(raw_size),
    };
    let Ok(out) = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=codec_name,width,height",
            "-show_entries",
            "format=duration",
            "-of",
            "default=noprint_wrappers=1:nokey=1",
            &path.to_string_lossy(),
        ])
        .output()
    else {
        return fallback;
    };
    if !out.status.success() {
        return fallback;
    }
    let lines: Vec<String> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect();
    if lines.len() >= 3 {
        let codec = lines[0].to_uppercase();
        let res = format!("{}×{}", lines[1], lines[2]);
        let dur = lines
            .get(3)
            .and_then(|d| d.parse::<f64>().ok())
            .map(|s| {
                let total = s.round() as u64;
                format!("{:02}:{:02}", total / 60, total % 60)
            })
            .unwrap_or_else(|| "—".into());
        VideoMeta {
            resolution: res,
            duration: dur,
            codec,
            size: format_size(raw_size),
        }
    } else {
        fallback
    }
}

// ---------- QR Code RGB8 Generator ----------

pub fn generate_qr_rgb(text: &str) -> Option<(Vec<u8>, u32)> {
    let code = QrCode::new(text.as_bytes()).ok()?;
    let side = code.width() as u32;
    let quiet = 2u32;
    let total = side + quiet * 2;
    let mut rgb = vec![255u8; (total * total * 3) as usize];
    for y in 0..side {
        for x in 0..side {
            if code[(x as usize, y as usize)] == qrcode::Color::Dark {
                let idx = (((y + quiet) * total + (x + quiet)) * 3) as usize;
                rgb[idx] = 0;
                rgb[idx + 1] = 0;
                rgb[idx + 2] = 0;
            }
        }
    }
    Some((rgb, total))
}

// ---------- Unix Control Socket Client (/run/pi-dav.sock) ----------

fn sock_path() -> String {
    env::var("PI_DAV_SOCK").unwrap_or_else(|_| "/run/pi-dav.sock".into())
}

#[cfg(unix)]
pub fn sock_cmd(cmd: &str) -> Result<String, String> {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixStream;
    let mut stream = UnixStream::connect(sock_path())
        .map_err(|_| "pi-dav share socket offline".to_string())?;
    stream
        .write_all(format!("{cmd}\n").as_bytes())
        .map_err(|e| format!("Send error: {e}"))?;
    let mut reader = BufReader::new(stream);
    let mut resp = String::new();
    reader
        .read_line(&mut resp)
        .map_err(|e| format!("Read error: {e}"))?;
    let trimmed = resp.trim().to_string();
    if let Some(rest) = trimmed.strip_prefix("OK\t") {
        Ok(rest.to_string())
    } else if let Some(err) = trimmed.strip_prefix("ERR\t") {
        Err(err.to_string())
    } else {
        Err("Invalid response".into())
    }
}

#[cfg(not(unix))]
pub fn sock_cmd(_cmd: &str) -> Result<String, String> {
    Err("Unix socket unavailable".into())
}

pub fn create_share(path: &Path, ttl_secs: u64, one_shot: bool) -> Result<String, String> {
    let max_dl = if one_shot { "1" } else { "0" };
    let resp = sock_cmd(&format!("CREATE_SHARE\t{ttl_secs}\t{max_dl}\t{}", path.display()))?;
    Ok(resp.split('\t').next().unwrap_or("").to_string())
}

pub fn create_drop(dir: &Path, ttl_secs: u64) -> Result<String, String> {
    let resp = sock_cmd(&format!("CREATE_DROP\t{ttl_secs}\t{}", dir.display()))?;
    Ok(resp.split('\t').next().unwrap_or("").to_string())
}

pub fn list_active_shares() -> Vec<ActiveShare> {
    let Ok(raw) = sock_cmd("LIST") else {
        return Vec::new();
    };
    if raw.is_empty() {
        return Vec::new();
    }
    raw.split(';')
        .filter_map(|row| {
            let mut cols = row.splitn(5, '|');
            Some(ActiveShare {
                token: cols.next()?.to_string(),
                kind: cols.next()?.to_string(),
                rem_secs: cols.next()?.parse().ok()?,
                count: cols.next()?.parse().ok()?,
                name: cols.next()?.to_string(),
            })
        })
        .collect()
}

pub fn revoke_share(token: &str) -> Result<(), String> {
    let _ = sock_cmd(&format!("REVOKE\t{token}"))?;
    Ok(())
}

pub fn revoke_all_shares() -> Result<(), String> {
    let _ = sock_cmd("REVOKE_ALL")?;
    Ok(())
}

// ---------- Proc Helpers ----------

fn read_disk_sectors(disk_name: &str) -> (u64, u64) {
    let raw = fs::read_to_string("/proc/diskstats").unwrap_or_default();
    for line in raw.lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() >= 10 && cols[2] == disk_name {
            let r = cols[5].parse::<u64>().unwrap_or(0);
            let w = cols[9].parse::<u64>().unwrap_or(0);
            return (r, w);
        }
    }
    (0, 0)
}

fn read_net_bytes(iface: &str) -> (u64, u64) {
    let raw = fs::read_to_string("/proc/net/dev").unwrap_or_default();
    for line in raw.lines() {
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

fn read_cpu_jiffies() -> (u64, u64) {
    let raw = fs::read_to_string("/proc/stat").unwrap_or_default();
    if let Some(line) = raw.lines().next() {
        let vals: Vec<u64> = line
            .split_whitespace()
            .skip(1)
            .filter_map(|v| v.parse().ok())
            .collect();
        if vals.len() >= 4 {
            let tot: u64 = vals.iter().sum();
            let idle = vals[3] + vals.get(4).copied().unwrap_or(0);
            return (tot, idle);
        }
    }
    (0, 0)
}
