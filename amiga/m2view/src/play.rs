//! Playing a game: the pointer selects units and gives them orders through the client's selection
//! machine (`mandrake-hud::selection_input`), picking what is under it as the client does
//! (`mandrake-hud::picking`), and the orders go to the sim as the client's `app/orders.rs` sends
//! them. Polled once a tick, before the sim's step, which stamps the queued orders.

use mandrake_conf::controls::{ControlAction, Controls, MythKey, RightClick};
use mandrake_hud::attack_click;
use mandrake_hud::bar_action::{BarOutcome, bar_tail, run_bar_action};
use mandrake_hud::command_bar::{
    self, BarAction, GENERAL_SCATTER, GENERAL_STOP, GENERAL_TAUNT, SELECTION_MODE_ALLY,
    SELECTION_MODE_ATTACK_GROUND, SELECTION_MODE_INVENTORY, SELECTION_MODE_NORMAL,
    SELECTION_MODE_PRESET, SELECTION_MODE_SPECIAL, SelectionInventory,
};
use mandrake_hud::console_menu::{
    self as cm, ConsoleMenu, DETACH_PROMPTS, MENU_ALLIANCES, MENU_INVENTORY,
    MENU_INVENTORY_EAGER_FADE, MENU_TEAMMATES, MenuRow, SELECTION_MODE_DETACH,
};
use mandrake_hud::hud::Hud;
use mandrake_hud::local_input::{PresetEffect, PresetPoll, sniff_polled_action};
use mandrake_hud::picking::Myth2World;
use mandrake_hud::selection_input::{
    self as si, ActionBuilder, AttackGroundStep, InputAction, Outcome, PressContext,
    RightClickMode, SelectionMachine,
};
use mandrake_hud::selection_rules;
use mandrake_hud::unit_info;
use mandrake_sim::Simulation;
use mandrake_sim::net_game::DetachUnits;
use mandrake_sprites::interface_state::OrderFlagHide;
use mandrake_sprites::media;
use mandrake_sprites::move_marker::{self, LocalSprites, RemoveMode};
use mandrake_sprites::sprite_manager::SpriteManager;
use mandrake_sprites::unit_anim::{self, UnitAnimator};
use mandrake_tag::{MeshTag, MonsterSoundType};
use mandrake_view::camera::Camera;

use crate::input::{BUTTON_DOWN, Event, Input, KEY_DOWN, amiga_key};
use crate::menu::char_of;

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
    /// The console's menu above the view (teammates, alliances, inventory) and its fade.
    menu: ConsoleMenu,
    clock: std::time::Instant,
    /// The map's actions (a tutorial's) refused the last tick's input: the camera waits too.
    pub refused: bool,
    /// The popups' clock (`popup_now`), set by the frame loop.
    pub polls: i32,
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
            menu: ConsoleMenu::default(),
            clock: std::time::Instant::now(),
            refused: false,
            polls: 0,
        }
    }

    /// Whether a left click picks the target of an order for the selection (on the overhead map
    /// too, instead of moving the view).
    pub fn targeting(&self, hud: Option<&Hud>) -> bool {
        matches!(
            mode_of(hud),
            SELECTION_MODE_ATTACK_GROUND | SELECTION_MODE_SPECIAL
        ) && !self.selected.is_empty()
            && !self.machine.looking()
    }

    /// One tick of the pointer and the keys (the client's `update_selection` and
    /// `dispatch_press`).
    pub fn tick(
        &mut self,
        input: &mut Input,
        sim: &mut Simulation,
        scene: &Scene,
        mut hud: Option<&mut Hud>,
        map_order: Option<(i32, i32)>,
    ) {
        let mode = mode_of(hud.as_deref());
        let (top, width, rows) = scene.window;
        // In the inventory's menu the Backquote key picks "no item" instead of clearing the
        // selection (the client's `suppress_clear` and `press_key`).
        let backquote_item = mode == SELECTION_MODE_INVENTORY
            && !input.controls.options.tilde_ignores_inventory
            && input.keys.is_down(MythKey(0x10));
        let mut state = input.poll_state(scene.window);
        if backquote_item {
            state.clear_selection = false;
        }
        let polled = self.actions.poll(state);
        // The map's own actions see the input first: a tutorial waits for a control to be used,
        // and may refuse the rest.
        let accepted = sniff_polled_action(sim, polled, &input.take_engine_ids());
        self.refused = accepted.is_none();
        let action = accepted.unwrap_or_default();
        // The client's three attack-ground steps: a right press (by its option) before the click
        // is judged, the key's release after it, then the key itself.
        self.machine.modern_mouse_controls = input.controls.options.modern_mouse_controls;
        let replay = sim.engine.mode == 0;
        let step = self
            .machine
            .attack_ground_right_press(&action, &self.selected, replay);
        self.attack_ground_step(step, sim, hud.as_deref_mut());
        let mode = mode_of(hud.as_deref());
        // A click while the teammates' or the alliances' menu is up only ends the menu.
        let menu_exit = matches!(mode, SELECTION_MODE_DETACH | SELECTION_MODE_ALLY)
            && if self.machine.state() == si::State::Idle {
                action.flags.test(si::LEFT_PRESSED) || action.flags.test(si::RIGHT_PRESSED)
            } else {
                action.flags.test(si::LEFT_HELD) || action.flags.test(si::RIGHT_HELD)
            };
        let mut selection = self.selected.clone();
        let before = self.machine.state();
        let outcome = {
            let world = Myth2World::new(
                &*sim,
                scene.mesh,
                scene.camera,
                (width, rows),
                Some((scene.sprites, scene.animator)),
                selection.clone(),
                scene.sprites.set.scenery_objects.media.as_deref(),
                ((0, 0), media::local_time(sim.current_tick)),
            );
            let mut world = si::OverheadMapClick {
                world,
                point: map_order,
            };
            let m = &mut self.machine;
            m.left_drag_bands = input.controls.options.left_click_doesnt_gesture;
            m.alternate_unit_selection = input.controls.options.alternate_unit_selection;
            m.context = PressContext {
                game_type: sim.engine.game_type,
                game_options_high: sim.game_options_high,
                selection_mode: mode,
            };
            if menu_exit {
                Outcome::None
            } else {
                m.update(&action, &mut world, &mut selection)
            }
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
        if menu_exit {
            self.clear_marks(sim, hud.as_deref_mut());
            let at = self.menu_now();
            self.menu.set(-1, at);
            self.menu.follow_mode(SELECTION_MODE_NORMAL, at);
            println!("menu selection mode ended by a mouse press");
        }
        if selection != self.selected {
            self.set_selection(sim, selection, hud.as_deref_mut());
        }
        let ordered = self.outcome(outcome, &action, sim, &input.controls, mode);
        if ordered && let Some(h) = hud.as_deref_mut() {
            h.console.clear();
        }
        let keys_run = !mouse_busy && !f.test(si::CLEAR_SELECTION);
        if keys_run && mode_of(hud.as_deref()) == SELECTION_MODE_ATTACK_GROUND {
            let step = self.machine.attack_ground_countdown(&action);
            self.attack_ground_step(step, sim, hud.as_deref_mut());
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
        // The wheel over the preset groups and the inventory (the client's `wheel_poll` and
        // `cycle_inventory`).
        for up in std::mem::take(&mut input.preset_notches) {
            self.machine.presets.wheel_notch(up);
        }
        let effects = if polled && !preset_keys {
            let look = self.machine.looking();
            let sel = self.selected.clone();
            self.machine.presets.wheel_poll(&sim.engine, &sel, look)
        } else {
            self.machine.presets.drop_wheel();
            Vec::new()
        };
        self.preset_effects(effects, sim, hud.as_deref_mut(), input);
        for up in std::mem::take(&mut input.inventory_notches) {
            self.cycle_inventory(up, sim, hud.as_deref_mut());
        }
        if polled
            && !preset_keys
            && input
                .controls
                .is_held(ControlAction::CenterSelection, &input.keys)
        {
            self.center = Some(false);
        }
        if keys_run {
            let step = self
                .machine
                .attack_ground_key(&action, &self.selected, replay);
            self.attack_ground_step(step, sim, hud.as_deref_mut());
        }
        let presses = input.take_presses();
        if self.refused {
            return;
        }
        for (a, shift) in presses {
            match a {
                ControlAction::SelectAll
                | ControlAction::DetachUnits
                | ControlAction::Inventory
                    if preset_keys => {}
                ControlAction::SelectAll => self.select_all(sim, scene, hud.as_deref_mut()),
                ControlAction::ClearSelection if backquote_item => {
                    self.inventory_select_slot(
                        command_bar::INVENTORY_SLOT_NONE,
                        false,
                        true,
                        sim,
                        hud.as_deref_mut(),
                    );
                }
                ControlAction::ClearSelection => {
                    self.set_selection(sim, Vec::new(), hud.as_deref_mut())
                }
                // A tap shorter than a tick (held, it was done above).
                ControlAction::CenterSelection => {
                    if !input.controls.is_held(a, &input.keys) {
                        self.center = Some(false);
                    }
                }
                ControlAction::DetachUnits => self.detach_press(sim, hud.as_deref_mut()),
                ControlAction::Inventory => self.inventory_press(input, sim, hud.as_deref_mut()),
                _ => self.press(a, shift, input, sim, hud.as_deref_mut()),
            }
        }
    }

    /// An event while a chat line is typed (the client's `typing_key_myth` and `chat_click`): keys
    /// go into the line, a click cancels it and goes on. True when the event stops here.
    pub fn chat_event(
        &mut self,
        e: Event,
        input: &Input,
        sim: &mut Simulation,
        hud: Option<&mut Hud>,
    ) -> bool {
        let Some(hud) = hud.filter(|h| h.chat_typing()) else {
            return false;
        };
        let now = media::local_time(sim.current_tick);
        let (done, taken) = match e.kind {
            KEY_DOWN => {
                let Some(key) = amiga_key(e.code) else {
                    return true;
                };
                // Held keys the typing leaves alone: Shift, Caps Lock and the chat backlog's.
                if key == MythKey::SHIFT
                    || Some(key) == MythKey::from_name("Caps Lock")
                    || input.controls.actions_for_press(key, &input.keys)
                        == [ControlAction::DisplayChat]
                {
                    return false;
                }
                let shift = input.keys.is_down(MythKey::SHIFT);
                let ch = char_of(e.code, shift).and_then(|c| u8::try_from(c).ok());
                let ch = ch.map(|c| {
                    if input.caps_lock() {
                        c.to_ascii_uppercase()
                    } else {
                        c
                    }
                });
                (hud.chat_key(key, ch, now), true)
            }
            BUTTON_DOWN if e.code < 2 => {
                hud.console.input.click();
                (true, false)
            }
            _ => return false,
        };
        if done {
            if let Some((team, text)) = hud.finish_chat() {
                println!(
                    "chat {} \"{}\" at tick {}",
                    if team { "to the team" } else { "to everyone" },
                    String::from_utf8_lossy(&text),
                    sim.current_tick
                );
                mandrake_hud::net_lines::queue_chat(sim, team, &text);
            }
            self.marks
                .remove_local_sprites(RemoveMode::ClearUnlessTimed, now);
        }
        taken
    }

    /// The client's `attack_ground_step`: the mode in which a click attacks the ground.
    fn attack_ground_step(
        &mut self,
        step: AttackGroundStep,
        sim: &mut Simulation,
        hud: Option<&mut Hud>,
    ) {
        if step == AttackGroundStep::None {
            return;
        }
        self.clear_marks(sim, None);
        if let Some(h) = hud {
            match step {
                AttackGroundStep::Enter => h.attack_ground_mode(),
                AttackGroundStep::Exit => h.console.clear(),
                AttackGroundStep::None | AttackGroundStep::Refused => {}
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

    /// Units that died leave the selection, so the status bar and the next orders are without
    /// them.
    pub fn drop_dead(&mut self, sim: &mut Simulation, hud: Option<&mut Hud>) {
        let alive = |id: &u32| sim.units.get(id).is_some_and(|u| u.is_alive());
        if self.selected.iter().all(alive) {
            return;
        }
        let left = self.selected.iter().copied().filter(alive).collect();
        self.set_selection(sim, left, hud);
    }

    /// Units that go on under another id (the client's `follow_renamed_units`).
    pub fn follow_renamed(&mut self, renamed: &[(u32, u32)]) {
        if !renamed.is_empty() {
            unit_anim::follow_renamed(&mut self.selected, renamed);
            unit_anim::follow_renamed(&mut self.order_hide.units, renamed);
        }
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
                    | A::SelectAll
                    | A::CenterSelection
                    | A::ChatMessage
                    | A::DetachUnits
                    | A::FormBreakAlliance
                    | A::Inventory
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
            A::ChatMessage => {
                let shift = shift || input.keys.modifiers().shift;
                self.bar(BarAction::Whisper, shift, sim, hud);
                return;
            }
            A::FormBreakAlliance => {
                self.bar(BarAction::Ally, shift, sim, hud);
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
                if mode == SELECTION_MODE_DETACH {
                    self.detach_number(number, shift, sim, hud);
                    return;
                }
                if mode == SELECTION_MODE_INVENTORY {
                    let slot = if number == 9 {
                        command_bar::INVENTORY_SLOT_NONE
                    } else {
                        number as i32
                    };
                    self.inventory_select_slot(slot, shift, true, sim, hud);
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
                        h.show_preset_popup(&sim.engine, &self.selected, preset, self.polls);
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
                PresetEffect::AllyPick { number, shift } => {
                    let team =
                        mandrake_hud::bar_action::ally_pick(sim, hud.as_deref_mut(), number, shift);
                    if team.is_some() {
                        self.ally_menu(false);
                    }
                    println!("ally: number {number} picks team {team:?}");
                }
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
            BarOutcome::AllyMode => {
                self.ally_menu(true);
                println!("{action:?} for {} unit(s): ally mode", selection.len());
            }
            outcome => println!("{action:?} for {} unit(s): {outcome:?}", selection.len()),
        }
    }

    /// A command bar button (the client's `hud_event` for `Command`).
    pub fn bar_click(
        &mut self,
        kind: u8,
        shift: bool,
        sim: &mut Simulation,
        hud: Option<&mut Hud>,
    ) {
        if let Some(action) = command_bar::bar_action(kind) {
            self.bar(action, shift, sim, hud);
        }
    }

    fn menu_now(&self) -> i32 {
        self.clock.elapsed().as_millis() as i32
    }

    fn ally_menu(&mut self, open: bool) {
        let at = self.menu_now();
        if open {
            self.menu.set(MENU_ALLIANCES, at);
            self.menu.follow_mode(SELECTION_MODE_ALLY, at);
        } else {
            self.menu.set(-1, at);
            self.menu.follow_mode(SELECTION_MODE_NORMAL, at);
        }
    }

    /// Detach Units (the client's `detach_press`): straight to the one teammate, or the menu of
    /// teammates to pick from by number.
    fn detach_press(&mut self, sim: &mut Simulation, hud: Option<&mut Hud>) {
        self.clear_marks_only(sim);
        if self.selected.is_empty() || self.machine.looking() || sim.engine.mode == 0 {
            return;
        }
        let monsters = unit_info::selected_monsters(&sim.engine, &self.selected);
        let what = sim.detach_units(&monsters);
        println!("detach units: {} selected, {what:?}", monsters.len());
        match what {
            DetachUnits::Nothing => {}
            DetachUnits::To(player) => self.detach_to(player, sim, hud),
            DetachUnits::Choose(_) => {
                let at = self.menu_now();
                if let Some(h) = hud {
                    let (left, right) = h
                        .prompt_tags()
                        .map(|t| t.selection_prompts(DETACH_PROMPTS))
                        .unwrap_or_default();
                    h.console.set(&left, &right, SELECTION_MODE_DETACH);
                }
                self.menu.set(MENU_TEAMMATES, at);
                self.menu.follow_mode(SELECTION_MODE_DETACH, at);
            }
        }
    }

    fn detach_to(&mut self, player: i16, sim: &mut Simulation, mut hud: Option<&mut Hud>) {
        let look = self.machine.looking();
        if self.selected.is_empty() || look {
            return;
        }
        let monsters = unit_info::selected_monsters(&sim.engine, &self.selected);
        let queued = sim.queue_detach(&monsters, player, look);
        println!(
            "detach units: {} unit(s) to player {player}, queued {queued}",
            monsters.len()
        );
        let now = media::local_time(sim.current_tick);
        let selection = self.selected.clone();
        bar_tail(
            sim,
            hud.as_deref_mut(),
            &mut self.marks,
            &mut self.order_hide,
            &selection,
            now,
        );
        let at = self.menu_now();
        self.menu.set(-1, at);
        if player != sim.engine.local_player {
            self.machine.stop_looking();
            self.set_selection(sim, Vec::new(), hud);
        }
    }

    fn detach_number(
        &mut self,
        number: usize,
        shift: bool,
        sim: &mut Simulation,
        mut hud: Option<&mut Hud>,
    ) {
        let teammates = sim.teammates();
        let Some(player) = cm::pick(&teammates, number, shift) else {
            return;
        };
        self.detach_to(player, sim, hud.as_deref_mut());
        self.clear_marks(sim, hud);
        let at = self.menu_now();
        self.menu.set(-1, at);
    }

    fn clear_marks_only(&mut self, sim: &mut Simulation) {
        self.clear_marks(sim, None);
    }

    fn selection_inventory(&self, sim: &Simulation, hud: &Hud) -> Option<SelectionInventory> {
        let monsters = unit_info::selected_monsters(&sim.engine, &self.selected);
        SelectionInventory::from_selection(&sim.engine, &monsters, hud.tags_lookup(), false)
    }

    /// The Inventory key (the client's `inventory_press`): the inventory bar, or the console's
    /// menu of the selection's items.
    fn inventory_press(&mut self, input: &Input, sim: &mut Simulation, hud: Option<&mut Hud>) {
        let Some(h) = hud else {
            return;
        };
        if input.controls.options.use_control_bar_inventory {
            let inv = self.selection_inventory(sim, h);
            h.set_control_bar_inventory_items(inv);
            h.toggle_control_bar_inventory();
            return;
        }
        self.clear_marks_only(sim);
        if self.selected.is_empty() || self.machine.looking() || sim.engine.mode == 0 {
            return;
        }
        if self.selection_inventory(sim, h).is_none() {
            return;
        }
        let (left, right) = h
            .prompt_tags()
            .map(|t| t.selection_prompts(command_bar::INVENTORY_STRINGS))
            .unwrap_or_default();
        h.console.set(&left, &right, SELECTION_MODE_INVENTORY);
        let at = self.menu_now();
        self.menu.set(MENU_INVENTORY, at);
        self.menu.follow_mode(SELECTION_MODE_INVENTORY, at);
    }

    /// Makes `slot` the selection's active item, or drops it with `drop` (the client's
    /// `inventory_select_slot`).
    pub fn inventory_select_slot(
        &mut self,
        slot: i32,
        drop: bool,
        from_menu: bool,
        sim: &mut Simulation,
        mut hud: Option<&mut Hud>,
    ) -> bool {
        let inv = hud
            .as_deref()
            .and_then(|h| self.selection_inventory(sim, h));
        let Some(inv) = inv.filter(|_| {
            !self.selected.is_empty() && !self.machine.looking() && sim.engine.mode != 0
        }) else {
            if from_menu {
                self.clear_marks(sim, hud);
            }
            return false;
        };
        if slot >= inv.items.len() as i32 || slot < command_bar::INVENTORY_SLOT_NONE {
            return false;
        }
        let changed = !drop
            || slot >= 0
                && inv
                    .items
                    .get(slot as usize)
                    .is_some_and(|item| item.droppable);
        if changed {
            let (projectile_definition, raw_slot) = if slot == command_bar::INVENTORY_SLOT_NONE {
                (-1, -1)
            } else {
                let proj = inv.items[slot as usize].projectile;
                let w = &sim.engine;
                let first = unit_info::selected_monsters(w, &self.selected)
                    .into_iter()
                    .next()
                    .and_then(|m| {
                        w.combat(m).inventory.objects().iter().position(|&o| {
                            w.projectiles.iter().any(|p| {
                                p.object.index == i32::from(o)
                                    && p.object.kind == 4
                                    && p.definition == proj
                            })
                        })
                    })
                    .map_or(-1, |k| k as i16);
                (w.projectile_definition_index(proj), first)
            };
            let unit_ids = self.selected.clone();
            if drop {
                sim.queue_local_inventory_drop(mandrake_sim::LocalInventoryDrop {
                    projectile_definition,
                    slot: raw_slot,
                    unit_ids,
                });
            } else {
                sim.queue_local_inventory(mandrake_sim::LocalInventory {
                    projectile_definition,
                    slot: raw_slot,
                    unit_ids,
                });
            }
            println!(
                "inventory: {} slot {slot} (definition {projectile_definition}, raw slot {raw_slot})",
                if drop { "drop" } else { "select" }
            );
        }
        if from_menu {
            self.clear_marks(sim, hud.as_deref_mut());
            let at = self.menu_now();
            if changed && !drop {
                self.menu.set_inventory_eager_fade(slot, at);
            } else {
                self.menu.set(-1, at);
            }
            self.menu.follow_mode(SELECTION_MODE_NORMAL, at);
        }
        self.sync_inventory_bar(sim, hud);
        changed
    }

    /// One wheel notch over the selection's items (the client's `cycle_inventory`).
    fn cycle_inventory(&mut self, up: bool, sim: &mut Simulation, hud: Option<&mut Hud>) {
        if self.selected.is_empty() || self.machine.looking() || sim.engine.mode == 0 {
            return;
        }
        let Some(inv) = hud
            .as_deref()
            .and_then(|h| self.selection_inventory(sim, h))
        else {
            return;
        };
        let count = inv.items.len() as i32 + 1;
        let cur = if inv.active_unique >= command_bar::INVENTORY_SLOT_NONE {
            inv.active_unique + 1
        } else {
            0
        };
        let next = if up {
            (cur + count - 1) % count
        } else {
            (cur + 1) % count
        };
        if self.inventory_select_slot(next - 1, false, false, sim, hud) {
            let at = self.menu_now();
            self.menu.set_inventory_eager_fade(next - 1, at);
        }
    }

    /// The inventory bar's items follow the selection (the client's `sync_control_bar_inventory`).
    pub fn sync_inventory_bar(&self, sim: &Simulation, hud: Option<&mut Hud>) {
        if let Some(h) = hud
            && h.control_bar_inventory_open()
        {
            let inv = self.selection_inventory(sim, h);
            h.set_control_bar_inventory_items(inv);
        }
    }

    /// The console's menu to draw now: its rows and the band's and the text's transparency (the
    /// client's part of `render` that picks them).
    pub fn menu_rows(
        &mut self,
        sim: &Simulation,
        hud: &Hud,
        names: &[(mandrake_session::Text, mandrake_session::Text)],
    ) -> Option<(Vec<MenuRow>, u16, u16)> {
        let now = self.menu_now();
        self.menu.follow_mode(hud.console.selection_mode, now);
        let (mode, band, text) = self.menu.shown(now)?;
        let w = &sim.engine;
        let rows = match mode {
            MENU_TEAMMATES => sim.statistics().map(|s| cm::menu_rows(w, s.statistics))?,
            MENU_ALLIANCES => cm::alliance_menu_rows(w, names),
            MENU_INVENTORY | MENU_INVENTORY_EAGER_FADE => {
                let inv = self.selection_inventory(sim, hud)?;
                let active = (mode == MENU_INVENTORY_EAGER_FADE).then(|| self.menu.eager_slot());
                cm::inventory_menu_rows(&inv, active)
            }
            _ => return None,
        };
        Some((rows, band, text))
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
                println!("attack ground: {} unit(s) at {point:?}", selection.len());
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
