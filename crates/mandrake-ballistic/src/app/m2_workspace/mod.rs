mod catalog_panel;
mod central_panel;
mod preset_panel;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc;

use egui::RichText;
use mandrake_common::FourCC;
use mandrake_tag::MeshTag;

use super::{
    BallisticApp, ModalDialog, PendingAction, PickerRequest, RunningMandrake, badge,
    discover_myth2_dir, pick_open_file, pick_save_file, run_mandrake_blocking,
};
use crate::catalog::TagKey;
use crate::m2_studio::catalog::{M2Catalog, M2PluginProject, M2TagOrigin};
use crate::m2_studio::linter::{M2LintReport, M2LintSeverity, lint_m2_mesh};
use crate::m2_studio::preset::{
    M2PresetState, PresetValidationReport, build_m2_play_command, stage_m2_preview_config_dir,
};
use crate::m2_studio::tag_editor::{M2TagEditorSession, inspect_m2_summary};
use crate::mesh_edit::AxisMode;
use crate::theme::{BallisticPalette, EditorGame};

#[derive(Clone, Debug)]
pub struct M2OpenTab {
    pub key: TagKey,
    pub name: String,
    pub origin: M2TagOrigin,
    pub byte_len: usize,
    pub summary_lines: Vec<(&'static str, String)>,
}

pub struct M2StudioAppState {
    pub catalog: Option<M2Catalog>,
    pub catalog_error: Option<String>,
    pub active_plugins: Vec<String>,
    pub plugin_project: M2PluginProject,
    pub plugin_revision: u64,
    pub search_query: String,
    pub focus_search: bool,
    pub project_search: String,
    pub selected_map: Option<FourCC>,
    pub selected_catalog_tag: Option<TagKey>,
    pub selected_marker: Option<usize>,
    pub open_tabs: Vec<M2OpenTab>,
    pub active_tab: Option<usize>,
    pub tag_editors: HashMap<TagKey, M2TagEditorSession>,
    pub preset: M2PresetState,
    pub preset_report: Option<PresetValidationReport>,
    pub lint_report: Option<M2LintReport>,
    pub lint_filter: Option<M2LintSeverity>,
    pub show_linter_drawer: bool,
    pub show_preset_studio: bool,
    pub preset_diagnostics_open: bool,
}

impl Default for M2StudioAppState {
    fn default() -> Self {
        let preset = M2PresetState::default();
        let report = preset.validate();
        Self {
            catalog: None,
            catalog_error: None,
            active_plugins: Vec::new(),
            plugin_project: M2PluginProject::new_empty(),
            plugin_revision: 1,
            search_query: String::new(),
            focus_search: false,
            project_search: String::new(),
            selected_map: None,
            selected_catalog_tag: None,
            selected_marker: None,
            open_tabs: Vec::new(),
            active_tab: None,
            tag_editors: HashMap::new(),
            preset,
            preset_report: Some(report),
            lint_report: None,
            lint_filter: None,
            show_linter_drawer: false,
            show_preset_studio: true,
            preset_diagnostics_open: false,
        }
    }
}

impl BallisticApp {
    pub fn editor_game(&self) -> EditorGame {
        self.editor_game
    }

    pub fn m2_studio(&self) -> &M2StudioAppState {
        &self.m2_studio
    }

    pub fn m2_studio_mut(&mut self) -> &mut M2StudioAppState {
        &mut self.m2_studio
    }

    pub fn has_unsaved_m2_changes(&self) -> bool {
        self.m2_studio.plugin_project.dirty
            || self.m2_studio.preset.dirty
            || self.m2_studio.tag_editors.values().any(|s| s.dirty)
    }

    pub fn is_unsaved_changes_modal_open(&self) -> bool {
        matches!(self.modal, Some(ModalDialog::UnsavedChanges { .. }))
    }

    pub fn set_editor_game(&mut self, game: EditorGame) {
        self.set_editor_game_internal(game, true);
    }

    pub(super) fn set_editor_game_internal(&mut self, game: EditorGame, persist: bool) {
        if self.editor_game == game
            && (game == EditorGame::Myth3 || self.m2_studio.catalog.is_some())
        {
            return;
        }
        self.editor_game = game;
        self.viewport.invalidate();
        match game {
            EditorGame::Myth2 => {
                if self.myth2_dir.is_none() {
                    self.myth2_dir = discover_myth2_dir();
                }
                if let Some(dir) = self.myth2_dir.clone() {
                    self.reload_m2_catalog(&dir);
                } else {
                    self.m2_studio.catalog = None;
                    self.m2_studio.catalog_error = Some(
                        "Myth II data folder not found. Select a Myth II folder to load archives."
                            .to_owned(),
                    );
                    self.status_message =
                        "Myth II Mode active (select Myth II folder to begin)".to_owned();
                }
            }
            EditorGame::Myth3 => {
                self.status_message = "Switched to Myth III workspace".to_owned();
            }
        }
        if persist {
            self.save_ballistic_state();
        }
    }

    pub(super) fn reload_m2_catalog(&mut self, dir: &Path) {
        match M2Catalog::open(dir, &self.m2_studio.active_plugins) {
            Ok(catalog) => {
                let map_count = catalog.maps().len();
                let tag_count = catalog.entries().len();
                self.m2_studio.catalog_error = None;
                self.m2_studio.catalog = Some(catalog);
                self.status_message = format!(
                    "Loaded Myth II archive: {tag_count} tags, {map_count} maps from {}",
                    dir.display()
                );
                let first_map = self.m2_studio.catalog.as_ref().and_then(|c| {
                    c.merged_maps(&self.m2_studio.plugin_project)
                        .first()
                        .map(|m| m.id)
                });
                let target_map = self
                    .m2_studio
                    .selected_map
                    .filter(|&id| {
                        self.m2_studio.catalog.as_ref().is_some_and(|c| {
                            c.tag_exists(&self.m2_studio.plugin_project, b"mesh", id)
                        })
                    })
                    .or(first_map);
                if let Some(map_id) = target_map {
                    self.open_m2_map(map_id);
                }
            }
            Err(err) => {
                self.m2_studio.catalog = None;
                self.m2_studio.catalog_error = Some(format!("{err}"));
                self.error_banner = Some(format!("Myth II load error: {err}"));
            }
        }
    }

    pub fn open_m2_map(&mut self, mesh_id: FourCC) {
        self.m2_studio.selected_map = Some(mesh_id);
        self.m2_studio.active_tab = None;

        if self.m2_studio.preset.mesh_id != mesh_id {
            let preserve_settings = !self.m2_studio.preset.dirty;
            let default_plugin = self.default_plugin_name_for_map(mesh_id);
            if preserve_settings {
                let author = self.m2_studio.preset.author.clone();
                let mut next = M2PresetState::new_for_map(mesh_id, &default_plugin);
                next.author = author;
                if let Some(ck) = self.plugin_checksum_for_map(mesh_id) {
                    next.checksums = vec![ck];
                }
                self.m2_studio.preset = next;
            } else {
                self.m2_studio.preset.mesh_id = mesh_id;
                if self.m2_studio.preset.plugin.trim().is_empty() {
                    self.m2_studio.preset.plugin = default_plugin;
                }
            }
            self.m2_studio.preset_report = Some(self.m2_studio.preset.validate());
        }

        self.viewport.ensure_m2_mesh_loaded(
            self.m2_studio.catalog.as_ref(),
            &self.m2_studio.plugin_project,
            mesh_id,
            self.m2_studio.plugin_revision,
            &self.m2_studio.preset,
        );
        self.refresh_m2_lint();
        self.select_m2_marker(None);
    }

    pub fn resolved_m2_map_title(&self, mesh_id: FourCC) -> String {
        if let Some(cat) = self.m2_studio.catalog.as_ref()
            && let Some(entry) = cat
                .merged_maps(&self.m2_studio.plugin_project)
                .into_iter()
                .find(|m| m.id == mesh_id)
        {
            return entry.display_name;
        }
        self.m2_studio
            .plugin_project
            .map_title_for(mesh_id)
            .unwrap_or_else(|| "Myth II Map".to_owned())
    }

    pub fn select_m2_marker(&mut self, marker_index: Option<usize>) {
        self.m2_studio.selected_marker = marker_index;
        let mut set = HashSet::new();
        if let Some(idx) = marker_index {
            set.insert(idx);
        }
        self.viewport
            .update_m2_selection_overlay(&set, AxisMode::Local);
        if let Some(active_map) = self.m2_studio.selected_map {
            let map_key = TagKey::new(FourCC(*b"mesh"), active_map);
            if let Some(session) = self.m2_studio.tag_editors.get_mut(&map_key) {
                session.selected_marker = marker_index;
            }
        }
    }

    fn default_plugin_name_for_map(&self, mesh_id: FourCC) -> String {
        if let Some(cat) = &self.m2_studio.catalog
            && let Some(entry) = cat.get(TagKey::new(FourCC(*b"mesh"), mesh_id))
            && let M2TagOrigin::Plugin(name) = &entry.origin
        {
            return name.clone();
        }
        if !self.m2_studio.plugin_project.tags.is_empty()
            && !self.m2_studio.plugin_project.name.trim().is_empty()
        {
            return self.m2_studio.plugin_project.name.clone();
        }
        "Stock / Custom Plugin".to_owned()
    }

    fn plugin_checksum_for_map(&self, mesh_id: FourCC) -> Option<u32> {
        let cat = self.m2_studio.catalog.as_ref()?;
        let entry = cat.get(TagKey::new(FourCC(*b"mesh"), mesh_id))?;
        let M2TagOrigin::Plugin(name) = &entry.origin else {
            return None;
        };
        cat.installed_plugins()
            .iter()
            .find(|p| {
                p.plugin_name.eq_ignore_ascii_case(name) || p.file_name.eq_ignore_ascii_case(name)
            })
            .map(|p| p.checksum)
    }

    pub fn refresh_m2_lint(&mut self) {
        let Some(mesh_id) = self.m2_studio.selected_map else {
            self.m2_studio.lint_report = None;
            return;
        };
        let Some(cat) = self.m2_studio.catalog.as_ref() else {
            return;
        };
        let key = TagKey::new(FourCC(*b"mesh"), mesh_id);
        let Ok((_, _, raw_bytes)) = cat.resolve_tag_data(&self.m2_studio.plugin_project, key)
        else {
            return;
        };
        let Ok(mut parsed) = MeshTag::from_bytes(&raw_bytes) else {
            return;
        };
        parsed.mesh_id = mesh_id;
        self.m2_studio.lint_report = Some(lint_m2_mesh(
            &parsed,
            &raw_bytes,
            cat,
            &self.m2_studio.plugin_project,
        ));
    }

    pub fn open_m2_tag_tab(&mut self, key: TagKey) {
        self.m2_studio.selected_catalog_tag = Some(key);
        let is_active_map_mesh =
            key.group == FourCC(*b"mesh") && self.m2_studio.selected_map == Some(key.id);
        if let Some(pos) = self.m2_studio.open_tabs.iter().position(|t| t.key == key) {
            self.m2_studio.active_tab = Some(pos);
            if is_active_map_mesh && let Some(session) = self.m2_studio.tag_editors.get_mut(&key) {
                session.selected_marker = self.m2_studio.selected_marker;
            }
            return;
        }
        let resolved = if let Some(tag) = self.m2_studio.plugin_project.get_tag(key) {
            Some((
                tag.header.name_as_str().into_owned(),
                M2TagOrigin::Project,
                tag.data.clone(),
            ))
        } else if let Some(cat) = &self.m2_studio.catalog
            && let Ok((hdr, origin, data)) = cat.read_tag_data(key)
        {
            Some((hdr.name_as_str().into_owned(), origin, data))
        } else {
            None
        };

        let Some((name, origin, data)) = resolved else {
            self.error_banner = Some(format!("Myth II tag {key} not found"));
            return;
        };

        let summary_lines = inspect_m2_summary(key.group, key.id, &data);
        if let Ok(Some(mut session)) = M2TagEditorSession::from_bytes(key.group, key.id, &data) {
            if is_active_map_mesh {
                session.selected_marker = self.m2_studio.selected_marker;
            }
            self.m2_studio.tag_editors.insert(key, session);
        }
        self.m2_studio.open_tabs.push(M2OpenTab {
            key,
            name,
            origin,
            byte_len: data.len(),
            summary_lines,
        });
        self.m2_studio.active_tab = Some(self.m2_studio.open_tabs.len() - 1);
    }

    pub fn request_close_m2_tag_tab(&mut self, key: TagKey) {
        let is_dirty = self
            .m2_studio
            .tag_editors
            .get(&key)
            .is_some_and(|e| e.dirty);
        if is_dirty {
            self.modal = Some(ModalDialog::UnsavedChanges {
                pending: PendingAction::M2CloseTagTab(key),
            });
        } else {
            self.close_m2_tag_tab_immediately(key);
        }
    }

    pub(super) fn close_m2_tag_tab_immediately(&mut self, key: TagKey) {
        if let Some(idx) = self.m2_studio.open_tabs.iter().position(|t| t.key == key) {
            self.m2_studio.open_tabs.remove(idx);
            self.m2_studio.tag_editors.remove(&key);
            if let Some(active) = self.m2_studio.active_tab {
                if active == idx {
                    self.m2_studio.active_tab = None;
                } else if active > idx {
                    self.m2_studio.active_tab = Some(active - 1);
                }
            }
        } else {
            self.m2_studio.tag_editors.remove(&key);
        }
    }

    pub fn copy_m2_tag_to_project(&mut self, key: TagKey) {
        let Some(cat) = &self.m2_studio.catalog else {
            return;
        };
        if let Err(err) = self.m2_studio.plugin_project.copy_from_catalog(cat, key) {
            self.error_banner = Some(format!("Failed copying {key} to active plugin: {err}"));
            return;
        }
        self.m2_studio.plugin_revision = self.m2_studio.plugin_revision.wrapping_add(1);
        if let Some(tab) = self.m2_studio.open_tabs.iter_mut().find(|t| t.key == key) {
            tab.origin = M2TagOrigin::Project;
        }
        self.status_message = format!("Copied {key} to active Myth II plugin");
    }

    pub(super) fn apply_m2_tag_editor_to_project(&mut self, key: TagKey) {
        let _ = self.try_apply_m2_tag_editor_to_project(key);
    }

    pub(super) fn try_apply_m2_tag_editor_to_project(&mut self, key: TagKey) -> bool {
        let Some(editor) = self.m2_studio.tag_editors.get_mut(&key) else {
            return false;
        };
        let bytes = match editor.serialize_bytes() {
            Ok(b) => b,
            Err(err) => {
                self.error_banner = Some(format!("Failed encoding {key}: {err}"));
                return false;
            }
        };
        let header = if let Some(tag) = self.m2_studio.plugin_project.get_tag(key) {
            tag.header.clone()
        } else if let Some(cat) = &self.m2_studio.catalog
            && let Some(entry) = cat.get(key)
        {
            entry.header.clone()
        } else {
            self.error_banner = Some(format!("Missing tag header for {key}"));
            return false;
        };
        editor.dirty = false;
        let summary_lines = inspect_m2_summary(key.group, key.id, &bytes);
        let len = bytes.len();
        self.m2_studio.plugin_project.upsert_tag(header, bytes);
        self.m2_studio.plugin_revision = self.m2_studio.plugin_revision.wrapping_add(1);
        if let Some(tab) = self.m2_studio.open_tabs.iter_mut().find(|t| t.key == key) {
            tab.origin = M2TagOrigin::Project;
            tab.byte_len = len;
            tab.summary_lines = summary_lines;
        }
        if let Some(mesh_id) = self.m2_studio.selected_map {
            self.viewport.ensure_m2_mesh_loaded(
                self.m2_studio.catalog.as_ref(),
                &self.m2_studio.plugin_project,
                mesh_id,
                self.m2_studio.plugin_revision,
                &self.m2_studio.preset,
            );
            let marker_len = self.viewport.m2_scene().map(|s| s.mesh().markers.len());
            let valid_sel = self
                .m2_studio
                .selected_marker
                .filter(|&idx| marker_len.is_none_or(|len| idx < len));
            self.select_m2_marker(valid_sel);
            self.refresh_m2_lint();
        }
        self.error_banner = None;
        self.status_message = format!("Applied changes to {key} in active Myth II plugin");
        true
    }

    pub(super) fn flush_dirty_m2_tag_editors(&mut self) -> bool {
        let mut dirty_keys: Vec<TagKey> = self
            .m2_studio
            .tag_editors
            .iter()
            .filter(|(_, s)| s.dirty)
            .map(|(&k, _)| k)
            .collect();
        dirty_keys.sort_by(|a, b| a.group.0.cmp(&b.group.0).then_with(|| a.id.0.cmp(&b.id.0)));
        for key in dirty_keys {
            if !self.try_apply_m2_tag_editor_to_project(key) {
                return false;
            }
        }
        true
    }

    pub(super) fn reset_m2_plugin_project(&mut self) {
        self.m2_studio.plugin_project = M2PluginProject::new_empty();
        self.m2_studio.plugin_revision = self.m2_studio.plugin_revision.wrapping_add(1);
        self.m2_studio.open_tabs.clear();
        self.m2_studio.active_tab = None;
        self.m2_studio.tag_editors.clear();
        self.m2_studio.preset.dirty = false;
        if let Some(map_id) = self.m2_studio.selected_map {
            let map_exists = self
                .m2_studio
                .catalog
                .as_ref()
                .is_some_and(|c| c.tag_exists(&self.m2_studio.plugin_project, b"mesh", map_id));
            if map_exists {
                self.open_m2_map(map_id);
            } else {
                self.m2_studio.selected_map = None;
                self.viewport.invalidate();
            }
        }
        self.status_message = "Created new untitled Myth II plugin project".to_owned();
    }

    pub(super) fn active_m2_tag_editor_info(&self) -> Option<(TagKey, bool)> {
        let tab_idx = self.m2_studio.active_tab?;
        let tab = self.m2_studio.open_tabs.get(tab_idx)?;
        if !self.m2_studio.tag_editors.contains_key(&tab.key) {
            return None;
        }
        Some((tab.key, tab.origin.is_read_only()))
    }

    pub(super) fn render_game_switcher(&mut self, ui: &mut egui::Ui) {
        let palette = BallisticPalette::for_ui(ui);
        for game in EditorGame::ALL {
            let selected = self.editor_game == game;
            let btn = if selected {
                egui::Button::new(
                    RichText::new(game.label())
                        .small()
                        .strong()
                        .color(palette.primary_btn_text),
                )
                .fill(palette.primary_btn_bg)
            } else {
                egui::Button::new(RichText::new(game.label()).small())
            };
            if ui
                .add(btn)
                .on_hover_text(format!("Switch workspace to {}", game.full_name()))
                .clicked()
                && !selected
            {
                self.set_editor_game(game);
            }
        }
    }

    pub(super) fn trigger_open_m2_plugin(&mut self, ctx: &egui::Context) {
        let start = self
            .m2_studio
            .plugin_project
            .path
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .or_else(|| self.myth2_dir.as_ref().map(|d| d.join("plugins")));
        self.spawn_picker(ctx, move || {
            PickerRequest::OpenM2Plugin(pick_open_file(
                "Open Myth II Plugin (.tag)",
                start.as_deref(),
                "Myth II Plugin",
                "tag",
            ))
        });
    }

    pub(super) fn trigger_save_m2_plugin(&mut self, ctx: &egui::Context, save_as: bool) {
        self.trigger_save_m2_plugin_with_after(ctx, save_as, None);
    }

    pub(super) fn trigger_save_m2_plugin_with_after(
        &mut self,
        ctx: &egui::Context,
        save_as: bool,
        after: Option<PendingAction>,
    ) {
        if !self.flush_dirty_m2_tag_editors() {
            return;
        }
        if !save_as && self.m2_studio.plugin_project.path.is_some() {
            match self.m2_studio.plugin_project.save() {
                Ok(crc) => {
                    self.error_banner = None;
                    self.status_message = format!(
                        "Saved Myth II plugin (checksum 0x{crc:08x}) to {}",
                        self.m2_studio
                            .plugin_project
                            .path
                            .as_deref()
                            .map_or_else(String::new, |p| p.display().to_string())
                    );
                    if let Some(next) = after {
                        if self.m2_studio.preset.dirty {
                            self.trigger_save_m2_preset_with_after(ctx, Some(next));
                        } else {
                            self.execute_pending_action(next, ctx);
                        }
                    }
                }
                Err(err) => {
                    self.error_banner = Some(format!("Failed saving Myth II plugin: {err}"));
                }
            }
            return;
        }
        let start = self
            .m2_studio
            .plugin_project
            .path
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .or_else(|| self.myth2_dir.as_ref().map(|d| d.join("plugins")));
        self.spawn_picker(ctx, move || PickerRequest::SaveM2Plugin {
            path: pick_save_file(
                "Save Myth II Plugin (.tag)",
                start.as_deref(),
                "custom_plugin.tag",
                "Myth II Plugin",
                "tag",
            ),
            after,
        });
    }

    pub(super) fn trigger_open_m2_preset(&mut self, ctx: &egui::Context) {
        let start = self
            .m2_studio
            .preset
            .loaded_path
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .or_else(|| self.config_dir.as_ref().map(|d| d.join("presets")));
        self.spawn_picker(ctx, move || {
            PickerRequest::OpenM2Preset(pick_open_file(
                "Load Preset Sidecar (*.preset.toml)",
                start.as_deref(),
                "Mandrake Preset",
                "toml",
            ))
        });
    }

    pub(super) fn trigger_save_m2_preset(&mut self, ctx: &egui::Context) {
        self.trigger_save_m2_preset_with_after(ctx, None);
    }

    pub(super) fn trigger_save_m2_preset_with_after(
        &mut self,
        ctx: &egui::Context,
        after: Option<PendingAction>,
    ) {
        if after.is_some()
            && let Some(existing_path) = self.m2_studio.preset.loaded_path.clone()
        {
            match self.m2_studio.preset.save_to_path(&existing_path) {
                Ok(report) => {
                    let errs = report.error_count();
                    let warns = report.warning_count();
                    self.m2_studio.preset_report = Some(report);
                    self.error_banner = None;
                    self.status_message = format!(
                        "Exported preset to {} ({errs}E/{warns}W)",
                        existing_path.display()
                    );
                    if let Some(next) = after {
                        self.execute_pending_action(next, ctx);
                    }
                }
                Err(err) => {
                    self.error_banner = Some(format!("Failed exporting preset: {err}"));
                }
            }
            return;
        }
        let start = self
            .m2_studio
            .preset
            .loaded_path
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .or_else(|| self.config_dir.as_ref().map(|d| d.join("presets")));
        let default_name = format!("{}.preset.toml", self.m2_studio.preset.safe_filename_stem());
        self.spawn_picker(ctx, move || PickerRequest::SaveM2Preset {
            path: pick_save_file(
                "Export Mandrake Preset (*.preset.toml)",
                start.as_deref(),
                &default_name,
                "Mandrake Preset",
                "toml",
            ),
            after,
        });
    }

    pub(super) fn launch_m2_test_in_mandrake(&mut self, ctx: &egui::Context) {
        let Some(dir) = self.myth2_dir.clone() else {
            self.error_banner = Some("Select a Myth II folder first".to_owned());
            return;
        };
        let Some(mesh_id) = self.m2_studio.selected_map else {
            self.error_banner = Some("Select a Myth II map (mesh) first".to_owned());
            return;
        };

        if !self.flush_dirty_m2_tag_editors() {
            return;
        }

        let mut plugins = self.m2_studio.active_plugins.clone();
        let mut scope_plugins = plugins.clone();
        let mut temp_file: Option<PathBuf> = None;

        if !self.m2_studio.plugin_project.tags.is_empty() {
            let plugins_dir = dir.join("plugins");
            if let Err(err) = std::fs::create_dir_all(&plugins_dir) {
                self.error_banner = Some(format!(
                    "Failed creating Myth II plugins directory {}: {err}",
                    plugins_dir.display()
                ));
                return;
            }
            let preview_name = format!("_ballistic_m2_studio_preview_{}.tag", std::process::id());
            let preview_path = plugins_dir.join(&preview_name);
            let (bytes, _) = match self.m2_studio.plugin_project.serialize_bytes() {
                Ok(res) => res,
                Err(err) => {
                    self.error_banner = Some(format!(
                        "Failed serializing active Myth II plugin for launch: {err}"
                    ));
                    return;
                }
            };
            if let Err(err) = mandrake_common::desktop::write_replacing(&preview_path, &bytes) {
                self.error_banner = Some(format!(
                    "Failed staging preview plugin {}: {err}",
                    preview_path.display()
                ));
                return;
            }
            plugins.push(preview_name.clone());
            scope_plugins.push(preview_name);
            if !self.m2_studio.plugin_project.name.trim().is_empty() {
                scope_plugins.push(self.m2_studio.plugin_project.name.clone());
            }
            temp_file = Some(preview_path);
        }

        let staged = match stage_m2_preview_config_dir(
            self.config_dir.as_deref(),
            &self.m2_studio.preset,
            &scope_plugins,
        ) {
            Ok(s) => s,
            Err(err) => {
                if let Some(f) = temp_file {
                    let _ = std::fs::remove_file(f);
                }
                self.error_banner = Some(format!("Failed staging preview configuration: {err}"));
                return;
            }
        };

        let mut cmd = build_m2_play_command(
            &self.mandrake_bin,
            &dir,
            mesh_id,
            &plugins,
            &self.m2_studio.preset,
        );
        cmd.args.push(std::ffi::OsString::from("--conf"));
        cmd.args.push(staged.conf_path.into_os_string());

        let cmd_display = cmd.display_command();
        let (tx, rx) = mpsc::channel();
        let repaint_ctx = ctx.clone();
        std::thread::spawn(move || {
            let res = run_mandrake_blocking(&cmd);
            let _ = tx.send(res);
            repaint_ctx.request_repaint();
        });
        self.error_banner = None;
        self.launch_error_detail = None;
        self.running = Some(RunningMandrake {
            rx,
            command_display: cmd_display,
            temp_plugin: temp_file,
            temp_dir: Some(staged.stage_dir),
        });
        self.status_message = format!("Launched Mandrake for Myth II map '{mesh_id}'");
    }

    pub(super) fn render_m2_toolbar(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let palette = BallisticPalette::for_ui(ui);
        ui.horizontal_wrapped(|ui| {
            self.render_game_switcher(ui);
            ui.separator();

            if ui.button("Open .tag...").clicked() {
                self.request_guarded_action(PendingAction::M2OpenPlugin, &ctx);
            }
            let has_tag_edits = self.m2_studio.plugin_project.dirty
                || self.m2_studio.tag_editors.values().any(|s| s.dirty);
            let save_lbl = if has_tag_edits {
                "Save .tag *"
            } else {
                "Save .tag"
            };
            if ui.button(save_lbl).clicked() {
                self.trigger_save_m2_plugin(&ctx, false);
            }
            if ui.button("Save As...").clicked() {
                self.trigger_save_m2_plugin(&ctx, true);
            }
            ui.separator();

            if ui.button("Load Preset...").clicked() {
                self.trigger_open_m2_preset(&ctx);
            }
            let export_lbl = if self.m2_studio.preset.dirty {
                "Export Preset... *"
            } else {
                "Export Preset..."
            };
            if ui.button(export_lbl).clicked() {
                self.trigger_save_m2_preset(&ctx);
            }
            ui.separator();

            let can_run = self.myth2_dir.is_some()
                && self.m2_studio.selected_map.is_some()
                && self.running.is_none();
            let run_lbl = if self.running.is_some() {
                "Running Mandrake...".to_owned()
            } else if let Some(id) = self.m2_studio.selected_map {
                format!("Test '{id}' in Mandrake")
            } else {
                "Test in Mandrake".to_owned()
            };
            let (fill, fg) = if can_run {
                (palette.run_btn_bg, palette.run_btn_text)
            } else {
                (palette.run_btn_disabled_bg, palette.run_btn_disabled_text)
            };
            if ui
                .add_enabled(
                    can_run,
                    egui::Button::new(RichText::new(run_lbl).strong().color(fg)).fill(fill),
                )
                .clicked()
            {
                self.launch_m2_test_in_mandrake(&ctx);
            }

            ui.separator();
            ui.toggle_value(&mut self.show_all_tags_panel, "Tag Browser");
            ui.toggle_value(&mut self.m2_studio.show_preset_studio, "Preset Studio");

            let (errs, warns) = self
                .m2_studio
                .lint_report
                .as_ref()
                .map_or((0, 0), |r| (r.error_count(), r.warning_count()));
            let lint_lbl = if errs > 0 || warns > 0 {
                format!("Map Linter ({errs}E/{warns}W)")
            } else {
                "Map Linter".to_owned()
            };
            ui.toggle_value(&mut self.m2_studio.show_linter_drawer, lint_lbl);

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Select Myth II Folder...").clicked() {
                    self.trigger_pick_myth2_folder(&ctx);
                }
                if let Some(cat) = &self.m2_studio.catalog {
                    badge(
                        ui,
                        &format!("Myth II ({} maps)", cat.maps().len()),
                        palette.badge_valid_bg,
                        palette.badge_text,
                    );
                } else {
                    badge(
                        ui,
                        "No Myth II Folder",
                        palette.badge_unconfigured_bg,
                        palette.badge_text,
                    );
                }
            });
        });
    }
}
