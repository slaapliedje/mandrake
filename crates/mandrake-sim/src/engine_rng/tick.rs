use super::*;

impl EngineWorld {
    pub fn path_views(
        &self,
        i: usize,
        mover: &EngineMover,
    ) -> Result<
        (
            crate::pathfinding::MonsterView,
            crate::pathfinding::ObjectView,
        ),
        Unmodelled,
    > {
        if self.monsters.len() > crate::pathfinding::PATH_CAPACITY {
            return Err(Unmodelled::new(
                draw_site::PATH_CAPACITY,
                "more monsters than path records (new_datum can fail)",
            ));
        }
        let em = &self.monsters[i];
        let mut m = mover.monster_view(
            i as i16,
            em.definition as i16,
            em.object.index as i16,
            em.flags,
            em.flags_8,
            em.team as i8,
        );
        m.flying_height = em.flying_height;
        m.target = self.combat(i).target;
        m.pick_up = self.combat(i).pick_up.0;
        m.pick_up_identifier = self.combat(i).pick_up.1 as u16;
        let mut me = self.monster_object_view(i);
        me.position = (mover.x, mover.y);
        me.facing = mover.facing;
        Ok((m, me))
    }

    pub fn replan_walkers(
        &mut self,
        time: i32,
        rng: &mut EngineRng,
        host: &mut dyn crate::engine_attack::CombatHost,
    ) -> Result<(), (usize, Unmodelled)> {
        let mut i = (time & 0x3f) as usize;
        while i < self.monsters.len() {
            let m = &mut self.monsters[i];
            if m.identifier != 0 && m.flags & 0x4000_0000 == 0 {
                m.object.flags &= !0x200_0000;
            }
            if self.monsters[i].identifier != 0
                && self.monsters[i].flags & 0x4000_0000 == 0
                && self.movers.get(i).is_none_or(Option::is_none)
                && let Err(e) = self.ensure_mover(i)
            {
                return Err((i, e));
            }
            let seq_before = self.monster_creation_seq(i);
            let mut mover = self.movers.get_mut(i).and_then(Option::take);
            let prev_active = self.active_mover_monster;
            if mover.is_some() {
                self.active_mover_monster = Some(i);
            }
            let r = self
                .celebrate_winner(i, mover.as_deref_mut(), time, rng, host)
                .and_then(|()| self.replan_walker(i, mover.as_deref_mut(), time));
            self.active_mover_monster = prev_active;
            if let Some(mv) = mover
                && self.monsters[i].identifier != 0
                && self.monster_creation_seq(i) == seq_before
            {
                self.movers[i] = Some(mv);
            }
            if let Err(e) = r {
                return Err((i, e));
            }
            i += 0x40;
        }
        Ok(())
    }

    pub(super) fn celebrate_winner(
        &mut self,
        i: usize,
        mover: Option<&mut EngineMover>,
        time: i32,
        rng: &mut EngineRng,
        host: &mut dyn crate::engine_attack::CombatHost,
    ) -> Result<(), Unmodelled> {
        let m = &self.monsters[i];
        if m.identifier == 0 || m.flags & 0x4000_0000 != 0 || m.team != self.game.winner {
            return Ok(());
        }
        if self.monster_definitions[m.definition].ai.class == 5
            || m.flags & 0x200_0000 != 0
            || m.mode > 6
            || (1u32 << m.mode) & 0x72 == 0
        {
            return Ok(());
        }
        let Some(mv) = mover else {
            return Err(Unmodelled::new(
                draw_site::CELEBRATE_WINNER_NO_MOVER,
                format!(
                    "monster {} celebrates without a movement model",
                    m.identifier
                ),
            ));
        };
        let r = rng.draw(draw_site::CELEBRATE_WINNER);
        let state = celebration_runs(r);
        let mut actions = self.map_actions.take();
        let mut hooks = WorldHooks {
            world: self,
            actions: &mut actions,
            rng,
            monster: i,
            time,
            host,
        };
        let done = mv.set_mode(
            MoveMode::Celebrating,
            ModeState::Value(state as _),
            &mut hooks,
        );
        self.restore_map_actions(actions);
        done
    }

    pub(super) fn replan_walker(
        &mut self,
        i: usize,
        mover: Option<&mut EngineMover>,
        time: i32,
    ) -> Result<(), Unmodelled> {
        let m = &self.monsters[i];
        if m.identifier == 0 {
            return Ok(());
        }
        if m.flags & 0x4000_0000 != 0 {
            return Ok(());
        }
        if matches!(m.mode, 4 | 6) {
            let mut mover = mover;
            self.replan_walker_leg(i, mover.as_deref_mut(), time)?;
            return self.search_target(i, mover.as_deref());
        }
        self.search_target(i, mover.as_deref())
    }

    pub(super) fn search_target(
        &mut self,
        i: usize,
        mover: Option<&EngineMover>,
    ) -> Result<(), Unmodelled> {
        let m = &self.monsters[i];
        if matches!(m.mode, 2 | 3 | 7) || m.flags & 0x1d0_0006 != 0 || m.flags_8 & 8 != 0 {
            return Ok(());
        }
        let own = match mover {
            Some(mv) => crate::attack_ai::Own::of(mv),
            None => crate::attack_ai::Own {
                position: m.position,
                timer: 0,
                speed: m.speed,
                facing: m.facing,
                desired_facing: 0,
            },
        };
        let t = self.find_target(i, 0, &own)?;
        if t != -1 {
            self.engage_monster(i, t as usize, 0xa)?;
        }
        Ok(())
    }

    pub(super) fn replan_walker_leg(
        &mut self,
        i: usize,
        mover: Option<&mut EngineMover>,
        time: i32,
    ) -> Result<(), Unmodelled> {
        let m = &self.monsters[i];
        if m.flags & 1 != 0 {
            let Some(mv) = mover else {
                return Err(Unmodelled::new(
                    draw_site::ENGAGED_LEG_NO_MOVER,
                    format!("monster {} engaged without a movement model", m.identifier),
                ));
            };
            if self.walk_for_attack(i, mv)? != 0 {
                self.monsters[i].flags |= 0x20;
            }
            return Ok(());
        }
        let Some(mv) = mover else {
            return Err(Unmodelled::new(
                draw_site::WALKER_LEG_NO_MOVER,
                format!("monster {} walks without a movement model", m.identifier),
            ));
        };
        if m.flags & 0x4000 != 0 {
            self.monsters[i].flags |= 0x20;
            return Ok(());
        }
        let (mview, _) = self.path_views(i, mv)?;
        let (trace, detour) = mv.adjust(&*self, mview)?;
        detour.write(self.monsters[i].record_flags());
        let t = mv.target;
        mv.leg_budget = crate::engine_move::distance2d(mv.x - t.0, mv.y - t.1) as i16;
        let (dx, dy) = (t.0 - mv.x, t.1 - mv.y);
        let m = &self.monsters[i];
        let facing = (m.flags & 8 != 0 && usize::try_from(self.combat(i).target) != Ok(i))
            || m.flags & crate::engine_move::FINAL_FACING == 0;
        if facing && dx | dy != 0 {
            mv.desired_facing = crate::engine_move::arctangent(dx, dy);
        }
        if let Some(log) = self.path_log.as_mut() {
            log.push(PathCall {
                time,
                monster: i,
                site: if facing {
                    draw_site::WALKER_LEG_FACING
                } else {
                    draw_site::WALKER_LEG
                },
                position: (mv.x, mv.y),
                path: None,
                target: mv.target,
                detour: detour.detour,
                detour_side: detour.side,
                avoid: mv.avoid,
                obstacles: trace.obstacles,
            });
        }
        Ok(())
    }

    pub fn update_map_actions(&mut self, time: i32, rng: &mut EngineRng) -> Result<(), Unmodelled> {
        let Some(mut actions) = self.map_actions.take() else {
            return Ok(());
        };
        if time & 0x1f == 0 {
            self.activate_monster_index();
        }
        let r = actions.update(&mut MapActionContext {
            world: self,
            rng,
            time,
        });
        self.deactivate_monster_index();
        self.restore_map_actions(Some(actions));
        r
    }

    pub(crate) fn headers(&self, c: FourCC) -> &[SequenceHeader] {
        self.collections.get(&c).map(Vec::as_slice).unwrap_or(&[])
    }

    pub(crate) fn model_index_of_cell(&self, px: i32, py: i32) -> Option<i16> {
        let (x, y) = (i32::from((px >> 9) as i16), i32::from((py >> 9) as i16));
        if x < 0 || y < 0 || x >= self.cells.width || y >= self.cells.height {
            return None;
        }
        let model = self.cells.models[(y * self.cells.width + x) as usize];
        (model != -1).then_some(model)
    }

    pub(super) fn load_collection(
        &mut self,
        tags: &dyn TagSource,
        c: FourCC,
    ) -> Result<(), Unmodelled> {
        if let std::collections::hash_map::Entry::Vacant(e) = self.collections.entry(c) {
            let data = tags.tag(*b".256", c).ok_or_else(|| {
                Unmodelled::new(
                    draw_site::COLLECTION_MISSING,
                    format!("collection {c} missing"),
                )
            })?;
            let h = sequence_headers(&data).map_err(|e| {
                Unmodelled::new(draw_site::COLLECTION_LOAD, format!("collection {c}: {e}"))
            })?;
            e.insert(h);
            if let Ok(k) = mandrake_tag::sequence_header::sequence_key_points(&data) {
                self.key_points.insert(c, k);
            }
        }
        Ok(())
    }

    pub fn update_monsters(
        &mut self,
        rng: &mut EngineRng,
        terrain: Option<&MeshCells>,
        time: i32,
        host: &mut dyn crate::engine_attack::CombatHost,
    ) -> Result<(), (usize, Unmodelled)> {
        self.monster_draws.clear();
        if self.movers.len() < self.monsters.len() {
            self.movers.resize(self.monsters.len(), None);
        }
        self.activate_monster_index();
        if let Err(e) = self.replan_walkers(time, rng, host) {
            self.deactivate_monster_index();
            return Err(e);
        }
        let mut actions = self.map_actions.take();
        let mut r = Ok(());
        for i in 0..self.monsters.len() {
            if self.monsters[i].identifier == 0 {
                continue;
            }
            if self.monsters[i].flags & 0x4000_0000 != 0 {
                continue;
            }
            let before = rng.sites.total();
            if self.monsters[i].flags_8 & 0x40_0000 != 0
                && self.game.state != 0
                && let Err(e) = self.visible_group(i, rng)
            {
                r = Err((i, e));
                break;
            }
            let seq_before = self.monster_creation_seq(i);
            if self.movers.get(i).is_none_or(Option::is_none)
                && let Err(e) = self.ensure_mover(i)
            {
                r = Err((i, e));
                break;
            }
            let mut mover = self.movers.get_mut(i).and_then(Option::take);
            self.active_mover_monster = mover.is_some().then_some(i);
            let u = self.update_monster(
                i,
                mover.as_deref_mut(),
                rng,
                terrain,
                time,
                &mut actions,
                host,
            );
            self.active_mover_monster = None;
            if self.monsters[i].identifier != 0 && self.monster_creation_seq(i) == seq_before {
                if self.movers.len() <= i {
                    self.movers.resize(i + 1, None);
                }
                self.movers[i] = mover;
            }
            let n = rng.sites.total() - before;
            if n > 0 {
                self.monster_draws.push((i, n));
            }
            if let Err(e) = u {
                r = Err((i, e));
                break;
            }
        }
        self.deactivate_monster_index();
        self.restore_map_actions(actions);
        r
    }

    pub(crate) fn ensure_mover(&mut self, i: usize) -> Result<bool, Unmodelled> {
        if self.movers.get(i).is_some_and(Option::is_some) {
            return Ok(true);
        }
        if self.active_mover_monster == Some(i) {
            return Ok(false);
        }
        if self.monsters.get(i).is_none_or(|m| m.identifier == 0) {
            return Ok(false);
        }
        if self.marker_creation.is_none() {
            return Ok(false);
        }
        let Some(mv) = self.build_mover_for_monster(i)? else {
            return Ok(false);
        };
        if self.movers.len() <= i {
            self.movers.resize(i + 1, None);
        }
        self.movers[i] = Some(Box::new(mv));
        Ok(true)
    }

    pub(crate) fn build_mover_for_monster(
        &self,
        i: usize,
    ) -> Result<Option<EngineMover>, Unmodelled> {
        let Some(creation) = self.marker_creation.as_ref() else {
            return Ok(None);
        };
        let m = &self.monsters[i];
        let Some(id) = m.unit_key() else {
            return Ok(None);
        };
        let def = if let Some(marker) = creation.unit_marker(m.identifier) {
            crate::Simulation::movement_definition(
                &creation.mesh,
                marker,
                creation.as_ref(),
                Some(self),
                self.formation_globals.gameplay_version,
            )
            .map_err(|e| {
                Unmodelled::new(
                    draw_site::SHOWN_MONSTER_NO_MOVER,
                    format!("make_monster_visible: monster {id} has no movement model: {e}"),
                )
            })?
        } else {
            let unit_tag = FourCC(self.combat(i).unit.0.to_be_bytes());
            crate::Simulation::unit_movement_definition_with_world(
                &creation.mesh,
                unit_tag,
                creation.as_ref(),
                Some(self),
                self.formation_globals.gameplay_version,
            )
            .map_err(|e| {
                Unmodelled::new(
                    draw_site::NEW_MONSTER_AT_LOCATION_NO_TAGS,
                    format!("new_monster_at_location: monster {id} has no movement model: {e}"),
                )
            })?
        };
        let mut mover = EngineMover::new(def, m.position.0, m.position.1, m.facing);
        mover.place(&self.cells);
        mover.speed = m.speed;
        mover.monster_index = Some(i);
        mover.mode = MoveMode::from_byte(m.mode).unwrap_or(MoveMode::Idle);
        mover.animation_state = m.anim_state;
        mover.set_object_scale(m.object.scale);
        mover.passability.neighbours = m.neighbours;
        if mover.block.as_ref().is_some_and(|b| {
            b.site == draw_site::MOVE_CREATION_SPEED || b.site == draw_site::MOVE_DEFINITION_198
        }) {
            mover.block = None;
        }
        self.changed_movement(i, &mut mover)?;
        Ok(Some(mover))
    }

    pub(super) fn visible_group(
        &mut self,
        i: usize,
        rng: &mut EngineRng,
    ) -> Result<(), Unmodelled> {
        let m = &self.monsters[i];
        let def = &self.monster_definitions[m.definition];
        let group = self
            .marker_creation
            .as_ref()
            .and_then(|c| c.tag(*b"mons", def.tag))
            .and_then(|d| resolved_mons_group(&d, &self.catalog));
        if let Some(group) = group {
            let object = m.object.index;
            let desc = crate::projectile_groups::GroupDescriptor {
                flags: 0,
                group,
                shading_object: object,
                object,
                owner: i as i16,
                point: [m.position.0, m.position.1, m.object.z],
                magnitude: 0,
                velocity: [0; 3],
            };
            let mut w = crate::projectile_groups::EngineSpawn {
                world: self,
                rng,
                source: None,
                host: None,
            };
            crate::projectile_groups::new_projectile_group(&mut w, &desc)?;
        }
        self.monsters[i].flags_8 &= !0x40_0000;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn update_monster(
        &mut self,
        i: usize,
        mover: Option<&mut EngineMover>,
        rng: &mut EngineRng,
        terrain: Option<&MeshCells>,
        time: i32,
        actions: &mut Option<MapActions>,
        host: &mut dyn crate::engine_attack::CombatHost,
    ) -> Result<(), Unmodelled> {
        let seq_before = self.monster_creation_seq(i);
        let m = &self.monsters[i];
        if let Some(r) = &m.unmodelled {
            return Err(Unmodelled::new(
                draw_site::MONSTER_UNMODELLED,
                format!("monster {} ({}): {r}", m.identifier, m.index),
            ));
        }
        let mut idle = IdleSequences::of(&self.monster_definitions[m.definition]);
        let mut collection = m.object.collection;
        let Some(mv) = mover else {
            if self.pending_orders.iter().any(|o| o.monster == i) {
                return Err(Unmodelled::new(
                    draw_site::MONSTER_ORDERED_NO_MOVER,
                    format!(
                        "monster {} ({}): ordered by a map action without a movement model",
                        m.identifier, m.index
                    ),
                ));
            }
            if m.mode != 1 {
                return Err(Unmodelled::new(
                    draw_site::MONSTER_MODE_NO_MOVER,
                    format!(
                        "monster {} in mode {} without a movement model",
                        m.identifier, m.mode
                    ),
                ));
            }
            if m.flags & 0x40 != 0 {
                return Err(Unmodelled::new(
                    draw_site::MONSTER_RESET_NO_MOVER,
                    format!(
                        "monster {} ({}): mode-1 reset without a movement model",
                        m.identifier, m.index
                    ),
                ));
            }
            if m.flags_8 & 0x100 != 0 {
                return Err(Unmodelled::new(
                    draw_site::MONSTER_CONFUSED_NO_MOVER,
                    format!(
                        "monster {} ({}): confused without a movement model",
                        m.identifier, m.index
                    ),
                ));
            }
            let prev_def = self.monsters[i].definition;
            self.tick_artifact_timer(i, true, rng)?;
            if self.monsters[i].definition != prev_def {
                let m = &self.monsters[i];
                collection = m.object.collection;
                idle = IdleSequences::of(&self.monster_definitions[m.definition]);
            }
            let Self {
                monsters,
                collections,
                ..
            } = self;
            let headers = collections
                .get(&collection)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let m = &mut monsters[i];
            animate_object(&mut m.object, headers);
            idle_handler(m, idle, headers, rng)?;
            if self.monsters[i].identifier != 0 && self.monster_creation_seq(i) == seq_before {
                self.recharge_mana(i);
            }
            return Ok(());
        };
        let Some(mode) = MoveMode::from_byte(m.mode) else {
            return Err(Unmodelled::new(
                draw_site::MONSTER_MODE_NO_MOVER,
                format!("monster {} in mode {}", m.identifier, m.mode),
            ));
        };
        if let Some(b) = &mv.block
            && (mv.is_moving(m.flags) || m.mode != 1)
        {
            return Err(Unmodelled::new(
                b.site,
                format!("monster {}: {}", m.identifier, b.reason),
            ));
        }
        let Self {
            monsters,
            collections,
            ..
        } = self;
        let headers = collections
            .get(&collection)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let m = &mut monsters[i];
        animate_object(&mut m.object, headers);
        mv.velocity = m.object.velocity;
        mv.mode = mode;
        mv.frame_tick = m.object.tick;
        mv.ticks_per_frame = m.object.ticks_per_frame;
        mv.frame_advanced = m.object.anim_flags & 1 != 0;
        let mut hooks = WorldHooks {
            world: self,
            actions,
            rng,
            monster: i,
            time,
            host,
        };
        if !(8..=16).contains(&mode.byte()) {
            let needs_leg = hooks.world.monsters[i].flags & crate::engine_move::NEW_LEG != 0;
            if needs_leg && hooks.world.monsters[i].flags & 0x4000 != 0 {
                hooks.pick_up_leg_start(mv)?;
            } else if needs_leg && hooks.world.monsters[i].flags & 1 != 0 {
                hooks.engaged_leg_start(mv)?;
            } else {
                mv.start_leg_if_needed(&mut hooks)?;
            }
            if hooks.world.monsters[i].flags & 0x40 != 0 {
                let old = hooks.world.monsters[i].flags;
                mv.reset_to_idle(&mut hooks)?;
                if old & 0x80_0000 != 0 {
                    hooks.general_attack(mv)?;
                }
                hooks.world.monsters[i].flags &= !0x1040;
            }
        }
        let mode = hooks.world.monsters[i].mode;
        let count_down = mode <= 16 && (1u32 << mode) & 0x1fa7e != 0;
        if count_down && mv.pose_timer >= 0 {
            mv.pose_timer -= 1;
        }
        let prev_def = hooks.world.monsters[i].definition;
        let expiring = {
            let c = hooks.world.combat(i);
            c.special != -1
                && c.carried != -1
                && (c.artifact_timer == 0 || (count_down && c.artifact_timer == 1))
        };
        if expiring {
            hooks.with_mover_in_world(mv, |w, rng| w.tick_artifact_timer(i, count_down, rng))?;
        } else {
            hooks.world.tick_artifact_timer(i, count_down, hooks.rng)?;
        }
        if hooks.world.monsters[i].definition != prev_def {
            hooks.world.changed_movement(i, mv)?;
            let m = &hooks.world.monsters[i];
            collection = m.object.collection;
            idle = IdleSequences::of(&hooks.world.monster_definitions[m.definition]);
        }
        if hooks.world.monsters[i].flags_8 & 0x100 != 0 {
            hooks.update_confusion(mv)?;
        }
        match mv.mode {
            MoveMode::Idle => {
                let EngineWorld {
                    monsters,
                    collections,
                    ..
                } = &mut *hooks.world;
                let m = &mut monsters[i];
                // The headers are read only when a step or the sequence has just ended.
                if m.object.anim_flags & 5 != 0 {
                    let headers = collections
                        .get(&collection)
                        .map(Vec::as_slice)
                        .unwrap_or(&[]);
                    idle_handler(m, idle, headers, hooks.rng)?;
                }
            }
            MoveMode::Attacking => hooks.attack_handler(mv)?,
            MoveMode::Flinching => hooks.flinch_handler(mv)?,
            MoveMode::Knockback => hooks.knockback_handler(mv, terrain)?,
            MoveMode::Blocking => hooks.block_handler(mv)?,
            MoveMode::PickingUp => hooks.pick_up_handler(mv)?,
            MoveMode::Paralyzed => hooks.paralysis_handler(mv)?,
            MoveMode::LowVitality => hooks.low_vitality_handler(mv)?,
            MoveMode::Celebrating => hooks.celebrate_handler(mv)?,
            MoveMode::Taunting => hooks.taunt_handler(mv)?,
            MoveMode::Held => hooks.held_handler(mv)?,
            MoveMode::Stunned => hooks.stunned_handler(mv)?,
            _ => {
                mv.animation_state = hooks.world.monsters[i].anim_state;
                mv.handler(terrain, &mut hooks)?;
            }
        }
        if self.monsters[i].identifier == 0 || self.monster_creation_seq(i) != seq_before {
            return Ok(());
        }
        self.move_monster(i, (mv.x, mv.y));
        let m = &mut self.monsters[i];
        m.facing = mv.facing;
        m.object.velocity = mv.velocity;
        self.recharge_mana(i);
        Ok(())
    }

    pub(super) fn recharge_mana(&mut self, i: usize) {
        let def = &self.monster_definitions[self.monsters[i].definition].ai;
        let (max, rate) = (i32::from(def.word(0x214)), i32::from(def.word(0x216)));
        if max == 0 {
            return;
        }
        let gameplay = self.formation_globals.gameplay_version;
        let flags_8 = self.monsters[i].flags_8;
        let c = self.combat_mut(i);
        let mana = i32::from(c.mana);
        let new = if gameplay <= game_options::GAMEPLAY_1_3 {
            if max <= mana {
                return;
            }
            (mana + rate).min(max)
        } else if flags_8 & 0x200_0000 != 0 {
            return;
        } else if max > mana && rate > 0 {
            (mana + rate).min(max)
        } else if mana > 0 && rate < 0 {
            (mana + rate).max(0)
        } else {
            return;
        };
        c.mana = new as i16;
    }

    pub fn update_particle_clock(&mut self, rng: &mut EngineRng) {
        if let Some(p) = self.particles.as_mut() {
            p.update_clock(rng);
        }
    }

    pub fn particle_system_intensity(&self, point: [i32; 3]) -> Result<u16, Unmodelled> {
        crate::particles::particle_system_intensity(self.particles.as_ref(), point, self.mesh_cells)
    }

    pub fn update_wind(&mut self, rng: &mut EngineRng) -> Result<(), Unmodelled> {
        let Some(w) = self.wind.as_mut() else {
            return Ok(());
        };
        w.countdown -= 1;
        if w.countdown <= 0 {
            w.change(rng, draw_site::WIND_PERIOD);
        }
        w.approach();
        Ok(())
    }
}

impl EngineWorld {
    pub(super) fn lead_point(&self, t: usize, own: &crate::attack_ai::Own) -> Option<(i32, i32)> {
        let tm = &self.monsters[t];
        let v = tm.object.velocity;
        if v[0] == 0 && v[1] == 0 {
            return None;
        }
        let (tx, ty) = tm.position;
        let (dx, dy) = (
            tx.wrapping_sub(own.position.0),
            ty.wrapping_sub(own.position.1),
        );
        if dx.abs() > 0x27ff || dy.abs() > 0x27ff {
            return None;
        }
        let (w, h) = (self.cells.width, self.cells.height);
        let range = |c: i32, size: i32| -> (i32, i32) {
            let lo = if c <= 1 {
                0
            } else if c - 1 > size {
                size - 1
            } else {
                c - 2
            };
            let hi = if c < -2 {
                0
            } else if c + 1 >= size - 1 {
                size - 1
            } else {
                c + 2
            };
            (lo, hi)
        };
        let (x0, x1) = range(tx >> 9, w);
        let (y0, y1) = range(ty >> 9, h);
        let mask = u32::from(tm.impassable);
        let mut blocked = 0;
        for y in y0..=y1 {
            for x in x0..=x1 {
                let c = (y * w + x) as usize;
                if self.cells.models.get(c).copied().unwrap_or(-1) != -1 {
                    return None;
                }
                let f = u32::from(self.cells.flags.get(c).copied().unwrap_or(0));
                if ((mask >> ((f >> 4) & 0xf)) | (mask >> (f & 0xf))) & 1 != 0 {
                    blocked += 1;
                    if blocked > 3 {
                        return None;
                    }
                }
            }
        }
        let half = |c: i16| c.wrapping_sub(c / 2);
        let (vx, vy) = (i32::from(half(v[0])), i32::from(half(v[1])));
        if vx == 0 && vy == 0 {
            return None;
        }
        let (ex, ey) = (dx >> 3, dy >> 3);
        let s = i32::from(own.speed);
        let a = (vx * vx + vy * vy).wrapping_sub(s * s);
        let b = (2 * vx)
            .wrapping_mul(ex)
            .wrapping_add((2 * vy).wrapping_mul(ey));
        let disc = b.wrapping_mul(b).wrapping_sub(
            (ey.wrapping_mul(ey).wrapping_add(ex.wrapping_mul(ex))).wrapping_mul(4 * a),
        );
        if disc < 0 || a == 0 {
            return None;
        }
        let r = crate::projectiles::isqrt(disc as u32);
        let t1 = r.wrapping_sub(b) / (2 * a);
        let t2 = b.wrapping_neg().wrapping_sub(r) / (2 * a);
        let time = if t1 < 0 || (t2 >= 0 && t1 > t2) {
            t2
        } else {
            t1
        };
        if time <= 0 {
            return None;
        }
        let time = (time << 3).min(0x12c);
        let mut px = vx * time + tx;
        let mut py = vy * time + ty;
        let (mw, mh) = (self.mesh_cells.0 << 9, self.mesh_cells.1 << 9);
        px = if px < 0 {
            0
        } else if px >= mw {
            mw - 1
        } else {
            px
        };
        py = if py < 0 {
            0
        } else if py >= mh {
            mh - 1
        } else {
            py
        };
        Some((px, py))
    }
}

#[derive(Clone, Copy)]
pub(super) struct IdleSequences {
    idle: i16,
    seq_1c: i16,
    seq_1e: i16,
    seq_20: i16,
}

impl IdleSequences {
    pub(super) fn of(def: &MonsterDefinition) -> Self {
        Self {
            idle: def.idle_sequence,
            seq_1c: def.idle_sequence_1c,
            seq_1e: def.idle_sequence_1e,
            seq_20: def.idle_sequence_20,
        }
    }
}

pub(super) fn idle_handler(
    m: &mut EngineMonster,
    idle: IdleSequences,
    headers: &[SequenceHeader],
    rng: &mut EngineRng,
) -> Result<(), Unmodelled> {
    let flags = m.object.anim_flags;
    let (sequence, speed, state) = match m.anim_state {
        0x1b if flags & 4 != 0 => (idle.idle, 0x100, 0x1a),
        0x1d if flags & 4 != 0 => (idle.seq_1e, 0x100, 0x1c),
        0x1a | 0x1c if flags & 1 != 0 => {
            let current = m.object.sequence;
            let r = rng.draw(draw_site::IDLE_CHANCE);
            if r <= 0x3fff && idle.seq_1e != -1 {
                if m.anim_state == 0x1a {
                    (idle.seq_1c, 0x100, 0x1d)
                } else {
                    (idle.seq_20, 0x100, 0x1b)
                }
            } else {
                let r2 = rng.draw(draw_site::IDLE_SEQUENCE);
                (
                    i16::from(current),
                    (i32::from(r2) >> 9) + 0x300,
                    m.anim_state,
                )
            }
        }
        _ => return Ok(()),
    };
    m.anim_state = state;
    set_object_shape(
        &mut m.object,
        headers,
        i32::from(sequence),
        speed,
        0x21,
        rng,
    )
}
