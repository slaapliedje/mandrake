use std::collections::HashMap;

use mandrake_common::FourCC;
use mandrake_rec::m3::M3MonsterInitializer;
use mandrake_tag::mesh::{MarkerEntry, MarkerPaletteEntry};

use crate::data::M3Data;
use crate::physics::{MeshHeightMode, OBJE_FLAG_FOLLOWS_GROUND, get_mesh_height};
use crate::rng::M3Rng;

const MARKER_TYPE_SCENERY: i16 = 1;
const MARKER_TYPE_UNIT: i16 = 3;
const MARKER_TYPE_PROJECTILE: i16 = 9;

const SCENERY_FLAG_RANDOM_FACING: u32 = 0x2;
const AMBIENT_LIFE_SOAR: FourCC = FourCC(*b"soar");

pub const SITE_PARTICLE_INIT: u32 = 1;
pub const SITE_PARTICLE_CLOCK: u32 = 82;
pub const SITE_PARTICLE_DENSITY: u32 = 83;
pub const SITE_SCENERY_SCALE: u32 = 2;
pub const SITE_SCENERY_FACING: u32 = 3;
pub const SITE_SKMD_PART: u32 = 4;
pub const SITE_SKMD_TXST_PERM: u32 = 5;
pub const SITE_OBJECT_RADIUS: u32 = 6;
pub const SITE_MONSTER_SCALE: u32 = 7;
pub const SITE_MONSTER_UNIT_PERM: u32 = 8;
pub const SITE_MONSTER_COUNTER_INIT: u32 = 9;
pub const SITE_MONSTER_COUNTER_STEP: u32 = 10;
pub const SITE_MONSTER_LEFT_HANDED: u32 = 11;
pub const SITE_MONSTER_ACTION_TIMER: u32 = 12;
pub const SITE_MONSTER_ANIM_STATE: u32 = 13;
pub const SITE_MONSTER_SOARING: u32 = 14;
pub const SITE_MONSTER_SPEED_JITTER: u32 = 15;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AttachedSkmdParts {
    inline: [u16; 4],
    len: u8,
    overflow: Option<Box<[u16]>>,
}

impl AttachedSkmdParts {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, value: u16) {
        if let Some(ov) = self.overflow.take() {
            let mut v = ov.into_vec();
            v.push(value);
            self.overflow = Some(v.into_boxed_slice());
            return;
        }
        let n = usize::from(self.len);
        if n < self.inline.len() {
            self.inline[n] = value;
            self.len += 1;
        } else {
            let mut v = Vec::with_capacity(5);
            v.extend_from_slice(&self.inline);
            v.push(value);
            self.overflow = Some(v.into_boxed_slice());
        }
    }

    pub fn as_slice(&self) -> &[u16] {
        if let Some(ov) = self.overflow.as_deref() {
            ov
        } else {
            &self.inline[..usize::from(self.len)]
        }
    }

    pub fn to_vec_fast(&self) -> Vec<u16> {
        let s = self.as_slice();
        if s.is_empty() { Vec::new() } else { s.to_vec() }
    }
}

impl std::ops::Deref for AttachedSkmdParts {
    type Target = [u16];

    fn deref(&self) -> &[u16] {
        self.as_slice()
    }
}

impl PartialEq<Vec<u16>> for AttachedSkmdParts {
    fn eq(&self, other: &Vec<u16>) -> bool {
        self.as_slice() == other.as_slice()
    }
}

impl PartialEq<AttachedSkmdParts> for Vec<u16> {
    fn eq(&self, other: &AttachedSkmdParts) -> bool {
        self.as_slice() == other.as_slice()
    }
}

#[derive(Debug, Clone)]
pub struct M3Object {
    pub object_tag: Option<FourCC>,
    pub skmd_tag: Option<FourCC>,
    pub is_skeletal: bool,
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub vx: i16,
    pub vy: i16,
    pub vz: i16,
    pub height_above_mesh: i16,
    pub facing: u16,
    pub pitch: i16,
    pub roll: i16,
    pub scale: i16,
    pub radius: i16,
    pub vitality: i16,
    pub max_vitality: i16,
    pub col_radius: i16,
    pub min_z: i16,
    pub max_z: i16,
    pub hover_height: i16,
    pub fade_counter: i8,
    pub owner_object: Option<usize>,
    pub attached_object: Option<usize>,
    pub identifier: i16,
    pub owner_type: u8,
    pub owner_index: Option<usize>,
    pub dormant_proj_tag: Option<FourCC>,
    pub dormant_visual_owner: Option<(i16, FourCC)>,
    pub active_proj_tag: Option<FourCC>,
    pub scenery_tag: Option<FourCC>,
    pub scenery_impassable: bool,
    pub animating_scenery: bool,
    pub sway: bool,
    pub skmd_part: u16,
    pub attached_skmd_parts: AttachedSkmdParts,
    pub attached_skmds: Vec<AttachedSkmd>,
    pub txst_perm: u16,
    pub flags: u32,
    pub activation_flags: u16,
    pub current_state: i16,
    pub current_anim: Option<u16>,
    pub current_frame: i16,
    pub prev_anim: Option<u16>,
    pub prev_frame: i16,
    pub anim_speed: i32,
    pub anim_accum: i32,
    pub blend_weight: f32,
    pub blend_duration: f32,
    pub anim_just_changed: bool,
    pub anim_finished: bool,
    pub anim_origin: [i32; 3],
    pub anim_prev_facing: u16,
    pub cell_order: u32,
    pub generation: u32,
    pub skelmodel_id: u64,
    pub artifact_charges: i8,
}

#[derive(Debug, Clone)]
pub struct M3Monster {
    pub identifier: i16,
    pub unit_tag: FourCC,
    pub monster_tag: FourCC,
    pub object_index: usize,
    pub team: i16,
    pub owner_player: i16,
    pub marker_index: Option<usize>,
    pub flags: u32,
    pub flags2: u32,
    pub desired_facing: u16,
    pub goal_facing: u16,
    pub action: u8,
    pub sub_action: u8,
    pub field_0f: i8,
    pub blocked_ticks: i16,
    pub dist_to_dest: i16,
    pub waypoint_count: i8,
    pub waypoint_index: i8,
    pub waypoints: Vec<[i32; 2]>,
    pub has_path: bool,
    pub dest_x: i32,
    pub dest_y: i32,
    pub path_dest_x: i32,
    pub path_dest_y: i32,
    pub timer_b2: i16,
    pub mana: i16,
    pub ammo_remaining: i8,
    pub movement_speed: i16,
    pub field_df: u8,
    pub confusion_timer: i16,
    pub idle_timer: i16,
    pub alive: bool,
    pub target: Option<usize>,
    pub formation_id: u16,
    pub formation_type: i16,
    pub formation_slot: i16,
    pub formation_facing: u16,
    pub attack_index: i8,
    pub attack_cooldown: i16,
    pub attack_vel: i16,
    pub attack_flight_time: i16,
    pub attack_pitch: u16,
    pub attack_target_pos: Option<[i32; 3]>,
    pub guard_pos: Option<[i32; 2]>,
    pub special_requested: bool,
    pub kills: u32,
    pub damage_dealt: u32,
    pub damage_taken: u32,
    pub experience: i16,
    pub levels_survived: u8,
    pub unit_perm: u8,
    pub name_index: u8,
    pub custom_name: String,
    pub last_attacker: Option<(usize, i16)>,
    pub controllable: bool,
    pub is_winning_team: bool,
    pub map_action_waypoint_reached: bool,
    pub map_action_index: Option<usize>,
    pub pickup_object: Option<usize>,
    pub pickup_object_gen: u32,
    pub carried_object: Option<usize>,
    pub carried_artifact: Option<FourCC>,
    pub cell_impassability_flags: u8,
}

#[derive(Debug, Clone)]
pub struct InitializerSlot {
    pub init: M3MonsterInitializer,
    pub used: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct ParticleClockState {
    pub phase: usize,
    pub clock: i32,
    pub transitioning: bool,
    pub transition_duration: i16,
    pub start_density: u16,
    pub target_density: u16,
}

impl ParticleClockState {
    pub fn init(def: crate::data::ParticleClockDef, rng: &mut M3Rng) -> Self {
        let p0 = def.phases[0];
        let delta = if p0.density_range != 0 {
            rng.draw_scaled(SITE_PARTICLE_INIT, i32::from(p0.density_range)) as u16
        } else {
            0
        };
        let mut state = Self {
            phase: 0,
            clock: 0,
            transitioning: false,
            transition_duration: 0,
            start_density: 0,
            target_density: p0.density_base.wrapping_add(delta),
        };
        state.reset_clock(def, false, rng);
        state
    }

    pub fn current_density(&self) -> u16 {
        if !self.transitioning || self.transition_duration <= 0 {
            return self.target_density;
        }
        let dur = f64::from(self.transition_duration);
        let elapsed = f64::from(i32::from(self.transition_duration) - self.clock);
        let angle = std::f64::consts::PI * elapsed / dur;
        let u1 = u32::from(self.start_density);
        let u2 = u32::from(self.target_density);
        if u1 < u2 {
            let frac = ((((1.0 - angle.cos()) * 65535.0) as i32) >> 1).clamp(0, 0xffff) as u32;
            (u1 + (((u2 - u1) * frac) >> 16)) as u16
        } else {
            let frac = ((((angle.cos() + 1.0) * 65535.0) as i32) >> 1).clamp(0, 0xffff) as u32;
            (u2 + (((u1 - u2) * frac) >> 16)) as u16
        }
    }

    fn reset_clock(
        &mut self,
        def: crate::data::ParticleClockDef,
        transitioning: bool,
        rng: &mut M3Rng,
    ) {
        let p = def.phases[self.phase];
        let (base, range) = if transitioning {
            (i32::from(p.transition_base), i32::from(p.transition_range))
        } else {
            (i32::from(p.duration_base), i32::from(p.duration_range))
        };
        let extra = if range > 0 {
            rng.draw_scaled(SITE_PARTICLE_CLOCK, range)
        } else {
            0
        };
        self.clock = base + extra;
    }

    pub fn start_transition(&mut self, def: crate::data::ParticleClockDef, rng: &mut M3Rng) {
        let next_phase = if self.phase + 1 == 2 {
            0
        } else {
            self.phase + 1
        };
        self.transitioning = true;
        self.reset_clock(def, true, rng);
        self.transition_duration = self.clock as i16;
        self.start_density = self.target_density;
        let dr = def.phases[next_phase].density_range;
        let delta = if dr != 0 {
            rng.draw_scaled(SITE_PARTICLE_DENSITY, i32::from(dr)) as u16
        } else {
            0
        };
        self.target_density = def.phases[next_phase].density_base.wrapping_add(delta);
    }

    pub fn update(&mut self, def: crate::data::ParticleClockDef, rng: &mut M3Rng) {
        if !self.transitioning && (def.flags & 0x1) != 0 {
            return;
        }
        self.clock -= 1;
        if self.clock > 0 {
            return;
        }
        let next_phase = if self.phase + 1 == 2 {
            0
        } else {
            self.phase + 1
        };
        self.transitioning = !self.transitioning;
        self.reset_clock(def, self.transitioning, rng);
        if self.transitioning {
            self.transition_duration = self.clock as i16;
            self.start_density = self.target_density;
            let dr = def.phases[next_phase].density_range;
            let delta = if dr != 0 {
                rng.draw_scaled(SITE_PARTICLE_DENSITY, i32::from(dr)) as u16
            } else {
                0
            };
            self.target_density = def.phases[next_phase].density_base.wrapping_add(delta);
        } else {
            self.phase = next_phase;
        }
    }
}

const CELL_NONE: u32 = u32::MAX;

#[derive(Debug, Clone, Copy)]
struct ObjectCellNode {
    cell: u32,
    prev: u32,
    next: u32,
}

impl Default for ObjectCellNode {
    fn default() -> Self {
        Self {
            cell: CELL_NONE,
            prev: CELL_NONE,
            next: CELL_NONE,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ObjectCellGrid {
    width: i32,
    height: i32,
    heads: Vec<u32>,
    nodes: Vec<ObjectCellNode>,
    oob: Vec<usize>,
    initialized: bool,
}

pub struct CellObjectIter<'a> {
    grid: &'a ObjectCellGrid,
    cur: u32,
}

impl Iterator for CellObjectIter<'_> {
    type Item = usize;

    #[inline]
    fn next(&mut self) -> Option<usize> {
        if self.cur == CELL_NONE {
            return None;
        }
        let oi = self.cur as usize;
        self.cur = self.grid.nodes[oi].next;
        Some(oi)
    }
}

impl ObjectCellGrid {
    pub fn new(width: i32, height: i32) -> Self {
        let w = width.max(0);
        let h = height.max(0);
        let len = (w as usize).saturating_mul(h as usize);
        Self {
            width: w,
            height: h,
            heads: vec![CELL_NONE; len],
            nodes: Vec::new(),
            oob: Vec::new(),
            initialized: w > 0 && h > 0,
        }
    }

    pub fn from_objects(width: i32, height: i32, objects: &[M3Object]) -> Self {
        let mut grid = Self::new(width, height);
        grid.nodes.resize(objects.len(), ObjectCellNode::default());
        for oi in 0..objects.len() {
            grid.insert(objects, oi);
        }
        grid
    }

    #[inline]
    pub fn is_initialized(&self) -> bool {
        self.initialized
    }

    #[inline]
    fn cell_index(&self, cx: i32, cy: i32) -> Option<usize> {
        if cx >= 0 && cx < self.width && cy >= 0 && cy < self.height {
            Some((cy as usize) * (self.width as usize) + (cx as usize))
        } else {
            None
        }
    }

    #[inline]
    pub fn iter_cell(&self, cx: i32, cy: i32) -> CellObjectIter<'_> {
        let head = self
            .cell_index(cx, cy)
            .map_or(CELL_NONE, |idx| self.heads[idx]);
        CellObjectIter {
            grid: self,
            cur: head,
        }
    }

    #[inline]
    pub fn oob_objects(&self) -> &[usize] {
        &self.oob
    }

    pub fn unlink(&mut self, oi: usize) {
        if !self.initialized || oi >= self.nodes.len() {
            return;
        }
        let node = self.nodes[oi];
        if node.cell == CELL_NONE {
            if !self.oob.is_empty()
                && let Some(pos) = self.oob.iter().position(|&x| x == oi)
            {
                self.oob.remove(pos);
            }
            return;
        }
        let cidx = node.cell as usize;
        if node.prev == CELL_NONE {
            self.heads[cidx] = node.next;
        } else {
            self.nodes[node.prev as usize].next = node.next;
        }
        if node.next != CELL_NONE {
            self.nodes[node.next as usize].prev = node.prev;
        }
        self.nodes[oi] = ObjectCellNode::default();
    }

    pub fn insert(&mut self, objects: &[M3Object], oi: usize) {
        if !self.initialized || oi >= objects.len() {
            return;
        }
        if objects[oi].identifier == 0 {
            return;
        }
        if oi >= self.nodes.len() {
            self.nodes.resize(oi + 1, ObjectCellNode::default());
        }
        let cx = objects[oi].x >> 9;
        let cy = objects[oi].y >> 9;
        let Some(cidx) = self.cell_index(cx, cy) else {
            let key = (objects[oi].cell_order, oi);
            let pos = self
                .oob
                .iter()
                .position(|&other| (objects[other].cell_order, other) < key)
                .unwrap_or(self.oob.len());
            self.oob.insert(pos, oi);
            return;
        };
        let key = (objects[oi].cell_order, oi);
        let head = self.heads[cidx];
        if head == CELL_NONE || key > (objects[head as usize].cell_order, head as usize) {
            self.nodes[oi] = ObjectCellNode {
                cell: cidx as u32,
                prev: CELL_NONE,
                next: head,
            };
            if head != CELL_NONE {
                self.nodes[head as usize].prev = oi as u32;
            }
            self.heads[cidx] = oi as u32;
            return;
        }
        let mut prev = head;
        let mut cur = self.nodes[head as usize].next;
        while cur != CELL_NONE && (objects[cur as usize].cell_order, cur as usize) > key {
            prev = cur;
            cur = self.nodes[cur as usize].next;
        }
        self.nodes[oi] = ObjectCellNode {
            cell: cidx as u32,
            prev,
            next: cur,
        };
        self.nodes[prev as usize].next = oi as u32;
        if cur != CELL_NONE {
            self.nodes[cur as usize].prev = oi as u32;
        }
    }

    pub fn update_object(&mut self, objects: &[M3Object], oi: usize) {
        if !self.initialized || oi >= objects.len() {
            return;
        }
        if objects[oi].identifier == 0 {
            self.unlink(oi);
            return;
        }
        let cx = objects[oi].x >> 9;
        let cy = objects[oi].y >> 9;
        if oi < self.nodes.len() {
            let node = self.nodes[oi];
            if let Some(cidx) = self.cell_index(cx, cy)
                && node.cell == cidx as u32
            {
                let key = (objects[oi].cell_order, oi);
                let prev_ok = node.prev == CELL_NONE
                    || (objects[node.prev as usize].cell_order, node.prev as usize) > key;
                let next_ok = node.next == CELL_NONE
                    || key > (objects[node.next as usize].cell_order, node.next as usize);
                if prev_ok && next_ok {
                    return;
                }
            }
        }
        self.unlink(oi);
        self.insert(objects, oi);
    }

    pub fn verify_invariants(&self, objects: &[M3Object]) -> Result<(), String> {
        if !self.initialized {
            return Ok(());
        }
        let mut seen = vec![false; objects.len()];
        for (cidx, &head) in self.heads.iter().enumerate() {
            let mut prev = CELL_NONE;
            let mut cur = head;
            let mut prev_key: Option<(u32, usize)> = None;
            while cur != CELL_NONE {
                let oi = cur as usize;
                if oi >= objects.len() || oi >= self.nodes.len() {
                    return Err(format!("cell {cidx}: node index {oi} out of bounds"));
                }
                if seen[oi] {
                    return Err(format!("cell {cidx}: duplicate or cycle at object {oi}"));
                }
                seen[oi] = true;
                let node = self.nodes[oi];
                if node.cell != cidx as u32 {
                    return Err(format!(
                        "object {oi}: node.cell={} expected {cidx}",
                        node.cell
                    ));
                }
                if node.prev != prev {
                    return Err(format!(
                        "object {oi}: node.prev={} expected {prev}",
                        node.prev
                    ));
                }
                let obj = &objects[oi];
                if obj.identifier == 0 {
                    return Err(format!(
                        "object {oi}: deleted object still linked in cell {cidx}"
                    ));
                }
                let expected = self.cell_index(obj.x >> 9, obj.y >> 9);
                if expected != Some(cidx) {
                    return Err(format!(
                        "object {oi}: linked in cell {cidx} but cell ({},{}) -> {expected:?}",
                        obj.x >> 9,
                        obj.y >> 9
                    ));
                }
                let key = (obj.cell_order, oi);
                if let Some(pk) = prev_key
                    && pk <= key
                {
                    return Err(format!("cell {cidx}: order violated {pk:?} <= {key:?}"));
                }
                prev_key = Some(key);
                prev = cur;
                cur = node.next;
            }
        }
        let mut prev_oob_key: Option<(u32, usize)> = None;
        for &oi in &self.oob {
            if oi >= objects.len() {
                return Err(format!("oob: object {oi} out of bounds"));
            }
            if seen[oi] {
                return Err(format!("oob: duplicate object {oi}"));
            }
            seen[oi] = true;
            if oi < self.nodes.len() && self.nodes[oi].cell != CELL_NONE {
                return Err(format!(
                    "oob: object {oi} also has cell={}",
                    self.nodes[oi].cell
                ));
            }
            let obj = &objects[oi];
            if obj.identifier == 0 {
                return Err(format!("oob: deleted object {oi}"));
            }
            if self.cell_index(obj.x >> 9, obj.y >> 9).is_some() {
                return Err(format!("oob: in-bounds object {oi}"));
            }
            let key = (obj.cell_order, oi);
            if let Some(pk) = prev_oob_key
                && pk <= key
            {
                return Err(format!("oob: order violated {pk:?} <= {key:?}"));
            }
            prev_oob_key = Some(key);
        }
        for (oi, obj) in objects.iter().enumerate() {
            if obj.identifier == 0 {
                if seen[oi] {
                    return Err(format!("deleted object {oi} present in grid"));
                }
                if oi < self.nodes.len() && self.nodes[oi].cell != CELL_NONE {
                    return Err(format!("deleted object {oi} has stale node.cell"));
                }
            } else if !seen[oi] {
                return Err(format!(
                    "live object {oi} (id={}, cell=({},{})) missing from grid",
                    obj.identifier,
                    obj.x >> 9,
                    obj.y >> 9
                ));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct DatumIds {
    pub next_monster_id: i16,
    pub next_object_id: i16,
    pub next_cell_order: u32,
    pub next_skelmodel_id: u64,
    pub pending_impassable_updates: Vec<(i32, i32, i32, bool)>,
    pub(crate) occupied_object_ids: Box<[u64; 1024]>,
    pub(crate) object_id_to_index: HashMap<i16, usize>,
    pub(crate) lowest_free_object_slot: usize,
    pub(crate) scenery_dirty: bool,
    pub(crate) object_grid: ObjectCellGrid,
    pub(crate) animating_scenery_indices: Vec<usize>,
    pub(crate) dormant_proj_indices: Vec<usize>,
    pub(crate) area_damage_cell_scratch: Vec<usize>,
    pub(crate) area_damage_fallback_scratch: Vec<(u32, usize)>,
    pub(crate) carried_attack_proj_overrides: HashMap<(FourCC, usize), FourCC>,
}

impl Default for DatumIds {
    fn default() -> Self {
        Self {
            next_monster_id: i16::MIN,
            next_object_id: i16::MIN,
            next_cell_order: 1,
            next_skelmodel_id: 1,
            pending_impassable_updates: Vec::new(),
            occupied_object_ids: Box::new([0u64; 1024]),
            object_id_to_index: HashMap::new(),
            lowest_free_object_slot: 0,
            scenery_dirty: true,
            object_grid: ObjectCellGrid::default(),
            animating_scenery_indices: Vec::new(),
            dormant_proj_indices: Vec::new(),
            area_damage_cell_scratch: Vec::new(),
            area_damage_fallback_scratch: Vec::new(),
            carried_attack_proj_overrides: HashMap::new(),
        }
    }
}

impl DatumIds {
    #[inline]
    pub(crate) fn is_object_id_used(&self, id: i16) -> bool {
        let u = id as u16 as usize;
        (self.occupied_object_ids[u >> 6] & (1u64 << (u & 63))) != 0
    }

    #[inline]
    pub(crate) fn mark_object_id(&mut self, id: i16) {
        if id == 0 {
            return;
        }
        let u = id as u16 as usize;
        self.occupied_object_ids[u >> 6] |= 1u64 << (u & 63);
    }

    #[inline]
    pub(crate) fn unmark_object_id(&mut self, id: i16) {
        if id == 0 {
            return;
        }
        let u = id as u16 as usize;
        self.occupied_object_ids[u >> 6] &= !(1u64 << (u & 63));
    }

    #[inline]
    pub(crate) fn alloc_cell_order(&mut self) -> u32 {
        let order = self.next_cell_order;
        self.next_cell_order = self.next_cell_order.wrapping_add(1);
        order
    }

    #[inline]
    pub(crate) fn alloc_skelmodel_id(&mut self) -> u64 {
        let id = self.next_skelmodel_id;
        self.next_skelmodel_id = self.next_skelmodel_id.wrapping_add(1).max(1);
        id
    }

    #[inline]
    pub(crate) fn current_max_cell_order(&self) -> u32 {
        self.next_cell_order.saturating_sub(1)
    }

    pub(crate) fn set_carried_attack_projectile(
        &mut self,
        monster_tag: FourCC,
        atk_idx: usize,
        proj_tag: FourCC,
    ) {
        self.carried_attack_proj_overrides
            .insert((monster_tag, atk_idx), proj_tag);
    }

    pub(crate) fn effective_attack_projectile(
        &self,
        monster_tag: FourCC,
        atk_idx: usize,
        atk: &crate::data::MonsterAttackDef,
    ) -> Option<FourCC> {
        if (atk.flags & 0x20) != 0
            && let Some(&tag) = self
                .carried_attack_proj_overrides
                .get(&(monster_tag, atk_idx))
        {
            return Some(tag);
        }
        atk.projectile
    }

    pub(crate) fn alloc_object_id_fast(&mut self) -> i16 {
        let mut last = self.next_object_id;
        for _ in 0..MAX_ID_SEARCH_ITERS {
            let id = self.next_object_id;
            self.next_object_id = ((id.wrapping_add(1) as u16) | 0x8000) as i16;
            last = id;
            if !self.is_object_id_used(id) {
                return id;
            }
        }
        last
    }

    pub(crate) fn register_dormant_proj(&mut self, oi: usize) {
        if let Err(pos) = self.dormant_proj_indices.binary_search(&oi) {
            self.dormant_proj_indices.insert(pos, oi);
        }
    }

    pub(crate) fn unregister_dormant_proj(&mut self, oi: usize) {
        if let Ok(pos) = self.dormant_proj_indices.binary_search(&oi) {
            self.dormant_proj_indices.remove(pos);
        }
    }

    pub(crate) fn rebuild_indexes(&mut self, width: i32, height: i32, objects: &[M3Object]) {
        self.object_grid = ObjectCellGrid::from_objects(width, height, objects);
        self.object_id_to_index.clear();
        self.object_id_to_index.reserve(objects.len());
        self.dormant_proj_indices.clear();
        for (oi, obj) in objects.iter().enumerate() {
            if obj.identifier != 0 {
                self.object_id_to_index.insert(obj.identifier, oi);
                if obj.owner_type == 4 {
                    self.dormant_proj_indices.push(oi);
                }
            }
        }
    }

    pub fn verify_invariants(&self, objects: &[M3Object]) -> Result<(), String> {
        self.object_grid.verify_invariants(objects)?;
        if !self.object_grid.is_initialized() {
            return Ok(());
        }
        let mut live_count = 0usize;
        let mut expected_dormant = Vec::new();
        for (oi, obj) in objects.iter().enumerate() {
            if obj.identifier != 0 {
                live_count += 1;
                if self.object_id_to_index.get(&obj.identifier) != Some(&oi) {
                    return Err(format!(
                        "object_id_to_index mismatch for object {oi} id={}: got {:?}",
                        obj.identifier,
                        self.object_id_to_index.get(&obj.identifier)
                    ));
                }
                if obj.owner_type == 4 {
                    expected_dormant.push(oi);
                }
            }
        }
        if self.object_id_to_index.len() != live_count {
            return Err(format!(
                "object_id_to_index len={} != live_count={live_count}",
                self.object_id_to_index.len()
            ));
        }
        if self.dormant_proj_indices != expected_dormant {
            return Err(format!(
                "dormant_proj_indices mismatch: got {:?}, expected {:?}",
                self.dormant_proj_indices, expected_dormant
            ));
        }
        Ok(())
    }

    pub(crate) fn alloc_object_slot_fast(
        &mut self,
        objects: &mut Vec<M3Object>,
        mut obj: M3Object,
    ) -> usize {
        let id = self.alloc_object_id_fast();
        obj.identifier = id;
        if obj.skmd_tag.is_some() && obj.skelmodel_id == 0 {
            obj.skelmodel_id = self.alloc_skelmodel_id();
        }
        self.mark_object_id(id);
        let is_scenery = obj.scenery_tag.is_some();
        let is_anim_scenery =
            obj.owner_type == 1 && obj.animating_scenery && obj.skmd_tag.is_some();
        let is_dormant = obj.owner_type == 4;
        if is_scenery {
            self.scenery_dirty = true;
        }
        let start = self.lowest_free_object_slot.min(objects.len());
        let idx = if let Some(rel) = objects[start..].iter().position(|o| o.identifier == 0) {
            let idx = start + rel;
            obj.generation = objects[idx].generation.wrapping_add(1);
            objects[idx] = obj;
            self.lowest_free_object_slot = idx + 1;
            idx
        } else {
            let idx = objects.len();
            objects.push(obj);
            self.lowest_free_object_slot = objects.len();
            idx
        };
        if is_anim_scenery && let Err(pos) = self.animating_scenery_indices.binary_search(&idx) {
            self.animating_scenery_indices.insert(pos, idx);
        }
        if is_dormant && self.object_grid.is_initialized() {
            self.register_dormant_proj(idx);
        }
        if self.object_grid.is_initialized() {
            self.object_id_to_index.insert(id, idx);
        }
        self.object_grid.insert(objects, idx);
        idx
    }

    pub(crate) fn set_object_identifier_fast(
        &mut self,
        objects: &mut [M3Object],
        idx: usize,
        desired_id: i16,
    ) {
        if desired_id == 0 || idx >= objects.len() {
            return;
        }
        let old_id = objects[idx].identifier;
        if old_id == desired_id {
            if desired_id == self.next_object_id {
                let _ = self.alloc_object_id_fast();
            }
            return;
        }
        let indexed = self.object_grid.is_initialized();
        let conflict = self.is_object_id_used(desired_id);
        if conflict {
            let id = self.alloc_object_id_fast();
            if old_id != 0 {
                self.unmark_object_id(old_id);
                if indexed {
                    self.object_id_to_index.remove(&old_id);
                }
            }
            objects[idx].identifier = id;
            self.mark_object_id(id);
            if indexed {
                self.object_id_to_index.insert(id, idx);
                if old_id == 0 {
                    if objects[idx].owner_type == 4 {
                        self.register_dormant_proj(idx);
                    }
                    self.object_grid.insert(objects, idx);
                }
            }
            if id == self.next_object_id {
                let _ = self.alloc_object_id_fast();
            }
            return;
        }
        if old_id != 0 {
            self.unmark_object_id(old_id);
            if indexed {
                self.object_id_to_index.remove(&old_id);
            }
        }
        objects[idx].identifier = desired_id;
        self.mark_object_id(desired_id);
        if indexed {
            self.object_id_to_index.insert(desired_id, idx);
            if old_id == 0 {
                if objects[idx].owner_type == 4 {
                    self.register_dormant_proj(idx);
                }
                self.object_grid.insert(objects, idx);
            }
        }
        if desired_id == self.next_object_id {
            let _ = self.alloc_object_id_fast();
        }
    }

    pub(crate) fn delete_object_slot_fast(&mut self, objects: &mut [M3Object], idx: usize) {
        let indexed = self.object_grid.is_initialized();
        if let Some(obj) = objects.get_mut(idx) {
            let old_id = obj.identifier;
            let was_anim = obj.animating_scenery;
            let was_dormant = obj.owner_type == 4;
            if old_id != 0 {
                self.unmark_object_id(old_id);
                if indexed {
                    self.object_id_to_index.remove(&old_id);
                }
            }
            if obj.scenery_tag.is_some() {
                self.scenery_dirty = true;
            }
            obj.identifier = 0;
            obj.owner_type = 0;
            obj.owner_index = None;
            obj.scenery_tag = None;
            obj.dormant_proj_tag = None;
            obj.active_proj_tag = None;
            obj.animating_scenery = false;
            obj.flags |= crate::physics::OBJ_FLAG_INACTIVE;
            obj.generation = obj.generation.wrapping_add(1);
            if idx < self.lowest_free_object_slot {
                self.lowest_free_object_slot = idx;
            }
            if was_anim && let Ok(pos) = self.animating_scenery_indices.binary_search(&idx) {
                self.animating_scenery_indices.remove(pos);
            }
            if was_dormant && indexed {
                self.unregister_dormant_proj(idx);
            }
        }
        self.object_grid.unlink(idx);
    }
}

pub struct SetupResult {
    pub objects: Vec<M3Object>,
    pub monsters: Vec<M3Monster>,
    pub projectiles: Vec<crate::projectiles::M3Projectile>,
    pub mons_counters: HashMap<FourCC, i16>,
    pub initializers: Vec<InitializerSlot>,
    pub particle_clock: Option<ParticleClockState>,
    pub datum_ids: DatumIds,
    pub mp_state: crate::scoring::M3MultiplayerState,
}

pub(crate) const MAX_OBJECTS: usize = 32_768;
const MAX_ID_SEARCH_ITERS: usize = 32_768;
const MAX_SKMD_ATTACH_DEPTH: usize = 16;

pub(crate) fn alloc_object_id(next_id: &mut i16, objects: &[M3Object]) -> i16 {
    let mut last = *next_id;
    for _ in 0..MAX_ID_SEARCH_ITERS {
        let id = *next_id;
        *next_id = ((id.wrapping_add(1) as u16) | 0x8000) as i16;
        last = id;
        if !objects.iter().any(|o| o.identifier == id) {
            return id;
        }
    }
    last
}

pub(crate) fn alloc_object_slot(
    objects: &mut Vec<M3Object>,
    next_object_id: Option<&mut i16>,
    mut obj: M3Object,
) -> usize {
    let id = if let Some(next_id) = next_object_id {
        alloc_object_id(next_id, objects)
    } else {
        let mut fallback = i16::MIN;
        alloc_object_id(&mut fallback, objects)
    };
    obj.identifier = id;
    if obj.skmd_tag.is_some() && obj.skelmodel_id == 0 {
        let next = objects
            .iter()
            .map(|o| o.skelmodel_id)
            .max()
            .unwrap_or(0)
            .wrapping_add(1)
            .max(1);
        obj.skelmodel_id = next;
    }
    if let Some(idx) = objects.iter().position(|o| o.identifier == 0) {
        obj.generation = objects[idx].generation.wrapping_add(1);
        objects[idx] = obj;
        idx
    } else {
        let idx = objects.len();
        objects.push(obj);
        idx
    }
}

pub(crate) fn set_object_identifier(
    next_object_id: Option<&mut i16>,
    objects: &mut [M3Object],
    idx: usize,
    desired_id: i16,
) {
    if desired_id == 0 || idx >= objects.len() {
        return;
    }
    let conflict = objects
        .iter()
        .enumerate()
        .any(|(i, o)| i != idx && o.identifier != 0 && o.identifier == desired_id);
    if conflict {
        if let Some(next_id) = next_object_id {
            let id = alloc_object_id(next_id, objects);
            objects[idx].identifier = id;
            if id == *next_id {
                let _ = alloc_object_id(next_id, objects);
            }
        } else {
            let mut fallback = i16::MIN;
            objects[idx].identifier = alloc_object_id(&mut fallback, objects);
        }
        return;
    }
    objects[idx].identifier = desired_id;
    if let Some(next_id) = next_object_id
        && desired_id == *next_id
    {
        let _ = alloc_object_id(next_id, objects);
    }
}

pub(crate) fn alloc_object_slot_opt(
    objects: &mut Vec<M3Object>,
    datum_ids: Option<&mut DatumIds>,
    obj: M3Object,
) -> usize {
    if let Some(d) = datum_ids {
        d.alloc_object_slot_fast(objects, obj)
    } else {
        alloc_object_slot(objects, None, obj)
    }
}

pub(crate) fn set_object_identifier_opt(
    datum_ids: Option<&mut DatumIds>,
    objects: &mut [M3Object],
    idx: usize,
    desired_id: i16,
) {
    if let Some(d) = datum_ids {
        d.set_object_identifier_fast(objects, idx, desired_id);
    } else {
        set_object_identifier(None, objects, idx, desired_id);
    }
}

pub(crate) fn delete_object_slot_opt(
    datum_ids: Option<&mut DatumIds>,
    objects: &mut [M3Object],
    idx: usize,
) {
    if let Some(d) = datum_ids {
        d.delete_object_slot_fast(objects, idx);
    } else {
        delete_object_slot(objects, idx);
    }
}

pub(crate) fn alloc_cell_order_opt(datum_ids: Option<&mut DatumIds>, objects: &[M3Object]) -> u32 {
    if let Some(d) = datum_ids {
        d.alloc_cell_order()
    } else {
        objects.iter().map(|o| o.cell_order).max().unwrap_or(0) + 1
    }
}

pub(crate) fn current_max_cell_order_opt(
    datum_ids: Option<&DatumIds>,
    objects: &[M3Object],
) -> u32 {
    if let Some(d) = datum_ids {
        d.current_max_cell_order()
    } else {
        objects.iter().map(|o| o.cell_order).max().unwrap_or(0)
    }
}

pub(crate) fn effective_attack_projectile_opt(
    datum_ids: Option<&DatumIds>,
    monster_tag: FourCC,
    atk_idx: usize,
    atk: &crate::data::MonsterAttackDef,
) -> Option<FourCC> {
    if let Some(d) = datum_ids {
        d.effective_attack_projectile(monster_tag, atk_idx, atk)
    } else {
        atk.projectile
    }
}

pub(crate) fn delete_object_slot(objects: &mut [M3Object], idx: usize) {
    if let Some(obj) = objects.get_mut(idx) {
        obj.identifier = 0;
        obj.owner_type = 0;
        obj.owner_index = None;
        obj.scenery_tag = None;
        obj.dormant_proj_tag = None;
        obj.active_proj_tag = None;
        obj.flags |= crate::physics::OBJ_FLAG_INACTIVE;
        obj.generation = obj.generation.wrapping_add(1);
    }
}

pub(crate) fn assign_monster_identifier(
    next_id: &mut i16,
    monsters: &[M3Monster],
    marker_id: i16,
) -> i16 {
    let alloc = |next_id: &mut i16, extra_used: Option<i16>| -> i16 {
        let mut last = *next_id;
        for _ in 0..MAX_ID_SEARCH_ITERS {
            let id = *next_id;
            *next_id = ((id.wrapping_add(1) as u16) | 0x8000) as i16;
            last = id;
            let used =
                extra_used == Some(id) || monsters.iter().any(|m| m.alive && m.identifier == id);
            if !used {
                return id;
            }
        }
        last
    };
    let initial_id = alloc(next_id, None);
    if marker_id == 0 {
        return initial_id;
    }
    let desired = if monsters
        .iter()
        .any(|m| m.alive && m.identifier == marker_id)
    {
        alloc(next_id, Some(initial_id))
    } else {
        marker_id
    };
    if desired == *next_id {
        let _ = alloc(next_id, Some(desired));
    }
    desired
}

pub(crate) fn reassign_monster_identifier(
    next_id: &mut i16,
    monsters: &mut [M3Monster],
    mi: usize,
) {
    let alloc = |next_id: &mut i16, monsters: &[M3Monster]| -> i16 {
        let mut last = *next_id;
        for _ in 0..MAX_ID_SEARCH_ITERS {
            let id = *next_id;
            *next_id = ((id.wrapping_add(1) as u16) | 0x8000) as i16;
            last = id;
            if !monsters.iter().any(|m| m.alive && m.identifier == id) {
                return id;
            }
        }
        last
    };
    let new_id = alloc(next_id, monsters);
    monsters[mi].identifier = new_id;
    if new_id == *next_id {
        let _ = alloc(next_id, monsters);
    }
}

pub(crate) fn draw_skelmodel_instance(
    data: &M3Data,
    rng: &mut M3Rng,
    skmd_tag: Option<FourCC>,
    requested_perm: Option<i16>,
) -> (u16, u16, AttachedSkmdParts) {
    draw_skelmodel_instance_with_part(data, rng, skmd_tag, None, requested_perm)
}

fn draw_skelmodel_instance_with_part(
    data: &M3Data,
    rng: &mut M3Rng,
    skmd_tag: Option<FourCC>,
    requested_part: Option<i16>,
    requested_perm: Option<i16>,
) -> (u16, u16, AttachedSkmdParts) {
    draw_skelmodel_instance_inner(data, rng, skmd_tag, requested_part, requested_perm, 0)
}

fn draw_skelmodel_instance_inner(
    data: &M3Data,
    rng: &mut M3Rng,
    skmd_tag: Option<FourCC>,
    requested_part: Option<i16>,
    requested_perm: Option<i16>,
    depth: usize,
) -> (u16, u16, AttachedSkmdParts) {
    if depth >= MAX_SKMD_ATTACH_DEPTH {
        return (0, 0, AttachedSkmdParts::new());
    }
    let Some(skmd_id) = skmd_tag else {
        return (0, 0, AttachedSkmdParts::new());
    };
    let Some(skmd) = data.skmd_defs.get(&skmd_id) else {
        return (0, 0, AttachedSkmdParts::new());
    };
    let part_index = match requested_part {
        Some(p) if p >= 0 && (p as usize) < skmd.part_weights.len() => p as usize,
        _ => {
            let total_weight: u32 = skmd
                .part_weights
                .iter()
                .fold(0u32, |acc, &w| acc.saturating_add(u32::from(w)));
            if total_weight > 0 {
                let mut pick = u32::from(rng.draw(SITE_SKMD_PART)) % total_weight;
                let mut chosen = 0usize;
                for (i, &w) in skmd.part_weights.iter().enumerate() {
                    let w32 = u32::from(w);
                    if pick < w32 {
                        chosen = i;
                        break;
                    }
                    pick -= w32;
                }
                chosen
            } else {
                0
            }
        }
    };
    let stack_count = skmd
        .part_txst_tags
        .get(part_index)
        .and_then(|t| *t)
        .and_then(|id| data.txst_stack_counts.get(&id).copied())
        .unwrap_or(1)
        .max(1) as i32;
    let txst_perm = match requested_perm {
        Some(p) if p >= 0 && i32::from(p) < stack_count => p as u16,
        _ => rng.draw_mod(SITE_SKMD_TXST_PERM, stack_count).unwrap_or(0) as u16,
    };
    let mut attached_parts = AttachedSkmdParts::new();
    if let Some(children) = skmd.part_attached_skmds.get(part_index) {
        for &child_id in children {
            let (child_part, _, _) = draw_skelmodel_instance_inner(
                data,
                rng,
                Some(child_id),
                requested_part,
                requested_perm,
                depth + 1,
            );
            attached_parts.push(child_part);
        }
    }
    (part_index as u16, txst_perm, attached_parts)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AttachedSkmd {
    pub bone_slot: u16,
    pub skmd_tag: FourCC,
    pub skmd_part: u16,
}

pub(crate) fn build_initial_attached_skmds(
    data: &M3Data,
    skmd_tag: Option<FourCC>,
    skmd_part: u16,
    attached_skmd_parts: &[u16],
) -> Vec<AttachedSkmd> {
    let Some(skmd) = skmd_tag.and_then(|id| data.skmd_defs.get(&id)) else {
        return Vec::new();
    };
    let part_idx = usize::from(skmd_part);
    let Some(tags) = skmd.part_attached_skmds.get(part_idx) else {
        return Vec::new();
    };
    let Some(bones) = skmd.part_attached_skmd_bones.get(part_idx) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(tags.len());
    for i in (0..tags.len()).rev() {
        out.push(AttachedSkmd {
            bone_slot: bones.get(i).copied().unwrap_or(0),
            skmd_tag: tags[i],
            skmd_part: attached_skmd_parts.get(i).copied().unwrap_or(0),
        });
    }
    out
}

pub(crate) fn skmd_scaled_bounds(
    data: &M3Data,
    skmd_tag: Option<FourCC>,
    part_idx: u16,
    scale: i16,
) -> (i16, i16, i16) {
    let Some((r, min_z, max_z)) = skmd_tag
        .and_then(|id| data.skmd_defs.get(&id))
        .and_then(|s| s.part_bounds.get(usize::from(part_idx)).copied())
    else {
        return (0, 0, 0);
    };
    let s = i32::from(scale);
    (
        ((r.wrapping_mul(s)) >> 8) as i16,
        ((min_z.wrapping_mul(s)) >> 8) as i16,
        ((max_z.wrapping_mul(s)) >> 8) as i16,
    )
}

#[allow(clippy::too_many_arguments)]
fn spawn_object(
    data: &M3Data,
    rng: &mut M3Rng,
    object_tag: Option<FourCC>,
    skmd_tag: Option<FourCC>,
    marker: &MarkerEntry,
    facing: u16,
    scale: i16,
    from_init: bool,
) -> M3Object {
    let req = if from_init { Some(0) } else { None };
    let (skmd_part, txst_perm, attached_skmd_parts) =
        draw_skelmodel_instance_with_part(data, rng, skmd_tag, req, req);
    let obj_def = object_tag.and_then(|id| data.object_defs.get(&id));
    let radius = if let Some(def) = obj_def {
        let delta = if def.radius_range > 0 {
            rng.draw_scaled(SITE_OBJECT_RADIUS, i32::from(def.radius_range)) as i16
        } else {
            0
        };
        def.radius.wrapping_add(delta)
    } else {
        0
    };
    let max_x = ((i32::from(data.mesh.mesh.cell_width) << 9) - 1).max(0);
    let max_y = ((i32::from(data.mesh.mesh.cell_height) << 9) - 1).max(0);
    let x = marker.x.clamp(0, max_x);
    let y = marker.y.clamp(0, max_y);
    let ground_z = get_mesh_height(&data.mesh.mesh, x, y, MeshHeightMode::Physical);
    let z = marker.z;
    let hover_height = if obj_def.is_some_and(|d| (d.flags & OBJE_FLAG_FOLLOWS_GROUND) != 0) {
        let surf_z = get_mesh_height(&data.mesh.mesh, x, y, MeshHeightMode::Surface);
        z.wrapping_sub(surf_z) as i16
    } else {
        0
    };
    let (col_radius, min_z, max_z) = skmd_scaled_bounds(data, skmd_tag, skmd_part, scale);
    let is_skeletal = skmd_tag.is_some_and(|id| data.skmd_defs.contains_key(&id));
    let mut flags = 0u32;
    let cell = crate::physics::mesh_cell(&data.mesh.mesh, x >> 9, y >> 9);
    if z < i32::from(cell.media_height) && (cell.flags & 0x1800) != 0 {
        let px = ((x >> 6) << 6) + 0x20;
        let py = ((y >> 6) << 6) + 0x20;
        let phys = get_mesh_height(&data.mesh.mesh, px, py, MeshHeightMode::Physical);
        let media = get_mesh_height(&data.mesh.mesh, px, py, MeshHeightMode::Media);
        if phys < media {
            flags |= crate::physics::OBJ_FLAG_IN_MEDIA;
            if z + i32::from(max_z) < i32::from(cell.media_height) {
                flags |= crate::physics::OBJ_FLAG_SUBMERGED;
            }
        }
    }
    M3Object {
        object_tag,
        skmd_tag,
        is_skeletal,
        x,
        y,
        z,
        vx: 0,
        vy: 0,
        vz: 0,
        height_above_mesh: z.wrapping_sub(ground_z) as i16,
        facing,
        pitch: 0,
        roll: 0,
        scale,
        radius,
        vitality: radius,
        max_vitality: radius,
        col_radius,
        min_z,
        max_z,
        hover_height,
        fade_counter: -1,
        owner_object: None,
        attached_object: None,
        identifier: 0,
        owner_type: 0,
        owner_index: None,
        dormant_proj_tag: None,
        dormant_visual_owner: None,
        active_proj_tag: None,
        scenery_tag: None,
        scenery_impassable: false,
        animating_scenery: false,
        sway: false,
        skmd_part,
        attached_skmds: build_initial_attached_skmds(
            data,
            skmd_tag,
            skmd_part,
            &attached_skmd_parts,
        ),
        attached_skmd_parts,
        txst_perm,
        flags,
        activation_flags: 0,
        current_state: -1,
        current_anim: None,
        current_frame: -1,
        prev_anim: None,
        prev_frame: -1,
        anim_speed: 0x10000,
        anim_accum: 0,
        blend_weight: 0.0,
        blend_duration: 0.1,
        anim_just_changed: false,
        anim_finished: false,
        anim_origin: [marker.x, marker.y, z],
        anim_prev_facing: facing,
        cell_order: 0,
        generation: 1,
        skelmodel_id: 0,
        artifact_charges: -1,
    }
}

fn find_palette(
    palettes: &[MarkerPaletteEntry],
    marker_type: i16,
    palette_index: i16,
) -> Option<&MarkerPaletteEntry> {
    let idx = usize::try_from(palette_index).ok()?;
    palettes
        .iter()
        .filter(|p| p.marker_type == marker_type)
        .nth(idx)
}

fn take_initializer<'a>(
    initializers: &'a mut [InitializerSlot],
    unit_tag: FourCC,
    monster_tag: FourCC,
    team_index: i16,
    data: &M3Data,
) -> Option<&'a M3MonsterInitializer> {
    if (data.film.header.game_options_flags & 0x20) == 0 {
        return None;
    }
    let players = &data.film.header.players;
    let matching_team = |pid: u32| {
        if players.is_empty() {
            team_index == 0 && pid == 0
        } else {
            players
                .get(pid as usize)
                .is_some_and(|p| p.team == team_index)
        }
    };
    let mut best: Option<usize> = None;
    for (idx, slot) in initializers.iter().enumerate() {
        if slot.used {
            continue;
        }
        if slot.init.unit_tag != unit_tag && slot.init.monster_tag != monster_tag {
            continue;
        }
        if !data
            .unit_defs
            .get(&slot.init.unit_tag)
            .is_some_and(|u| data.monster_defs.contains_key(&u.monster_tag))
        {
            continue;
        }
        if !matching_team(slot.init.player_id) {
            continue;
        }
        if let Some(b) = best {
            if (slot.init.experience as i8) > (initializers[b].init.experience as i8) {
                best = Some(idx);
            }
        } else {
            best = Some(idx);
        }
    }
    let idx = best?;
    initializers[idx].used = true;
    Some(&initializers[idx].init)
}

fn should_place_scenery(marker: &MarkerEntry, difficulty: i16) -> bool {
    difficulty >= marker.difficulty_flags
}

pub(crate) fn mark_cells_for_scenery(
    mesh: &mut mandrake_tag::mesh::MeshTag,
    x: i32,
    y: i32,
    radius: i32,
) {
    let w = i32::from(mesh.cell_width);
    let h = i32::from(mesh.cell_height);
    if w <= 0 || h <= 0 || radius < 0 {
        return;
    }
    let x0 = (x.saturating_sub(radius) >> 9).clamp(0, w - 1);
    let x1 = (x.saturating_add(radius) >> 9).clamp(0, w - 1);
    let y0 = (y.saturating_sub(radius) >> 9).clamp(0, h - 1);
    let y1 = (y.saturating_add(radius) >> 9).clamp(0, h - 1);
    let stride = w as usize;
    for cy in y0..=y1 {
        let py0 = cy << 9;
        let py1 = (cy + 1) << 9;
        for cx in x0..=x1 {
            let px0 = cx << 9;
            let px1 = (cx + 1) << 9;
            let hit = radius < 0x100
                || crate::monsters::distance_2d(x, y, px0, py0) < radius
                || crate::monsters::distance_2d(x, y, px1, py0) < radius
                || crate::monsters::distance_2d(x, y, px1, py1) < radius
                || crate::monsters::distance_2d(x, y, px0, py1) < radius;
            if !hit {
                continue;
            }
            let idx = (cy as usize) * stride + (cx as usize);
            if let Some(cell) = mesh.cells.get_mut(idx)
                && (cell.flags & 0x4000) == 0
            {
                cell.flags = (cell.flags & 0xff00) | 0x00ee;
            }
        }
    }
}

pub(crate) fn clear_scenery_impassable(
    data: &mut M3Data,
    objects: &[M3Object],
    x: i32,
    y: i32,
    radius: i32,
) {
    let w = i32::from(data.mesh.mesh.cell_width);
    let h = i32::from(data.mesh.mesh.cell_height);
    if w <= 0 || h <= 0 || data.mesh.mesh.cells.is_empty() {
        return;
    }
    let x0 = (x.saturating_sub(radius) >> 9).clamp(0, w - 1);
    let x1 = (x.saturating_add(radius) >> 9).clamp(0, w - 1);
    let y0 = (y.saturating_sub(radius) >> 9).clamp(0, h - 1);
    let y1 = (y.saturating_add(radius) >> 9).clamp(0, h - 1);
    let stride = w as usize;
    let cells = data.mesh_cells_mut();
    for cy in y0..=y1 {
        for cx in x0..=x1 {
            let idx = (cy as usize) * stride + (cx as usize);
            if let Some(cell) = cells.get_mut(idx)
                && (cell.flags & 0x4000) == 0
            {
                cell.flags = (cell.flags & 0xff00) | 0x0066;
            }
        }
    }
    let rx0 = (x0 - 16).clamp(0, w - 1);
    let rx1 = (x1 + 16).clamp(0, w - 1);
    let ry0 = (y0 - 16).clamp(0, h - 1);
    let ry1 = (y1 + 16).clamp(0, h - 1);
    let mut remark: Vec<(i32, i32, i32)> = Vec::new();
    for obj in objects {
        if obj.owner_type != 1
            || !obj.scenery_impassable
            || (obj.flags & crate::physics::OBJ_FLAG_INACTIVE) != 0
        {
            continue;
        }
        let ocx = obj.x >> 9;
        let ocy = obj.y >> 9;
        if ocx < rx0 || ocx > rx1 || ocy < ry0 || ocy > ry1 {
            continue;
        }
        let r = if obj.is_skeletal {
            i32::from(obj.col_radius)
        } else {
            i32::from(obj.radius)
        };
        remark.push((obj.x, obj.y, r));
    }
    for (ox, oy, r) in remark {
        mark_cells_for_scenery(&mut data.mesh.mesh, ox, oy, r);
    }
}

pub(crate) fn flush_impassable_updates(
    data: &mut M3Data,
    objects: &[M3Object],
    datum_ids: &mut DatumIds,
) {
    if datum_ids.pending_impassable_updates.is_empty() {
        return;
    }
    let updates = std::mem::take(&mut datum_ids.pending_impassable_updates);
    for (x, y, radius, set_impassable) in updates {
        if set_impassable {
            mark_cells_for_scenery(&mut data.mesh.mesh, x, y, radius);
        } else {
            clear_scenery_impassable(data, objects, x, y, radius);
        }
    }
}

pub(crate) type ImpassableCircle = (i32, i32, i32);

#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_scenery_object(
    data: &M3Data,
    rng: &mut M3Rng,
    scen_tag: FourCC,
    x: i32,
    y: i32,
    z: i32,
    yaw: u16,
    pitch: i16,
    roll: i16,
) -> Option<(M3Object, Option<ImpassableCircle>)> {
    let scen = data.scenery_defs.get(&scen_tag)?;
    let scale = if let Some(obj) = scen.object_tag.and_then(|id| data.object_defs.get(&id)) {
        let delta = if obj.scale_range > 0 {
            rng.draw_scaled(SITE_SCENERY_SCALE, i32::from(obj.scale_range)) as i16
        } else {
            0
        };
        obj.scale.wrapping_add(delta)
    } else {
        0
    };
    let (facing, final_pitch) = if scen.flags & SCENERY_FLAG_RANDOM_FACING != 0 {
        (rng.draw(SITE_SCENERY_FACING), 0)
    } else {
        (yaw, pitch)
    };
    let marker = MarkerEntry {
        flags: 0,
        marker_type: MARKER_TYPE_SCENERY,
        palette_index: 0,
        marker_id: 0,
        difficulty_flags: 0,
        x,
        y,
        z,
        yaw: facing as i16,
        pitch: 0,
        roll: 0,
        type_data: [0; 32],
    };
    let mut obj = spawn_object(
        data,
        rng,
        scen.object_tag,
        scen.intact_skmd,
        &marker,
        facing,
        scale,
        false,
    );
    obj.pitch = final_pitch;
    obj.roll = roll;
    if let Some(&proj_tag) = data.scenery_projectile.get(&scen_tag) {
        obj.owner_type = 4;
        obj.dormant_proj_tag = Some(proj_tag);
    } else {
        obj.owner_type = 1;
    }
    obj.scenery_tag = Some(scen_tag);
    obj.sway = (scen.flags & 0x0c00) == 0x0c00;
    obj.flags |= crate::physics::OBJ_FLAG_AT_REST | crate::physics::OBJ_FLAG_ON_GROUND;
    if (scen.flags & 0x400) != 0 {
        crate::monsters::pick_skan_animation(data, rng, &mut obj, scen.sequence_index, 0x10000);
    }
    if (scen.flags & 0x40) != 0 {
        obj.animating_scenery = true;
    }
    if (scen.flags & 0x1) != 0 {
        obj.flags |= crate::physics::OBJ_FLAG_COLLIDABLE;
    }
    if (scen.flags & 0x2000) != 0 {
        obj.activation_flags |= 0x08;
    }
    if (scen.flags & 0x4000) != 0 {
        obj.activation_flags |= 0x10;
    }
    if (scen.flags & 0x8000) != 0 {
        obj.activation_flags |= 0x20;
    }
    let impassable = if (scen.flags & 0x80) != 0 {
        obj.scenery_impassable = true;
        let r = if (scen.flags & 0x400) != 0 {
            i32::from(obj.col_radius)
        } else {
            i32::from(obj.radius)
        };
        Some((obj.x, obj.y, r))
    } else {
        None
    };
    Some((obj, impassable))
}

fn jitter_movement_speed(base_speed: i16, rng: &mut M3Rng) -> i16 {
    let half_range = ((i32::from(base_speed).wrapping_mul(7)) as u32 >> 8) as i16;
    let span = i32::from(half_range) * 2;
    let jitter = if span > 0 {
        rng.draw_scaled(SITE_MONSTER_SPEED_JITTER, span) as i16
    } else {
        0
    };
    jitter.wrapping_sub(half_range).wrapping_add(base_speed)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_monster_from_marker(
    data: &M3Data,
    rng: &mut M3Rng,
    marker: &MarkerEntry,
    pal: &MarkerPaletteEntry,
    init: Option<&M3MonsterInitializer>,
    objects: &mut Vec<M3Object>,
    monsters: &mut Vec<M3Monster>,
    projectiles: &mut Vec<crate::projectiles::M3Projectile>,
    mons_counters: &mut HashMap<FourCC, i16>,
    datum_ids: &mut DatumIds,
) -> Option<usize> {
    let unit_tag = init.map_or(pal.tag_id, |i| i.unit_tag);
    let unit = data.unit_defs.get(&unit_tag)?;
    let mons = data.monster_defs.get(&unit.monster_tag)?;

    let scale = if let Some(obj) = mons.object_tag.and_then(|id| data.object_defs.get(&id)) {
        let delta = if obj.scale_range > 0 {
            rng.draw_scaled(SITE_MONSTER_SCALE, i32::from(obj.scale_range)) as i16
        } else {
            0
        };
        obj.scale.wrapping_add(delta)
    } else {
        0
    };

    let unit_perm_count = unit.flags_or_version as i32;
    let unit_perm = if unit_perm_count > 0 {
        if let Some(i) = init.filter(|i| {
            let p = i32::from(i.permutation as i8);
            (0..unit_perm_count).contains(&p)
        }) {
            i.permutation
        } else {
            rng.draw_mod(SITE_MONSTER_UNIT_PERM, unit_perm_count)
                .unwrap_or(0) as u8
        }
    } else {
        0x1f
    };

    let facing = marker.yaw as u16;
    let mut obj = spawn_object(
        data,
        rng,
        mons.object_tag,
        mons.skmd_tag,
        marker,
        facing,
        scale,
        init.is_some(),
    );
    obj.pitch = marker.pitch;
    obj.roll = i16::from_be_bytes([marker.type_data[0x14], marker.type_data[0x15]]);
    let reuse_slot = monsters.iter().position(|m| m.identifier == 0);
    let mi = reuse_slot.unwrap_or(monsters.len());
    obj.owner_type = 2;
    obj.owner_index = Some(mi);
    obj.flags |= crate::physics::OBJ_FLAG_ON_GROUND;
    if mons
        .object_tag
        .and_then(|id| data.object_defs.get(&id))
        .is_some_and(|d| (d.flags & crate::physics::OBJE_FLAG_NO_OBJ_COLLISION) == 0)
    {
        obj.flags |= crate::physics::OBJ_FLAG_COLLIDABLE;
    }
    if (mons.flags & crate::data::MONS_DEF_FLAG_PASSES_OVER) != 0 {
        obj.flags |= 0x2000;
    }
    if (mons.flags & crate::data::MONS_DEF_FLAG_FLOATS) != 0 {
        obj.flags |= crate::physics::OBJ_FLAG_FLOATS | 0x800;
    }
    let mut flags = 0u32;
    let mut flags2 = 0u32;
    if (pal.flags & 0x1) != 0 {
        flags |= crate::monsters::MONS_FLAG_UNCONTROLLABLE;
        flags2 |= 0x2;
    }
    if (marker.flags & 0x10) != 0 {
        flags2 |= 0x800;
    }
    if (pal.flags & 0x10) != 0 {
        flags2 |= 0x1000;
    }
    if (pal.flags & 0x20) != 0 {
        flags2 |= 0x2000;
    }
    if (mons.flags & crate::data::MONS_DEF_FLAG_CANNOT_BE_AUTOTARGETED) != 0 {
        flags2 |= 0x10;
    }
    obj.cell_order = datum_ids.alloc_cell_order();
    let object_index = datum_ids.alloc_object_slot_fast(objects, obj);

    let ammo_min = mons.i16_at(0x74);
    let ammo_delta = mons.i16_at(0x76);
    let ammo_remaining = ammo_min.wrapping_add(if ammo_delta > 0 {
        rng.draw_scaled(SITE_MONSTER_COUNTER_STEP, i32::from(ammo_delta)) as i16
    } else {
        0
    }) as i8;

    let movement_speed = jitter_movement_speed(mons.i16_at(0x7e), rng);

    let counter = mons_counters.entry(unit.monster_tag).or_insert(-1);
    if *counter < 0 {
        *counter = (rng.draw(SITE_MONSTER_COUNTER_INIT) & 0x7fff) as i16;
    }
    *counter = (rng.draw(SITE_MONSTER_COUNTER_STEP) & 0x7fff) as i16;

    let identifier =
        assign_monster_identifier(&mut datum_ids.next_monster_id, monsters, marker.marker_id);
    let team = effective_palette_team(pal, data);
    let new_monster = M3Monster {
        identifier,
        unit_tag,
        monster_tag: unit.monster_tag,
        object_index,
        team,
        owner_player: if team == 0 { 0 } else { -1 },
        marker_index: None,
        flags,
        flags2,
        desired_facing: 0,
        goal_facing: 0,
        action: crate::monsters::ACTION_STANDING,
        sub_action: 0x20,
        field_0f: 0,
        blocked_ticks: 0,
        dist_to_dest: 0,
        waypoint_count: 0,
        waypoint_index: 0,
        waypoints: Vec::new(),
        has_path: false,
        dest_x: marker.x,
        dest_y: marker.y,
        path_dest_x: marker.x,
        path_dest_y: marker.y,
        timer_b2: -1,
        mana: mons.i16_at(0x214),
        ammo_remaining,
        movement_speed,
        field_df: 0,
        confusion_timer: 0,
        idle_timer: 0,
        alive: true,
        target: None,
        formation_id: 0,
        formation_type: -1,
        formation_slot: -1,
        formation_facing: 0,
        attack_index: -1,
        attack_cooldown: 0,
        attack_vel: 0,
        attack_flight_time: 0,
        attack_pitch: 0,
        attack_target_pos: None,
        guard_pos: None,
        special_requested: false,
        kills: 0,
        damage_dealt: 0,
        damage_taken: 0,
        experience: init.map_or(0, |i| i16::from(i.experience as i8)),
        levels_survived: init.map_or(0, |i| i.field_8f_plus_one),
        unit_perm,
        name_index: init.map_or(0, |i| i.name_index),
        custom_name: init.map_or_else(String::new, |i| i.name.clone()),
        last_attacker: None,
        controllable: pal.team_index() == 0 && (pal.flags & 0x1) == 0 && !mons.is_ambient(),
        is_winning_team: false,
        map_action_waypoint_reached: false,
        map_action_index: None,
        pickup_object: None,
        pickup_object_gen: 0,
        carried_object: None,
        carried_artifact: None,
        cell_impassability_flags: crate::monsters::build_cell_impassability_flags(
            &data.mesh.mesh,
            mons.impassable_mask(),
            objects[object_index].x,
            objects[object_index].y,
        ),
    };
    if let Some(slot) = reuse_slot {
        monsters[slot] = new_monster;
    } else {
        monsters.push(new_monster);
    }

    crate::monsters::set_monster_action(
        data,
        rng,
        objects,
        monsters,
        mi,
        crate::monsters::ACTION_STANDING,
        0,
    );

    if rng.draw(SITE_MONSTER_LEFT_HANDED) < mons.left_handed_fraction {
        objects[object_index].flags |= 0x20000;
    }

    if mons.ambient_life_tag == Some(AMBIENT_LIFE_SOAR) {
        let surf_z = get_mesh_height(
            &data.mesh.mesh,
            objects[object_index].x,
            objects[object_index].y,
            MeshHeightMode::Surface,
        );
        let r = rng.draw(SITE_MONSTER_SOARING);
        let hover = 0x500 + ((i32::from(r) << 9) >> 16);
        objects[object_index].z = surf_z + hover;
        objects[object_index].hover_height = hover as i16;
    }
    if mons.ambient_life_tag.is_none()
        && let Some(tgt) = crate::combat::find_nearest_target(data, objects, monsters, mi, None)
    {
        crate::combat::set_monster_target(data, objects, monsters, mi, tgt, 0xa);
    }
    if (marker.flags & 0x4) != 0 {
        let mut team_stats = HashMap::new();
        let mut ctx = crate::ctx::M3SimCtx {
            tick: 0,
            data,
            rng,
            objects,
            monsters,
            projectiles,
            explosions: None,
            team_stats: &mut team_stats,
            visual_events: None,
            sound: None,
            mesh_effects: None,
            datum_ids: Some(datum_ids),
            fire: None,
            scenery_grid: None,
        };
        crate::projectiles::kill_monster_ctx(&mut ctx, mi, 0x2e, None, None);
        datum_ids.delete_object_slot_fast(objects, object_index);
        monsters[mi].alive = false;
        monsters[mi].identifier = 0;
        if reuse_slot.is_none() && mi + 1 == monsters.len() {
            monsters.pop();
        }
        return None;
    }
    if (marker.flags & 0x8) != 0 {
        objects[object_index].flags |= crate::physics::OBJ_FLAG_INACTIVE;
        monsters[mi].flags |= crate::monsters::MONS_FLAG_INACTIVE;
    }
    Some(mi)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_monster_by_marker_id(
    data: &M3Data,
    rng: &mut M3Rng,
    marker_id: i16,
    objects: &mut Vec<M3Object>,
    monsters: &mut Vec<M3Monster>,
    projectiles: &mut Vec<crate::projectiles::M3Projectile>,
    mons_counters: &mut HashMap<FourCC, i16>,
    datum_ids: &mut DatumIds,
) -> Option<usize> {
    spawn_monster_by_marker_id_with_inits(
        data,
        rng,
        marker_id,
        objects,
        monsters,
        projectiles,
        mons_counters,
        &mut [],
        datum_ids,
    )
}

fn effective_palette_team(pal: &MarkerPaletteEntry, data: &M3Data) -> i16 {
    if (pal.flags & 0x10) != 0 {
        data.film.header.players.first().map_or(0, |p| p.team)
    } else {
        pal.team_index()
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_monster_by_marker_id_with_inits(
    data: &M3Data,
    rng: &mut M3Rng,
    marker_id: i16,
    objects: &mut Vec<M3Object>,
    monsters: &mut Vec<M3Monster>,
    projectiles: &mut Vec<crate::projectiles::M3Projectile>,
    mons_counters: &mut HashMap<FourCC, i16>,
    initializers: &mut [InitializerSlot],
    datum_ids: &mut DatumIds,
) -> Option<usize> {
    let marker = data
        .mesh
        .mesh
        .markers
        .iter()
        .find(|m| m.marker_type == MARKER_TYPE_UNIT && m.marker_id == marker_id)?;
    let pal = find_palette(
        &data.mesh.mesh.palettes,
        MARKER_TYPE_UNIT,
        marker.palette_index,
    )?;
    let eff_team = effective_palette_team(pal, data);
    if eff_team < 0 || data.film.header.difficulty < marker.difficulty_flags {
        return None;
    }
    let pal_mons_tag = data
        .unit_defs
        .get(&pal.tag_id)
        .map_or(FourCC([0; 4]), |u| u.monster_tag);
    let init = if (pal.flags & 4) != 0 {
        take_initializer(initializers, pal.tag_id, pal_mons_tag, eff_team, data).cloned()
    } else {
        None
    };
    spawn_monster_from_marker(
        data,
        rng,
        marker,
        pal,
        init.as_ref(),
        objects,
        monsters,
        projectiles,
        mons_counters,
        datum_ids,
    )
}

pub fn set_up_map(data: &mut M3Data, rng: &mut M3Rng) -> SetupResult {
    let is_network = data.film.header.mode == 1;
    let mut mp_state = if is_network {
        crate::scoring::M3MultiplayerState::new_for_map(data, rng)
    } else {
        crate::scoring::M3MultiplayerState::disabled()
    };

    let particle_clock = data
        .particle_clock_def
        .map(|def| ParticleClockState::init(def, rng));

    let difficulty = data.film.header.difficulty;
    let cooperative =
        (data.film.header.game_options_flags & mandrake_common::game_options::COOPERATIVE) != 0;
    let game_type = data.film.header.game_type;
    let mut objects = Vec::new();
    let mut monsters = Vec::new();
    let mut projectiles = Vec::new();
    let mut mons_counters: HashMap<FourCC, i16> = HashMap::new();
    let mut datum_ids = DatumIds::default();
    let mut initializers: Vec<InitializerSlot> = data
        .film
        .header
        .monster_initializers
        .iter()
        .cloned()
        .map(|init| InitializerSlot { init, used: false })
        .collect();

    let mut impassable_scenery: Vec<(i32, i32, i32)> = Vec::new();
    let mut next_zero_scenery_id: i16 = 1000;
    for (marker_idx, marker) in data.mesh.mesh.markers.iter().enumerate() {
        if marker.marker_type != MARKER_TYPE_SCENERY {
            continue;
        }
        let raw_id = if marker.marker_id == 0 {
            let id = next_zero_scenery_id;
            next_zero_scenery_id = next_zero_scenery_id.wrapping_add(1);
            id
        } else {
            marker.marker_id
        };
        let shifted_id = raw_id.wrapping_add(0x20f5);
        if !should_place_scenery(marker, difficulty) {
            continue;
        }
        let Some(pal) = find_palette(
            &data.mesh.mesh.palettes,
            MARKER_TYPE_SCENERY,
            marker.palette_index,
        ) else {
            continue;
        };
        if is_network {
            let game_type_bit = u32::try_from(game_type)
                .ok()
                .and_then(|g| 1u32.checked_shl(g))
                .unwrap_or(0);
            if (pal.game_type_mask() & game_type_bit) == 0 {
                continue;
            }
        }
        if let Some((obj, impassable)) = spawn_scenery_object(
            data,
            rng,
            pal.tag_id,
            marker.x,
            marker.y,
            marker.z,
            marker.yaw as u16,
            marker.pitch,
            i16::from_be_bytes([marker.type_data[0x14], marker.type_data[0x15]]),
        ) {
            let obj_idx = datum_ids.alloc_object_slot_fast(&mut objects, obj);
            datum_ids.set_object_identifier_fast(&mut objects, obj_idx, shifted_id);
            if let Some((flag_type, flag_number)) =
                data.scenery_netgame_flag.get(&pal.tag_id).copied()
            {
                let pal_team = pal.team_index();
                let keep_flag = is_network
                    && flag_type == game_type
                    && (pal_team < 0 || mp_state.team_is_occupied(pal_team));
                if keep_flag {
                    if let Some(circle) = impassable {
                        impassable_scenery.push(circle);
                    }
                    let proj_tag = data.scenery_projectile.get(&pal.tag_id).copied();
                    mp_state.flags.register_flag(
                        obj_idx,
                        proj_tag,
                        pal_team,
                        flag_number,
                        marker_idx,
                        marker.flags,
                        marker.x,
                        marker.y,
                    );
                } else {
                    datum_ids.delete_object_slot_fast(&mut objects, obj_idx);
                }
            } else if let Some(circle) = impassable {
                impassable_scenery.push(circle);
            }
        }
    }
    for (x, y, r) in impassable_scenery {
        mark_cells_for_scenery(&mut data.mesh.mesh, x, y, r);
    }

    for (marker_idx, marker) in data.mesh.mesh.markers.iter().enumerate() {
        if marker.marker_type != MARKER_TYPE_UNIT {
            continue;
        }
        let Some(pal) = find_palette(
            &data.mesh.mesh.palettes,
            MARKER_TYPE_UNIT,
            marker.palette_index,
        ) else {
            continue;
        };
        let mut active = true;
        if marker.flags & 1 != 0 && pal.flags & 8 == 0 {
            active = false;
        }
        if difficulty < marker.difficulty_flags {
            active = false;
        }
        let eff_team = effective_palette_team(pal, data);
        if !active || eff_team < 0 {
            continue;
        }

        let pal_mons_tag = data
            .unit_defs
            .get(&pal.tag_id)
            .map_or(FourCC([0; 4]), |u| u.monster_tag);
        let is_ambient = data
            .monster_defs
            .get(&pal_mons_tag)
            .is_some_and(crate::data::MonsterDef::is_ambient);
        let is_hunting_prey = (pal.flags & 0x20) != 0;

        if is_network && !cooperative {
            if is_hunting_prey {
                if game_type != 12 {
                    continue;
                }
            } else if !is_ambient && !mp_state.team_is_occupied(eff_team) {
                continue;
            }
        }

        let needs_init = (pal.flags & 4 != 0) || (pal.flags & 8 != 0 && marker.flags & 1 != 0);
        let init = if needs_init {
            let found =
                take_initializer(&mut initializers, pal.tag_id, pal_mons_tag, eff_team, data);
            if found.is_none() && pal.flags & 8 != 0 {
                continue;
            }
            found.cloned()
        } else {
            None
        };

        if let Some(mi) = spawn_monster_from_marker(
            data,
            rng,
            marker,
            pal,
            init.as_ref(),
            &mut objects,
            &mut monsters,
            &mut projectiles,
            &mut mons_counters,
            &mut datum_ids,
        ) {
            monsters[mi].marker_index = Some(marker_idx);
            if is_network {
                if mp_state.team_is_occupied(eff_team) && !is_ambient && !is_hunting_prey {
                    let captain = mp_state.team_captain(eff_team);
                    monsters[mi].owner_player = captain;
                    monsters[mi].controllable =
                        captain >= 0 && (pal.flags & 0x1) == 0 && !is_ambient;
                } else {
                    monsters[mi].owner_player = -1;
                    monsters[mi].controllable = false;
                }
            }
        }
    }

    for marker in &data.mesh.mesh.markers {
        if marker.marker_type != MARKER_TYPE_PROJECTILE {
            continue;
        }
        if difficulty < marker.difficulty_flags {
            continue;
        }
        let Some(pal) = find_palette(
            &data.mesh.mesh.palettes,
            MARKER_TYPE_PROJECTILE,
            marker.palette_index,
        ) else {
            continue;
        };
        let Some(proj_def_flags) = data.proj_defs.get(&pal.tag_id).map(|p| p.tag.flags) else {
            continue;
        };
        let spawn = crate::projectiles::ProjectileSpawn {
            x: marker.x,
            y: marker.y,
            z: marker.z,
            facing: marker.yaw as u16,
            vx: 0,
            vy: 0,
            vz: 0,
        };
        if let Some(pi) = crate::projectiles::spawn_projectile_with_id(
            data,
            rng,
            &mut objects,
            &mut projectiles,
            pal.tag_id,
            spawn,
            None,
            Some(&mut datum_ids),
        ) {
            let obj_idx = projectiles[pi].object_index;
            datum_ids.set_object_identifier_fast(&mut objects, obj_idx, marker.marker_id);
            if (marker.flags & 0x4) != 0 {
                projectiles[pi].flags |= 1;
            } else if (proj_def_flags & 0x80) == 0 {
                objects[obj_idx].owner_type = 4;
                objects[obj_idx].dormant_proj_tag = Some(pal.tag_id);
                objects[obj_idx].flags |= crate::physics::OBJ_FLAG_AT_REST | 0x10;
                projectiles[pi].alive = false;
            }
        }
    }

    for (idx, o) in objects.iter_mut().enumerate() {
        o.cell_order = idx as u32;
    }
    datum_ids.next_cell_order = (objects.len() as u32).max(1);
    datum_ids.rebuild_indexes(
        i32::from(data.mesh.mesh.cell_width),
        i32::from(data.mesh.mesh.cell_height),
        &objects,
    );

    if is_network {
        mp_state.init_objective_tracking(&monsters);
        mp_state.init_unit_trading(data);
    }

    SetupResult {
        objects,
        monsters,
        projectiles,
        mons_counters,
        initializers,
        particle_clock,
        datum_ids,
        mp_state,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn movement_speed_jitter_threshold_and_range() {
        let mut rng = M3Rng::with_recording(0x1234_5678, true);
        assert_eq!(jitter_movement_speed(36, &mut rng), 36);
        assert_eq!(rng.log.len(), 0);

        let jittered = jitter_movement_speed(40, &mut rng);
        assert_eq!(rng.log.len(), 1);
        assert_eq!(rng.log[0].site, SITE_MONSTER_SPEED_JITTER);
        assert!((39..=40).contains(&jittered));
    }

    #[test]
    fn object_grid_and_datum_ids_invariants_across_mutations() {
        let mut datum_ids = DatumIds::default();
        let mut objects: Vec<M3Object> = Vec::new();
        datum_ids.rebuild_indexes(8, 8, &objects);
        assert!(datum_ids.verify_invariants(&objects).is_ok());

        let make_obj = |x: i32, y: i32, owner_type: u8, cell_order: u32| M3Object {
            identifier: 0,
            x,
            y,
            z: 0,
            vx: 0,
            vy: 0,
            vz: 0,
            height_above_mesh: 0,
            hover_height: 0,
            facing: 0,
            pitch: 0,
            roll: 0,
            scale: 0x100,
            vitality: 100,
            max_vitality: 100,
            radius: 0x100,
            col_radius: 0x100,
            min_z: 0,
            max_z: 0x200,
            object_tag: None,
            skmd_tag: None,
            is_skeletal: false,
            owner_type,
            owner_index: None,
            owner_object: None,
            attached_object: None,
            fade_counter: 0,
            dormant_proj_tag: None,
            dormant_visual_owner: None,
            active_proj_tag: None,
            scenery_tag: None,
            scenery_impassable: false,
            animating_scenery: false,
            sway: false,
            skmd_part: 0,
            attached_skmd_parts: AttachedSkmdParts::new(),
            attached_skmds: Vec::new(),
            txst_perm: 0,
            flags: 0,
            activation_flags: 0,
            current_state: -1,
            current_anim: None,
            current_frame: -1,
            prev_anim: None,
            prev_frame: -1,
            anim_speed: 0x10000,
            anim_accum: 0,
            blend_weight: 0.0,
            blend_duration: 0.1,
            anim_just_changed: false,
            anim_finished: false,
            anim_origin: [x, y, 0],
            anim_prev_facing: 0,
            cell_order,
            generation: 1,
            skelmodel_id: 0,
            artifact_charges: -1,
        };

        let i0 = datum_ids.alloc_object_slot_fast(&mut objects, make_obj(2 << 9, 3 << 9, 2, 10));
        let i1 = datum_ids.alloc_object_slot_fast(&mut objects, make_obj(2 << 9, 3 << 9, 4, 20));
        let i2 = datum_ids.alloc_object_slot_fast(&mut objects, make_obj(-100, 3 << 9, 2, 30));
        assert!(datum_ids.verify_invariants(&objects).is_ok());
        assert_eq!(
            datum_ids.object_grid.iter_cell(2, 3).collect::<Vec<_>>(),
            vec![i1, i0]
        );
        assert_eq!(datum_ids.object_grid.oob_objects(), &[i2]);
        assert_eq!(datum_ids.dormant_proj_indices, vec![i1]);

        objects[i0].x = 5 << 9;
        objects[i0].y = 6 << 9;
        objects[i0].cell_order = datum_ids.alloc_cell_order() + 100;
        datum_ids.object_grid.update_object(&objects, i0);
        assert!(datum_ids.verify_invariants(&objects).is_ok());

        objects[i2].x = 5 << 9;
        objects[i2].y = 6 << 9;
        datum_ids.object_grid.update_object(&objects, i2);
        assert!(datum_ids.verify_invariants(&objects).is_ok());
        assert_eq!(
            datum_ids.object_grid.iter_cell(5, 6).collect::<Vec<_>>(),
            vec![i0, i2]
        );

        datum_ids.set_object_identifier_fast(&mut objects, i0, 1234);
        assert_eq!(datum_ids.object_id_to_index.get(&1234), Some(&i0));
        assert!(datum_ids.verify_invariants(&objects).is_ok());

        datum_ids.delete_object_slot_fast(&mut objects, i1);
        assert!(datum_ids.dormant_proj_indices.is_empty());
        assert!(datum_ids.verify_invariants(&objects).is_ok());

        let i1_reused =
            datum_ids.alloc_object_slot_fast(&mut objects, make_obj(2 << 9, 3 << 9, 4, 200));
        assert_eq!(i1_reused, i1);
        assert!(datum_ids.verify_invariants(&objects).is_ok());

        objects[i0].x = 7 << 9;
        assert!(datum_ids.verify_invariants(&objects).is_err());
        datum_ids.object_grid.update_object(&objects, i0);
        assert!(datum_ids.verify_invariants(&objects).is_ok());
    }

    fn synthetic_scenery_palette(
        tag_id: FourCC,
        team: i16,
        game_type_mask: u32,
    ) -> MarkerPaletteEntry {
        let mut user_data = [0u8; 24];
        user_data[0..2].copy_from_slice(&team.to_be_bytes());
        user_data[4..8].copy_from_slice(&game_type_mask.to_be_bytes());
        MarkerPaletteEntry {
            marker_type: MARKER_TYPE_SCENERY,
            flags: 0,
            tag_id,
            user_data,
        }
    }

    fn synthetic_scenery_marker(
        palette_index: i16,
        marker_id: i16,
        cell_x: i32,
        cell_y: i32,
    ) -> MarkerEntry {
        MarkerEntry {
            flags: 0,
            marker_type: MARKER_TYPE_SCENERY,
            palette_index,
            marker_id,
            difficulty_flags: 0,
            x: (cell_x << 9) + 256,
            y: (cell_y << 9) + 256,
            z: 0,
            yaw: 0,
            pitch: 0,
            roll: 0,
            type_data: [0; 32],
        }
    }

    fn synthetic_m3_data(
        mode: i16,
        game_type: i16,
        players: Vec<mandrake_rec::m3::M3PlayerInfo>,
    ) -> M3Data {
        let mut raw_mesh = vec![0u8; mandrake_tag::m3::M3MeshTag::HEADER_SIZE + 32 * 32 * 32];
        raw_mesh[0x08..0x0a].copy_from_slice(&1u16.to_be_bytes());
        raw_mesh[0x0a..0x0c].copy_from_slice(&1u16.to_be_bytes());
        raw_mesh[0x18..0x1c]
            .copy_from_slice(&(mandrake_tag::m3::M3MeshTag::HEADER_SIZE as u32).to_be_bytes());
        raw_mesh[0x1c..0x20].copy_from_slice(&((32 * 32 * 32) as u32).to_be_bytes());
        raw_mesh[0x54..0x58].copy_from_slice(&2i32.to_be_bytes());
        let mesh_id = FourCC::new(*b"test");
        let archive = mandrake_tag::TagArchive::from_monolith_tags(
            "synthetic",
            vec![mandrake_tag::archive_writer::MonolithTag {
                header: mandrake_tag::header::SBTagHeader {
                    identifier: 0,
                    flags: 0,
                    tag_type_idx: 0,
                    name: mandrake_tag::header::encode_c_string("test mesh"),
                    tag_type: FourCC::new(*b"mesh"),
                    tag_id: mesh_id,
                    tag_data_offset: 0,
                    tag_data_size: 0,
                    user_data: 0,
                    version: 1,
                    destination: 0,
                    owner_index: 0,
                    signature: mandrake_tag::header::SBTagHeader::SIGNATURE,
                },
                data: raw_mesh,
            }],
        )
        .expect("synthetic archive");
        let film = mandrake_rec::m3::M3Recording {
            header: mandrake_rec::m3::M3RecordingHeader {
                name: String::new(),
                tag_type: mandrake_rec::m3::M3RecordingHeader::TAG_TYPE,
                tag_id: mesh_id,
                version: 3,
                sub_version: 0,
                commands_offset: mandrake_rec::m3::M3RecordingHeader::FIXED_HEADER_SIZE as u32,
                end_tick: 100,
                mode,
                game_type,
                game_options_flags: 0,
                time_limit: 0,
                mesh_tag_id: mesh_id,
                difficulty: 2,
                max_players: 16,
                team_size: -1,
                initial_seed: 1,
                planning_time: 0,
                local_player: 0,
                timestamp: String::new(),
                active_plugins: Vec::new(),
                players,
                thumbnail: None,
                monster_initializers: Vec::new(),
            },
            tick_commands: Vec::new(),
        };
        M3Data::load_from_archive(&archive, film).expect("load synthetic m3 data")
    }

    #[test]
    fn non_network_modes_spawn_and_delete_netgame_flag_scenery() {
        for (mode, game_type) in [(2i16, 13i16), (3i16, 0i16)] {
            let mut data = synthetic_m3_data(mode, game_type, crate::data::default_solo_players());
            let flag_scen = FourCC::new(*b"flgs");
            let flag_obj = FourCC::new(*b"flgo");
            let tree_scen = FourCC::new(*b"tree");
            let tree_obj = FourCC::new(*b"treo");

            data.object_defs.insert(
                flag_obj,
                crate::data::ObjectDef {
                    scale: 0x100,
                    scale_range: 0x20,
                    radius: 0x180,
                    ..Default::default()
                },
            );
            data.object_defs.insert(
                tree_obj,
                crate::data::ObjectDef {
                    scale: 0x100,
                    scale_range: 0,
                    radius: 0x180,
                    ..Default::default()
                },
            );
            data.scenery_defs.insert(
                flag_scen,
                mandrake_tag::m3::M3SceneryTag {
                    flags: SCENERY_FLAG_RANDOM_FACING | 0x8 | 0x80,
                    sound_or_core_tag: None,
                    object_tag: Some(flag_obj),
                    destroyed_projectile_group: None,
                    sequence_index: -1,
                    destroyed_sequence_index: -1,
                    intact_skmd: None,
                    destroyed_skmd: None,
                },
            );
            data.scenery_netgame_flag.insert(flag_scen, (0, 1));
            data.scenery_defs.insert(
                tree_scen,
                mandrake_tag::m3::M3SceneryTag {
                    flags: 0x80,
                    sound_or_core_tag: None,
                    object_tag: Some(tree_obj),
                    destroyed_projectile_group: None,
                    sequence_index: -1,
                    destroyed_sequence_index: -1,
                    intact_skmd: None,
                    destroyed_skmd: None,
                },
            );

            data.mesh
                .mesh
                .palettes
                .push(synthetic_scenery_palette(flag_scen, 0, u32::MAX));
            data.mesh
                .mesh
                .palettes
                .push(synthetic_scenery_palette(tree_scen, -1, u32::MAX));
            data.mesh
                .mesh
                .markers
                .push(synthetic_scenery_marker(0, 10, 4, 5));
            data.mesh
                .mesh
                .markers
                .push(synthetic_scenery_marker(1, 20, 10, 11));

            let mut rng = M3Rng::with_recording(0x4242_4242, true);
            let res = set_up_map(&mut data, &mut rng);

            let sites: Vec<u32> = rng.log.iter().map(|d| d.site).collect();
            assert_eq!(sites, vec![SITE_SCENERY_SCALE, SITE_SCENERY_FACING]);
            assert!(res.mp_state.flags.records.is_empty());
            assert_eq!(res.objects.len(), 1);
            assert_eq!(res.objects[0].scenery_tag, Some(tree_scen));
            assert_eq!(res.objects[0].identifier, 20i16.wrapping_add(0x20f5));
            assert_eq!(res.objects[0].generation, 3);
            assert_eq!(data.mesh.mesh.cells[5 * 32 + 4].flags & 0x00ff, 0);
            assert_eq!(data.mesh.mesh.cells[11 * 32 + 10].flags & 0x00ff, 0x00ee);
            assert!(res.datum_ids.verify_invariants(&res.objects).is_ok());
        }
    }

    #[test]
    fn network_scenery_filters_game_type_mask_and_flag_teams() {
        let players = vec![
            mandrake_rec::m3::M3PlayerInfo {
                slot: 0,
                team: 0,
                field_02: 0,
                flags: 0,
                captain: -1,
                net_id: 1,
                name: "Alpha".to_owned(),
                team_name: String::new(),
                primary_color: [0; 3],
                secondary_color: [0; 3],
            },
            mandrake_rec::m3::M3PlayerInfo {
                slot: 1,
                team: 1,
                field_02: 0,
                flags: 0,
                captain: -1,
                net_id: 2,
                name: "Bravo".to_owned(),
                team_name: String::new(),
                primary_color: [0; 3],
                secondary_color: [0; 3],
            },
        ];
        let mut data = synthetic_m3_data(1, 5, players);
        let ctf_mask = 1u32 << 5;
        let bc_mask = 1u32 << 0;

        let prop_scen = FourCC::new(*b"prop");
        let ctf_scen = FourCC::new(*b"ctff");
        let koth_scen = FourCC::new(*b"koth");
        let obj_tag = FourCC::new(*b"obje");

        data.object_defs.insert(
            obj_tag,
            crate::data::ObjectDef {
                scale: 0x100,
                scale_range: 0,
                radius: 0x180,
                ..Default::default()
            },
        );
        for scen_id in [prop_scen, ctf_scen, koth_scen] {
            let is_flag = scen_id != prop_scen;
            data.scenery_defs.insert(
                scen_id,
                mandrake_tag::m3::M3SceneryTag {
                    flags: SCENERY_FLAG_RANDOM_FACING | 0x80 | if is_flag { 0x8 } else { 0 },
                    sound_or_core_tag: None,
                    object_tag: Some(obj_tag),
                    destroyed_projectile_group: None,
                    sequence_index: -1,
                    destroyed_sequence_index: -1,
                    intact_skmd: None,
                    destroyed_skmd: None,
                },
            );
        }
        data.scenery_netgame_flag.insert(ctf_scen, (5, 0));
        data.scenery_netgame_flag.insert(koth_scen, (9, 0));

        data.mesh.mesh.palettes.extend([
            synthetic_scenery_palette(prop_scen, -1, bc_mask),
            synthetic_scenery_palette(ctf_scen, 0, bc_mask),
            synthetic_scenery_palette(ctf_scen, -1, ctf_mask),
            synthetic_scenery_palette(ctf_scen, 0, ctf_mask),
            synthetic_scenery_palette(ctf_scen, 1, ctf_mask),
            synthetic_scenery_palette(ctf_scen, 2, ctf_mask),
            synthetic_scenery_palette(koth_scen, 0, ctf_mask),
        ]);
        data.mesh.mesh.markers.extend([
            synthetic_scenery_marker(0, 1, 2, 2),
            synthetic_scenery_marker(1, 2, 4, 2),
            synthetic_scenery_marker(2, 3, 6, 2),
            synthetic_scenery_marker(3, 4, 8, 2),
            synthetic_scenery_marker(4, 5, 10, 2),
            synthetic_scenery_marker(5, 6, 12, 2),
            synthetic_scenery_marker(6, 7, 14, 2),
        ]);

        let mut rng = M3Rng::with_recording(0x9999_1111, true);
        let res = set_up_map(&mut data, &mut rng);

        let sites: Vec<u32> = rng.log.iter().map(|d| d.site).collect();
        assert_eq!(sites, vec![SITE_SCENERY_FACING; 5]);

        let registered_teams: Vec<i16> =
            res.mp_state.flags.records.iter().map(|r| r.team).collect();
        assert_eq!(registered_teams, vec![-1, 0, 1]);

        let live_ids: Vec<i16> = res
            .objects
            .iter()
            .filter(|o| o.identifier != 0)
            .map(|o| o.identifier)
            .collect();
        assert_eq!(
            live_ids,
            vec![
                3i16.wrapping_add(0x20f5),
                4i16.wrapping_add(0x20f5),
                5i16.wrapping_add(0x20f5),
            ]
        );
        for kept_cx in [6usize, 8, 10] {
            assert_eq!(
                data.mesh.mesh.cells[2 * 32 + kept_cx].flags & 0x00ff,
                0x00ee
            );
        }
        for skipped_or_deleted_cx in [2usize, 4, 12, 14] {
            assert_eq!(
                data.mesh.mesh.cells[2 * 32 + skipped_or_deleted_cx].flags & 0x00ff,
                0
            );
        }
        assert!(res.datum_ids.verify_invariants(&res.objects).is_ok());
    }
}
