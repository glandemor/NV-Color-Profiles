use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

pub const APP_NAME: &str = "NV Color Profiles";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ColorProfile {
    #[serde(default)]
    pub exe: String,
    #[serde(default)]
    pub hotkey: String,
    #[serde(default = "default_display")]
    pub display: String,
    #[serde(default = "default_brightness")]
    pub brightness: i32,
    #[serde(default = "default_contrast")]
    pub contrast: i32,
    #[serde(default = "default_gamma")]
    pub gamma: f32,
    #[serde(default = "default_vibrance")]
    pub vibrance: i32,
}

fn default_display() -> String {
    "ALL".to_string()
}
fn default_brightness() -> i32 {
    100
}
fn default_contrast() -> i32 {
    100
}
fn default_gamma() -> f32 {
    1.0
}
fn default_vibrance() -> i32 {
    50
}

impl Default for ColorProfile {
    fn default() -> Self {
        Self {
            exe: String::new(),
            hotkey: String::new(),
            display: "ALL".to_string(),
            brightness: 100,
            contrast: 100,
            gamma: 1.0,
            vibrance: 50,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default)]
    pub manual_profile: Option<String>,
    #[serde(default = "default_true")]
    pub minimize_to_tray: bool,
    #[serde(default)]
    pub start_minimized: bool,
    #[serde(default)]
    pub profiles: BTreeMap<String, ColorProfile>,
}

fn default_true() -> bool {
    true
}

impl Default for AppConfig {
    fn default() -> Self {
        let mut profiles = BTreeMap::new();
        profiles.insert("Default".to_string(), ColorProfile::default());
        profiles.insert(
            "ARC Raiders".to_string(),
            ColorProfile {
                exe: String::new(),
                hotkey: String::new(),
                display: "ALL".to_string(),
                brightness: 105,
                contrast: 100,
                gamma: 1.0,
                vibrance: 80,
            },
        );
        Self {
            manual_profile: None,
            minimize_to_tray: true,
            start_minimized: false,
            profiles,
        }
    }
}

impl AppConfig {
    pub fn config_dir() -> PathBuf {
        let mut dir = dirs::config_dir().unwrap_or_else(|| PathBuf::from("."));
        dir.push("NV Color Profiles");
        dir
    }

    pub fn config_path() -> PathBuf {
        let dir = Self::config_dir();
        let _ = fs::create_dir_all(&dir);
        dir.join("profiles.json")
    }

    pub fn load() -> Self {
        let path = Self::config_path();
        if let Ok(content) = fs::read_to_string(&path) {
            if let Ok(mut cfg) = serde_json::from_str::<AppConfig>(&content) {
                cfg.profiles
                    .entry("Default".to_string())
                    .or_insert_with(ColorProfile::default);
                return cfg;
            }
        }
        let def = Self::default();
        def.save();
        def
    }

    pub fn save(&self) {
        let path = Self::config_path();
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = fs::write(path, json);
        }
    }
}
