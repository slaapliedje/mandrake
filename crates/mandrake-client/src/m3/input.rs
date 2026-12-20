use mandrake_common::FourCC;
use mandrake_m3_sim::commands::M3SpecialAbilityKind;
use mandrake_m3_sim::sniffing::{
    ACTION_DESELECT, ACTION_MOVE_BACKWARD, ACTION_MOVE_FORWARD, ACTION_ORBIT_LEFT,
    ACTION_ORBIT_RIGHT, ACTION_OVERHEAD_MAP, ACTION_PAN_LEFT, ACTION_PAN_RIGHT, ACTION_TURN_LEFT,
    ACTION_TURN_RIGHT, ACTION_ZOOM_IN, ACTION_ZOOM_OUT,
};
use mandrake_m3_sim::{M3CameraHint, M3CameraMove, M3CameraTarget, M3InputAction, M3PlayerCommand};
use mandrake_view::camera::{ObserverController, ObserverLimits, myth_observer};
use mandrake_view::model_surfaces::WorldFrame;
use winit::event::ElementState;
use winit::keyboard::KeyCode;

use crate::command_bar::{
    SELECTION_MODE_ATTACK_GROUND, SELECTION_MODE_FORMATION, SELECTION_MODE_NORMAL,
    SELECTION_MODE_SPECIAL,
};
use crate::controls::{self, ControlAction, WheelEffect};
use crate::game_speed::GAME_SPEEDS;
use crate::local_input::DOUBLE_TAP_TICKS;
use crate::m3_hud::{M3_POPUP_ACTION_HOLD_TICKS, M3_POPUP_SPEED_HOLD_TICKS, M3HudAction};
use crate::selection_input::{self, AttackGroundStep, Outcome};

use super::effects::M3GroundMarkerKind;
use super::hud_sync::read_stli_raw_lines;
use super::map::place_camera_at;
use super::picking::{
    M3InteractiveObjectPick, M3SelectionWorld, command_for_bottom_button,
    pick_interactive_object_at_screen, pick_monster_at_screen,
};

use super::game_scene::{M3OverlayRequest, M3WindowApp};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct M3SelectionPrompts {
    pub(super) formation_mode: String,
    pub(super) formation_names: [String; 10],
    pub(super) attack_mode: (String, String),
    pub(super) special_mode: (String, String),
}

impl Default for M3SelectionPrompts {
    fn default() -> Self {
        Self {
            formation_mode: "Formation Mode".to_owned(),
            formation_names: [
                "Short Line".to_owned(),
                "Long Line".to_owned(),
                "Loose Line".to_owned(),
                "Staggered Line".to_owned(),
                "Tight Box".to_owned(),
                "Rabble".to_owned(),
                "Shallow Encirclement".to_owned(),
                "Deep Encirclement".to_owned(),
                "Vanguard".to_owned(),
                "Circle".to_owned(),
            ],
            attack_mode: (
                "Attack Mode".to_owned(),
                "Click on Landscape to Attack".to_owned(),
            ),
            special_mode: ("Special Ability Mode".to_owned(), "Click To Use".to_owned()),
        }
    }
}

impl M3SelectionPrompts {
    pub(super) fn from_archive(archive: &mandrake_tag::TagArchive) -> Self {
        let mut out = Self::default();
        let insm = read_stli_raw_lines(archive, FourCC(*b"insm"));
        if let Some(s) = insm.get(2).filter(|s| !s.is_empty()) {
            out.formation_mode = s.clone();
        }
        if let Some(s) = insm.get(4).filter(|s| !s.is_empty()) {
            out.attack_mode.0 = s.clone();
        }
        if let Some(s) = insm.get(5).filter(|s| !s.is_empty()) {
            out.attack_mode.1 = s.clone();
        }
        if let Some(s) = insm.get(6).filter(|s| !s.is_empty()) {
            out.special_mode.0 = s.clone();
        }
        if let Some(s) = insm.get(7).filter(|s| !s.is_empty()) {
            out.special_mode.1 = s.clone();
        }
        let infn = read_stli_raw_lines(archive, FourCC(*b"infn"));
        for (slot, name) in out.formation_names.iter_mut().enumerate() {
            if let Some(s) = infn.get(slot).filter(|s| !s.is_empty()) {
                *name = s.clone();
            }
        }
        out
    }

    pub(super) fn formation_prompts(&self, formation: i16) -> (String, String) {
        let idx = formation.clamp(0, 9) as usize;
        (
            self.formation_mode.clone(),
            self.formation_names[idx].clone(),
        )
    }

    pub(super) fn attack_ground_prompts(&self) -> (String, String) {
        self.attack_mode.clone()
    }

    pub(super) fn special_ability_prompts(&self) -> (String, String) {
        self.special_mode.clone()
    }
}

pub(super) fn shortest_angle_delta(from: f32, to: f32) -> f32 {
    let mut d = (to - from).rem_euclid(std::f32::consts::TAU);
    if d > std::f32::consts::PI {
        d -= std::f32::consts::TAU;
    }
    d
}

pub(super) fn axes_nonzero(a: mandrake_view::camera::myth_observer::ObserverAxes) -> bool {
    a.forward != 0.0
        || a.left != 0.0
        || a.turn_left != 0.0
        || a.orbit_left != 0.0
        || a.zoom_in != 0.0
}

pub(super) fn input_action_from_axes(
    axes: mandrake_view::camera::myth_observer::ObserverAxes,
) -> M3InputAction {
    let mut action = M3InputAction::default();
    if axes.orbit_left > 0.0 {
        action.set_flag(ACTION_ORBIT_LEFT);
    } else if axes.orbit_left < 0.0 {
        action.set_flag(ACTION_ORBIT_RIGHT);
    }
    if axes.forward > 0.0 {
        action.set_flag(ACTION_MOVE_FORWARD);
    } else if axes.forward < 0.0 {
        action.set_flag(ACTION_MOVE_BACKWARD);
    }
    if axes.turn_left > 0.0 {
        action.set_flag(ACTION_TURN_LEFT);
    } else if axes.turn_left < 0.0 {
        action.set_flag(ACTION_TURN_RIGHT);
    }
    if axes.left > 0.0 {
        action.set_flag(ACTION_PAN_LEFT);
    } else if axes.left < 0.0 {
        action.set_flag(ACTION_PAN_RIGHT);
    }
    if axes.zoom_in > 0.0 {
        action.set_flag(ACTION_ZOOM_IN);
    } else if axes.zoom_in < 0.0 {
        action.set_flag(ACTION_ZOOM_OUT);
    }
    action
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct M3SavedCameraPose {
    pub(super) origin_xz: [f32; 2],
    pub(super) yaw: f32,
    pub(super) zoom: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct M3ScriptedCameraPan {
    pub(super) start_origin_xz: [f32; 2],
    pub(super) target_origin_xz: [f32; 2],
    pub(super) start_yaw: f32,
    pub(super) target_yaw: f32,
    pub(super) start_zoom: f32,
    pub(super) target_zoom: f32,
    pub(super) step: u32,
    pub(super) duration_ticks: u32,
}

impl M3ScriptedCameraPan {
    pub(super) fn from_hint(
        mesh: &mandrake_tag::mesh::MeshTag,
        observer: &ObserverController,
        hint: M3CameraHint,
        limits: Option<&ObserverLimits>,
    ) -> Self {
        Self::from_move(
            mesh,
            observer,
            M3CameraMove {
                target: M3CameraTarget::Point {
                    dest: Some(hint.dest),
                    facing: Some(hint.facing),
                    zoom: hint.zoom,
                },
                save_current: false,
                linear_speed: None,
                angular_speed: None,
                zoom_speed: None,
                max_time_fixed: None,
                move_time_fixed: (hint.duration_fixed > 0).then_some(hint.duration_fixed),
            },
            None,
            limits,
        )
    }

    pub(super) fn from_move(
        mesh: &mandrake_tag::mesh::MeshTag,
        observer: &ObserverController,
        mv: M3CameraMove,
        saved_pose: Option<M3SavedCameraPose>,
        limits: Option<&ObserverLimits>,
    ) -> Self {
        let half_w = f32::from(mesh.cell_width) * 0.5;
        let half_d = f32::from(mesh.cell_height) * 0.5;
        let (target_x, target_z, target_yaw, target_zoom) = match mv.target {
            M3CameraTarget::RestoreSaved => match saved_pose {
                Some(pose) => (pose.origin_xz[0], pose.origin_xz[1], pose.yaw, pose.zoom),
                None => (
                    observer.origin[0],
                    observer.origin[2],
                    observer.yaw,
                    observer.zoom,
                ),
            },
            M3CameraTarget::Point { dest, facing, zoom } => {
                let target_yaw = facing.map_or(observer.yaw, |f| {
                    let facing_rad = (f32::from(f) / 65536.0) * std::f32::consts::TAU;
                    (facing_rad + std::f32::consts::FRAC_PI_2).rem_euclid(std::f32::consts::TAU)
                });
                let facing_rad =
                    (target_yaw - std::f32::consts::FRAC_PI_2).rem_euclid(std::f32::consts::TAU);
                let (target_x, target_z) = if let Some([dx, dy]) = dest {
                    let mut cell_x = dx as f32 / 512.0;
                    let mut cell_y = dy as f32 / 512.0;
                    if let Some(limits) = limits {
                        let [low_y, low_x, high_y, high_x] = limits.edges(facing_rad);
                        if low_x <= high_x {
                            cell_x = cell_x.clamp(low_x, high_x);
                        }
                        if low_y <= high_y {
                            cell_y = cell_y.clamp(low_y, high_y);
                        }
                    }
                    (half_w - cell_x, cell_y - half_d)
                } else {
                    (observer.origin[0], observer.origin[2])
                };
                let target_zoom = zoom.map_or(observer.zoom, |z| {
                    (z as f32 / 65536.0).clamp(observer.min_zoom, myth_observer::MAX_ZOOM)
                });
                (target_x, target_z, target_yaw, target_zoom)
            }
        };

        let dist_fixed =
            (target_x - observer.origin[0]).hypot(target_z - observer.origin[2]) * 512.0;
        let linear_speed = mv.linear_speed.filter(|&v| v > 0).unwrap_or(32);
        let dist_shifted = dist_fixed / 8.0;
        let linear_ticks = if dist_shifted > 1920.0 {
            let shifted_speed = (linear_speed >> 3).max(1) as f32;
            (dist_shifted / shifted_speed) as u32
        } else {
            (dist_fixed / linear_speed as f32) as u32
        };

        let angular_speed = mv
            .angular_speed
            .map_or(0x200u16, |a| ((a << 6) as u16).max(1));
        let angle_diff = (shortest_angle_delta(observer.yaw, target_yaw).abs()
            / std::f32::consts::TAU
            * 65536.0) as u32;
        let angular_ticks = angle_diff / u32::from(angular_speed);

        let zoom_speed = mv.zoom_speed.filter(|&v| v > 0).unwrap_or(0x400);
        let zoom_diff = ((observer.zoom - target_zoom).abs() * 65536.0).round() as i32;
        let zoom_ticks = (zoom_diff / zoom_speed).max(0) as u32;

        let mut duration_ticks = linear_ticks.max(angular_ticks).max(zoom_ticks).max(1);

        let snapped_by_max_time = if let Some(time_fixed) = mv.max_time_fixed {
            let max_ticks = ((i64::from(time_fixed) * 30) / 65536) as i32;
            if duration_ticks as i32 > max_ticks {
                duration_ticks = 1;
                true
            } else {
                false
            }
        } else {
            false
        };

        if !snapped_by_max_time && let Some(tfcm) = mv.move_time_fixed {
            duration_ticks = ((i64::from(tfcm) * 30) / 65536).max(1) as u32;
        }

        Self {
            start_origin_xz: [observer.origin[0], observer.origin[2]],
            target_origin_xz: [target_x, target_z],
            start_yaw: observer.yaw,
            target_yaw,
            start_zoom: observer.zoom,
            target_zoom,
            step: 0,
            duration_ticks,
        }
    }

    pub(super) fn advance(&mut self, observer: &mut ObserverController) -> bool {
        self.step = self.step.saturating_add(1);
        let t = (self.step as f32 / self.duration_ticks.max(1) as f32).clamp(0.0, 1.0);
        observer.origin[0] =
            self.start_origin_xz[0] + (self.target_origin_xz[0] - self.start_origin_xz[0]) * t;
        observer.origin[2] =
            self.start_origin_xz[1] + (self.target_origin_xz[1] - self.start_origin_xz[1]) * t;
        let yaw_delta = shortest_angle_delta(self.start_yaw, self.target_yaw);
        observer.yaw = (self.start_yaw + yaw_delta * t).rem_euclid(std::f32::consts::TAU);
        observer.zoom = self.start_zoom + (self.target_zoom - self.start_zoom) * t;
        observer.velocity = [0.0; 5];
        self.step >= self.duration_ticks
    }
}

const RIGHT_ORBIT_DRAG_THRESHOLD_PX: f32 = 5.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum M3RightOrbitDrag {
    Pending { start: (f32, f32) },
    Active { last: (f32, f32) },
}

impl M3WindowApp {
    pub(super) fn sync_console_prompt(&mut self) {
        if let Some((team_only, text)) = self.chat_input.as_ref() {
            let heading = if *team_only {
                "Team Chat".to_owned()
            } else {
                "Chat".to_owned()
            };
            self.hud_state.console_prompt = Some((heading, format!("{text}_")));
            return;
        }
        if self.is_replay || self.end_game.is_some() || self.commandable_selection().is_empty() {
            self.hud_state.console_prompt = None;
            return;
        }
        self.hud_state.console_prompt = match self.selection_machine.context.selection_mode {
            SELECTION_MODE_FORMATION => Some(
                self.selection_prompts
                    .formation_prompts(self.active_formation),
            ),
            SELECTION_MODE_ATTACK_GROUND => Some(self.selection_prompts.attack_ground_prompts()),
            SELECTION_MODE_SPECIAL => Some(self.selection_prompts.special_ability_prompts()),
            _ => None,
        };
    }

    pub(super) fn handle_chat_key(
        &mut self,
        code: Option<KeyCode>,
        state: ElementState,
        text: Option<&str>,
    ) {
        if state != ElementState::Pressed {
            return;
        }
        match code {
            Some(KeyCode::Escape) => {
                self.chat_input = None;
                self.sync_console_prompt();
            }
            Some(KeyCode::Enter | KeyCode::NumpadEnter) => {
                if let Some((team_only, msg)) = self.chat_input.take() {
                    let trimmed = msg.trim();
                    if !trimmed.is_empty()
                        && let Some(net) = self.net.as_mut()
                    {
                        net.play.net.queue_chat(team_only, trimmed);
                    }
                }
                self.sync_console_prompt();
            }
            Some(KeyCode::Backspace) => {
                if let Some((_, buf)) = self.chat_input.as_mut() {
                    buf.pop();
                }
                self.sync_console_prompt();
            }
            _ => {
                if let (Some((_, buf)), Some(text)) = (self.chat_input.as_mut(), text) {
                    for ch in text.chars() {
                        if !ch.is_control() && buf.len() < mandrake_rec::m3::M3_CHAT_MAX_LEN {
                            buf.push(ch);
                        }
                    }
                    self.sync_console_prompt();
                }
            }
        }
    }

    pub(super) fn exit_formation_mode(&mut self) {
        if self.selection_machine.context.selection_mode == SELECTION_MODE_FORMATION {
            self.selection_machine.context.selection_mode = SELECTION_MODE_NORMAL;
        }
        self.sync_console_prompt();
    }

    pub(super) fn exit_attack_ground_mode(&mut self) {
        if self.selection_machine.context.selection_mode == SELECTION_MODE_ATTACK_GROUND {
            self.selection_machine.context.selection_mode = SELECTION_MODE_NORMAL;
        }
        self.sync_console_prompt();
    }

    pub(super) fn select_formation(&mut self, formation: i16, in_place: bool) {
        let formation = formation.clamp(0, 9);
        self.exit_special_targeting_mode();
        self.active_formation = formation;
        self.hud_state.active_bottom_button = Some(8 + formation as usize);
        self.pending_waypoints.clear();
        self.ground_markers.clear_preview();
        if self.is_replay || self.end_game.is_some() {
            return;
        }
        let unit_ids = self.commandable_selection();
        if unit_ids.is_empty() {
            self.exit_formation_mode();
            return;
        }
        if in_place {
            self.exit_formation_mode();
            if let Some(cmd) = command_for_bottom_button(8 + formation as usize, unit_ids.clone())
                && self.push_player_command(cmd)
                && let Some(center) = self.selection_centroid()
            {
                let facing = self.selection_first_facing(&unit_ids);
                self.spawn_move_ground_markers(&unit_ids, center, formation, facing);
            }
        } else {
            self.selection_machine.context.selection_mode = SELECTION_MODE_FORMATION;
            self.sync_console_prompt();
        }
    }

    pub(super) fn select_formation_hotkey(&mut self, formation: i16) {
        let formation = formation.clamp(0, 9);
        let double_tap = self.last_formation_press.is_some_and(|(prev, tick)| {
            prev == formation && self.marker_tick.wrapping_sub(tick) <= DOUBLE_TAP_TICKS as u32
        });
        let in_place = double_tap || self.keys.modifiers().shift;
        self.last_formation_press = if in_place {
            None
        } else {
            Some((formation, self.marker_tick))
        };
        self.select_formation(formation, in_place);
    }

    pub(super) fn exit_special_targeting_mode(&mut self) {
        if self.selection_machine.context.selection_mode == SELECTION_MODE_SPECIAL {
            self.selection_machine.context.selection_mode = SELECTION_MODE_NORMAL;
            if self.hud_state.active_bottom_button == Some(7) {
                self.hud_state.active_bottom_button = if self.selected_unit_ids.is_empty() {
                    None
                } else {
                    Some(8 + self.active_formation.clamp(0, 9) as usize)
                };
            }
        }
        self.sync_console_prompt();
    }

    pub(super) fn trigger_special_ability(&mut self) {
        if self.is_replay || self.end_game.is_some() {
            return;
        }
        self.pending_waypoints.clear();
        let unit_ids = self.commandable_selection();
        if unit_ids.is_empty() {
            return;
        }
        let kind = self
            .sim
            .as_ref()
            .map_or(M3SpecialAbilityKind::Instant, |sim| {
                sim.special_ability_kind(&unit_ids)
            });
        match kind {
            M3SpecialAbilityKind::Instant => {
                self.exit_special_targeting_mode();
                self.exit_formation_mode();
                self.push_player_command(M3PlayerCommand::Special {
                    unit_ids,
                    target_id: None,
                    target_pos: None,
                });
            }
            M3SpecialAbilityKind::Targeted => {
                self.selection_machine.context.selection_mode = SELECTION_MODE_SPECIAL;
                self.hud_state.active_bottom_button = Some(7);
                self.sync_console_prompt();
            }
            M3SpecialAbilityKind::None => {}
        }
    }

    pub(super) fn terrain_fixed_z(&self, point: (i32, i32)) -> i32 {
        let col = point.0 as f32 / 512.0;
        let row = point.1 as f32 / 512.0;
        (self.map.mesh.mesh.terrain_height_at(col, row) * 512.0).round() as i32
    }

    pub(super) fn selection_centroid(&self) -> Option<(i32, i32)> {
        let snap = self.latest_snapshot.as_ref()?;
        let mut sx = 0i64;
        let mut sy = 0i64;
        let mut count = 0i64;
        for &id in &self.selected_unit_ids {
            if let Some(m) = snap
                .monsters
                .iter()
                .find(|m| m.active && m.monster_id == id)
            {
                sx += i64::from(m.x);
                sy += i64::from(m.y);
                count += 1;
            }
        }
        (count > 0).then(|| ((sx / count) as i32, (sy / count) as i32))
    }

    pub(super) fn selection_first_facing(&self, unit_ids: &[i16]) -> Option<u16> {
        let snap = self.latest_snapshot.as_ref()?;
        unit_ids.iter().find_map(|&id| {
            snap.monsters
                .iter()
                .find(|m| m.active && m.monster_id == id)
                .map(|m| m.facing)
        })
    }

    pub(super) fn selected_carried_artifact_text(&self) -> Option<String> {
        let sim = self.sim.as_ref()?;
        for &id in &self.selected_unit_ids {
            let Some(m) = sim.monsters.iter().find(|m| m.alive && m.identifier == id) else {
                continue;
            };
            let Some(arti_tag) = m.carried_artifact else {
                continue;
            };
            let name = self
                .map
                .archive
                .find_tag_by_id(FourCC(*b"arti"), arti_tag)
                .map(|e| e.name.trim())
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| arti_tag.as_str().to_owned());
            let charges = m
                .carried_object
                .and_then(|coi| sim.objects.get(coi))
                .map(|o| o.artifact_charges)
                .filter(|&c| c >= 0);
            return Some(match charges {
                Some(c) => format!("Artifact: {name} ({c})"),
                None => format!("Artifact: {name}"),
            });
        }
        None
    }

    pub(super) fn center_selection(&mut self) {
        if self.camera_control.user_camera_locked() {
            return;
        }
        let Some((cx, cy)) = self.selection_centroid() else {
            return;
        };
        self.scripted_camera_pan = None;
        let half_w = f32::from(self.map.mesh.mesh.cell_width) * 0.5;
        let half_d = f32::from(self.map.mesh.mesh.cell_height) * 0.5;
        let mut cell_x = cx as f32 / 512.0;
        let mut cell_y = cy as f32 / 512.0;
        if let Some(limits) = self.camera_control.limits.as_ref() {
            let facing_rad =
                (self.observer.yaw - std::f32::consts::FRAC_PI_2).rem_euclid(std::f32::consts::TAU);
            let [low_y, low_x, high_y, high_x] = limits.edges(facing_rad);
            if low_x <= high_x {
                cell_x = cell_x.clamp(low_x, high_x);
            }
            if low_y <= high_y {
                cell_y = cell_y.clamp(low_y, high_y);
            }
        }
        self.observer.origin[0] = half_w - cell_x;
        self.observer.origin[2] = cell_y - half_d;
        self.observer.velocity = [0.0; 5];
        place_camera_at(&self.map.mesh.mesh, &self.observer, &mut self.camera);
        self.camera_before = self.camera.current_state();
        self.render_camera = self.camera.clone();
    }

    pub(super) fn rotation_pivot(&self, unit_ids: &[i16]) -> Option<(i32, i32)> {
        if let Some(sim) = self.sim.as_ref() {
            let mut sx = 0i64;
            let mut sy = 0i64;
            let mut count = 0i64;
            for &id in unit_ids {
                if let Some(m) = sim.monsters.iter().find(|m| m.alive && m.identifier == id) {
                    let (px, py) = if m.waypoint_count > 0 {
                        let wp_idx = m.waypoint_index.max(0) as usize;
                        m.waypoints
                            .get(wp_idx)
                            .map(|wp| (wp[0], wp[1]))
                            .unwrap_or_else(|| {
                                let o = &sim.objects[m.object_index];
                                (o.x, o.y)
                            })
                    } else {
                        let o = &sim.objects[m.object_index];
                        (o.x, o.y)
                    };
                    sx += i64::from(px);
                    sy += i64::from(py);
                    count += 1;
                }
            }
            if count > 0 {
                return Some(((sx / count) as i32, (sy / count) as i32));
            }
        }
        self.selection_centroid()
    }

    pub(super) fn rotate_selection(&mut self, delta_angle: i16) {
        let unit_ids = self.commandable_selection();
        if unit_ids.is_empty() {
            return;
        }
        let Some(pivot) = self.rotation_pivot(&unit_ids) else {
            return;
        };
        self.pending_waypoints.clear();
        self.push_player_command(M3PlayerCommand::Rotate {
            unit_ids,
            delta_angle,
            pivot,
            flags: 0,
        });
    }

    pub(super) fn rotate_preset(&mut self, reverse: bool) {
        if self.is_replay {
            return;
        }
        let n = self.control_groups.len();
        let start = self
            .hud_state
            .active_unit_set
            .and_then(|s| s.checked_sub(1))
            .filter(|&i| i < n);
        for step in 1..=n {
            let idx = match (start, reverse) {
                (Some(cur), false) => (cur + step) % n,
                (Some(cur), true) => (cur + n - step) % n,
                (None, false) => (step - 1) % n,
                (None, true) => (n - step) % n,
            };
            if !self.control_groups[idx].is_empty() {
                self.handle_control_group(idx, false);
                return;
            }
        }
    }

    pub(super) fn clear_active_preset(&mut self) {
        if self.is_replay {
            return;
        }
        let target = self
            .hud_state
            .active_unit_set
            .and_then(|s| s.checked_sub(1))
            .filter(|&i| i < self.control_groups.len() && !self.control_groups[i].is_empty())
            .or_else(|| {
                (!self.selected_unit_ids.is_empty()).then(|| {
                    self.control_groups
                        .iter()
                        .position(|g| !g.is_empty() && g == &self.selected_unit_ids)
                })?
            });
        if let Some(idx) = target {
            self.control_groups[idx].clear();
            self.hud_state.populated_unit_sets[idx] = false;
            if self.hud_state.active_unit_set == Some(idx + 1) {
                self.hud_state.active_unit_set = None;
            }
            self.sync_hud_from_snapshot();
        }
    }

    pub(super) fn apply_mouse_orbit_drag(&mut self, dx: f32, dy: f32) {
        if dx == 0.0 && dy == 0.0 {
            return;
        }
        let (dx, dy) = if self.controls.options.reverse_axis {
            (-dx, -dy)
        } else {
            (dx, dy)
        };
        if !self.is_replay && !self.hud_state.paused && self.end_game.is_none() {
            let mut action = M3InputAction::default();
            if dx < 0.0 {
                action.set_flag(ACTION_ORBIT_LEFT);
            } else if dx > 0.0 {
                action.set_flag(ACTION_ORBIT_RIGHT);
            }
            if dy < 0.0 {
                action.set_flag(ACTION_ZOOM_IN);
            } else if dy > 0.0 {
                action.set_flag(ACTION_ZOOM_OUT);
            }
            if let Some(sim) = self.sim.as_mut()
                && !sim.handle_action_sniffing(&action).survives()
            {
                return;
            }
        }
        if self.camera_control.user_camera_locked() {
            return;
        }
        self.scripted_camera_pan = None;
        let delta_orbit = -dx * 0.005;
        let delta_zoom = if self.observer.zoom_locked {
            0.0
        } else {
            -dy * 0.005
        };
        self.observer.velocity = [0.0, 0.0, 0.0, delta_orbit, delta_zoom];
        self.observer
            .advance_within(self.camera_control.limits.as_ref(), None);
        self.observer.velocity = [0.0; 5];
        place_camera_at(&self.map.mesh.mesh, &self.observer, &mut self.camera);
        self.camera_before = self.camera.current_state();
        self.render_camera = self.camera.clone();
    }

    pub(super) fn middle_mouse_drag(&mut self, x: f32, y: f32) {
        let Some((lx, ly)) = self.middle_drag_last else {
            return;
        };
        self.middle_drag_last = Some((x, y));
        self.apply_mouse_orbit_drag(x - lx, y - ly);
    }

    pub(super) fn right_mouse_drag(&mut self, x: f32, y: f32) {
        let Some(drag) = self.right_orbit_drag else {
            return;
        };
        match drag {
            M3RightOrbitDrag::Pending { start } => {
                let dx = x - start.0;
                let dy = y - start.1;
                if dx.hypot(dy) < RIGHT_ORBIT_DRAG_THRESHOLD_PX {
                    return;
                }
                self.right_orbit_drag = Some(M3RightOrbitDrag::Active { last: (x, y) });
                self.apply_mouse_orbit_drag(dx, dy);
            }
            M3RightOrbitDrag::Active { last: (lx, ly) } => {
                self.right_orbit_drag = Some(M3RightOrbitDrag::Active { last: (x, y) });
                self.apply_mouse_orbit_drag(x - lx, y - ly);
            }
        }
    }

    pub(super) fn is_cursor_over_dialogue_history(&self, x: f32, y: f32) -> bool {
        if !self.hud_state.dialogue_history_open {
            return false;
        }
        let ui = self.ui_for_size(self.size);
        if let Some(scene) = self.scene.as_ref() {
            return scene
                .hud
                .is_over_dialogue_history(x, y, ui, &self.hud_state);
        }
        let aspect = f32::from(self.map.mesh.mesh.cell_width.max(1))
            / f32::from(self.map.mesh.mesh.cell_height.max(1));
        let defs = crate::m3_hud::M3HudDialogDefs::from_archive(&self.map.archive);
        let layout = crate::m3_hud::M3HudLayout::compute_for_ui(ui, &defs, aspect);
        let (lx, ly) = ui.to_logical(x, y);
        layout
            .dialogue_history_panel_rect(
                self.hud_state.status_bar_visible,
                self.hud_state.overhead_map_visible,
            )
            .contains(lx, ly)
    }

    pub(super) fn scroll_dialogue_history(&mut self, delta: i32) {
        if delta > 0 {
            let max_s = self.scene.as_ref().map_or_else(
                || self.hud_state.dialogue_history.len().saturating_mul(4),
                |s| s.hud.dialogue_history_max_scroll(),
            );
            self.hud_state.dialogue_history_scroll = self
                .hud_state
                .dialogue_history_scroll
                .saturating_add(delta as usize)
                .min(max_s);
        } else if delta < 0 {
            self.hud_state.dialogue_history_scroll = self
                .hud_state
                .dialogue_history_scroll
                .saturating_sub((-delta) as usize);
        }
    }

    pub(super) fn update_dialogue_history_open(
        &mut self,
        pressed: Option<crate::controls::MythKey>,
    ) {
        let held = self
            .controls
            .is_held(ControlAction::DisplayChat, &self.keys);
        let shift_up =
            pressed == Some(crate::controls::MythKey(0x48)) && self.keys.modifiers().shift;
        let caps = self.caps_lock_key.is_down()
            && self.controls.options.caps_lock == controls::CapsLock::ChatBacklog;
        let key_shown = self.display_chat.action(held, shift_up, caps);
        let next_open = self.dialogue_history_pinned || key_shown;
        if next_open && !self.hud_state.dialogue_history_open {
            self.hud_state.dialogue_history_scroll = 0;
        }
        self.hud_state.dialogue_history_open = next_open;
    }

    pub(super) fn handle_right_mouse_press(&mut self) {
        if self.hud_state.minimap_pen_active {
            self.hud_state.minimap_pen_active = false;
            if let Some(scene) = self.scene.as_mut() {
                scene.hud.cancel_input();
            }
            return;
        }
        let Some((x, y)) = self.mouse else {
            return;
        };
        if self.is_cursor_over_dialogue_history(x, y) {
            return;
        }
        if self.is_replay || self.end_game.is_some() {
            self.right_orbit_drag = Some(M3RightOrbitDrag::Active { last: (x, y) });
            return;
        }
        let has_commandable = !self.commandable_selection().is_empty();
        if self.controls.options.modern_mouse_controls {
            if has_commandable {
                self.mouse_input.press(false);
            } else {
                self.right_orbit_drag = Some(M3RightOrbitDrag::Active { last: (x, y) });
            }
            return;
        }
        match self.controls.options.right_click {
            controls::RightClick::Ignored => {
                self.right_orbit_drag = Some(M3RightOrbitDrag::Active { last: (x, y) });
            }
            controls::RightClick::GestureMove => {
                if has_commandable {
                    self.mouse_input.press(false);
                } else {
                    self.right_orbit_drag = Some(M3RightOrbitDrag::Active { last: (x, y) });
                }
            }
            controls::RightClick::DeselectUnits => {
                if self.selected_unit_ids.is_empty() {
                    self.right_orbit_drag = Some(M3RightOrbitDrag::Active { last: (x, y) });
                } else {
                    self.right_orbit_drag = Some(M3RightOrbitDrag::Pending { start: (x, y) });
                }
            }
            controls::RightClick::AttackGround => {
                if has_commandable {
                    self.right_orbit_drag = Some(M3RightOrbitDrag::Pending { start: (x, y) });
                } else {
                    self.right_orbit_drag = Some(M3RightOrbitDrag::Active { last: (x, y) });
                }
            }
        }
    }

    pub(super) fn handle_right_mouse_release(&mut self) {
        match self.right_orbit_drag.take() {
            Some(M3RightOrbitDrag::Pending { start }) => {
                self.mouse_input.cursor = (start.0.floor() as i32, start.1.floor() as i32);
                self.mouse_input.press(false);
                self.mouse_input.release(false);
            }
            Some(M3RightOrbitDrag::Active { .. }) => {}
            None => {
                self.mouse_input.release(false);
            }
        }
    }

    pub(super) fn handle_control_group(&mut self, group_idx: usize, save: bool) {
        if group_idx >= self.control_groups.len() || self.is_replay {
            return;
        }
        if save {
            self.control_groups[group_idx] = self.selected_unit_ids.clone();
            let count = self.control_groups[group_idx].len();
            self.hud_state.populated_unit_sets[group_idx] = count > 0;
            self.unit_set_recording = false;
            self.hud_state.active_unit_set = (count > 0).then_some(group_idx + 1);
            if count > 0 {
                let (title, value) = self
                    .notification_strings
                    .preset_created_notification(group_idx, count);
                self.show_popup(title, Some(value), M3_POPUP_SPEED_HOLD_TICKS);
            }
        } else if !self.control_groups[group_idx].is_empty() {
            self.selected_unit_ids = self.control_groups[group_idx].clone();
            self.selection_machine.stop_looking();
            self.prune_selection();
            if let Some(sim) = self.sim.as_mut() {
                sim.set_selected_units(&self.selected_unit_ids);
            }
            self.hud_state.active_unit_set = Some(group_idx + 1);
            self.sync_hud_from_snapshot();
        }
    }

    pub(super) fn apply_hud_action(&mut self, action: M3HudAction) {
        match action {
            M3HudAction::TogglePause => {
                if self.managed_by_menus {
                    self.pending_menu_overlay = Some(M3OverlayRequest::Pause);
                } else {
                    self.hud_state.paused = !self.hud_state.paused;
                    if self.hud_state.paused {
                        self.hud_state.hints_open = false;
                    }
                    let (title, value) = self
                        .notification_strings
                        .pause_notification(self.hud_state.paused);
                    self.show_popup(title, value, M3_POPUP_ACTION_HOLD_TICKS);
                    self.sync_replay_theater_playback();
                }
            }
            M3HudAction::ToggleHints => {
                if self.managed_by_menus {
                    self.pending_menu_overlay = Some(M3OverlayRequest::Hints);
                } else {
                    self.hud_state.hints_open = !self.hud_state.hints_open;
                    if self.hud_state.hints_open {
                        self.hud_state.paused = false;
                    }
                }
            }
            M3HudAction::ToggleDialogueHistory => {
                if self.hud_state.dialogue_history_open {
                    self.dialogue_history_pinned = false;
                    self.display_chat = crate::hud::DisplayChat::default();
                    self.hud_state.dialogue_history_open = false;
                } else {
                    self.dialogue_history_pinned = true;
                    self.hud_state.dialogue_history_scroll = 0;
                    self.hud_state.dialogue_history_open = true;
                }
            }
            M3HudAction::ScrollDialogueHistory(delta) => {
                self.scroll_dialogue_history(delta);
            }
            M3HudAction::ToggleOverheadMap => {
                let allowed =
                    if !self.is_replay && !self.hud_state.paused && self.end_game.is_none() {
                        self.sim.as_mut().is_none_or(|sim| {
                            sim.handle_action_sniffing(&M3InputAction::with_actions(&[
                                ACTION_OVERHEAD_MAP,
                            ]))
                            .survives()
                        })
                    } else {
                        true
                    };
                if allowed {
                    self.hud_state.overhead_map_visible = !self.hud_state.overhead_map_visible;
                    if !self.hud_state.overhead_map_visible {
                        self.hud_state.minimap_pen_active = false;
                    }
                    if let Some(sim) = self.sim.as_mut() {
                        sim.set_overhead_map_visible(self.hud_state.overhead_map_visible);
                    }
                    let (title, value) = self
                        .notification_strings
                        .toggle_notification("Overhead Map", self.hud_state.overhead_map_visible);
                    self.show_popup(title, Some(value), M3_POPUP_ACTION_HOLD_TICKS);
                }
            }
            M3HudAction::ToggleMinimapPen => {
                if self.hud_state.overhead_map_visible {
                    self.hud_state.minimap_pen_active = !self.hud_state.minimap_pen_active;
                } else {
                    self.hud_state.minimap_pen_active = false;
                }
            }
            M3HudAction::ClearMinimapDrawings => {
                self.hud_state.clear_minimap_strokes();
            }
            M3HudAction::ToggleStatusBar => {
                self.hud_state.status_bar_visible = !self.hud_state.status_bar_visible;
                let (title, value) = self
                    .notification_strings
                    .toggle_notification("Status Bar", self.hud_state.status_bar_visible);
                self.show_popup(title, Some(value), M3_POPUP_ACTION_HOLD_TICKS);
            }
            M3HudAction::MinimapJump { cell_x, cell_y } => {
                if self.camera_control.user_camera_locked() {
                    return;
                }
                self.scripted_camera_pan = None;
                let frame = WorldFrame {
                    half_width: f32::from(self.map.mesh.mesh.cell_width) * 0.5,
                    half_height: f32::from(self.map.mesh.mesh.cell_height) * 0.5,
                };
                let mut loc = self
                    .camera_control
                    .observer(&self.observer, frame)
                    .location();
                loc.point = ((cell_x * 512.0) as i32, (cell_y * 512.0) as i32);
                self.camera_control
                    .set_observer_location(loc, &mut self.observer, frame);
                place_camera_at(&self.map.mesh.mesh, &self.observer, &mut self.camera);
                self.camera_before = self.camera.current_state();
            }
            M3HudAction::MinimapDrawStart { cell_x, cell_y } => {
                self.hud_state.begin_minimap_stroke(cell_x, cell_y);
            }
            M3HudAction::MinimapDrawPoint { cell_x, cell_y } => {
                self.hud_state.extend_minimap_stroke(cell_x, cell_y);
            }
            M3HudAction::UnitSetButton(idx) => {
                if idx == 0 {
                    self.unit_set_recording = !self.unit_set_recording;
                    self.hud_state.active_unit_set = self.unit_set_recording.then_some(0);
                } else if idx <= 10 {
                    let save = self.unit_set_recording || self.keys.modifiers().ctrl;
                    self.handle_control_group(idx - 1, save);
                }
            }
            M3HudAction::BottomCommand(idx) => {
                if idx == 7 {
                    self.trigger_special_ability();
                    return;
                }
                if (8..=17).contains(&idx) {
                    self.last_formation_press = None;
                    self.select_formation((idx - 8) as i16, self.keys.modifiers().shift);
                    return;
                }
                self.exit_special_targeting_mode();
                self.exit_formation_mode();
                let unit_ids = self.commandable_selection();
                if let Some(cmd) = command_for_bottom_button(idx, unit_ids) {
                    self.push_player_command(cmd);
                }
            }
            M3HudAction::None | M3HudAction::Consumed => {}
        }
    }

    #[cfg(test)]
    pub(super) fn handle_key_input(&mut self, code: KeyCode, state: ElementState, repeat: bool) {
        self.handle_key_input_with(Some(code), crate::app::input::myth_key(code), state, repeat);
    }

    pub(super) fn handle_key_input_with(
        &mut self,
        code: Option<KeyCode>,
        myth_key: Option<crate::controls::MythKey>,
        state: ElementState,
        repeat: bool,
    ) {
        if code == Some(KeyCode::Escape) {
            if state != ElementState::Pressed || repeat {
                return;
            }
            if self.selection_machine.context.selection_mode == SELECTION_MODE_SPECIAL {
                self.exit_special_targeting_mode();
                return;
            }
            if self.selection_machine.context.selection_mode == SELECTION_MODE_ATTACK_GROUND {
                self.exit_attack_ground_mode();
                return;
            }
            if self.selection_machine.context.selection_mode == SELECTION_MODE_FORMATION {
                self.exit_formation_mode();
                return;
            }
            if self.hud_state.dialogue_history_open {
                self.dialogue_history_pinned = false;
                self.display_chat = crate::hud::DisplayChat::default();
                self.hud_state.dialogue_history_open = false;
                return;
            }
            if self.end_game.is_some() {
                self.exit = true;
            } else if self.managed_by_menus {
                self.pending_menu_overlay = Some(M3OverlayRequest::Pause);
            } else if self.hud_state.paused || self.hud_state.hints_open {
                self.hud_state.paused = false;
                self.hud_state.hints_open = false;
            } else {
                self.exit = true;
            }
            return;
        }
        if state == ElementState::Pressed && code == Some(KeyCode::F7) && self.managed_by_menus {
            self.pending_menu_overlay = Some(M3OverlayRequest::Hints);
            return;
        }
        if let Some(key) = myth_key {
            match state {
                ElementState::Pressed => self.keys.press(key),
                ElementState::Released => self.keys.release(key),
            }
            if key == crate::audio_out::VOLUME_DOWN_KEY || key == crate::audio_out::VOLUME_UP_KEY {
                if state == ElementState::Released || !repeat {
                    self.poll_volume_adjustment();
                }
                return;
            }
        }
        if state == ElementState::Pressed
            && !repeat
            && (code == Some(KeyCode::CapsLock)
                || myth_key
                    .is_some_and(|k| k.0 == mandrake_view::selection::state::CAPS_LOCK_KEY as u8))
        {
            self.caps_lock_key.press();
        }
        if !repeat {
            self.update_dialogue_history_open(myth_key.filter(|_| state == ElementState::Pressed));
        }
        if state != ElementState::Pressed || repeat {
            return;
        }
        let actions = myth_key
            .map(|key| self.controls.actions_for_press(key, &self.keys))
            .unwrap_or_default();
        let mut handled = false;
        for action in actions {
            handled = true;
            match action {
                ControlAction::PauseGame => {
                    if !self.is_network_game() {
                        self.apply_hud_action(M3HudAction::TogglePause);
                    }
                }
                ControlAction::ChatMessage if self.is_network_game() && self.end_game.is_none() => {
                    let team_only = self.keys.modifiers().shift;
                    self.chat_input = Some((team_only, String::new()));
                    self.sync_console_prompt();
                }
                ControlAction::OverheadMap => {
                    self.apply_hud_action(M3HudAction::ToggleOverheadMap);
                }
                ControlAction::ToggleStatusBar | ControlAction::ToggleControlBar => {
                    self.apply_hud_action(M3HudAction::ToggleStatusBar);
                }
                ControlAction::ToggleFpsDisplay => {
                    self.toggle_fps_display();
                }
                ControlAction::ToggleReplayHud => {
                    self.toggle_replay_hud();
                }
                ControlAction::DisplayChat => {}
                ControlAction::Quicksave
                    if self.managed_by_menus && !self.is_replay && !self.is_network_game() =>
                {
                    self.pending_menu_overlay = Some(M3OverlayRequest::Quicksave);
                }
                ControlAction::GameSpeedDown if !self.is_network_game() => self.adjust_speed(-1),
                ControlAction::GameSpeedUp if !self.is_network_game() => self.adjust_speed(1),
                ControlAction::ClearSelection => {
                    let allowed =
                        if !self.is_replay && !self.hud_state.paused && self.end_game.is_none() {
                            self.sim.as_mut().is_none_or(|sim| {
                                sim.handle_action_sniffing(&M3InputAction::with_actions(&[
                                    ACTION_DESELECT,
                                ]))
                                .survives()
                            })
                        } else {
                            true
                        };
                    if allowed {
                        self.pending_clear_selection = true;
                    }
                }
                ControlAction::StopUnits => {
                    self.exit_special_targeting_mode();
                    self.exit_formation_mode();
                    let unit_ids = self.commandable_selection();
                    if !unit_ids.is_empty() {
                        self.push_player_command(M3PlayerCommand::Stop { unit_ids });
                    }
                }
                ControlAction::ScatterUnits => {
                    self.exit_special_targeting_mode();
                    self.exit_formation_mode();
                    let unit_ids = self.commandable_selection();
                    if !unit_ids.is_empty() {
                        self.push_player_command(M3PlayerCommand::Scatter { unit_ids });
                    }
                }
                ControlAction::GuardUnits => {
                    self.exit_special_targeting_mode();
                    self.exit_formation_mode();
                    let unit_ids = self.commandable_selection();
                    if !unit_ids.is_empty() {
                        self.push_player_command(M3PlayerCommand::Guard { unit_ids });
                    }
                }
                ControlAction::RetreatUnits => {
                    self.exit_special_targeting_mode();
                    self.exit_formation_mode();
                    let unit_ids = self.commandable_selection();
                    if !unit_ids.is_empty() {
                        self.push_player_command(M3PlayerCommand::Retreat { unit_ids });
                    }
                }
                ControlAction::SpecialAbility => {
                    self.trigger_special_ability();
                }
                ControlAction::Taunt => {
                    self.exit_special_targeting_mode();
                    self.exit_formation_mode();
                    let unit_ids = self.commandable_selection();
                    if !unit_ids.is_empty() {
                        self.push_player_command(M3PlayerCommand::Taunt { unit_ids });
                    }
                }
                ControlAction::RotateUnitsLeft => {
                    self.rotate_selection(0x1000);
                }
                ControlAction::RotateUnitsRight => {
                    self.rotate_selection(-0x1000);
                }
                ControlAction::CenterSelection => {
                    self.center_selection();
                }
                ControlAction::Inventory => {
                    self.hud_state.inventory_open = !self.hud_state.inventory_open;
                    self.sync_hud_from_snapshot();
                }
                ControlAction::RotatePreset => {
                    self.rotate_preset(self.keys.modifiers().shift);
                }
                ControlAction::ClearPreset => {
                    self.clear_active_preset();
                }
                ControlAction::ZoomIn | ControlAction::ZoomOut => {
                    if self.camera_control.user_camera_locked() {
                        return;
                    }
                    let zoom_in = action == ControlAction::ZoomIn;
                    if self.keys.modifiers().shift {
                        let flag = if zoom_in {
                            ACTION_ZOOM_IN
                        } else {
                            ACTION_ZOOM_OUT
                        };
                        let allowed = if !self.is_replay
                            && !self.hud_state.paused
                            && self.end_game.is_none()
                        {
                            self.sim.as_mut().is_none_or(|sim| {
                                sim.handle_action_sniffing(&M3InputAction::with_actions(&[flag]))
                                    .survives()
                            })
                        } else {
                            true
                        };
                        if allowed {
                            self.scripted_camera_pan = None;
                            self.observer.cycle_zoom_preset(zoom_in);
                        }
                    }
                }
                ControlAction::Screenshot => {}
                ControlAction::ToggleFullscreen => {}
                ControlAction::Quit => {
                    self.exit = true;
                }
                ControlAction::SelectAll if !self.is_replay => {
                    let local_team = self.local_team_index();
                    if local_team >= 0
                        && let Some(snap) = self.latest_snapshot.as_ref()
                    {
                        self.selected_unit_ids = snap
                            .monsters
                            .iter()
                            .filter(|m| m.active && m.controllable && m.team_index == local_team)
                            .map(|m| m.monster_id)
                            .collect();
                        self.selection_machine.stop_looking();
                        if let Some(sim) = self.sim.as_mut() {
                            sim.set_selected_units(&self.selected_unit_ids);
                        }
                        self.sync_hud_from_snapshot();
                    }
                }
                a if a.preset_index().is_some() => {
                    let idx = a.preset_index().unwrap();
                    let recall_held = self
                        .controls
                        .is_held(ControlAction::RecallSetPreset, &self.keys)
                        || self.keys.modifiers().alt;
                    if self.unit_set_recording || self.keys.modifiers().ctrl {
                        self.handle_control_group(idx, true);
                    } else if self.controls.options.alternate_preset_recall {
                        if recall_held {
                            self.select_formation_hotkey(idx as i16);
                        } else {
                            self.handle_control_group(idx, false);
                        }
                    } else if recall_held {
                        self.handle_control_group(idx, false);
                    } else {
                        self.select_formation_hotkey(idx as i16);
                    }
                }
                _ => handled = false,
            }
        }
        if !handled && let Some(code) = code {
            match code {
                KeyCode::KeyH => self.apply_hud_action(M3HudAction::ToggleHints),
                KeyCode::F8 => self.apply_hud_action(M3HudAction::ToggleStatusBar),
                KeyCode::Minus if !self.is_network_game() => self.adjust_speed(-1),
                KeyCode::Equal if !self.is_network_game() => self.adjust_speed(1),
                KeyCode::KeyA if self.keys.modifiers().ctrl && !self.is_replay => {
                    let local_team = self.local_team_index();
                    if local_team >= 0
                        && let Some(snap) = self.latest_snapshot.as_ref()
                    {
                        self.selected_unit_ids = snap
                            .monsters
                            .iter()
                            .filter(|m| m.active && m.controllable && m.team_index == local_team)
                            .map(|m| m.monster_id)
                            .collect();
                        self.selection_machine.stop_looking();
                        if let Some(sim) = self.sim.as_mut() {
                            sim.set_selected_units(&self.selected_unit_ids);
                        }
                        self.sync_hud_from_snapshot();
                    }
                }
                _ => {}
            }
        }
    }

    pub(super) fn poll_volume_adjustment(&mut self) {
        let now_ms = self.machine_clock.elapsed().as_millis() as u32;
        let down = self.keys.is_down(crate::audio_out::VOLUME_DOWN_KEY);
        let up = self.keys.is_down(crate::audio_out::VOLUME_UP_KEY);
        let shift = self.keys.is_down(crate::controls::MythKey::SHIFT);
        let current = self
            .audio_link
            .as_ref()
            .map_or(0.0, crate::audio_out::AudioLink::master_volume);
        let Some(adj) = self.volume_adjust.update(down, up, shift, current, now_ms) else {
            return;
        };
        let feedback = if let Some(audio) = self.audio_link.as_ref() {
            audio.set_master_volume(adj.volume);
            Some(adj)
        } else {
            None
        };
        let (title, value) = crate::audio_out::volume_feedback_parts(None, feedback);
        self.show_popup(
            String::from_utf8_lossy(&title).into_owned(),
            Some(String::from_utf8_lossy(&value).into_owned()),
            M3_POPUP_SPEED_HOLD_TICKS,
        );
    }

    pub(super) fn adjust_speed(&mut self, delta: isize) {
        let max_idx = GAME_SPEEDS.len().saturating_sub(1);
        let next = (self.speed_index as isize + delta).clamp(1, max_idx as isize) as usize;
        if next != self.speed_index {
            self.speed_index = next;
            let (title, value) = self.notification_strings.speed_notification(next);
            self.show_popup(title, Some(value), M3_POPUP_SPEED_HOLD_TICKS);
            self.sync_replay_theater_playback();
        }
    }

    pub(super) fn wheel_notch(&mut self, up: f32) {
        if up == 0.0 {
            return;
        }
        if let Some((x, y)) = self.mouse
            && self.is_cursor_over_dialogue_history(x, y)
        {
            let step = if up > 0.0 { 2 } else { -2 };
            self.scroll_dialogue_history(step);
            return;
        }
        let shift = self.keys.modifiers().shift;
        match self
            .wheel
            .notch(up > 0.0, shift, self.controls.options.mouse_wheel)
        {
            WheelEffect::ZoomPreset(zoom_in) => {
                if self.camera_control.user_camera_locked() {
                    return;
                }
                self.scripted_camera_pan = None;
                let flag = if zoom_in {
                    ACTION_ZOOM_IN
                } else {
                    ACTION_ZOOM_OUT
                };
                let allowed =
                    if !self.is_replay && !self.hud_state.paused && self.end_game.is_none() {
                        self.sim.as_mut().is_none_or(|sim| {
                            sim.handle_action_sniffing(&M3InputAction::with_actions(&[flag]))
                                .survives()
                        })
                    } else {
                        true
                    };
                if allowed {
                    self.observer.cycle_zoom_preset(zoom_in);
                }
            }
            WheelEffect::CyclePresets { up } => {
                self.rotate_preset(!up);
            }
            WheelEffect::Hold => {
                if self.camera_control.user_camera_locked() {
                    self.wheel.clear();
                } else {
                    self.scripted_camera_pan = None;
                }
            }
            WheelEffect::None | WheelEffect::NotImplemented(_) => {}
        }
    }

    pub(super) fn update_hover(&mut self, x: f32, y: f32) {
        let local_team = self.local_team_index();
        let Some(snap) = self.latest_snapshot.as_ref() else {
            return;
        };
        self.pick_bounds
            .ensure_for_monsters(&self.map.archive, &snap.monsters);
        let hovered = pick_monster_at_screen(
            &snap.monsters,
            &self.map.mesh.mesh,
            &self.render_camera,
            self.size,
            (x, y),
            4.0,
            &self.pick_bounds,
            local_team,
        )
        .map(|m| m.monster_id);
        if hovered != self.hovered_monster_id {
            self.hovered_monster_id = hovered;
            self.sync_hud_from_snapshot();
        }
    }

    pub(super) fn poll_selection(&mut self) {
        let clear = std::mem::take(&mut self.pending_clear_selection);
        let action = self
            .mouse_input
            .poll(self.size, &self.keys, &self.controls, clear);
        if self.is_replay || self.end_game.is_some() {
            self.hud_state.selection_box = None;
            self.hud_state.formation_line = None;
            self.ground_markers.clear_preview();
            return;
        }
        let Some(snap) = self.latest_snapshot.as_ref() else {
            return;
        };
        self.pick_bounds
            .ensure_for_monsters(&self.map.archive, &snap.monsters);

        self.selection_machine.modern_mouse_controls = self.controls.options.modern_mouse_controls;
        self.selection_machine.left_drag_bands = self.controls.options.left_click_doesnt_gesture;
        self.selection_machine.right_click =
            crate::app::input::right_click_mode(self.controls.options.right_click);

        let mut selection: Vec<u32> = self
            .selected_unit_ids
            .iter()
            .filter_map(|&id| (id >= 0).then_some(id as u32))
            .collect();

        if self
            .selection_machine
            .attack_ground_right_press(&action, &selection, false)
            == AttackGroundStep::Enter
        {
            self.selection_machine.context.selection_mode = 2;
        } else if !action.flags.test(selection_input::LEFT_HELD)
            && !action.flags.test(selection_input::RIGHT_HELD)
        {
            match self
                .selection_machine
                .attack_ground_key(&action, &selection, false)
            {
                AttackGroundStep::Enter => self.selection_machine.context.selection_mode = 2,
                AttackGroundStep::Refused => self.selection_machine.context.selection_mode = -1,
                AttackGroundStep::None | AttackGroundStep::Exit => {
                    if self.selection_machine.context.selection_mode == 2
                        && self.selection_machine.attack_ground_countdown(&action)
                            == AttackGroundStep::Exit
                    {
                        self.selection_machine.context.selection_mode = -1;
                    }
                }
            }
        }

        let was_special_mode =
            self.selection_machine.context.selection_mode == SELECTION_MODE_SPECIAL;
        let was_formation_mode =
            self.selection_machine.context.selection_mode == SELECTION_MODE_FORMATION;
        let local_team = self.local_team_index();
        let outcome = {
            let mut world = M3SelectionWorld {
                mesh: &self.map.mesh.mesh,
                camera: &self.render_camera,
                viewport: self.size,
                snap,
                sim: self.sim.as_ref(),
                pick_bounds: &self.pick_bounds,
                selected: selection.clone(),
                local_team,
            };
            self.selection_machine
                .update(&action, &mut world, &mut selection)
        };

        let had_selection = !self.selected_unit_ids.is_empty();
        let new_ids: Vec<i16> = selection.into_iter().map(|id| id as i16).collect();
        let selection_changed = new_ids != self.selected_unit_ids;
        self.selected_unit_ids = new_ids;
        if selection_changed {
            self.pending_waypoints.clear();
            self.target_object_highlight = None;
            if let Some(sim) = self.sim.as_mut() {
                sim.set_selected_units(&self.selected_unit_ids);
                if had_selection && self.selected_unit_ids.is_empty() && !clear {
                    sim.handle_action_sniffing(&M3InputAction::with_actions(&[ACTION_DESELECT]));
                }
            }
        }

        self.hud_state.selection_box = self
            .selection_machine
            .band_bounds()
            .map(|r| [r.left as f32, r.top as f32, r.right as f32, r.bottom as f32]);
        self.hud_state.formation_line = self.selection_machine.held_gesture().map(|(p0, p1)| {
            (
                [f32::from(p0.0), f32::from(p0.1)],
                [f32::from(p1.0), f32::from(p1.1)],
            )
        });

        let unit_ids = self.commandable_selection();
        self.update_gesture_preview_markers(&unit_ids);
        let mut issued_order = false;
        match outcome {
            Outcome::Move {
                point,
                facing,
                add_waypoint,
            } if !unit_ids.is_empty() => {
                if add_waypoint {
                    if self.pending_waypoints.len() < 16 {
                        self.pending_waypoints.push(point);
                    }
                    self.ground_markers.spawn_timed(
                        M3GroundMarkerKind::Waypoint,
                        [point.0, point.1],
                        self.marker_tick,
                    );
                } else {
                    issued_order = true;
                    let interactive = if !was_formation_mode
                        && facing.is_none()
                        && self.pending_waypoints.is_empty()
                    {
                        self.sim.as_ref().and_then(|sim| {
                            pick_interactive_object_at_screen(
                                sim,
                                &self.map.archive,
                                &self.map.mesh.mesh,
                                &self.render_camera,
                                self.size,
                                (f32::from(action.cursor.0), f32::from(action.cursor.1)),
                                &unit_ids,
                                &mut self.pick_bounds,
                            )
                        })
                    } else {
                        None
                    };
                    match interactive {
                        Some(M3InteractiveObjectPick::PickUp {
                            object_index,
                            object_identifier,
                        }) => {
                            if self.push_player_command(M3PlayerCommand::PickUp {
                                unit_ids,
                                object_index,
                                object_identifier,
                            }) {
                                self.start_target_object_highlight(object_index, object_identifier);
                            }
                        }
                        Some(M3InteractiveObjectPick::Activate {
                            object_index,
                            object_identifier,
                            activate,
                        }) => {
                            if self.push_player_command(M3PlayerCommand::ObjectActivation {
                                unit_ids,
                                object_index,
                                object_identifier,
                                activate,
                            }) {
                                self.start_target_object_highlight(object_index, object_identifier);
                            }
                        }
                        None => {
                            self.target_object_highlight = None;
                            let mut waypoints = std::mem::take(&mut self.pending_waypoints);
                            waypoints.push(point);
                            let marker_ids = unit_ids.clone();
                            if self.push_player_command(M3PlayerCommand::Move {
                                unit_ids,
                                waypoints,
                                formation: self.active_formation,
                                facing,
                            }) {
                                self.spawn_move_ground_markers(
                                    &marker_ids,
                                    point,
                                    self.active_formation,
                                    facing,
                                );
                            }
                        }
                    }
                }
            }
            Outcome::Attack { target } if !unit_ids.is_empty() => {
                self.pending_waypoints.clear();
                issued_order = true;
                let target_id = target as i16;
                if was_special_mode {
                    self.exit_special_targeting_mode();
                    self.push_player_command(M3PlayerCommand::Special {
                        unit_ids,
                        target_id: Some(target_id),
                        target_pos: None,
                    });
                } else {
                    self.push_player_command(M3PlayerCommand::Attack {
                        unit_ids,
                        target_ids: vec![target_id],
                    });
                }
            }
            Outcome::AttackAgain {
                attackers, target, ..
            } => {
                let ids: Vec<i16> = attackers.into_iter().map(|id| id as i16).collect();
                if !ids.is_empty() {
                    self.pending_waypoints.clear();
                    issued_order = true;
                    let target_id = target as i16;
                    self.push_player_command(M3PlayerCommand::Attack {
                        unit_ids: ids,
                        target_ids: vec![target_id],
                    });
                }
            }
            Outcome::AttackGround { point, special } if !unit_ids.is_empty() => {
                self.pending_waypoints.clear();
                issued_order = true;
                let z = self.terrain_fixed_z(point);
                self.spawn_attack_ground_marker([point.0, point.1, z]);
                if special {
                    self.exit_special_targeting_mode();
                    self.push_player_command(M3PlayerCommand::Special {
                        unit_ids,
                        target_id: None,
                        target_pos: Some([point.0, point.1, z]),
                    });
                } else {
                    self.push_player_command(M3PlayerCommand::AttackLocation {
                        unit_ids,
                        target: [point.0, point.1, z],
                        special: false,
                    });
                    if !action.flags.test(selection_input::ATTACK_GROUND_HELD) {
                        self.selection_machine.context.selection_mode = -1;
                    }
                }
            }
            Outcome::AttackModel { point, special } if !unit_ids.is_empty() => {
                self.pending_waypoints.clear();
                issued_order = true;
                self.spawn_attack_ground_marker([point.0, point.1, point.2]);
                if special {
                    self.exit_special_targeting_mode();
                    self.push_player_command(M3PlayerCommand::Special {
                        unit_ids,
                        target_id: None,
                        target_pos: Some([point.0, point.1, point.2]),
                    });
                } else {
                    self.push_player_command(M3PlayerCommand::AttackLocation {
                        unit_ids,
                        target: [point.0, point.1, point.2],
                        special: false,
                    });
                    if !action.flags.test(selection_input::ATTACK_GROUND_HELD) {
                        self.selection_machine.context.selection_mode = -1;
                    }
                }
            }
            Outcome::UnitOrder {
                facing: Some(angle),
            } if !unit_ids.is_empty() => {
                if let Some(center) = self.selection_centroid() {
                    self.pending_waypoints.clear();
                    issued_order = true;
                    let marker_ids = unit_ids.clone();
                    if self.push_player_command(M3PlayerCommand::Move {
                        unit_ids,
                        waypoints: vec![center],
                        formation: self.active_formation,
                        facing: Some(angle),
                    }) {
                        self.spawn_move_ground_markers(
                            &marker_ids,
                            center,
                            self.active_formation,
                            Some(angle),
                        );
                    }
                }
            }
            _ => {}
        }

        if was_special_mode
            && (selection_changed || self.selected_unit_ids.is_empty() || issued_order)
        {
            self.exit_special_targeting_mode();
        }
        if was_formation_mode && (self.selected_unit_ids.is_empty() || issued_order) {
            self.exit_formation_mode();
        }

        if selection_changed {
            if !issued_order && !self.selected_unit_ids.is_empty() {
                let ids = self.selected_unit_ids.clone();
                self.emit_unit_voice(&ids, mandrake_tag::MonsterSoundType::SELECTION.0);
            }
            self.sync_hud_from_snapshot();
        }
        self.sync_console_prompt();
    }
}
