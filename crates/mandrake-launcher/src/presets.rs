use std::path::{Path, PathBuf};

pub use mandrake_conf::{
    MODERNRETRO_TEMPLATE_TOML, ORIGINAL_TEMPLATE_TOML, PreferencesState, PresetId, ShippedPreset,
    custom_preset_filename, parse_custom_preset_filename, validate_custom_name,
};

use crate::controls::{
    ControlsConfig, ControlsSet, read_controls_set, write_controls_profile, write_controls_set,
};
use crate::per_map::{PerMapError, extract_per_map_toml, merge_per_map_toml};
use crate::toml_patch::{
    read_preferences, sync_configured_water_maps_after_per_map, write_preferences, write_replacing,
};

const CUSTOM_PREFIX: &str = "mandrake.";
const CUSTOM_SUFFIX: &str = ".toml";
const SHIPPED_SUBDIR: &str = "shipped";

#[derive(Clone, Debug)]
pub struct LoadedPreset {
    pub id: PresetId,
    pub raw_toml: String,
    pub preferences: PreferencesState,
    pub controls: ControlsSet,
    pub per_map_toml: String,
}

#[derive(Clone, Debug)]
pub struct PresetStore {
    config_dir: PathBuf,
    custom_names: Vec<String>,
}

impl PresetStore {
    pub fn discover(config_dir: PathBuf) -> Self {
        let mut store = Self {
            config_dir,
            custom_names: Vec::new(),
        };
        store.refresh();
        store
    }

    pub fn config_dir(&self) -> &Path {
        &self.config_dir
    }

    pub fn custom_names(&self) -> &[String] {
        &self.custom_names
    }

    pub fn refresh(&mut self) {
        let mut found = Vec::new();
        if let Ok(entries) = std::fs::read_dir(&self.config_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_file() {
                    continue;
                }
                if let Some(file_name) = path.file_name().and_then(|n| n.to_str())
                    && let Some(name) = parse_custom_preset_filename(file_name)
                {
                    found.push(name);
                }
            }
        }
        found.sort_by_key(|a| a.to_ascii_lowercase());
        self.custom_names = found;
    }

    pub fn custom_path(&self, name: &str) -> PathBuf {
        self.config_dir.join(custom_preset_filename(name))
    }

    pub fn shipped_materialized_path(&self, shipped: ShippedPreset) -> PathBuf {
        self.config_dir
            .join(SHIPPED_SUBDIR)
            .join(format!("{CUSTOM_PREFIX}{}{CUSTOM_SUFFIX}", shipped.slug()))
    }

    pub fn preview_conf_path(&self, id: &PresetId) -> PathBuf {
        match id {
            PresetId::Shipped(s) => self.shipped_materialized_path(*s),
            PresetId::Custom(name) => self.custom_path(name),
        }
    }

    pub fn exists(&self, id: &PresetId) -> bool {
        match id {
            PresetId::Shipped(_) => true,
            PresetId::Custom(name) => self.custom_path(name).is_file(),
        }
    }

    pub fn read_raw_toml(&self, id: &PresetId) -> Result<String, String> {
        match id {
            PresetId::Shipped(s) => Ok(s.template_toml()),
            PresetId::Custom(name) => {
                let path = self.custom_path(name);
                std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))
            }
        }
    }

    pub fn load(&self, id: &PresetId) -> Result<LoadedPreset, String> {
        let raw_toml = self.read_raw_toml(id)?;
        let preferences = read_preferences(&raw_toml)?;
        let controls = read_controls_set(&raw_toml)?;
        let per_map_toml = extract_per_map_toml(&raw_toml);
        Ok(LoadedPreset {
            id: id.clone(),
            raw_toml,
            preferences,
            controls,
            per_map_toml,
        })
    }

    pub fn save_custom_preferences(
        &self,
        name: &str,
        prefs: &PreferencesState,
    ) -> Result<String, String> {
        let path = self.custom_path(name);
        let existing =
            std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let patched = write_preferences(&existing, prefs)?;
        if patched != existing {
            write_replacing(&path, &patched)?;
        }
        Ok(patched)
    }

    pub fn save_custom_controls(
        &self,
        name: &str,
        controls: &ControlsConfig,
    ) -> Result<String, String> {
        let path = self.custom_path(name);
        let existing =
            std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let patched = write_controls_profile(&existing, controls)?;
        if patched != existing {
            write_replacing(&path, &patched)?;
        }
        Ok(patched)
    }

    pub fn save_custom_per_map(&self, name: &str, per_map: &str) -> Result<String, PerMapError> {
        let path = self.custom_path(name);
        let existing = std::fs::read_to_string(&path).map_err(|e| PerMapError {
            line: None,
            message: format!("{}: {e}", path.display()),
        })?;
        let merged = merge_per_map_toml(&existing, per_map)?;
        let synced =
            sync_configured_water_maps_after_per_map(&existing, &merged).map_err(|message| {
                PerMapError {
                    line: None,
                    message,
                }
            })?;
        if synced != existing {
            write_replacing(&path, &synced).map_err(|message| PerMapError {
                line: None,
                message,
            })?;
        }
        Ok(synced)
    }

    pub fn clone_preset(
        &mut self,
        source: &PresetId,
        raw_new_name: &str,
        override_prefs: Option<&PreferencesState>,
        override_controls: Option<&ControlsSet>,
        override_per_map: Option<&str>,
    ) -> Result<PresetId, String> {
        let name = validate_custom_name(raw_new_name)?;
        let target = self.custom_path(&name);
        if target.exists() {
            return Err(format!("A custom preset named `{name}` already exists"));
        }
        let mut content = self.read_raw_toml(source)?;
        if let Some(per_map) = override_per_map {
            let previous = content.clone();
            let merged = merge_per_map_toml(&previous, per_map).map_err(|e| e.to_string())?;
            content = sync_configured_water_maps_after_per_map(&previous, &merged)?;
        }
        if let Some(prefs) = override_prefs {
            content = write_preferences(&content, prefs)?;
        }
        if let Some(controls) = override_controls {
            content = write_controls_set(&content, controls)?;
        }
        write_replacing(&target, &content)?;
        self.refresh();
        Ok(PresetId::Custom(name))
    }

    pub fn rename_preset(
        &mut self,
        old_name: &str,
        raw_new_name: &str,
    ) -> Result<PresetId, String> {
        let new_name = validate_custom_name(raw_new_name)?;
        if old_name == new_name {
            return Ok(PresetId::Custom(new_name));
        }
        let from = self.custom_path(old_name);
        if !from.is_file() {
            return Err(format!("Preset `{old_name}` does not exist"));
        }
        let to = self.custom_path(&new_name);
        if to.exists() {
            return Err(format!("A custom preset named `{new_name}` already exists"));
        }
        std::fs::rename(&from, &to)
            .map_err(|e| format!("Cannot rename {} to {}: {e}", from.display(), to.display()))?;
        self.refresh();
        Ok(PresetId::Custom(new_name))
    }

    pub fn delete_preset(&mut self, name: &str) -> Result<(), String> {
        let path = self.custom_path(name);
        if !path.is_file() {
            return Err(format!("Preset `{name}` does not exist"));
        }
        std::fs::remove_file(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        self.refresh();
        Ok(())
    }

    pub fn materialize_for_launch(&self, id: &PresetId) -> Result<PathBuf, String> {
        match id {
            PresetId::Shipped(s) => {
                let path = self.shipped_materialized_path(*s);
                let content = s.template_toml();
                write_replacing(&path, &content)?;
                Ok(path)
            }
            PresetId::Custom(name) => {
                let path = self.custom_path(name);
                if !path.is_file() {
                    return Err(format!("Preset file not found: {}", path.display()));
                }
                Ok(path)
            }
        }
    }

    pub fn suggest_clone_name(&self, source: &PresetId) -> String {
        let base = match source {
            PresetId::Shipped(s) => format!("{}-custom", s.slug()),
            PresetId::Custom(name) => format!("{name}-copy"),
        };
        if !self.custom_path(&base).exists() {
            return base;
        }
        for n in 2..1000 {
            let candidate = format!("{base}-{n}");
            if !self.custom_path(&candidate).exists() {
                return candidate;
            }
        }
        format!("{base}-new")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::toml_patch::{AoPref, FirePref, ReverbPref};

    #[test]
    fn preset_store_round_trips_unified_audio_fire_and_scale_prefs() {
        let dir = std::env::temp_dir().join(format!(
            "mandrake-launcher-preset-audio-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let mut store = PresetStore::discover(dir.clone());
        let mr = store
            .load(&PresetId::Shipped(ShippedPreset::ModernRetro))
            .expect("load ModernRetro");
        assert!(mr.preferences.sound_3d);
        assert!(!mr.preferences.hrtf);
        assert_eq!(mr.preferences.reverb, ReverbPref::Auto);
        assert_eq!(mr.preferences.ao, AoPref::Off);
        assert_eq!(mr.preferences.fire, FirePref::Enhanced);
        assert_eq!(mr.preferences.resolution_scale_pct, 100);

        let mut custom_prefs = mr.preferences.clone();
        custom_prefs.sound_3d = false;
        custom_prefs.hrtf = true;
        custom_prefs.reverb = ReverbPref::Off;
        custom_prefs.ao = AoPref::High;
        custom_prefs.fire = FirePref::Off;
        custom_prefs.resolution_scale_pct = 150;

        let cloned = store
            .clone_preset(
                &PresetId::Shipped(ShippedPreset::ModernRetro),
                "dry-2d",
                Some(&custom_prefs),
                None,
                None,
            )
            .expect("clone with unified overrides");
        let mut loaded = store.load(&cloned).expect("reload cloned preset");
        assert_eq!(loaded.preferences, custom_prefs);

        loaded.preferences.sound_3d = true;
        loaded.preferences.reverb = ReverbPref::On;
        loaded.preferences.ao = AoPref::Off;
        loaded.preferences.fire = FirePref::Enhanced;
        loaded.preferences.resolution_scale_pct = 75;
        store
            .save_custom_preferences("dry-2d", &loaded.preferences)
            .expect("save updated preferences");
        let reloaded = store.load(&cloned).expect("reload saved preset");
        assert_eq!(reloaded.preferences, loaded.preferences);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
