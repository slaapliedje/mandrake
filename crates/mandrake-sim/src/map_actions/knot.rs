use super::*;

const QUEUE_LIMIT: usize = 16;
const KNOT_MAX_MODELS: usize = 5;
const KNOT_MAX_SUBJECTS: usize = 0x190;
const TYPE_MODELS: i16 = 0x10;

type WaveEntry = [i16; 3];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnotState {
    pub state: i16,
    pub action: i16,
    pub centre: (i32, i32),
    pub radius: i32,
    pub out: i32,
    pub time: i32,
    pub duration: i32,
    pub models: Vec<i16>,
    pub permutations: Vec<i16>,
    pub start: i16,
    pub incoming: [WaveEntry; QUEUE_LIMIT],
    pub incoming_count: i16,
    pub free: [WaveEntry; QUEUE_LIMIT],
    pub free_count: i16,
    pub next: i16,
    pub box_centre: i32,
    pub wave_box_centre: i32,
}

impl KnotState {
    fn push_incoming(&mut self, entry: WaveEntry) -> Result<(), Unmodelled> {
        let n = self.incoming_count as usize;
        if n >= QUEUE_LIMIT {
            return Err(Unmodelled::new(
                draw_site::KNOT_INCOMING_OVERFLOW,
                "knot incoming queue overflow",
            ));
        }
        self.incoming[n] = entry;
        self.incoming_count += 1;
        Ok(())
    }

    fn push_free(&mut self, entry: WaveEntry) -> Result<(), Unmodelled> {
        let n = self.free_count as usize;
        if n >= QUEUE_LIMIT {
            return Err(Unmodelled::new(
                draw_site::KNOT_FREE_OVERFLOW,
                "knot free queue overflow",
            ));
        }
        self.free[n] = entry;
        self.free_count += 1;
        Ok(())
    }

    fn pop_incoming(&mut self) {
        let n = (self.incoming_count as usize).clamp(1, QUEUE_LIMIT);
        self.incoming.copy_within(1..n, 0);
        self.incoming_count -= 1;
    }

    fn pop_free(&mut self) {
        let n = (self.free_count as usize).clamp(1, QUEUE_LIMIT);
        self.free.copy_within(1..n, 0);
        self.free_count -= 1;
    }
}

fn centre_of_points(points: &[(i32, i32)], box_centre: bool) -> ((i32, i32), i32) {
    if points.is_empty() {
        return ((-1, -1), 0);
    }
    let (mut x0, mut y0, mut x1, mut y1) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
    let (mut sx, mut sy) = (0i32, 0i32);
    for &(x, y) in points {
        x0 = x0.min(x);
        y0 = y0.min(y);
        x1 = x1.max(x);
        y1 = y1.max(y);
        sx = sx.wrapping_add(x);
        sy = sy.wrapping_add(y);
    }
    if box_centre {
        let cx = x1.wrapping_add(x0) / 2;
        let cy = y1.wrapping_add(y0) / 2;
        let (a, b) = (cx.wrapping_sub(x0), cy.wrapping_sub(y0));
        return ((cx, cy), if a < b { b } else { a });
    }
    let n = points.len() as i32;
    let (cx, cy) = (sx / n, sy / n);
    let mut r = x1.wrapping_sub(cx).max(cx.wrapping_sub(x0));
    r = r.max(cy.wrapping_sub(y0));
    r = r.max(y1.wrapping_sub(cy));
    ((cx, cy), r)
}

fn monsters_in_radius(world: &EngineWorld, centre: (i32, i32), radius: i32) -> Vec<i16> {
    let r2 = radius.wrapping_mul(radius);
    let mut out = Vec::new();
    for m in &world.monsters {
        if m.identifier == 0 || m.object.no_shape {
            continue;
        }
        let dx = m.position.0.wrapping_sub(centre.0);
        let dy = m.position.1.wrapping_sub(centre.1);
        if dx.wrapping_abs().max(dy.wrapping_abs()) >= radius {
            continue;
        }
        if dx.wrapping_mul(dx).wrapping_add(dy.wrapping_mul(dy)) >= r2 {
            continue;
        }
        if out.len() < 0x20 {
            out.push(m.identifier);
        }
    }
    out
}

fn model_centre_point(world: &EngineWorld, model_index: i16) -> Result<(i32, i32), Unmodelled> {
    let m = world
        .models
        .get(model_index as usize)
        .ok_or_else(|| Unmodelled::new(draw_site::KNOT_MODEL_MISSING, "knot model missing"))?;
    Ok((
        m.placement.position[0].wrapping_add(i32::from(m.geometry.origin[0])),
        m.placement.position[1].wrapping_add(i32::from(m.geometry.origin[1])),
    ))
}

fn unit_position(world: &EngineWorld, id: i16) -> Option<(i32, i32)> {
    let marker = world.unit_markers.iter().find(|u| u.identifier == id)?;
    if !marker.created {
        return Some(marker.point);
    }
    let m = world.monster_index_by_identifier(id as u16)?;
    Some(world.monsters[m].position)
}

fn translate_unit_marker(world: &mut EngineWorld, id: i16, delta: (i32, i32)) {
    if let Some(creation) = world.marker_creation.as_mut() {
        let creation = std::sync::Arc::make_mut(creation);
        if let Some(m) = creation
            .mesh
            .markers
            .iter_mut()
            .find(|m| m.marker_type == 3 && m.marker_id == id)
        {
            m.x = m.x.wrapping_add(delta.0);
            m.y = m.y.wrapping_add(delta.1);
        }
    }
    if let Some(u) = world.unit_markers.iter_mut().find(|u| u.identifier == id) {
        u.point.0 = u.point.0.wrapping_add(delta.0);
        u.point.1 = u.point.1.wrapping_add(delta.1);
    }
}

fn translate_monster_xy(world: &mut EngineWorld, m: usize, delta: (i32, i32)) {
    let link = world.next_cell_link();
    let mon = &mut world.monsters[m];
    mon.cell_link = link;
    mon.position.0 = mon.position.0.wrapping_add(delta.0);
    mon.position.1 = mon.position.1.wrapping_add(delta.1);
    let pos = mon.position;
    if let Some(Some(mv)) = world.movers.get_mut(m) {
        mv.x = pos.0;
        mv.y = pos.1;
    }
    world.invalidate_monster_index();
}

impl MapActions {
    pub(super) fn world_knot_action(
        &mut self,
        i: usize,
        ctx: &mut MapActionContext,
    ) -> Result<u32, Unmodelled> {
        let mut state = match self.knot_glo.get(&i) {
            Some(s) => s.clone(),
            None => match self.knot_initial(i, ctx)? {
                Some(s) => s,
                None => return Ok(4),
            },
        };
        let mut result = 0;
        match state.state {
            0 => {
                if state.out != 0 {
                    if state.next != -1 {
                        let next_idx = state.next as usize;
                        if next_idx != i
                            && let Some(mut other) = self.knot_glo.get(&next_idx).cloned()
                        {
                            self.handle_intra_knot(&mut state, &mut other, ctx)?;
                            self.knot_glo.insert(next_idx, other);
                        }
                    }
                } else if state.incoming_count != 0 {
                    if monsters_in_radius(ctx.world, state.centre, state.radius).is_empty() {
                        self.set_knot_state(&mut state, 1, ctx)?;
                        if state.start != -1 {
                            self.trigger(state.start as usize, ctx)?;
                        }
                    }
                } else if state.next == -1 {
                    result = 6;
                }
            }
            1 if ctx.time.wrapping_sub(state.time) > state.duration => {
                let entry = state.incoming[0];
                if entry[1] != -1 {
                    self.activate(Some(entry[1] as usize), ctx)?;
                }
                state.push_free(entry)?;
                state.pop_incoming();
                self.set_knot_state(&mut state, 0, ctx)?;
                if state.next != -1 {
                    state.out = 1;
                }
            }
            2 if ctx.time.wrapping_sub(state.time) > state.duration => {
                let entry = state.incoming[0];
                if entry[1] != -1 {
                    self.activate(Some(entry[1] as usize), ctx)?;
                }
                let to = entry[2];
                if to != -1
                    && (to as usize) != i
                    && let Some(mut dest) = self.knot_glo.get(&(to as usize)).cloned()
                {
                    dest.push_incoming(entry)?;
                    self.knot_glo.insert(to as usize, dest);
                } else {
                    state.push_free(entry)?;
                }
                state.pop_incoming();
                state.out = 0;
                self.set_knot_state(&mut state, 0, ctx)?;
            }
            _ => {}
        }
        self.knot_glo.insert(i, state);
        Ok(result)
    }

    fn knot_initial(
        &self,
        i: usize,
        ctx: &MapActionContext,
    ) -> Result<Option<KnotState>, Unmodelled> {
        let mode_ids = self.combined(i, b"mode", TYPE_MODELS, KNOT_MAX_MODELS);
        let mut models = Vec::new();
        for id in mode_ids {
            let idx = ctx.world.model_identifier_to_model_index(id as i16);
            if idx != -1 {
                models.push(idx);
            }
        }
        let anim_ids = self.combined(i, b"anim", TYPE_MODEL_ANIMATION, KNOT_MAX_MODELS);
        for anim_idx in ctx.world.model_animations.indexes(&anim_ids) {
            models.push(ctx.world.model_animations.animations[anim_idx].model);
        }
        if models.is_empty() {
            return Ok(None);
        }
        let mut points = Vec::with_capacity(models.len());
        let mut permutations = Vec::with_capacity(models.len());
        for &m in &models {
            points.push(model_centre_point(ctx.world, m)?);
            permutations.push(ctx.world.models[m as usize].permutation);
        }
        let box_centre = i32::from(self.find(i, ITER_EMPTY, b"knce", Some(TYPE_FLAG)).is_some());
        let wave_box_centre =
            i32::from(self.find(i, ITER_EMPTY, b"wace", Some(TYPE_FLAG)).is_some());
        let (mut centre, mut radius) = centre_of_points(&points, box_centre != 0);
        if let Some(r) = self.indexed(i, b"radi", TYPE_DISTANCE, 0) {
            radius = r;
        }
        if let Some(c) = self.indexed_point(i, b"cent", 0) {
            centre = c;
        }
        let mut out = i32::from(self.find(i, ITER_EMPTY, b"_out", Some(TYPE_FLAG)).is_some());
        let next = self
            .indexed(i, b"next", TYPE_ACTIONS, 0)
            .and_then(|id| self.index_of(id))
            .map_or(-1, |j| j as i16);

        let mut state = KnotState {
            state: 0,
            action: i as i16,
            centre,
            radius,
            out,
            time: 0,
            duration: 0,
            models,
            permutations,
            start: -1,
            incoming: [[0; 3]; QUEUE_LIMIT],
            incoming_count: 0,
            free: [[0; 3]; QUEUE_LIMIT],
            free_count: 0,
            next,
            box_centre,
            wave_box_centre,
        };

        let mut ok = true;
        match self.find(i, 0, b"wave", Some(TYPE_ACTIONS)) {
            Some(p) => {
                let count = p.count.max(0) as usize;
                for k in 0..count {
                    let Some(w_id) = self.indexed(i, b"wave", TYPE_ACTIONS, k) else {
                        continue;
                    };
                    let Some(wave) = self.index_of(w_id) else {
                        continue;
                    };
                    let acow = self
                        .indexed(i, b"acow", TYPE_ACTIONS, k)
                        .and_then(|id| self.index_of(id))
                        .map_or(-1, |j| j as i16);
                    let entry = [wave as i16, acow, 0];
                    if state.next == -1 {
                        state.push_incoming(entry)?;
                    } else {
                        state.push_free(entry)?;
                    }
                }
            }
            None if out == 0 => ok = false,
            None => {}
        }

        match self.indexed(i, b"dura", TYPE_FIXED, 0) {
            Some(d) => {
                let v = d.wrapping_mul(0x1e);
                let rounded = if v < 0 { v.wrapping_add(0xffff) } else { v };
                state.duration = rounded >> 16;
            }
            None => ok = false,
        }

        if let Some(st_id) = self.indexed(i, b"strt", TYPE_ACTIONS, 0) {
            state.start = self.index_of(st_id).map_or(-1, |j| j as i16);
        }
        if state.next != -1 {
            out = 1;
            state.out = out;
        }
        Ok(ok.then_some(state))
    }

    fn handle_intra_knot(
        &mut self,
        state: &mut KnotState,
        other: &mut KnotState,
        ctx: &mut MapActionContext,
    ) -> Result<(), Unmodelled> {
        if state.state != 0 || other.state != 0 || state.free_count == 0 || other.free_count == 0 {
            return Ok(());
        }
        let ins = monsters_in_radius(ctx.world, state.centre, state.radius);
        let inn = monsters_in_radius(ctx.world, other.centre, other.radius);
        if ins.is_empty() && inn.is_empty() {
            return Ok(());
        }
        for (knot, ids) in [(&mut *state, ins), (&mut *other, inn)] {
            let wave = knot.free[0][0] as usize;
            let values: Vec<i32> = ids.into_iter().map(i32::from).collect();
            self.set_param(wave, b"subj", TYPE_MONSTERS, values);
            knot.free[0][2] = knot.next;
            let entry = knot.free[0];
            knot.push_incoming(entry)?;
            knot.pop_free();
        }
        self.set_knot_state(state, 2, ctx)?;
        self.set_knot_state(other, 2, ctx)
    }

    fn set_knot_state(
        &self,
        state: &mut KnotState,
        next_state: i16,
        ctx: &mut MapActionContext,
    ) -> Result<(), Unmodelled> {
        let mut models_effect: Option<(i16, i16)> = None;
        match next_state {
            0 => models_effect = Some((0, 1)),
            1 => {
                let wave = state.incoming[0][0];
                if wave != -1 {
                    let ids =
                        self.combined(wave as usize, b"subj", TYPE_MONSTERS, KNOT_MAX_SUBJECTS);
                    if !ids.is_empty() {
                        let mut points = Vec::new();
                        for &id in &ids {
                            if let Some(p) = unit_position(ctx.world, id as i16) {
                                points.push(p);
                            }
                        }
                        let (wave_centre, _) =
                            centre_of_points(&points, state.wave_box_centre != 0);
                        let delta = (
                            state.centre.0.wrapping_sub(wave_centre.0),
                            state.centre.1.wrapping_sub(wave_centre.1),
                        );
                        for &id in &ids {
                            let id = id as i16;
                            let Some(created) = ctx
                                .world
                                .unit_markers
                                .iter()
                                .find(|u| u.identifier == id)
                                .map(|u| u.created)
                            else {
                                continue;
                            };
                            if created {
                                let Some(m) = ctx.world.monster_index_by_identifier(id as u16)
                                else {
                                    continue;
                                };
                                translate_monster_xy(ctx.world, m, delta);
                            } else {
                                translate_unit_marker(ctx.world, id, delta);
                            }
                            ctx.world.make_monster_visible(id, 1, ctx.rng, ctx.time)?;
                            models_effect = Some((4, state.duration as i16));
                        }
                    }
                }
            }
            2 => {
                let wave = state.incoming[0][0];
                if wave != -1 {
                    let ids =
                        self.combined(wave as usize, b"subj", TYPE_MONSTERS, KNOT_MAX_SUBJECTS);
                    if !ids.is_empty() {
                        for &id in &ids {
                            ctx.world.make_monster_invisible_with_mode(
                                id as i16, 1, ctx.rng, ctx.time,
                            )?;
                        }
                        models_effect = Some((4, state.duration as i16));
                    }
                }
            }
            _ => {}
        }
        if let Some((add, duration)) = models_effect {
            for (k, &model) in state.models.iter().enumerate() {
                // Original engine zero-initializes the descriptor rather than setting -1 sentinels.
                let descriptor = crate::model_effects::ModelEffectDescriptor {
                    flags: 0,
                    duration,
                    yaw: 0,
                    pitch: 0,
                    new_permutation: i32::from(state.permutations[k]) + i32::from(add),
                    permutation: 0,
                    material: 0,
                    material_final: 0,
                    scale: [0; 2],
                    origin: [0; 3],
                    projectile: 0,
                };
                crate::model_effects::new_model_effect(ctx.world, model, -1, &descriptor, ctx.rng)?;
            }
        }
        state.state = next_state;
        state.time = ctx.time;
        Ok(())
    }
}
