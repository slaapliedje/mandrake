use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result};
use mandrake_common::FourCC;
use mandrake_common::desktop::{LaunchCommand, write_replacing};
use mandrake_render::{AO_RADIUS_MAX, AO_RADIUS_MIN, AO_STRENGTH_MAX, AO_STRENGTH_MIN};

use super::{M2PresetFogMode, M2PresetState, NIGHT_BRIGHTNESS_MAX, NIGHT_BRIGHTNESS_MIN};

pub fn build_m2_play_command(
    binary: &Path,
    myth2_dir: &Path,
    mesh_id: FourCC,
    plugins: &[String],
    preset: &M2PresetState,
) -> LaunchCommand {
    let archive = myth2_dir.join("tags").join("small install");
    let mesh_arg = mandrake_common::mac_roman::decode(&mesh_id.0);
    let mut args = vec![
        OsString::from("--archive"),
        archive.into_os_string(),
        OsString::from("--play"),
        OsString::from(mesh_arg),
    ];
    for plugin in plugins {
        if !plugin.trim().is_empty() {
            args.push(OsString::from("--plugin"));
            args.push(OsString::from(plugin));
        }
    }
    args.push(OsString::from("--fog"));
    args.push(OsString::from(preset.fog_mode.cli_arg()));
    if preset.fog_mode == M2PresetFogMode::HeightFog {
        args.push(OsString::from("--fog-opacity"));
        args.push(OsString::from(format!(
            "{:.4}",
            preset.fog_opacity.clamp(0.0, 0.999)
        )));
        args.push(OsString::from("--fog-falloff"));
        args.push(OsString::from(format!(
            "{:.4}",
            preset.fog_falloff.max(0.01)
        )));
        args.push(OsString::from("--fog-base"));
        args.push(OsString::from(format!("{:.3}", preset.fog_base)));
        args.push(OsString::from("--fog-patchiness"));
        args.push(OsString::from(format!(
            "{:.4}",
            preset.fog_patchiness.clamp(0.0, 1.0)
        )));
        args.push(OsString::from("--fog-patch-size"));
        args.push(OsString::from(format!(
            "{:.3}",
            preset.fog_patch_size.max(0.1)
        )));
        args.push(OsString::from("--fog-speed"));
        args.push(OsString::from(format!("{:.3}", preset.fog_speed)));
        args.push(OsString::from("--fog-coverage"));
        args.push(OsString::from(format!(
            "{:.4}",
            preset.fog_coverage.clamp(0.0, 1.0)
        )));
        args.push(OsString::from("--fog-softness"));
        args.push(OsString::from(format!(
            "{:.4}",
            preset.fog_softness.clamp(0.01, 1.0)
        )));
        if preset.fog_use_custom_color {
            args.push(OsString::from("--fog-color"));
            args.push(OsString::from(format!(
                "{:.4},{:.4},{:.4}",
                preset.fog_color[0], preset.fog_color[1], preset.fog_color[2]
            )));
        }
    }
    let lighting_on = preset.lighting_enabled || preset.dynamic_point_lights;
    args.push(OsString::from("--lighting"));
    args.push(OsString::from(if lighting_on { "on" } else { "off" }));
    if preset.lighting_enabled {
        args.push(OsString::from("--lighting-darkness"));
        args.push(OsString::from(format!(
            "{:.4}",
            preset.darkness.clamp(0.0, 1.0)
        )));
        args.push(OsString::from("--lighting-ambient-color"));
        args.push(OsString::from(format!(
            "{:.4},{:.4},{:.4}",
            preset.ambient_color[0], preset.ambient_color[1], preset.ambient_color[2]
        )));
        args.push(OsString::from("--night-brightness"));
        args.push(OsString::from(
            preset
                .night_brightness
                .clamp(NIGHT_BRIGHTNESS_MIN, NIGHT_BRIGHTNESS_MAX)
                .to_string(),
        ));
    }
    if lighting_on {
        args.push(OsString::from("--lighting-light-intensity"));
        args.push(OsString::from(format!(
            "{:.4}",
            preset.light_intensity.clamp(0.0, 20.0)
        )));
    }
    args.push(OsString::from("--water"));
    args.push(OsString::from(if preset.water_enabled {
        "enhanced"
    } else {
        "off"
    }));
    args.push(OsString::from("--ao"));
    args.push(OsString::from(preset.ao_quality.as_str()));
    LaunchCommand {
        program: binary.to_path_buf(),
        args,
    }
}

#[derive(Clone, Debug)]
pub struct StagedM2PreviewConfig {
    pub stage_dir: PathBuf,
    pub conf_path: PathBuf,
    pub sidecar_path: PathBuf,
}

pub fn stage_m2_preview_config_dir(
    user_config_dir: Option<&Path>,
    preset: &M2PresetState,
    active_plugins: &[String],
) -> Result<StagedM2PreviewConfig> {
    static PREVIEW_SEQ: AtomicU64 = AtomicU64::new(1);
    let seq = PREVIEW_SEQ.fetch_add(1, Ordering::Relaxed);
    let stage_dir = std::env::temp_dir().join(format!(
        "mandrake_ballistic_m2_preview_{}_{}",
        std::process::id(),
        seq
    ));
    stage_m2_preview_into_dir(&stage_dir, user_config_dir, preset, active_plugins)
}

pub fn stage_m2_preview_into_dir(
    stage_dir: &Path,
    user_config_dir: Option<&Path>,
    preset: &M2PresetState,
    active_plugins: &[String],
) -> Result<StagedM2PreviewConfig> {
    let presets_dir = stage_dir.join("presets");
    std::fs::create_dir_all(&presets_dir).with_context(|| {
        format!(
            "Failed creating preview directory {}",
            presets_dir.display()
        )
    })?;

    if let Some(cfg_dir) = user_config_dir {
        copy_toml_dir_if_present(&cfg_dir.join("presets"), &presets_dir)?;
        copy_toml_dir_if_present(
            &cfg_dir.join("presets").join("synced"),
            &presets_dir.join("synced"),
        )?;
        copy_toml_dir_if_present(&cfg_dir.join("lighting"), &stage_dir.join("lighting"))?;
    }

    let base_conf = user_config_dir
        .map(|d| d.join("mandrake.toml"))
        .filter(|p| p.is_file())
        .map(std::fs::read_to_string)
        .transpose()
        .context("Failed reading user mandrake.toml for preview")?
        .unwrap_or_default();

    let patched_conf = build_preview_mandrake_toml(&base_conf, preset, active_plugins.is_empty());
    let conf_path = stage_dir.join("mandrake.toml");
    write_replacing(&conf_path, patched_conf.as_bytes())
        .with_context(|| format!("Failed writing preview config {}", conf_path.display()))?;

    let mut sidecar_preset = preset.clone();
    for active in active_plugins {
        let trimmed = active.trim();
        if !trimmed.is_empty()
            && !sidecar_preset.plugin.trim().eq_ignore_ascii_case(trimmed)
            && !sidecar_preset
                .extra_plugins
                .iter()
                .any(|p| p.trim().eq_ignore_ascii_case(trimmed))
        {
            sidecar_preset.extra_plugins.push(trimmed.to_owned());
        }
    }
    let sidecar_toml = sidecar_preset.to_preset_toml();
    let sidecar_path = presets_dir.join("_ballistic_preview.preset.toml");
    write_replacing(&sidecar_path, sidecar_toml.as_bytes())
        .with_context(|| format!("Failed writing preview sidecar {}", sidecar_path.display()))?;

    Ok(StagedM2PreviewConfig {
        stage_dir: stage_dir.to_path_buf(),
        conf_path,
        sidecar_path,
    })
}

fn copy_toml_dir_if_present(src_dir: &Path, dst_dir: &Path) -> Result<()> {
    let Ok(entries) = std::fs::read_dir(src_dir) else {
        return Ok(());
    };
    let mut created = false;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if !name.to_ascii_lowercase().ends_with(".toml")
            || name.eq_ignore_ascii_case("_ballistic_preview.preset.toml")
        {
            continue;
        }
        if !created {
            std::fs::create_dir_all(dst_dir)
                .with_context(|| format!("Failed creating {}", dst_dir.display()))?;
            created = true;
        }
        std::fs::copy(&path, dst_dir.join(name))
            .with_context(|| format!("Failed copying sidecar {}", path.display()))?;
    }
    Ok(())
}

fn build_preview_mandrake_toml(
    base_conf: &str,
    preset: &M2PresetState,
    embed_stock_map_overrides: bool,
) -> String {
    let base_valid = if super::toml_patch::parse_doc(base_conf).is_some() {
        base_conf
    } else {
        ""
    };
    let nb = i64::from(
        preset
            .night_brightness
            .clamp(NIGHT_BRIGHTNESS_MIN, NIGHT_BRIGHTNESS_MAX),
    );
    let mut display_sets: Vec<(&str, String)> = vec![
        ("ao", super::toml_string(preset.ao_quality.as_str())),
        (
            "ao_radius",
            format!(
                "{:.3}",
                preset.ao_radius.clamp(AO_RADIUS_MIN, AO_RADIUS_MAX)
            ),
        ),
        (
            "ao_strength",
            format!(
                "{:.3}",
                preset.ao_strength.clamp(AO_STRENGTH_MIN, AO_STRENGTH_MAX)
            ),
        ),
        ("night_brightness", nb.to_string()),
    ];

    if preset.water_enabled
        && let Some(doc) = super::toml_patch::parse_doc(base_valid)
        && let Some(arr) = doc
            .as_table()
            .get("display")
            .and_then(|i| i.as_table())
            .and_then(|d| d.get("water_maps"))
            .and_then(|i| i.as_array())
        && !arr.is_empty()
    {
        let mut maps: Vec<String> = arr
            .iter()
            .filter_map(|v| v.as_str().map(ToOwned::to_owned))
            .collect();
        let exact = preset.exact_mesh_key();
        if !maps.iter().any(|m| m == &exact) {
            maps.push(exact);
            let formatted: Vec<String> = maps.iter().map(|m| super::toml_string(m)).collect();
            display_sets.push(("water_maps", format!("[{}]", formatted.join(", "))));
        }
    }

    let mut out = super::toml_patch::patch_table(base_valid, &["display"], &display_sets, &[])
        .unwrap_or_else(|| {
            let mut fallback = String::from("[display]\n");
            for (k, v) in &display_sets {
                fallback.push_str(&format!("{k} = {v}\n"));
            }
            fallback
        });

    if embed_stock_map_overrides {
        if let Some(patched) = preset.patch_map_sections_into_text(&out) {
            out = patched;
        } else {
            let mut map_sections = String::new();
            preset.write_map_sections(&mut map_sections);
            if !map_sections.trim().is_empty() {
                if !out.ends_with('\n') {
                    out.push('\n');
                }
                out.push_str(&map_sections);
            }
        }
    }
    out
}
