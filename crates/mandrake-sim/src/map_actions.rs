use mandrake_common::FourCC;
use mandrake_common::game_options;
use mandrake_tag::{MapActionParameter, MeshMapActions};

use crate::draw_site;
use crate::engine_move::{arctangent, distance2d, trig_tables};
use crate::engine_rng::{
    EngineRng, EngineWorld, MovementHeader, TagSource, Unmodelled, set_object_shape,
};

mod ambient;
mod effects;
mod goal;
mod group_actions;
mod invisible;
mod knot;
mod lock;
mod math;
mod orders;
mod platoon;
mod query_units;
mod scoring;
mod test_units;
mod unit_control;
mod visibility;

use ambient::*;
pub use ambient::{MeanderState, MeanderSubject, set_monster_movement_animation};
pub use invisible::{InvisibleEntry, InvisibleState};
pub use knot::KnotState;
pub use lock::LockState;
pub use test_units::{SubjectFacts, SubjectThresholds, TestUnitsState, devi_moved};
use unit_control::*;

pub const FLAG_INITIALLY_ACTIVE: u32 = 0x1;
pub const FLAG_NO_ACTIVATION_DELAY: u32 = 0x4;
pub const FLAG_NO_RESCHEDULE_DELAY: u32 = 0x8;
pub const FLAG_DELETE_ON_DEACTIVATION: u32 = 0x10;
pub const FLAG_ACTIVE: u32 = 0x20;
pub const FLAG_SUCCEEDED: u32 = 0x40;

const fn tag(s: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*s)
}

pub const TYPE_MONSTERS: i16 = 2;
pub const TYPE_ACTIONS: i16 = 3;
pub const TYPE_INTEGER: i16 = 5;
pub const TYPE_DISTANCE: i16 = 6;
pub const TYPE_POINT: i16 = 13;
pub const TYPE_POINT3D: i16 = 0x12;
pub const TYPE_MODEL_ANIMATION: i16 = 0x14;
pub const TYPE_TAG: i16 = 11;
pub const TYPE_FIXED: i16 = 8;
const TYPE_FLAG: i16 = 0;
const TAG_NAME: i16 = 7;
const TYPE_OBJECTS: i16 = 15;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MapAction {
    pub identifier: u16,
    pub kind: i16,
    pub tag: u32,
    pub flags: u32,
    pub delay: i32,
    pub delay_range: i32,
    pub time: i32,
    pub parameters: Vec<MapActionParameter>,
}

impl MapAction {
    pub fn tag_name(&self) -> String {
        if self.tag == u32::MAX {
            "----".into()
        } else {
            FourCC::new(self.tag.to_be_bytes()).to_string()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AmbientData {
    Chicken {
        timer: i32,
        home: (i32, i32),
    },
    Deer {
        flags: i32,
        timer: i32,
        home: (i32, i32),
        vitality: u16,
    },
    Soaring {
        timer: i32,
        animation_timer: i32,
    },
    Peasant {
        timer: i32,
        home: (i32, i32),
    },
    Bear {
        flags: i32,
        timer: i32,
        home: (i32, i32),
        vitality: u16,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MovementOrder {
    pub monster: usize,
    pub waypoints: Vec<(i32, i32)>,
    pub flags: u16,
    pub facing: u16,
    pub action: i16,
}

pub struct MapActionContext<'w, 'r, 's> {
    pub world: &'w mut EngineWorld,
    pub rng: &'r mut EngineRng<'s>,
    pub time: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TriggerRun {
    pub time: i32,
    pub action: usize,
    pub depth: usize,
    pub result: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PeasantRun {
    pub time: i32,
    pub identifier: i16,
    pub rng: u32,
    pub destination: (i32, i32),
    pub timer: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VisibleRun {
    pub time: i32,
    pub identifier: i16,
    pub monster: i32,
    pub object: i32,
    pub flags: u32,
    pub flags_8: u32,
    pub rng: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PastWaypointsRead {
    pub action: usize,
    pub k: i32,
    pub n: i32,
    pub a: (i32, i32),
    pub b: (i32, i32),
    pub steps: i32,
    pub block: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WaypointSave {
    pub action: usize,
    pub wpi: i32,
    pub interpolated: Option<(i32, i32)>,
}

thread_local! {
    pub static TRIGGER_LOG: std::cell::RefCell<Option<Vec<TriggerRun>>> =
        const { std::cell::RefCell::new(None) };
    pub static ACTION_LOG: std::cell::RefCell<Option<Vec<String>>> =
        const { std::cell::RefCell::new(None) };
    pub static VISIBLE_LOG: std::cell::RefCell<Option<Vec<VisibleRun>>> =
        const { std::cell::RefCell::new(None) };
    pub static PAST_WAYPOINTS_LOG: std::cell::RefCell<Option<Vec<PastWaypointsRead>>> =
        const { std::cell::RefCell::new(None) };
    pub static WAYPOINT_SAVE_LOG: std::cell::RefCell<Option<Vec<WaypointSave>>> =
        const { std::cell::RefCell::new(None) };
    pub static PEASANT_LOG: std::cell::RefCell<Option<Vec<PeasantRun>>> =
        const { std::cell::RefCell::new(None) };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PendingMonsterAction {
    pub monster: usize,
    pub identifier: i16,
    pub action: FourCC,
}

pub type AfterTrigger = fn(usize, &mut MapActionContext) -> Result<(), Unmodelled>;

/// Per-action state keyed by action index. Hash order is never read; the hasher only has to be
/// cheap (SipHash showed up in the V4's map-action pass).
pub(crate) type ActionMap<V> = std::collections::HashMap<
    usize,
    V,
    std::hash::BuildHasherDefault<crate::entities::UnitIdHasher>,
>;

#[derive(Debug, Clone, Default)]
pub struct MapActions {
    pub actions: Vec<MapAction>,
    pub started: bool,
    pub counter: u16,
    trigger_stack: Vec<usize>,
    glo: ActionMap<TestUnitsState>,
    meander_glo: ActionMap<MeanderState>,
    pub(crate) melee_glo: ActionMap<crate::map_attacks::MeleeState>,
    pub(crate) legion_glo: ActionMap<crate::legion_action::LegionState>,
    pub(crate) harass_glo: ActionMap<crate::harass_action::HarassState>,
    pub(crate) suicide_glo: ActionMap<crate::suicide_action::SuicideState>,
    pub(crate) follow_glo: ActionMap<crate::follow_action::FollowState>,
    pub(crate) assassin_glo: ActionMap<crate::assassin_action::AssassinState>,
    pub(crate) surround_cst: ActionMap<crate::surround_action::SurroundState>,
    pub(crate) invisible_glo: ActionMap<InvisibleState>,
    pub(crate) knot_glo: ActionMap<KnotState>,
    pub(crate) lock_sta: ActionMap<LockState>,
    pub sniffer: Option<Sniffer>,
    pub overhead_map_state: i16,
    pub triggers: std::collections::BTreeMap<String, u64>,
    pub skip_unimplemented: bool,
    pub skipped: Vec<(i32, usize, String)>,
    pub bridged: std::collections::HashMap<usize, Vec<u32>>,
    pub after_trigger: Option<AfterTrigger>,
    /// `index_of`'s answers by identifier (index + 1, 0 for none), built on first use in the
    /// order `position` scans, so the first match wins. Cleared wherever an action's identifier
    /// changes or an action is added (`forget_identifiers`); a hit is also checked against the
    /// action's identifier. Lookups follow links through it many times a tick.
    id_index: std::cell::RefCell<Vec<u16>>,
    /// Each action's own index followed by the actions its links reach, in the order `find` and
    /// `iterate` visit them (`links_from`); empty until first asked for. Cleared with
    /// `id_index` and whenever a `link` parameter is written (`forget_links`).
    link_order: std::cell::RefCell<Vec<Vec<u16>>>,
    pub sound_plays: Vec<SoundActionPlay>,
    pub camera_actions: Vec<crate::camera_actions::CameraAction>,
    pub local_group_actions: Vec<LocalGroupAction>,
    pub local_group_actions_total: u64,
    pub mission_advances: u32,
}

pub const LOCAL_GROUP_ACTIONS_KEPT: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalGroupAction {
    pub groups: Vec<i16>,
    pub on: bool,
    pub off: bool,
    pub opacity: Option<i32>,
}

pub const SOUND_PLAYS_KEPT: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SoundPlace {
    Flat,
    NearestVisible(Vec<usize>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SoundActionPlay {
    pub time: i32,
    pub action: usize,
    pub sound: u32,
    pub place: SoundPlace,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sniffer {
    pub case: i16,
    pub flags: u32,
    pub action: i16,
    pub delay: i32,
    pub range: i32,
    pub deadline: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SniffedCommand {
    General {
        command: i16,
    },
    Movement {
        flags: u16,
        formation: i16,
    },
    Target {
        flags: u16,
        units: Vec<u16>,
        targets: Vec<u16>,
    },
    Other(u8),
}

impl SniffedCommand {
    pub fn kind(&self) -> u8 {
        match self {
            Self::General { .. } => 2,
            Self::Movement { .. } => 3,
            Self::Target { .. } => 4,
            Self::Other(k) => *k,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InputAction {
    pub flags: [u32; 4],
    pub key: i16,
}

impl InputAction {
    pub fn flag(&self, f: u32) -> bool {
        self.flags
            .get((f >> 5) as usize)
            .is_some_and(|w| w & (1 << (f & 31)) != 0)
    }
}

pub const LOCAL_PROCS: [u32; 6] = [
    tag(b"soun"),
    tag(b"obmo"),
    tag(b"ambi"),
    tag(b"lpgr"),
    tag(b"fade"),
    tag(b"uind"),
];

pub const REGISTERED_MAP_ACTION_PROCS: [([u8; 4], i16, i16); 62] = [
    (*b"guar", 0, 0),
    (*b"grou", 0, 0),
    (*b"rout", 0, 0),
    (*b"spup", 0, 0),
    (*b"gene", 0, 0),
    (*b"move", 0, 0),
    (*b"atta", 0, 0),
    (*b"plat", 0, 0),
    (*b"plmo", 0, 0),
    (*b"plsc", 0, 0),
    (*b"squa", 0, 0),
    (*b"mung", 0, 0),
    (*b"endg", 0, 0),
    (*b"tuni", 0, 0),
    (*b"ctrl", 0, 0),
    (*b"wand", 0, 0),
    (*b"acli", 0, 0),
    (*b"surr", 0, 0),
    (*b"look", 0, 0),
    (*b"part", 0, 0),
    (*b"snif", 0, 0),
    (*b"goal", 0, 0),
    (*b"plan", 0, 0),
    (*b"ngty", 0, 0),
    (*b"pick", 0, 0),
    (*b"lead", 0, 0),
    (*b"obco", 0, 0),
    (*b"legi", 0, 0),
    (*b"geom", 0, 0),
    (*b"moef", 0, 0),
    (*b"knot", 0, 0),
    (*b"lock", 0, 0),
    (*b"foll", 0, 0),
    (*b"mece", 0, 0),
    (*b"sham", 0, 0),
    (*b"suic", 0, 0),
    (*b"mele", 0, 0),
    (*b"girl", 0, 0),
    (*b"assa", 0, 0),
    (*b"invi", 0, 0),
    (*b"mean", 0, 0),
    (*b"ligh", 0, 0),
    (*b"dela", 0, 0),
    (*b"moma", 0, 0),
    (*b"anim", 0, 0),
    (*b"miss", 0, 0),
    (*b"plyc", 0, 0),
    (*b"math", 0x640, 0),
    (*b"quni", 0x6b8, 0),
    (*b"scor", 0x6b8, 0),
    (*b"end2", 0x6b8, 0),
    (*b"soun", 0, 1),
    (*b"obmo", 0, 1),
    (*b"ambi", 0, 1),
    (*b"lpgr", 0, 1),
    (*b"fade", 0x640, 1),
    (*b"uind", 0x6b8, 1),
    (*b"chic", 0, 0),
    (*b"deer", 0, 0),
    (*b"soar", 0, 0),
    (*b"peas", 0, 0),
    (*b"bear", 0x6b8, 0),
];

pub fn registered_map_action_proc(kind: u32, gameplay_version: i32) -> Option<(i16, i16)> {
    REGISTERED_MAP_ACTION_PROCS
        .iter()
        .find(|(t, _, _)| u32::from_be_bytes(*t) == kind)
        .filter(|(_, min, _)| i32::from(*min) < gameplay_version)
        .map(|&(_, min, flags)| (min, flags))
}

pub fn sound_action_result() -> u32 {
    2
}

pub const BRIDGED_SITE: u32 = 0xffff_fffe;

const ITER_NO_LINKS: u32 = 1;
const ITER_EMPTY: u32 = 2;
const ITER_NOT_SINGLE: u32 = 4;

type ParamRef = (usize, usize);
type Leg = ((i32, i32), (i32, i32));

impl MapActions {
    pub fn from_mesh(mesh: &MeshMapActions) -> Self {
        Self {
            actions: mesh
                .actions
                .iter()
                .map(|r| MapAction {
                    identifier: r.identifier,
                    kind: r.kind,
                    tag: r.tag,
                    flags: r.flags,
                    delay: r.delay,
                    delay_range: r.delay_range,
                    time: r.time,
                    parameters: r.parameters.clone(),
                })
                .collect(),
            counter: 0x8000u16
                .wrapping_add(mesh.actions.len() as u16)
                .max(0x8000),
            ..Self::default()
        }
    }

    pub fn add_monster_action(&mut self, action: FourCC, monster: i16) -> usize {
        let identifier = if self.counter == 0 {
            0x8000
        } else {
            self.counter
        };
        self.counter = match identifier.wrapping_add(1) {
            0 => 0x8000,
            n => n,
        };
        let record = MapAction {
            identifier,
            kind: 2,
            tag: u32::from_be_bytes(action.0),
            flags: FLAG_INITIALLY_ACTIVE,
            delay: 0,
            delay_range: 0,
            time: 0,
            parameters: vec![MapActionParameter {
                kind: TYPE_MONSTERS,
                count: 1,
                name: FourCC::new(*b"subj"),
                values: vec![i32::from(monster)],
            }],
        };
        match self.actions.iter().position(|a| a.identifier == 0) {
            Some(slot) => {
                self.forget_structures(slot);
                self.actions[slot] = record;
                self.forget_identifiers();
                slot
            }
            None => {
                self.actions.push(record);
                self.forget_identifiers();
                self.actions.len() - 1
            }
        }
    }

    pub(crate) fn delete_slot(&mut self, slot: usize) {
        if let Some(action) = self.actions.get_mut(slot) {
            action.identifier = 0;
        }
        self.forget_structures(slot);
        self.forget_identifiers();
    }

    pub(crate) fn drain_pending_deletions(&mut self, pending: &mut Vec<usize>) {
        for slot in pending.drain(..) {
            self.delete_slot(slot);
        }
    }

    fn forget_structures(&mut self, slot: usize) {
        self.glo.remove(&slot);
        self.meander_glo.remove(&slot);
        self.melee_glo.remove(&slot);
        self.legion_glo.remove(&slot);
        self.harass_glo.remove(&slot);
        self.suicide_glo.remove(&slot);
        self.follow_glo.remove(&slot);
        self.assassin_glo.remove(&slot);
        self.surround_cst.remove(&slot);
        self.invisible_glo.remove(&slot);
        self.knot_glo.remove(&slot);
        self.lock_sta.remove(&slot);
    }

    pub fn adopt_monster_actions(&mut self, ctx: &mut MapActionContext) -> Result<(), Unmodelled> {
        if ctx.world.pending_map_actions.is_empty() {
            return Ok(());
        }
        for p in std::mem::take(&mut ctx.world.pending_map_actions) {
            let slot = self.add_monster_action(p.action, p.identifier);
            ctx.world.monster_map_actions.insert(p.monster, slot);
            if self.started
                && ctx.world.formation_globals.gameplay_version > game_options::GAMEPLAY_1_7_2
            {
                self.activate(Some(slot), ctx)?;
            }
        }
        Ok(())
    }

    pub fn index_of(&self, identifier: i32) -> Option<usize> {
        let id = identifier as u16;
        if id == 0 {
            return None;
        }
        if self.actions.len() < usize::from(u16::MAX) {
            let mut table = self.id_index.borrow_mut();
            if table.is_empty() {
                let top = self.actions.iter().map(|a| a.identifier).max().unwrap_or(0);
                table.resize(usize::from(top) + 1, 0);
                for (k, a) in self.actions.iter().enumerate() {
                    let slot = &mut table[usize::from(a.identifier)];
                    if a.identifier != 0 && *slot == 0 {
                        *slot = k as u16 + 1;
                    }
                }
            }
            let at = table.get(usize::from(id)).copied().unwrap_or(0);
            if at == 0 {
                return None;
            }
            let k = usize::from(at - 1);
            if self.actions.get(k).is_some_and(|a| a.identifier == id) {
                return Some(k);
            }
            table.clear();
        }
        self.actions.iter().position(|a| a.identifier == id)
    }

    /// Call after changing an action's identifier or adding an action.
    pub fn forget_identifiers(&mut self) {
        self.id_index.get_mut().clear();
        self.link_order.get_mut().clear();
    }

    /// Call after writing a parameter that is, or was, a link (kind 3, `link`).
    pub fn forget_links(&mut self) {
        self.link_order.get_mut().clear();
    }

    pub(crate) fn is_link(param: &MapActionParameter) -> bool {
        param.kind == 3 && param.name.0 == *b"link"
    }

    /// The actions `find` and `iterate` search from `action`, in their order: `action`, then each
    /// link's target in turn, skipping targets already searched (but not ones only queued), at
    /// most 64 in all. Copied into `out`; returns how many.
    fn links_from(&self, action: usize, out: &mut [usize; 64]) -> usize {
        let cacheable = self.actions.len() < usize::from(u16::MAX);
        if cacheable {
            let cache = self.link_order.borrow();
            if let Some(order) = cache.get(action).filter(|o| !o.is_empty()) {
                for (o, &a) in out.iter_mut().zip(order) {
                    *o = usize::from(a);
                }
                return order.len();
            }
        }
        out[0] = action;
        let mut len = 1usize;
        let mut cur = 0usize;
        while cur < len {
            let a = out[cur];
            for param in &self.actions[a].parameters {
                if !Self::is_link(param) || param.count <= 0 {
                    continue;
                }
                for &id in &param.values {
                    let Some(ai) = self.index_of(id) else {
                        continue;
                    };
                    if cur > 0 && out[..cur].contains(&ai) {
                        continue;
                    }
                    if len < 64 {
                        out[len] = ai;
                        len += 1;
                    }
                }
            }
            cur += 1;
        }
        if cacheable {
            let mut cache = self.link_order.borrow_mut();
            if cache.len() != self.actions.len() {
                cache.clear();
                cache.resize(self.actions.len(), Vec::new());
            }
            cache[action] = out[..len].iter().map(|&a| a as u16).collect();
        }
        len
    }

    fn iterate(
        &self,
        action: usize,
        flags: u32,
        name: Option<u32>,
        kind: Option<i16>,
    ) -> Vec<ParamRef> {
        let mut out = Vec::new();
        let mut stack = [0usize; 64];
        let no_links = flags & ITER_NO_LINKS != 0;
        let len = if no_links {
            stack[0] = action;
            1
        } else {
            self.links_from(action, &mut stack)
        };
        for &a in &stack[..len] {
            for (p, param) in self.actions[a].parameters.iter().enumerate() {
                if !no_links && Self::is_link(param) {
                    continue;
                }
                if kind.is_some_and(|k| k != param.kind) {
                    continue;
                }
                if name.is_some_and(|n| n != u32::from_be_bytes(param.name.0)) {
                    continue;
                }
                if param.count <= 0 {
                    if flags & ITER_EMPTY == 0 {
                        continue;
                    }
                } else if param.count == 1 && flags & ITER_NOT_SINGLE != 0 {
                    continue;
                }
                out.push((a, p));
            }
        }
        out
    }

    fn param(&self, r: ParamRef) -> &MapActionParameter {
        &self.actions[r.0].parameters[r.1]
    }

    pub fn find(
        &self,
        action: usize,
        flags: u32,
        name: &[u8; 4],
        kind: Option<i16>,
    ) -> Option<&MapActionParameter> {
        let want_name = tag(name).to_be_bytes();
        let no_links = flags & ITER_NO_LINKS != 0;
        let allow_empty = flags & 2 != 0;
        let not_single = flags & 4 != 0;
        // The name is tested first: it rejects nearly every parameter.
        let scan = |a: usize| {
            self.actions[a].parameters.iter().find(|param| {
                param.name.0 == want_name
                    && !(!no_links && Self::is_link(param))
                    && kind.is_none_or(|k| k == param.kind)
                    && match (allow_empty, not_single) {
                        (true, true) => param.count != 1,
                        (true, false) => true,
                        (false, true) => param.count > 1,
                        (false, false) => param.count > 0,
                    }
            })
        };
        if no_links {
            return scan(action);
        }
        // Walk the cached link order in place; fill the cache first if it has no entry.
        {
            let cache = self.link_order.borrow();
            if let Some(order) = cache.get(action).filter(|o| !o.is_empty()) {
                return order.iter().find_map(|&a| scan(usize::from(a)));
            }
        }
        let mut stack = [0usize; 64];
        let len = self.links_from(action, &mut stack);
        stack[..len].iter().find_map(|&a| scan(a))
    }

    pub fn has(&self, action: usize, name: &[u8; 4]) -> bool {
        self.find(action, 2, name, None).is_some()
    }

    pub fn indexed(&self, action: usize, name: &[u8; 4], kind: i16, index: usize) -> Option<i32> {
        let p = self.find(action, 0, name, Some(kind))?;
        (index < p.count as usize).then(|| p.values[index])
    }

    pub fn indexed_point3d(&self, action: usize, name: &[u8; 4], index: usize) -> Option<[i32; 3]> {
        let p = self.find(action, 0, name, Some(TYPE_POINT3D))?;
        (index < p.count as usize).then(|| {
            let v = &p.values[3 * index..3 * index + 3];
            [v[0], v[1], v[2]]
        })
    }

    pub fn indexed_point(&self, action: usize, name: &[u8; 4], index: usize) -> Option<(i32, i32)> {
        let p = self.find(action, 0, name, Some(TYPE_POINT))?;
        (index < p.count as usize).then(|| (p.values[2 * index], p.values[2 * index + 1]))
    }

    pub fn combined(&self, action: usize, name: &[u8; 4], kind: i16, max: usize) -> Vec<i32> {
        let mut out = Vec::new();
        let mut stack = [0usize; 64];
        let len = self.links_from(action, &mut stack);
        let matches = |p: &&MapActionParameter| {
            p.name.0 == *name && p.kind == kind && p.count > 0 && !Self::is_link(p)
        };
        let per = MapActionParameter::scalars_per_element(kind);
        for p in stack[..len]
            .iter()
            .flat_map(|&a| self.actions[a].parameters.iter().filter(matches))
        {
            if per == 1 {
                let room = max.saturating_sub(out.len());
                out.extend_from_slice(&p.values[..p.values.len().min(room)]);
                continue;
            }
            for chunk in p.values.chunks(per) {
                if out.len() / per >= max {
                    return out;
                }
                out.extend_from_slice(chunk);
            }
        }
        out
    }

    fn own_lists(&self, action: usize, names: &[&[u8; 4]]) -> Vec<(u32, Vec<i32>)> {
        self.actions[action]
            .parameters
            .iter()
            .filter(|p| names.iter().any(|n| tag(n) == u32::from_be_bytes(p.name.0)))
            .filter(|p| p.count > 0)
            .map(|p| {
                (
                    u32::from_be_bytes(p.name.0),
                    p.values.iter().take(0x1e).copied().collect(),
                )
            })
            .collect()
    }

    fn log_action(&self, kind: char, i: usize, time: i32) {
        ACTION_LOG.with(|l| {
            if let Some(v) = l.borrow_mut().as_mut() {
                let a = &self.actions[i];
                v.push(format!(
                    "{time} {kind} #{i}/{}/{}",
                    a.identifier,
                    a.tag_name()
                ));
            }
        });
    }

    const MAX_ACTION_DEPTH: usize = 64;

    fn run_lists(
        &mut self,
        i: usize,
        activate: &[u8; 4],
        deactivate: &[u8; 4],
        ctx: &mut MapActionContext,
        depth: usize,
    ) -> Result<(), Unmodelled> {
        if depth >= Self::MAX_ACTION_DEPTH {
            return Ok(());
        }
        let deact = tag(deactivate);
        for (name, ids) in self.own_lists(i, &[activate, deactivate]) {
            for id in ids {
                let j = self.index_of(id);
                if name == deact {
                    self.deactivate_depth(j, ctx, depth + 1)?;
                } else {
                    self.activate_depth(j, ctx, depth + 1)?;
                }
            }
        }
        Ok(())
    }

    pub fn activate(
        &mut self,
        i: Option<usize>,
        ctx: &mut MapActionContext,
    ) -> Result<(), Unmodelled> {
        self.activate_depth(i, ctx, 0)
    }

    fn activate_depth(
        &mut self,
        i: Option<usize>,
        ctx: &mut MapActionContext,
        depth: usize,
    ) -> Result<(), Unmodelled> {
        if depth >= Self::MAX_ACTION_DEPTH {
            return Ok(());
        }
        let Some(i) = i else { return Ok(()) };
        self.log_action('A', i, ctx.time);
        let f = self.actions[i].flags;
        if f & FLAG_ACTIVE != 0 || f & 0x82 == 0x82 {
            return Ok(());
        }
        self.run_lists(i, b"acoa", b"deoa", ctx, depth)?;
        let a = &mut self.actions[i];
        a.flags |= 0x1a0;
        a.time = ctx.time;
        if a.flags & FLAG_NO_ACTIVATION_DELAY == 0 {
            a.time +=
                a.delay + delay_draw(a.delay_range, draw_site::MAP_ACTION_ACTIVATE_DELAY, ctx.rng);
        }
        Ok(())
    }

    pub fn deactivate(
        &mut self,
        i: Option<usize>,
        ctx: &mut MapActionContext,
    ) -> Result<(), Unmodelled> {
        self.deactivate_depth(i, ctx, 0)
    }

    fn deactivate_depth(
        &mut self,
        i: Option<usize>,
        ctx: &mut MapActionContext,
        depth: usize,
    ) -> Result<(), Unmodelled> {
        if depth >= Self::MAX_ACTION_DEPTH {
            return Ok(());
        }
        let Some(i) = i else { return Ok(()) };
        self.log_action('D', i, ctx.time);
        if self.actions[i].flags & FLAG_ACTIVE == 0 {
            return Ok(());
        }
        self.run_lists(i, b"acod", b"deod", ctx, depth)?;
        let a = &mut self.actions[i];
        a.flags &= !FLAG_ACTIVE;
        if a.flags & FLAG_DELETE_ON_DEACTIVATION != 0 {
            a.identifier = 0;
            self.forget_identifiers();
        }
        Ok(())
    }

    pub(crate) fn succeed(
        &mut self,
        i: usize,
        ctx: &mut MapActionContext,
    ) -> Result<(), Unmodelled> {
        self.actions[i].flags |= FLAG_SUCCEEDED;
        self.run_lists(i, b"acos", b"deos", ctx, 0)?;
        if self.actions[i].kind == 2 {
            self.deactivate_depth(Some(i), ctx, 1)?;
        }
        Ok(())
    }

    pub(crate) fn error(&mut self, i: usize, ctx: &mut MapActionContext) -> Result<(), Unmodelled> {
        self.run_lists(i, b"acer", b"deer", ctx, 0)
    }

    fn fail(&mut self, i: usize, ctx: &mut MapActionContext) -> Result<(), Unmodelled> {
        self.actions[i].flags &= !FLAG_SUCCEEDED;
        self.run_lists(i, b"acof", b"deof", ctx, 0)
    }

    pub fn trigger(&mut self, i: usize, ctx: &mut MapActionContext) -> Result<u32, Unmodelled> {
        let depth = self.trigger_stack.len();
        let r = if depth > 3 || self.trigger_stack.contains(&i) {
            Ok(0)
        } else {
            self.trigger_stack.push(i);
            let r = self.trigger_inner(i, ctx);
            self.trigger_stack.pop();
            r
        };
        if let Ok(result) = r {
            TRIGGER_LOG.with(|l| {
                if let Some(v) = l.borrow_mut().as_mut() {
                    v.push(TriggerRun {
                        time: ctx.time,
                        action: i,
                        depth,
                        result,
                    });
                }
            });
        }
        r
    }

    fn trigger_inner(&mut self, i: usize, ctx: &mut MapActionContext) -> Result<u32, Unmodelled> {
        let mut refused: Option<(bool, bool)> = None;
        for (name, ids) in self.own_lists(i, &[b"inhi", b"prer"]) {
            let any_succeeded = ids
                .iter()
                .filter_map(|&id| self.index_of(id))
                .any(|j| self.actions[j].flags & FLAG_SUCCEEDED != 0);
            if name == tag(b"prer") && !any_succeeded {
                refused = Some((true, false));
                break;
            }
            if name == tag(b"inhi") && any_succeeded {
                refused = Some((false, true));
                break;
            }
        }
        if let Some((missing, inhibited)) = refused {
            for (name, ids) in self.own_lists(i, &[b"acin", b"acmp"]) {
                if (name == tag(b"acmp") && missing) || (name == tag(b"acin") && inhibited) {
                    for id in ids {
                        let j = self.index_of(id);
                        self.activate(j, ctx)?;
                    }
                }
            }
            return Ok(0);
        }
        for (name, ids) in self.own_lists(i, &[b"acot", b"trsi", b"acoe"]) {
            for id in ids {
                let j = self.index_of(id);
                if name == tag(b"trsi") {
                    if let Some(j) = j {
                        self.trigger(j, ctx)?;
                    }
                } else {
                    self.activate(j, ctx)?;
                }
            }
        }
        let a = &self.actions[i];
        if a.tag == u32::MAX {
            return Ok(1);
        }
        let tag_bytes = a.tag.to_be_bytes();
        if let Ok(s) = std::str::from_utf8(&tag_bytes)
            && let Some(count) = self.triggers.get_mut(s)
        {
            *count += 1;
        } else {
            *self.triggers.entry(a.tag_name()).or_insert(0) += 1;
        }
        let Some((_, proc_flags)) =
            registered_map_action_proc(a.tag, ctx.world.formation_globals.gameplay_version)
        else {
            return Ok(1);
        };
        let local_list = proc_flags & 1 != 0
            && ctx.world.formation_globals.gameplay_version > game_options::GAMEPLAY_1_7_2
            && (self.find(i, 0, b"plyr", Some(TYPE_INTEGER)).is_some()
                || self.find(i, 0, b"team", Some(TYPE_INTEGER)).is_some());
        let result = match self.run_proc(i, ctx) {
            Ok(_) if local_list => 1,
            Ok(r) => r,
            Err(e) if self.bridged.contains_key(&i) => {
                let name = self.actions[i].tag_name();
                let counts = self.bridged.get_mut(&i).unwrap();
                let n = if counts.is_empty() {
                    0
                } else {
                    counts.remove(0)
                };
                for _ in 0..n {
                    ctx.rng.draw(BRIDGED_SITE);
                }
                self.skipped
                    .push((ctx.time, i, format!("{name} (bridged {n}: {e})")));
                0
            }
            Err(_) if self.skip_unimplemented => {
                let name = self.actions[i].tag_name();
                self.skipped.push((ctx.time, i, name));
                0
            }
            Err(e) => return Err(e),
        };
        self.actions[i].flags &= !0x140;
        Ok(result | 1)
    }

    fn run_proc(&mut self, i: usize, ctx: &mut MapActionContext) -> Result<u32, Unmodelled> {
        match &self.actions[i].tag.to_be_bytes() {
            b"chic" => self.ambient(i, ctx, Ambient::Chicken),
            b"deer" => self.ambient(i, ctx, Ambient::Deer),
            b"soar" => self.ambient(i, ctx, Ambient::Soaring),
            b"peas" => self.ambient(i, ctx, Ambient::Peasant),
            b"bear" => self.ambient(i, ctx, Ambient::Bear),
            b"grou" => self.group_action(i, ctx),
            b"guar" => self.guard_group_action(i, ctx),
            b"spup" => self.split_up_group_action(i, ctx),
            b"invi" => self.invisible_action(i, ctx),
            b"knot" => self.world_knot_action(i, ctx),
            b"lock" => self.lock_action(i, ctx),
            b"acli" => self.action_list(i, ctx),
            b"wand" => self.wander(i, ctx),
            b"tuni" => self.test_units(i, ctx),
            b"gene" => self.general_command(i, ctx),
            b"ctrl" => self.unit_control(i, ctx),
            b"plat" => self.platoon(i, ctx),
            b"squa" => self.squad(i, ctx),
            b"lead" => self.lead(i, ctx),
            b"move" => self.movement_command(i, ctx),
            b"pick" => self.pick_up_object(i, ctx),
            b"rout" => self.rout_action(i, ctx),
            b"surr" => self.surround_action(i, ctx),
            b"look" => self.look_action(i, ctx),
            b"foll" => self.follow_action(i, ctx),
            b"assa" => self.assassin_action(i, ctx),
            b"sham" => self.shaman_action(i, ctx),
            b"obco" => self.object_control_action(i, ctx),
            b"legi" => self.legion_action(i, ctx),
            b"girl" => self.harass_action(i, ctx),
            b"suic" => self.suicide_action(i, ctx),
            b"plmo" | b"plsc" => self.platoon_movement(i, ctx),
            b"mece" => self.mesh_cell(i, ctx),
            b"moma" => self.move_marker_action(i, ctx),
            b"dela" => self.delay_action(i, ctx),
            b"plyc" => self.player_count_action(i, ctx),
            b"plan" => self.netgame_time_action(i, ctx),
            b"ligh" => self.lightning_action(i, ctx),
            b"soun" => {
                self.sound_action(i, ctx);
                Ok(sound_action_result())
            }
            b"lpgr" => {
                self.local_group_action(i, ctx);
                Ok(2)
            }
            b"ambi" => Ok(0),
            b"uind" => Ok(0),
            b"fade" => Ok(self.fade_action(i, ctx)),
            b"goal" => self.goal_action(i, ctx),
            b"scor" => self.custom_scoring_action(i, ctx),
            b"quni" => self.query_units_action(i, ctx),
            b"math" => self.math_action(i),
            b"ngty" => self.game_type_action(i, ctx),
            b"snif" => self.sniffer_action(i, ctx),
            b"atta" => self.attack_command(i, ctx),
            b"obmo" => self.observer_movement(i, ctx),
            b"part" => Ok(self.particle_system_action(i, ctx)),
            b"geom" => self.geometry_filter(i, ctx),
            b"mung" => self.munger(i, ctx),
            b"mean" => self.meander(i, ctx),
            b"mele" => self.melee(i, ctx),
            b"miss" => {
                if self.flag(i, b"adva") {
                    self.mission_advances += 1;
                }
                Ok(2)
            }
            b"endg" => self.endgame_action(i, ctx),
            b"end2" => self.custom_endgame_action(i, ctx),
            b"moef" => self.model_effect(i, ctx),
            b"anim" => {
                let mut animations = std::mem::take(&mut ctx.world.model_animations);
                let r = self.model_animation(i, ctx, &mut animations);
                ctx.world.model_animations = animations;
                r
            }
            _ => Err(Unmodelled::new(
                draw_site::MAP_ACTION_PROC_NOT_IMPLEMENTED,
                format!(
                    "map action {} (#{i}, '{}'): proc not implemented",
                    self.actions[i].identifier,
                    self.actions[i].tag_name()
                ),
            )),
        }
    }

    pub fn update(&mut self, ctx: &mut MapActionContext) -> Result<(), Unmodelled> {
        if ctx.time & 0x1f != 0 {
            return Ok(());
        }
        self.drain_pending_deletions(&mut ctx.world.pending_deleted_map_actions);
        self.adopt_monster_actions(ctx)?;
        if !self.started {
            for i in 0..self.actions.len() {
                if self.actions[i].identifier != 0
                    && self.actions[i].flags & FLAG_INITIALLY_ACTIVE != 0
                {
                    self.activate(Some(i), ctx)?;
                }
            }
            self.started = true;
        }
        ctx.world.spatial_groups = crate::spatial_groups::build_spatial_groups(ctx.world);
        crate::map_attacks::reset_attack_ai(ctx.world);
        if ctx.world.mode == 3 {
            return Err(Unmodelled::new(
                draw_site::MAP_ACTIONS_GAME_MODE_3,
                "update_map_actions in game mode 3 (attack_with_all_monster_indexes)",
            ));
        }
        let mut i = 0;
        while i < self.actions.len() {
            let a = &self.actions[i];
            if a.identifier == 0 || a.flags & FLAG_ACTIVE == 0 || ctx.time < a.time {
                i += 1;
                continue;
            }
            let r = self.trigger(i, ctx)?;
            if let Some(f) = self.after_trigger {
                f(i, ctx)?;
            }
            self.drain_pending_deletions(&mut ctx.world.pending_deleted_map_actions);
            self.adopt_monster_actions(ctx)?;
            ACTION_LOG.with(|l| {
                if let Some(v) = l.borrow_mut().as_mut() {
                    let a = &self.actions[i];
                    v.push(format!(
                        "{} P #{i}/{}/{} kind={} flags={:#x} time={} result={r:#x} rng={}",
                        ctx.time,
                        a.identifier,
                        a.tag_name(),
                        a.kind,
                        a.flags,
                        a.time,
                        ctx.rng.rng.state
                    ));
                }
            });
            if r & 1 != 0 {
                if r & 2 != 0 {
                    self.succeed(i, ctx)?;
                } else {
                    self.fail(i, ctx)?;
                }
            }
            let a = &self.actions[i];
            let deactivate = if r & 4 != 0 {
                true
            } else {
                match a.kind {
                    1 => r & 1 != 0,
                    2 => r & 3 == 3,
                    3 => false,
                    4 => r & 3 == 1,
                    _ => true,
                }
            };
            if deactivate {
                if a.identifier != 0 {
                    self.deactivate(Some(i), ctx)?;
                }
            } else if a.identifier != 0 {
                let a = &mut self.actions[i];
                a.time = ctx.time;
                if a.flags & FLAG_NO_RESCHEDULE_DELAY == 0 {
                    a.time += a.delay
                        + delay_draw(a.delay_range, draw_site::MAP_ACTION_UPDATE_DELAY, ctx.rng);
                }
            }
            i += 1;
        }
        self.drain_pending_deletions(&mut ctx.world.pending_deleted_map_actions);
        crate::map_attacks::update_attack_ai(ctx.world)
    }
}

fn delay_draw(range: i32, site: u32, rng: &mut EngineRng) -> i32 {
    if range > 0 {
        (i32::from(rng.draw(site)) * range) >> 16
    } else {
        0
    }
}

fn cell_window(d: i32, k: i32, size: i32) -> (i32, i32) {
    let lo = if d > k - 1 {
        if d - (k - 1) <= size { d - k } else { size - 1 }
    } else {
        0
    };
    let hi = if d < -k {
        0
    } else if d + (k - 1) < size - 1 {
        d + k
    } else {
        size - 1
    };
    (lo, hi)
}

fn polar(base: (i32, i32), angle: u16, d: i32) -> (i32, i32) {
    let t = trig_tables();
    let i = ((u32::from(angle) + 0x20) & 0xffff) as usize >> 6;
    (
        base.0 + ((i32::from(t.cosine[i]) * d) >> 14),
        base.1 + ((i32::from(t.sine[i]) * d) >> 14),
    )
}

fn closest_point_on_circle(c: (i32, i32), r: i32, p: (i32, i32)) -> (i32, i32) {
    let (dx, dy) = (p.0.wrapping_sub(c.0), p.1.wrapping_sub(c.1));
    let d2 = dx.wrapping_mul(dx).wrapping_add(dy.wrapping_mul(dy)) as u32;
    let len = crate::projectiles::isqrt(d2);
    if len == 0 {
        return p;
    }
    (
        dx.wrapping_mul(r) / len + c.0,
        dy.wrapping_mul(r) / len + c.1,
    )
}

fn rotate_point2d(p: (i32, i32), c: (i32, i32), angle: u16) -> (i32, i32) {
    let t = trig_tables();
    let k = (angle.wrapping_add(0x20) >> 6) as usize;
    let (co, si) = (i32::from(t.cosine[k]), i32::from(t.sine[k]));
    let (dx, dy) = (p.0 - c.0, p.1 - c.1);
    (
        ((co * dx + si * dy) >> 14) + c.0,
        ((dy * co - dx * si) >> 14) + c.1,
    )
}

fn clamp_world(v: i32, cells: i32) -> i32 {
    if v < 0 {
        0
    } else if v >= cells << 9 {
        (cells << 9) - 1
    } else {
        v
    }
}

pub fn point_in_polygon(p: (i32, i32), v: &[(i32, i32)], closed: bool) -> bool {
    let n = v.len();
    let m = if closed { n + 1 } else { n };
    let fits = |d: i32| (d.wrapping_add(0x7fff) as u32) <= 0xfffd;
    for k in 1..m {
        let a = v[k - 1];
        let b = if k == n { v[0] } else { v[k] };
        let (mut px, mut py) = (p.0.wrapping_sub(a.0), p.1.wrapping_sub(a.1));
        if !fits(py) || !fits(px) {
            px >>= 9;
            py >>= 9;
        }
        let (mut ex, mut ey) = (b.0.wrapping_sub(a.0), b.1.wrapping_sub(a.1));
        if !fits(ey) || !fits(ex) {
            ex >>= 9;
            ey >>= 9;
        }
        if ey.wrapping_mul(px).wrapping_sub(ex.wrapping_mul(py)) < 0 {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod action_list_tests;
#[cfg(test)]
mod clos_tests;
#[cfg(test)]
mod end_game_tests;
#[cfg(test)]
mod fade_tests;
#[cfg(test)]
mod meander_tests;
#[cfg(test)]
mod past_waypoints_tests;
#[cfg(test)]
mod tuni_ctrl_param_tests;
#[cfg(test)]
mod unit_control_tests;
