use libloading::Library;
use std::collections::HashMap;
use std::ffi::{c_char, c_void, CStr};
use std::mem::size_of;
use windows::core::PCWSTR;
use windows::Win32::Devices::Display::{
    DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QueryDisplayConfig,
    DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
    DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO,
    DISPLAYCONFIG_SOURCE_DEVICE_NAME, DISPLAYCONFIG_TARGET_DEVICE_NAME, QDC_ONLY_ACTIVE_PATHS,
};
use windows::Win32::Graphics::Gdi::{
    CreateDCW, DeleteDC, EnumDisplayDevicesW, GetDC, ReleaseDC, DISPLAY_DEVICEW,
    DISPLAY_DEVICE_ACTIVE,
};
use windows::Win32::UI::ColorSystem::SetDeviceGammaRamp;

const DISPLAY_DEVICE_PRIMARY_DEVICE: u32 = 0x00000004;

#[derive(Debug, Clone)]
pub struct DisplayOption {
    pub id: String,
    pub label: String,
}

fn utf16_to_str(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end]).trim().to_string()
}

fn get_edid_names() -> HashMap<String, String> {
    let mut map = HashMap::new();
    unsafe {
        let (mut p_cnt, mut m_cnt) = (0, 0);
        if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut p_cnt, &mut m_cnt).is_err() {
            return map;
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); p_cnt as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); m_cnt as usize];
        if QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &mut p_cnt,
            paths.as_mut_ptr(),
            &mut m_cnt,
            modes.as_mut_ptr(),
            None,
        )
        .is_err()
        {
            return map;
        }

        for p in paths.iter().take(p_cnt as usize) {
            let mut src = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
                header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                    size: size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                    adapterId: p.sourceInfo.adapterId,
                    id: p.sourceInfo.id,
                },
                ..Default::default()
            };
            let mut tgt = DISPLAYCONFIG_TARGET_DEVICE_NAME {
                header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
                    size: size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32,
                    adapterId: p.targetInfo.adapterId,
                    id: p.targetInfo.id,
                },
                ..Default::default()
            };

            if DisplayConfigGetDeviceInfo(&mut src.header) == 0
                && DisplayConfigGetDeviceInfo(&mut tgt.header) == 0
            {
                let gdi = utf16_to_str(&src.viewGdiDeviceName);
                let name = utf16_to_str(&tgt.monitorFriendlyDeviceName);
                if !gdi.is_empty() && !name.is_empty() {
                    map.insert(gdi.to_uppercase(), name);
                }
            }
        }
    }
    map
}

pub fn get_connected_displays() -> Vec<DisplayOption> {
    let mut list = vec![DisplayOption {
        id: "ALL".to_string(),
        label: "All Displays".to_string(),
    }];
    let names = get_edid_names();

    unsafe {
        let mut dev = DISPLAY_DEVICEW {
            cb: size_of::<DISPLAY_DEVICEW>() as u32,
            ..Default::default()
        };
        let (mut idx, mut num) = (0, 1);

        while EnumDisplayDevicesW(PCWSTR::null(), idx, &mut dev, 0).as_bool() {
            if (dev.StateFlags & DISPLAY_DEVICE_ACTIVE) != 0 {
                let id = utf16_to_str(&dev.DeviceName);
                let primary = (dev.StateFlags & DISPLAY_DEVICE_PRIMARY_DEVICE) != 0;
                let model = names.get(&id.to_uppercase()).cloned().unwrap_or_default();

                let title = if model.is_empty() {
                    format!("Display {}", num)
                } else {
                    format!("{}: {}", num, model)
                };
                let label = if primary {
                    format!("{} (Primary)", title)
                } else {
                    title
                };

                list.push(DisplayOption { id, label });
                num += 1;
            }
            idx += 1;
        }
    }
    list
}
fn build_gamma_ramp(brightness_pct: i32, contrast_pct: i32, gamma: f32) -> [[u16; 256]; 3] {
    let brightness = (brightness_pct - 100) as f32 / 100.0;
    let contrast = contrast_pct as f32 / 100.0;
    let gamma = gamma.clamp(0.40, 2.80);

    let mut ramp = [[0u16; 256]; 3];
    for i in 0..256 {
        let x = i as f32 / 255.0;
        let val = x.powf(1.0 / gamma);
        let val = ((val - 0.5) * contrast + 0.5 + brightness).clamp(0.0, 1.0);
        let word = (val * 65535.0).round() as u16;
        ramp[0][i] = word;
        ramp[1][i] = word;
        ramp[2][i] = word;
    }
    ramp
}

pub fn set_gamma_brightness_contrast(
    brightness_pct: i32,
    contrast_pct: i32,
    gamma: f32,
    target_display: &str,
) {
    let target_ramp = build_gamma_ramp(brightness_pct, contrast_pct, gamma);
    let default_ramp = build_gamma_ramp(100, 100, 1.0);
    let apply_all = target_display.is_empty() || target_display.eq_ignore_ascii_case("ALL");

    unsafe {
        let mut dev = DISPLAY_DEVICEW {
            cb: size_of::<DISPLAY_DEVICEW>() as u32,
            ..Default::default()
        };
        let (mut idx, mut applied) = (0, false);

        while EnumDisplayDevicesW(PCWSTR::null(), idx, &mut dev, 0).as_bool() {
            if (dev.StateFlags & DISPLAY_DEVICE_ACTIVE) != 0 {
                let name = utf16_to_str(&dev.DeviceName);
                let ramp = if apply_all || name.eq_ignore_ascii_case(target_display) {
                    &target_ramp
                } else {
                    &default_ramp
                };

                let hdc = CreateDCW(
                    PCWSTR::null(),
                    PCWSTR(dev.DeviceName.as_ptr()),
                    PCWSTR::null(),
                    None,
                );
                if !hdc.is_invalid() {
                    if SetDeviceGammaRamp(hdc, ramp.as_ptr() as *const c_void).as_bool() {
                        applied = true;
                    }
                    let _ = DeleteDC(hdc);
                }
            }
            idx += 1;
        }

        if !applied {
            let hdc = GetDC(None);
            if !hdc.is_invalid() {
                let _ = SetDeviceGammaRamp(hdc, target_ramp.as_ptr() as *const c_void);
                ReleaseDC(None, hdc);
            }
        }
    }
}

type NvQueryFn = unsafe extern "C" fn(u32) -> *const c_void;
type NvInitFn = unsafe extern "C" fn() -> i32;
type NvEnumFn = unsafe extern "C" fn(u32, *mut *mut c_void) -> i32;
type NvGetNameFn = unsafe extern "C" fn(*mut c_void, *mut c_char) -> i32;
type NvSetDvcFn = unsafe extern "C" fn(*mut c_void, i32, i32) -> i32;

struct NvDisplay {
    handle: *mut c_void,
    name: String,
}

pub struct NvApiController {
    _lib: Option<Library>,
    displays: Vec<NvDisplay>,
    set_dvc: Option<NvSetDvcFn>,
}

unsafe impl Send for NvApiController {}
unsafe impl Sync for NvApiController {}

impl NvApiController {
    pub fn new() -> Self {
        unsafe {
            let Ok(lib) = Library::new("nvapi64.dll") else {
                return Self {
                    _lib: None,
                    displays: Vec::new(),
                    set_dvc: None,
                };
            };
            let Ok(q_sym) = lib.get::<NvQueryFn>(b"nvapi_QueryInterface\0") else {
                return Self {
                    _lib: Some(lib),
                    displays: Vec::new(),
                    set_dvc: None,
                };
            };
            let query = *q_sym;

            let (p_init, p_enum, p_name, p_dvc) = (
                query(0x0150E828),
                query(0x9ABDD40D),
                query(0x22A78B05),
                query(0x172409B4),
            );

            if !p_init.is_null() && !p_enum.is_null() && !p_dvc.is_null() {
                let init: NvInitFn = std::mem::transmute(p_init);
                let enum_disp: NvEnumFn = std::mem::transmute(p_enum);
                let set_dvc: NvSetDvcFn = std::mem::transmute(p_dvc);
                let get_name: Option<NvGetNameFn> =
                    (!p_name.is_null()).then(|| std::mem::transmute(p_name));

                if init() == 0 {
                    let mut displays = Vec::new();
                    for i in 0..16 {
                        let mut handle = std::ptr::null_mut();
                        if enum_disp(i, &mut handle) != 0 || handle.is_null() {
                            break;
                        }
                        let mut name = String::new();
                        if let Some(gn) = get_name {
                            let mut buf = [0 as c_char; 64];
                            if gn(handle, buf.as_mut_ptr()) == 0 {
                                if let Ok(s) = CStr::from_ptr(buf.as_ptr()).to_str() {
                                    name = s.trim().to_string();
                                }
                            }
                        }
                        displays.push(NvDisplay { handle, name });
                    }
                    return Self {
                        _lib: Some(lib),
                        displays,
                        set_dvc: Some(set_dvc),
                    };
                }
            }

            Self {
                _lib: Some(lib),
                displays: Vec::new(),
                set_dvc: None,
            }
        }
    }

    pub fn set_vibrance(&self, level_percent: i32, target_display: &str) {
        let Some(set_dvc) = self.set_dvc else {
            return;
        };
        let target_nv = (((level_percent - 50) as f32 * (63.0 / 50.0)) as i32).clamp(0, 63);
        let apply_all = target_display.is_empty() || target_display.eq_ignore_ascii_case("ALL");

        for disp in &self.displays {
            let val = if apply_all
                || disp.name.is_empty()
                || disp.name.eq_ignore_ascii_case(target_display)
            {
                target_nv
            } else {
                0
            };
            unsafe {
                set_dvc(disp.handle, 0, val);
            }
        }
    }
}
