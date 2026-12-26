use super::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineObject {
    pub index: i32,
    pub identifier: i16,
    pub collection: FourCC,
    pub sequence: u8,
    pub no_shape: bool,
    pub frame: i8,
    pub tick: i8,
    pub ticks_per_frame: i8,
    pub view: u8,
    pub sub_kind: u8,
    pub sub_count: u8,
    pub sub_limit: u8,
    pub anim_flags: u8,
    pub anim_sounds: Option<AnimSounds>,
    pub scale: i32,
    pub vitality: i32,
    pub max_vitality: i32,
    pub permutation: i16,
    pub shading_slot: u8,
    pub core: Option<FourCC>,
    pub colour_row: Option<(FourCC, i16)>,
    pub velocity: [i16; 3],
    pub flags: u32,
    pub kind: u8,
    pub owner: i16,
    pub z: i32,
    pub charges: i16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AnimSounds {
    pub sequence: u8,
    pub first: bool,
    pub key: bool,
    pub last: bool,
}

impl EngineObject {
    pub fn new(index: i32, collection: FourCC) -> Self {
        Self {
            index,
            identifier: 0,
            collection,
            sequence: 0xff,
            no_shape: false,
            frame: 0,
            tick: 0,
            ticks_per_frame: 0,
            view: 0,
            sub_kind: 0,
            sub_count: 0,
            sub_limit: 0,
            anim_flags: 0,
            anim_sounds: None,
            scale: 0,
            vitality: 0,
            max_vitality: 0,
            permutation: 0,
            shading_slot: 0,
            core: None,
            colour_row: None,
            velocity: [0; 3],
            flags: 0,
            kind: 0,
            owner: -1,
            z: 0,
            charges: -1,
        }
    }

    pub fn bounds(&self, headers: &[SequenceHeader]) -> Option<(i16, i16, i16)> {
        if self.sequence == 0xff {
            return None;
        }
        self.bounds_of_header(get_sequence(headers, i32::from(self.sequence)).copied())
    }

    pub(crate) fn bounds_of_header(
        &self,
        header: Option<SequenceHeader>,
    ) -> Option<(i16, i16, i16)> {
        if self.sequence == 0xff {
            return None;
        }
        let b = header?.world_bounds;
        let f = |v: i16| ((i32::from(v) * self.scale) >> 8) as i16;
        Some((f(b.half_width), f(b.bottom), f(b.top)))
    }
}

pub fn set_object_shape(
    obj: &mut EngineObject,
    headers: &[SequenceHeader],
    sequence: i32,
    speed: i32,
    flags: u32,
    rng: &mut EngineRng,
) -> Result<(), Unmodelled> {
    if sequence == -1 {
        obj.no_shape = true;
        return Ok(());
    }
    let header = get_sequence(headers, sequence).copied();
    set_object_shape_header(obj, header, sequence, speed, flags, rng)
}

pub(crate) fn set_object_shape_header(
    obj: &mut EngineObject,
    header: Option<SequenceHeader>,
    sequence: i32,
    speed: i32,
    flags: u32,
    rng: &mut EngineRng,
) -> Result<(), Unmodelled> {
    if sequence == -1 {
        obj.no_shape = true;
        return Ok(());
    }
    let h = header.ok_or_else(|| {
        Unmodelled::new(
            draw_site::OBJECT_SHAPE_NO_SEQUENCES,
            "collection without sequences",
        )
    })?;
    if sequence != i32::from(obj.sequence) || flags & 0x20 != 0 {
        obj.sequence = sequence as u8;
        obj.view = if flags & 8 != 0 {
            rng.draw_mod(draw_site::OBJECT_SHAPE_VIEW, i32::from(h.number_of_views))? as u8
        } else {
            0
        };
        let tpf = ((i32::from(h.ticks_per_frame) * speed) >> 8) as i8;
        obj.ticks_per_frame = if tpf <= 0 { 1 } else { tpf };
        obj.frame = if flags & 0x10 != 0 {
            h.effective_loop_frame() as u8 as i8
        } else if flags & 1 != 0 {
            rng.draw_mod(draw_site::OBJECT_SHAPE_FRAME, i32::from(h.frames_per_view))? as i8
        } else {
            0
        };
        obj.tick = if flags & 2 != 0 && h.ticks_per_frame != 0 {
            rng.draw_mod(draw_site::OBJECT_SHAPE_TICK, i32::from(h.ticks_per_frame))? as i8
        } else {
            0
        };
        obj.anim_flags = 0;
    }
    let kind = h.field_24 as u8;
    let limit = ((speed * i32::from(h.field_26)) >> 8).max(1);
    if obj.sub_kind.wrapping_sub(5) > 2 {
        obj.sub_kind = kind;
        obj.sub_limit = limit as u8;
        obj.sub_count = if flags & 4 != 0 {
            rng.draw_mod(draw_site::OBJECT_SHAPE_LIMIT, limit)? as u8
        } else {
            0
        };
    }
    obj.no_shape = false;
    Ok(())
}

pub fn equalize_sequence_collision_rectangles(headers: &mut [SequenceHeader], from: i16, to: i16) {
    if from == -1 || to == -1 || headers.is_empty() {
        return;
    }
    let at = |i: i16| {
        let i = i as u16 as usize;
        if i < headers.len() { i } else { 0 }
    };
    let b = headers[at(from)].world_bounds;
    headers[at(to)].world_bounds = b;
}

pub fn equalize_monster_sequences(
    mons: &[u8],
    headers: &mut [SequenceHeader],
) -> Result<(), Unmodelled> {
    if mons.len() < 0x224 {
        return Err(Unmodelled::new(
            draw_site::EQUALIZE_MONS_SHORT,
            "mons too short",
        ));
    }
    let bit2 = mons[0x198] & 2 != 0;
    let count = headers.len() as i32;
    let verify = |s: i16, site: u32| {
        if s == -1 || (s >= 0 && i32::from(s) < count) {
            Ok(())
        } else {
            Err(Unmodelled::new(
                site,
                format!("sequence {s} of {count} (verify_sequence_index fails the postprocess)"),
            ))
        }
    };
    let idle = be_i16(mons, 0x08);
    let attacks = be_i16(mons, 0x88);
    let attack_sequence = |k: i32, j: usize| be_i16(mons, 0x8c + 0x40 * k as usize + 0x0e + 8 * j);
    for k in 0..i32::from(attacks.max(0)) {
        for j in 0..4 {
            let seq = attack_sequence(k, j);
            verify(seq, draw_site::EQUALIZE_ATTACK_SEQUENCE)?;
            if !bit2 {
                equalize_sequence_collision_rectangles(headers, idle, seq);
            }
        }
    }
    for i in 0..=18i32 {
        let seq = be_i16(mons, 0x08 + 2 * i as usize);
        verify(seq, draw_site::EQUALIZE_SEQUENCE)?;
        if i == 0 || seq == -1 {
            continue;
        }
        if bit2 {
            if i == 0x10 {
                continue;
            }
            let n = i32::from(attacks);
            if n > 0 && (0..n).any(|k| (0..4).any(|j| i32::from(attack_sequence(k, j)) == i)) {
                continue;
            }
        }
        equalize_sequence_collision_rectangles(headers, idle, seq);
    }
    Ok(())
}

pub fn equalize_collection_for_palette(
    mesh: &MeshTag,
    tags: &dyn TagSource,
    collection: FourCC,
    headers: &mut [SequenceHeader],
) -> Result<Option<Unmodelled>, Unmodelled> {
    let mut defs: Vec<(FourCC, Vec<u8>)> = Vec::new();
    for p in mesh.palettes.iter().filter(|p| p.marker_type == 3) {
        let Some(unit) = tags.tag(*b"unit", p.tag_id).filter(|u| u.len() >= 8) else {
            continue;
        };
        let mons = fourcc(&unit, 0);
        if defs.iter().any(|(m, _)| *m == mons) {
            continue;
        }
        let Some(data) = tags.tag(*b"mons", mons).filter(|d| d.len() >= 0x224) else {
            continue;
        };
        if fourcc(&data, 4) == collection {
            defs.push((mons, data));
        }
    }
    let apply = |order: &[usize], h: &mut [SequenceHeader]| -> Result<(), Unmodelled> {
        for &k in order {
            let (mons, data) = &defs[k];
            equalize_monster_sequences(data, h)
                .map_err(|e| Unmodelled::new(e.site, format!("mons {mons}: {}", e.reason)))?;
        }
        Ok(())
    };
    let palette_order: Vec<usize> = (0..defs.len()).collect();
    let mut result = headers.to_vec();
    apply(&palette_order, &mut result)?;
    let mut dependent = defs.len() > 7;
    if defs.len() > 1 && !dependent {
        let mut order = palette_order.clone();
        let mut c = vec![0usize; order.len()];
        let mut i = 0;
        while i < order.len() && !dependent {
            if c[i] < i {
                order.swap(if i % 2 == 0 { 0 } else { c[i] }, i);
                let mut h = headers.to_vec();
                apply(&order, &mut h)?;
                dependent = h
                    .iter()
                    .zip(&result)
                    .any(|(a, b)| a.world_bounds != b.world_bounds);
                c[i] += 1;
                i = 0;
            } else {
                c[i] = 0;
                i += 1;
            }
        }
    }
    headers.copy_from_slice(&result);
    Ok(dependent.then(|| {
        let names: Vec<String> = defs.iter().map(|(m, _)| m.to_string()).collect();
        Unmodelled::new(
            draw_site::EQUALIZE_COLLECTION_RECTANGLES,
            format!(
                "collection {collection}: the mons postprocess of {} gives different collision rectangles in different orders; their palette order is assumed",
                names.join(", ")
            ),
        )
    }))
}

pub fn animate_object(obj: &mut EngineObject, headers: &[SequenceHeader]) {
    if obj.no_shape {
        return;
    }
    let Some(h) = get_sequence(headers, i32::from(obj.sequence)) else {
        return;
    };
    let r9 = i32::from(obj.ticks_per_frame);
    let mut frame = i32::from(obj.frame);
    let mut tick = i32::from(obj.tick);
    let mut flags = 0u8;
    let first = r9 > 0 && frame == 0 && tick == 0;
    if r9 > 0 {
        if tick >= r9 {
            tick = 1;
        } else {
            tick += 1;
        }
        if r9 <= tick {
            if obj.flags & 0x8_0000 != 0 {
                frame -= 1;
                if frame >= 0 {
                    flags = if i32::from(h.key_frame) == frame {
                        3
                    } else {
                        1
                    };
                } else {
                    frame = i32::from(h.frames_per_view) - 1;
                    flags = if i32::from(h.key_frame) == frame {
                        7
                    } else {
                        5
                    };
                }
            } else {
                frame += 1;
                if frame < i32::from(h.frames_per_view) {
                    flags = if i32::from(h.key_frame) == frame {
                        3
                    } else {
                        1
                    };
                } else {
                    frame = i32::from(h.effective_loop_frame());
                    flags = if i32::from(h.key_frame) == frame {
                        7
                    } else {
                        5
                    };
                }
            }
        }
    }
    obj.frame = frame as i8;
    obj.tick = tick as i8;
    if obj.sub_kind != 0 {
        obj.sub_count = obj.sub_count.wrapping_add(1);
        if (obj.sub_count as i8) > (obj.sub_limit as i8) {
            match obj.sub_kind {
                6 => obj.sub_count = obj.sub_limit,
                5 => {
                    obj.sub_kind = 7;
                    obj.sub_limit = (((obj.index * 81) & 0x3f) + 0x3c) as u8;
                    flags |= 8;
                    obj.sub_count = 0;
                }
                _ => {
                    flags |= 8;
                    obj.sub_count = 0;
                }
            }
        }
    }
    obj.anim_flags = flags;
    if first || flags & 6 != 0 {
        obj.anim_sounds = Some(AnimSounds {
            sequence: obj.sequence,
            first,
            key: flags & 2 != 0,
            last: flags & 4 != 0,
        });
    }
}

impl EngineWorld {
    pub fn collection_core(&self, collection: FourCC) -> Option<FourCC> {
        self.collection_table0_cores.get(&collection).copied()
    }

    pub(crate) fn monster_colour_row(&self, i: usize) -> Option<(FourCC, i16)> {
        let m = self.monsters.get(i)?;
        if let Some(s) = self.morphed_units.get(&i) {
            Some((s.unit, m.owner))
        } else {
            let (tag, player) = self.combat(i).unit;
            (tag != 0).then_some((FourCC::new(tag.to_be_bytes()), player))
        }
    }

    pub(crate) fn solid_copies(&self) -> impl Iterator<Item = &FadeRecord> {
        self.fade_records.iter().filter(|r| {
            r.host == FadeRecord::NO_HOST && !r.object.no_shape && r.object.flags & 0x400 != 0
        })
    }

    pub(crate) fn solid_projectile_objects(
        &self,
    ) -> impl Iterator<Item = (u64, crate::pathfinding::ObjectView)> + '_ {
        (self.solid_views(
            self.projectile_records.iter().map(|p| &**p),
            &self.dormant_objects,
        ))
        .chain(self.solid_elsewhere.iter().copied())
    }

    pub(crate) fn solid_views<'a>(
        &'a self,
        records: impl Iterator<Item = &'a crate::projectiles::FlightProjectile> + 'a,
        dormant: &'a [crate::flight::DormantObject],
    ) -> impl Iterator<Item = (u64, crate::pathfinding::ObjectView)> + 'a {
        let view = |o: &EngineObject, position: [i32; 3], facing: u16, owner: i16, kind: u8| {
            let (radius, low, high) = o.bounds(self.headers(o.collection)).unwrap_or((0, 0, 0));
            crate::pathfinding::ObjectView {
                index: o.index as i16,
                identifier: o.identifier as u16,
                flags: o.flags,
                position: (position[0], position[1]),
                facing,
                radius,
                bounds_low: low,
                bounds_high: high,
                owner,
                kind,
                z: position[2],
            }
        };
        let solid = |o: &EngineObject| !o.no_shape && o.flags & 0x600 == 0x400;
        let records = records.filter_map(move |p| {
            let o = p.shape.as_ref().filter(|o| solid(o))?;
            let at = [p.object.x, p.object.y, p.object.z];
            Some((p.cell_link, view(o, at, p.facing, p.index as i16, 3)))
        });
        let resting = (dormant.iter())
            .filter(move |d| solid(&d.object))
            .map(move |d| {
                let o = &d.object;
                (d.cell_link, view(o, d.position, d.facing, o.owner, o.kind))
            });
        records.chain(resting)
    }
}
