use super::*;

fn fixed_ratio(num: i32, den: i32) -> i32 {
    if den == 0 {
        0
    } else {
        num.wrapping_shl(16).wrapping_div(den)
    }
}

fn artifact_charges_max(world: &EngineWorld, m: usize) -> i16 {
    let c = world.combat(m);
    if c.carried == -1 || c.special == -1 {
        return 0;
    }
    let Some((_, raw)) = usize::try_from(c.special)
        .ok()
        .and_then(|idx| world.catalog.artifacts.get(idx))
    else {
        return 0;
    };
    if raw.len() < 0x0e {
        return 0;
    }
    let flags = crate::engine_rng::be_i32(raw, 0) as u32;
    if flags & 0x2_0000 != 0 {
        match crate::engine_rng::be_i16(raw, 0x08) {
            -1 => 0x7fff,
            v => v,
        }
    } else {
        crate::engine_rng::be_i16(raw, 0x0c).wrapping_add(crate::engine_rng::be_i16(raw, 0x0a))
    }
}

impl MapActions {
    pub(super) fn query_units_action(
        &mut self,
        i: usize,
        ctx: &mut MapActionContext,
    ) -> Result<u32, Unmodelled> {
        let subjects = self.subjects(i, ctx, 0x190);
        let refs = self.iterate(i, ITER_EMPTY, None, None);
        let mut result = 0u32;

        for (a, p) in refs {
            let (kind, name) = {
                let param = &self.actions[a].parameters[p];
                (param.kind, param.name.0)
            };
            if kind != TYPE_INTEGER && kind != TYPE_FIXED {
                continue;
            }
            let values: Option<Vec<i32>> = match &name {
                b"amun" => Some(
                    subjects
                        .iter()
                        .map(|&m| i32::from(ctx.world.combat(m).ammunition as i8))
                        .collect(),
                ),
                b"batt" => Some(
                    subjects
                        .iter()
                        .map(|&m| i32::from(ctx.world.combat(m).battles))
                        .collect(),
                ),
                b"chrg" => {
                    let mut out = Vec::with_capacity(subjects.len());
                    for &m in &subjects {
                        out.push(i32::from(ctx.world.monster_artifact_charges(m)?));
                    }
                    Some(out)
                }
                b"expe" => Some(
                    subjects
                        .iter()
                        .map(|&m| i32::from(ctx.world.combat(m).experience))
                        .collect(),
                ),
                b"famu" => Some(
                    subjects
                        .iter()
                        .map(|&m| {
                            let def =
                                &ctx.world.monster_definitions[ctx.world.monsters[m].definition];
                            fixed_ratio(
                                i32::from(ctx.world.combat(m).ammunition as i8),
                                i32::from(def.ai.word(0x19a)),
                            )
                        })
                        .collect(),
                ),
                b"fchr" => {
                    let mut out = Vec::with_capacity(subjects.len());
                    for &m in &subjects {
                        let max = i32::from(artifact_charges_max(ctx.world, m));
                        let cur = i32::from(ctx.world.monster_artifact_charges(m)?);
                        out.push(fixed_ratio(cur, max));
                    }
                    Some(out)
                }
                b"fman" => Some(
                    subjects
                        .iter()
                        .map(|&m| {
                            let def =
                                &ctx.world.monster_definitions[ctx.world.monsters[m].definition];
                            fixed_ratio(
                                i32::from(ctx.world.combat(m).mana),
                                i32::from(def.ai.word(0x214)),
                            )
                        })
                        .collect(),
                ),
                b"fvit" => Some(
                    subjects
                        .iter()
                        .map(|&m| {
                            let obj = &ctx.world.monsters[m].object;
                            fixed_ratio(
                                i32::from(obj.vitality as i16),
                                i32::from(obj.max_vitality as i16),
                            )
                        })
                        .collect(),
                ),
                b"held" => Some(
                    subjects
                        .iter()
                        .map(|&m| i32::from(ctx.world.combat(m).inventory.len))
                        .collect(),
                ),
                b"hght" => Some(
                    subjects
                        .iter()
                        .map(|&m| i32::from(ctx.world.monsters[m].flying_height))
                        .collect(),
                ),
                b"mamu" => Some(
                    subjects
                        .iter()
                        .map(|&m| {
                            let def =
                                &ctx.world.monster_definitions[ctx.world.monsters[m].definition];
                            i32::from(def.ai.word(0x19a))
                        })
                        .collect(),
                ),
                b"mana" => Some(
                    subjects
                        .iter()
                        .map(|&m| i32::from(ctx.world.combat(m).mana))
                        .collect(),
                ),
                b"mchr" => Some(
                    subjects
                        .iter()
                        .map(|&m| i32::from(artifact_charges_max(ctx.world, m)))
                        .collect(),
                ),
                b"mman" => Some(
                    subjects
                        .iter()
                        .map(|&m| {
                            let def =
                                &ctx.world.monster_definitions[ctx.world.monsters[m].definition];
                            i32::from(def.ai.word(0x214))
                        })
                        .collect(),
                ),
                b"mvit" => Some(
                    subjects
                        .iter()
                        .map(|&m| i32::from(ctx.world.monsters[m].object.max_vitality as i16))
                        .collect(),
                ),
                b"plyr" => Some(
                    subjects
                        .iter()
                        .map(|&m| i32::from(ctx.world.monsters[m].owner as i8))
                        .collect(),
                ),
                b"team" => Some(
                    subjects
                        .iter()
                        .map(|&m| i32::from(ctx.world.monsters[m].team as i8))
                        .collect(),
                ),
                b"vita" => Some(
                    subjects
                        .iter()
                        .map(|&m| i32::from(ctx.world.monsters[m].object.vitality as i16))
                        .collect(),
                ),
                _ => None,
            };
            if let Some(vals) = values {
                let param = &mut self.actions[a].parameters[p];
                param.count = vals.len() as i16;
                param.values = vals;
                result = 2;
            }
        }
        Ok(result)
    }
}
