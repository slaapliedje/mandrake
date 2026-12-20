//! Playing a game: the pointer selects units and gives them orders through the client's selection
//! machine (`mandrake-hud::selection_input`), picking what is under it as the client does
//! (`mandrake-hud::picking`), and the orders go to the sim as the client's `app/orders.rs` sends
//! them. Polled once a tick, before the sim's step, which stamps the queued orders.

use mandrake_conf::controls::{ControlAction, Controls, RightClick};
use mandrake_hud::attack_click;
use mandrake_hud::bar_action::{BarOutcome, bar_tail, run_bar_action};
use mandrake_hud::command_bar::{
    BarAction, GENERAL_SCATTER, GENERAL_STOP, GENERAL_TAUNT, SELECTION_MODE_NORMAL,
    SELECTION_MODE_PRESET,
};
use mandrake_hud::hud::Hud;
use mandrake_hud::local_input::{PresetEffect, PresetPoll};
use mandrake_hud::picking::Myth2World;
use mandrake_hud::selection_input::{
    self as si, ActionBuilder, InputAction, Outcome, PressContext, RightClickMode, SelectionMachine,
};
use mandrake_hud::selection_rules;
use mandrake_sim::Simulation;
use mandrake_sprites::interface_state::OrderFlagHide;
use mandrake_sprites::media;
use mandrake_sprites::move_marker::{self, LocalSprites, RemoveMode};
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
    /// The units whose order flags are hidden (the bar actions keep it, as the client's).
    order_hide: OrderFlagHide,
    /// A request to centre the camera on the selection, for the frame loop; `true` only when
    /// the selection is not already in view (the client's `center_selection(in_view_test)`).
    pub center: Option<bool>,
}

/// The HUD's selection mode (formation, special ability, presets), as the client's.
fn mode_of(hud: Option<&Hud>) -> i16 {
    hud.map_or(SELECTION_MODE_NORMAL, |h| h.console.selection_mode)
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
            order_hide: OrderFlagHide::default(),
            center: None,
        }
    }

    /// One tick of the pointer and the keys (the client's `update_selection` and
    /// `dispatch_press`).
    pub fn tick(
        &mut self,
        input: &mut Input,
        sim: &mut Simulation,
        scene: &Scene,
        mut hud: Option<&mut Hud>,
    ) {
        let mode = mode_of(hud.as_deref());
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
                selection_mode: mode,
            };
            m.update(&action, &mut world, &mut selection)
        };
        let f = action.flags;
        let mouse_busy = if before == si::State::Idle {
            f.test(si::LEFT_PRESSED) || f.test(si::RIGHT_PRESSED)
        } else {
            f.test(si::LEFT_HELD) || f.test(si::RIGHT_HELD)
        };
        if (self.machine.looking() || matches!(outcome, Outcome::SelectOnly(_)))
            && let Some(h) = hud.as_deref_mut()
        {
            h.console.clear();
        }
        let _ = top;
        if self.machine.state() != before {
            crate::trace(&format!(
                "selection {before:?} -> {:?} at {:?}",
                self.machine.state(),
                action.cursor
            ));
        }
        if selection != self.selected {
            self.set_selection(sim, selection, hud.as_deref_mut());
        }
        let ordered = self.outcome(outcome, &action, sim, &input.controls, mode);
        if ordered && let Some(h) = hud.as_deref_mut() {
            h.console.clear();
        }
        // The number keys and the preset key, held over ticks.
        let poll = PresetPoll {
            mouse_busy,
            ..self.preset_poll(
                input,
                sim,
                mode_of(hud.as_deref()),
                i32::from(action.elapsed),
            )
        };
        let effects = self.machine.presets.poll(poll);
        self.preset_effects(effects, sim, hud.as_deref_mut(), input);
        let preset_keys = mode_of(hud.as_deref()) == SELECTION_MODE_PRESET
            && !input.controls.options.alternate_preset_recall;
        let polled = action != InputAction::default();
        if polled
            && !preset_keys
            && input
                .controls
                .is_held(ControlAction::CenterSelection, &input.keys)
        {
            self.center = Some(false);
        }
        for (a, shift) in input.take_presses() {
            match a {
                ControlAction::SelectAll => self.select_all(sim, scene, hud.as_deref_mut()),
                ControlAction::ClearSelection => {
                    self.set_selection(sim, Vec::new(), hud.as_deref_mut())
                }
                ControlAction::CenterSelection => {}
                _ => self.press(a, shift, input, sim, hud.as_deref_mut()),
            }
        }
    }

    /// As the client's `set_selection`: the drawn units take their frames from this.
    fn set_selection(&mut self, sim: &mut Simulation, mut ids: Vec<u32>, hud: Option<&mut Hud>) {
        let mut seen = std::collections::HashSet::new();
        ids.retain(|id| seen.insert(*id));
        println!("selected {} unit(s): {ids:?}", ids.len());
        for u in sim.units.values_mut() {
            u.selected = seen.contains(&u.id);
        }
        if ids.is_empty()
            && let Some(h) = hud
        {
            h.console.clear();
        }
        self.order_hide.units.clear();
        self.selected = ids;
    }

    /// The client's `select_all`: every own unit drawn on the screen, or none if all were selected.
    fn select_all(&mut self, sim: &mut Simulation, scene: &Scene, hud: Option<&mut Hud>) {
        let (_, width, rows) = scene.window;
        let drawn = {
            let world = Myth2World::new(
                &*sim,
                scene.mesh,
                scene.camera,
                (width, rows),
                Some((scene.sprites, scene.animator)),
                self.selected.clone(),
                scene.sprites.set.scenery_objects.media.as_deref(),
                ((0, 0), media::local_time(sim.current_tick)),
            );
            world.drawn_units_on_screen(|_| true)
        };
        let replay = sim.engine.mode == 0;
        if let Some(ids) = selection_rules::select_all(
            drawn,
            |id| selection_rules::select_all_eligible(&sim.engine, id),
            &self.selected,
            replay,
        ) {
            self.set_selection(sim, ids, hud);
        }
    }

    fn clear_marks(&mut self, sim: &mut Simulation, hud: Option<&mut Hud>) {
        let now = media::local_time(sim.current_tick);
        self.marks
            .remove_local_sprites(RemoveMode::ClearUnlessTimed, now);
        sim.local_waypoints.clear();
        if let Some(h) = hud {
            h.console.clear();
        }
    }

    fn preset_poll(&self, input: &Input, sim: &Simulation, mode: i16, elapsed: i32) -> PresetPoll {
        let held = |a| input.controls.is_held(a, &input.keys);
        PresetPoll {
            elapsed,
            recall_held: held(ControlAction::RecallSetPreset),
            number: ControlAction::PRESET_SELECTIONS
                .iter()
                .position(|&a| held(a)),
            mode,
            alternate: input.controls.options.alternate_preset_recall,
            mouse_busy: false,
            selection_empty: self.selected.is_empty(),
            look: self.machine.looking(),
            replay: sim.engine.mode == 0,
        }
    }

    /// A key bound to an order or a preset (the client's `dispatch_press`, the orders' part).
    fn press(
        &mut self,
        action: ControlAction,
        shift: bool,
        input: &Input,
        sim: &mut Simulation,
        hud: Option<&mut Hud>,
    ) {
        use ControlAction as A;
        let mode = mode_of(hud.as_deref());
        let preset_mode =
            mode == SELECTION_MODE_PRESET && !input.controls.options.alternate_preset_recall;
        if preset_mode
            && matches!(
                action,
                A::RotatePreset
                    | A::ClearPreset
                    | A::StopUnits
                    | A::ScatterUnits
                    | A::RetreatUnits
                    | A::SpecialAbility
                    | A::Taunt
            )
        {
            return;
        }
        let effects = match action {
            A::StopUnits => {
                self.bar(BarAction::General(GENERAL_STOP), shift, sim, hud);
                return;
            }
            A::ScatterUnits | A::RetreatUnits => {
                self.bar(BarAction::General(GENERAL_SCATTER), shift, sim, hud);
                return;
            }
            A::SpecialAbility => {
                self.bar(BarAction::Special, shift, sim, hud);
                return;
            }
            A::Taunt => {
                self.bar(BarAction::General(GENERAL_TAUNT), shift, sim, hud);
                return;
            }
            A::RotatePreset => {
                let p = self.preset_poll(input, sim, mode, 0);
                let sel = self.selected.clone();
                self.machine
                    .presets
                    .rotate_press(&sim.engine, shift, &sel, p)
            }
            A::ClearPreset => {
                let look = self.machine.looking();
                let sel = self.selected.clone();
                self.machine.presets.clear_press(&sim.engine, &sel, look)
            }
            other => {
                let Some(number) = other.preset_index() else {
                    return;
                };
                if self.machine.state() != si::State::Idle && input.buttons != 0 {
                    return;
                }
                let p = self.preset_poll(input, sim, mode, 0);
                self.machine.presets.number_press(number, shift, p)
            }
        };
        self.preset_effects(effects, sim, hud, input);
    }

    /// The client's `preset_effects`. Not yet: the ally menu.
    fn preset_effects(
        &mut self,
        effects: Vec<PresetEffect>,
        sim: &mut Simulation,
        mut hud: Option<&mut Hud>,
        input: &Input,
    ) {
        for effect in effects {
            println!("number keys: {effect:?}");
            match effect {
                PresetEffect::Formation {
                    formation,
                    in_place,
                } => self.bar(
                    BarAction::Formation(formation),
                    in_place,
                    sim,
                    hud.as_deref_mut(),
                ),
                PresetEffect::Recall { preset, toggle } => {
                    let mut selection = self.selected.clone();
                    self.machine
                        .presets
                        .recall(&sim.engine, preset, toggle, &mut selection);
                    if !toggle {
                        self.machine.stop_looking();
                        if let Some(h) = hud.as_deref_mut() {
                            h.console.clear();
                        }
                    }
                    if !toggle || selection != self.selected {
                        self.clear_marks(sim, None);
                    }
                    self.set_selection(sim, selection, hud.as_deref_mut());
                }
                PresetEffect::Create { preset } => {
                    if let Some(h) = hud.as_deref_mut() {
                        let now = media::local_time(sim.current_tick);
                        h.show_preset_popup(&sim.engine, &self.selected, preset, now);
                    }
                    let sel = self.selected.clone();
                    self.machine.presets.create(preset, &sel);
                }
                PresetEffect::SelectNothing => {
                    self.machine.stop_looking();
                    self.clear_marks(sim, hud.as_deref_mut());
                    self.set_selection(sim, Vec::new(), hud.as_deref_mut());
                }
                PresetEffect::ClearSprites => self.clear_marks(sim, None),
                PresetEffect::EnterMode(mode) => {
                    let alternate = input.controls.options.alternate_preset_recall;
                    if let Some(h) = hud.as_deref_mut() {
                        let (left, right) = h
                            .prompt_tags()
                            .map(|t| t.preset_mode_prompts(mode, alternate))
                            .unwrap_or_default();
                        h.console.set(&left, &right, mode);
                    }
                }
                PresetEffect::ExitMode => {
                    if let Some(h) = hud.as_deref_mut() {
                        h.console.clear();
                    }
                }
                PresetEffect::Center { in_view_test } => self.center = Some(in_view_test),
                PresetEffect::AllyPick { .. } => {}
            }
        }
    }

    /// A command bar action on the selection (the client's `bar_action`).
    fn bar(
        &mut self,
        action: BarAction,
        shift: bool,
        sim: &mut Simulation,
        mut hud: Option<&mut Hud>,
    ) {
        let selection = self.selected.clone();
        let now = media::local_time(sim.current_tick);
        let outcome = run_bar_action(
            action,
            shift,
            &selection,
            self.machine.looking(),
            sim,
            hud.as_deref_mut(),
            &mut self.marks,
            &mut self.order_hide,
            now,
        );
        match outcome {
            BarOutcome::FormationMove(c) => {
                if let Err(e) = move_marker::make_markers(
                    &mut self.marks,
                    sim,
                    &c.unit_ids,
                    c.header,
                    &c.points,
                    move_marker::MarkerKind::Order,
                ) {
                    println!("move markers not made ({e})");
                }
                self.marks.remove_local_sprites(RemoveMode::StartTimer, now);
                self.voices
                    .push((selection.clone(), MonsterSoundType::MOVE_ORDER));
                bar_tail(
                    sim,
                    hud,
                    &mut self.marks,
                    &mut self.order_hide,
                    &selection,
                    now,
                );
                println!("formation move for {} unit(s)", selection.len());
            }
            outcome => println!("{action:?} for {} unit(s): {outcome:?}", selection.len()),
        }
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

    /// Gives the order; true when one was given (the prompts then clear, as the client's).
    fn outcome(
        &mut self,
        outcome: Outcome,
        action: &InputAction,
        sim: &mut Simulation,
        controls: &Controls,
        mode: i16,
    ) -> bool {
        let now = media::local_time(sim.current_tick);
        let selection = self.selected.clone();
        let ordered = !matches!(
            outcome,
            Outcome::SelectOnly(_)
                | Outcome::Added(_)
                | Outcome::Ignored
                | Outcome::None
                | Outcome::Released(_)
        );
        match outcome {
            Outcome::Attack { target } => {
                let attackers = self.alive(sim, &selection);
                if attackers.is_empty() {
                    return false;
                }
                let f = action.flags;
                let input = attack_click::Input {
                    modifiers: attack_click::Modifiers {
                        option: f.test(si::OPTION),
                        control: f.test(si::CONTROL),
                        shift: f.test(si::SHIFT),
                    },
                    selection_mode: mode,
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
                    return false;
                };
                if indices.is_empty() {
                    return false;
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
        ordered
    }
}
