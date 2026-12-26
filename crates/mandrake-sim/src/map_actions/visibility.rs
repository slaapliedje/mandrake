use super::*;

pub(crate) struct FadeCopy {
    pub(crate) sub_kind: u8,
    pub(crate) ticks: u8,
    pub(crate) countdown: u16,
    pub(crate) group: Option<FourCC>,
    pub(crate) monster: Option<usize>,
    pub(crate) hide_on_countdown: bool,
    pub(crate) zero_tpf: bool,
}

impl EngineWorld {
    pub fn make_monster_visible(
        &mut self,
        identifier: i16,
        mode: i16,
        rng: &mut EngineRng,
        time: i32,
    ) -> Result<Option<usize>, Unmodelled> {
        let Some(creation) = self.marker_creation.clone() else {
            return Err(Unmodelled::new(
                crate::draw_site::SHOW_MONSTER_NO_MARKERS,
                format!("make_monster_visible({identifier}) without the load's markers"),
            ));
        };
        let Some(marker) = creation.unit_marker(identifier) else {
            return Ok(None);
        };
        let created = self
            .unit_markers
            .iter()
            .any(|u| u.identifier == identifier && u.created);
        let monster = if created {
            self.monster_index_by_identifier(identifier as u16)
        } else {
            let mut m = marker.clone();
            m.flags &= !1;
            self.new_monster_from_marker(&creation, &m, rng)?
        };
        if let Some(i) = monster {
            if created {
                let mon = &mut self.monsters[i];
                mon.flags &= !0x4000_0000;
                mon.object.no_shape = false;
                if !self.ambient_local_groups.contains_key(&i) {
                    self.start_monster_ambient_local_group(i);
                }
            }
            if !self.movers.is_empty() {
                self.ensure_mover(i)?;
            }
            if mode != -1 && marker.flags & 8 == 0 {
                match mode {
                    0 => self.visible_mode_0(i, marker, &creation, rng)?,
                    1..=3 => self.visible_fade(i, mode, rng)?,
                    _ => {}
                }
            }
            self.visible_group_flag(i, marker, &creation);
            self.shown_monsters.push(i);
        }
        self.log_visible(time, identifier, monster, rng);
        Ok(monster)
    }

    pub(super) fn visible_group_flag(
        &mut self,
        i: usize,
        marker: &mandrake_tag::MarkerEntry,
        creation: &crate::engine_rng::MarkerCreation,
    ) {
        let def = &self.monster_definitions[self.monsters[i].definition];
        if self.formation_globals.gameplay_version > game_options::GAMEPLAY_1_5_1
            && marker.flags & 8 == 0
            && def.flags & 0x1000_0000 != 0
            && creation
                .tag(*b"mons", def.tag)
                .and_then(|d| crate::engine_rng::resolved_mons_group(&d, &self.catalog))
                .is_some()
        {
            self.monsters[i].flags_8 |= 0x40_0000;
        }
    }

    pub fn has_unit_marker(&self, id: i16) -> Result<bool, Unmodelled> {
        let Some(creation) = self.marker_creation.as_ref() else {
            return Err(Unmodelled::new(
                crate::draw_site::MARKER_WITHOUT_LOAD_MARKERS,
                format!("get_marker_by_identifier(3, {id}) without the load's markers"),
            ));
        };
        Ok(creation.unit_marker(id).is_some())
    }

    pub fn raise_unit_marker(&mut self, id: i16, dz: i32) -> (i32, i32, i32) {
        let creation = std::sync::Arc::make_mut(
            self.marker_creation
                .as_mut()
                .expect("raise_unit_marker after has_unit_marker"),
        );
        let m = creation
            .unit_marker_mut(id)
            .expect("raise_unit_marker after has_unit_marker");
        m.z = m.z.wrapping_add(dz);
        (m.x, m.y, m.z)
    }

    pub(super) fn log_visible(
        &self,
        time: i32,
        identifier: i16,
        monster: Option<usize>,
        rng: &EngineRng,
    ) {
        VISIBLE_LOG.with(|l| {
            if let Some(log) = l.borrow_mut().as_mut() {
                let m = monster.map(|i| &self.monsters[i]);
                log.push(VisibleRun {
                    time,
                    identifier,
                    monster: monster.map_or(-1, |i| i as i32),
                    object: m.map_or(-1, |m| m.object.index),
                    flags: m.map_or(0, |m| m.flags),
                    flags_8: m.map_or(0, |m| m.flags_8),
                    rng: rng.rng.state,
                });
            }
        });
    }

    pub(super) fn visible_mode_0(
        &mut self,
        i: usize,
        marker: &mandrake_tag::MarkerEntry,
        creation: &crate::engine_rng::MarkerCreation,
        rng: &mut EngineRng,
    ) -> Result<(), Unmodelled> {
        let def = &self.monster_definitions[self.monsters[i].definition];
        let group = creation
            .tag(*b"mons", def.tag)
            .and_then(|d| crate::engine_rng::resolved_mons_group(&d, &self.catalog));
        if let Some(group) = group {
            let m = &self.monsters[i];
            let source = crate::projectile_groups::EngineSpawn::monster_object(
                self, i, m.position, m.facing,
            );
            let desc = crate::projectile_groups::GroupDescriptor {
                flags: 0,
                group,
                shading_object: source.index,
                object: source.index,
                owner: i as i16,
                point: [marker.x, marker.y, marker.z],
                magnitude: 0,
                velocity: [0; 3],
            };
            let mut w = crate::projectile_groups::EngineSpawn {
                world: &mut *self,
                rng: &mut *rng,
                source: Some(source),
                host: None,
            };
            crate::projectile_groups::new_projectile_group(&mut w, &desc)?;
        }
        self.visible_hide(i);
        Ok(())
    }

    pub(super) fn visible_hide(&mut self, i: usize) {
        let gameplay = self.formation_globals.gameplay_version;
        let (x, y) = self.monsters[i].position;
        let height =
            i32::from(self.mesh_height(x, y, mandrake_tag::MeshHeightMode::Physical) as i16);
        let mon = &mut self.monsters[i];
        mon.object.flags |= 0x10;
        mon.object.no_shape = true;
        mon.flags |= 0x4200_0000;
        if gameplay > game_options::GAMEPLAY_1_7 {
            mon.flags &= !0x19;
            let c = self.combat_mut(i);
            c.target = -1;
            c.attacker = -1;
            c.pending = -1;
            c.held_unit = -1;
        }
        self.monsters[i].object.z = height;
        if gameplay > game_options::GAMEPLAY_1_6 {
            self.monsters[i].object.z = self.monster_location_height(i, (x, y));
        }
    }

    pub(crate) fn push_fade_copy(&mut self, m: usize, index: i32, identifier: i16, copy: FadeCopy) {
        let record = self.new_fade_record_index();
        let mut object = self.monsters[m].object.clone();
        object.colour_row = self.monster_colour_row(m);
        object.index = index;
        object.identifier = identifier;
        object.flags = self.duplicate_flags(m);
        object.sub_kind = copy.sub_kind;
        object.sub_count = 0;
        object.sub_limit = copy.ticks;
        object.kind = 5;
        object.owner = record as i16;
        if copy.hide_on_countdown && copy.countdown != 0 {
            object.no_shape = true;
        }
        if copy.zero_tpf {
            object.ticks_per_frame = 0;
        }
        let cell_link = self.copy_cell_link(self.monsters[m].cell_link);
        self.fade_records.push(crate::engine_rng::FadeRecord {
            index: record,
            host: crate::engine_rng::FadeRecord::NO_HOST,
            object,
            position: self.monsters[m].position,
            facing: self.monsters[m].facing,
            cell_link,
            countdown: copy.countdown,
            group: copy.group,
            monster: copy.monster,
        });
    }

    pub(crate) fn spawn_afterimage(&mut self, m: usize) -> Result<(), Unmodelled> {
        let gameplay = self.formation_globals.gameplay_version;
        if gameplay <= 0x6b5 {
            return Err(Unmodelled::new(
                crate::draw_site::FADE_PARASITE_OLD_GAMEPLAY,
                format!("fade_object of gameplay {gameplay:#x}"),
            ));
        }
        let (index, identifier) = self.new_object_datum();
        if self.monsters[m].object.no_shape {
            if gameplay > game_options::GAMEPLAY_1_3 {
                self.free_objects.insert(index);
            }
        } else {
            self.push_fade_copy(
                m,
                index,
                identifier,
                FadeCopy {
                    sub_kind: 1,
                    ticks: 60,
                    countdown: 0,
                    group: None,
                    monster: None,
                    hide_on_countdown: false,
                    zero_tpf: false,
                },
            );
        }
        Ok(())
    }

    pub(super) fn visible_fade(
        &mut self,
        i: usize,
        mode: i16,
        rng: &mut EngineRng,
    ) -> Result<(), Unmodelled> {
        let gameplay = self.formation_globals.gameplay_version;
        if gameplay <= 0x6b5 {
            return Err(Unmodelled::new(
                crate::draw_site::FADE_PARASITE_OLD_GAMEPLAY,
                format!("fade_object of gameplay {gameplay:#x}"),
            ));
        }
        let (group, ticks, site) = match mode {
            1 => (Some(*b"inti"), 30, crate::draw_site::VISIBLE_FADE_MODE_1),
            2 => (Some(*b"inte"), 60, crate::draw_site::VISIBLE_FADE_MODE_2),
            _ => (None, 30, crate::draw_site::VISIBLE_FADE),
        };
        let group = group
            .map(FourCC::new)
            .filter(|g| self.catalog.groups.contains_key(g));
        let (index, identifier) = self.new_object_datum();
        let r = i32::from(rng.draw(site));
        let countdown = ((r * 60) >> 16) as u16;
        self.push_fade_copy(
            i,
            index,
            identifier,
            FadeCopy {
                sub_kind: 2,
                ticks,
                countdown,
                group,
                monster: Some(i),
                hide_on_countdown: true,
                zero_tpf: false,
            },
        );
        self.visible_hide(i);
        Ok(())
    }

    pub(super) fn invisible_fade(
        &mut self,
        m: usize,
        group: [u8; 4],
        ticks: u8,
        rng: &mut EngineRng,
    ) -> Result<(), Unmodelled> {
        let gameplay = self.formation_globals.gameplay_version;
        if gameplay <= 0x6b5 {
            return Err(Unmodelled::new(
                crate::draw_site::FADE_PARASITE_OLD_GAMEPLAY,
                format!("fade_object of gameplay {gameplay:#x}"),
            ));
        }
        let group = Some(FourCC::new(group)).filter(|g| self.catalog.groups.contains_key(g));
        let (index, identifier) = self.new_object_datum();
        if self.monsters[m].object.no_shape {
            self.free_objects.insert(index);
            return Ok(());
        }
        let r = i32::from(rng.draw(crate::draw_site::FADE_COPY_PAUSE));
        let countdown = ((r * 30) >> 16) as u16;
        self.push_fade_copy(
            m,
            index,
            identifier,
            FadeCopy {
                sub_kind: 1,
                ticks,
                countdown,
                group,
                monster: None,
                hide_on_countdown: false,
                zero_tpf: true,
            },
        );
        Ok(())
    }

    pub fn make_monster_invisible_with_mode(
        &mut self,
        identifier: i16,
        mode: i16,
        rng: &mut EngineRng,
        time: i32,
    ) -> Result<(), Unmodelled> {
        let Some(m) = self.monster_index_by_identifier(identifier as u16) else {
            return Ok(());
        };
        match mode {
            3 => {
                let gameplay = self.formation_globals.gameplay_version;
                if gameplay <= 0x6b5 {
                    return Err(Unmodelled::new(
                        crate::draw_site::FADE_PARASITE_OLD_GAMEPLAY,
                        format!("fade_object of gameplay {gameplay:#x}"),
                    ));
                }
                let (index, identifier) = self.new_object_datum();
                let r = i32::from(rng.draw(crate::draw_site::INVISIBLE_FADE_TICKS));
                let ticks = (30 + ((r * 30) >> 16)) as u8;
                if self.monsters[m].object.no_shape {
                    self.free_objects.insert(index);
                } else {
                    self.push_fade_copy(
                        m,
                        index,
                        identifier,
                        FadeCopy {
                            sub_kind: 1,
                            ticks,
                            countdown: 0,
                            group: None,
                            monster: None,
                            hide_on_countdown: false,
                            zero_tpf: false,
                        },
                    );
                }
            }
            0 => {
                let def = &self.monster_definitions[self.monsters[m].definition];
                let group = self
                    .marker_creation
                    .as_ref()
                    .and_then(|c| c.tag(*b"mons", def.tag))
                    .and_then(|d| crate::engine_rng::tag_ref(&d, 0x210));
                if let Some(group) = group {
                    let marker = self.marker_creation.as_ref().and_then(|c| {
                        c.mesh
                            .markers
                            .iter()
                            .find(|k| k.marker_type == 3 && k.marker_id == identifier)
                            .map(|k| [k.x, k.y, k.z])
                    });
                    let Some(point) = marker else {
                        return Err(Unmodelled::new(
                            crate::draw_site::HIDE_MONSTER_NO_MARKERS,
                            format!(
                                "make_monster_invisible({identifier}, 0) without the load's markers"
                            ),
                        ));
                    };
                    let object = self.monsters[m].object.index;
                    let desc = crate::projectile_groups::GroupDescriptor {
                        flags: 0,
                        group,
                        shading_object: object,
                        object,
                        owner: m as i16,
                        point,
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
            }
            1 => self.invisible_fade(m, *b"into", 30, rng)?,
            2 => self.invisible_fade(m, *b"inte", 60, rng)?,
            _ => {}
        }
        self.make_monster_invisible(m, rng, time)
    }
}
