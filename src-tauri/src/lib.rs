//! Glacier Dock — application entry, IPC surface and lifecycle.
//!
//! Milestone 1 responsibilities:
//!   * hide/replace the Windows taskbar safely (journal + restore paths),
//!   * build one dock window per display and rebuild on hot-plug,
//!   * drive the DXGI liquid glass capture loop,
//!   * expose layout, pill-rect and accent IPC to the webview.

mod config;
#[cfg(windows)]
mod win32;

use serde::Serialize;
use tauri::{
    AppHandle, Manager, RunEvent, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
};

use config::{AppConfig, DockSize};

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DockLayout {
    pub label: String,
    pub monitor: String,
    pub edge: config::Edge,
    pub shape: config::Shape,
    pub width_mode: config::WidthMode,
    pub icon_size: f64,
    pub bar_height: f64,
    pub headroom: f64,
    pub accent: Option<String>,
    pub high_contrast: bool,
}

impl Default for DockLayout {
    fn default() -> Self {
        let (icon, bar) = DockSize::Medium.metrics();
        Self {
            label: "dock".into(),
            monitor: String::new(),
            edge: config::Edge::Bottom,
            shape: config::Shape::Floating,
            width_mode: config::WidthMode::FitContent,
            icon_size: icon,
            bar_height: bar,
            headroom: config::headroom(DockSize::Medium),
            accent: None,
            high_contrast: false,
        }
    }
}

#[tauri::command]
fn get_config(app: AppHandle) -> AppConfig {
    config::load(&app)
}

#[tauri::command]
fn save_config(app: AppHandle, cfg: AppConfig) {
    config::save(&app, &cfg);
    #[cfg(windows)]
    {
        if cfg.replace_taskbar {
            let _ = win32::taskbar::hide();
        } else if win32::taskbar::hides_taskbar() {
            win32::taskbar::restore();
        }
        win32::monitors::sync_docks(&app);
        // Apply the startup toggle for real so it shows up in Task Manager and
        // Windows Settings → Apps → Startup, where it can also be turned off.
        if let Err(error) = win32::autostart::apply(cfg.advanced.start_with_windows) {
            eprintln!("glacier: startup entry not updated: {error}");
        }
    }
    {
        use tauri::Emitter;
        let _ = app.emit("glacier://pins", cfg.pinned_apps.clone());
        let _ = app.emit("glacier://config", cfg);
    }
}

#[tauri::command]
fn reset_config(app: AppHandle) -> AppConfig {
    let cfg = AppConfig::default();
    save_config(app, cfg.clone());
    cfg
}

#[tauri::command]
fn quit_app(app: AppHandle) {
    restore_taskbar();
    app.exit(0);
}

/// Apps pinned to every dock, in user order.
#[tauri::command]
fn pinned_apps(app: AppHandle) -> Vec<config::PinnedApp> {
    config::load(&app).pinned_apps
}

#[tauri::command]
async fn running_apps() -> Vec<config::PinnedApp> {
    #[cfg(windows)]
    {
        return tauri::async_runtime::spawn_blocking(|| {
            use std::collections::{BTreeMap, HashSet};
            let self_pid = std::process::id();
            let snap = win32::process_manager::snapshot();
            let mut by_pid: BTreeMap<u32, (String, String)> = BTreeMap::new();
            for proc in snap.processes {
                if proc.pid == self_pid {
                    continue;
                }
                if let Some(exe) = proc.exe_path {
                    let lower = exe.to_ascii_lowercase();
                    if lower.ends_with("\\explorer.exe")
                        || lower.ends_with("\\searchhost.exe")
                        || lower.ends_with("\\shellexperiencehost.exe")
                        || lower.ends_with("\\textinputhost.exe")
                        || lower.ends_with("\\startmenuexperiencehost.exe")
                    {
                        continue;
                    }
                    let name = std::path::Path::new(&exe)
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or(&proc.name)
                        .to_string();
                    by_pid.insert(proc.pid, (name, exe));
                }
            }
            let visible_pids: HashSet<u32> = win32::dwm_preview::app_windows()
                .into_iter()
                .map(|w| w.pid)
                .collect();
            let mut seen = HashSet::new();
            let mut out = Vec::new();
            for (pid, (name, exe)) in by_pid {
                if !visible_pids.contains(&pid) {
                    continue;
                }
                let key = exe.to_ascii_lowercase();
                if seen.insert(key) {
                    out.push(config::PinnedApp { name, path: exe });
                }
            }
            out
        })
        .await
        .unwrap_or_default();
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// Replace the dock contents (add, remove, reorder).
#[tauri::command]
fn set_pinned_apps(app: AppHandle, apps: Vec<config::PinnedApp>) {
    let mut cfg = config::load(&app);
    cfg.pinned_apps = apps;
    cfg.pins_initialized = true;
    config::save(&app, &cfg);
    use tauri::Emitter;
    let _ = app.emit("glacier://pins", cfg.pinned_apps);
}

fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as usize;
        let b1 = *chunk.get(1).unwrap_or(&0) as usize;
        let b2 = *chunk.get(2).unwrap_or(&0) as usize;
        out.push(TABLE[b0 >> 2] as char);
        out.push(TABLE[((b0 & 0x03) << 4) | (b1 >> 4)] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((b1 & 0x0f) << 2) | (b2 >> 6)] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[b2 & 0x3f] as char
        } else {
            '='
        });
    }
    out
}

fn custom_pack_icon(path: &str) -> Option<String> {
    let stem = std::path::Path::new(path)
        .file_stem()?
        .to_str()?
        .to_ascii_lowercase();
    if stem.is_empty() {
        return None;
    }
    let dir = config::data_dir().join("Icons");
    for (ext, mime) in [
        ("png", "image/png"),
        ("svg", "image/svg+xml"),
        ("webp", "image/webp"),
    ] {
        let candidate = dir.join(format!("{stem}.{ext}"));
        if let Ok(bytes) = std::fs::read(&candidate) {
            return Some(format!("data:{mime};base64,{}", base64_encode(&bytes)));
        }
    }
    None
}

#[tauri::command]
fn open_icons_dir() -> Result<(), String> {
    let dir = config::data_dir().join("Icons");
    let _ = std::fs::create_dir_all(&dir);
    open_path(dir.to_string_lossy().into_owned())
}

/// PNG data URL for a shortcut's shell icon, used by the dock and library.
#[tauri::command]
fn app_icon(path: String) -> Option<String> {
    if let Some(custom) = custom_pack_icon(&path) {
        return Some(custom);
    }
    #[cfg(windows)]
    {
        return win32::icons::icon_data_url(&path);
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        None
    }
}

/// Whether the Run-key startup entry is currently present.
#[tauri::command]
fn autostart_registered() -> bool {
    #[cfg(windows)]
    {
        return win32::autostart::is_registered();
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Layout for the dock that owns this window (edge, size metrics, accent).
#[tauri::command]
fn dock_layout(app: AppHandle, window: WebviewWindow) -> DockLayout {
    let mut layout = DockLayout {
        label: window.label().to_string(),
        ..DockLayout::default()
    };

    #[cfg(windows)]
    {
        if let Ok(pos) = window.outer_position() {
            let monitor = win32::monitors::monitor_for_point(pos.x + 8, pos.y + 8)
                .or_else(|| win32::monitors::cached_monitors().into_iter().next());
            if let Some(monitor) = monitor {
                layout.monitor = monitor.device.clone();
                let mut cfg = config::load(&app);
                let dock = config::dock_for_monitor(&mut cfg, &monitor.device);
                let (icon, bar) = dock.size.metrics();
                layout.edge = dock.edge;
                layout.shape = dock.shape;
                layout.width_mode = dock.width_mode;
                layout.icon_size = icon;
                layout.bar_height = bar;
                layout.headroom = config::headroom(dock.size);
            }
        }
        layout.accent = win32::wallpaper::accent_color();
        layout.high_contrast = win32::wallpaper::high_contrast_enabled();
    }

    layout
}

/// Frontend reports the pill's client rect in CSS pixels. Used for the
/// WM_NCHITTEST headroom and for scoping the DXGI capture region.
#[tauri::command]
fn set_pill_rect(window: WebviewWindow, x: f64, y: f64, width: f64, height: f64) {
    #[cfg(windows)]
    {
        let Ok(hwnd) = window.hwnd() else { return };
        let scale = window.scale_factor().unwrap_or(1.0);
        let px = (x * scale).round() as i32;
        let py = (y * scale).round() as i32;
        let pw = (width * scale).round().max(1.0) as u32;
        let ph = (height * scale).round().max(1.0) as u32;

        win32::hit_test::set_rect(hwnd.0 as isize, px, py, pw as i32, ph as i32);

        if let Ok(pos) = window.outer_position() {
            win32::liquid_glass::set_target(window.label(), pos.x + px, pos.y + py, pw, ph);
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (window, x, y, width, height);
    }
}

#[tauri::command]
fn set_hit_rect(window: WebviewWindow, x: f64, y: f64, width: f64, height: f64) {
    #[cfg(windows)]
    {
        let Ok(hwnd) = window.hwnd() else { return };
        let scale = window.scale_factor().unwrap_or(1.0);
        let px = (x * scale).round() as i32;
        let py = (y * scale).round() as i32;
        let pw = (width * scale).round().max(1.0) as i32;
        let ph = (height * scale).round().max(1.0) as i32;
        win32::hit_test::set_rect(hwnd.0 as isize, px, py, pw, ph);
    }
    #[cfg(not(windows))]
    {
        let _ = (window, x, y, width, height);
    }
}

/// Raw RGBA frame, prefixed with `u32` width and height so pixels never go
/// through JSON. Returns an empty buffer when nothing changed.
#[tauri::command]
fn glass_frame(window: WebviewWindow, since: u64) -> tauri::ipc::Response {
    #[cfg(windows)]
    {
        if let Some(frame) = win32::liquid_glass::latest_frame(window.label(), since) {
            let mut out = Vec::with_capacity(8 + frame.rgba.len());
            out.extend_from_slice(&frame.width.to_le_bytes());
            out.extend_from_slice(&frame.height.to_le_bytes());
            out.extend_from_slice(&frame.rgba);
            return tauri::ipc::Response::new(out);
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (window, since);
    }
    tauri::ipc::Response::new(Vec::new())
}

#[tauri::command]
fn wallpaper_accent() -> Option<String> {
    #[cfg(windows)]
    {
        win32::wallpaper::accent_color()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

#[tauri::command]
fn installed_apps(limit: Option<usize>) -> Vec<serde_json::Value> {
    #[cfg(windows)]
    {
        return win32::apps::installed_apps(limit.unwrap_or(400))
            .into_iter()
            .map(|app| serde_json::to_value(app).unwrap_or_default())
            .collect();
    }
    #[cfg(not(windows))]
    {
        let _ = limit;
        Vec::new()
    }
}

#[tauri::command]
fn launch_app(path: String) -> Result<(), String> {
    #[cfg(windows)]
    {
        let target = path.to_ascii_lowercase();
        if target.ends_with(".exe") {
            let snap = win32::process_manager::snapshot();
            for proc in snap.processes {
                if let Some(exe) = proc.exe_path {
                    if exe.to_ascii_lowercase() == target && win32::dwm_preview::focus_pid(proc.pid)
                    {
                        return Ok(());
                    }
                }
            }
        }
        return win32::apps::launch(&path);
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Err("launching apps is only supported on Windows".into())
    }
}

/// Persist the dock edge for a monitor (drag-to-edge snapping).
#[tauri::command]
fn set_dock_edge(app: AppHandle, monitor: String, edge: config::Edge) {
    let mut cfg = config::load(&app);
    let _ = config::dock_for_monitor(&mut cfg, &monitor);
    if let Some(dock) = cfg.docks.iter_mut().find(|dock| dock.monitor == monitor) {
        dock.edge = edge;
    }
    config::save(&app, &cfg);
    #[cfg(windows)]
    win32::monitors::sync_docks(&app);
}

/// Drag-to-edge snapping: the webview reports where the drag ended, Rust picks
/// the closest monitor edge and repositions every dock.
#[tauri::command]
fn snap_dock_edge(app: AppHandle, window: WebviewWindow, x: f64, y: f64) {
    #[cfg(windows)]
    {
        let scale = window.scale_factor().unwrap_or(1.0);
        let Ok(position) = window.outer_position() else {
            return;
        };
        let screen_x = position.x + (x * scale).round() as i32;
        let screen_y = position.y + (y * scale).round() as i32;

        let monitor = win32::monitors::monitor_for_point(screen_x, screen_y)
            .or_else(|| win32::monitors::cached_monitors().into_iter().next());
        let Some(monitor) = monitor else { return };

        let candidates = [
            (config::Edge::Left, (screen_x - monitor.x).abs()),
            (
                config::Edge::Right,
                (screen_x - (monitor.x + monitor.width)).abs(),
            ),
            (config::Edge::Top, (screen_y - monitor.y).abs()),
            (
                config::Edge::Bottom,
                (screen_y - (monitor.y + monitor.height)).abs(),
            ),
        ];
        let edge = candidates
            .iter()
            .min_by_key(|(_, distance)| *distance)
            .map(|(edge, _)| *edge)
            .unwrap_or(config::Edge::Bottom);

        let mut cfg = config::load(&app);
        let _ = config::dock_for_monitor(&mut cfg, &monitor.device);
        if let Some(dock) = cfg.docks.iter_mut().find(|dock| dock.monitor == monitor.device) {
            dock.edge = edge;
        }
        config::save(&app, &cfg);
        win32::monitors::sync_docks(&app);
    }
    #[cfg(not(windows))]
    {
        let _ = (app, window, x, y);
    }
}

#[tauri::command]
async fn open_spotlight(app: AppHandle) {
    hide_app_preview(app.clone());
    let _ = ensure_window(&app, "spotlight", "Glacier Spotlight", 760.0, 480.0);
}

#[tauri::command]
async fn open_launcher(app: AppHandle) {
    hide_app_preview(app.clone());
    let _ = ensure_window(&app, "launcher", "Glacier Launchpad", 880.0, 600.0);
}

#[tauri::command]
fn hide_window(window: WebviewWindow) {
    let _ = window.hide();
}

pub fn open_task_manager(app: &AppHandle) -> Option<WebviewWindow> {
    hide_app_preview(app.clone());
    ensure_window(app, "task-manager", "Glacier Activity Monitor", 900.0, 600.0)
}

#[tauri::command]
async fn task_manager(app: AppHandle) {
    let _ = open_task_manager(&app);
}

#[tauri::command]
fn process_snapshot() -> serde_json::Value {
    #[cfg(windows)]
    {
        return serde_json::to_value(win32::process_manager::snapshot()).unwrap_or_default();
    }
    #[cfg(not(windows))]
    {
        serde_json::json!({ "processes": [], "totalRam": 0, "usedRam": 0 })
    }
}

/// Third-party apps minimized to a window or hidden in the Windows tray overflow.
#[tauri::command]
async fn tray_apps() -> serde_json::Value {
    #[cfg(windows)]
    {
        // Enumerating windows, registry and the process table takes tens of
        // milliseconds; keep it off the main thread so the panel stays smooth.
        return tauri::async_runtime::spawn_blocking(|| {
            serde_json::to_value(win32::tray_apps::list()).unwrap_or_default()
        })
        .await
        .unwrap_or_else(|_| serde_json::json!([]));
    }
    #[cfg(not(windows))]
    {
        serde_json::json!([])
    }
}

#[tauri::command]
async fn restore_tray_app(pid: u32, hwnd: isize, exe_path: Option<String>) -> Result<(), String> {
    #[cfg(windows)]
    {
        tauri::async_runtime::spawn_blocking(move || {
            if win32::dwm_preview::focus_hwnd_or_pid(hwnd, pid) {
                return Ok(());
            }
            if let Some(path) = exe_path.filter(|p| !p.is_empty()) {
                return win32::apps::launch(&path);
            }
            Err("could not restore application".into())
        })
        .await
        .map_err(|e| e.to_string())?
    }
    #[cfg(not(windows))]
    {
        let _ = (pid, hwnd, exe_path);
        Err("unsupported platform".into())
    }
}

#[tauri::command]
fn kill_process(pid: u32, tree: bool) -> Result<(), String> {
    #[cfg(windows)]
    {
        return win32::process_manager::kill(pid, tree);
    }
    #[cfg(not(windows))]
    {
        let _ = (pid, tree);
        Err("only supported on Windows".into())
    }
}

#[tauri::command]
fn suspend_process(pid: u32, suspend: bool) -> Result<(), String> {
    #[cfg(windows)]
    {
        return win32::process_manager::set_suspended(pid, suspend);
    }
    #[cfg(not(windows))]
    {
        let _ = (pid, suspend);
        Err("only supported on Windows".into())
    }
}

#[tauri::command]
fn reveal_process(pid: u32) -> Result<(), String> {
    #[cfg(windows)]
    {
        return win32::process_manager::reveal(pid);
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
        Err("only supported on Windows".into())
    }
}

#[tauri::command]
fn listening_ports() -> serde_json::Value {
    #[cfg(windows)]
    {
        return serde_json::to_value(win32::process_manager::listening_ports()).unwrap_or_default();
    }
    #[cfg(not(windows))]
    {
        serde_json::json!([])
    }
}

#[tauri::command]
fn startup_entries() -> serde_json::Value {
    #[cfg(windows)]
    {
        return serde_json::to_value(win32::process_manager::startup_entries()).unwrap_or_default();
    }
    #[cfg(not(windows))]
    {
        serde_json::json!([])
    }
}

#[tauri::command]
fn jump_destinations(limit: Option<usize>) -> serde_json::Value {
    #[cfg(windows)]
    {
        return serde_json::to_value(win32::jumplist::recent_destinations(
            limit.unwrap_or(8),
        ))
        .unwrap_or_default();
    }
    #[cfg(not(windows))]
    {
        let _ = limit;
        serde_json::json!([])
    }
}

#[tauri::command]
fn open_path(path: String) -> Result<(), String> {
    #[cfg(windows)]
    {
        return win32::apps::launch(&path);
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Err("only supported on Windows".into())
    }
}

#[tauri::command]
fn set_profile(app: AppHandle, name: String) {
    let mut cfg = config::load(&app);
    cfg.active_profile = name.clone();
    config::save(&app, &cfg);
    if let Some(profile) = cfg.profiles.iter().find(|profile| profile.name == name) {
        use tauri::Emitter;
        let _ = app.emit("glacier://profile", profile);
    }
}

/// Calendar widget hook: an event is <= 2 minutes away.
#[tauri::command]
fn automation_meeting(app: AppHandle, title: String) {
    #[cfg(windows)]
    win32::automations::on_meeting_started(&app, &title);
    let _ = &app;
}

/// AI quota widget hook: a provider crossed 85% / 95% of its window.
#[tauri::command]
fn automation_quota(app: AppHandle, vendor: String, percent: f32, resets_at: String) {
    #[cfg(windows)]
    win32::automations::on_ai_quota(&app, &vendor, percent, &resets_at);
    let _ = &app;
}

#[tauri::command]
fn preview_windows(pid: u32) -> serde_json::Value {
    #[cfg(windows)]
    {
        return serde_json::to_value(win32::dwm_preview::windows_for_pid(pid)).unwrap_or_default();
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
        serde_json::json!([])
    }
}

/// Position a transient popup (preview or widget flyout) just above the dock bar on the active monitor.
fn position_above_dock(window: &WebviewWindow, width: f64, height: f64, anchor_x: Option<f64>) {
    #[cfg(windows)]
    {
        let mut cursor = windows::Win32::Foundation::POINT::default();
        let cursor_monitor = unsafe {
            windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut cursor)
                .ok()
                .and_then(|_| win32::monitors::monitor_for_point(cursor.x, cursor.y))
        };
        let scale = window.scale_factor().unwrap_or(1.0);
        let pw = (width * scale).round() as i32;
        let ph = (height * scale).round() as i32;
        let monitors = win32::monitors::cached_monitors();
        let center_x = anchor_x.map(|x| (x * scale).round() as i32);
        let monitor = cursor_monitor
            .or_else(|| {
                center_x.and_then(|cx| {
                    monitors
                        .iter()
                        .find(|m| cx >= m.x && cx < m.x + m.width)
                        .cloned()
                })
            })
            .or_else(|| monitors.iter().find(|m| m.primary).cloned())
            .or_else(|| monitors.first().cloned());
        if let Some(m) = monitor {
            let mut cfg = config::load(window.app_handle());
            let dock = config::dock_for_monitor(&mut cfg, &m.device);
            let (_, bar) = dock.size.metrics();
            let margin = if dock.shape == config::Shape::Attached {
                0.0
            } else {
                cfg.appearance.edge_margin.min(12.0)
            };
            let offset = ((bar + margin + 10.0) * m.scale).round() as i32;
            let effective_cx = center_x
                .filter(|&cx| cx >= m.x && cx < m.x + m.width)
                .unwrap_or_else(|| {
                    if cursor.x >= m.x && cursor.x < m.x + m.width {
                        cursor.x
                    } else {
                        m.x + m.width / 2
                    }
                });
            let desired_x = effective_cx - pw / 2;
            let min_x = m.x + 12;
            let max_x = (m.x + m.width - pw - 12).max(min_x);
            let x = desired_x.clamp(min_x, max_x);
            let y = (m.y + m.height - ph - offset).max(m.y + 12);
            let _ = window.set_position(tauri::PhysicalPosition::new(x, y));
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (window, width, height, anchor_x);
    }
}

#[tauri::command]
fn is_screen_capture_active() -> bool {
    #[cfg(windows)]
    {
        let fg = unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
        if fg.0.is_null() {
            return false;
        }
        let pid = win32::process_manager::pid_for_hwnd(fg.0 as isize);
        if pid == 0 {
            return false;
        }
        if let Some(name) = win32::process_manager::image_name(pid) {
            let lower = name.to_ascii_lowercase();
            return lower == "screenclippinghost.exe" || lower == "snippingtool.exe";
        }
        false
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[tauri::command]
async fn show_app_preview(app: AppHandle, pid: u32, x: Option<f64>) {
    #[cfg(windows)]
    {
        let windows = tauri::async_runtime::spawn_blocking(move || {
            win32::dwm_preview::windows_for_pid(pid)
        })
        .await
        .unwrap_or_default();
        let Some(target) = windows.first() else {
            hide_app_preview(app);
            return;
        };
        // Match the popup to the source window's aspect ratio so the live
        // thumbnail fills it instead of being cropped to a fixed 280x180 box.
        let (mut width, mut height) = (320.0_f64, 200.0_f64);
        if let Some((source_width, source_height)) =
            win32::dwm_preview::window_size(target.hwnd)
        {
            const MAX_WIDTH: f64 = 360.0;
            const MAX_HEIGHT: f64 = 240.0;
            let aspect = source_width as f64 / source_height as f64;
            if aspect >= MAX_WIDTH / MAX_HEIGHT {
                width = MAX_WIDTH;
                height = (MAX_WIDTH / aspect).clamp(120.0, MAX_HEIGHT);
            } else {
                height = MAX_HEIGHT;
                width = (MAX_HEIGHT * aspect).clamp(180.0, MAX_WIDTH);
            }
        }
        let width = width.round();
        let height = height.round();
        let Some(window) = ensure_window_hidden(&app, "preview", "Preview", width, height, "", false) else {
            return;
        };
        let _ = window.set_size(tauri::LogicalSize::new(width, height));
        position_above_dock(&window, width, height, x);
        let Ok(preview_hwnd) = window.hwnd() else {
            return;
        };
        // DWM composites the thumbnail in physical pixels; using the logical
        // size left the right/bottom of the preview cut off on scaled displays.
        let (physical_width, physical_height) = window
            .inner_size()
            .map(|size| (size.width, size.height))
            .unwrap_or((width as u32, height as u32));
        if let Err(err) = win32::dwm_preview::attach(
            preview_hwnd.0 as isize,
            target.hwnd,
            physical_width,
            physical_height,
        ) {
            eprintln!("glacier: preview failed: {err}");
            let _ = window.hide();
        } else {
            let _ = window.show();
            emit_window_show(&app, "preview");
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (app, pid, x);
    }
}

/// Hover preview: find the process by image name and thumbnail its window.
#[tauri::command]
async fn show_preview_for_image(app: AppHandle, image: String, x: Option<f64>) {
    #[cfg(windows)]
    {
        let pid = tauri::async_runtime::spawn_blocking(move || {
            let snapshot = win32::process_manager::snapshot();
            snapshot
                .processes
                .iter()
                .find(|row| row.name.eq_ignore_ascii_case(&image))
                .map(|row| row.pid)
        })
        .await
        .ok()
        .flatten();
        if let Some(pid) = pid {
            show_app_preview(app, pid, x).await;
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (app, image, x);
    }
}

#[tauri::command]
fn hide_app_preview(app: AppHandle) {
    let Some(window) = app.get_webview_window("preview") else {
        return;
    };
    #[cfg(windows)]
    {
        if let Ok(hwnd) = window.hwnd() {
            win32::dwm_preview::detach(hwnd.0 as isize);
        }
    }
    let _ = window.hide();
}

/// Latest telemetry bus frame (sampled on demand when the bus is idle).
#[tauri::command]
async fn ai_usage_snapshot() -> Vec<serde_json::Value> {
    #[cfg(windows)]
    {
        tauri::async_runtime::spawn_blocking(win32::ai_usage::snapshot)
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|item| serde_json::to_value(item).unwrap_or_default())
            .collect()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

#[tauri::command]
fn telemetry_snapshot(app: AppHandle) -> serde_json::Value {
    let cfg = config::load(&app);
    #[cfg(windows)]
    {
        return serde_json::to_value(win32::telemetry::current(cfg.telemetry.interval_ms as u64))
            .unwrap_or_default();
    }
    #[cfg(not(windows))]
    {
        let _ = cfg;
        serde_json::json!({
            "seq": 0,
            "timestampMs": 0,
            "cpuPercent": 0,
            "ramUsedMb": 0,
            "ramTotalMb": 0,
            "ramPercent": 0
        })
    }
}

/// Adapters reported by the OS, newest counters included.
#[tauri::command]
fn network_interfaces() -> serde_json::Value {
    #[cfg(windows)]
    {
        return serde_json::to_value(win32::telemetry::interfaces()).unwrap_or_default();
    }
    #[cfg(not(windows))]
    {
        serde_json::json!([])
    }
}

/// TCP handshake latency (ms). ICMP needs raw sockets; a connect to the
/// service port measures the same path without administrator rights.
pub fn tcp_latency(host: &str, port: u16, timeout_ms: u64) -> Result<u128, String> {
    use std::net::{TcpStream, ToSocketAddrs};
    use std::time::{Duration, Instant};

    let target = format!("{host}:{port}");
    let addresses: Vec<_> = target
        .to_socket_addrs()
        .map_err(|err| format!("cannot resolve {host}: {err}"))?
        .collect();
    let Some(address) = addresses.first() else {
        return Err(format!("no address for {host}"));
    };
    let started = Instant::now();
    TcpStream::connect_timeout(address, Duration::from_millis(timeout_ms))
        .map_err(|err| format!("{host} unreachable: {err}"))?;
    Ok(started.elapsed().as_millis())
}

#[tauri::command]
fn ping_host(host: String, port: Option<u16>, timeout_ms: Option<u64>) -> Result<u128, String> {
    tcp_latency(&host, port.unwrap_or(443), timeout_ms.unwrap_or(2_500).clamp(200, 10_000))
}

#[tauri::command]
fn resolve_host(host: String) -> Result<Vec<String>, String> {
    use std::net::ToSocketAddrs;
    let mut out: Vec<String> = (host.as_str(), 0u16)
        .to_socket_addrs()
        .map_err(|err| err.to_string())?
        .map(|addr| addr.ip().to_string())
        .collect();
    out.sort();
    out.dedup();
    Ok(out)
}

/// Remote JSON/text feed for widgets. Restricted to http(s), 2 MiB cap.
#[tauri::command]
fn fetch_text(url: String) -> Result<String, String> {
    #[cfg(windows)]
    {
        if !url.starts_with("https://") && !url.starts_with("http://") {
            return Err("feed url must be http(s)".into());
        }
        return win32::community_store::fetch(&url);
    }
    #[cfg(not(windows))]
    {
        let _ = url;
        Err("remote feeds are only available on Windows".into())
    }
}

/// Per-widget persisted key/value store (widgets never touch the filesystem).
#[tauri::command]
fn widget_storage_get(id: String) -> serde_json::Value {
    #[cfg(windows)]
    {
        return win32::community_store::storage_read(&id);
    }
    #[cfg(not(windows))]
    {
        let _ = id;
        serde_json::json!({})
    }
}

#[tauri::command]
fn widget_storage_set(id: String, value: serde_json::Value) -> Result<(), String> {
    #[cfg(windows)]
    {
        return win32::community_store::storage_write(&id, value);
    }
    #[cfg(not(windows))]
    {
        let _ = (id, value);
        Err("widget storage is only available on Windows".into())
    }
}

#[tauri::command]
fn store_installed() -> serde_json::Value {
    #[cfg(windows)]
    {
        return serde_json::to_value(win32::community_store::installed()).unwrap_or_default();
    }
    #[cfg(not(windows))]
    {
        serde_json::json!([])
    }
}

#[tauri::command]
fn store_install(package: serde_json::Value) -> Result<serde_json::Value, String> {
    #[cfg(windows)]
    {
        let package: win32::community_store::WidgetPackage =
            serde_json::from_value(package).map_err(|err| err.to_string())?;
        let installed = win32::community_store::install(package)?;
        return Ok(serde_json::to_value(installed).unwrap_or_default());
    }
    #[cfg(not(windows))]
    {
        let _ = package;
        Err("the community store is only available on Windows".into())
    }
}

#[tauri::command]
fn store_install_url(url: String) -> Result<serde_json::Value, String> {
    #[cfg(windows)]
    {
        let installed = win32::community_store::install_from_url(&url)?;
        return Ok(serde_json::to_value(installed).unwrap_or_default());
    }
    #[cfg(not(windows))]
    {
        let _ = url;
        Err("the community store is only available on Windows".into())
    }
}

#[tauri::command]
fn store_uninstall(id: String) -> Result<(), String> {
    #[cfg(windows)]
    {
        return win32::community_store::uninstall(&id);
    }
    #[cfg(not(windows))]
    {
        let _ = id;
        Err("the community store is only available on Windows".into())
    }
}

#[tauri::command]
fn store_index() -> serde_json::Value {
    #[cfg(windows)]
    {
        return win32::community_store::index();
    }
    #[cfg(not(windows))]
    {
        serde_json::json!([])
    }
}

#[tauri::command]
fn store_refresh(app: AppHandle, url: Option<String>) -> Result<serde_json::Value, String> {
    #[cfg(windows)]
    {
        let url = url
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| config::load(&app).advanced.store_url.clone());
        return win32::community_store::refresh_index(&url);
    }
    #[cfg(not(windows))]
    {
        let _ = (app, url);
        Err("the community store is only available on Windows".into())
    }
}

/// Push an island notification (used by widgets via `glacier.notify`).
#[tauri::command]
fn notify(app: AppHandle, title: String, body: String, kind: Option<String>) {
    use tauri::Emitter;
    let payload = serde_json::json!({
        "id": format!("widget-{}", std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0)),
        "app": "Glacier",
        "title": title,
        "body": body,
        "kind": kind.unwrap_or_else(|| "message".into()),
    });
    let _ = app.emit("glacier://island", payload);
}

#[tauri::command]
async fn open_settings(app: AppHandle) {
    hide_app_preview(app.clone());
    hide_other_modals(&app, "");
    // Settings is a normal app window: decorated, resizable, not always-on-top.
    if let Some(window) = app.get_webview_window("settings") {
        emit_window_show(&app, "settings");
        let _ = window.show();
        let _ = window.set_focus();
        return;
    }
    if let Ok(window) = WebviewWindowBuilder::new(
        &app,
        "settings",
        WebviewUrl::App(std::path::PathBuf::from("index.html?win=settings")),
    )
    .title("Glacier Settings")
    .inner_size(1040.0, 700.0)
    .min_inner_size(880.0, 600.0)
    // Frameless: the app draws its own glass title bar (see WindowControls).
    .decorations(false)
    .shadow(true)
    .resizable(true)
    .transparent(false)
    .background_color(tauri::window::Color(9, 13, 22, 255))
    .center()
    .build()
    {
        #[cfg(windows)]
        if let Ok(hwnd) = window.hwnd() {
            use windows::Win32::Foundation::HWND;
            use windows::Win32::Graphics::Dwm::{
                DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE,
            };
            // Windows 11: keep the rounded frame now that the caption is gone.
            let round: i32 = 2; // DWMWCP_ROUND
            unsafe {
                let _ = DwmSetWindowAttribute(
                    HWND(hwnd.0),
                    DWMWA_WINDOW_CORNER_PREFERENCE,
                    &round as *const i32 as *const _,
                    std::mem::size_of::<i32>() as u32,
                );
            }
        }
        emit_window_show(&app, "settings");
        let _ = window.show();
        let _ = window.set_focus();
    }
}

/// Widget flyout: a small glass panel anchored by the dock that hosts one
/// catalog widget by id (`index.html?win=widget-flyout&widget=<id>`).
#[tauri::command]
async fn open_widget(
    app: AppHandle,
    id: String,
    width: Option<f64>,
    height: Option<f64>,
    x: Option<f64>,
) -> Result<(), String> {
    hide_app_preview(app.clone());
    hide_other_modals(&app, "widget-flyout");
    let width = width.unwrap_or(320.0).clamp(180.0, 640.0);
    let height = height.unwrap_or(240.0).clamp(120.0, 640.0);
    let window = ensure_window_hidden(
        &app,
        "widget-flyout",
        "Glacier Widget",
        width,
        height,
        &format!("&widget={}", url_encode(&id)),
        true,
    )
    .ok_or_else(|| "could not open the widget flyout".to_string())?;
    let _ = window.set_size(tauri::LogicalSize::new(width, height));
    position_above_dock(&window, width, height, x);

    {
        use tauri::Emitter;
        let _ = app.emit("glacier://widget-flyout", serde_json::json!({ "id": id }));
    }
    emit_window_show(&app, "widget-flyout");
    let _ = window.show();
    let _ = window.set_focus();
    Ok(())
}

/// Emit the hidden-apps flyout visibility so every dock can keep its `^`
/// button in sync (including when the panel is dismissed with Escape).
#[cfg(windows)]
fn emit_hidden_apps(app: &AppHandle, visible: bool) {
    use tauri::Emitter;
    let _ = app.emit("glacier://hidden-apps", serde_json::json!({ "visible": visible }));
}

#[cfg(not(windows))]
fn emit_hidden_apps(_app: &AppHandle, _visible: bool) {}

/// Windows-style taskbar corner: one click opens the hidden/tray apps panel,
/// a second click closes it. Opening any other popover closes this one.
#[tauri::command]
async fn toggle_hidden_apps(app: AppHandle, x: Option<f64>) -> Result<bool, String> {
    const WIDTH: f64 = 300.0;
    const HEIGHT: f64 = 360.0;

    if let Some(window) = app.get_webview_window("hidden-apps") {
        if window.is_visible().unwrap_or(false) {
            let _ = window.hide();
            emit_hidden_apps(&app, false);
            return Ok(false);
        }
    }

    hide_app_preview(app.clone());
    hide_other_modals(&app, "hidden-apps");

    let window = ensure_window_hidden(
        &app,
        "hidden-apps",
        "Glacier Hidden Apps",
        WIDTH,
        HEIGHT,
        "",
        true,
    )
    .ok_or_else(|| "could not open the hidden apps panel".to_string())?;
    let _ = window.set_size(tauri::LogicalSize::new(WIDTH, HEIGHT));
    position_above_dock(&window, WIDTH, HEIGHT, x);
    emit_window_show(&app, "hidden-apps");
    let _ = window.show();
    let _ = window.set_focus();
    emit_hidden_apps(&app, true);
    Ok(true)
}

/// Close the host window from inside a widget, keeping dock state in sync when
/// the host is the hidden-apps panel (other hosts behave like `hide_window`).
#[tauri::command]
fn dismiss_host_window(app: AppHandle, window: WebviewWindow) {
    let is_hidden_apps = window.label() == "hidden-apps";
    let _ = window.hide();
    if is_hidden_apps {
        emit_hidden_apps(&app, false);
    }
}

/// Widgets gallery: every installed widget in one dock-native window, with
/// open / pin / install / uninstall actions.
#[tauri::command]
async fn open_widget_gallery(app: AppHandle) -> Result<(), String> {
    hide_app_preview(app.clone());
    hide_other_modals(&app, "widget-gallery");

    let window = ensure_window_hidden(
        &app,
        "widget-gallery",
        "Glacier Widgets",
        840.0,
        580.0,
        "",
        true,
    )
    .ok_or_else(|| "could not open the widgets gallery".to_string())?;
    let _ = window.center();
    emit_window_show(&app, "widget-gallery");
    let _ = window.show();
    let _ = window.set_focus();
    Ok(())
}

/// Glacier Terminal: initial working directory for a fresh session.
#[tauri::command]
fn terminal_cwd() -> String {
    #[cfg(windows)]
    {
        std::env::var("USERPROFILE").unwrap_or_else(|_| r"C:\".to_string())
    }
    #[cfg(not(windows))]
    {
        std::env::var("HOME").unwrap_or_else(|_| "/".to_string())
    }
}

/// Run one command in a hidden CMD / PowerShell process. A sentinel appended
/// to the command lets us read back the resulting directory, so `cd` persists
/// between lines without keeping a long-lived console window around.
#[tauri::command]
fn terminal_exec(
    command: String,
    cwd: String,
    shell: Option<String>,
) -> Result<serde_json::Value, String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use std::process::{Command, Stdio};
        use windows::Win32::System::Threading::CREATE_NO_WINDOW;

        let shell = shell.unwrap_or_else(|| "cmd".to_string());
        let powershell = shell.eq_ignore_ascii_case("powershell") || shell.eq_ignore_ascii_case("ps");
        let (program, args, full) = if powershell {
            (
                "powershell.exe",
                vec!["-NoProfile", "-NoLogo", "-Command"],
                format!("{}; Write-Output '__GL_CWD__'; (Get-Location).Path", command),
            )
        } else {
            (
                "cmd.exe",
                vec!["/d", "/s", "/c"],
                format!("chcp 65001 >nul & {} & echo __GL_CWD__ & cd", command),
            )
        };

        let child = Command::new(program)
            .args(args)
            .arg(full)
            .current_dir(if cwd.trim().is_empty() { "." } else { cwd.trim() })
            .creation_flags(CREATE_NO_WINDOW.0)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|err| err.to_string())?;
        let output = child.wait_with_output().map_err(|err| err.to_string())?;

        let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&output.stderr);
        if !stderr.is_empty() {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(&stderr);
        }

        let (body, next_cwd) = match text.split_once("__GL_CWD__") {
            Some((before, after)) => {
                let reported = after
                    .lines()
                    .map(str::trim)
                    .find(|line| !line.is_empty())
                    .unwrap_or("")
                    .to_string();
                (
                    before.trim_end_matches(['\r', '\n']).to_string(),
                    if reported.is_empty() { cwd.clone() } else { reported },
                )
            }
            None => (
                text.trim_end_matches(['\r', '\n']).to_string(),
                cwd.clone(),
            ),
        };

        Ok(serde_json::json!({
            "output": body,
            "cwd": next_cwd,
            "code": output.status.code().unwrap_or(0),
        }))
    }
    #[cfg(not(windows))]
    {
        let _ = (command, cwd, shell);
        Err("Glacier Terminal is only available on Windows".into())
    }
}

/// Open the Glacier Terminal window from the dock.
#[tauri::command]
async fn open_terminal(app: AppHandle) -> Result<(), String> {
    hide_app_preview(app.clone());
    hide_other_modals(&app, "terminal");
    let _ = ensure_window(&app, "terminal", "Glacier Terminal", 820.0, 520.0)
        .ok_or_else(|| "could not open the terminal".to_string())?;
    Ok(())
}

fn url_encode(value: &str) -> String {
    value
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c.to_string()
            } else {
                format!("%{:02X}", c as u32)
            }
        })
        .collect()
}

fn emit_window_show(app: &AppHandle, label: &str) {
    use tauri::Emitter;
    let _ = app.emit_to(label, "glacier://window-show", ());
    if let Some(window) = app.get_webview_window(label) {
        apply_borderless_frame(&window);
    }
}

/// Large panels behave like normal application windows: other apps may cover
/// them, they show in the taskbar and Alt-Tab, and they are not pinned above
/// everything. Small popovers (flyouts, previews, Spotlight) stay floating
/// tool windows anchored to the dock.
fn is_windowed_panel(label: &str) -> bool {
    matches!(label, "task-manager")
}

/// Create (or fetch) a utility window hidden so callers can size/position it
/// before showing without a screen-center flash.
fn ensure_window_hidden(
    app: &AppHandle,
    label: &str,
    title: &str,
    width: f64,
    height: f64,
    query: &str,
    focused: bool,
) -> Option<WebviewWindow> {
    if let Some(window) = app.get_webview_window(label) {
        apply_borderless_frame(&window);
        return Some(window);
    }

    let windowed = is_windowed_panel(label);
    let window = WebviewWindowBuilder::new(
        app,
        label,
        WebviewUrl::App(std::path::PathBuf::from(format!(
            "index.html?win={label}{query}"
        ))),
    )
    .title(title)
    .inner_size(width, height)
    .transparent(true)
    .decorations(false)
    .shadow(false)
    // Windowed panels stay in the normal z-order and taskbar, so opening an
    // app over the Activity Monitor behaves like Windows, not like a HUD.
    .always_on_top(!windowed)
    .skip_taskbar(!windowed)
    .resizable(false)
    .focused(focused)
    .visible(false)
    .build()
    .ok()?;

    apply_borderless_frame(&window);
    Some(window)
}

#[cfg(windows)]
const BORDERLESS_SUBCLASS_ID: usize = 0x474C_4244;

#[cfg(windows)]
#[repr(C)]
struct ModalStyleStruct {
    style_old: u32,
    style_new: u32,
}

#[cfg(windows)]
unsafe extern "system" fn borderless_subclass_proc(
    hwnd: windows::Win32::Foundation::HWND,
    msg: u32,
    wparam: windows::Win32::Foundation::WPARAM,
    lparam: windows::Win32::Foundation::LPARAM,
    id: usize,
    data: usize,
) -> windows::Win32::Foundation::LRESULT {
    use windows::Win32::Foundation::{LPARAM, LRESULT};
    use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GWL_STYLE, WM_ERASEBKGND, WM_NCACTIVATE, WM_NCCALCSIZE, WM_NCDESTROY,
        WM_NCPAINT, WM_STYLECHANGING, WS_BORDER, WS_CAPTION, WS_DLGFRAME, WS_EX_APPWINDOW,
        WS_EX_CLIENTEDGE, WS_EX_DLGMODALFRAME, WS_EX_TOOLWINDOW, WS_EX_WINDOWEDGE,
        WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_POPUP, WS_SYSMENU, WS_THICKFRAME,
    };

    const WM_NCUAHDRAWCAPTION: u32 = 0x00AE;
    const WM_NCUAHDRAWFRAME: u32 = 0x00AF;

    if msg == WM_STYLECHANGING && lparam.0 != 0 {
        let styles = &mut *(lparam.0 as *mut ModalStyleStruct);
        if (wparam.0 as i32) == GWL_STYLE.0 {
            let framed = WS_BORDER.0
                | WS_THICKFRAME.0
                | WS_DLGFRAME.0
                | WS_CAPTION.0
                | WS_SYSMENU.0
                | WS_MINIMIZEBOX.0
                | WS_MAXIMIZEBOX.0;
            styles.style_new = (styles.style_new & !framed) | WS_POPUP.0;
            return LRESULT(0);
        }
        if (wparam.0 as i32) == GWL_EXSTYLE.0 {
            let edge = WS_EX_APPWINDOW.0
                | WS_EX_WINDOWEDGE.0
                | WS_EX_CLIENTEDGE.0
                | WS_EX_DLGMODALFRAME.0;
            let shell = if data == 1 {
                WS_EX_APPWINDOW.0
            } else {
                WS_EX_TOOLWINDOW.0
            };
            styles.style_new = (styles.style_new & !edge) | shell;
            return LRESULT(0);
        }
    }

    // Suppress DefWindowProc's non-client caption/title repaint on focus/activate
    // by passing lParam = -1, while still letting tao track active state.
    if msg == WM_NCACTIVATE {
        return DefSubclassProc(hwnd, msg, wparam, LPARAM(-1));
    }

    // Zero non-client area and suppress native frame/background painting so
    // Windows/DWM never draws a titlebar, caption text, or border behind modals.
    if msg == WM_NCCALCSIZE
        || msg == WM_NCPAINT
        || msg == WM_NCUAHDRAWCAPTION
        || msg == WM_NCUAHDRAWFRAME
    {
        return LRESULT(0);
    }

    if msg == WM_ERASEBKGND {
        return LRESULT(1);
    }

    if msg == WM_NCDESTROY {
        let _ = RemoveWindowSubclass(hwnd, Some(borderless_subclass_proc), id);
    }

    DefSubclassProc(hwnd, msg, wparam, lparam)
}

/// Remove every frame Windows draws around an undecorated popup window: strip
/// classic caption/border styles, guard against tao re-applying them via
/// `WM_STYLECHANGING`, and disable DWM non-client rendering, borders, and rounding.
#[cfg(windows)]
fn apply_borderless_frame(window: &WebviewWindow) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMNCRP_DISABLED, DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE,
        DWMWA_NCRENDERING_POLICY, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
        DWMWCP_DONOTROUND,
    };
    use windows::Win32::UI::Shell::SetWindowSubclass;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, SetWindowLongPtrW, SetWindowPos, GWL_EXSTYLE, GWL_STYLE, SWP_FRAMECHANGED,
        SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, WS_BORDER, WS_CAPTION, WS_DLGFRAME,
        WS_EX_APPWINDOW, WS_EX_CLIENTEDGE, WS_EX_DLGMODALFRAME, WS_EX_TOOLWINDOW, WS_EX_WINDOWEDGE,
        WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_POPUP, WS_SYSMENU, WS_THICKFRAME,
    };

    let Ok(hwnd) = window.hwnd() else { return };
    let hwnd = HWND(hwnd.0);
    // Passed to the subclass so the style guard knows whether Explorer should
    // list this window (app window) or treat it as a tool window.
    let taskbar = is_windowed_panel(window.label()) as usize;
    unsafe {
        let _ = SetWindowSubclass(hwnd, Some(borderless_subclass_proc), BORDERLESS_SUBCLASS_ID, taskbar);

        let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        let framed: isize = (WS_BORDER.0
            | WS_THICKFRAME.0
            | WS_DLGFRAME.0
            | WS_CAPTION.0
            | WS_SYSMENU.0
            | WS_MINIMIZEBOX.0
            | WS_MAXIMIZEBOX.0) as isize;
        let _ = SetWindowLongPtrW(hwnd, GWL_STYLE, (style & !framed) | WS_POPUP.0 as isize);

        let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let ex_edge: isize = (WS_EX_APPWINDOW.0
            | WS_EX_WINDOWEDGE.0
            | WS_EX_CLIENTEDGE.0
            | WS_EX_DLGMODALFRAME.0) as isize;
        let shell = if taskbar == 1 {
            WS_EX_APPWINDOW.0
        } else {
            WS_EX_TOOLWINDOW.0
        };
        let _ = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, (ex_style & !ex_edge) | shell as isize);

        let ncrp = DWMNCRP_DISABLED;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_NCRENDERING_POLICY,
            &ncrp as *const _ as *const _,
            std::mem::size_of::<i32>() as u32,
        );
        let dark: i32 = 1;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const i32 as *const _,
            std::mem::size_of::<i32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            &DWMWA_COLOR_NONE as *const u32 as *const _,
            std::mem::size_of::<u32>() as u32,
        );
        let corner = DWMWCP_DONOTROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner as *const _ as *const _,
            std::mem::size_of::<i32>() as u32,
        );
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
    }
}

#[cfg(not(windows))]
fn apply_borderless_frame(_window: &WebviewWindow) {}

/// Create (or re-show) a centered utility window: spotlight, launcher, monitor.
/// Only one modal may be visible at a time, otherwise windows stack on top of
/// each other and the one behind shows as a bright edge around the front one.
fn hide_other_modals(app: &AppHandle, keep: &str) {
    for label in [
        "widget-flyout",
        "hidden-apps",
        "widget-gallery",
        "terminal",
        "spotlight",
        "launcher",
        "task-manager",
    ] {
        if label == keep {
            continue;
        }
        if let Some(window) = app.get_webview_window(label) {
            let _ = window.hide();
        }
    }
    emit_hidden_apps(app, false);
}

fn ensure_window(
    app: &AppHandle,
    label: &str,
    title: &str,
    width: f64,
    height: f64,
) -> Option<WebviewWindow> {
    hide_other_modals(app, label);
    let window = ensure_window_hidden(app, label, title, width, height, "", true)?;
    let _ = window.center();
    emit_window_show(app, label);
    let _ = window.show();
    let _ = window.set_focus();
    Some(window)
}

/// `Alt + Space`: hide when open, otherwise summon Spotlight.
pub fn toggle_spotlight(app: &AppHandle) {
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Some(window) = handle.get_webview_window("spotlight") {
            if window.is_visible().unwrap_or(false) {
                let _ = window.hide();
                return;
            }
            hide_app_preview(handle.clone());
            hide_other_modals(&handle, "spotlight");
            let _ = window.center();
            emit_window_show(&handle, "spotlight");
            let _ = window.show();
            let _ = window.set_focus();
            return;
        }
        hide_app_preview(handle.clone());
        let _ = ensure_window(&handle, "spotlight", "Glacier Spotlight", 760.0, 480.0);
    });
}

#[tauri::command]
async fn show_dock_menu(app: AppHandle, window: WebviewWindow) -> Result<(), String> {
    use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
    let i_launcher = MenuItem::with_id(&app, "dock:launcher", "App Library", true, None::<&str>)
        .map_err(|e| e.to_string())?;
    let i_spotlight = MenuItem::with_id(&app, "dock:spotlight", "Spotlight (Alt+Space)", true, None::<&str>)
        .map_err(|e| e.to_string())?;
    let i_taskmgr = MenuItem::with_id(&app, "dock:taskmgr", "Activity Monitor", true, None::<&str>)
        .map_err(|e| e.to_string())?;
    let sep1 = PredefinedMenuItem::separator(&app).map_err(|e| e.to_string())?;
    let i_settings = MenuItem::with_id(&app, "dock:settings", "Glacier Settings", true, None::<&str>)
        .map_err(|e| e.to_string())?;
    let i_reset = MenuItem::with_id(&app, "dock:reset", "Restore Default Settings", true, None::<&str>)
        .map_err(|e| e.to_string())?;
    let i_taskbar = MenuItem::with_id(&app, "dock:taskbar", "Restore Windows Taskbar", true, None::<&str>)
        .map_err(|e| e.to_string())?;
    let sep2 = PredefinedMenuItem::separator(&app).map_err(|e| e.to_string())?;
    let i_quit = MenuItem::with_id(&app, "dock:quit", "Quit Glacier Dock", true, None::<&str>)
        .map_err(|e| e.to_string())?;
    let menu = Menu::with_items(
        &app,
        &[
            &i_launcher,
            &i_spotlight,
            &i_taskmgr,
            &sep1,
            &i_settings,
            &i_reset,
            &i_taskbar,
            &sep2,
            &i_quit,
        ],
    )
    .map_err(|e| e.to_string())?;
    window.popup_menu(&menu).map_err(|e| e.to_string())
}

#[tauri::command]
async fn show_app_menu(app: AppHandle, window: WebviewWindow, path: String, pinned: bool) -> Result<(), String> {
    use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
    let i_open = MenuItem::with_id(&app, format!("app-open:{path}"), "Open", true, None::<&str>)
        .map_err(|e| e.to_string())?;
    let i_pin = MenuItem::with_id(
        &app,
        format!("app-pin:{path}"),
        if pinned { "Unpin from Dock" } else { "Pin to Dock" },
        true,
        None::<&str>,
    )
    .map_err(|e| e.to_string())?;
    let i_reveal = MenuItem::with_id(&app, format!("app-reveal:{path}"), "Reveal in Explorer", true, None::<&str>)
        .map_err(|e| e.to_string())?;
    let sep = PredefinedMenuItem::separator(&app).map_err(|e| e.to_string())?;
    let i_settings = MenuItem::with_id(&app, "dock:settings", "Glacier Settings", true, None::<&str>)
        .map_err(|e| e.to_string())?;
    let menu = Menu::with_items(&app, &[&i_open, &i_pin, &i_reveal, &sep, &i_settings])
        .map_err(|e| e.to_string())?;
    window.popup_menu(&menu).map_err(|e| e.to_string())
}

#[tauri::command]
fn media_key(action: String) -> Result<(), String> {
    #[cfg(windows)]
    {
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, VIRTUAL_KEY,
            VK_MEDIA_NEXT_TRACK, VK_MEDIA_PLAY_PAUSE, VK_MEDIA_PREV_TRACK, VK_VOLUME_DOWN,
            VK_VOLUME_MUTE, VK_VOLUME_UP,
        };
        let vk: VIRTUAL_KEY = match action.as_str() {
            "play_pause" => VK_MEDIA_PLAY_PAUSE,
            "next" => VK_MEDIA_NEXT_TRACK,
            "prev" => VK_MEDIA_PREV_TRACK,
            "mute" => VK_VOLUME_MUTE,
            "vol_up" => VK_VOLUME_UP,
            "vol_down" => VK_VOLUME_DOWN,
            _ => return Err(format!("unknown media action: {action}")),
        };
        let down = INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    ..Default::default()
                },
            },
        };
        let up = INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    dwFlags: KEYEVENTF_KEYUP,
                    ..Default::default()
                },
            },
        };
        unsafe {
            SendInput(&[down, up], std::mem::size_of::<INPUT>() as i32);
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = action;
        Err("media keys are only available on Windows".into())
    }
}

#[tauri::command]
fn restore_native_taskbar() {
    #[cfg(windows)]
    win32::taskbar::restore();
}

#[tauri::command]
fn monitors() -> Vec<serde_json::Value> {
    #[cfg(windows)]
    {
        win32::monitors::enumerate()
            .into_iter()
            .map(|m| serde_json::to_value(m).unwrap_or_default())
            .collect()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// Restore the taskbar (normal exit and panic hook path).
pub fn restore_taskbar() {
    #[cfg(windows)]
    win32::taskbar::restore();
}

/// `--restore-taskbar` entry point, usable without a Tauri app running.
pub fn restore_taskbar_cli() {
    #[cfg(windows)]
    win32::taskbar::restore_from_journal();
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            get_config,
            save_config,
            reset_config,
            quit_app,
            media_key,
            dock_layout,
            set_pill_rect,
            set_hit_rect,
            glass_frame,
            wallpaper_accent,
            restore_native_taskbar,
            monitors,
            installed_apps,
            running_apps,
            launch_app,
            app_icon,
            open_icons_dir,
            pinned_apps,
            set_pinned_apps,
            autostart_registered,
            set_dock_edge,
            snap_dock_edge,
            open_spotlight,
            open_launcher,
            hide_window,
            task_manager,
            process_snapshot,
            tray_apps,
            restore_tray_app,
            kill_process,
            suspend_process,
            reveal_process,
            listening_ports,
            startup_entries,
            jump_destinations,
            open_path,
            set_profile,
            preview_windows,
            show_app_preview,
            show_preview_for_image,
            hide_app_preview,
            automation_meeting,
            automation_quota,
            ai_usage_snapshot,
            telemetry_snapshot,
            network_interfaces,
            ping_host,
            resolve_host,
            fetch_text,
            widget_storage_get,
            widget_storage_set,
            store_installed,
            store_install,
            store_install_url,
            store_uninstall,
            store_index,
            store_refresh,
            notify,
            open_settings,
            open_widget,
            toggle_hidden_apps,
            dismiss_host_window,
            open_widget_gallery,
            open_terminal,
            terminal_cwd,
            terminal_exec,
            show_dock_menu,
            show_app_menu,
            is_screen_capture_active
        ])
        .on_menu_event(|app, event| {
            let id = event.id().0.as_str();
            match id {
                "dock:launcher" => {
                    let handle = app.clone();
                    tauri::async_runtime::spawn(async move { open_launcher(handle).await });
                }
                "dock:spotlight" => {
                    let handle = app.clone();
                    tauri::async_runtime::spawn(async move { open_spotlight(handle).await });
                }
                "dock:taskmgr" => {
                    let handle = app.clone();
                    tauri::async_runtime::spawn(async move { task_manager(handle).await });
                }
                "dock:settings" => {
                    let handle = app.clone();
                    tauri::async_runtime::spawn(async move { open_settings(handle).await });
                }
                "dock:reset" => {
                    let _ = reset_config(app.clone());
                }
                "dock:taskbar" => {
                    restore_native_taskbar();
                }
                "dock:quit" => {
                    quit_app(app.clone());
                }
                _ if id.starts_with("app-open:") => {
                    let path = id.trim_start_matches("app-open:").to_string();
                    let _ = launch_app(path);
                }
                _ if id.starts_with("app-reveal:") => {
                    let path = id.trim_start_matches("app-reveal:").to_string();
                    let dir = std::path::Path::new(&path)
                        .parent()
                        .map(|p| p.to_string_lossy().into_owned())
                        .unwrap_or(path);
                    let _ = open_path(dir);
                }
                _ if id.starts_with("app-pin:") => {
                    let path = id.trim_start_matches("app-pin:").to_string();
                    let mut cfg = config::load(app);
                    cfg.pinned_apps.retain(|p| p.path != path);
                    cfg.pins_initialized = true;
                    config::save(app, &cfg);
                    use tauri::Emitter;
                    let _ = app.emit("glacier://pins", cfg.pinned_apps);
                }
                _ => {}
            }
        })
        .setup(|app| {
            let handle = app.handle().clone();
            let cfg = config::load(&handle);

            #[cfg(windows)]
            {
                if cfg.replace_taskbar {
                    if let Err(err) = win32::taskbar::hide() {
                        eprintln!("glacier: could not hide the native taskbar: {err}");
                    }
                    win32::taskbar::spawn_watchdog();
                } else if win32::taskbar::hides_taskbar() {
                    // A previous version may have left the taskbar hidden; an
                    // upgrade must bring it back without needing a reboot.
                    win32::taskbar::restore();
                }
                win32::monitors::spawn_display_watcher(handle.clone());
                win32::monitors::sync_docks(&handle);
                win32::hotkey::spawn(handle.clone());
                win32::profiles::spawn(handle.clone());
                win32::automations::spawn(handle.clone());
                win32::systray::install(&handle);
                win32::telemetry::spawn(handle.clone());

                // Pre-warm frequently summoned popups off-screen so opening a widget
                // or Spotlight reacts with zero cold WebView2 initialization lag.
                let warm_handle = handle.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(1400));
                    let warm_inner = warm_handle.clone();
                    let _ = warm_handle.run_on_main_thread(move || {
                        let _ = ensure_window_hidden(
                            &warm_inner,
                            "widget-flyout",
                            "Glacier Widget",
                            320.0,
                            240.0,
                            "",
                            false,
                        );
                        let _ = ensure_window_hidden(
                            &warm_inner,
                            "spotlight",
                            "Glacier Spotlight",
                            760.0,
                            480.0,
                            "",
                            false,
                        );
                        let _ = ensure_window_hidden(
                            &warm_inner,
                            "hidden-apps",
                            "Glacier Hidden Apps",
                            300.0,
                            360.0,
                            "",
                            false,
                        );
                        let _ = ensure_window_hidden(
                            &warm_inner,
                            "widget-gallery",
                            "Glacier Widgets",
                            840.0,
                            580.0,
                            "",
                            false,
                        );
                    });
                });
            }

            // Non-Windows builds (CI, future ports) still need a window. On
            // Windows the docks above replace the static config window.
            #[cfg(not(windows))]
            {
                let _ = &cfg;
                let _ = tauri::WebviewWindowBuilder::new(
                    &handle,
                    "dock",
                    tauri::WebviewUrl::App("index.html?dock=dock".into()),
                )
                .title("Glacier Dock")
                .transparent(true)
                .decorations(false)
                .always_on_top(true)
                .skip_taskbar(true)
                .focused(false)
                .inner_size(900.0, 120.0)
                .build();
            }

            let _ = handle;
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("failed to build Glacier Dock")
        .run(|_app, event| {
            if let RunEvent::Exit = event {
                restore_taskbar();
            }
        });
}
