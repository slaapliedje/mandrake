use super::*;
use crate::map_attacks::{AttackConfig, attack_with_monster_indexes};

const MAX_DELETED_CHILDREN: usize = 30;
const GUARD_BAND_LIMIT: i32 = 0x1fff;

impl MapActions {
    pub(crate) fn new_map_action(&mut self) -> usize {
        let identifier = if self.counter == 0 {
            0x8000
        } else {
            self.counter
        };
        self.counter = match identifier.wrapping_add(1) {
            0 => 0x8000,
            next => next,
        };
        let record = MapAction {
            identifier,
            kind: 0,
            tag: u32::MAX,
            flags: 0,
            delay: 0,
            delay_range: 0,
            time: 0,
            parameters: Vec::new(),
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

    pub(crate) fn delete_map_action(&mut self, index: usize) {
        if let Some(action) = self.actions.get_mut(index) {
            action.identifier = 0;
            action.parameters.clear();
        }
        self.forget_structures(index);
        self.forget_identifiers();
    }

    pub(super) fn group_action(
        &mut self,
        i: usize,
        ctx: &mut MapActionContext,
    ) -> Result<u32, Unmodelled> {
        self.set_param(i, b"subs", TYPE_INTEGER, vec![0]);
        let Some(states) = self
            .find(i, 0, b"stat", Some(TYPE_ACTIONS))
            .map(|p| p.values.clone())
        else {
            return Ok(0);
        };
        for id in states {
            if self.indexed(i, b"subs", TYPE_INTEGER, 0) != Some(0) {
                break;
            }
            let Some(target) = self.index_of(id) else {
                continue;
            };
            let owner_id = self.id_of(i);
            self.set_param(target, b"owgr", TYPE_ACTIONS, vec![owner_id]);
            self.trigger(target, ctx)?;
        }
        Ok(0)
    }

    pub(crate) fn set_group_action_state(&mut self, group: usize, states: &[i32]) {
        if self.actions[group].tag != tag(b"grou") {
            return;
        }
        for &id in states {
            if let Some(target) = self.index_of(id) {
                self.set_param(target, b"subs", TYPE_INTEGER, vec![-1]);
            }
        }
        self.set_param(group, b"stat", TYPE_ACTIONS, states.to_vec());
        self.set_param(group, b"subs", TYPE_INTEGER, vec![-1]);
    }

    pub(super) fn guard_group_action(
        &mut self,
        i: usize,
        ctx: &mut MapActionContext,
    ) -> Result<u32, Unmodelled> {
        let Some(owner) = self
            .indexed(i, b"owgr", TYPE_ACTIONS, 0)
            .and_then(|id| self.index_of(id))
        else {
            return Ok(0);
        };
        let Some(point) = self.indexed_point(i, b"poin", 0) else {
            return Ok(0);
        };
        let max_subjects = if ctx.world.formation_globals.gameplay_version >= 0x515 {
            0x7e
        } else {
            0x1e
        };
        let subject_ids = self.combined(owner, b"subj", TYPE_MONSTERS, max_subjects);
        let monsters: Vec<usize> = subject_ids
            .iter()
            .copied()
            .filter_map(ctx.world.monster_index_finder())
            .collect();
        let old_subs = self.indexed(i, b"subs", TYPE_INTEGER, 0).unwrap_or(-1);

        if monsters.is_empty() {
            if old_subs != 0
                && !subject_ids.is_empty()
                && let Some(reset) = self
                    .indexed(i, b"rese", TYPE_ACTIONS, 0)
                    .and_then(|id| self.index_of(id))
            {
                self.trigger(reset, ctx)?;
            }
            return Ok(0);
        }

        let engaged = self.test_guard_radius(i, monsters[0], point, old_subs == 1, ctx);
        let mut state = i32::from(engaged);

        if state == 0 {
            if old_subs == 0 {
                return Ok(0);
            }
            if subject_ids.len() != monsters.len()
                && let Some(reset) = self
                    .indexed(i, b"rese", TYPE_ACTIONS, 0)
                    .and_then(|id| self.index_of(id))
            {
                self.trigger(reset, ctx)?;
                return Ok(0);
            }
        }

        let acti = self
            .find(i, 0, b"acti", Some(TYPE_ACTIONS))
            .filter(|p| p.count == 2)
            .map(|p| [p.values[0], p.values[1]]);

        if let Some(acti) = acti {
            let mut target = self.index_of(acti[state as usize]);
            if state == 1
                && let Some(inhi) = self.find(i, 0, b"inhi", Some(TYPE_ACTIONS))
                && inhi.values.iter().any(|&id| {
                    self.index_of(id)
                        .is_some_and(|j| self.actions[j].flags & FLAG_SUCCEEDED != 0)
                })
            {
                state = 0;
                target = self.index_of(acti[0]);
            }
            if let Some(target) = target {
                if state == 1 {
                    let mut config = self.parse_guard_attack_config(target);
                    config.point = point;
                    attack_with_monster_indexes(ctx.world, &monsters, config);
                } else {
                    self.set_param(target, b"subj", TYPE_MONSTERS, subject_ids);
                    self.trigger(target, ctx)?;
                }
            }
        }

        self.set_param(i, b"subs", TYPE_INTEGER, vec![state]);
        Ok(0)
    }

    fn test_guard_radius(
        &self,
        i: usize,
        first_monster: usize,
        point: (i32, i32),
        was_engaged: bool,
        ctx: &mut MapActionContext,
    ) -> bool {
        let team = ctx.world.monsters[first_monster].team;
        let Some(radi) = self
            .find(i, 0, b"radi", Some(TYPE_DISTANCE))
            .filter(|p| p.count == 2)
        else {
            return false;
        };
        let (near, far) = (radi.values[0], radi.values[1]);
        if ctx.world.spatial_groups.is_empty() {
            return false;
        }
        let mut best: Option<i32> = None;
        for group in &ctx.world.spatial_groups {
            if group.team == team || ctx.world.teams_are_allied(team, group.team) {
                continue;
            }
            let d = distance2d(
                point.0.wrapping_sub(group.center.0),
                point.1.wrapping_sub(group.center.1),
            )
            .wrapping_sub(i32::from(group.radius));
            if best.is_none_or(|b| d < b) {
                best = Some(d);
            }
        }
        let best = best.unwrap_or(i32::MAX);
        if far <= best {
            return false;
        }
        let d = best.wrapping_sub(near);
        if d < 0 {
            return true;
        }
        if d > GUARD_BAND_LIMIT {
            return false;
        }
        if was_engaged {
            return true;
        }
        let roll = i32::from(ctx.rng.draw(draw_site::GUARD_RADIUS_CHANCE));
        let span = near.wrapping_sub(far);
        let chance = 0x4000i32.wrapping_add(d.wrapping_shl(14) / span);
        roll < chance
    }

    fn parse_guard_attack_config(&self, action: usize) -> AttackConfig {
        let mut config = AttackConfig::new();
        if let Some(radi) = self.find(action, 0, b"radi", Some(TYPE_DISTANCE))
            && radi.count == 2
        {
            config.flags &= !1;
            config.radius = radi.values[1];
        }
        config
    }

    pub(super) fn split_up_group_action(
        &mut self,
        i: usize,
        ctx: &mut MapActionContext,
    ) -> Result<u32, Unmodelled> {
        let Some(owner) = self
            .indexed(i, b"owgr", TYPE_ACTIONS, 0)
            .and_then(|id| self.index_of(id))
        else {
            return Ok(0);
        };
        let max_subjects = if ctx.world.formation_globals.gameplay_version >= 0x515 {
            0x7e
        } else {
            0x1e
        };
        let subject_ids = self.combined(owner, b"subj", TYPE_MONSTERS, max_subjects);
        if subject_ids.is_empty() {
            return Ok(0);
        }
        let Some(thresholds) = self
            .find(i, ITER_EMPTY, b"thre", Some(TYPE_INTEGER))
            .map(|p| p.values.clone())
        else {
            return Ok(0);
        };
        let Some(setups) = self
            .find(i, 0, b"setu", Some(TAG_NAME))
            .map(|p| p.values.clone())
        else {
            return Ok(0);
        };
        if setups.len() != thresholds.len() + 1 {
            return Ok(0);
        }

        let mut subjects: Vec<i32> = subject_ids
            .iter()
            .filter_map(|&id| {
                ctx.world
                    .monster_index_by_identifier(id as u16)
                    .map(|m| m as i32)
            })
            .collect();
        let monster_count = subjects.len() as i32;
        let mut setup_index = 0usize;
        while setup_index < thresholds.len() && monster_count > thresholds[setup_index] {
            setup_index += 1;
        }
        let setup_name = (setups[setup_index] as u32).to_be_bytes();
        let Some(templates) = self
            .find(i, 0, &setup_name, Some(TYPE_ACTIONS))
            .map(|p| p.values.clone())
        else {
            return Ok(0);
        };

        if let Some(old_ref) =
            self.find_ref(i, ITER_NO_LINKS | ITER_EMPTY, b"chil", Some(TYPE_ACTIONS))
        {
            let old_children: Vec<i32> = self
                .param(old_ref)
                .values
                .iter()
                .take(MAX_DELETED_CHILDREN)
                .copied()
                .collect();
            for id in old_children {
                if let Some(child_idx) = self.index_of(id) {
                    self.delete_map_action(child_idx);
                }
            }
            self.actions[old_ref.0].parameters.remove(old_ref.1);
        }

        self.actions[i].parameters.push(MapActionParameter {
            kind: TYPE_ACTIONS,
            count: 0,
            name: FourCC::new(*b"chil"),
            values: Vec::new(),
        });

        let mut children = Vec::new();
        for template_id in templates {
            let Some(template) = self.index_of(template_id) else {
                continue;
            };
            let subgroup = self.build_subgroup(template, &mut subjects, ctx);
            let subgroup_id = self.id_of(subgroup);
            children.push(subgroup_id);
            if let Some(p) = self.actions[i]
                .parameters
                .iter_mut()
                .rev()
                .find(|p| p.name.0 == *b"chil" && p.kind == TYPE_ACTIONS)
            {
                p.count += 1;
                p.values.push(subgroup_id);
            }
        }

        self.set_group_action_state(owner, &children);
        Ok(0)
    }

    fn build_subgroup(
        &mut self,
        template: usize,
        subjects: &mut [i32],
        ctx: &MapActionContext,
    ) -> usize {
        let subgroup = self.new_map_action();
        let decision_point = self.indexed_point(template, b"deci", 0);
        let distances: Vec<i32> = subjects
            .iter()
            .map(|&s| match (s, decision_point) {
                (-1, Some(_)) => i32::MAX,
                (_, None) => 0,
                (s, Some(point)) => {
                    let pos = ctx.world.monsters[s as usize].position;
                    distance2d(pos.0.wrapping_sub(point.0), pos.1.wrapping_sub(point.1))
                }
            })
            .collect();

        self.actions[subgroup].tag = tag(b"grou");
        self.actions[subgroup].parameters.push(MapActionParameter {
            kind: TYPE_MONSTERS,
            count: 0,
            name: FourCC::new(*b"subj"),
            values: Vec::new(),
        });

        let remaining = subjects.iter().filter(|&&s| s != -1).count() as i32;
        let requested = match self.indexed(template, b"coun", TYPE_INTEGER, 0) {
            Some(n) => n,
            None => match self.indexed(template, b"coun", TYPE_FIXED, 0) {
                Some(fraction) => remaining.wrapping_mul(fraction) >> 16,
                None => remaining,
            },
        };
        let take = requested.min(remaining).max(0);

        for _ in 0..take {
            let mut best: Option<usize> = None;
            for (idx, &s) in subjects.iter().enumerate() {
                if s != -1 && best.is_none_or(|b| distances[idx] < distances[b]) {
                    best = Some(idx);
                }
            }
            let Some(best_idx) = best else {
                break;
            };
            let slot = subjects[best_idx] as usize;
            subjects[best_idx] = -1;
            let monster_id = ctx.world.monsters[slot].identifier;
            if monster_id != -1
                && let Some(p) = self.actions[subgroup]
                    .parameters
                    .iter_mut()
                    .rev()
                    .find(|p| p.name.0 == *b"subj" && p.kind == TYPE_MONSTERS)
            {
                p.count += 1;
                p.values.push(i32::from(monster_id));
            }
        }

        if let Some(init) = self
            .find(template, 0, b"init", Some(TYPE_ACTIONS))
            .map(|p| p.values.clone())
        {
            self.set_group_action_state(subgroup, &init);
        }
        subgroup
    }
}

#[cfg(test)]
mod tests {
    use mandrake_math::BungieRng;

    use super::*;
    use crate::engine_rng::{EngineMonster, SiteCounts};
    use crate::map_actions::meander_tests::{action, monster, parameter, world};
    use crate::spatial_groups::SpatialGroup;

    fn make_monster(index: usize, id: i16, team: i16, pos: (i32, i32)) -> EngineMonster {
        let mut m = monster(index, id, pos);
        m.team = team;
        m
    }

    fn spatial_group(team: i16, center: (i32, i32), radius: i16) -> SpatialGroup {
        SpatialGroup {
            team,
            definition: 0,
            center,
            radius,
            facing: 0,
            strength: 1,
            range: 0,
            velocity: (0, 0),
            supergroup: None,
            seeded: None,
            members: Vec::new(),
        }
    }

    fn trigger_with_seed(
        actions: &mut MapActions,
        index: usize,
        w: &mut EngineWorld,
        seed: u32,
    ) -> (u32, SiteCounts) {
        let mut rng = BungieRng::new(seed);
        let mut sites = SiteCounts::default();
        let result = actions
            .trigger(
                index,
                &mut MapActionContext {
                    world: w,
                    rng: &mut EngineRng {
                        rng: &mut rng,
                        sites: &mut sites,
                    },
                    time: 0,
                },
            )
            .unwrap();
        (result, sites)
    }

    #[test]
    fn grou_triggers_states_with_owgr_and_stops_when_subs_changes() {
        let mut w = world(vec![make_monster(0, 10, 0, (0, 0))]);
        let mut actions = MapActions {
            actions: vec![
                action(
                    1,
                    b"grou",
                    vec![
                        parameter(b"subj", TYPE_MONSTERS, &[10]),
                        parameter(b"stat", TYPE_ACTIONS, &[2, 999, 3]),
                    ],
                ),
                action(2, b"miss", vec![parameter(b"adva", TYPE_FLAG, &[])]),
                action(3, b"miss", vec![parameter(b"adva", TYPE_FLAG, &[])]),
            ],
            ..MapActions::default()
        };

        let (result, sites) = trigger_with_seed(&mut actions, 0, &mut w, 1);
        assert_eq!(result, 1);
        assert!(sites.counts().is_empty());
        assert_eq!(actions.indexed(0, b"subs", TYPE_INTEGER, 0), Some(0));
        assert_eq!(actions.indexed(1, b"owgr", TYPE_ACTIONS, 0), Some(1));
        assert_eq!(actions.indexed(2, b"owgr", TYPE_ACTIONS, 0), Some(1));
        assert_eq!(actions.mission_advances, 2);
    }

    #[test]
    fn grou_stops_loop_when_state_calls_set_group_action_state() {
        let mut w = world(vec![make_monster(0, 10, 0, (0, 0))]);
        let mut actions = MapActions {
            actions: vec![
                action(
                    1,
                    b"grou",
                    vec![
                        parameter(b"subj", TYPE_MONSTERS, &[10]),
                        parameter(b"stat", TYPE_ACTIONS, &[2, 3]),
                    ],
                ),
                action(
                    2,
                    b"spup",
                    vec![
                        parameter(b"thre", TYPE_INTEGER, &[]),
                        parameter(b"setu", TAG_NAME, &[tag(b"___1") as i32]),
                        parameter(b"___1", TYPE_ACTIONS, &[4]),
                    ],
                ),
                action(3, b"miss", vec![parameter(b"adva", TYPE_FLAG, &[])]),
                action(4, b"----", vec![parameter(b"init", TYPE_ACTIONS, &[3])]),
            ],
            ..MapActions::default()
        };

        let (result, _) = trigger_with_seed(&mut actions, 0, &mut w, 1);
        assert_eq!(result, 1);
        assert_eq!(actions.indexed(0, b"subs", TYPE_INTEGER, 0), Some(-1));
        assert_eq!(actions.indexed(2, b"owgr", TYPE_ACTIONS, 0), None);
        assert_eq!(actions.mission_advances, 0);
    }

    #[test]
    fn set_group_action_state_updates_grou_and_ignores_non_grou() {
        let mut actions = MapActions {
            actions: vec![
                action(1, b"grou", vec![]),
                action(2, b"guar", vec![parameter(b"subs", TYPE_INTEGER, &[1])]),
                action(3, b"tuni", vec![]),
            ],
            ..MapActions::default()
        };

        actions.set_group_action_state(2, &[2]);
        assert_eq!(actions.find(2, 0, b"stat", Some(TYPE_ACTIONS)), None);
        assert_eq!(actions.indexed(1, b"subs", TYPE_INTEGER, 0), Some(1));

        actions.set_group_action_state(0, &[2, 999]);
        assert_eq!(
            actions
                .find(0, 0, b"stat", Some(TYPE_ACTIONS))
                .map(|p| p.values.as_slice()),
            Some([2, 999].as_slice())
        );
        assert_eq!(actions.indexed(0, b"subs", TYPE_INTEGER, 0), Some(-1));
        assert_eq!(actions.indexed(1, b"subs", TYPE_INTEGER, 0), Some(-1));
    }

    #[test]
    fn guar_engages_within_near_and_guards_beyond_far() {
        let mut w = world(vec![
            make_monster(0, 10, 0, (1000, 1000)),
            make_monster(1, 11, 0, (1100, 1000)),
        ]);
        w.spatial_groups = vec![spatial_group(1, (1400, 1000), 100)];

        let mut actions = MapActions {
            actions: vec![
                action(
                    1,
                    b"grou",
                    vec![parameter(b"subj", TYPE_MONSTERS, &[10, 11])],
                ),
                action(
                    2,
                    b"guar",
                    vec![
                        parameter(b"owgr", TYPE_ACTIONS, &[1]),
                        parameter(b"poin", TYPE_POINT, &[1000, 1000]),
                        parameter(b"radi", TYPE_DISTANCE, &[500, 1500]),
                        parameter(b"acti", TYPE_ACTIONS, &[3, 4]),
                    ],
                ),
                action(3, b"tuni", vec![parameter(b"___>", TYPE_INTEGER, &[0])]),
                action(
                    4,
                    b"----",
                    vec![parameter(b"radi", TYPE_DISTANCE, &[200, 900])],
                ),
            ],
            ..MapActions::default()
        };

        let (r, sites) = trigger_with_seed(&mut actions, 1, &mut w, 42);
        assert_eq!(r, 1);
        assert!(sites.counts().is_empty());
        assert_eq!(actions.indexed(1, b"subs", TYPE_INTEGER, 0), Some(1));
        assert_eq!(w.attack_queue.requests.len(), 1);
        let req = &w.attack_queue.requests[0];
        assert_eq!(req.config.flags & 1, 0);
        assert_eq!(req.config.radius, 900);
        assert_eq!(req.config.point, (1000, 1000));
        assert_eq!(req.monsters, vec![(0, 10), (1, 11)]);
        assert_eq!(actions.triggers.get("tuni"), None);

        w.attack_queue.requests.clear();
        w.spatial_groups = vec![spatial_group(1, (3000, 1000), 100)];
        let (r, sites) = trigger_with_seed(&mut actions, 1, &mut w, 42);
        assert_eq!(r, 1);
        assert!(sites.counts().is_empty());
        assert_eq!(actions.indexed(1, b"subs", TYPE_INTEGER, 0), Some(0));
        assert!(w.attack_queue.requests.is_empty());
        assert_eq!(actions.triggers.get("tuni"), Some(&1));
        assert_eq!(
            actions
                .find(2, 0, b"subj", Some(TYPE_MONSTERS))
                .map(|p| p.values.as_slice()),
            Some([10, 11].as_slice())
        );

        let (r, sites) = trigger_with_seed(&mut actions, 1, &mut w, 42);
        assert_eq!(r, 1);
        assert!(sites.counts().is_empty());
        assert_eq!(actions.triggers.get("tuni"), Some(&1));
    }

    #[test]
    fn guar_ignores_allied_and_same_team_spatial_groups() {
        let mut w = world(vec![make_monster(0, 10, 0, (1000, 1000))]);
        w.players.teams.resize(3, Default::default());
        w.alliances
            .ally_with_team(0, 1, true, 3, crate::ally::GAME_OPTION_ALLIANCES);
        w.spatial_groups = vec![
            spatial_group(0, (1050, 1000), 50),
            spatial_group(1, (1100, 1000), 50),
        ];

        let mut actions = MapActions {
            actions: vec![
                action(1, b"grou", vec![parameter(b"subj", TYPE_MONSTERS, &[10])]),
                action(
                    2,
                    b"guar",
                    vec![
                        parameter(b"owgr", TYPE_ACTIONS, &[1]),
                        parameter(b"poin", TYPE_POINT, &[1000, 1000]),
                        parameter(b"radi", TYPE_DISTANCE, &[500, 1500]),
                        parameter(b"acti", TYPE_ACTIONS, &[3, 4]),
                    ],
                ),
                action(3, b"tuni", vec![]),
                action(4, b"----", vec![]),
            ],
            ..MapActions::default()
        };

        trigger_with_seed(&mut actions, 1, &mut w, 1);
        assert_eq!(actions.indexed(1, b"subs", TYPE_INTEGER, 0), Some(0));
        assert!(w.attack_queue.requests.is_empty());

        w.spatial_groups.push(spatial_group(2, (1150, 1000), 50));
        trigger_with_seed(&mut actions, 1, &mut w, 1);
        assert_eq!(actions.indexed(1, b"subs", TYPE_INTEGER, 0), Some(1));
        assert_eq!(w.attack_queue.requests.len(), 1);
    }

    #[test]
    fn guar_band_draws_chance_respects_0x1fff_cap_and_hysteresis() {
        let mut w = world(vec![make_monster(0, 10, 0, (1000, 1000))]);
        w.spatial_groups = vec![spatial_group(1, (1000 + 0x2000 + 500, 1000), 0)];
        let mut actions = MapActions {
            actions: vec![
                action(1, b"grou", vec![parameter(b"subj", TYPE_MONSTERS, &[10])]),
                action(
                    2,
                    b"guar",
                    vec![
                        parameter(b"owgr", TYPE_ACTIONS, &[1]),
                        parameter(b"poin", TYPE_POINT, &[1000, 1000]),
                        parameter(b"radi", TYPE_DISTANCE, &[500, 0x3000]),
                        parameter(b"acti", TYPE_ACTIONS, &[3, 4]),
                    ],
                ),
                action(3, b"tuni", vec![]),
                action(4, b"----", vec![]),
            ],
            ..MapActions::default()
        };

        let (_, sites) = trigger_with_seed(&mut actions, 1, &mut w, 1);
        assert!(sites.counts().is_empty());
        assert_eq!(actions.indexed(1, b"subs", TYPE_INTEGER, 0), Some(0));

        w.spatial_groups = vec![spatial_group(1, (2000, 1000), 0)];
        actions.set_param(1, b"radi", TYPE_DISTANCE, vec![500, 2500]);
        let chance = 0x4000i32.wrapping_add(500i32.wrapping_shl(14) / (500i32 - 2500i32));
        let mut low_seed = None;
        let mut high_seed = None;
        for seed in 1u32..5000 {
            let mut rng_check = BungieRng::new(seed);
            let roll = i32::from(rng_check.next_u16());
            if roll < chance && low_seed.is_none() {
                low_seed = Some(seed);
            } else if roll >= chance && high_seed.is_none() {
                high_seed = Some(seed);
            }
            if low_seed.is_some() && high_seed.is_some() {
                break;
            }
        }
        let low_seed = low_seed.unwrap();
        let high_seed = high_seed.unwrap();

        let (_, sites_miss) = trigger_with_seed(&mut actions, 1, &mut w, high_seed);
        assert_eq!(
            sites_miss.counts().get(&draw_site::GUARD_RADIUS_CHANCE),
            Some(&1)
        );
        assert_eq!(actions.indexed(1, b"subs", TYPE_INTEGER, 0), Some(0));

        let (_, sites_hit) = trigger_with_seed(&mut actions, 1, &mut w, low_seed);
        assert_eq!(
            sites_hit.counts().get(&draw_site::GUARD_RADIUS_CHANCE),
            Some(&1)
        );
        assert_eq!(actions.indexed(1, b"subs", TYPE_INTEGER, 0), Some(1));
        assert_eq!(w.attack_queue.requests.len(), 1);

        w.attack_queue.requests.clear();
        let (_, sites_stay) = trigger_with_seed(&mut actions, 1, &mut w, high_seed);
        assert!(sites_stay.counts().is_empty());
        assert_eq!(actions.indexed(1, b"subs", TYPE_INTEGER, 0), Some(1));
        assert_eq!(w.attack_queue.requests.len(), 1);
    }

    #[test]
    fn guar_triggers_rese_on_disengage_with_casualties_and_keeps_subs() {
        let mut w = world(vec![make_monster(0, 10, 0, (1000, 1000))]);
        w.spatial_groups = vec![spatial_group(1, (5000, 1000), 0)];
        let mut actions = MapActions {
            actions: vec![
                action(
                    1,
                    b"grou",
                    vec![parameter(b"subj", TYPE_MONSTERS, &[10, 11])],
                ),
                action(
                    2,
                    b"guar",
                    vec![
                        parameter(b"owgr", TYPE_ACTIONS, &[1]),
                        parameter(b"poin", TYPE_POINT, &[1000, 1000]),
                        parameter(b"radi", TYPE_DISTANCE, &[500, 1500]),
                        parameter(b"acti", TYPE_ACTIONS, &[3, 4]),
                        parameter(b"rese", TYPE_ACTIONS, &[5]),
                        parameter(b"subs", TYPE_INTEGER, &[1]),
                    ],
                ),
                action(3, b"tuni", vec![]),
                action(4, b"----", vec![]),
                action(5, b"miss", vec![parameter(b"adva", TYPE_FLAG, &[])]),
            ],
            ..MapActions::default()
        };

        trigger_with_seed(&mut actions, 1, &mut w, 1);
        assert_eq!(actions.mission_advances, 1);
        assert_eq!(actions.triggers.get("tuni"), None);
        assert_eq!(actions.indexed(1, b"subs", TYPE_INTEGER, 0), Some(1));

        w.monsters.clear();
        trigger_with_seed(&mut actions, 1, &mut w, 1);
        assert_eq!(actions.mission_advances, 2);
        assert_eq!(actions.indexed(1, b"subs", TYPE_INTEGER, 0), Some(1));
    }

    #[test]
    fn guar_inhi_redirects_engaged_to_guard_action() {
        let mut w = world(vec![make_monster(0, 10, 0, (1000, 1000))]);
        w.spatial_groups = vec![spatial_group(1, (1200, 1000), 0)];
        let mut inhibitor = action(6, b"----", vec![]);
        inhibitor.flags |= FLAG_SUCCEEDED;
        let mut actions = MapActions {
            actions: vec![
                action(1, b"grou", vec![parameter(b"subj", TYPE_MONSTERS, &[10])]),
                action(
                    2,
                    b"guar",
                    vec![
                        parameter(b"owgr", TYPE_ACTIONS, &[1]),
                        parameter(b"poin", TYPE_POINT, &[1000, 1000]),
                        parameter(b"radi", TYPE_DISTANCE, &[500, 1500]),
                        parameter(b"acti", TYPE_ACTIONS, &[3, 4]),
                        parameter(b"link", TYPE_ACTIONS, &[5]),
                    ],
                ),
                action(3, b"tuni", vec![]),
                action(4, b"----", vec![]),
                action(5, b"----", vec![parameter(b"inhi", TYPE_ACTIONS, &[6])]),
                inhibitor,
            ],
            ..MapActions::default()
        };

        trigger_with_seed(&mut actions, 1, &mut w, 1);
        assert_eq!(actions.indexed(1, b"subs", TYPE_INTEGER, 0), Some(0));
        assert!(w.attack_queue.requests.is_empty());
        assert_eq!(actions.triggers.get("tuni"), Some(&1));
    }

    #[test]
    fn spup_splits_by_threshold_distance_fraction_and_replaces_old_children() {
        let mut w = world(vec![
            make_monster(0, 10, 0, (0, 0)),
            make_monster(1, 11, 0, (1000, 0)),
            make_monster(2, 12, 0, (2000, 0)),
            make_monster(3, 13, 0, (3000, 0)),
            make_monster(4, 14, 0, (4000, 0)),
        ]);

        let mut actions = MapActions {
            actions: vec![
                action(
                    1,
                    b"grou",
                    vec![parameter(b"subj", TYPE_MONSTERS, &[10, 11, 12, 13, 14])],
                ),
                action(
                    2,
                    b"spup",
                    vec![
                        parameter(b"owgr", TYPE_ACTIONS, &[1]),
                        parameter(b"thre", TYPE_INTEGER, &[2, 4]),
                        parameter(
                            b"setu",
                            TAG_NAME,
                            &[
                                tag(b"___1") as i32,
                                tag(b"___2") as i32,
                                tag(b"___3") as i32,
                            ],
                        ),
                        parameter(b"___1", TYPE_ACTIONS, &[10]),
                        parameter(b"___2", TYPE_ACTIONS, &[11, 12]),
                        parameter(b"___3", TYPE_ACTIONS, &[10, 11, 12]),
                    ],
                ),
                action(
                    10,
                    b"----",
                    vec![
                        parameter(b"deci", TYPE_POINT, &[4000, 0]),
                        parameter(b"coun", TYPE_INTEGER, &[2]),
                        parameter(b"init", TYPE_ACTIONS, &[20]),
                    ],
                ),
                action(
                    11,
                    b"----",
                    vec![
                        parameter(b"deci", TYPE_POINT, &[0, 0]),
                        parameter(b"coun", TYPE_FIXED, &[0x8000]),
                        parameter(b"init", TYPE_ACTIONS, &[21]),
                    ],
                ),
                action(12, b"----", vec![parameter(b"init", TYPE_ACTIONS, &[22])]),
                action(20, b"guar", vec![]),
                action(21, b"guar", vec![]),
                action(22, b"guar", vec![]),
            ],
            ..MapActions::default()
        };

        trigger_with_seed(&mut actions, 1, &mut w, 1);
        let first_children = actions
            .find(1, ITER_NO_LINKS, b"chil", Some(TYPE_ACTIONS))
            .unwrap()
            .values
            .clone();
        assert_eq!(first_children.len(), 3);
        assert_eq!(
            actions
                .find(0, 0, b"stat", Some(TYPE_ACTIONS))
                .map(|p| p.values.as_slice()),
            Some(first_children.as_slice())
        );
        assert_eq!(actions.indexed(0, b"subs", TYPE_INTEGER, 0), Some(-1));

        let g0 = actions.index_of(first_children[0]).unwrap();
        let g1 = actions.index_of(first_children[1]).unwrap();
        let g2 = actions.index_of(first_children[2]).unwrap();
        assert_eq!(actions.actions[g0].tag, tag(b"grou"));
        assert_eq!(
            actions
                .find(g0, 0, b"subj", Some(TYPE_MONSTERS))
                .unwrap()
                .values,
            vec![14, 13]
        );
        assert_eq!(
            actions
                .find(g0, 0, b"stat", Some(TYPE_ACTIONS))
                .unwrap()
                .values,
            vec![20]
        );
        assert_eq!(
            actions
                .find(g1, 0, b"subj", Some(TYPE_MONSTERS))
                .unwrap()
                .values,
            vec![10]
        );
        assert_eq!(
            actions
                .find(g2, 0, b"subj", Some(TYPE_MONSTERS))
                .unwrap()
                .values,
            vec![11, 12]
        );

        w.monsters
            .retain(|m| m.identifier != 14 && m.identifier != 13);
        trigger_with_seed(&mut actions, 1, &mut w, 1);
        let second_children = actions
            .find(1, ITER_NO_LINKS, b"chil", Some(TYPE_ACTIONS))
            .unwrap()
            .values
            .clone();
        assert_eq!(second_children.len(), 2);
        for &old_id in &first_children {
            assert_eq!(actions.index_of(old_id), None);
        }
        let n0 = actions.index_of(second_children[0]).unwrap();
        let n1 = actions.index_of(second_children[1]).unwrap();
        assert_eq!(n0, g0);
        assert_eq!(n1, g1);
        assert_eq!(actions.actions[g2].identifier, 0);
        assert_eq!(
            actions
                .find(n0, 0, b"subj", Some(TYPE_MONSTERS))
                .unwrap()
                .values,
            vec![10]
        );
        assert_eq!(
            actions
                .find(n1, 0, b"subj", Some(TYPE_MONSTERS))
                .unwrap()
                .values,
            vec![11, 12]
        );
    }

    #[test]
    fn grou_spup_guar_end_to_end_lifecycle() {
        let mut w = world(vec![
            make_monster(0, 10, 0, (1000, 1000)),
            make_monster(1, 11, 0, (2000, 1000)),
        ]);
        w.spatial_groups = vec![spatial_group(1, (1100, 1000), 0)];

        let mut actions = MapActions {
            actions: vec![
                action(
                    1,
                    b"grou",
                    vec![
                        parameter(b"subj", TYPE_MONSTERS, &[10, 11]),
                        parameter(b"stat", TYPE_ACTIONS, &[2]),
                    ],
                ),
                action(
                    2,
                    b"spup",
                    vec![
                        parameter(b"thre", TYPE_INTEGER, &[1]),
                        parameter(
                            b"setu",
                            TAG_NAME,
                            &[tag(b"___1") as i32, tag(b"___2") as i32],
                        ),
                        parameter(b"___1", TYPE_ACTIONS, &[10]),
                        parameter(b"___2", TYPE_ACTIONS, &[10, 11]),
                    ],
                ),
                action(
                    10,
                    b"----",
                    vec![
                        parameter(b"deci", TYPE_POINT, &[1000, 1000]),
                        parameter(b"coun", TYPE_INTEGER, &[1]),
                        parameter(b"init", TYPE_ACTIONS, &[20]),
                    ],
                ),
                action(
                    11,
                    b"----",
                    vec![
                        parameter(b"deci", TYPE_POINT, &[2000, 1000]),
                        parameter(b"coun", TYPE_INTEGER, &[1]),
                        parameter(b"init", TYPE_ACTIONS, &[21]),
                    ],
                ),
                action(
                    20,
                    b"guar",
                    vec![
                        parameter(b"poin", TYPE_POINT, &[1000, 1000]),
                        parameter(b"radi", TYPE_DISTANCE, &[500, 800]),
                        parameter(b"acti", TYPE_ACTIONS, &[30, 31]),
                        parameter(b"rese", TYPE_ACTIONS, &[2]),
                    ],
                ),
                action(
                    21,
                    b"guar",
                    vec![
                        parameter(b"poin", TYPE_POINT, &[2000, 1000]),
                        parameter(b"radi", TYPE_DISTANCE, &[500, 800]),
                        parameter(b"acti", TYPE_ACTIONS, &[30, 31]),
                        parameter(b"rese", TYPE_ACTIONS, &[2]),
                    ],
                ),
                action(30, b"miss", vec![parameter(b"adva", TYPE_FLAG, &[])]),
                action(31, b"----", vec![]),
            ],
            ..MapActions::default()
        };

        trigger_with_seed(&mut actions, 0, &mut w, 1);
        assert_eq!(
            actions
                .find(0, 0, b"stat", Some(TYPE_ACTIONS))
                .unwrap()
                .count,
            2
        );
        assert!(w.attack_queue.requests.is_empty());

        trigger_with_seed(&mut actions, 0, &mut w, 1);
        assert_eq!(w.attack_queue.requests.len(), 1);
        assert_eq!(w.attack_queue.requests[0].monsters, vec![(0, 10)]);
        assert_eq!(actions.mission_advances, 1);

        w.attack_queue.requests.clear();
        w.monsters.retain(|m| m.identifier != 10);
        w.spatial_groups.clear();
        trigger_with_seed(&mut actions, 0, &mut w, 1);
        assert_eq!(
            actions
                .find(0, 0, b"stat", Some(TYPE_ACTIONS))
                .unwrap()
                .count,
            1
        );
        assert_eq!(actions.indexed(0, b"subs", TYPE_INTEGER, 0), Some(-1));
    }

    #[test]
    fn guar_and_spup_respect_pre_0x515_subject_cap() {
        let monsters: Vec<EngineMonster> = (0..40)
            .map(|k| make_monster(k, (k + 1) as i16, 0, (k as i32 * 10, 0)))
            .collect();
        let ids: Vec<i32> = (1..=40).collect();

        let mut w_old = world(monsters.clone());
        w_old.formation_globals.gameplay_version = 0x514;
        let mut actions_old = MapActions {
            actions: vec![
                action(1, b"grou", vec![parameter(b"subj", TYPE_MONSTERS, &ids)]),
                action(
                    2,
                    b"spup",
                    vec![
                        parameter(b"owgr", TYPE_ACTIONS, &[1]),
                        parameter(b"thre", TYPE_INTEGER, &[]),
                        parameter(b"setu", TAG_NAME, &[tag(b"___1") as i32]),
                        parameter(b"___1", TYPE_ACTIONS, &[3]),
                    ],
                ),
                action(3, b"----", vec![]),
            ],
            ..MapActions::default()
        };
        trigger_with_seed(&mut actions_old, 1, &mut w_old, 1);
        let child_old_id = actions_old.indexed(1, b"chil", TYPE_ACTIONS, 0).unwrap();
        let child_old = actions_old.index_of(child_old_id).unwrap();
        assert_eq!(
            actions_old
                .find(child_old, 0, b"subj", Some(TYPE_MONSTERS))
                .unwrap()
                .count,
            0x1e
        );

        let mut w_new = world(monsters);
        w_new.formation_globals.gameplay_version = 0x515;
        let mut actions_new = MapActions {
            actions: vec![
                action(1, b"grou", vec![parameter(b"subj", TYPE_MONSTERS, &ids)]),
                action(
                    2,
                    b"spup",
                    vec![
                        parameter(b"owgr", TYPE_ACTIONS, &[1]),
                        parameter(b"thre", TYPE_INTEGER, &[]),
                        parameter(b"setu", TAG_NAME, &[tag(b"___1") as i32]),
                        parameter(b"___1", TYPE_ACTIONS, &[3]),
                    ],
                ),
                action(3, b"----", vec![]),
            ],
            ..MapActions::default()
        };
        trigger_with_seed(&mut actions_new, 1, &mut w_new, 1);
        let child_new_id = actions_new.indexed(1, b"chil", TYPE_ACTIONS, 0).unwrap();
        let child_new = actions_new.index_of(child_new_id).unwrap();
        assert_eq!(
            actions_new
                .find(child_new, 0, b"subj", Some(TYPE_MONSTERS))
                .unwrap()
                .count,
            40
        );
    }

    #[test]
    fn guar_missing_params_and_missing_acti_still_updates_subs() {
        let mut w = world(vec![make_monster(0, 10, 0, (1000, 1000))]);
        w.spatial_groups = vec![spatial_group(1, (1100, 1000), 0)];
        let mut actions = MapActions {
            actions: vec![
                action(1, b"grou", vec![parameter(b"subj", TYPE_MONSTERS, &[10])]),
                action(2, b"guar", vec![parameter(b"owgr", TYPE_ACTIONS, &[1])]),
                action(
                    3,
                    b"guar",
                    vec![
                        parameter(b"owgr", TYPE_ACTIONS, &[1]),
                        parameter(b"poin", TYPE_POINT, &[1000, 1000]),
                        parameter(b"radi", TYPE_DISTANCE, &[500, 1500]),
                    ],
                ),
            ],
            ..MapActions::default()
        };

        trigger_with_seed(&mut actions, 1, &mut w, 1);
        assert_eq!(actions.indexed(1, b"subs", TYPE_INTEGER, 0), None);

        trigger_with_seed(&mut actions, 2, &mut w, 1);
        assert_eq!(actions.indexed(2, b"subs", TYPE_INTEGER, 0), Some(1));
        assert!(w.attack_queue.requests.is_empty());
    }

    #[test]
    fn spup_missing_or_mismatched_params_is_noop() {
        let mut w = world(vec![make_monster(0, 10, 0, (0, 0))]);
        let mut actions = MapActions {
            actions: vec![
                action(1, b"grou", vec![parameter(b"subj", TYPE_MONSTERS, &[10])]),
                action(
                    2,
                    b"spup",
                    vec![
                        parameter(b"owgr", TYPE_ACTIONS, &[1]),
                        parameter(b"thre", TYPE_INTEGER, &[1, 2]),
                        parameter(b"setu", TAG_NAME, &[tag(b"___1") as i32]),
                    ],
                ),
            ],
            ..MapActions::default()
        };

        let (result, sites) = trigger_with_seed(&mut actions, 1, &mut w, 1);
        assert_eq!(result, 1);
        assert!(sites.counts().is_empty());
        assert_eq!(actions.actions.len(), 2);
        assert_eq!(actions.find(0, 0, b"stat", Some(TYPE_ACTIONS)), None);
    }
}
