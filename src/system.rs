use crate::config::AppConfig;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    DIB_RGB_COLORS,
};
use windows::Win32::System::ProcessStatus::EmptyWorkingSet;
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyW, RegDeleteTreeW, RegDeleteValueW, RegGetValueW, RegSetValueExW,
    HKEY, HKEY_CURRENT_USER, REG_DWORD, REG_SZ, RRF_RT_REG_SZ,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, QueryFullProcessImageNameW, SetProcessWorkingSetSize,
    PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconFromResourceEx, DestroyIcon, GetForegroundWindow, GetIconInfo,
    GetWindowThreadProcessId, ICONINFO, LR_DEFAULTCOLOR,
};

const UNINSTALL_SUBKEY: PCWSTR =
    w!("Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\NVColorProfiles");

fn startup_vbs_path() -> Option<PathBuf> {
    std::env::var("APPDATA").ok().map(|appdata| {
        PathBuf::from(appdata)
            .join("Microsoft\\Windows\\Start Menu\\Programs\\Startup\\NVColorProfiles.vbs")
    })
}

pub fn is_startup_enabled() -> bool {
    let subkey = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
    let val_name = w!("NVColorProfiles");
    let mut size = 0u32;
    let in_reg = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey,
            val_name,
            RRF_RT_REG_SZ,
            None,
            None,
            Some(&mut size),
        )
        .is_ok()
    };
    let in_folder = startup_vbs_path().map(|p| p.exists()).unwrap_or(false);
    in_reg || in_folder
}

pub fn set_startup(enable: bool) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe_str = format!("\"{}\"", exe.display());
    let subkey = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
    let val_name = w!("NVColorProfiles");

    let mut reg_ok = false;
    unsafe {
        let mut hkey = HKEY::default();
        if RegCreateKeyW(HKEY_CURRENT_USER, subkey, &mut hkey).is_ok() {
            if enable {
                set_reg_sz(hkey, val_name, &exe_str);
            } else {
                let _ = RegDeleteValueW(hkey, val_name);
            }
            let _ = RegCloseKey(hkey);
            reg_ok = true;
        }
    }

    if let Some(vbs_path) = startup_vbs_path() {
        if enable && !reg_ok {
            let script = format!(
                "Set WshShell = CreateObject(\"WScript.Shell\")\r\nWshShell.Run \"\"\"{}\"\"\", 0, False\r\n",
                exe.display()
            );
            std::fs::write(&vbs_path, script)
                .map_err(|e| format!("Startup folder error: {}", e))?;
            return Ok(());
        } else if !enable && vbs_path.exists() {
            let _ = std::fs::remove_file(&vbs_path);
        }
    }

    if enable && !reg_ok {
        return Err("Registry access denied".to_string());
    }
    Ok(())
}

pub fn trim_memory() {
    unsafe {
        let proc = GetCurrentProcess();
        let _ = SetProcessWorkingSetSize(proc, usize::MAX, usize::MAX);
        let _ = EmptyWorkingSet(proc);
    }
}

pub fn extract_exe_name(input: &str) -> String {
    let trimmed = input.trim().trim_matches('"');
    Path::new(trimmed)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(trimmed)
        .to_lowercase()
}

pub fn get_foreground_exe_name() -> Option<String> {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return None;
        }
        let Ok(proc) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return None;
        };
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            proc,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(proc);
        if !ok || len == 0 {
            return None;
        }
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        Path::new(&full)
            .file_name()
            .and_then(|n| n.to_str())
            .map(|s| s.to_lowercase())
    }
}

pub fn get_active_process_name() -> String {
    get_foreground_exe_name().unwrap_or_default()
}

fn live_state_path() -> PathBuf {
    AppConfig::config_dir().join("live_active.txt")
}

fn legacy_live_state_path() -> Option<PathBuf> {
    std::env::var("APPDATA")
        .ok()
        .map(|a| PathBuf::from(a).join("NVColorProfiles\\live_active.txt"))
}

pub fn write_live_active_profile(name: &str) {
    let path = live_state_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if std::fs::write(path, name).is_ok() {
        if let Some(legacy_path) = legacy_live_state_path() {
            let _ = std::fs::remove_file(&legacy_path);
            if let Some(legacy_dir) = legacy_path.parent() {
                let _ = std::fs::remove_dir(legacy_dir);
            }
        }
    }
}

pub fn read_live_active_profile() -> String {
    std::fs::read_to_string(live_state_path())
        .ok()
        .or_else(|| legacy_live_state_path().and_then(|path| std::fs::read_to_string(path).ok()))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Default".to_string())
}
unsafe fn set_reg_sz(hkey: HKEY, name: PCWSTR, val: &str) {
    let wide: Vec<u16> = val.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2);
    let _ = RegSetValueExW(hkey, name, 0, REG_SZ, Some(bytes));
}

unsafe fn set_reg_dword(hkey: HKEY, name: PCWSTR, val: u32) {
    let bytes = val.to_le_bytes();
    let _ = RegSetValueExW(hkey, name, 0, REG_DWORD, Some(&bytes));
}

pub fn register_in_programs_and_features() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let exe_str = exe.display().to_string();
    let install_dir = exe
        .parent()
        .map(|p| p.display().to_string())
        .unwrap_or_default();

    let uninst_exe = std::env::temp_dir().join("nvcp_uninst.exe");
    let _ = std::fs::copy(&exe, &uninst_exe);
    let uninstall_cmd = format!("\"{}\" --uninstall \"{}\"", uninst_exe.display(), exe_str);

    unsafe {
        let mut hkey = HKEY::default();
        if RegCreateKeyW(HKEY_CURRENT_USER, UNINSTALL_SUBKEY, &mut hkey).is_ok() {
            set_reg_sz(hkey, w!("DisplayName"), "NV Color Profiles");
            set_reg_sz(hkey, w!("DisplayIcon"), &exe_str);
            set_reg_sz(hkey, w!("DisplayVersion"), "2.0.0");
            set_reg_sz(hkey, w!("Publisher"), "glandemor");
            set_reg_sz(hkey, w!("InstallLocation"), &install_dir);
            set_reg_sz(hkey, w!("UninstallString"), &uninstall_cmd);
            set_reg_sz(hkey, w!("QuietUninstallString"), &uninstall_cmd);
            set_reg_dword(hkey, w!("EstimatedSize"), 5120);
            set_reg_dword(hkey, w!("NoModify"), 1);
            set_reg_dword(hkey, w!("NoRepair"), 1);
            let _ = RegCloseKey(hkey);
        }
    }
}

pub fn perform_full_uninstall(target_exe: Option<&str>) {
    let _ = Command::new("taskkill")
        .args(["/F", "/IM", "NVColorProfiles.exe"])
        .creation_flags(0x08000000)
        .status();
    std::thread::sleep(std::time::Duration::from_millis(350));

    let _ = set_startup(false);

    unsafe {
        let _ = RegDeleteTreeW(HKEY_CURRENT_USER, UNINSTALL_SUBKEY);
    }

    if let Ok(appdata) = std::env::var("APPDATA") {
        let appdata = PathBuf::from(appdata);
        for dir_name in ["NV Color Profiles", "NVColorProfiles"] {
            let _ = std::fs::remove_dir_all(appdata.join(dir_name));
        }
    }

    if let Some(exe_path) = target_exe {
        let p = Path::new(exe_path);
        if p.exists() {
            let _ = std::fs::remove_file(p);
        }
    }

    if let Ok(curr) = std::env::current_exe() {
        let cmd = format!(
            "ping 127.0.0.1 -n 2 > nul & del /f /q \"{}\"",
            curr.display()
        );
        let _ = Command::new("cmd")
            .args(["/C", &cmd])
            .creation_flags(0x08000000)
            .spawn();
    }
}

pub fn generate_icon_rgba(target_size: u32) -> Vec<u8> {
    const ICO: &[u8] = include_bytes!("../icon.ico");
    if ICO.len() < 22 {
        return vec![0u8; (target_size * target_size * 4) as usize];
    }

    let count = u16::from_le_bytes([ICO[4], ICO[5]]) as usize;
    let mut best_w = 0u32;
    let mut best_offset = 0usize;
    let mut best_len = 0usize;

    for i in 0..count {
        let entry = 6 + i * 16;
        if entry + 16 > ICO.len() {
            break;
        }
        let w = if ICO[entry] == 0 {
            256
        } else {
            ICO[entry] as u32
        };
        let len = u32::from_le_bytes([
            ICO[entry + 8],
            ICO[entry + 9],
            ICO[entry + 10],
            ICO[entry + 11],
        ]) as usize;
        let off = u32::from_le_bytes([
            ICO[entry + 12],
            ICO[entry + 13],
            ICO[entry + 14],
            ICO[entry + 15],
        ]) as usize;
        if w >= best_w && off + len <= ICO.len() {
            best_w = w;
            best_offset = off;
            best_len = len;
        }
    }

    if best_w == 0 {
        return vec![0u8; (target_size * target_size * 4) as usize];
    }

    let mut src_rgba = vec![0u8; (best_w * best_w * 4) as usize];
    unsafe {
        let res_slice = &ICO[best_offset..best_offset + best_len];
        let bw = best_w as i32;
        if let Ok(hicon) =
            CreateIconFromResourceEx(res_slice, true, 0x00030000, bw, bw, LR_DEFAULTCOLOR)
        {
            let mut info = ICONINFO::default();
            if GetIconInfo(hicon, &mut info).is_ok() {
                let hdc = CreateCompatibleDC(None);
                let mut bmi = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: bw,
                        biHeight: -bw,
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB.0,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                GetDIBits(
                    hdc,
                    info.hbmColor,
                    0,
                    best_w,
                    Some(src_rgba.as_mut_ptr() as *mut _),
                    &mut bmi,
                    DIB_RGB_COLORS,
                );
                let has_alpha = src_rgba.chunks_exact(4).any(|px| px[3] != 0);
                for px in src_rgba.chunks_exact_mut(4) {
                    px.swap(0, 2);
                    if !has_alpha {
                        px[3] = 255;
                    }
                }
                let _ = DeleteDC(hdc);
                if !info.hbmColor.is_invalid() {
                    let _ = DeleteObject(info.hbmColor);
                }
                if !info.hbmMask.is_invalid() {
                    let _ = DeleteObject(info.hbmMask);
                }
            }
            let _ = DestroyIcon(hicon);
        }
    }

    let pad = if target_size <= 32 {
        best_w as f32 * 0.10
    } else {
        0.0
    };
    let active_w = (best_w as f32 - pad * 2.0).max(1.0);

    if best_w == target_size && pad == 0.0 {
        return src_rgba;
    }

    let mut dst = vec![0u8; (target_size * target_size * 4) as usize];
    let scale = active_w / target_size as f32;
    for y in 0..target_size {
        let sy = (pad + (y as f32 + 0.5) * scale - 0.5).clamp(0.0, (best_w - 1) as f32);
        let y0 = sy.floor() as u32;
        let y1 = (y0 + 1).min(best_w - 1);
        let fy = sy - y0 as f32;
        for x in 0..target_size {
            let sx = (pad + (x as f32 + 0.5) * scale - 0.5).clamp(0.0, (best_w - 1) as f32);
            let x0 = sx.floor() as u32;
            let x1 = (x0 + 1).min(best_w - 1);
            let fx = sx - x0 as f32;

            let i00 = ((y0 * best_w + x0) * 4) as usize;
            let i10 = ((y0 * best_w + x1) * 4) as usize;
            let i01 = ((y1 * best_w + x0) * 4) as usize;
            let i11 = ((y1 * best_w + x1) * 4) as usize;
            let di = ((y * target_size + x) * 4) as usize;

            for c in 0..4 {
                let top = src_rgba[i00 + c] as f32 * (1.0 - fx) + src_rgba[i10 + c] as f32 * fx;
                let bot = src_rgba[i01 + c] as f32 * (1.0 - fx) + src_rgba[i11 + c] as f32 * fx;
                dst[di + c] = (top * (1.0 - fy) + bot * fy).round() as u8;
            }
        }
    }
    dst
}
