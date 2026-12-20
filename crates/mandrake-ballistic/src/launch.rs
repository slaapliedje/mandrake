use std::ffi::OsString;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use mandrake_common::FourCC;
pub use mandrake_common::desktop::{
    LaunchCommand, LaunchOutcome, quote_arg, resolve_mandrake_binary, resolve_mandrake_binary_from,
    run_mandrake_blocking, truncate_stderr_tail,
};

use crate::catalog::TagCatalog;
use crate::m2_target::{
    project_manifest, upsert_project_manifest, validate_project_self_contained,
};
use crate::project::PluginProject;
use mandrake_m3_in_m2::{M3BalanceOverlay, M3M2Manifest, PATCH_SCHEMA_V};
use mandrake_tag::TagArchive;

pub const PREVIEW_PLUGIN_FILENAME: &str = "_ballistic_preview.tag";
pub const PREVIEW_M2_PLUGIN_FILENAME: &str = "_ballistic_m2_preview.tag";
pub const PREVIEW_M2_BALANCE_FILENAME: &str = "_ballistic_m2_preview.m3m2.toml";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Myth2TestLaunchSpec {
    pub binary: PathBuf,
    pub myth2_dir: Option<PathBuf>,
    pub myth3_dir: Option<PathBuf>,
    pub mesh_id: FourCC,
    pub balance_path: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StagedMyth2Launch {
    pub balance_path: Option<PathBuf>,
    pub temp_file: Option<PathBuf>,
}

pub fn build_myth2_test_command(spec: &Myth2TestLaunchSpec) -> LaunchCommand {
    let mut args = Vec::with_capacity(8);
    args.push(OsString::from("--m3-map"));
    args.push(OsString::from(spec.mesh_id.as_str()));
    if let Some(balance) = spec.balance_path.as_deref() {
        args.push(OsString::from("--m3-balance"));
        args.push(balance.as_os_str().to_owned());
    }
    if let Some(m2_dir) = spec.myth2_dir.as_deref() {
        args.push(OsString::from("--data"));
        args.push(m2_dir.as_os_str().to_owned());
    }
    if let Some(m3_dir) = spec.myth3_dir.as_deref() {
        args.push(OsString::from("--m3-data"));
        args.push(m3_dir.as_os_str().to_owned());
    }
    LaunchCommand {
        program: spec.binary.clone(),
        args,
    }
}

pub fn prepare_myth2_plugin_for_launch(
    project: &mut PluginProject,
    catalog: Option<&TagCatalog>,
    m2_archive: Option<&TagArchive>,
    m3_maps_dir: &Path,
) -> Result<StagedMyth2Launch> {
    if project.tags.is_empty() {
        return Ok(StagedMyth2Launch {
            balance_path: None,
            temp_file: None,
        });
    }

    if let Some(saved_path) = project.path.clone()
        && is_inside_plugins_dir(&saved_path, m3_maps_dir)
        && saved_path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("tag"))
        && project_manifest(project).is_some()
    {
        if project.dirty {
            project.save()?;
        }
        return Ok(StagedMyth2Launch {
            balance_path: None,
            temp_file: None,
        });
    }

    std::fs::create_dir_all(m3_maps_dir)
        .with_context(|| format!("Failed to create {}", m3_maps_dir.display()))?;
    let mut staged_proj = project.clone();
    if project_manifest(&staged_proj).is_none() {
        let is_self_contained = validate_project_self_contained(&staged_proj, catalog, m2_archive)
            .map(|v| v.is_empty())
            .unwrap_or(false);
        let manifest = M3M2Manifest {
            schema: PATCH_SCHEMA_V,
            native_m2_units: false,
            native_m2_unit_meshes: Vec::new(),
            requires_m3_base: !is_self_contained,
            redistributable: true,
            name: Some(staged_proj.name.clone()),
        };
        upsert_project_manifest(&mut staged_proj, &manifest);
    }
    staged_proj.sync_entry_tags_from_meshes();
    let temp_path = m3_maps_dir.join(PREVIEW_M2_PLUGIN_FILENAME);
    let bytes = staged_proj.serialize_bytes()?;
    mandrake_common::desktop::write_replacing(&temp_path, &bytes).with_context(|| {
        format!(
            "Failed to stage Myth II preview pack at {}",
            temp_path.display()
        )
    })?;

    Ok(StagedMyth2Launch {
        balance_path: None,
        temp_file: Some(temp_path),
    })
}

pub fn prepare_myth2_balance_for_launch(
    overlay: &M3BalanceOverlay,
    m3_maps_dir: &Path,
) -> Result<StagedMyth2Launch> {
    std::fs::create_dir_all(m3_maps_dir)
        .with_context(|| format!("Failed to create {}", m3_maps_dir.display()))?;
    let temp_path = m3_maps_dir.join(PREVIEW_M2_BALANCE_FILENAME);
    let toml = overlay.to_canonical_toml();
    mandrake_common::desktop::write_replacing(&temp_path, toml.as_bytes()).with_context(|| {
        format!(
            "Failed to stage Myth II preview balance overlay at {}",
            temp_path.display()
        )
    })?;
    Ok(StagedMyth2Launch {
        balance_path: Some(temp_path.clone()),
        temp_file: Some(temp_path),
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TestLaunchSpec {
    pub binary: PathBuf,
    pub game_dir: PathBuf,
    pub plugin_name: Option<String>,
    pub mesh_id: Option<FourCC>,
    pub include_local: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StagedPlugin {
    pub plugin_name: Option<String>,
    pub temp_file: Option<PathBuf>,
}

pub fn build_test_command(spec: &TestLaunchSpec) -> LaunchCommand {
    let mut args = Vec::with_capacity(8);
    args.push(OsString::from("--game"));
    args.push(OsString::from("myth3"));
    args.push(OsString::from("--m3-data"));
    args.push(spec.game_dir.as_os_str().to_owned());
    if let Some(plugin) = spec.plugin_name.as_deref().filter(|s| !s.is_empty()) {
        args.push(OsString::from("--plugin"));
        args.push(OsString::from(plugin));
    }
    if !spec.include_local {
        args.push(OsString::from("--no-local"));
    }
    if let Some(mesh_id) = spec.mesh_id {
        args.push(OsString::from("--mesh"));
        args.push(OsString::from(mesh_id.as_str()));
    }
    LaunchCommand {
        program: spec.binary.clone(),
        args,
    }
}

fn is_inside_plugins_dir(path: &Path, plugins_dir: &Path) -> bool {
    let Some(parent) = path.parent() else {
        return false;
    };
    if parent == plugins_dir {
        return true;
    }
    match (parent.canonicalize(), plugins_dir.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

pub fn prepare_plugin_for_launch(
    project: &mut PluginProject,
    game_dir: &Path,
) -> Result<StagedPlugin> {
    if project.tags.is_empty() {
        return Ok(StagedPlugin {
            plugin_name: None,
            temp_file: None,
        });
    }

    let plugins_dir = game_dir.join("plugins");
    if let Some(saved_path) = project.path.clone()
        && is_inside_plugins_dir(&saved_path, &plugins_dir)
        && saved_path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("tag"))
    {
        if project.dirty {
            project.save()?;
        }
        let file_name = saved_path
            .file_name()
            .and_then(|n| n.to_str())
            .map(ToOwned::to_owned);
        return Ok(StagedPlugin {
            plugin_name: file_name,
            temp_file: None,
        });
    }

    std::fs::create_dir_all(&plugins_dir)
        .with_context(|| format!("Failed to create {}", plugins_dir.display()))?;
    let temp_path = plugins_dir.join(PREVIEW_PLUGIN_FILENAME);
    let bytes = project.serialize_bytes()?;
    mandrake_common::desktop::write_replacing(&temp_path, &bytes)
        .with_context(|| format!("Failed to stage preview plugin at {}", temp_path.display()))?;

    Ok(StagedPlugin {
        plugin_name: Some(PREVIEW_PLUGIN_FILENAME.to_owned()),
        temp_file: Some(temp_path),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_test_command_emits_no_local_only_when_disabled() {
        let base = TestLaunchSpec {
            binary: PathBuf::from("/usr/bin/mandrake"),
            game_dir: PathBuf::from("/games/myth3"),
            plugin_name: Some("MyPlugin.tag".to_owned()),
            mesh_id: Some(FourCC::new(*b"m001")),
            include_local: true,
        };
        let with_local = build_test_command(&base);
        let args_with: Vec<String> = with_local
            .args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(!args_with.iter().any(|a| a == "--no-local"));
        assert!(!args_with.iter().any(|a| a == "--m3-local"));

        let without_local = build_test_command(&TestLaunchSpec {
            include_local: false,
            ..base
        });
        let args_without: Vec<String> = without_local
            .args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(args_without.iter().any(|a| a == "--no-local"));
    }
}
