use crate::config::ColorProfile;
use global_hotkey::hotkey::HotKey;
use global_hotkey::GlobalHotKeyManager;
use std::collections::{BTreeMap, HashMap};
use std::str::FromStr;

pub struct HotkeyController {
    manager: Option<GlobalHotKeyManager>,
    registered: Vec<HotKey>,
    id_to_profile: HashMap<u32, String>,
}

impl HotkeyController {
    pub fn new() -> Self {
        Self {
            manager: GlobalHotKeyManager::new().ok(),
            registered: Vec::new(),
            id_to_profile: HashMap::new(),
        }
    }

    pub fn reload(&mut self, profiles: &BTreeMap<String, ColorProfile>) {
        let Some(ref mgr) = self.manager else {
            return;
        };

        if !self.registered.is_empty() {
            let _ = mgr.unregister_all(&self.registered);
            self.registered.clear();
            self.id_to_profile.clear();
        }

        for (name, prof) in profiles {
            let raw = prof.hotkey.trim();
            if raw.is_empty() {
                continue;
            }

            let normalized = raw
                .to_lowercase()
                .split('+')
                .map(|part| {
                    let p = part.trim();
                    if p.len() == 1 && p.chars().all(|c| c.is_ascii_digit()) {
                        format!("digit{}", p)
                    } else if p.len() == 1 && p.chars().all(|c| c.is_ascii_alphabetic()) {
                        format!("key{}", p)
                    } else {
                        p.to_string()
                    }
                })
                .collect::<Vec<_>>()
                .join("+");

            if let Ok(hk) = HotKey::from_str(&normalized) {
                if mgr.register(hk).is_ok() {
                    self.id_to_profile.insert(hk.id(), name.clone());
                    self.registered.push(hk);
                }
            }
        }
    }

    pub fn get_profile_by_id(&self, id: u32) -> Option<&String> {
        self.id_to_profile.get(&id)
    }
}
