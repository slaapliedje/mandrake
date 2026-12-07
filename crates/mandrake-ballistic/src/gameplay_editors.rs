use std::collections::VecDeque;
use std::ops::{BitAnd, BitAndAssign, BitOrAssign, Deref, DerefMut, Not};

use anyhow::Result;
use egui::{Color32, CornerRadius, Margin, RichText, Sense, Stroke, Vec2};
use mandrake_common::FourCC;
use mandrake_tag::m3::{
    M3_DAMAGE_TYPES, M3EditableDamage, M3EditableLpgrTag, M3EditableMonsterAttack,
    M3EditableMonsterTag, M3EditableProjectileGroupPart, M3EditableProjectileGroupTag,
    M3EditableProjectileTag, M3EditableSceneryTag, M3EditableUnitTag,
};
use mandrake_tag::projectile::{
    DAMAGE_FLAG_AREA, DAMAGE_FLAG_DELAYED_EXPLOSION, DAMAGE_FLAG_PROJECTILE,
    PROJECTILE_FLAG_DETONATES_AT_CREATION, PROJECTILE_FLAG_DETONATES_WITHOUT_TARGET,
};
use mandrake_tag::scenery::SceneryTag;
use mandrake_tag::unit::{MONSTER_FLAG_FLYING, MONSTER_FLAG_SPEED_DECIDES_IMPASSABLE};

use crate::catalog::{TagCatalog, TagKey};
use crate::mesh_header_editor::render_tag_picker;
use crate::overlays::TERRAIN_TYPES;
use crate::project::PluginProject;
use crate::tag_editors::{
    TagEditorAction, impl_buffered_editor_deref, render_editor_bar_with_undo, rgb16_hex_string,
    rgb16_to_color32, rgb16_to_srgb, srgb_to_rgb16,
};
use crate::theme::BallisticPalette;

const MONSTER_FLAG_DEFS: &[(u32, &str)] = &[
    (MONSTER_FLAG_FLYING, "Flying"),
    (
        MONSTER_FLAG_SPEED_DECIDES_IMPASSABLE,
        "Terrain Speed Decides Impassable",
    ),
];

const PROJECTILE_FLAG_DEFS: &[(u32, &str)] = &[
    (
        PROJECTILE_FLAG_DETONATES_AT_CREATION,
        "Detonates at Creation",
    ),
    (
        PROJECTILE_FLAG_DETONATES_WITHOUT_TARGET,
        "Detonates Without Target",
    ),
];

const DAMAGE_FLAG_DEFS: &[(u16, &str)] = &[
    (DAMAGE_FLAG_DELAYED_EXPLOSION, "Delayed Explosion"),
    (DAMAGE_FLAG_PROJECTILE, "Projectile"),
    (DAMAGE_FLAG_AREA, "Area Damage"),
];

const SCENERY_FLAG_DEFS: &[(u32, &str)] = &[(
    SceneryTag::FLAG_MARKS_CELLS_IMPASSABLE,
    "Marks Cells Impassable",
)];

pub const DAMAGE_TYPE_OPTIONS: &[(i16, &str)] = M3_DAMAGE_TYPES;

const UNIT_TXST_LABELS: [&str; M3EditableUnitTag::TXST_SLOT_COUNT] = [
    "Portrait / Slot 0 (txst)",
    "Variant Slot 1 (txst)",
    "Variant Slot 2 (txst)",
    "Variant Slot 3 (txst)",
];

const MONSTER_STLI_LABELS: [&str; M3EditableMonsterTag::STLI_REF_COUNT] = [
    "Unit Name List (stli)",
    "Description List (stli)",
    "Flavor Text List (stli)",
    "Extra String List (stli)",
];

const MONSTER_EXTRA_PRGR_LABELS: [&str; M3EditableMonsterTag::EXTRA_PRGR_COUNT] = [
    "Extra Group 1 (prgr)",
    "Extra Group 2 (prgr)",
    "Extra Group 3 (prgr)",
    "Extra Group 4 (prgr)",
];

const MONSTER_SOUND_LABELS: [&str; M3EditableMonsterTag::SOUND_COUNT] = [
    "Attack Order (soun)",
    "Move Order (soun)",
    "Selection (soun)",
    "Hit / Pain (soun)",
    "Death (soun)",
    "Melee / Action (soun)",
    "Special 1 (soun)",
    "Special 2 (soun)",
    "Ambient 1 (soun)",
    "Ambient 2 (soun)",
];

const PROJECTILE_SOUND_LABELS: [&str; M3EditableProjectileTag::SOUND_COUNT] = [
    "Flight Sound (soun)",
    "Rebound Sound (soun)",
    "Extra Sound (soun)",
];

const SCENERY_SKMD_LABELS: [&str; M3EditableSceneryTag::SKMD_COUNT] = [
    "Intact Model (skmd)",
    "Destroyed Model (skmd)",
    "Extra Model (skmd)",
];

const SCENERY_PRGR_LABELS: [&str; M3EditableSceneryTag::PRGR_COUNT] = [
    "Impact Group (prgr)",
    "Destroyed Group (prgr)",
    "Extra Group 3 (prgr)",
    "Extra Group 4 (prgr)",
];

pub fn active_continuous_widget_id(ctx: &egui::Context) -> Option<egui::Id> {
    ctx.dragged_id().or_else(|| {
        if ctx.egui_wants_keyboard_input() {
            ctx.memory(|m| m.focused())
        } else {
            None
        }
    })
}

#[derive(Clone, Debug)]
pub struct TagEditUndo<T> {
    undo_stack: VecDeque<T>,
    redo_stack: VecDeque<T>,
    max_entries: usize,
    active_gesture: Option<egui::Id>,
}

impl<T> Default for TagEditUndo<T> {
    fn default() -> Self {
        Self::with_capacity(Self::DEFAULT_MAX_ENTRIES)
    }
}

impl<T> TagEditUndo<T> {
    pub const DEFAULT_MAX_ENTRIES: usize = 128;

    pub fn with_capacity(max_entries: usize) -> Self {
        Self {
            undo_stack: VecDeque::new(),
            redo_stack: VecDeque::new(),
            max_entries: max_entries.max(1),
            active_gesture: None,
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    pub fn undo_len(&self) -> usize {
        self.undo_stack.len()
    }

    pub fn redo_len(&self) -> usize {
        self.redo_stack.len()
    }

    pub fn end_gesture(&mut self) {
        self.active_gesture = None;
    }

    pub fn clear(&mut self) {
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.active_gesture = None;
    }
}

impl<T: Clone + PartialEq> TagEditUndo<T> {
    pub fn record(&mut self, before: T, after: &T) {
        self.active_gesture = None;
        if before == *after {
            return;
        }
        if self.undo_stack.len() >= self.max_entries {
            self.undo_stack.pop_front();
        }
        self.undo_stack.push_back(before);
        self.redo_stack.clear();
    }

    pub fn record_unchanged_with_ui(&mut self, ctx: &egui::Context, current: &T) {
        let continuous_id = active_continuous_widget_id(ctx);
        if self.active_gesture.is_some() && self.active_gesture != continuous_id {
            self.active_gesture = None;
            if self.undo_stack.back() == Some(current) {
                self.undo_stack.pop_back();
            }
        }
    }

    pub fn record_with_ui(&mut self, ctx: &egui::Context, before: T, after: &T) {
        let continuous_id = active_continuous_widget_id(ctx);
        if before == *after {
            self.record_unchanged_with_ui(ctx, after);
            return;
        }

        if let Some(id) = continuous_id {
            if self.active_gesture == Some(id) && !self.undo_stack.is_empty() {
                self.redo_stack.clear();
                return;
            }
            if self.active_gesture.is_some() && self.undo_stack.back() == Some(&before) {
                self.undo_stack.pop_back();
            }
            self.record(before, after);
            self.active_gesture = Some(id);
            return;
        }

        let stopped_same =
            self.active_gesture.is_some() && ctx.drag_stopped_id() == self.active_gesture;
        if stopped_same && !self.undo_stack.is_empty() {
            self.active_gesture = None;
            self.redo_stack.clear();
            if self.undo_stack.back() == Some(after) {
                self.undo_stack.pop_back();
            }
            return;
        }

        if self.active_gesture.is_some() {
            self.active_gesture = None;
            if self.undo_stack.back() == Some(&before) {
                self.undo_stack.pop_back();
            }
        }
        self.record(before, after);
    }

    pub fn undo(&mut self, current: &mut T) -> bool {
        self.active_gesture = None;
        let Some(prev) = self.undo_stack.pop_back() else {
            return false;
        };
        if self.redo_stack.len() >= self.max_entries {
            self.redo_stack.pop_front();
        }
        self.redo_stack.push_back(current.clone());
        *current = prev;
        true
    }

    pub fn redo(&mut self, current: &mut T) -> bool {
        self.active_gesture = None;
        let Some(next) = self.redo_stack.pop_back() else {
            return false;
        };
        if self.undo_stack.len() >= self.max_entries {
            self.undo_stack.pop_front();
        }
        self.undo_stack.push_back(current.clone());
        *current = next;
        true
    }
}

#[derive(Clone, Debug)]
pub struct EditableTagBuffer<T> {
    pub value: T,
    saved: T,
    pub undo: TagEditUndo<T>,
    pub dirty: bool,
    pub edit_epoch: u64,
}

impl<T: Clone> EditableTagBuffer<T> {
    pub fn new(value: T) -> Self {
        let saved = value.clone();
        Self {
            value,
            saved,
            undo: TagEditUndo::default(),
            dirty: false,
            edit_epoch: 0,
        }
    }

    pub fn mark_clean(&mut self) {
        self.saved = self.value.clone();
        self.dirty = false;
        self.undo.end_gesture();
    }
}

impl<T> EditableTagBuffer<T> {
    pub fn can_undo(&self) -> bool {
        self.undo.can_undo()
    }

    pub fn can_redo(&self) -> bool {
        self.undo.can_redo()
    }

    pub fn undo_len(&self) -> usize {
        self.undo.undo_len()
    }

    pub fn redo_len(&self) -> usize {
        self.undo.redo_len()
    }
}

impl<T: Clone + PartialEq> EditableTagBuffer<T> {
    pub fn apply_edit(&mut self, edit: impl FnOnce(&mut T)) {
        let before = self.value.clone();
        edit(&mut self.value);
        if self.value != before {
            self.undo.record(before, &self.value);
            self.dirty = self.value != self.saved;
        }
    }

    pub fn undo(&mut self) -> bool {
        if self.undo.undo(&mut self.value) {
            self.edit_epoch = self.edit_epoch.wrapping_add(1);
            self.dirty = self.value != self.saved;
            true
        } else {
            false
        }
    }

    pub fn redo(&mut self) -> bool {
        if self.undo.redo(&mut self.value) {
            self.edit_epoch = self.edit_epoch.wrapping_add(1);
            self.dirty = self.value != self.saved;
            true
        } else {
            false
        }
    }

    pub fn record_discrete(&mut self, before: T) {
        self.undo.record(before, &self.value);
        self.dirty = self.value != self.saved;
    }

    pub fn record_with_ui(&mut self, ctx: &egui::Context, before: T) {
        self.undo.record_with_ui(ctx, before, &self.value);
        self.dirty = self.value != self.saved;
    }

    pub fn record_unchanged_with_ui(&mut self, ctx: &egui::Context) {
        self.undo.record_unchanged_with_ui(ctx, &self.value);
        self.dirty = self.value != self.saved;
    }

    pub(crate) fn render_bar(
        &mut self,
        ui: &mut egui::Ui,
        read_only: bool,
        actions: &mut Vec<TagEditorAction>,
        on_apply: impl FnOnce(&T) -> Result<(Vec<u8>, String)>,
    ) -> bool {
        let bar = render_editor_bar_with_undo(
            ui,
            read_only,
            self.dirty,
            self.undo.undo_len(),
            self.undo.redo_len(),
            actions,
        );
        if bar.apply_clicked {
            match on_apply(&self.value) {
                Ok((bytes, status)) => actions.push(TagEditorAction::Apply { bytes, status }),
                Err(e) => actions.push(TagEditorAction::Error(format!("{e}"))),
            }
        }
        let mut history_changed = false;
        if bar.undo {
            history_changed |= self.undo();
        }
        if bar.redo {
            history_changed |= self.redo();
        }
        history_changed
    }
}

fn section_card(
    ui: &mut egui::Ui,
    title: &str,
    subtitle: Option<&str>,
    body: impl FnOnce(&mut egui::Ui),
) {
    let palette = BallisticPalette::for_ui(ui);
    let inner_w = (ui.available_width() - 28.0).max(240.0);
    egui::Frame::new()
        .fill(palette.card_bg)
        .stroke(Stroke::new(1.0, palette.card_border))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(inner_w);
            ui.set_max_width(inner_w);
            ui.label(RichText::new(title).strong().color(palette.heading_text));
            if let Some(sub) = subtitle {
                ui.add(
                    egui::Label::new(RichText::new(sub).small().color(palette.muted_text)).wrap(),
                );
            }
            ui.add_space(6.0);
            body(ui);
        });
    ui.add_space(8.0);
}

fn warn_banner(ui: &mut egui::Ui, message: &str) {
    let palette = BallisticPalette::for_ui(ui);
    let inner_w = (ui.available_width() - 24.0).max(240.0);
    egui::Frame::new()
        .fill(palette.warn_banner_bg)
        .stroke(Stroke::new(1.0, palette.warn_banner_border))
        .corner_radius(CornerRadius::same(5))
        .inner_margin(Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.set_width(inner_w);
            ui.set_max_width(inner_w);
            ui.add(
                egui::Label::new(
                    RichText::new(message)
                        .small()
                        .strong()
                        .color(palette.warn_banner_text),
                )
                .wrap(),
            );
        });
    ui.add_space(6.0);
}

fn status_pill(ui: &mut egui::Ui, text: &str, fill: Color32, fg: Color32) {
    egui::Frame::new()
        .fill(fill)
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(text).small().strong().color(fg));
        });
}

fn draw_color_swatch(ui: &mut egui::Ui, color: Color32, size: Vec2) {
    let palette = BallisticPalette::for_ui(ui);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().rect(
        rect,
        CornerRadius::same(4),
        color,
        Stroke::new(1.0, palette.card_border),
        egui::StrokeKind::Inside,
    );
}

trait BitFlagsValue:
    egui::emath::Numeric
    + Copy
    + PartialEq
    + BitAnd<Output = Self>
    + BitOrAssign
    + BitAndAssign
    + Not<Output = Self>
{
    const HEX_DIGITS: usize;
    const ZERO: Self;
}

impl BitFlagsValue for u32 {
    const HEX_DIGITS: usize = 8;
    const ZERO: Self = 0;
}

impl BitFlagsValue for u16 {
    const HEX_DIGITS: usize = 4;
    const ZERO: Self = 0;
}

fn render_hex_flag_field<T: BitFlagsValue>(ui: &mut egui::Ui, value: &mut T, read_only: bool) {
    ui.add_enabled(
        !read_only,
        egui::DragValue::new(value)
            .hexadecimal(T::HEX_DIGITS, false, false)
            .prefix("0x"),
    );
}

fn render_flag_bits<T: BitFlagsValue>(
    ui: &mut egui::Ui,
    flags: &mut T,
    defs: &[(T, &str)],
    read_only: bool,
) {
    ui.horizontal_wrapped(|ui| {
        ui.label("Raw Flags");
        render_hex_flag_field(ui, flags, read_only);
    });
    if !defs.is_empty() {
        ui.add_space(4.0);
        ui.add_enabled_ui(!read_only, |ui| {
            ui.horizontal_wrapped(|ui| {
                for &(bit, label) in defs {
                    let mut active = (*flags & bit) != T::ZERO;
                    if ui.checkbox(&mut active, label).changed() {
                        if active {
                            *flags |= bit;
                        } else {
                            *flags &= !bit;
                        }
                    }
                }
            });
        });
    }
}

fn render_rgb16_color_row(ui: &mut egui::Ui, label: &str, color: &mut [u16; 3], read_only: bool) {
    let palette = BallisticPalette::for_ui(ui);
    ui.label(RichText::new(label).color(palette.secondary_text));
    ui.horizontal_wrapped(|ui| {
        draw_color_swatch(ui, rgb16_to_color32(*color), Vec2::new(42.0, 20.0));
        ui.add_enabled_ui(!read_only, |ui| {
            let mut srgb = rgb16_to_srgb(*color);
            if ui.color_edit_button_srgb(&mut srgb).changed() {
                *color = srgb_to_rgb16(srgb);
            }
            ui.label(RichText::new("R").small().color(palette.muted_text));
            ui.add(egui::DragValue::new(&mut color[0]).speed(256.0));
            ui.label(RichText::new("G").small().color(palette.muted_text));
            ui.add(egui::DragValue::new(&mut color[1]).speed(256.0));
            ui.label(RichText::new("B").small().color(palette.muted_text));
            ui.add(egui::DragValue::new(&mut color[2]).speed(256.0));
            if ui.small_button("Clear").clicked() {
                *color = [0, 0, 0];
            }
        });
        ui.label(
            RichText::new(rgb16_hex_string(*color))
                .small()
                .monospace()
                .color(palette.muted_text),
        );
    });
}

fn damage_type_label(ty: i16) -> String {
    DAMAGE_TYPE_OPTIONS
        .iter()
        .find(|&&(id, _)| id == ty)
        .map_or_else(|| format!("Custom ({ty})"), |&(_, name)| name.to_owned())
}

pub struct UnitEditorState {
    pub buf: EditableTagBuffer<M3EditableUnitTag>,
}

impl_buffered_editor_deref!(UnitEditorState => M3EditableUnitTag);

impl UnitEditorState {
    pub fn from_bytes(data: &[u8]) -> Result<Self> {
        Ok(Self {
            buf: EditableTagBuffer::new(M3EditableUnitTag::from_bytes(data)?),
        })
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        self.buf.value.to_bytes()
    }

    pub fn to_bytes_result(&self) -> Result<Vec<u8>> {
        Ok(self.to_bytes())
    }

    pub fn render_ui(
        &mut self,
        ui: &mut egui::Ui,
        key: TagKey,
        project: &PluginProject,
        catalog: Option<&TagCatalog>,
        read_only: bool,
        actions: &mut Vec<TagEditorAction>,
    ) {
        self.buf.render_bar(ui, read_only, actions, |unit| {
            Ok((unit.to_bytes(), format!("Saved unit {key}")))
        });

        let before = self.buf.value.clone();
        let epoch = self.buf.edit_epoch;

        if self.buf.value.monster_tag.is_none() {
            warn_banner(
                ui,
                "Monster reference (mons) is unset — placed markers of this unit will not resolve a model or stats.",
            );
        }

        section_card(
            ui,
            "Unit Identity & Flags",
            Some("Links this unit archetype to its Monster definition"),
            |ui| {
                egui::Grid::new(("unit_core", key.id.0))
                    .num_columns(2)
                    .spacing([14.0, 6.0])
                    .show(ui, |ui| {
                        render_tag_picker(
                            ui,
                            &format!("unit_mons_{}_{epoch}", key.id),
                            "Monster Definition (mons)",
                            &mut self.buf.value.monster_tag,
                            &[FourCC(*b"mons")],
                            project,
                            catalog,
                            read_only,
                        );
                        ui.end_row();

                        ui.label("Flags");
                        render_hex_flag_field(ui, &mut self.buf.value.flags, read_only);
                        ui.end_row();
                    });
            },
        );

        section_card(
            ui,
            "Team & Armor Colors (RGB16)",
            Some("Live preview of primary and secondary tint channels"),
            |ui| {
                let palette = BallisticPalette::for_ui(ui);
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new("Combined Preview")
                            .small()
                            .color(palette.muted_text),
                    );
                    draw_color_swatch(
                        ui,
                        rgb16_to_color32(self.buf.value.primary_color),
                        Vec2::new(64.0, 22.0),
                    );
                    draw_color_swatch(
                        ui,
                        rgb16_to_color32(self.buf.value.secondary_color),
                        Vec2::new(64.0, 22.0),
                    );
                    ui.label(
                        RichText::new(format!(
                            "Primary {}  /  Secondary {}",
                            rgb16_hex_string(self.buf.value.primary_color),
                            rgb16_hex_string(self.buf.value.secondary_color)
                        ))
                        .small()
                        .monospace()
                        .color(palette.secondary_text),
                    );
                });
                ui.add_space(6.0);
                egui::Grid::new(("unit_colors", key.id.0))
                    .num_columns(2)
                    .spacing([14.0, 6.0])
                    .show(ui, |ui| {
                        render_rgb16_color_row(
                            ui,
                            "Primary Color",
                            &mut self.buf.value.primary_color,
                            read_only,
                        );
                        ui.end_row();
                        render_rgb16_color_row(
                            ui,
                            "Secondary Color",
                            &mut self.buf.value.secondary_color,
                            read_only,
                        );
                        ui.end_row();
                    });
            },
        );

        section_card(
            ui,
            "Texture Stack Slots (4x txst)",
            Some("Portrait and skin variant overrides"),
            |ui| {
                egui::Grid::new(("unit_txst", key.id.0))
                    .num_columns(2)
                    .spacing([14.0, 6.0])
                    .show(ui, |ui| {
                        for (i, slot) in self.buf.value.txst_slots.iter_mut().enumerate() {
                            render_tag_picker(
                                ui,
                                &format!("unit_txst_{}_{i}_{epoch}", key.id),
                                UNIT_TXST_LABELS[i],
                                slot,
                                &[FourCC(*b"txst")],
                                project,
                                catalog,
                                read_only,
                            );
                            ui.end_row();
                        }
                    });
            },
        );

        self.buf.record_with_ui(ui.ctx(), before);
    }
}

pub struct MonsterEditorState {
    pub buf: EditableTagBuffer<M3EditableMonsterTag>,
}

impl_buffered_editor_deref!(MonsterEditorState => M3EditableMonsterTag);

impl MonsterEditorState {
    pub fn from_bytes(data: &[u8]) -> Result<Self> {
        Ok(Self {
            buf: EditableTagBuffer::new(M3EditableMonsterTag::from_bytes(data)?),
        })
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        self.buf.value.to_bytes()
    }

    pub fn to_bytes_result(&self) -> Result<Vec<u8>> {
        Ok(self.to_bytes())
    }

    pub fn render_ui(
        &mut self,
        ui: &mut egui::Ui,
        key: TagKey,
        project: &PluginProject,
        catalog: Option<&TagCatalog>,
        read_only: bool,
        actions: &mut Vec<TagEditorAction>,
    ) {
        self.buf.render_bar(ui, read_only, actions, |monster| {
            Ok((monster.to_bytes(), format!("Saved mons {key}")))
        });

        let before = self.buf.value.clone();
        let epoch = self.buf.edit_epoch;
        let palette = BallisticPalette::for_ui(ui);

        if self.buf.value.skmd_tag.is_none() {
            warn_banner(
                ui,
                "Skeletal model (skmd) is unset — this monster will have no 3D mesh in the viewport or game.",
            );
        }

        section_card(
            ui,
            "Flags & Core Stats",
            Some("Movement, vision, physical bounds, ammo, mana, and combat thresholds"),
            |ui| {
                render_flag_bits(ui, &mut self.buf.value.flags, MONSTER_FLAG_DEFS, read_only);
                ui.add_space(8.0);
                ui.add_enabled_ui(!read_only, |ui| {
                    egui::Grid::new(("mons_stats", key.id.0))
                        .num_columns(4)
                        .spacing([14.0, 6.0])
                        .show(ui, |ui| {
                            ui.label("Sight Range");
                            ui.add(egui::DragValue::new(&mut self.buf.value.sight_range));
                            ui.label("Movement Speed");
                            ui.add(egui::DragValue::new(&mut self.buf.value.movement_speed));
                            ui.end_row();

                            ui.label("Turn Rate");
                            ui.add(egui::DragValue::new(&mut self.buf.value.turn_rate));
                            ui.label("Left-Handed Fraction");
                            ui.add(egui::DragValue::new(
                                &mut self.buf.value.left_handed_fraction,
                            ));
                            ui.end_row();

                            ui.label("Radius");
                            ui.add(egui::DragValue::new(&mut self.buf.value.radius));
                            ui.label("Height");
                            ui.add(egui::DragValue::new(&mut self.buf.value.height));
                            ui.end_row();

                            ui.label("Monster Class");
                            ui.add(egui::DragValue::new(&mut self.buf.value.monster_class));
                            ui.label("Carry Class");
                            ui.add(egui::DragValue::new(&mut self.buf.value.carry_class));
                            ui.end_row();

                            ui.label("Ammo Min / Delta");
                            ui.horizontal(|ui| {
                                ui.add(egui::DragValue::new(&mut self.buf.value.ammo_min));
                                ui.label("±");
                                ui.add(egui::DragValue::new(&mut self.buf.value.ammo_delta));
                            });
                            ui.label("Max Ammo");
                            ui.add(egui::DragValue::new(&mut self.buf.value.max_ammo));
                            ui.end_row();

                            ui.label("Max Mana");
                            ui.add(egui::DragValue::new(&mut self.buf.value.max_mana));
                            ui.label("Mana Regen");
                            ui.add(egui::DragValue::new(&mut self.buf.value.mana_regen));
                            ui.end_row();

                            ui.label("Explode Threshold");
                            ui.add(egui::DragValue::new(&mut self.buf.value.explode_threshold));
                            ui.label("Flinch Threshold");
                            ui.add(egui::DragValue::new(&mut self.buf.value.flinch_threshold));
                            ui.end_row();
                        });
                });
            },
        );

        section_card(
            ui,
            "Model, Physics & Linked Tags",
            Some("Core visual, physics, effect, string list, and death projectile groups"),
            |ui| {
                egui::Grid::new(("mons_refs", key.id.0))
                    .num_columns(2)
                    .spacing([14.0, 6.0])
                    .show(ui, |ui| {
                        render_tag_picker(
                            ui,
                            &format!("mons_skmd_{}_{epoch}", key.id),
                            "Skeletal Model (skmd)",
                            &mut self.buf.value.skmd_tag,
                            &[FourCC(*b"skmd")],
                            project,
                            catalog,
                            read_only,
                        );
                        ui.end_row();

                        render_tag_picker(
                            ui,
                            &format!("mons_obje_{}_{epoch}", key.id),
                            "Object Physics (obje)",
                            &mut self.buf.value.object_tag,
                            &[FourCC(*b"obje")],
                            project,
                            catalog,
                            read_only,
                        );
                        ui.end_row();

                        render_tag_picker(
                            ui,
                            &format!("mons_lpgr_{}_{epoch}", key.id),
                            "Local Effect (lpgr)",
                            &mut self.buf.value.lpgr_tag,
                            &[FourCC(*b"lpgr")],
                            project,
                            catalog,
                            read_only,
                        );
                        ui.end_row();

                        render_tag_picker(
                            ui,
                            &format!("mons_proj_ammo_{}_{epoch}", key.id),
                            "Ammo Projectile (proj)",
                            &mut self.buf.value.proj_ammo,
                            &[FourCC(*b"proj")],
                            project,
                            catalog,
                            read_only,
                        );
                        ui.end_row();

                        render_tag_picker(
                            ui,
                            &format!("mons_ammo_icon_{}_{epoch}", key.id),
                            "Ammo Icon (txst / spri / .256)",
                            &mut self.buf.value.ammo_icon_tag,
                            &[FourCC(*b"txst"), FourCC(*b"spri"), FourCC(*b".256")],
                            project,
                            catalog,
                            read_only,
                        );
                        ui.end_row();

                        render_tag_picker(
                            ui,
                            &format!("mons_prgr_exp_{}_{epoch}", key.id),
                            "Exploding Group (prgr)",
                            &mut self.buf.value.prgr_exploding,
                            &[FourCC(*b"prgr")],
                            project,
                            catalog,
                            read_only,
                        );
                        ui.end_row();

                        render_tag_picker(
                            ui,
                            &format!("mons_prgr_die_{}_{epoch}", key.id),
                            "Dying Group (prgr)",
                            &mut self.buf.value.prgr_dying,
                            &[FourCC(*b"prgr")],
                            project,
                            catalog,
                            read_only,
                        );
                        ui.end_row();

                        render_tag_picker(
                            ui,
                            &format!("mons_prgr_mel_{}_{epoch}", key.id),
                            "Melee Death Group (prgr)",
                            &mut self.buf.value.prgr_melee_death,
                            &[FourCC(*b"prgr")],
                            project,
                            catalog,
                            read_only,
                        );
                        ui.end_row();
                    });

                ui.add_space(6.0);
                egui::CollapsingHeader::new("String Lists (4x stli) & Extra Groups (4x prgr)")
                    .id_salt(("mons_stli_extra", key.id.0))
                    .default_open(false)
                    .show(ui, |ui| {
                        egui::Grid::new(("mons_stli_grid", key.id.0))
                            .num_columns(2)
                            .spacing([14.0, 5.0])
                            .show(ui, |ui| {
                                for (i, stli) in self.buf.value.stli_refs.iter_mut().enumerate() {
                                    render_tag_picker(
                                        ui,
                                        &format!("mons_stli_{}_{i}_{epoch}", key.id),
                                        MONSTER_STLI_LABELS[i],
                                        stli,
                                        &[FourCC(*b"stli")],
                                        project,
                                        catalog,
                                        read_only,
                                    );
                                    ui.end_row();
                                }
                                for (i, prgr) in
                                    self.buf.value.extra_prgr_refs.iter_mut().enumerate()
                                {
                                    render_tag_picker(
                                        ui,
                                        &format!("mons_xprgr_{}_{i}_{epoch}", key.id),
                                        MONSTER_EXTRA_PRGR_LABELS[i],
                                        prgr,
                                        &[FourCC(*b"prgr")],
                                        project,
                                        catalog,
                                        read_only,
                                    );
                                    ui.end_row();
                                }
                            });
                    });

                ui.add_space(4.0);
                let set_sounds = self
                    .buf
                    .value
                    .sound_tags
                    .iter()
                    .filter(|s| s.is_some())
                    .count();
                egui::CollapsingHeader::new(format!("Sound References ({set_sounds} / 10 set)"))
                    .id_salt(("mons_sounds_hdr", key.id.0))
                    .default_open(false)
                    .show(ui, |ui| {
                        egui::Grid::new(("mons_sounds_grid", key.id.0))
                            .num_columns(2)
                            .spacing([14.0, 5.0])
                            .show(ui, |ui| {
                                for (i, snd) in self.buf.value.sound_tags.iter_mut().enumerate() {
                                    render_tag_picker(
                                        ui,
                                        &format!("mons_snd_{}_{i}_{epoch}", key.id),
                                        MONSTER_SOUND_LABELS[i],
                                        snd,
                                        &[FourCC(*b"soun")],
                                        project,
                                        catalog,
                                        read_only,
                                    );
                                    ui.end_row();
                                }
                            });
                    });
            },
        );

        let impassable_count = self
            .buf
            .value
            .terrain_speed_factors
            .iter()
            .filter(|&&sf| sf == 0)
            .count();
        section_card(
            ui,
            "Terrain Passability & Speed Table (16 Types)",
            Some(&format!(
                "Speed factor 0 = impassable ({impassable_count} / 16 impassable)"
            )),
            |ui| {
                egui::Grid::new(("mons_terrain", key.id.0))
                    .num_columns(5)
                    .spacing([14.0, 4.0])
                    .striped(true)
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new("Terrain Type")
                                .strong()
                                .color(palette.secondary_text),
                        );
                        ui.label(
                            RichText::new("Path Cost")
                                .strong()
                                .color(palette.secondary_text),
                        );
                        ui.label(
                            RichText::new("Speed Factor")
                                .strong()
                                .color(palette.secondary_text),
                        );
                        ui.label(RichText::new("Rate").strong().color(palette.secondary_text));
                        ui.label(
                            RichText::new("Passability")
                                .strong()
                                .color(palette.secondary_text),
                        );
                        ui.end_row();

                        for (i, info) in TERRAIN_TYPES.iter().enumerate() {
                            let speed = self.buf.value.terrain_speed_factors[i];
                            let impassable = speed == 0;
                            ui.horizontal(|ui| {
                                let swatch = Color32::from_rgb(
                                    (info.color[0] * 255.0).round() as u8,
                                    (info.color[1] * 255.0).round() as u8,
                                    (info.color[2] * 255.0).round() as u8,
                                );
                                draw_color_swatch(ui, swatch, Vec2::new(12.0, 12.0));
                                let name_color = if impassable {
                                    palette.status_error_text
                                } else {
                                    palette.body_text
                                };
                                ui.label(
                                    RichText::new(format!("[{i:02}] {}", info.name))
                                        .color(name_color),
                                );
                            });

                            ui.add_enabled(
                                !read_only,
                                egui::DragValue::new(&mut self.buf.value.terrain_costs[i]),
                            );
                            ui.add_enabled(
                                !read_only,
                                egui::DragValue::new(&mut self.buf.value.terrain_speed_factors[i]),
                            );

                            let updated_speed = self.buf.value.terrain_speed_factors[i];
                            if updated_speed == 0 {
                                ui.label(
                                    RichText::new("0%")
                                        .monospace()
                                        .color(palette.status_error_text),
                                );
                                status_pill(
                                    ui,
                                    "Impassable",
                                    palette.badge_invalid_bg,
                                    palette.badge_text,
                                );
                            } else {
                                let pct = (f32::from(updated_speed) / 255.0) * 100.0;
                                ui.label(
                                    RichText::new(format!("{pct:.0}%"))
                                        .monospace()
                                        .color(palette.secondary_text),
                                );
                                status_pill(
                                    ui,
                                    "Passable",
                                    palette.badge_valid_bg,
                                    palette.badge_text,
                                );
                            }
                            ui.end_row();
                        }
                    });
            },
        );

        let active_attacks = self.buf.value.clamped_attack_count();
        section_card(
            ui,
            "Attacks (up to 4)",
            Some(&format!("{active_attacks} active")),
            |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label("Active Attack Count");
                    ui.add_enabled(
                        !read_only,
                        egui::DragValue::new(&mut self.buf.value.attack_count)
                            .range(0..=M3EditableMonsterTag::MAX_ATTACKS as i16),
                    );
                });
                ui.add_space(6.0);

                let active_count = self.buf.value.clamped_attack_count();
                for (i, atk) in self.buf.value.attacks.iter_mut().enumerate() {
                    let is_active = i < active_count;
                    let proj_text = atk
                        .projectile_tag
                        .map_or_else(|| "none".to_owned(), |id| id.to_string());
                    let header_title = format!(
                        "Attack {} — proj: {}  |  range {}..{}  |  {}",
                        i + 1,
                        proj_text,
                        atk.min_range,
                        atk.max_range,
                        if is_active { "Active" } else { "Inactive" }
                    );
                    egui::CollapsingHeader::new(header_title)
                        .id_salt(("mons_atk", key.id.0, i))
                        .default_open(is_active)
                        .show(ui, |ui| {
                            render_monster_attack_editor(
                                ui, key, i, epoch, atk, project, catalog, read_only,
                            );
                        });
                    ui.add_space(4.0);
                }
            },
        );

        section_card(
            ui,
            "Animation States (32 Slots)",
            Some("Sequence indices mapped to skeletal animation states (-1 = unset)"),
            |ui| {
                egui::CollapsingHeader::new("Edit 32 Animation State Indices")
                    .id_salt(("mons_anims", key.id.0))
                    .default_open(false)
                    .show(ui, |ui| {
                        ui.add_enabled_ui(!read_only, |ui| {
                            egui::Grid::new(("mons_anim_grid", key.id.0))
                                .num_columns(8)
                                .spacing([8.0, 4.0])
                                .show(ui, |ui| {
                                    for (i, state) in
                                        self.buf.value.anim_states.iter_mut().enumerate()
                                    {
                                        ui.label(
                                            RichText::new(format!("[{i:02}]"))
                                                .small()
                                                .monospace()
                                                .color(palette.muted_text),
                                        );
                                        ui.add(egui::DragValue::new(state));
                                        if (i + 1) % 4 == 0 {
                                            ui.end_row();
                                        }
                                    }
                                });
                        });
                    });
            },
        );

        self.buf.record_with_ui(ui.ctx(), before);
    }
}

#[allow(clippy::too_many_arguments)]
fn render_monster_attack_editor(
    ui: &mut egui::Ui,
    key: TagKey,
    attack_idx: usize,
    epoch: u64,
    atk: &mut M3EditableMonsterAttack,
    project: &PluginProject,
    catalog: Option<&TagCatalog>,
    read_only: bool,
) {
    egui::Grid::new(("mons_atk_ref", key.id.0, attack_idx))
        .num_columns(2)
        .spacing([12.0, 5.0])
        .show(ui, |ui| {
            render_tag_picker(
                ui,
                &format!("mons_atk_proj_{}_{attack_idx}_{epoch}", key.id),
                "Projectile (proj)",
                &mut atk.projectile_tag,
                &[FourCC(*b"proj")],
                project,
                catalog,
                read_only,
            );
            ui.end_row();
        });
    ui.add_space(4.0);
    ui.add_enabled_ui(!read_only, |ui| {
        egui::Grid::new(("mons_atk_fields", key.id.0, attack_idx))
            .num_columns(4)
            .spacing([12.0, 5.0])
            .show(ui, |ui| {
                ui.label("Flags");
                render_hex_flag_field(ui, &mut atk.flags, read_only);
                ui.label("Extra Flags");
                render_hex_flag_field(ui, &mut atk.flags_3c, read_only);
                ui.end_row();

                ui.label("Min Range");
                ui.add(egui::DragValue::new(&mut atk.min_range));
                ui.label("Max Range");
                ui.add(egui::DragValue::new(&mut atk.max_range));
                ui.end_row();

                ui.label("Velocity Min");
                ui.add(egui::DragValue::new(&mut atk.velocity_min));
                ui.label("Velocity Delta");
                ui.add(egui::DragValue::new(&mut atk.velocity_delta));
                ui.end_row();

                ui.label("Repetitions");
                ui.add(egui::DragValue::new(&mut atk.repetitions));
                ui.label("Miss Fraction");
                ui.add(egui::DragValue::new(&mut atk.miss_fraction));
                ui.end_row();

                ui.label("Aim Error");
                ui.add(egui::DragValue::new(&mut atk.error));
                ui.label("Mana Cost");
                ui.add(egui::DragValue::new(&mut atk.mana_cost));
                ui.end_row();

                ui.label("Recovery Time");
                ui.add(egui::DragValue::new(&mut atk.recovery_time));
                ui.label("Recovery Exp");
                ui.add(egui::DragValue::new(&mut atk.recovery_exp));
                ui.end_row();
            });
    });
}

pub struct ProjectileEditorState {
    pub buf: EditableTagBuffer<M3EditableProjectileTag>,
}

impl_buffered_editor_deref!(ProjectileEditorState => M3EditableProjectileTag);

impl ProjectileEditorState {
    pub fn from_bytes(data: &[u8]) -> Result<Self> {
        Ok(Self {
            buf: EditableTagBuffer::new(M3EditableProjectileTag::from_bytes(data)?),
        })
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        self.buf.value.to_bytes()
    }

    pub fn to_bytes_result(&self) -> Result<Vec<u8>> {
        Ok(self.to_bytes())
    }

    pub fn render_ui(
        &mut self,
        ui: &mut egui::Ui,
        key: TagKey,
        project: &PluginProject,
        catalog: Option<&TagCatalog>,
        read_only: bool,
        actions: &mut Vec<TagEditorAction>,
    ) {
        self.buf.render_bar(ui, read_only, actions, |projectile| {
            Ok((projectile.to_bytes(), format!("Saved proj {key}")))
        });

        let before = self.buf.value.clone();
        let epoch = self.buf.edit_epoch;

        section_card(
            ui,
            "Flags, Classification & Sequences",
            Some("Behavior flags, class IDs, scale, and visual sequence slots"),
            |ui| {
                render_flag_bits(
                    ui,
                    &mut self.buf.value.flags,
                    PROJECTILE_FLAG_DEFS,
                    read_only,
                );
                ui.add_space(6.0);
                ui.add_enabled_ui(!read_only, |ui| {
                    egui::Grid::new(("proj_class", key.id.0))
                        .num_columns(4)
                        .spacing([10.0, 5.0])
                        .show(ui, |ui| {
                            ui.label("Class");
                            ui.add(egui::DragValue::new(&mut self.buf.value.class));
                            ui.label("Carry Class");
                            ui.add(egui::DragValue::new(&mut self.buf.value.carry_class));
                            ui.end_row();

                            ui.label("Media Group");
                            ui.add(egui::DragValue::new(&mut self.buf.value.media_group_type));
                            ui.label("Group / Extra Scale");
                            ui.horizontal(|ui| {
                                ui.add(egui::DragValue::new(&mut self.buf.value.group_scale));
                                ui.label("/");
                                ui.add(egui::DragValue::new(&mut self.buf.value.extra_scale));
                            });
                            ui.end_row();

                            ui.label("Sequences (0/1/2)");
                            ui.horizontal(|ui| {
                                for seq in &mut self.buf.value.sequences {
                                    ui.add(egui::DragValue::new(seq));
                                }
                            });
                            ui.label("Anim Speed ± Δ");
                            ui.horizontal(|ui| {
                                ui.add(egui::DragValue::new(&mut self.buf.value.anim_speed));
                                ui.label("±");
                                ui.add(egui::DragValue::new(&mut self.buf.value.anim_speed_delta));
                            });
                            ui.end_row();
                        });
                });
            },
        );

        section_card(
            ui,
            "Flight, Homing & Contrail Dynamics",
            Some("Speed, lifespan, delay, homing turn rate, contrail emission, and impact chances"),
            |ui| {
                ui.add_enabled_ui(!read_only, |ui| {
                    egui::Grid::new(("proj_flight", key.id.0))
                        .num_columns(4)
                        .spacing([10.0, 5.0])
                        .show(ui, |ui| {
                            ui.label("Speed ± Δ");
                            ui.horizontal(|ui| {
                                ui.add(egui::DragValue::new(&mut self.buf.value.speed));
                                ui.label("±");
                                ui.add(egui::DragValue::new(&mut self.buf.value.speed_delta));
                            });
                            ui.label("Velocity Error");
                            ui.add(egui::DragValue::new(&mut self.buf.value.velocity_error));
                            ui.end_row();

                            ui.label("Lifespan ± Δ");
                            ui.horizontal(|ui| {
                                ui.add(egui::DragValue::new(&mut self.buf.value.lifespan));
                                ui.label("±");
                                ui.add(egui::DragValue::new(&mut self.buf.value.lifespan_delta));
                            });
                            ui.label("Delay ± Δ");
                            ui.horizontal(|ui| {
                                ui.add(egui::DragValue::new(&mut self.buf.value.delay));
                                ui.label("±");
                                ui.add(egui::DragValue::new(&mut self.buf.value.delay_delta));
                            });
                            ui.end_row();

                            ui.label("Homing Turn Rate");
                            ui.add(egui::DragValue::new(&mut self.buf.value.turn_rate));
                            ui.label("Contrail Ticks / #");
                            ui.horizontal(|ui| {
                                ui.add(egui::DragValue::new(&mut self.buf.value.contrail_ticks));
                                ui.label("/");
                                ui.add(egui::DragValue::new(&mut self.buf.value.contrail_count));
                            });
                            ui.end_row();

                            ui.label("Contrail Fraction");
                            ui.add(egui::DragValue::new(&mut self.buf.value.contrail_fraction));
                            ui.label("Target / Step");
                            ui.horizontal(|ui| {
                                ui.add(egui::DragValue::new(
                                    &mut self.buf.value.contrail_fraction_target,
                                ));
                                ui.label("/");
                                ui.add(egui::DragValue::new(
                                    &mut self.buf.value.contrail_fraction_step,
                                ));
                            });
                            ui.end_row();

                            ui.label("Impact / Coll.");
                            ui.horizontal(|ui| {
                                ui.add(egui::DragValue::new(&mut self.buf.value.impact_chance));
                                ui.label("/");
                                ui.add(egui::DragValue::new(&mut self.buf.value.collision_chance));
                            });
                            ui.label("Media Chance");
                            ui.add(egui::DragValue::new(&mut self.buf.value.media_chance));
                            ui.end_row();
                        });
                });
            },
        );

        section_card(
            ui,
            "Damage Definition (16 B)",
            Some("Damage type, flags, rolled amount, blast radius, expansion, and velocity scale"),
            |ui| {
                render_damage_definition_editor(ui, key, &mut self.buf.value.damage, read_only);
            },
        );

        section_card(
            ui,
            "Visuals, Detonation, Effects & Audio",
            Some("Referenced models, physics, detonation/secondary groups, contrails, and sounds"),
            |ui| {
                egui::Grid::new(("proj_refs", key.id.0))
                    .num_columns(2)
                    .spacing([14.0, 6.0])
                    .show(ui, |ui| {
                        render_tag_picker(
                            ui,
                            &format!("proj_vis_{}_{epoch}", key.id),
                            "Visual (skmd / spri / .256)",
                            &mut self.buf.value.visual_tag,
                            &[FourCC(*b"skmd"), FourCC(*b"spri"), FourCC(*b".256")],
                            project,
                            catalog,
                            read_only,
                        );
                        ui.end_row();

                        render_tag_picker(
                            ui,
                            &format!("proj_obje_{}_{epoch}", key.id),
                            "Object Physics (obje)",
                            &mut self.buf.value.object_tag,
                            &[FourCC(*b"obje")],
                            project,
                            catalog,
                            read_only,
                        );
                        ui.end_row();

                        render_tag_picker(
                            ui,
                            &format!("proj_det_{}_{epoch}", key.id),
                            "Detonation Group (prgr)",
                            &mut self.buf.value.detonation_group,
                            &[FourCC(*b"prgr")],
                            project,
                            catalog,
                            read_only,
                        );
                        ui.end_row();

                        render_tag_picker(
                            ui,
                            &format!("proj_ctrail_{}_{epoch}", key.id),
                            "Contrail (proj / lpgr / spri)",
                            &mut self.buf.value.contrail_tag,
                            &[FourCC(*b"proj"), FourCC(*b"lpgr"), FourCC(*b"spri")],
                            project,
                            catalog,
                            read_only,
                        );
                        ui.end_row();

                        render_tag_picker(
                            ui,
                            &format!("proj_ligh_{}_{epoch}", key.id),
                            "Lightning (ligh)",
                            &mut self.buf.value.lightning_tag,
                            &[FourCC(*b"ligh")],
                            project,
                            catalog,
                            read_only,
                        );
                        ui.end_row();

                        render_tag_picker(
                            ui,
                            &format!("proj_secp_{}_{epoch}", key.id),
                            "Secondary Projectile (proj)",
                            &mut self.buf.value.secondary_projectile,
                            &[FourCC(*b"proj")],
                            project,
                            catalog,
                            read_only,
                        );
                        ui.end_row();

                        render_tag_picker(
                            ui,
                            &format!("proj_secg_{}_{epoch}", key.id),
                            "Secondary Group (prgr)",
                            &mut self.buf.value.secondary_group,
                            &[FourCC(*b"prgr")],
                            project,
                            catalog,
                            read_only,
                        );
                        ui.end_row();

                        render_tag_picker(
                            ui,
                            &format!("proj_prgr7c_{}_{epoch}", key.id),
                            "Extra Group (prgr)",
                            &mut self.buf.value.prgr_7c,
                            &[FourCC(*b"prgr")],
                            project,
                            catalog,
                            read_only,
                        );
                        ui.end_row();

                        render_tag_picker(
                            ui,
                            &format!("proj_lpgr_{}_{epoch}", key.id),
                            "Local Group (lpgr)",
                            &mut self.buf.value.lpgr_tag,
                            &[FourCC(*b"lpgr")],
                            project,
                            catalog,
                            read_only,
                        );
                        ui.end_row();

                        render_tag_picker(
                            ui,
                            &format!("proj_txst64_{}_{epoch}", key.id),
                            "Primary Texture Stack (txst)",
                            &mut self.buf.value.txst_64,
                            &[FourCC(*b"txst")],
                            project,
                            catalog,
                            read_only,
                        );
                        ui.end_row();

                        render_tag_picker(
                            ui,
                            &format!("proj_txst80_{}_{epoch}", key.id),
                            "Effect Texture Stack (txst)",
                            &mut self.buf.value.texture_stack,
                            &[FourCC(*b"txst")],
                            project,
                            catalog,
                            read_only,
                        );
                        ui.end_row();

                        render_tag_picker(
                            ui,
                            &format!("proj_arti_{}_{epoch}", key.id),
                            "Artifact (arti)",
                            &mut self.buf.value.artifact_tag,
                            &[FourCC(*b"arti")],
                            project,
                            catalog,
                            read_only,
                        );
                        ui.end_row();

                        for (i, snd) in self.buf.value.sounds.iter_mut().enumerate() {
                            render_tag_picker(
                                ui,
                                &format!("proj_snd_{}_{i}_{epoch}", key.id),
                                PROJECTILE_SOUND_LABELS[i],
                                snd,
                                &[FourCC(*b"soun")],
                                project,
                                catalog,
                                read_only,
                            );
                            ui.end_row();
                        }
                    });
            },
        );

        self.buf.record_with_ui(ui.ctx(), before);
    }
}

fn render_damage_definition_editor(
    ui: &mut egui::Ui,
    key: TagKey,
    dmg: &mut M3EditableDamage,
    read_only: bool,
) {
    render_flag_bits(ui, &mut dmg.flags, DAMAGE_FLAG_DEFS, read_only);
    ui.add_space(6.0);
    ui.add_enabled_ui(!read_only, |ui| {
        egui::Grid::new(("proj_dmg_grid", key.id.0))
            .num_columns(4)
            .spacing([14.0, 6.0])
            .show(ui, |ui| {
                ui.label("Damage Type");
                ui.horizontal(|ui| {
                    egui::ComboBox::from_id_salt(("proj_dmg_type", key.id.0))
                        .width(140.0)
                        .selected_text(damage_type_label(dmg.damage_type))
                        .show_ui(ui, |ui| {
                            for &(val, name) in DAMAGE_TYPE_OPTIONS {
                                ui.selectable_value(&mut dmg.damage_type, val, name);
                            }
                        });
                    ui.add(egui::DragValue::new(&mut dmg.damage_type));
                });
                ui.label("Velocity Scale");
                ui.add(egui::DragValue::new(&mut dmg.velocity_scale));
                ui.end_row();

                ui.label("Damage Min");
                ui.add(egui::DragValue::new(&mut dmg.damage_min));
                ui.label("Damage Delta");
                ui.add(egui::DragValue::new(&mut dmg.damage_delta));
                ui.end_row();

                ui.label("Radius Min");
                ui.add(egui::DragValue::new(&mut dmg.radius_min));
                ui.label("Radius Delta");
                ui.add(egui::DragValue::new(&mut dmg.radius_delta));
                ui.end_row();

                ui.label("Rate of Expansion");
                ui.add(egui::DragValue::new(&mut dmg.rate_of_expansion));
                ui.label("");
                ui.label("");
                ui.end_row();
            });
    });
}

pub struct ProjectileGroupEditorState {
    pub buf: EditableTagBuffer<M3EditableProjectileGroupTag>,
}

impl_buffered_editor_deref!(ProjectileGroupEditorState => M3EditableProjectileGroupTag);

impl ProjectileGroupEditorState {
    pub fn from_bytes(data: &[u8]) -> Result<Self> {
        Ok(Self {
            buf: EditableTagBuffer::new(M3EditableProjectileGroupTag::from_bytes(data)?),
        })
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        self.buf.value.to_bytes()
    }

    pub fn to_bytes_result(&self) -> Result<Vec<u8>> {
        Ok(self.to_bytes())
    }

    pub fn add_part(&mut self) -> bool {
        if self.buf.value.parts.len() >= M3EditableProjectileGroupTag::MAX_PARTS {
            return false;
        }
        self.buf
            .apply_edit(|g| g.parts.push(M3EditableProjectileGroupPart::default()));
        self.buf.edit_epoch = self.buf.edit_epoch.wrapping_add(1);
        true
    }

    pub fn duplicate_part(&mut self, index: usize) -> bool {
        if index >= self.buf.value.parts.len()
            || self.buf.value.parts.len() >= M3EditableProjectileGroupTag::MAX_PARTS
        {
            return false;
        }
        self.buf.apply_edit(|g| {
            let copy = g.parts[index].clone();
            g.parts.insert(index + 1, copy);
        });
        self.buf.edit_epoch = self.buf.edit_epoch.wrapping_add(1);
        true
    }

    pub fn remove_part(&mut self, index: usize) -> bool {
        if index >= self.buf.value.parts.len() {
            return false;
        }
        self.buf.apply_edit(|g| {
            g.parts.remove(index);
        });
        self.buf.edit_epoch = self.buf.edit_epoch.wrapping_add(1);
        true
    }

    pub fn move_part_up(&mut self, index: usize) -> bool {
        if index == 0 || index >= self.buf.value.parts.len() {
            return false;
        }
        self.buf.apply_edit(|g| g.parts.swap(index, index - 1));
        self.buf.edit_epoch = self.buf.edit_epoch.wrapping_add(1);
        true
    }

    pub fn move_part_down(&mut self, index: usize) -> bool {
        if index + 1 >= self.buf.value.parts.len() {
            return false;
        }
        self.buf.apply_edit(|g| g.parts.swap(index, index + 1));
        self.buf.edit_epoch = self.buf.edit_epoch.wrapping_add(1);
        true
    }

    pub fn render_ui(
        &mut self,
        ui: &mut egui::Ui,
        key: TagKey,
        project: &PluginProject,
        catalog: Option<&TagCatalog>,
        read_only: bool,
        actions: &mut Vec<TagEditorAction>,
    ) {
        self.buf.render_bar(ui, read_only, actions, |group| {
            Ok((group.to_bytes(), format!("Saved prgr {key}")))
        });

        let before = self.buf.value.clone();
        let epoch = self.buf.edit_epoch;
        let palette = BallisticPalette::for_ui(ui);

        section_card(
            ui,
            "Group Flags & Linked Effects",
            Some("Triggered mesh effect, sound, and local projectile group"),
            |ui| {
                egui::Grid::new(("prgr_hdr", key.id.0))
                    .num_columns(2)
                    .spacing([14.0, 6.0])
                    .show(ui, |ui| {
                        ui.label("Flags");
                        render_hex_flag_field(ui, &mut self.buf.value.flags, read_only);
                        ui.end_row();

                        render_tag_picker(
                            ui,
                            &format!("prgr_meef_{}_{epoch}", key.id),
                            "Mesh Effect (meef)",
                            &mut self.buf.value.mesh_effect,
                            &[FourCC(*b"meef")],
                            project,
                            catalog,
                            read_only,
                        );
                        ui.end_row();

                        render_tag_picker(
                            ui,
                            &format!("prgr_soun_{}_{epoch}", key.id),
                            "Sound (soun)",
                            &mut self.buf.value.sound,
                            &[FourCC(*b"soun")],
                            project,
                            catalog,
                            read_only,
                        );
                        ui.end_row();

                        render_tag_picker(
                            ui,
                            &format!("prgr_lpgr_{}_{epoch}", key.id),
                            "Local Group (lpgr)",
                            &mut self.buf.value.local_group,
                            &[FourCC(*b"lpgr")],
                            project,
                            catalog,
                            read_only,
                        );
                        ui.end_row();
                    });
            },
        );

        enum PartListOp {
            Add,
            Duplicate(usize),
            Delete(usize),
            MoveUp(usize),
            MoveDown(usize),
        }
        let mut pending_op: Option<PartListOp> = None;

        let part_count = self.buf.value.parts.len();
        let can_add = !read_only && part_count < M3EditableProjectileGroupTag::MAX_PARTS;
        section_card(
            ui,
            &format!(
                "Projectile Parts ({part_count} / {})",
                M3EditableProjectileGroupTag::MAX_PARTS
            ),
            Some("Add, duplicate, delete, or reorder up to 15 spawned projectile parts"),
            |ui| {
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(
                            can_add,
                            egui::Button::new(RichText::new("+ Add Part").color(if can_add {
                                palette.primary_btn_text
                            } else {
                                palette.muted_text
                            }))
                            .fill(if can_add {
                                palette.primary_btn_bg
                            } else {
                                palette.meta_badge_bg
                            }),
                        )
                        .clicked()
                    {
                        pending_op = Some(PartListOp::Add);
                    }
                    if part_count >= M3EditableProjectileGroupTag::MAX_PARTS {
                        ui.label(
                            RichText::new("Maximum 15 parts reached")
                                .small()
                                .color(palette.status_warn_text),
                        );
                    }
                });
                ui.add_space(6.0);

                if self.buf.value.parts.is_empty() {
                    ui.label(
                        RichText::new("No parts configured. Click '+ Add Part' to add one.")
                            .color(palette.muted_text),
                    );
                }

                for (idx, part) in self.buf.value.parts.iter_mut().enumerate() {
                    let sub_w = (ui.available_width() - 28.0).max(220.0);
                    egui::Frame::new()
                        .fill(palette.panel_bg)
                        .stroke(Stroke::new(1.0, palette.panel_border))
                        .corner_radius(CornerRadius::same(5))
                        .inner_margin(Margin::same(10))
                        .show(ui, |ui| {
                            ui.set_width(sub_w);
                            ui.set_max_width(sub_w);
                            ui.horizontal(|ui| {
                                let proj_lbl = part
                                    .projectile_tag
                                    .map_or_else(|| "(none)".to_owned(), |id| id.to_string());
                                ui.label(
                                    RichText::new(format!("Part #{idx}"))
                                        .strong()
                                        .color(palette.heading_text),
                                );
                                status_pill(
                                    ui,
                                    &format!("proj: {proj_lbl}"),
                                    palette.meta_badge_bg,
                                    palette.meta_badge_text,
                                );
                                ui.label(
                                    RichText::new(format!(
                                        "count {} ± {}",
                                        part.count_min, part.count_delta
                                    ))
                                    .small()
                                    .color(palette.secondary_text),
                                );

                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.add_space(4.0);
                                        if ui
                                            .add_enabled(
                                                !read_only,
                                                egui::Button::new(
                                                    RichText::new("Delete")
                                                        .small()
                                                        .color(palette.danger_btn_text),
                                                )
                                                .fill(palette.danger_btn_bg),
                                            )
                                            .clicked()
                                        {
                                            pending_op = Some(PartListOp::Delete(idx));
                                        }
                                        if ui
                                            .add_enabled(
                                                can_add,
                                                egui::Button::new("Duplicate").small(),
                                            )
                                            .clicked()
                                        {
                                            pending_op = Some(PartListOp::Duplicate(idx));
                                        }
                                        if ui
                                            .add_enabled(
                                                !read_only && idx + 1 < part_count,
                                                egui::Button::new("Down").small(),
                                            )
                                            .clicked()
                                        {
                                            pending_op = Some(PartListOp::MoveDown(idx));
                                        }
                                        if ui
                                            .add_enabled(
                                                !read_only && idx > 0,
                                                egui::Button::new("Up").small(),
                                            )
                                            .clicked()
                                        {
                                            pending_op = Some(PartListOp::MoveUp(idx));
                                        }
                                    },
                                );
                            });
                            ui.add_space(6.0);

                            egui::Grid::new(("prgr_part_refs", key.id.0, idx))
                                .num_columns(2)
                                .spacing([12.0, 5.0])
                                .show(ui, |ui| {
                                    render_tag_picker(
                                        ui,
                                        &format!("prgr_p_{}_{idx}_{epoch}", key.id),
                                        "Projectile (proj)",
                                        &mut part.projectile_tag,
                                        &[FourCC(*b"proj")],
                                        project,
                                        catalog,
                                        read_only,
                                    );
                                    ui.end_row();
                                    render_tag_picker(
                                        ui,
                                        &format!("prgr_ap_{}_{idx}_{epoch}", key.id),
                                        "Alt Projectile (proj)",
                                        &mut part.alt_projectile_tag,
                                        &[FourCC(*b"proj")],
                                        project,
                                        catalog,
                                        read_only,
                                    );
                                    ui.end_row();
                                });
                            ui.add_space(4.0);
                            ui.add_enabled_ui(!read_only, |ui| {
                                egui::Grid::new(("prgr_part_vals", key.id.0, idx))
                                    .num_columns(4)
                                    .spacing([12.0, 5.0])
                                    .show(ui, |ui| {
                                        ui.label("Part Flags");
                                        render_hex_flag_field(ui, &mut part.flags, read_only);
                                        ui.label("Threshold");
                                        ui.add(egui::DragValue::new(&mut part.threshold));
                                        ui.end_row();

                                        ui.label("Count Min");
                                        ui.add(egui::DragValue::new(&mut part.count_min));
                                        ui.label("Count Delta");
                                        ui.add(egui::DragValue::new(&mut part.count_delta));
                                        ui.end_row();

                                        ui.label("Height Min");
                                        ui.add(egui::DragValue::new(&mut part.height_min));
                                        ui.label("Height Delta");
                                        ui.add(egui::DragValue::new(&mut part.height_delta));
                                        ui.end_row();
                                    });
                            });
                        });
                    ui.add_space(6.0);
                }
            },
        );

        let mut list_mutated = false;
        if let Some(op) = pending_op {
            match op {
                PartListOp::Add => {
                    if self.buf.value.parts.len() < M3EditableProjectileGroupTag::MAX_PARTS {
                        self.buf
                            .value
                            .parts
                            .push(M3EditableProjectileGroupPart::default());
                        list_mutated = true;
                    }
                }
                PartListOp::Duplicate(i) => {
                    if i < self.buf.value.parts.len()
                        && self.buf.value.parts.len() < M3EditableProjectileGroupTag::MAX_PARTS
                    {
                        let copy = self.buf.value.parts[i].clone();
                        self.buf.value.parts.insert(i + 1, copy);
                        list_mutated = true;
                    }
                }
                PartListOp::Delete(i) => {
                    if i < self.buf.value.parts.len() {
                        self.buf.value.parts.remove(i);
                        list_mutated = true;
                    }
                }
                PartListOp::MoveUp(i) => {
                    if i > 0 && i < self.buf.value.parts.len() {
                        self.buf.value.parts.swap(i, i - 1);
                        list_mutated = true;
                    }
                }
                PartListOp::MoveDown(i) => {
                    if i + 1 < self.buf.value.parts.len() {
                        self.buf.value.parts.swap(i, i + 1);
                        list_mutated = true;
                    }
                }
            }
        }
        if list_mutated {
            self.buf.edit_epoch = self.buf.edit_epoch.wrapping_add(1);
        }

        self.buf.record_with_ui(ui.ctx(), before);
    }
}

pub struct LpgrEditorState {
    pub buf: EditableTagBuffer<M3EditableLpgrTag>,
}

impl_buffered_editor_deref!(LpgrEditorState => M3EditableLpgrTag);

impl LpgrEditorState {
    pub fn from_bytes(data: &[u8]) -> Result<Self> {
        Ok(Self {
            buf: EditableTagBuffer::new(M3EditableLpgrTag::from_bytes(data)?),
        })
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        self.buf.value.to_bytes()
    }

    pub fn to_bytes_result(&self) -> Result<Vec<u8>> {
        Ok(self.to_bytes())
    }

    pub fn render_ui(
        &mut self,
        ui: &mut egui::Ui,
        key: TagKey,
        project: &PluginProject,
        catalog: Option<&TagCatalog>,
        read_only: bool,
        actions: &mut Vec<TagEditorAction>,
    ) {
        self.buf.render_bar(ui, read_only, actions, |lpgr| {
            Ok((lpgr.to_bytes(), format!("Saved lpgr {key}")))
        });

        let before = self.buf.value.clone();
        let epoch = self.buf.edit_epoch;

        section_card(
            ui,
            "Flags & References",
            Some("Sprite visual, particle physics, chained LPGR, and local light"),
            |ui| {
                egui::Grid::new(("lpgr_refs", key.id.0))
                    .num_columns(2)
                    .spacing([14.0, 6.0])
                    .show(ui, |ui| {
                        ui.label("Flags");
                        render_hex_flag_field(ui, &mut self.buf.value.flags, read_only);
                        ui.end_row();

                        render_tag_picker(
                            ui,
                            &format!("lpgr_spri_{}_{epoch}", key.id),
                            "Sprite (spri / .256)",
                            &mut self.buf.value.sprite_tag,
                            &[FourCC(*b"spri"), FourCC(*b".256")],
                            project,
                            catalog,
                            read_only,
                        );
                        ui.end_row();

                        render_tag_picker(
                            ui,
                            &format!("lpgr_phys_{}_{epoch}", key.id),
                            "Physics (phys)",
                            &mut self.buf.value.physics_tag,
                            &[FourCC(*b"phys")],
                            project,
                            catalog,
                            read_only,
                        );
                        ui.end_row();

                        render_tag_picker(
                            ui,
                            &format!("lpgr_next_{}_{epoch}", key.id),
                            "Next Chained LPGR (lpgr)",
                            &mut self.buf.value.next_lpgr_tag,
                            &[FourCC(*b"lpgr")],
                            project,
                            catalog,
                            read_only,
                        );
                        ui.end_row();

                        render_tag_picker(
                            ui,
                            &format!("lpgr_loli_{}_{epoch}", key.id),
                            "Local Light (loli)",
                            &mut self.buf.value.local_light_tag,
                            &[FourCC(*b"loli")],
                            project,
                            catalog,
                            read_only,
                        );
                        ui.end_row();
                    });
            },
        );

        section_card(
            ui,
            "Scale, Count, Radius & Timing (Base ± Delta)",
            Some("Particle emitter distribution, duration, fade envelope, and delay"),
            |ui| {
                ui.add_enabled_ui(!read_only, |ui| {
                    egui::Grid::new(("lpgr_params", key.id.0))
                        .num_columns(4)
                        .spacing([14.0, 6.0])
                        .show(ui, |ui| {
                            ui.label("Scale Base");
                            ui.add(egui::DragValue::new(&mut self.buf.value.scale_base));
                            ui.label("Scale Delta");
                            ui.add(egui::DragValue::new(&mut self.buf.value.scale_delta));
                            ui.end_row();

                            ui.label("Target Count Base");
                            ui.add(egui::DragValue::new(&mut self.buf.value.target_count_base));
                            ui.label("Target Count Delta");
                            ui.add(egui::DragValue::new(&mut self.buf.value.target_count_delta));
                            ui.end_row();

                            ui.label("Initial Radius Base");
                            ui.add(egui::DragValue::new(
                                &mut self.buf.value.initial_radius_base,
                            ));
                            ui.label("Initial Radius Delta");
                            ui.add(egui::DragValue::new(
                                &mut self.buf.value.initial_radius_delta,
                            ));
                            ui.end_row();

                            ui.label("Lifespan Base");
                            ui.add(egui::DragValue::new(&mut self.buf.value.lifespan_base));
                            ui.label("Lifespan Delta");
                            ui.add(egui::DragValue::new(&mut self.buf.value.lifespan_delta));
                            ui.end_row();

                            ui.label("Duration Base");
                            ui.add(egui::DragValue::new(&mut self.buf.value.duration_base));
                            ui.label("Duration Delta");
                            ui.add(egui::DragValue::new(&mut self.buf.value.duration_delta));
                            ui.end_row();

                            ui.label("Fade In Base");
                            ui.add(egui::DragValue::new(&mut self.buf.value.fade_in_base));
                            ui.label("Fade In Delta");
                            ui.add(egui::DragValue::new(&mut self.buf.value.fade_in_delta));
                            ui.end_row();

                            ui.label("Fade Out Base");
                            ui.add(egui::DragValue::new(&mut self.buf.value.fade_out_base));
                            ui.label("Fade Out Delta");
                            ui.add(egui::DragValue::new(&mut self.buf.value.fade_out_delta));
                            ui.end_row();

                            ui.label("Delay Base");
                            ui.add(egui::DragValue::new(&mut self.buf.value.delay_base));
                            ui.label("Delay Delta");
                            ui.add(egui::DragValue::new(&mut self.buf.value.delay_delta));
                            ui.end_row();
                        });
                });
            },
        );

        section_card(
            ui,
            "Vertical Motion (Z Axis)",
            Some("Spawn altitude offset, initial vertical velocity, and vertical acceleration"),
            |ui| {
                ui.add_enabled_ui(!read_only, |ui| {
                    egui::Grid::new(("lpgr_z", key.id.0))
                        .num_columns(6)
                        .spacing([12.0, 6.0])
                        .show(ui, |ui| {
                            ui.label("Z Offset");
                            ui.add(egui::DragValue::new(&mut self.buf.value.z_offset));
                            ui.label("Z Velocity");
                            ui.add(egui::DragValue::new(&mut self.buf.value.z_vel));
                            ui.label("Z Accel");
                            ui.add(egui::DragValue::new(&mut self.buf.value.z_accel));
                            ui.end_row();
                        });
                });
            },
        );

        self.buf.record_with_ui(ui.ctx(), before);
    }
}

pub struct SceneryEditorState {
    pub buf: EditableTagBuffer<M3EditableSceneryTag>,
}

impl_buffered_editor_deref!(SceneryEditorState => M3EditableSceneryTag);

impl SceneryEditorState {
    pub fn from_bytes(data: &[u8]) -> Result<Self> {
        Ok(Self {
            buf: EditableTagBuffer::new(M3EditableSceneryTag::from_bytes(data)?),
        })
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        self.buf.value.to_bytes()
    }

    pub fn to_bytes_result(&self) -> Result<Vec<u8>> {
        Ok(self.to_bytes())
    }

    pub fn render_ui(
        &mut self,
        ui: &mut egui::Ui,
        key: TagKey,
        project: &PluginProject,
        catalog: Option<&TagCatalog>,
        read_only: bool,
        actions: &mut Vec<TagEditorAction>,
    ) {
        self.buf.render_bar(ui, read_only, actions, |scenery| {
            Ok((scenery.to_bytes(), format!("Saved scen {key}")))
        });

        let before = self.buf.value.clone();
        let epoch = self.buf.edit_epoch;

        section_card(
            ui,
            "Flags & Animation Sequences",
            Some("Passability behavior and intact/destroyed sequence indices (-1 = unset)"),
            |ui| {
                render_flag_bits(ui, &mut self.buf.value.flags, SCENERY_FLAG_DEFS, read_only);
                ui.add_space(6.0);
                ui.add_enabled_ui(!read_only, |ui| {
                    egui::Grid::new(("scen_seq", key.id.0))
                        .num_columns(4)
                        .spacing([14.0, 6.0])
                        .show(ui, |ui| {
                            ui.label("Intact Sequence");
                            ui.add(egui::DragValue::new(&mut self.buf.value.sequence_index));
                            ui.label("Destroyed Sequence");
                            ui.add(egui::DragValue::new(
                                &mut self.buf.value.destroyed_sequence_index,
                            ));
                            ui.end_row();
                        });
                });
            },
        );

        section_card(
            ui,
            "Skeletal Models (3x skmd)",
            Some("Intact, destroyed, and extra scenery models"),
            |ui| {
                egui::Grid::new(("scen_skmd", key.id.0))
                    .num_columns(2)
                    .spacing([14.0, 6.0])
                    .show(ui, |ui| {
                        for (i, skmd) in self.buf.value.skmd_tags.iter_mut().enumerate() {
                            render_tag_picker(
                                ui,
                                &format!("scen_skmd_{}_{i}_{epoch}", key.id),
                                SCENERY_SKMD_LABELS[i],
                                skmd,
                                &[FourCC(*b"skmd")],
                                project,
                                catalog,
                                read_only,
                            );
                            ui.end_row();
                        }
                    });
            },
        );

        section_card(
            ui,
            "Object Physics, Projectile & Audio / Collection",
            Some("Collision object, triggered projectile, and sound or collection reference"),
            |ui| {
                egui::Grid::new(("scen_refs", key.id.0))
                    .num_columns(2)
                    .spacing([14.0, 6.0])
                    .show(ui, |ui| {
                        render_tag_picker(
                            ui,
                            &format!("scen_core_{}_{epoch}", key.id),
                            "Sound / Collection Ref (soun / core / .256)",
                            &mut self.buf.value.sound_or_core_tag,
                            &[FourCC(*b"soun"), FourCC(*b"core"), FourCC(*b".256")],
                            project,
                            catalog,
                            read_only,
                        );
                        ui.end_row();

                        render_tag_picker(
                            ui,
                            &format!("scen_obje_{}_{epoch}", key.id),
                            "Object Physics (obje)",
                            &mut self.buf.value.object_tag,
                            &[FourCC(*b"obje")],
                            project,
                            catalog,
                            read_only,
                        );
                        ui.end_row();

                        render_tag_picker(
                            ui,
                            &format!("scen_proj_{}_{epoch}", key.id),
                            "Projectile (proj)",
                            &mut self.buf.value.projectile_tag,
                            &[FourCC(*b"proj")],
                            project,
                            catalog,
                            read_only,
                        );
                        ui.end_row();
                    });
            },
        );

        section_card(
            ui,
            "Projectile Groups (4x prgr)",
            Some("Debris and effects spawned on impact or destruction"),
            |ui| {
                egui::Grid::new(("scen_prgr", key.id.0))
                    .num_columns(2)
                    .spacing([14.0, 6.0])
                    .show(ui, |ui| {
                        for (i, prgr) in self.buf.value.prgr_tags.iter_mut().enumerate() {
                            render_tag_picker(
                                ui,
                                &format!("scen_prgr_{}_{i}_{epoch}", key.id),
                                SCENERY_PRGR_LABELS[i],
                                prgr,
                                &[FourCC(*b"prgr")],
                                project,
                                catalog,
                                read_only,
                            );
                            ui.end_row();
                        }
                    });
            },
        );

        self.buf.record_with_ui(ui.ctx(), before);
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    #[test]
    fn editable_tag_buffer_undo_redo_mark_clean_and_lazy_apply() {
        let mut buf = EditableTagBuffer::new(10i32);
        assert!(!buf.dirty);
        assert!(!buf.can_undo());
        assert!(!buf.can_redo());
        assert_eq!(buf.edit_epoch, 0);

        buf.apply_edit(|v| *v = 42);
        assert!(buf.dirty);
        assert!(buf.can_undo());
        assert_eq!(buf.value, 42);

        let ctx = egui::Context::default();
        let serialized_calls = Cell::new(0usize);
        let mut actions = Vec::new();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            buf.render_bar(ui, false, &mut actions, |v| {
                serialized_calls.set(serialized_calls.get() + 1);
                Ok((v.to_be_bytes().to_vec(), "saved".to_owned()))
            });
        });
        out.textures_delta.clear();
        assert_eq!(
            serialized_calls.get(),
            0,
            "serializer must not run when Apply is not clicked"
        );
        assert!(actions.is_empty());

        assert!(buf.undo());
        assert_eq!(buf.value, 10);
        assert!(!buf.dirty);
        assert_eq!(buf.edit_epoch, 1);

        assert!(buf.redo());
        assert_eq!(buf.value, 42);
        assert!(buf.dirty);
        assert_eq!(buf.edit_epoch, 2);

        buf.mark_clean();
        assert!(!buf.dirty);
    }
}
