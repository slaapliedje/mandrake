//! Playing a game: the pointer selects units and gives them orders through the client's selection
//! machine (`mandrake-hud::selection_input`), picking what is under it as the client does
//! (`mandrake-hud::picking`), and the orders go to the sim as the client's `app/orders.rs` sends
//! them. Polled once a tick, before the sim's step, which stamps the queued orders.

use mandrake_conf::controls::{Controls, RightClick};
use mandrake_hud::attack_click;
use mandrake_hud::command_bar::SELECTION_MODE_NORMAL;
use mandrake_hud::picking::Myth2World;
use mandrake_hud::selection_input::{
    self as si, ActionBuilder, InputAction, Outcome, PressContext, RightClickMode, SelectionMachine,
};
use mandrake_sim::Simulation;
use mandrake_sprites::media;
use mandrake_sprites::move_marker::{self, LocalSprites};
use mandrake_sprites::sprite_manager::SpriteManager;
use mandrake_sprites::unit_anim::UnitAnimator;
use mandrake_tag::{MeshTag, MonsterSoundType};
use mandrake_view::camera::Camera;

use crate::input::Input;

/// What the pointer picks from: the view as drawn, between the bars.
pub struct Scene<'a> {
    pub mesh: &'a MeshTag,
    pub camera: &'a Camera,
    /// The view window: its top row on the screen, its width and its rows.
    pub window: (u32, u32, u32),
    pub sprites: &'a SpriteManager,
    pub animator: &'a UnitAnimator,
}

pub struct Play {
    actions: ActionBuilder,
    machine: SelectionMachine,
    pub selected: Vec<u32>,
    /// The order marks (move flags, waypoints) as the client keeps them.
    pub marks: LocalSprites,
    /// Units that answer this tick (as the client's `play_unit_voices` calls).
    pub voices: Vec<(Vec<u32>, MonsterSoundType)>,
}

fn right_click_mode(option: RightClick) -> RightClickMode {
    match option {
        RightClick::Ignored => RightClickMode::Ignored,
        RightClick::GestureMove => RightClickMode::GestureMove,
        RightClick::AttackGround => RightClickMode::AttackGround,
        RightClick::DeselectUnits => RightClickMode::DeselectUnits,
    }
}

impl Play {
    pub fn new(controls: &Controls) -> Self {
        Self {
            actions: ActionBuilder::default(),
            machine: SelectionMachine::new(right_click_mode(controls.options.right_click)),
            selected: Vec::new(),
            marks: LocalSprites::new(),
            voices: Vec::new(),
        }
    }

    /// One tick of the pointer.
    pub fn tick(&mut self, input: &mut Input, sim: &mut Simulation, scene: &Scene) {
        let (top, width, rows) = scene.window;
        let action = self.actions.poll(input.poll_state(scene.window));
        let mut selection = self.selected.clone();
        let before = self.machine.state();
        let outcome = {
            let mut world = Myth2World::new(
                &*sim,
                scene.mesh,
                scene.camera,
                (width, rows),
                Some((scene.sprites, scene.animator)),
                selection.clone(),
                scene.sprites.set.scenery_objects.media.as_deref(),
                ((0, 0), media::local_time(sim.current_tick)),
            );
            let m = &mut self.machine;
            m.left_drag_bands = input.controls.options.left_click_doesnt_gesture;
            m.alternate_unit_selection = input.controls.options.alternate_unit_selection;
            m.context = PressContext {
                game_type: sim.engine.game_type,
                game_options_high: sim.game_options_high,
                selection_mode: SELECTION_MODE_NORMAL,
            };
            m.update(&action, &mut world, &mut selection)
        };
        let _ = top;
        if self.machine.state() != before {
            crate::trace(&format!(
                "selection {before:?} -> {:?} at {:?}",
                self.machine.state(),
                action.cursor
            ));
        }
        if selection != self.selected {
            println!("selected {} unit(s): {selection:?}", selection.len());
            // As the client's set_selection: the drawn units take their frames from this.
            for u in sim.units.values_mut() {
                u.selected = selection.contains(&u.id);
            }
            self.selected = selection;
        }
        self.outcome(outcome, &action, sim, &input.controls);
    }

    /// The selection band being dragged, in view-window pixels.
    pub fn band(&self) -> Option<mandrake_view::selection::PixelRect> {
        self.machine.band_bounds()
    }

    /// The selected units still alive.
    fn alive(&self, sim: &Simulation, ids: &[u32]) -> Vec<u32> {
        ids.iter()
            .copied()
            .filter(|id| sim.units.get(id).is_some_and(|u| u.is_alive()))
            .collect()
    }

    fn outcome(
        &mut self,
        outcome: Outcome,
        action: &InputAction,
        sim: &mut Simulation,
        controls: &Controls,
    ) {
        let now = media::local_time(sim.current_tick);
        let selection = self.selected.clone();
        match outcome {
            Outcome::Attack { target } => {
                let attackers = self.alive(sim, &selection);
                if attackers.is_empty() {
                    return;
                }
                let f = action.flags;
                let input = attack_click::Input {
                    modifiers: attack_click::Modifiers {
                        option: f.test(si::OPTION),
                        control: f.test(si::CONTROL),
                        shift: f.test(si::SHIFT),
                    },
                    selection_mode: SELECTION_MODE_NORMAL,
                    tfl_mouse_actions: controls.options.tfl_mouse_actions,
                    game_options_high: sim.game_options_high,
                };
                let (targets, voiced) = attack_click::order_attack(sim, &attackers, target, input);
                if voiced {
                    self.voices
                        .push((attackers.clone(), MonsterSoundType::ATTACK_ORDER));
                }
                println!(
                    "attack: {} unit(s) on #{target}, targets {targets:?}",
                    attackers.len()
                );
                sim.local_waypoints.clear();
            }
            Outcome::AttackAgain {
                attackers,
                target,
                shift,
            } => {
                let w = &sim.engine;
                let indices: Vec<usize> = attackers
                    .iter()
                    .filter_map(|&id| w.monster_index_by_identifier(id as u16))
                    .collect();
                let Some(t) = w.monster_index_by_identifier(target as u16) else {
                    return;
                };
                if indices.is_empty() {
                    return;
                }
                let flags = if shift { 0x81 } else { 1 };
                let (flags, targets) = w.local_target_command(&indices, t, flags, false, false);
                let target_ids: Vec<u32> = targets
                    .iter()
                    .map(|&j| u32::from(w.monsters[j].identifier as u16))
                    .collect();
                sim.queue_local_target(mandrake_sim::LocalTarget {
                    flags,
                    unit_ids: attackers,
                    target_ids,
                });
            }
            Outcome::Move {
                point,
                facing,
                add_waypoint,
            } => match move_marker::ground_click(
                &mut self.marks,
                sim,
                &selection,
                point,
                facing,
                add_waypoint,
                now,
            ) {
                Ok(Some(c)) => {
                    println!("move: {} unit(s) to {point:?}", c.unit_ids.len());
                    self.voices
                        .push((selection.clone(), MonsterSoundType::MOVE_ORDER));
                }
                Ok(None) => println!("waypoint {} at {point:?}", sim.local_waypoints.len()),
                Err(e) => {
                    println!("move not modelled ({e}); ordering the movers");
                    sim.local_waypoints.clear();
                    let target = sim.command_point_to_world(point.0, point.1);
                    sim.order_move(&selection, target);
                    self.voices
                        .push((selection.clone(), MonsterSoundType::MOVE_ORDER));
                }
            },
            Outcome::UnitOrder { facing } => {
                match sim.local_move_click(
                    &selection,
                    mandrake_sim::engine_rng::MoveClick::LocalSprite,
                    facing,
                    false,
                ) {
                    Ok(Some(c)) => {
                        println!("move: {} unit(s) by a unit click", c.unit_ids.len());
                        self.voices
                            .push((selection.clone(), MonsterSoundType::MOVE_ORDER));
                    }
                    Ok(None) => {}
                    Err(e) => println!("unit click not modelled ({e})"),
                }
            }
            Outcome::AttackGround { point, special } => {
                let (flags, z) = sim.engine.local_attack_location(point.0, point.1, special);
                sim.queue_local_attack_location(mandrake_sim::LocalAttackLocation {
                    flags,
                    point: (point.0, point.1, z),
                    unit_ids: selection.clone(),
                });
                move_marker::attack_ground_marker(&mut self.marks, [point.0, point.1, z], now);
            }
            Outcome::AttackModel { point, special } => {
                sim.queue_local_attack_location(mandrake_sim::LocalAttackLocation {
                    flags: 2 | u16::from(special),
                    point,
                    unit_ids: selection,
                });
            }
            Outcome::PickUp {
                index,
                identifier,
                units,
            } => {
                let unit_ids = self.alive(sim, &units);
                sim.queue_local_pick_up(mandrake_sim::LocalPickUp {
                    object_index: index,
                    object_identifier: identifier,
                    unit_ids,
                });
            }
            Outcome::SelectOnly(id) | Outcome::Added(id) => {
                self.voices.push((vec![id], MonsterSoundType::SELECTION));
            }
            Outcome::Ignored | Outcome::None | Outcome::Released(_) => {}
        }
    }
}
