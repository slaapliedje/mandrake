use crate::draw_site;
use crate::engine_rng::Unmodelled;
use crate::geometry_filter::{PARAMETER_POOL_SIZE, parameter_bytes};
use crate::map_actions::{MapActionContext, MapActions, TYPE_ACTIONS};
use mandrake_common::game_options;
use mandrake_tag::map_action::{MapActionParameter, PARAMETER_TYPE_WIDTHS};

const fn tag(s: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*s)
}

const AACT: u32 = tag(b"aact");
const ADEA: u32 = tag(b"adea");
const ADEL: u32 = tag(b"adel");
const ASUC: u32 = tag(b"asuc");
const AREB: u32 = tag(b"areb");
const PINS: u32 = tag(b"pins");
const PREP: u32 = tag(b"prep");
const PDEL: u32 = tag(b"pdel");
const PAPP: u32 = tag(b"papp");

fn is_munge_name(name: u32) -> bool {
    matches!(
        name,
        AACT | ADEA | ADEL | ASUC | AREB | PINS | PREP | PDEL | PAPP
    )
}

#[derive(Clone, Copy)]
struct Found {
    name: u32,
    kind: i16,
    count: i16,
    index: usize,
}

impl MapActions {
    fn next_own_parameter(&self, action: usize, cursor: &mut usize) -> Option<Found> {
        let params = &self.actions[action].parameters;
        while let Some(p) = params.get(*cursor) {
            let index = *cursor;
            *cursor += 1;
            if p.count > 0 {
                return Some(Found {
                    name: u32::from_be_bytes(p.name.0),
                    kind: p.kind,
                    count: p.count,
                    index,
                });
            }
        }
        None
    }

    pub(crate) fn munger(
        &mut self,
        i: usize,
        ctx: &mut MapActionContext,
    ) -> Result<u32, Unmodelled> {
        let gameplay = ctx.world.formation_globals.gameplay_version;
        let mut cursor = 0;
        while let Some(mut current) = self.next_own_parameter(i, &mut cursor) {
            if current.kind != TYPE_ACTIONS {
                continue;
            }
            let list = current.index;
            let mut element = 0;
            while element < i32::from(current.count) {
                let identifier = self.actions[i]
                    .parameters
                    .get(list)
                    .filter(|p| p.kind == TYPE_ACTIONS)
                    .and_then(|p| p.values.get(element as usize))
                    .copied();
                element += 1;
                let Some(identifier) = identifier else {
                    if is_munge_name(current.name) {
                        return Err(Unmodelled::new(
                            draw_site::MUNGER_READ_PAST_END,
                            "munger_action_proc reads an edited list past its end under a name \
                             that acts",
                        ));
                    }
                    continue;
                };
                let Some(target) = self.index_of(identifier) else {
                    continue;
                };
                let open = gameplay > 0;
                match current.name {
                    AACT if open => self.activate(Some(target), ctx)?,
                    ADEA if open => self.deactivate(Some(target), ctx)?,
                    ADEL if open => {
                        if target == i {
                            return Err(Unmodelled::new(
                                draw_site::MUNGER_DELETES_ITSELF,
                                "munger_action_proc deletes its own action",
                            ));
                        }
                        self.actions[target].identifier = 0;
                        self.forget_identifiers();
                    }
                    ASUC if open => self.succeed(target, ctx)?,
                    AREB if gameplay > game_options::GAMEPLAY_1_7_2 => self.reboot(target, ctx)?,
                    PINS | PREP | PDEL | PAPP if open => {
                        let name = current.name;
                        let Some(next) = self.next_own_parameter(i, &mut cursor) else {
                            continue;
                        };
                        current = next;
                        let source = self.actions[i].parameters[next.index].clone();
                        match name {
                            PINS => self.insert_parameter(target, &source),
                            PREP => {
                                self.delete_parameters_like(target, &source);
                                self.insert_parameter(target, &source);
                            }
                            PDEL => self.delete_parameters_like(target, &source),
                            _ => self.append_parameter_munge(target, &source)?,
                        }
                    }
                    _ => {}
                }
            }
        }
        Ok(0)
    }

    fn delete_parameters_like(&mut self, target: usize, source: &MapActionParameter) {
        self.actions[target]
            .parameters
            .retain(|p| !(p.name == source.name && p.kind == source.kind));
    }

    fn insert_parameter(&mut self, target: usize, source: &MapActionParameter) {
        let used = self.parameter_pool_used();
        let action = self.action_bytes(target);
        if used + action + 8 >= PARAMETER_POOL_SIZE {
            return;
        }
        let empty = MapActionParameter {
            kind: source.kind,
            count: 0,
            name: source.name,
            values: Vec::new(),
        };
        let grown = parameter_bytes(source) - parameter_bytes(&empty);
        let fits = grown <= 0 || used + 8 + action + 8 + grown < PARAMETER_POOL_SIZE;
        self.actions[target]
            .parameters
            .push(if fits { source.clone() } else { empty });
    }

    fn append_parameter_munge(
        &mut self,
        target: usize,
        source: &MapActionParameter,
    ) -> Result<(), Unmodelled> {
        let width = parameter_width(source.kind);
        let add_count = source.count.max(0) as usize;
        let dst_idx = self.actions[target]
            .parameters
            .iter()
            .position(|p| p.name == source.name && p.kind == source.kind);

        if let Some(idx) = dst_idx {
            if add_count == 0 {
                return Ok(());
            }
            let dst = &mut self.actions[target].parameters[idx];
            let old_count = dst.count.max(0) as usize;
            let old_padded = (old_count * width + 3) & !3;
            let new_padded = ((old_count + add_count) * width + 3) & !3;
            if new_padded == old_padded && add_count <= old_count {
                let copy_scalars = add_count * MapActionParameter::scalars_per_element(source.kind);
                let copied: Vec<i32> = (0..copy_scalars)
                    .map(|k| dst.values.get(k).copied().unwrap_or(0))
                    .collect();
                dst.values.extend_from_slice(&copied);
                dst.count += add_count as i16;
                return Ok(());
            }
            return Err(Unmodelled::new(
                draw_site::MUNGER_APPEND_FROM_OWN_ARRAY,
                "munger_action_proc 'papp': the append proc appends from the target's own array, \
                 by a pointer the pool's move leaves stale",
            ));
        }

        let used = self.parameter_pool_used();
        let target_bytes = self.action_bytes(target);
        if used + target_bytes + 8 >= PARAMETER_POOL_SIZE {
            return Ok(());
        }

        let target_bytes_after_new = target_bytes + 8;
        let pool_used_after_new = used + 8;
        self.actions[target].parameters.push(MapActionParameter {
            kind: source.kind,
            count: 0,
            name: source.name,
            values: Vec::new(),
        });

        if add_count == 0 {
            return Ok(());
        }

        let payload_bytes = width * add_count;
        let added_bytes = ((payload_bytes + 3) & !3) as i32;
        if pool_used_after_new + target_bytes_after_new + added_bytes >= PARAMETER_POOL_SIZE {
            return Ok(());
        }

        if payload_bytes > target_bytes_after_new as usize {
            return Err(Unmodelled::new(
                draw_site::MUNGER_APPEND_FROM_OWN_ARRAY,
                "munger_action_proc 'papp': the append proc reads past the target's serialized \
                 parameter block into leftover pool bytes",
            ));
        }

        let serialized = serialize_action_parameters_le(&self.actions[target].parameters);
        debug_assert_eq!(serialized.len(), target_bytes_after_new as usize);
        let values = decode_parameter_values_le(source.kind, &serialized[..payload_bytes]);
        let dst = self.actions[target].parameters.last_mut().expect("pushed");
        dst.count = add_count as i16;
        dst.values = values;
        Ok(())
    }

    fn reboot(&mut self, target: usize, ctx: &mut MapActionContext) -> Result<(), Unmodelled> {
        let a = &mut self.actions[target];
        a.parameters.retain(|p| p.name.0[0] != b'#');
        let was = a.flags;
        a.flags &= !0x1e0;
        if was & crate::map_actions::FLAG_INITIALLY_ACTIVE != 0 {
            self.activate(Some(target), ctx)?;
        }
        Ok(())
    }
}

fn parameter_width(kind: i16) -> usize {
    usize::try_from(kind)
        .ok()
        .and_then(|k| PARAMETER_TYPE_WIDTHS.get(k).copied())
        .unwrap_or(1)
}

fn serialize_action_parameters_le(parameters: &[MapActionParameter]) -> Vec<u8> {
    let mut buf = Vec::new();
    for p in parameters {
        buf.extend_from_slice(&p.kind.to_le_bytes());
        buf.extend_from_slice(&p.count.to_le_bytes());
        buf.extend_from_slice(&u32::from_be_bytes(p.name.0).to_le_bytes());

        let width = parameter_width(p.kind);
        let elem_count = p.count.max(0) as usize;
        let scalars = MapActionParameter::scalars_per_element(p.kind);
        let value_count = elem_count * scalars;
        let payload_start = buf.len();
        match width {
            1 => {
                for idx in 0..value_count {
                    buf.push(p.values.get(idx).copied().unwrap_or(0) as u8);
                }
            }
            2 => {
                for idx in 0..value_count {
                    let v = p.values.get(idx).copied().unwrap_or(0) as i16;
                    buf.extend_from_slice(&v.to_le_bytes());
                }
            }
            _ => {
                for idx in 0..value_count {
                    let v = p.values.get(idx).copied().unwrap_or(0);
                    buf.extend_from_slice(&v.to_le_bytes());
                }
            }
        }
        let written = buf.len() - payload_start;
        let padded = (written + 3) & !3;
        buf.resize(payload_start + padded, 0);
    }
    buf
}

fn decode_parameter_values_le(kind: i16, bytes: &[u8]) -> Vec<i32> {
    match parameter_width(kind) {
        1 => bytes.iter().map(|&b| i32::from(b)).collect(),
        2 => bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| i32::from(i16::from_le_bytes(*c)))
            .collect(),
        _ => bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| i32::from_le_bytes(*c))
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::BungieRng;
    use crate::engine_rng::{EngineRng, EngineWorld, SiteCounts};
    use mandrake_common::FourCC;
    use mandrake_tag::{MapActionRecord, MeshMapActions};

    fn param(name: &[u8; 4], kind: i16, values: &[i32]) -> MapActionParameter {
        MapActionParameter {
            kind,
            count: values.len() as i16,
            name: FourCC(*name),
            values: values.to_vec(),
        }
    }

    fn action(
        identifier: u16,
        tag: &[u8; 4],
        parameters: Vec<MapActionParameter>,
    ) -> MapActionRecord {
        MapActionRecord {
            identifier,
            kind: 0,
            tag: u32::from_be_bytes(*tag),
            flags: 0,
            delay: 0,
            delay_range: 0,
            field_1c: 0,
            time: 0,
            param_offset: 0,
            param_size: 0,
            parameters,
        }
    }

    #[test]
    fn papp_pdel_flag_cycle_never_hits_stale_append_across_repetitions() {
        let mut world = EngineWorld::default();
        world.formation_globals.gameplay_version = game_options::GAMEPLAY_1_8_5;
        let target_id = 100i32;
        let mut actions = MapActions::from_mesh(&MeshMapActions {
            actions: vec![
                action(
                    target_id as u16,
                    b"ctrl",
                    vec![
                        param(b"name", 1, &[b'v' as i32, 0]),
                        param(b"tain", 0, &[1]),
                    ],
                ),
                action(
                    101,
                    b"mung",
                    vec![
                        param(b"papp", TYPE_ACTIONS, &[target_id]),
                        param(b"onii", 0, &[1]),
                        param(b"papp", TYPE_ACTIONS, &[target_id]),
                        param(b"tran", 0, &[1]),
                    ],
                ),
                action(
                    102,
                    b"mung",
                    vec![
                        param(b"pdel", TYPE_ACTIONS, &[target_id]),
                        param(b"onii", 0, &[1]),
                        param(b"pdel", TYPE_ACTIONS, &[target_id]),
                        param(b"tran", 0, &[1]),
                    ],
                ),
                action(
                    103,
                    b"mung",
                    vec![
                        param(b"pdel", TYPE_ACTIONS, &[target_id]),
                        param(b"tain", 0, &[1]),
                        param(b"papp", TYPE_ACTIONS, &[target_id]),
                        param(b"moen", 0, &[1]),
                    ],
                ),
                action(
                    104,
                    b"mung",
                    vec![
                        param(b"pdel", TYPE_ACTIONS, &[target_id]),
                        param(b"moen", 0, &[1]),
                        param(b"papp", TYPE_ACTIONS, &[target_id]),
                        param(b"tain", 0, &[1]),
                    ],
                ),
            ],
            param_buffer_le: Vec::new(),
        });

        let (mut rng, mut sites) = (BungieRng::new(1), SiteCounts::default());
        let mut engine_rng = EngineRng {
            rng: &mut rng,
            sites: &mut sites,
        };
        let mut ctx = MapActionContext {
            world: &mut world,
            rng: &mut engine_rng,
            time: 0,
        };

        for _ in 0..8 {
            actions.munger(1, &mut ctx).unwrap();
            assert!(
                actions.actions[0]
                    .parameters
                    .iter()
                    .any(|p| p.name == FourCC(*b"onii") && p.values == [1])
            );
            assert!(
                actions.actions[0]
                    .parameters
                    .iter()
                    .any(|p| p.name == FourCC(*b"tran") && p.values == [1])
            );

            actions.munger(2, &mut ctx).unwrap();
            assert!(
                !actions.actions[0]
                    .parameters
                    .iter()
                    .any(|p| p.name == FourCC(*b"onii") || p.name == FourCC(*b"tran"))
            );

            actions.munger(3, &mut ctx).unwrap();
            assert!(
                actions.actions[0]
                    .parameters
                    .iter()
                    .any(|p| p.name == FourCC(*b"moen") && p.values == [1])
            );

            actions.munger(4, &mut ctx).unwrap();
            assert!(
                actions.actions[0]
                    .parameters
                    .iter()
                    .any(|p| p.name == FourCC(*b"tain") && p.values == [1])
            );
        }
    }
}
