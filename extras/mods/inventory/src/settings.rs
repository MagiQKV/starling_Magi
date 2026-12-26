//! Settings, key binding, and one-time migration from `sunrise-extras.txt`.
use mod_api::{
    ClientHost, ClientModifiers, ClientSetupContext, KeyConflictContext, KeyRegistration,
    ModKeyMappingRef, Registrar, SettingKey, SettingSpec, SettingValue,
};
use std::path::Path;

pub const KEY_MOUSE_TWEAKS: &str = "mouse_tweaks";
pub const KEY_MOUSE_TWEAKS_WHEEL: &str = "mouse_tweaks_wheel";
pub const KEY_SORT: &str = "sort";
pub const MAPPING_SORT: &str = "sort";

const CATEGORY_MOUSE_TWEAKS: &str = "sunrise_inventory.category.mouse_tweaks";
const CATEGORY_SORTING: &str = "sunrise_inventory.category.sorting";

#[derive(Default)]
pub struct InventorySettings {
    pub mouse_tweaks: Option<SettingKey>,
    pub mouse_tweaks_wheel: Option<SettingKey>,
    pub sort: Option<SettingKey>,
    pub sort_key: Option<ModKeyMappingRef>,
    migrated: bool,
}

impl InventorySettings {
    pub fn register(&mut self, registrar: &mut dyn Registrar) {
        if let Ok(key) = registrar.register_setting(
            SettingSpec::toggle(
                KEY_MOUSE_TWEAKS,
                "sunrise_inventory.setting.mouse_tweaks",
                true,
            )
            .tooltip("sunrise_inventory.setting.mouse_tweaks.tooltip"),
        ) {
            self.mouse_tweaks = Some(key);
            let _ = registrar.categorize_setting(KEY_MOUSE_TWEAKS, CATEGORY_MOUSE_TWEAKS);
        }
        if let Ok(key) = registrar.register_setting(
            SettingSpec::toggle(
                KEY_MOUSE_TWEAKS_WHEEL,
                "sunrise_inventory.setting.mouse_tweaks_wheel",
                true,
            )
            .tooltip("sunrise_inventory.setting.mouse_tweaks_wheel.tooltip"),
        ) {
            self.mouse_tweaks_wheel = Some(key);
            let _ = registrar.categorize_setting(KEY_MOUSE_TWEAKS_WHEEL, CATEGORY_MOUSE_TWEAKS);
        }
        if let Ok(key) = registrar.register_setting(
            SettingSpec::toggle(KEY_SORT, "sunrise_inventory.setting.sort", true)
                .tooltip("sunrise_inventory.setting.sort.tooltip"),
        ) {
            self.sort = Some(key);
            let _ = registrar.categorize_setting(KEY_SORT, CATEGORY_SORTING);
        }
        registrar.register_key_mapping(
            KeyRegistration::new(MAPPING_SORT, "key.keyboard.unknown")
                .label("sunrise_inventory.setting.sort_key")
                .category(CATEGORY_SORTING)
                .context(KeyConflictContext::Gui),
        );
    }

    pub fn setup(&mut self, host: &mut dyn ClientSetupContext) {
        self.sort_key = host.mod_key_mapping(crate::MOD_ID, MAPPING_SORT).ok();
    }

    /// Carry over an existing player's `sunrise-extras.txt` inventory settings
    /// once on the first client tick if `sunrise-mods.txt` has no saved
    /// `sunrise_inventory` settings yet.
    pub fn migrate_if_needed(&mut self, host: &mut dyn ClientHost) {
        if self.migrated {
            return;
        }
        self.migrated = true;
        let game_dir = host.instance_dir();
        if let Some(legacy) = LegacyExtras::load_if_unmigrated(&game_dir) {
            if let Some(key) = self.mouse_tweaks {
                let _ = host.set_setting(key, SettingValue::Toggle(legacy.mouse_tweaks));
            }
            if let Some(key) = self.mouse_tweaks_wheel {
                let _ = host.set_setting(key, SettingValue::Toggle(legacy.mouse_tweaks_wheel));
            }
            if let Some(key) = self.sort {
                let _ = host.set_setting(key, SettingValue::Toggle(legacy.sort));
            }
            if let Some(mapping) = self.sort_key
                && let Some(ref key_name) = legacy.sort_key
            {
                let _ = mapping.set_binding(host, key_name, ClientModifiers::default());
            }
        }
    }

    pub fn mouse_tweaks(&self, host: &dyn ClientHost) -> bool {
        self.mouse_tweaks
            .and_then(|k| host.setting_bool(k).ok())
            .unwrap_or(true)
    }

    pub fn mouse_tweaks_wheel(&self, host: &dyn ClientHost) -> bool {
        self.mouse_tweaks_wheel
            .and_then(|k| host.setting_bool(k).ok())
            .unwrap_or(true)
    }

    pub fn sort(&self, host: &dyn ClientHost) -> bool {
        self.sort
            .and_then(|k| host.setting_bool(k).ok())
            .unwrap_or(true)
    }

    pub fn sort_key_matches(&self, host: &dyn ClientHost, input_key: &str, modifiers: u32) -> bool {
        let Some(mapping) = self.sort_key else {
            return false;
        };
        let Ok((bound, bound_mods)) = mapping.binding(host) else {
            return false;
        };
        if bound == "key.keyboard.unknown" || bound != input_key {
            return false;
        }
        // Match shift/ctrl/alt modifiers (super is not bound).
        (modifiers & 0b111) == (bound_mods.bits & 0b111)
    }
}

/// Legacy `sunrise-extras.txt` settings carried over once so existing players
/// keep their exact opt-in choices (e.g. Mouse Tweaks on with sorting off).
#[derive(Debug, PartialEq, Eq)]
pub struct LegacyExtras {
    pub mouse_tweaks: bool,
    pub mouse_tweaks_wheel: bool,
    pub sort: bool,
    pub sort_key: Option<String>,
}

impl LegacyExtras {
    /// Parse legacy inventory lines from `sunrise-extras.txt`. Returns `Some`
    /// only when the player had explicitly opted into at least one of Mouse
    /// Tweaks or sorting.
    pub fn parse(text: &str) -> Option<Self> {
        let mut mouse_tweaks = false;
        let mut mouse_tweaks_wheel = true;
        let mut sort = false;
        let mut sort_key = None;
        for raw in text.lines() {
            let Some((key, value)) = raw.split_once(':') else {
                continue;
            };
            let value = value.trim();
            match key.trim() {
                "mouseTweaks" => mouse_tweaks = value == "true",
                "mouseTweaksWheel" => mouse_tweaks_wheel = value != "false",
                "sort" => sort = value == "true",
                "sortKey" if value.starts_with("key.") && value != "key.keyboard.unknown" => {
                    sort_key = Some(value.to_owned());
                }
                _ => {}
            }
        }
        (mouse_tweaks || sort).then_some(Self {
            mouse_tweaks,
            mouse_tweaks_wheel,
            sort,
            sort_key,
        })
    }

    fn load_if_unmigrated(game_dir: &Path) -> Option<Self> {
        // Once sunrise-mods.txt has any setting for sunrise_inventory, migration
        // has already run and the player's current mod settings win.
        if let Ok(mods_txt) = std::fs::read_to_string(game_dir.join("sunrise-mods.txt"))
            && mods_txt
                .lines()
                .any(|l| l.trim_start().starts_with("setting.sunrise_inventory."))
        {
            return None;
        }
        let extras = std::fs::read_to_string(game_dir.join("sunrise-extras.txt")).ok()?;
        Self::parse(&extras)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_parse_distinguishes_mouse_tweaks_only_from_sort_only() {
        assert_eq!(LegacyExtras::parse(""), None);
        assert_eq!(LegacyExtras::parse("mouseTweaks:false\nsort:false\n"), None);
        assert_eq!(
            LegacyExtras::parse("mouseTweaks:true\nmouseTweaksWheel:false\nsort:false\n"),
            Some(LegacyExtras {
                mouse_tweaks: true,
                mouse_tweaks_wheel: false,
                sort: false,
                sort_key: None,
            })
        );
        assert_eq!(
            LegacyExtras::parse("mouseTweaks:false\nsort:true\nsortKey:key.keyboard.r\n"),
            Some(LegacyExtras {
                mouse_tweaks: false,
                mouse_tweaks_wheel: true,
                sort: true,
                sort_key: Some("key.keyboard.r".into()),
            })
        );
        // Invalid or unbound sort keys are ignored (carried over from #2737's settings test).
        assert_eq!(
            LegacyExtras::parse("sort:true\nsortKey:key.keyboard.r\nsortKey:nonsense\n"),
            Some(LegacyExtras {
                mouse_tweaks: false,
                mouse_tweaks_wheel: true,
                sort: true,
                sort_key: Some("key.keyboard.r".into()),
            })
        );
        assert_eq!(
            LegacyExtras::parse("sort:true\nsortKey:key.keyboard.unknown\n"),
            Some(LegacyExtras {
                mouse_tweaks: false,
                mouse_tweaks_wheel: true,
                sort: true,
                sort_key: None,
            })
        );
    }
}
