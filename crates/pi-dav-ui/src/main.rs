mod probe;

use probe::{FileEntry, SpeedTracker, UiSettings};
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
const TEXT_LINES_PER_PAGE: usize = 12;

struct AppCtx {
    dav_port: u16,
    dav_root: PathBuf,
    hdd_dev: String,
    disk_name: String,
    fb_blank_path: String,
    settings: UiSettings,
    last_activity: Instant,
    blanked: bool,
    cur_ip: Option<String>,
    cur_tailscale: Option<String>,
    use_tailscale_qr: bool,
    cur_iface: String,
    cur_dir: PathBuf,
    cur_entries: Vec<FileEntry>,
    cur_page: usize,
    sort_mode: u8, // 0=Name, 1=Size, 2=New
    pv_item: Option<FileEntry>,
    pv_lines: Vec<String>,
    pv_page: usize,
    pv_wrap: bool,
    active_share_token: Option<String>,
    active_share_path: Option<PathBuf>,
    active_share_is_drop: bool,
    active_share_exp_at: Option<Instant>,
    shutdown_armed_at: Option<Instant>,
    reboot_armed_at: Option<Instant>,
    eject_armed_at: Option<Instant>,
    toast_until: Option<Instant>,
    health_check_counter: u32,
    tracker: SpeedTracker,
}

fn show_toast(ui: &DashboardWindow, ctx: &mut AppCtx, msg: &str) {
    ui.set_toast_text(msg.into());
    ctx.toast_until = Some(Instant::now() + Duration::from_millis(1800));
}

fn apply_settings_to_ui(ui: &DashboardWindow, s: &UiSettings) {
    ui.set_light_mode(s.light_mode);
    ui.set_show_hidden(s.show_hidden);
    ui.set_sleep_secs(s.sleep_secs as i32);
    ui.set_default_exp_secs(s.default_exp_secs as i32);
    ui.set_default_one_shot(s.default_one_shot);
    ui.set_brightness_pct(s.brightness_pct as i32);
    let dim = ((100u8.saturating_sub(s.brightness_pct)) as f32) / 100.0;
    ui.set_dim_opacity(dim.clamp(0.0, 0.55));
}

fn sort_label(mode: u8) -> &'static str {
    match mode {
        1 => "Size",
        2 => "New",
        _ => "Name",
    }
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
            kind: e.kind.clone().into(),
            is_dir: e.is_dir,
        })
        .collect();

    ui.set_file_path(ctx.cur_dir.to_string_lossy().to_string().into());
    ui.set_sort_label(sort_label(ctx.sort_mode).into());
    ui.set_file_page_info(format!("Page {}/{}", ctx.cur_page + 1, total_pages).into());
    ui.set_file_rows(ModelRc::new(VecModel::from(rows)));
}

fn load_dir(ui: &DashboardWindow, ctx: &mut AppCtx, dir: PathBuf) {
    ctx.cur_dir = dir;
    ctx.cur_page = 0;
    ctx.cur_entries = probe::list_directory_sorted(&ctx.cur_dir, ctx.settings.show_hidden, ctx.sort_mode);
    render_files_page(ui, ctx);
}

fn render_text_preview(ui: &DashboardWindow, ctx: &mut AppCtx) {
    let total_pages = (ctx.pv_lines.len().max(1) + TEXT_LINES_PER_PAGE - 1) / TEXT_LINES_PER_PAGE;
    if ctx.pv_page >= total_pages {
        ctx.pv_page = total_pages - 1;
    }
    let start = ctx.pv_page * TEXT_LINES_PER_PAGE;
    let end = (start + TEXT_LINES_PER_PAGE).min(ctx.pv_lines.len());
    let body = ctx.pv_lines[start..end]
        .iter()
        .enumerate()
        .map(|(i, l)| format!("{:>3}  {l}", start + i + 1))
        .collect::<Vec<_>>()
        .join("\n");
    ui.set_pv_body_text(body.into());
    ui.set_pv_wrap(ctx.pv_wrap);
    ui.set_pv_page_info(format!("Page {}/{}", ctx.pv_page + 1, total_pages).into());
}

fn open_file_preview(ui: &DashboardWindow, ctx: &mut AppCtx, entry: FileEntry) {
    ui.set_pv_title(entry.name.clone().into());
    ui.set_pv_kind(entry.kind.clone().into());
    ctx.pv_item = Some(entry.clone());

    match entry.kind.as_str() {
        "text" | "code" | "config" => {
            ctx.pv_lines = probe::read_text_preview(&entry.path);
            ctx.pv_page = 0;
            ctx.pv_wrap = true;
            ui.set_pv_mode("text".into());
            render_text_preview(ui, ctx);
        }
        "image" => match probe::load_image_preview(&entry.path, 460, 236) {
            Ok((rgb, w, h, info)) => {
                let buf = SharedPixelBuffer::<Rgb8Pixel>::clone_from_slice(&rgb, w, h);
                ui.set_pv_image(Image::from_rgb8(buf));
                ui.set_pv_meta_1(info.into());
                ui.set_pv_mode("image".into());
            }
            Err(err) => {
                ui.set_pv_meta_1(err.into());
                ui.set_pv_mode("info".into());
            }
        },
        "video" => {
            let meta = probe::probe_video_meta(&entry.path);
            ui.set_pv_meta_1(meta.resolution.into());
            ui.set_pv_meta_2(meta.duration.into());
            ui.set_pv_meta_3(meta.codec.into());
            ui.set_pv_meta_4(meta.size.into());
            ui.set_pv_mode("video".into());
        }
        _ => {
            ui.set_pv_meta_1(format!("{} · {}", entry.kind.to_uppercase(), entry.size).into());
            ui.set_pv_mode("info".into());
        }
    }
    ui.set_show_preview(true);
}

fn format_mmss(secs: u64) -> String {
    format!("{:02}:{:02}", secs / 60, secs % 60)
}

fn start_share_or_drop(
    ui: &DashboardWindow,
    ctx: &mut AppCtx,
    target_path: PathBuf,
    is_drop: bool,
    ttl_secs: u64,
    one_shot: bool,
) {
    let Some(host_ip) = ctx
        .use_tailscale_qr
        .then(|| ctx.cur_tailscale.clone())
        .flatten()
        .or_else(|| ctx.cur_ip.clone())
    else {
        show_toast(ui, ctx, "No active IP for share link");
        return;
    };

    let result = if is_drop {
        probe::create_drop(&target_path, ttl_secs)
    } else {
        probe::create_share(&target_path, ttl_secs, one_shot)
    };

    match result {
        Ok(token) => {
            let url = if is_drop {
                format!("http://{host_ip}:{}/u/{token}", ctx.dav_port)
            } else {
                format!("http://{host_ip}:{}/s/{token}", ctx.dav_port)
            };
            let name = target_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("item")
                .to_string();
            let sub = if is_drop {
                "Upload drop link · Phone -> Pi".to_string()
            } else if target_path.is_dir() {
                "Streams folder as .zip (Store)".to_string()
            } else if one_shot {
                "Single-use download link".to_string()
            } else {
                "Direct HTTP download · No login".to_string()
            };

            if let Some((rgb, side)) = probe::generate_qr_rgb(&url) {
                let buf = SharedPixelBuffer::<Rgb8Pixel>::clone_from_slice(&rgb, side, side);
                ui.set_share_qr_image(Image::from_rgb8(buf));
            }
            ctx.active_share_token = Some(token.clone());
            ctx.active_share_path = Some(target_path);
            ctx.active_share_is_drop = is_drop;
            ctx.active_share_exp_at = Some(Instant::now() + Duration::from_secs(ttl_secs));

            ui.set_share_title(if is_drop { "Quick Drop" } else { "Quick Share" }.into());
            ui.set_share_name(name.into());
            ui.set_share_sub(sub.into());
            ui.set_share_url(url.into());
            ui.set_share_token(token.into());
            ui.set_share_is_drop(is_drop);
            ui.set_share_timer(format!("{} left", format_mmss(ttl_secs)).into());
            ui.set_show_share(true);
            refresh_active_shares(ui);
        }
        Err(err) => show_toast(ui, ctx, &err),
    }
}

fn refresh_active_shares(ui: &DashboardWindow) {
    let list = probe::list_active_shares();
    ui.set_active_share_count(list.len() as i32);
    let rows: Vec<ShareRowData> = list
        .into_iter()
        .map(|s| ShareRowData {
            token: s.token.into(),
            name: s.name.into(),
            meta: format!("{} · {} · {} hits", s.kind.to_uppercase(), format_mmss(s.rem_secs), s.count).into(),
            kind: s.kind.into(),
        })
        .collect();
    ui.set_active_shares(ModelRc::new(VecModel::from(rows)));
}

fn refresh_wifi(ui: &DashboardWindow, ctx: &AppCtx) {
    let nets = probe::scan_wifi(&ctx.cur_iface);
    let rows: Vec<WifiRowData> = nets
        .into_iter()
        .map(|n| WifiRowData {
            ssid: n.ssid.into(),
            meta: n.meta.into(),
            connected: n.connected,
        })
        .collect();
    ui.set_wifi_rows(ModelRc::new(VecModel::from(rows)));
    let (ssid, sig) = probe::get_wifi_ssid_and_signal(&ctx.cur_iface);
    ui.set_wifi_current_ssid(ssid.into());
    ui.set_wifi_current_sig(sig.into());
    ui.set_wifi_powersave_off(probe::get_wifi_powersave(&ctx.cur_iface) == "off");
}

fn refresh_status(ui: &DashboardWindow, ctx: &mut AppCtx) {
    let running = probe::is_service_active("pi-dav");
    ui.set_service_running(running);
    ui.set_low_power(probe::is_low_power());

    ctx.cur_tailscale = probe::get_tailscale_ip();
    ui.set_tailscale_ip(ctx.cur_tailscale.clone().unwrap_or_default().into());

    match probe::get_ipv4_and_iface() {
        Some((ip, iface)) => {
            ctx.cur_ip = Some(ip.clone());
            ctx.cur_iface = iface.clone();
            let shown_ip = if ctx.use_tailscale_qr {
                ctx.cur_tailscale.clone().unwrap_or(ip)
            } else {
                ip
            };
            ui.set_dav_url(format!("http://{shown_ip}:{}/", ctx.dav_port).into());
            ui.set_net_online(true);
            ui.set_iface_badge(iface.clone().into());
            ui.set_clock_text(iface.into());
            ui.set_wifi_powersave_off(probe::get_wifi_powersave(&ctx.cur_iface) == "off");
        }
        None => {
            ctx.cur_ip = None;
            ui.set_dav_url("No active IPv4 address".into());
            ui.set_net_online(false);
            ui.set_iface_badge("OFFLINE".into());
            ui.set_clock_text("OFFLINE".into());
        }
    }

    let disk = probe::probe_hdd(&ctx.hdd_dev);
    ui.set_hdd_ok(disk.ok);
    ui.set_hdd_badge(disk.badge.into());
    ui.set_hdd_main(disk.main.into());
    ui.set_hdd_sub(disk.sub.into());
    ui.set_hdd_ratio(disk.ratio);
    ui.set_hdd_is_root(disk.mount_point.as_deref() == Some("/"));

    let speeds = ctx.tracker.sample(&ctx.disk_name, &ctx.cur_iface);
    ui.set_hdd_read(speeds.hdd_read.into());
    ui.set_hdd_write(speeds.hdd_write.into());
    ui.set_net_speed(speeds.net_speed.into());
    ui.set_cpu_load(speeds.cpu_load.into());

    ui.set_cpu_temp(probe::get_cpu_temp().into());
    ui.set_ram_used(probe::get_ram_usage().into());
    ui.set_uptime_text(probe::get_uptime().into());

    // Periodic kernel storage health check (every ~30s)
    ctx.health_check_counter = ctx.health_check_counter.wrapping_add(1);
    if ctx.health_check_counter == 1 || ctx.health_check_counter % 15 == 0 {
        ui.set_storage_warn(probe::check_storage_health().unwrap_or_default().into());
    }

    // Update live share countdown
    if let Some(exp) = ctx.active_share_exp_at {
        let now = Instant::now();
        if now >= exp {
            ui.set_share_timer("Expired".into());
        } else {
            let secs = exp.duration_since(now).as_secs();
            ui.set_share_timer(format!("{} left", format_mmss(secs)).into());
        }
    }

    // Refresh active share badge count
    if ctx.health_check_counter % 3 == 1 {
        refresh_active_shares(ui);
    }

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

    // Idle display sleep
    if ctx.settings.sleep_secs > 0
        && !ctx.blanked
        && now.duration_since(ctx.last_activity) >= Duration::from_secs(ctx.settings.sleep_secs)
    {
        ctx.blanked = true;
        ui.set_screen_blanked(true);
        probe::set_fb_blank(&ctx.fb_blank_path, true);
    }
}

fn main() -> Result<(), slint::PlatformError> {
    let cfg = probe::load_dav_config();
    let mut settings = probe::load_settings();
    if let Ok(raw) = env::var("PI_DAV_UI_BLANK_SECS") {
        if let Ok(n) = raw.parse::<u64>() {
            if !std::path::Path::new("/etc/pi-dav-ui.conf").exists() {
                settings.sleep_secs = n;
            }
        }
    }

    let hdd_dev = env::var("PI_DAV_UI_HDD_DEV").unwrap_or_else(|_| "/dev/sda2".into());
    let disk_name = hdd_dev
        .trim_start_matches("/dev/")
        .trim_end_matches(|c: char| c.is_ascii_digit())
        .to_string();
    let fb_blank_path =
        env::var("PI_DAV_UI_FB_BLANK").unwrap_or_else(|_| "/sys/class/graphics/fb1/blank".into());

    probe::set_fb_blank(&fb_blank_path, false);

    let ui = DashboardWindow::new()?;
    apply_settings_to_ui(&ui, &settings);

    let ctx = Rc::new(RefCell::new(AppCtx {
        dav_port: cfg.port,
        dav_root: cfg.root.clone(),
        hdd_dev,
        disk_name: disk_name.clone(),
        fb_blank_path,
        settings,
        last_activity: Instant::now(),
        blanked: false,
        cur_ip: None,
        cur_tailscale: None,
        use_tailscale_qr: false,
        cur_iface: "wlan0".into(),
        cur_dir: cfg.root.clone(),
        cur_entries: Vec::new(),
        cur_page: 0,
        sort_mode: 0,
        pv_item: None,
        pv_lines: Vec::new(),
        pv_page: 0,
        pv_wrap: true,
        active_share_token: None,
        active_share_path: None,
        active_share_is_drop: false,
        active_share_exp_at: None,
        shutdown_armed_at: None,
        reboot_armed_at: None,
        eject_armed_at: None,
        toast_until: None,
        health_check_counter: 0,
        tracker: SpeedTracker::new(&disk_name, "wlan0"),
    }));

    {
        let mut c = ctx.borrow_mut();
        refresh_status(&ui, &mut c);
        load_dir(&ui, &mut c, cfg.root);
    }

    // Wake / reset idle timer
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
            } else if tab == 3 {
                refresh_active_shares(&u);
            }
        });
    }

    // WebDAV service toggle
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

    // WebDAV QR overlay + LAN/Tailscale toggle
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
    {
        let ui_w = ui.as_weak();
        let ctx_c = ctx.clone();
        ui.on_toggle_qr_source(move || {
            let Some(u) = ui_w.upgrade() else { return };
            let mut c = ctx_c.borrow_mut();
            c.use_tailscale_qr = !c.use_tailscale_qr;
            u.set_use_tailscale_qr(c.use_tailscale_qr);
            refresh_status(&u, &mut c);
            let url = u.get_dav_url().to_string();
            if let Some((rgb, side)) = probe::generate_qr_rgb(&url) {
                let buf = SharedPixelBuffer::<Rgb8Pixel>::clone_from_slice(&rgb, side, side);
                u.set_qr_image(Image::from_rgb8(buf));
            }
        });
    }

    // Files browser + previews + sort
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
                    open_file_preview(&u, &mut c, entry);
                }
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        let ctx_c = ctx.clone();
        ui.on_file_share(move |idx| {
            let Some(u) = ui_w.upgrade() else { return };
            let mut c = ctx_c.borrow_mut();
            let abs = c.cur_page * PAGE_SIZE + (idx as usize);
            if let Some(entry) = c.cur_entries.get(abs).cloned() {
                let ttl = c.settings.default_exp_secs;
                let one_shot = c.settings.default_one_shot;
                start_share_or_drop(&u, &mut c, entry.path, false, ttl, one_shot);
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        let ctx_c = ctx.clone();
        ui.on_share_cur_folder(move || {
            let Some(u) = ui_w.upgrade() else { return };
            let mut c = ctx_c.borrow_mut();
            let dir = c.cur_dir.clone();
            let ttl = c.settings.default_exp_secs;
            let one_shot = c.settings.default_one_shot;
            start_share_or_drop(&u, &mut c, dir, false, ttl, one_shot);
        });
    }
    {
        let ui_w = ui.as_weak();
        let ctx_c = ctx.clone();
        ui.on_drop_cur_folder(move || {
            let Some(u) = ui_w.upgrade() else { return };
            let mut c = ctx_c.borrow_mut();
            let dir = c.cur_dir.clone();
            let ttl = c.settings.default_exp_secs;
            start_share_or_drop(&u, &mut c, dir, true, ttl, false);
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
    {
        let ui_w = ui.as_weak();
        let ctx_c = ctx.clone();
        ui.on_file_cycle_sort(move || {
            let Some(u) = ui_w.upgrade() else { return };
            let mut c = ctx_c.borrow_mut();
            c.sort_mode = (c.sort_mode + 1) % 3;
            let d = c.cur_dir.clone();
            load_dir(&u, &mut c, d);
            let msg = format!("Sort: {}", sort_label(c.sort_mode));
            show_toast(&u, &mut c, &msg);
        });
    }

    // Preview overlay controls
    {
        let ui_w = ui.as_weak();
        let ctx_c = ctx.clone();
        ui.on_pv_prev(move || {
            let Some(u) = ui_w.upgrade() else { return };
            let mut c = ctx_c.borrow_mut();
            if c.pv_page > 0 {
                c.pv_page -= 1;
                render_text_preview(&u, &mut c);
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        let ctx_c = ctx.clone();
        ui.on_pv_next(move || {
            let Some(u) = ui_w.upgrade() else { return };
            let mut c = ctx_c.borrow_mut();
            c.pv_page += 1;
            render_text_preview(&u, &mut c);
        });
    }
    {
        let ui_w = ui.as_weak();
        let ctx_c = ctx.clone();
        ui.on_pv_toggle_wrap(move || {
            let Some(u) = ui_w.upgrade() else { return };
            let mut c = ctx_c.borrow_mut();
            c.pv_wrap = !c.pv_wrap;
            render_text_preview(&u, &mut c);
        });
    }
    {
        let ui_w = ui.as_weak();
        let ctx_c = ctx.clone();
        ui.on_pv_share(move || {
            let Some(u) = ui_w.upgrade() else { return };
            let mut c = ctx_c.borrow_mut();
            if let Some(item) = c.pv_item.clone() {
                let ttl = c.settings.default_exp_secs;
                let one_shot = c.settings.default_one_shot;
                start_share_or_drop(&u, &mut c, item.path, false, ttl, one_shot);
            }
        });
    }

    // Quick Share & Active Shares callbacks
    {
        let ui_w = ui.as_weak();
        let ctx_c = ctx.clone();
        ui.on_share_set_expiry(move |secs, one_shot| {
            let Some(u) = ui_w.upgrade() else { return };
            let mut c = ctx_c.borrow_mut();
            if let Some(old_tok) = c.active_share_token.take() {
                let _ = probe::revoke_share(&old_tok);
            }
            if let Some(path) = c.active_share_path.clone() {
                let is_drop = c.active_share_is_drop;
                start_share_or_drop(&u, &mut c, path, is_drop, secs as u64, one_shot);
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        let ctx_c = ctx.clone();
        ui.on_share_revoke(move || {
            let Some(u) = ui_w.upgrade() else { return };
            let mut c = ctx_c.borrow_mut();
            if let Some(tok) = c.active_share_token.take() {
                let _ = probe::revoke_share(&tok);
            }
            c.active_share_exp_at = None;
            u.set_show_share(false);
            refresh_active_shares(&u);
            show_toast(&u, &mut c, "Share link revoked");
        });
    }
    {
        let ui_w = ui.as_weak();
        ui.on_open_active_shares(move || {
            let Some(u) = ui_w.upgrade() else { return };
            refresh_active_shares(&u);
            u.set_show_shares_list(true);
        });
    }
    {
        let ui_w = ui.as_weak();
        let ctx_c = ctx.clone();
        ui.on_revoke_share_token(move |tok| {
            let Some(u) = ui_w.upgrade() else { return };
            let mut c = ctx_c.borrow_mut();
            let _ = probe::revoke_share(&tok);
            refresh_active_shares(&u);
            show_toast(&u, &mut c, "Link revoked");
        });
    }
    {
        let ui_w = ui.as_weak();
        let ctx_c = ctx.clone();
        ui.on_revoke_all_shares(move || {
            let Some(u) = ui_w.upgrade() else { return };
            let mut c = ctx_c.borrow_mut();
            let _ = probe::revoke_all_shares();
            refresh_active_shares(&u);
            show_toast(&u, &mut c, "All links revoked");
        });
    }

    // Settings callbacks (persisted to /etc/pi-dav-ui.conf)
    {
        let ui_w = ui.as_weak();
        let ctx_c = ctx.clone();
        ui.on_set_light_mode(move |light| {
            let Some(u) = ui_w.upgrade() else { return };
            let mut c = ctx_c.borrow_mut();
            c.settings.light_mode = light;
            probe::save_settings(&c.settings);
            apply_settings_to_ui(&u, &c.settings);
        });
    }
    {
        let ui_w = ui.as_weak();
        let ctx_c = ctx.clone();
        ui.on_toggle_hidden(move || {
            let Some(u) = ui_w.upgrade() else { return };
            let mut c = ctx_c.borrow_mut();
            c.settings.show_hidden = !c.settings.show_hidden;
            probe::save_settings(&c.settings);
            apply_settings_to_ui(&u, &c.settings);
            let d = c.cur_dir.clone();
            load_dir(&u, &mut c, d);
            let msg = if c.settings.show_hidden { "Showing dotfiles" } else { "Hiding dotfiles" };
            show_toast(&u, &mut c, msg);
        });
    }
    {
        let ui_w = ui.as_weak();
        let ctx_c = ctx.clone();
        ui.on_set_sleep_secs(move |secs| {
            let Some(u) = ui_w.upgrade() else { return };
            let mut c = ctx_c.borrow_mut();
            c.settings.sleep_secs = secs.max(0) as u64;
            probe::save_settings(&c.settings);
            apply_settings_to_ui(&u, &c.settings);
            show_toast(&u, &mut c, if secs == 0 { "Display sleep: Off" } else { "Display sleep updated" });
        });
    }
    {
        let ui_w = ui.as_weak();
        let ctx_c = ctx.clone();
        ui.on_set_default_exp(move |secs, one_shot| {
            let Some(u) = ui_w.upgrade() else { return };
            let mut c = ctx_c.borrow_mut();
            c.settings.default_exp_secs = secs.max(60) as u64;
            c.settings.default_one_shot = one_shot;
            probe::save_settings(&c.settings);
            apply_settings_to_ui(&u, &c.settings);
            show_toast(&u, &mut c, "Default share expiry saved");
        });
    }
    {
        let ui_w = ui.as_weak();
        let ctx_c = ctx.clone();
        ui.on_set_brightness(move |pct| {
            let Some(u) = ui_w.upgrade() else { return };
            let mut c = ctx_c.borrow_mut();
            c.settings.brightness_pct = pct.clamp(30, 100) as u8;
            probe::save_settings(&c.settings);
            apply_settings_to_ui(&u, &c.settings);
        });
    }

    // Wi-Fi + mini keyboard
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
        ui.on_wifi_powersave_toggle(move || {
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

    // Sys actions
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
    {
        let ui_w = ui.as_weak();
        let ctx_c = ctx.clone();
        ui.on_sleep_now(move || {
            let Some(u) = ui_w.upgrade() else { return };
            let mut c = ctx_c.borrow_mut();
            c.blanked = true;
            u.set_screen_blanked(true);
            probe::set_fb_blank(&c.fb_blank_path, true);
        });
    }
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
