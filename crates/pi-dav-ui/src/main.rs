mod probe;

use probe::{FileEntry, SpeedTracker};
use slint::{Image, ModelRc, Rgb8Pixel, SharedPixelBuffer, Timer, TimerMode, VecModel};
use std::{
    cell::RefCell,
    env,
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant},
};

slint::include_modules!();

const PAGE_SIZE: usize = 4;

struct AppCtx {
    dav_port: u16,
    dav_root: PathBuf,
    hdd_dev: String,
    disk_name: String,
    fb_blank_path: String,
    blank_timeout: Duration,
    last_activity: Instant,
    blanked: bool,
    cur_iface: String,
    cur_dir: PathBuf,
    cur_entries: Vec<FileEntry>,
    cur_page: usize,
    shutdown_armed_at: Option<Instant>,
    reboot_armed_at: Option<Instant>,
    eject_armed_at: Option<Instant>,
    toast_until: Option<Instant>,
    tracker: SpeedTracker,
}

fn show_toast(ui: &DashboardWindow, ctx: &mut AppCtx, msg: &str) {
    ui.set_toast_text(msg.into());
    ctx.toast_until = Some(Instant::now() + Duration::from_millis(1600));
}

fn render_files_page(ui: &DashboardWindow, ctx: &mut AppCtx) {
    let total_pages = (ctx.cur_entries.len().max(1) + PAGE_SIZE - 1) / PAGE_SIZE;
    if ctx.cur_page >= total_pages {
        ctx.cur_page = total_pages - 1;
    }
    let start = ctx.cur_page * PAGE_SIZE;
    let slice = &ctx.cur_entries[start..(start + PAGE_SIZE).min(ctx.cur_entries.len())];

    let rows: Vec<FileRowData> = slice
        .iter()
        .map(|e| FileRowData {
            name: e.name.clone().into(),
            size: e.size.clone().into(),
            is_dir: e.is_dir,
        })
        .collect();

    ui.set_file_path(ctx.cur_dir.to_string_lossy().to_string().into());
    ui.set_file_page_info(format!("Page {}/{}", ctx.cur_page + 1, total_pages).into());
    ui.set_file_rows(ModelRc::new(VecModel::from(rows)));
}

fn load_dir(ui: &DashboardWindow, ctx: &mut AppCtx, dir: PathBuf) {
    ctx.cur_dir = dir;
    ctx.cur_page = 0;
    ctx.cur_entries = probe::list_directory(&ctx.cur_dir);
    render_files_page(ui, ctx);
}

fn refresh_wifi(ui: &DashboardWindow, ctx: &AppCtx) {
    let nets = probe::scan_wifi(&ctx.cur_iface);
    let rows: Vec<WifiRowData> = nets
        .into_iter()
        .map(|n| WifiRowData {
            ssid: n.ssid.into(),
            meta: n.meta.into(),
        })
        .collect();
    ui.set_wifi_rows(ModelRc::new(VecModel::from(rows)));
    let (ssid, sig) = probe::get_wifi_ssid_and_signal(&ctx.cur_iface);
    ui.set_wifi_current_ssid(ssid.into());
    ui.set_wifi_current_sig(sig.into());
}

fn refresh_status(ui: &DashboardWindow, ctx: &mut AppCtx) {
    let running = probe::is_service_active("pi-dav");
    ui.set_service_running(running);
    ui.set_low_power(probe::is_low_power());

    match probe::get_ipv4_and_iface() {
        Some((ip, iface)) => {
            ctx.cur_iface = iface.clone();
            let (ssid, sig) = probe::get_wifi_ssid_and_signal(&iface);
            let url = format!("http://{ip}:{}/", ctx.dav_port);
            ui.set_dav_url(url.into());
            ui.set_net_online(true);
            let badge = if ssid != "—" && ssid != "Disconnected" {
                format!("{ssid} · {iface}")
            } else {
                iface.clone()
            };
            ui.set_iface_badge(badge.into());
            ui.set_wifi_current_ssid(ssid.into());
            ui.set_wifi_current_sig(sig.into());
            ui.set_det_powersave(probe::get_wifi_powersave(&iface).into());
        }
        None => {
            ui.set_dav_url("No active IPv4 address".into());
            ui.set_net_online(false);
            ui.set_iface_badge("OFFLINE".into());
            ui.set_det_powersave("—".into());
        }
    }

    let disk = probe::probe_hdd(&ctx.hdd_dev);
    ui.set_hdd_ok(disk.ok);
    ui.set_hdd_badge(disk.badge.into());
    ui.set_hdd_main(disk.main.into());
    ui.set_hdd_sub(disk.sub.into());
    ui.set_hdd_ratio(disk.ratio);
    ui.set_det_hdd(disk.detail.into());

    let speeds = ctx.tracker.sample(&ctx.disk_name, &ctx.cur_iface);
    ui.set_hdd_read(speeds.hdd_read.into());
    ui.set_hdd_write(speeds.hdd_write.into());
    ui.set_net_speed(speeds.net_speed.into());
    ui.set_cpu_load(speeds.cpu_load.into());

    ui.set_cpu_temp(probe::get_cpu_temp().into());
    ui.set_ram_used(probe::get_ram_usage().into());
    ui.set_uptime_text(probe::get_uptime().into());

    ui.set_det_service(
        if running {
            format!("active · port {}", ctx.dav_port)
        } else {
            "inactive · stopped".into()
        }
        .into(),
    );
    ui.set_det_root(ctx.dav_root.to_string_lossy().to_string().into());
    ui.set_det_gw(probe::get_default_gateway().into());

    // Auto-clear expired 2-tap confirm states & toast
    let now = Instant::now();
    if let Some(t) = ctx.shutdown_armed_at {
        if now.duration_since(t) >= Duration::from_secs(5) {
            ctx.shutdown_armed_at = None;
            ui.set_shutdown_armed(false);
        }
    }
    if let Some(t) = ctx.reboot_armed_at {
        if now.duration_since(t) >= Duration::from_secs(5) {
            ctx.reboot_armed_at = None;
            ui.set_reboot_armed(false);
        }
    }
    if let Some(t) = ctx.eject_armed_at {
        if now.duration_since(t) >= Duration::from_secs(5) {
            ctx.eject_armed_at = None;
            ui.set_eject_armed(false);
        }
    }
    if let Some(until) = ctx.toast_until {
        if now >= until {
            ctx.toast_until = None;
            ui.set_toast_text("".into());
        }
    }

    // Idle screen auto-blanking
    if !ctx.blank_timeout.is_zero()
        && !ctx.blanked
        && now.duration_since(ctx.last_activity) >= ctx.blank_timeout
    {
        ctx.blanked = true;
        ui.set_screen_blanked(true);
        probe::set_fb_blank(&ctx.fb_blank_path, true);
    }
}

fn main() -> Result<(), slint::PlatformError> {
    let cfg = probe::load_dav_config();
    let hdd_dev = env::var("PI_DAV_UI_HDD_DEV").unwrap_or_else(|_| "/dev/sda2".into());
    let disk_name = hdd_dev
        .trim_start_matches("/dev/")
        .trim_end_matches(|c: char| c.is_ascii_digit())
        .to_string();
    let fb_blank_path =
        env::var("PI_DAV_UI_FB_BLANK").unwrap_or_else(|_| "/sys/class/graphics/fb1/blank".into());
    let blank_secs: u64 = env::var("PI_DAV_UI_BLANK_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(180);

    // Ensure SPI panel is unblanked on start
    probe::set_fb_blank(&fb_blank_path, false);

    let ui = DashboardWindow::new()?;
    let ctx = Rc::new(RefCell::new(AppCtx {
        dav_port: cfg.port,
        dav_root: cfg.root.clone(),
        hdd_dev,
        disk_name: disk_name.clone(),
        fb_blank_path,
        blank_timeout: Duration::from_secs(blank_secs),
        last_activity: Instant::now(),
        blanked: false,
        cur_iface: "wlan0".into(),
        cur_dir: cfg.root.clone(),
        cur_entries: Vec::new(),
        cur_page: 0,
        shutdown_armed_at: None,
        reboot_armed_at: None,
        eject_armed_at: None,
        toast_until: None,
        tracker: SpeedTracker::new(&disk_name, "wlan0"),
    }));

    // Initial load
    {
        let mut c = ctx.borrow_mut();
        refresh_status(&ui, &mut c);
        load_dir(&ui, &mut c, cfg.root);
    }

    // Wake / reset idle timer on every tap
    {
        let ui_w = ui.as_weak();
        let ctx_c = ctx.clone();
        ui.on_user_activity(move || {
            let mut c = ctx_c.borrow_mut();
            c.last_activity = Instant::now();
            if c.blanked {
                c.blanked = false;
                probe::set_fb_blank(&c.fb_blank_path, false);
                if let Some(u) = ui_w.upgrade() {
                    u.set_screen_blanked(false);
                }
            }
        });
    }

    // Tab switching
    {
        let ui_w = ui.as_weak();
        let ctx_c = ctx.clone();
        ui.on_switch_tab(move |tab| {
            let Some(u) = ui_w.upgrade() else { return };
            let mut c = ctx_c.borrow_mut();
            c.shutdown_armed_at = None;
            c.reboot_armed_at = None;
            c.eject_armed_at = None;
            u.set_shutdown_armed(false);
            u.set_reboot_armed(false);
            u.set_eject_armed(false);
            u.set_active_tab(tab);
            if tab == 1 {
                let d = c.cur_dir.clone();
                load_dir(&u, &mut c, d);
            } else if tab == 2 {
                refresh_wifi(&u, &c);
            }
        });
    }

    // Service Start/Stop
    {
        let ui_w = ui.as_weak();
        let ctx_c = ctx.clone();
        ui.on_toggle_service(move || {
            let Some(u) = ui_w.upgrade() else { return };
            let running = probe::is_service_active("pi-dav");
            let action = if running { "stop" } else { "start" };
            let mut c = ctx_c.borrow_mut();
            match probe::systemctl_action(action, "pi-dav") {
                Ok(_) => show_toast(&u, &mut c, if running { "Stopped pi-dav" } else { "Started pi-dav" }),
                Err(e) => show_toast(&u, &mut c, &e),
            }
            refresh_status(&u, &mut c);
        });
    }

    // Service Restart
    {
        let ui_w = ui.as_weak();
        let ctx_c = ctx.clone();
        ui.on_restart_service(move || {
            let Some(u) = ui_w.upgrade() else { return };
            let mut c = ctx_c.borrow_mut();
            match probe::systemctl_action("restart", "pi-dav") {
                Ok(_) => show_toast(&u, &mut c, "Restarted pi-dav"),
                Err(e) => show_toast(&u, &mut c, &e),
            }
            refresh_status(&u, &mut c);
        });
    }

    // Manual Refresh
    {
        let ui_w = ui.as_weak();
        let ctx_c = ctx.clone();
        ui.on_refresh_now(move || {
            let Some(u) = ui_w.upgrade() else { return };
            let mut c = ctx_c.borrow_mut();
            refresh_status(&u, &mut c);
            show_toast(&u, &mut c, "Refreshed");
        });
    }

    // QR Code overlay
    {
        let ui_w = ui.as_weak();
        let ctx_c = ctx.clone();
        ui.on_open_qr(move || {
            let Some(u) = ui_w.upgrade() else { return };
            let url = u.get_dav_url().to_string();
            if !u.get_net_online() {
                let mut c = ctx_c.borrow_mut();
                show_toast(&u, &mut c, "No active IP for QR");
                return;
            }
            if let Some((rgb, side)) = probe::generate_qr_rgb(&url) {
                let buf = SharedPixelBuffer::<Rgb8Pixel>::clone_from_slice(&rgb, side, side);
                u.set_qr_image(Image::from_rgb8(buf));
                u.set_show_qr(true);
            }
        });
    }

    // Logs overlay
    {
        let ui_w = ui.as_weak();
        ui.on_open_logs(move || {
            let Some(u) = ui_w.upgrade() else { return };
            u.set_logs_text(probe::get_recent_logs().into());
            u.set_show_logs(true);
        });
    }
    {
        let ui_w = ui.as_weak();
        ui.on_refresh_logs(move || {
            let Some(u) = ui_w.upgrade() else { return };
            u.set_logs_text(probe::get_recent_logs().into());
        });
    }

    // File manager navigation
    {
        let ui_w = ui.as_weak();
        let ctx_c = ctx.clone();
        ui.on_file_tap(move |idx| {
            let Some(u) = ui_w.upgrade() else { return };
            let mut c = ctx_c.borrow_mut();
            let abs = c.cur_page * PAGE_SIZE + (idx as usize);
            if let Some(entry) = c.cur_entries.get(abs).cloned() {
                if entry.is_dir {
                    load_dir(&u, &mut c, entry.path);
                } else {
                    show_toast(&u, &mut c, &format!("{} ({})", entry.name, entry.size));
                }
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        let ctx_c = ctx.clone();
        ui.on_file_up(move || {
            let Some(u) = ui_w.upgrade() else { return };
            let mut c = ctx_c.borrow_mut();
            if let Some(parent) = c.cur_dir.parent().map(|p| p.to_path_buf()) {
                if parent.starts_with(&c.dav_root) || c.cur_dir != c.dav_root {
                    load_dir(&u, &mut c, parent);
                }
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        let ctx_c = ctx.clone();
        ui.on_file_prev(move || {
            let Some(u) = ui_w.upgrade() else { return };
            let mut c = ctx_c.borrow_mut();
            if c.cur_page > 0 {
                c.cur_page -= 1;
                render_files_page(&u, &mut c);
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        let ctx_c = ctx.clone();
        ui.on_file_next(move || {
            let Some(u) = ui_w.upgrade() else { return };
            let mut c = ctx_c.borrow_mut();
            let total_pages = (c.cur_entries.len().max(1) + PAGE_SIZE - 1) / PAGE_SIZE;
            if c.cur_page + 1 < total_pages {
                c.cur_page += 1;
                render_files_page(&u, &mut c);
            }
        });
    }

    // Wi-Fi controls + mini keyboard
    {
        let ui_w = ui.as_weak();
        let ctx_c = ctx.clone();
        ui.on_wifi_scan(move || {
            let Some(u) = ui_w.upgrade() else { return };
            let mut c = ctx_c.borrow_mut();
            refresh_wifi(&u, &c);
            show_toast(&u, &mut c, "Wi-Fi scan complete");
        });
    }
    {
        let ui_w = ui.as_weak();
        let ctx_c = ctx.clone();
        ui.on_wifi_powersave_off(move || {
            let Some(u) = ui_w.upgrade() else { return };
            let mut c = ctx_c.borrow_mut();
            let iface = c.cur_iface.clone();
            match probe::disable_wifi_powersave(&iface) {
                Ok(_) => show_toast(&u, &mut c, "Wi-Fi power_save off"),
                Err(e) => show_toast(&u, &mut c, &e),
            }
            refresh_status(&u, &mut c);
        });
    }
    {
        let ui_w = ui.as_weak();
        ui.on_wifi_select(move |ssid| {
            let Some(u) = ui_w.upgrade() else { return };
            u.set_kb_ssid(ssid);
            u.set_kb_value("".into());
            u.set_kb_masked(true);
            u.set_kb_shift(false);
            u.set_kb_symbols(false);
            u.set_show_keyboard(true);
        });
    }
    {
        let ui_w = ui.as_weak();
        let ctx_c = ctx.clone();
        ui.on_kb_connect(move |ssid, value| {
            let Some(u) = ui_w.upgrade() else { return };
            // Internal sentinel from Backspace key
            if ssid == "__BS__" {
                let mut s = value.to_string();
                s.pop();
                u.set_kb_value(s.into());
                return;
            }
            u.set_show_keyboard(false);
            let mut c = ctx_c.borrow_mut();
            let iface = c.cur_iface.clone();
            match probe::connect_wifi(&iface, &ssid, &value) {
                Ok(_) => show_toast(&u, &mut c, &format!("Connecting to {ssid}...")),
                Err(e) => show_toast(&u, &mut c, &e),
            }
        });
    }

    // HDD Rescan & Safe Eject
    {
        let ui_w = ui.as_weak();
        let ctx_c = ctx.clone();
        ui.on_rescan_hdd(move || {
            let Some(u) = ui_w.upgrade() else { return };
            let mut c = ctx_c.borrow_mut();
            refresh_status(&u, &mut c);
            show_toast(&u, &mut c, "HDD rescanned");
        });
    }
    {
        let ui_w = ui.as_weak();
        let ctx_c = ctx.clone();
        ui.on_eject_hdd(move || {
            let Some(u) = ui_w.upgrade() else { return };
            let mut c = ctx_c.borrow_mut();
            if c.eject_armed_at.is_none() {
                c.eject_armed_at = Some(Instant::now());
                u.set_eject_armed(true);
            } else {
                c.eject_armed_at = None;
                u.set_eject_armed(false);
                let dev = c.hdd_dev.clone();
                match probe::safe_eject_hdd(&dev) {
                    Ok(msg) => show_toast(&u, &mut c, &msg),
                    Err(e) => show_toast(&u, &mut c, &e),
                }
                refresh_status(&u, &mut c);
            }
        });
    }

    // 2-tap confirm Reboot & Shutdown
    {
        let ui_w = ui.as_weak();
        let ctx_c = ctx.clone();
        ui.on_tap_reboot(move || {
            let Some(u) = ui_w.upgrade() else { return };
            let mut c = ctx_c.borrow_mut();
            if c.reboot_armed_at.is_none() {
                c.reboot_armed_at = Some(Instant::now());
                u.set_reboot_armed(true);
            } else {
                c.reboot_armed_at = None;
                u.set_reboot_armed(false);
                show_toast(&u, &mut c, "Rebooting...");
                probe::power_action("reboot");
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        let ctx_c = ctx.clone();
        ui.on_tap_shutdown(move || {
            let Some(u) = ui_w.upgrade() else { return };
            let mut c = ctx_c.borrow_mut();
            if c.shutdown_armed_at.is_none() {
                c.shutdown_armed_at = Some(Instant::now());
                u.set_shutdown_armed(true);
            } else {
                c.shutdown_armed_at = None;
                u.set_shutdown_armed(false);
                show_toast(&u, &mut c, "Shutting down...");
                probe::power_action("poweroff");
            }
        });
    }

    // 2-second polling timer
    let timer = Timer::default();
    let ui_w = ui.as_weak();
    let ctx_c = ctx.clone();
    timer.start(TimerMode::Repeated, Duration::from_secs(2), move || {
        if let Some(u) = ui_w.upgrade() {
            let mut c = ctx_c.borrow_mut();
            refresh_status(&u, &mut c);
        }
    });

    ui.run()
}
