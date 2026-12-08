#![windows_subsystem = "windows"]

mod config;
mod display;
mod hotkeys;
mod system;

use config::{AppConfig, ColorProfile, APP_NAME};
use display::{
    get_connected_displays, set_gamma_brightness_contrast, DisplayOption, NvApiController,
};
use eframe::egui::{
    self, Color32, FontData, FontDefinitions, FontFamily, RichText, Rounding, Stroke, Vec2,
};
use global_hotkey::GlobalHotKeyEvent;
use hotkeys::HotkeyController;
use std::os::windows::process::CommandExt;
use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};
use system::{
    extract_exe_name, generate_icon_rgba, get_active_process_name, is_startup_enabled,
    read_live_active_profile, set_startup, write_live_active_profile,
};
use tray_icon::menu::{Menu, MenuEvent, MenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, HANDLE};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_CONTROL, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_MENU, VK_RCONTROL, VK_RMENU,
    VK_RSHIFT, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, FindWindowW, GetForegroundWindow, MessageBoxW, PeekMessageW,
    SetForegroundWindow, ShowWindow, TranslateMessage, MB_ICONERROR, MB_OK, MSG, PM_REMOVE,
    SW_RESTORE, SW_SHOW,
};

const NVIDIA_GREEN: Color32 = Color32::from_rgb(118, 185, 0);
const BG_DARK: Color32 = Color32::from_rgb(18, 18, 18);
const TITLE_BG: Color32 = Color32::from_rgb(24, 24, 24);
const CARD_DARK: Color32 = Color32::from_rgb(28, 28, 28);
const WIDGET_BG: Color32 = Color32::from_rgb(42, 42, 42);
const CREATE_NO_WINDOW: u32 = 0x08000000;

fn acquire_instance_mutex(instance: &str) -> Result<(HANDLE, bool), String> {
    let mutex_name = format!("Local\\NVColorProfiles.{instance}");
    let mutex_name: Vec<u16> = mutex_name
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mutex = unsafe { CreateMutexW(None, false, PCWSTR(mutex_name.as_ptr())) }
        .map_err(|error| error.to_string())?;
    let already_running = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    Ok((mutex, already_running))
}

fn show_startup_error(error: &str) {
    let message: Vec<u16> = format!("Не удалось запустить фоновый процесс:\n{error}")
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let _ = MessageBoxW(
            None,
            windows::core::PCWSTR(message.as_ptr()),
            w!("NV Color Profiles"),
            MB_OK | MB_ICONERROR,
        );
    }
}

fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let is_uninst_exe = std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()))
        .map(|n| n.contains("uninst"))
        .unwrap_or(false);

    if is_uninst_exe || args.iter().any(|a| a == "--uninstall") {
        set_gamma_brightness_contrast(100, 100, 1.0, "ALL");
        NvApiController::new().set_vibrance(50, "ALL");
        let target_exe = args
            .iter()
            .skip(1)
            .find(|a| *a != "--uninstall")
            .map(|s| s.as_str());
        system::perform_full_uninstall(target_exe);
        return Ok(());
    }

    if args.iter().any(|a| a == "--ui") {
        let (_instance_mutex, already_running) = match acquire_instance_mutex("UI") {
            Ok(instance) => instance,
            Err(error) => {
                show_startup_error(&error);
                return Ok(());
            }
        };
        if already_running {
            focus_existing_ui();
            return Ok(());
        }
        run_ui_window()
    } else {
        let (_instance_mutex, already_running) = match acquire_instance_mutex("Daemon") {
            Ok(instance) => instance,
            Err(error) => {
                show_startup_error(&error);
                return Ok(());
            }
        };

        if already_running {
            let mut ui_child = None;
            open_or_focus_ui(&mut ui_child);
            return Ok(());
        }

        system::register_in_programs_and_features();
        run_background_daemon();
        Ok(())
    }
}
fn open_or_focus_ui(ui_child: &mut Option<Child>) {
    if focus_existing_ui() {
        return;
    }

    if let Some(ref mut child) = ui_child {
        if let Ok(None) = child.try_wait() {
            return;
        }
    }

    if let Ok(exe) = std::env::current_exe() {
        if let Ok(child) = Command::new(exe)
            .arg("--ui")
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
        {
            *ui_child = Some(child);
        }
    }
}

fn focus_existing_ui() -> bool {
    unsafe {
        if let Ok(hwnd) = FindWindowW(None, w!("NV Color Profiles")) {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = ShowWindow(hwnd, SW_RESTORE);
            let _ = SetForegroundWindow(hwnd);
            return true;
        }
    }
    false
}

fn run_background_daemon() {
    let config = AppConfig::load();
    let start_minimized = config.start_minimized;

    let init_name = config
        .manual_profile
        .clone()
        .unwrap_or_else(|| "Default".to_string());
    let init_prof = config.profiles.get(&init_name).cloned().unwrap_or_default();

    let nv_ctrl = Arc::new(NvApiController::new());
    set_gamma_brightness_contrast(
        init_prof.brightness,
        init_prof.contrast,
        init_prof.gamma,
        &init_prof.display,
    );
    nv_ctrl.set_vibrance(init_prof.vibrance, &init_prof.display);
    write_live_active_profile(&init_name);

    let hk_ctrl = Arc::new(Mutex::new(HotkeyController::new()));
    if let Ok(mut hk) = hk_ctrl.lock() {
        hk.reload(&config.profiles);
    }

    let config_state = Arc::new(Mutex::new(config));
    let active_applied = Arc::new(Mutex::new(init_name));
    let running = Arc::new(AtomicBool::new(true));
    let need_hk_reload = Arc::new(AtomicBool::new(false));

    let bg_cfg = Arc::clone(&config_state);
    let bg_reload_flag = Arc::clone(&need_hk_reload);
    let bg_active = Arc::clone(&active_applied);
    let bg_nv = Arc::clone(&nv_ctrl);
    let bg_run = Arc::clone(&running);

    std::thread::spawn(move || {
        let mut last_mtime: Option<SystemTime> = std::fs::metadata(AppConfig::config_path())
            .and_then(|m| m.modified())
            .ok();

        while bg_run.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(120));

            if let Ok(meta) = std::fs::metadata(AppConfig::config_path()) {
                if let Ok(mtime) = meta.modified() {
                    if last_mtime != Some(mtime) {
                        last_mtime = Some(mtime);
                        let fresh = AppConfig::load();
                        bg_reload_flag.store(true, Ordering::Relaxed);

                        if let Some(ref man_name) = fresh.manual_profile {
                            if let Some(prof) = fresh.profiles.get(man_name) {
                                set_gamma_brightness_contrast(
                                    prof.brightness,
                                    prof.contrast,
                                    prof.gamma,
                                    &prof.display,
                                );
                                bg_nv.set_vibrance(prof.vibrance, &prof.display);
                                *bg_active.lock().unwrap() = man_name.clone();
                                write_live_active_profile(man_name);
                            }
                        }
                        if let Ok(mut cfg_lock) = bg_cfg.lock() {
                            *cfg_lock = fresh;
                        }
                    }
                }
            }
            if bg_cfg.lock().unwrap().manual_profile.is_some() {
                continue;
            }

            let cur_hwnd = unsafe { GetForegroundWindow() };
            let our_hwnd =
                unsafe { FindWindowW(None, w!("NV Color Profiles")).unwrap_or_default() };

            if !our_hwnd.is_invalid() && our_hwnd == cur_hwnd {
                continue;
            }

            let active_exe = if cur_hwnd.0.is_null() {
                String::new()
            } else {
                get_active_process_name()
            };

            let mut apply_target: Option<(String, ColorProfile)> = None;

            if let Ok(cfg_lock) = bg_cfg.lock() {
                let mut matched = "Default".to_string();
                if !active_exe.is_empty() {
                    for (name, prof) in &cfg_lock.profiles {
                        if name == "Default" {
                            continue;
                        }
                        let target = prof.exe.trim();
                        if !target.is_empty()
                            && extract_exe_name(target).to_lowercase() == active_exe
                        {
                            matched = name.clone();
                            break;
                        }
                    }
                }

                let mut act_lock = bg_active.lock().unwrap();
                let live_now = read_live_active_profile();
                if matched != *act_lock || matched != live_now {
                    let prof = cfg_lock.profiles.get(&matched).cloned().unwrap_or_default();
                    *act_lock = matched.clone();
                    apply_target = Some((matched, prof));
                }
            }

            if let Some((name, prof)) = apply_target {
                set_gamma_brightness_contrast(
                    prof.brightness,
                    prof.contrast,
                    prof.gamma,
                    &prof.display,
                );
                bg_nv.set_vibrance(prof.vibrance, &prof.display);
                write_live_active_profile(&name);
            }
        }
    });

    let menu = Menu::new();
    let open_item = MenuItem::new("Open", true, None);
    let exit_item = MenuItem::new("Exit", true, None);
    let _ = menu.append(&open_item);
    let _ = menu.append(&exit_item);

    let _tray_icon = Icon::from_rgba(generate_icon_rgba(32), 32, 32)
        .ok()
        .and_then(|icon| {
            TrayIconBuilder::new()
                .with_menu(Box::new(menu))
                .with_menu_on_left_click(false)
                .with_tooltip(APP_NAME)
                .with_icon(icon)
                .build()
                .ok()
        });

    let open_id = open_item.id().clone();
    let exit_id = exit_item.id().clone();
    let ui_child: Arc<Mutex<Option<Child>>> = Arc::new(Mutex::new(None));

    if !start_minimized {
        if let Ok(mut child) = ui_child.lock() {
            open_or_focus_ui(&mut child);
        }
    }
    system::trim_memory();

    unsafe {
        let mut msg = MSG::default();
        while running.load(Ordering::Relaxed) {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            if need_hk_reload.swap(false, Ordering::Relaxed) {
                if let (Ok(cfg_lock), Ok(mut hk)) = (config_state.lock(), hk_ctrl.lock()) {
                    hk.reload(&cfg_lock.profiles);
                }
            }

            while let Ok(event) = MenuEvent::receiver().try_recv() {
                if event.id == open_id {
                    if let Ok(mut child) = ui_child.lock() {
                        open_or_focus_ui(&mut child);
                    }
                } else if event.id == exit_id {
                    running.store(false, Ordering::Relaxed);
                    if let Ok(mut child) = ui_child.lock() {
                        if let Some(ref mut c) = *child {
                            let _ = c.kill();
                        }
                    }
                    let def = config_state
                        .lock()
                        .unwrap()
                        .profiles
                        .get("Default")
                        .cloned()
                        .unwrap_or_default();
                    set_gamma_brightness_contrast(
                        def.brightness,
                        def.contrast,
                        def.gamma,
                        &def.display,
                    );
                    nv_ctrl.set_vibrance(def.vibrance, &def.display);
                    std::process::exit(0);
                }
            }

            while let Ok(ev) = TrayIconEvent::receiver().try_recv() {
                if matches!(
                    ev,
                    TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    }
                ) {
                    if let Ok(mut child) = ui_child.lock() {
                        open_or_focus_ui(&mut child);
                    }
                }
            }

            while let Ok(event) = GlobalHotKeyEvent::receiver().try_recv() {
                if event.state == global_hotkey::HotKeyState::Pressed {
                    let prof_name = hk_ctrl
                        .lock()
                        .ok()
                        .and_then(|hk| hk.get_profile_by_id(event.id).cloned());

                    if let Some(name) = prof_name {
                        let mut cfg_lock = config_state.lock().unwrap();
                        if let Some(cfg) = cfg_lock.profiles.get(&name).cloned() {
                            set_gamma_brightness_contrast(
                                cfg.brightness,
                                cfg.contrast,
                                cfg.gamma,
                                &cfg.display,
                            );
                            nv_ctrl.set_vibrance(cfg.vibrance, &cfg.display);
                            if name == "Default" {
                                cfg_lock.manual_profile = None;
                                *active_applied.lock().unwrap() = "Default".to_string();
                                write_live_active_profile("Default");
                            } else {
                                cfg_lock.manual_profile = Some(name.clone());
                                *active_applied.lock().unwrap() = name.clone();
                                write_live_active_profile(&name);
                            }
                            cfg_lock.save();
                        }
                    }
                }
            }

            std::thread::sleep(Duration::from_millis(25));
        }
    }
}
fn run_ui_window() -> eframe::Result<()> {
    let icon_rgba = generate_icon_rgba(128);
    let viewport = egui::ViewportBuilder::default()
        .with_title(APP_NAME)
        .with_inner_size(Vec2::new(530.0, 624.0))
        .with_resizable(false)
        .with_decorations(false)
        .with_transparent(true)
        .with_icon(egui::IconData {
            rgba: icon_rgba,
            width: 128,
            height: 128,
        });

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        APP_NAME,
        options,
        Box::new(|cc| Ok(Box::new(UiApp::new(cc)))),
    )
}
struct UiApp {
    config: AppConfig,
    nv_ctrl: NvApiController,
    title_icon: egui::TextureHandle,
    displays: Vec<DisplayOption>,
    selected_profile: String,
    live_active: String,
    exe_input: String,
    hotkey_input: String,
    display_input: String,
    brightness: i32,
    contrast: i32,
    gamma: f32,
    vibrance: i32,
    startup_enabled: bool,
    minimize_to_tray: bool,
    start_minimized: bool,
    trimmed_once: bool,
    was_focused: bool,
    status_override: Option<(String, Color32)>,
    last_mtime: Option<SystemTime>,
    last_live_poll: Instant,
    show_new_modal: bool,
    new_name: String,
    new_err: Option<String>,
    show_hk_modal: bool,
    rec_hk: String,
}
impl UiApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let mut visuals = egui::Visuals::dark();
        visuals.window_fill = BG_DARK;
        visuals.panel_fill = BG_DARK;
        visuals.widgets.noninteractive.bg_fill = CARD_DARK;
        visuals.widgets.inactive.bg_fill = WIDGET_BG;
        visuals.widgets.hovered.bg_fill = Color32::from_rgb(58, 58, 58);
        visuals.widgets.active.bg_fill = NVIDIA_GREEN;
        visuals.selection.bg_fill = NVIDIA_GREEN;
        visuals.selection.stroke = Stroke::new(1.0_f32, Color32::BLACK);
        cc.egui_ctx.set_visuals(visuals);

        if let Ok(font_bytes) = std::fs::read("C:\\Windows\\Fonts\\bahnschrift.ttf") {
            let mut fonts = FontDefinitions::default();
            fonts
                .font_data
                .insert("brand".to_owned(), FontData::from_owned(font_bytes));
            fonts
                .families
                .insert(FontFamily::Name("brand".into()), vec!["brand".to_owned()]);
            cc.egui_ctx.set_fonts(fonts);
        }

        let icon_rgba = generate_icon_rgba(64);
        let color_img = egui::ColorImage::from_rgba_unmultiplied([64, 64], &icon_rgba);
        let title_icon =
            cc.egui_ctx
                .load_texture("title_icon", color_img, egui::TextureOptions::LINEAR);

        let config = AppConfig::load();
        let live_active = read_live_active_profile();
        let start_name = config
            .manual_profile
            .clone()
            .unwrap_or_else(|| "Default".to_string());
        let prof = config
            .profiles
            .get(&start_name)
            .cloned()
            .unwrap_or_default();
        let minimize_to_tray = config.minimize_to_tray;
        let start_minimized = config.start_minimized;
        let last_mtime = std::fs::metadata(AppConfig::config_path())
            .and_then(|m| m.modified())
            .ok();

        Self {
            config,
            nv_ctrl: NvApiController::new(),
            title_icon,
            displays: get_connected_displays(),
            selected_profile: start_name.clone(),
            live_active,
            exe_input: if start_name == "Default" {
                String::new()
            } else {
                prof.exe.clone()
            },
            hotkey_input: prof.hotkey,
            display_input: prof.display,
            brightness: prof.brightness,
            contrast: prof.contrast,
            gamma: prof.gamma,
            vibrance: prof.vibrance,
            startup_enabled: is_startup_enabled(),
            minimize_to_tray,
            start_minimized,
            trimmed_once: false,
            was_focused: true,
            status_override: None,
            last_mtime,
            last_live_poll: Instant::now(),
            show_new_modal: false,
            new_name: String::new(),
            new_err: None,
            show_hk_modal: false,
            rec_hk: String::new(),
        }
    }
    fn select_profile(&mut self, name: &str) {
        let prof = self.config.profiles.get(name).cloned().unwrap_or_default();
        self.selected_profile = name.to_string();
        self.exe_input = if name == "Default" {
            String::new()
        } else {
            prof.exe.clone()
        };
        self.hotkey_input = prof.hotkey.clone();
        self.display_input = prof.display.clone();
        self.brightness = prof.brightness;
        self.contrast = prof.contrast;
        self.gamma = prof.gamma;
        self.vibrance = prof.vibrance;
        self.status_override = None;
        self.apply_live();
        write_live_active_profile(name);
        self.live_active = name.to_string();
    }

    fn apply_live(&self) {
        set_gamma_brightness_contrast(
            self.brightness,
            self.contrast,
            self.gamma,
            &self.display_input,
        );
        self.nv_ctrl
            .set_vibrance(self.vibrance, &self.display_input);
    }

    fn save_config_sync(&mut self) {
        self.config.save();
        self.last_mtime = std::fs::metadata(AppConfig::config_path())
            .and_then(|m| m.modified())
            .ok();
    }
}

fn poll_winapi_hotkey() -> Option<String> {
    unsafe {
        let ctrl = (GetAsyncKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0
            || (GetAsyncKeyState(VK_LCONTROL.0 as i32) as u16 & 0x8000) != 0
            || (GetAsyncKeyState(VK_RCONTROL.0 as i32) as u16 & 0x8000) != 0;
        let alt = (GetAsyncKeyState(VK_MENU.0 as i32) as u16 & 0x8000) != 0
            || (GetAsyncKeyState(VK_LMENU.0 as i32) as u16 & 0x8000) != 0
            || (GetAsyncKeyState(VK_RMENU.0 as i32) as u16 & 0x8000) != 0;
        let shift = (GetAsyncKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0
            || (GetAsyncKeyState(VK_LSHIFT.0 as i32) as u16 & 0x8000) != 0
            || (GetAsyncKeyState(VK_RSHIFT.0 as i32) as u16 & 0x8000) != 0;

        let mut main_key: Option<String> = None;

        for vk in 0x70..=0x7B {
            if (GetAsyncKeyState(vk) as u16 & 0x8000) != 0 {
                main_key = Some(format!("f{}", vk - 0x6F));
                break;
            }
        }
        if main_key.is_none() {
            for vk in 0x30..=0x39 {
                if (GetAsyncKeyState(vk) as u16 & 0x8000) != 0 {
                    main_key = Some(format!("digit{}", (vk as u8) as char));
                    break;
                }
            }
        }
        if main_key.is_none() {
            for vk in 0x41..=0x5A {
                if (GetAsyncKeyState(vk) as u16 & 0x8000) != 0 {
                    main_key = Some(format!("key{}", ((vk as u8) as char).to_ascii_lowercase()));
                    break;
                }
            }
        }
        if main_key.is_none() {
            for vk in 0x60..=0x69 {
                if (GetAsyncKeyState(vk) as u16 & 0x8000) != 0 {
                    main_key = Some(format!("num{}", vk - 0x60));
                    break;
                }
            }
        }

        if let Some(k) = main_key {
            let mut parts = Vec::new();
            if ctrl {
                parts.push("ctrl".to_string());
            }
            if alt {
                parts.push("alt".to_string());
            }
            if shift {
                parts.push("shift".to_string());
            }
            parts.push(k);
            return Some(parts.join("+"));
        }
    }
    None
}
impl eframe::App for UiApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        ctx.request_repaint_after(Duration::from_millis(100));

        if !self.trimmed_once {
            self.trimmed_once = true;
            system::trim_memory();
            unsafe {
                if let Ok(hwnd) = FindWindowW(None, w!("NV Color Profiles")) {
                    let pref: u32 = 2; // DWMWCP_ROUND
                    let _ = DwmSetWindowAttribute(
                        hwnd,
                        DWMWA_WINDOW_CORNER_PREFERENCE,
                        &pref as *const _ as *const _,
                        std::mem::size_of::<u32>() as u32,
                    );
                }
            }
        }

        if ctx.input(|i| i.viewport().close_requested()) && !self.minimize_to_tray {
            let _ = std::process::Command::new("taskkill")
                .args(["/F", "/IM", "NVColorProfiles.exe"])
                .creation_flags(CREATE_NO_WINDOW)
                .spawn();
        }

        let is_focused = ctx.input(|i| i.focused);
        if is_focused && !self.was_focused && self.config.manual_profile.is_none() {
            self.apply_live();
            write_live_active_profile(&self.selected_profile);
            self.live_active = self.selected_profile.clone();
        }
        self.was_focused = is_focused;

        if self.last_live_poll.elapsed() >= Duration::from_millis(80) {
            self.last_live_poll = Instant::now();
            self.live_active = read_live_active_profile();
        }

        if let Ok(meta) = std::fs::metadata(AppConfig::config_path()) {
            if let Ok(mtime) = meta.modified() {
                if self.last_mtime != Some(mtime) {
                    self.last_mtime = Some(mtime);
                    self.config = AppConfig::load();
                    self.status_override = None;
                    if let Some(ref man) = self.config.manual_profile.clone() {
                        self.select_profile(man);
                    } else {
                        self.select_profile("Default");
                    }
                }
            }
        }

        egui::TopBottomPanel::top("custom_title_bar")
            .exact_height(38.0)
            .frame(
                egui::Frame::none()
                    .fill(TITLE_BG)
                    .inner_margin(egui::Margin::symmetric(14.0, 0.0)),
            )
            .show(ctx, |ui| {
                let bar_rect = ui.max_rect();
                let cy = bar_rect.center().y;

                let drag_resp = ui.interact(
                    bar_rect.shrink2(Vec2::new(68.0, 0.0)),
                    ui.id().with("title_drag"),
                    egui::Sense::drag(),
                );
                if drag_resp.drag_started_by(egui::PointerButton::Primary) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }

                let icon_rect = egui::Rect::from_center_size(
                    egui::pos2(bar_rect.left() + 10.0, cy),
                    Vec2::splat(20.0),
                );
                ui.painter().image(
                    self.title_icon.id(),
                    icon_rect,
                    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    Color32::WHITE,
                );

                let brand_font = egui::FontId::new(16.5, FontFamily::Name("brand".into()));
                let nv_galley = ui.painter().layout_no_wrap(
                    "NV ".to_string(),
                    brand_font.clone(),
                    NVIDIA_GREEN,
                );
                let nv_w = nv_galley.size().x;
                let text_x = icon_rect.right() + 4.5;

                ui.painter().galley(
                    egui::pos2(text_x, cy - nv_galley.size().y * 0.5 + 1.5),
                    nv_galley,
                    NVIDIA_GREEN,
                );
                ui.painter().text(
                    egui::pos2(text_x + nv_w, cy + 1.5),
                    egui::Align2::LEFT_CENTER,
                    "COLOR PROFILES",
                    brand_font,
                    Color32::from_rgb(235, 235, 235),
                );

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let (close_rect, close_resp) =
                        ui.allocate_exact_size(Vec2::new(28.0, 24.0), egui::Sense::click());
                    if close_resp.hovered() {
                        ui.painter().rect_filled(
                            close_rect,
                            Rounding::same(4.0),
                            Color32::from_rgb(196, 43, 28),
                        );
                    }
                    let c = close_rect.center();
                    let stroke_c = Stroke::new(1.5_f32, Color32::from_rgb(230, 230, 230));
                    ui.painter().line_segment(
                        [c + Vec2::new(-4.5, -4.5), c + Vec2::new(4.5, 4.5)],
                        stroke_c,
                    );
                    ui.painter().line_segment(
                        [c + Vec2::new(4.5, -4.5), c + Vec2::new(-4.5, 4.5)],
                        stroke_c,
                    );
                    if close_resp.clicked() {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }

                    ui.add_space(2.0);

                    let (min_rect, min_resp) =
                        ui.allocate_exact_size(Vec2::new(28.0, 24.0), egui::Sense::click());
                    if min_resp.hovered() {
                        ui.painter().rect_filled(
                            min_rect,
                            Rounding::same(4.0),
                            Color32::from_rgb(48, 48, 48),
                        );
                    }
                    let m = min_rect.center();
                    ui.painter().line_segment(
                        [m + Vec2::new(-5.0, 0.0), m + Vec2::new(5.0, 0.0)],
                        stroke_c,
                    );
                    if min_resp.clicked() {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                    }
                });
            });
        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(BG_DARK).inner_margin(16.0))
            .show(ctx, |ui| {
                // 1. Выбор профиля
                card_frame().show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.set_height(28.0);
                        ui.label(RichText::new("Profile:").strong());
                        let names: Vec<String> = self.config.profiles.keys().cloned().collect();
                        let mut next_sel = None;
                        let combo_w = (ui.available_width() - 166.0).max(150.0);
                        egui::ComboBox::from_id_salt("prof_sel")
                            .selected_text(&self.selected_profile)
                            .width(combo_w)
                            .show_ui(ui, |ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                ui.visuals_mut().widgets.hovered.bg_stroke = Stroke::NONE;
                                ui.visuals_mut().widgets.hovered.expansion = 0.0;
                                ui.visuals_mut().widgets.inactive.expansion = 0.0;
                                ui.visuals_mut().widgets.active.expansion = 0.0;
                                let w = ui.available_width();
                                for n in &names {
                                    if ui
                                        .add_sized(
                                            [w, 17.0],
                                            egui::SelectableLabel::new(
                                                &self.selected_profile == n,
                                                RichText::new(n).size(12.5),
                                            ),
                                        )
                                        .clicked()
                                    {
                                        next_sel = Some(n.clone());
                                    }
                                }
                            });
                        if let Some(chosen) = next_sel {
                            if self.config.manual_profile.is_some() {
                                self.config.manual_profile = Some(chosen.clone());
                                self.save_config_sync();
                            }
                            self.select_profile(&chosen);
                        }

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let can_del = self.selected_profile != "Default";
                            if ui
                                .add_enabled(
                                    can_del,
                                    egui::Button::new("Delete").min_size(Vec2::new(75.0, 28.0)),
                                )
                                .clicked()
                            {
                                if self.config.manual_profile.as_deref()
                                    == Some(&self.selected_profile)
                                {
                                    self.config.manual_profile = None;
                                }
                                self.config.profiles.remove(&self.selected_profile);
                                self.save_config_sync();
                                self.select_profile("Default");
                            }

                            if green_button(ui, "+ New", 75.0).clicked() {
                                self.new_name.clear();
                                self.new_err = None;
                                self.show_new_modal = true;
                            }
                        });
                    });
                });

                ui.add_space(7.0);

                // 2. Привязка к .exe, горячей клавише и монитору
                card_frame().show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.visuals_mut().widgets.inactive.expansion = 0.0;
                    ui.visuals_mut().widgets.hovered.expansion = 0.0;
                    ui.visuals_mut().widgets.active.expansion = 0.0;
                    let is_def = self.selected_profile == "Default";
                    let label_w = 74.0;
                    let btn_w = 75.0;

                    ui.horizontal(|ui| {
                        ui.allocate_ui_with_layout(
                            Vec2::new(label_w, 24.0),
                            egui::Layout::left_to_right(egui::Align::Center),
                            |ui| {
                                ui.set_min_width(label_w);
                                ui.label("App (.exe):");
                            },
                        );
                        let input_w = ui.available_width() - btn_w - 8.0;
                        if is_def {
                            ui.add_enabled(
                                false,
                                egui::TextEdit::singleline(&mut "Entire Screen (Global)")
                                    .margin(Vec2::new(8.0, 4.0))
                                    .desired_width(input_w - 16.0),
                            );
                        } else {
                            ui.add(
                                egui::TextEdit::singleline(&mut self.exe_input)
                                    .hint_text("e.g. PioneerGame.exe")
                                    .margin(Vec2::new(8.0, 4.0))
                                    .desired_width(input_w - 16.0),
                            );
                        }
                        if ui
                            .add_enabled(
                                !is_def,
                                egui::Button::new("Browse").min_size(Vec2::new(btn_w, 24.0)),
                            )
                            .clicked()
                        {
                            if let Some(p) = rfd::FileDialog::new()
                                .add_filter("Executable", &["exe"])
                                .pick_file()
                            {
                                if let Some(f) = p.file_name().and_then(|n| n.to_str()) {
                                    self.exe_input = f.to_string();
                                }
                            }
                        }
                    });

                    ui.add_space(6.0);

                    ui.horizontal(|ui| {
                        ui.allocate_ui_with_layout(
                            Vec2::new(label_w, 24.0),
                            egui::Layout::left_to_right(egui::Align::Center),
                            |ui| {
                                ui.set_min_width(label_w);
                                ui.label("Hotkey:");
                            },
                        );
                        let hk_w = ui.available_width() - btn_w - 8.0;
                        let hk_txt = if self.hotkey_input.is_empty() {
                            RichText::new("None (Click to set)").color(Color32::GRAY)
                        } else {
                            let clean = self
                                .hotkey_input
                                .to_uppercase()
                                .replace("DIGIT", "")
                                .replace("KEY", "");
                            RichText::new(clean).color(NVIDIA_GREEN).strong()
                        };
                        if ui
                            .add(egui::Button::new(hk_txt).min_size(Vec2::new(hk_w, 24.0)))
                            .clicked()
                        {
                            self.rec_hk = self.hotkey_input.clone();
                            self.show_hk_modal = true;
                        }
                        if ui
                            .add(egui::Button::new("Clear").min_size(Vec2::new(btn_w, 24.0)))
                            .clicked()
                        {
                            self.hotkey_input.clear();
                        }
                    });

                    ui.add_space(6.0);

                    ui.horizontal(|ui| {
                        ui.allocate_ui_with_layout(
                            Vec2::new(label_w, 24.0),
                            egui::Layout::left_to_right(egui::Align::Center),
                            |ui| {
                                ui.set_min_width(label_w);
                                ui.label("Display:");
                            },
                        );
                        let disp_w = ui.available_width();
                        if is_def {
                            ui.add_enabled(
                                false,
                                egui::TextEdit::singleline(&mut "All Displays")
                                    .margin(Vec2::new(8.0, 4.0))
                                    .desired_width(disp_w - 16.0),
                            );
                        } else {
                            let current_disp_label = self
                                .displays
                                .iter()
                                .find(|d| d.id.eq_ignore_ascii_case(&self.display_input))
                                .map(|d| d.label.clone())
                                .unwrap_or_else(|| "All Displays".to_string());

                            let mut disp_changed = false;
                            let cb = egui::ComboBox::from_id_salt("disp_sel")
                                .selected_text(current_disp_label)
                                .width(disp_w)
                                .show_ui(ui, |ui| {
                                    ui.spacing_mut().item_spacing.y = 2.0;
                                    ui.visuals_mut().widgets.hovered.bg_stroke = Stroke::NONE;
                                    let w = ui.available_width();
                                    for d in &self.displays {
                                        if ui
                                            .add_sized(
                                                [w, 17.0],
                                                egui::SelectableLabel::new(
                                                    self.display_input.eq_ignore_ascii_case(&d.id),
                                                    RichText::new(&d.label).size(12.5),
                                                ),
                                            )
                                            .clicked()
                                        {
                                            self.display_input = d.id.clone();
                                            disp_changed = true;
                                        }
                                    }
                                });

                            if cb.response.clicked() {
                                self.displays = get_connected_displays();
                            }
                            if disp_changed {
                                self.apply_live();
                            }
                        }
                    });
                });

                ui.add_space(7.0);

                // 3. Переключатель режимов Auto Mode / Manual Mode
                card_frame().show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.set_height(28.0);
                        ui.label(RichText::new("Work Mode:").strong());
                        ui.add_space(8.0);
                        let is_manual = self.config.manual_profile.is_some();
                        let mode_btn_w = (ui.available_width() - 8.0) * 0.5;

                        let auto_btn = if !is_manual {
                            egui::Button::new(
                                RichText::new("Auto Mode").color(Color32::BLACK).strong(),
                            )
                            .fill(NVIDIA_GREEN)
                        } else {
                            egui::Button::new("Auto Mode").fill(WIDGET_BG)
                        };

                        if ui
                            .add(auto_btn.min_size(Vec2::new(mode_btn_w, 28.0)))
                            .clicked()
                        {
                            self.config.manual_profile = None;
                            self.save_config_sync();
                            self.status_override = None;
                        }

                        let manual_btn = if is_manual {
                            egui::Button::new(
                                RichText::new("Manual Mode").color(Color32::BLACK).strong(),
                            )
                            .fill(NVIDIA_GREEN)
                        } else {
                            egui::Button::new("Manual Mode").fill(WIDGET_BG)
                        };

                        if ui
                            .add(manual_btn.min_size(Vec2::new(mode_btn_w, 28.0)))
                            .clicked()
                        {
                            self.config.manual_profile = Some(self.selected_profile.clone());
                            self.save_config_sync();
                            self.apply_live();
                            self.status_override = None;
                        }
                    });
                });

                ui.add_space(7.0);

                // 4. Ползунки настройки цвета
                card_frame().show(ui, |ui| {
                    let mut chg = false;
                    chg |= draw_int_slider(ui, "Brightness", &mut self.brightness, 50..=150, "%");
                    chg |= draw_int_slider(ui, "Contrast", &mut self.contrast, 50..=150, "%");
                    chg |= draw_gamma_slider(ui, "Gamma", &mut self.gamma);
                    chg |= draw_int_slider(
                        ui,
                        "Digital Vibrance (%)",
                        &mut self.vibrance,
                        0..=100,
                        "%",
                    );
                    if chg {
                        self.apply_live();
                    }

                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        if green_button(ui, "Save Preset", 220.0).clicked() {
                            let name = self.selected_profile.clone();
                            let exe_v = if name == "Default" {
                                String::new()
                            } else {
                                self.exe_input.trim().to_string()
                            };
                            let disp_v = if name == "Default" {
                                "ALL".to_string()
                            } else {
                                self.display_input.clone()
                            };
                            let prof = ColorProfile {
                                exe: exe_v,
                                hotkey: self.hotkey_input.trim().to_lowercase(),
                                display: disp_v,
                                brightness: self.brightness,
                                contrast: self.contrast,
                                gamma: (self.gamma * 100.0).round() / 100.0,
                                vibrance: self.vibrance,
                            };
                            self.config.profiles.insert(name.clone(), prof);
                            self.save_config_sync();
                            self.status_override =
                                Some((format!("Preset '{}' saved!", name), NVIDIA_GREEN));
                        }

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .add(
                                    egui::Button::new("Reset to Default")
                                        .min_size(Vec2::new(220.0, 28.0)),
                                )
                                .clicked()
                            {
                                self.brightness = 100;
                                self.contrast = 100;
                                self.gamma = 1.0;
                                self.vibrance = 50;
                                self.apply_live();
                            }
                        });
                    });
                });

                ui.add_space(10.0);

                // 5. Три симметричные колонки: Run at startup -> Start in tray -> Close to tray
                ui.columns(3, |cols| {
                    cols[0].vertical_centered(|ui| {
                        if ui
                            .checkbox(&mut self.startup_enabled, "Run at startup")
                            .changed()
                        {
                            if let Err(e) = set_startup(self.startup_enabled) {
                                self.startup_enabled = !self.startup_enabled;
                                self.status_override =
                                    Some((format!("Startup error: {}", e), Color32::LIGHT_RED));
                            }
                        }
                    });
                    cols[1].vertical_centered(|ui| {
                        if ui
                            .checkbox(&mut self.start_minimized, "Start in tray")
                            .changed()
                        {
                            self.config.start_minimized = self.start_minimized;
                            self.save_config_sync();
                        }
                    });
                    cols[2].vertical_centered(|ui| {
                        if ui
                            .checkbox(&mut self.minimize_to_tray, "Close to tray")
                            .changed()
                        {
                            self.config.minimize_to_tray = self.minimize_to_tray;
                            self.save_config_sync();
                        }
                    });
                });

                ui.add_space(10.0);

                // 6. Живая строка состояния
                ui.vertical_centered(|ui| {
                    if let Some((ref msg, col)) = self.status_override {
                        ui.label(RichText::new(msg).color(col).size(12.5));
                    } else if let Some(ref man_prof) = self.config.manual_profile {
                        ui.label(
                            RichText::new(format!("Mode: Manual | Active: {}", man_prof))
                                .color(NVIDIA_GREEN)
                                .size(12.5),
                        );
                    } else {
                        let col = if self.live_active != "Default" {
                            NVIDIA_GREEN
                        } else {
                            Color32::GRAY
                        };
                        ui.label(
                            RichText::new(format!("Mode: Auto | Active: {}", self.live_active))
                                .color(col)
                                .size(12.5),
                        );
                    }
                });
            });
        // Модальное окно нового профиля
        if self.show_new_modal {
            egui::Window::new("New Profile")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    ui.label("Enter new profile name:");
                    ui.add_space(6.0);
                    ui.add(egui::TextEdit::singleline(&mut self.new_name).desired_width(260.0));
                    if let Some(ref err) = self.new_err {
                        ui.label(RichText::new(err).color(Color32::LIGHT_RED).size(12.0));
                    }
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if green_button(ui, "Create", 110.0).clicked() {
                            let n = self.new_name.trim().to_string();
                            if n.is_empty() || self.config.profiles.contains_key(&n) {
                                self.new_err = Some("Invalid name or already exists.".to_string());
                            } else {
                                self.config
                                    .profiles
                                    .insert(n.clone(), ColorProfile::default());
                                self.save_config_sync();
                                self.show_new_modal = false;
                                self.select_profile(&n);
                            }
                        }
                        if ui
                            .add(egui::Button::new("Cancel").min_size(Vec2::new(110.0, 28.0)))
                            .clicked()
                        {
                            self.show_new_modal = false;
                        }
                    });
                });
        }

        // Модальное окно записи горячих клавиш
        if self.show_hk_modal {
            ctx.request_repaint_after(Duration::from_millis(40));
            if let Some(combo) = poll_winapi_hotkey() {
                self.rec_hk = combo;
            }

            egui::Window::new("Record Hotkey")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    ui.vertical_centered(|ui| {
                        ui.label("Press any key combination (e.g. Ctrl + F1)");
                        ui.add_space(8.0);
                        let disp = if self.rec_hk.is_empty() {
                            "Waiting for keys...".to_string()
                        } else {
                            self.rec_hk
                                .to_uppercase()
                                .replace("DIGIT", "")
                                .replace("KEY", "")
                        };
                        ui.label(RichText::new(disp).size(16.0).strong().color(NVIDIA_GREEN));
                        ui.add_space(12.0);
                        ui.horizontal(|ui| {
                            if green_button(ui, "Accept", 110.0).clicked() {
                                self.hotkey_input = self.rec_hk.clone();
                                self.show_hk_modal = false;
                            }
                            if ui
                                .add(egui::Button::new("Cancel").min_size(Vec2::new(110.0, 28.0)))
                                .clicked()
                            {
                                self.show_hk_modal = false;
                            }
                        });
                    });
                });
        }
    }
}

fn card_frame() -> egui::Frame {
    egui::Frame::none()
        .fill(CARD_DARK)
        .rounding(Rounding::same(10.0))
        .inner_margin(12.0)
}

fn green_button(ui: &mut egui::Ui, label: &str, width: f32) -> egui::Response {
    let btn = egui::Button::new(RichText::new(label).color(Color32::BLACK).strong())
        .fill(NVIDIA_GREEN)
        .min_size(Vec2::new(width, 28.0));
    let resp = ui.add(btn);
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

fn nvidia_slider_bar(ui: &mut egui::Ui, t: &mut f32) -> bool {
    let desired_size = Vec2::new(ui.available_width(), 20.0);
    let (rect, mut resp) = ui.allocate_exact_size(desired_size, egui::Sense::click_and_drag());

    if resp.hovered() || resp.dragged() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    let handle_r = 6.5_f32;
    let track_h = 3.5_f32;
    let left_x = rect.left();
    let right_x = rect.right();
    let track_w = (right_x - left_x).max(1.0);
    let cy = rect.center().y;

    let mut changed = false;
    if resp.dragged() || resp.clicked() {
        if let Some(pos) = resp.interact_pointer_pos() {
            let new_t = ((pos.x - left_x) / track_w).clamp(0.0, 1.0);
            if (new_t - *t).abs() > f32::EPSILON {
                *t = new_t;
                changed = true;
                resp.mark_changed();
            }
        }
    }

    let thumb_x = left_x + (*t).clamp(0.0, 1.0) * track_w;

    let bg_track = egui::Rect::from_min_max(
        egui::pos2(left_x, cy - track_h * 0.5),
        egui::pos2(right_x, cy + track_h * 0.5),
    );
    ui.painter().rect_filled(
        bg_track,
        Rounding::same(track_h * 0.5),
        Color32::from_rgb(66, 66, 66),
    );

    if thumb_x > left_x {
        let active_track = egui::Rect::from_min_max(
            egui::pos2(left_x, cy - track_h * 0.5),
            egui::pos2(thumb_x, cy + track_h * 0.5),
        );
        ui.painter()
            .rect_filled(active_track, Rounding::same(track_h * 0.5), NVIDIA_GREEN);
    }

    if resp.hovered() || resp.dragged() {
        ui.painter().circle_filled(
            egui::pos2(thumb_x, cy),
            handle_r + 3.5,
            Color32::from_rgba_unmultiplied(118, 185, 0, 55),
        );
    }
    ui.painter()
        .circle_filled(egui::pos2(thumb_x, cy), handle_r, NVIDIA_GREEN);

    changed
}

fn draw_int_slider(
    ui: &mut egui::Ui,
    label: &str,
    val: &mut i32,
    range: std::ops::RangeInclusive<i32>,
    suffix: &str,
) -> bool {
    ui.horizontal(|ui| {
        ui.label(label);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(
                RichText::new(format!("{}{}", val, suffix))
                    .color(NVIDIA_GREEN)
                    .strong(),
            );
        });
    });

    let min = *range.start() as f32;
    let max = *range.end() as f32;
    let mut t = ((*val as f32 - min) / (max - min)).clamp(0.0, 1.0);
    if nvidia_slider_bar(ui, &mut t) {
        let next = (min + t * (max - min)).round() as i32;
        if next != *val {
            *val = next;
            return true;
        }
    }
    false
}

fn draw_gamma_slider(ui: &mut egui::Ui, label: &str, val: &mut f32) -> bool {
    ui.horizontal(|ui| {
        ui.label(label);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(
                RichText::new(format!("{:.2}", val))
                    .color(NVIDIA_GREEN)
                    .strong(),
            );
        });
    });

    let min = 0.40_f32;
    let max = 2.80_f32;
    let mut t = ((*val - min) / (max - min)).clamp(0.0, 1.0);
    if nvidia_slider_bar(ui, &mut t) {
        let next = ((min + t * (max - min)) * 100.0).round() / 100.0;
        if (next - *val).abs() > 0.001 {
            *val = next;
            return true;
        }
    }
    false
}
