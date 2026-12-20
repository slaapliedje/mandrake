use crate::app::ClientApp;
use crate::command_bar::{self, PromptTags};
use crate::{media, unit_info};
pub(crate) use mandrake_hud::console_menu::*;
use mandrake_sim::net_game::DetachUnits;
use mandrake_tag::Rect;
use tracing::info;

impl ClientApp {
    fn menu_now(&self) -> i32 {
        self.machine_clock.elapsed().as_millis() as i32
    }

    fn selected_monsters(&self) -> Vec<usize> {
        unit_info::selected_monsters(&self.sim.engine, &self.selected_unit_ids)
    }

    pub(super) fn detach_press(&mut self) {
        self.clear_local_order_marks(false);
        let game = self.sim.engine.mode != 0;
        if self.selected_unit_ids.is_empty() || self.selection_machine.looking() || !game {
            return;
        }
        let monsters = self.selected_monsters();
        let what = self.sim.detach_units(&monsters);
        info!(
            "Detach Units: {} selected, {what:?} (teammates {:?})",
            monsters.len(),
            self.sim.teammates()
        );
        match what {
            DetachUnits::Nothing => {}
            DetachUnits::To(player) => self.detach_to(player),
            DetachUnits::Choose(_) => {
                let at = self.menu_now();
                if let Some(h) = self.hud.as_mut() {
                    let (left, right) = h
                        .prompt_tags()
                        .map(|t| t.selection_prompts(DETACH_PROMPTS))
                        .unwrap_or_default();
                    h.console.set(&left, &right, SELECTION_MODE_DETACH);
                }
                self.detach_menu.set(MENU_TEAMMATES, at);
                self.detach_menu.follow_mode(SELECTION_MODE_DETACH, at);
            }
        }
    }

    fn detach_to(&mut self, player: i16) {
        let look = self.selection_machine.looking();
        if self.selected_unit_ids.is_empty() || look {
            return;
        }
        let monsters = self.selected_monsters();
        let queued = self.sim.queue_detach(&monsters, player, look);
        let local = self.sim.engine.local_player;
        let mut owners = std::collections::BTreeMap::<i16, usize>::new();
        {
            let w = &self.sim.engine;
            for m in w.monsters.iter().filter(|m| m.identifier != -1) {
                *owners.entry(m.owner).or_default() += 1;
            }
        }
        info!(
            "Detach Units: DETACH of {} units to player {player} queued {queued} at tick {} \
             (local player {local}; monsters by owner now {owners:?})",
            monsters.len(),
            self.sim.current_tick
        );
        let now = media::local_time(self.sim.current_tick);
        let selection = self.selected_unit_ids.clone();
        command_bar::bar_tail(
            &mut self.sim,
            self.hud.as_mut(),
            &mut self.local_sprites,
            &mut self.interface.order_hide,
            &selection,
            now,
        );
        let at = self.menu_now();
        self.detach_menu.set(-1, at);
        if player != local {
            self.selection_machine.stop_looking();
            self.set_selection(Vec::new());
        }
    }

    pub(super) fn detach_number(&mut self, number: usize, shift: bool) -> bool {
        if self.selection_mode() != SELECTION_MODE_DETACH {
            return false;
        }
        let teammates = self.sim.teammates();
        let Some(player) = pick(&teammates, number, shift) else {
            return true;
        };
        info!("Detach Units: number {number} (Shift {shift}) picks player {player}");
        self.detach_to(player);
        self.clear_local_order_marks(true);
        let at = self.menu_now();
        self.detach_menu.set(-1, at);
        true
    }

    pub(super) fn detach_mouse_exit(&mut self) {
        self.clear_local_order_marks(true);
        let at = self.menu_now();
        self.detach_menu.set(-1, at);
        self.detach_menu
            .follow_mode(command_bar::SELECTION_MODE_NORMAL, at);
        info!("Menu selection mode ended by mouse press");
    }

    pub(super) fn ally_menu_open(&mut self) {
        let at = self.menu_now();
        self.detach_menu.set(MENU_ALLIANCES, at);
        self.detach_menu
            .follow_mode(command_bar::SELECTION_MODE_ALLY, at);
    }

    pub(super) fn ally_menu_close(&mut self) {
        let at = self.menu_now();
        self.detach_menu.set(-1, at);
        self.detach_menu
            .follow_mode(command_bar::SELECTION_MODE_NORMAL, at);
    }

    pub(crate) fn selection_inventory(&self) -> Option<command_bar::SelectionInventory> {
        let hud = self.hud.as_ref()?;
        let monsters = self.selected_monsters();
        command_bar::SelectionInventory::from_selection(
            &self.sim.engine,
            &monsters,
            hud.tags_lookup(),
            false,
        )
    }

    pub(crate) fn sync_control_bar_inventory(&mut self) {
        let use_bar = self.controls.options.use_control_bar_inventory;
        if !use_bar {
            if let Some(shown) = self
                .hud
                .as_mut()
                .and_then(crate::hud::Hud::exit_control_bar_inventory)
            {
                crate::region_view::VIEW_BARS.set_control_bar(shown);
            }
            return;
        }
        let open = self
            .hud
            .as_ref()
            .is_some_and(crate::hud::Hud::control_bar_inventory_open);
        if !open {
            return;
        }
        let inv = self.selection_inventory();
        if let Some(hud) = self.hud.as_mut() {
            hud.set_control_bar_inventory_items(inv);
        }
    }

    pub(super) fn inventory_press(&mut self) {
        if self.controls.options.use_control_bar_inventory {
            let inv = self.selection_inventory();
            let Some(shown) = self.hud.as_mut().and_then(|h| {
                h.set_control_bar_inventory_items(inv);
                h.toggle_control_bar_inventory()
            }) else {
                return;
            };
            crate::region_view::VIEW_BARS.set_control_bar(shown);
            return;
        }
        self.clear_local_order_marks(false);
        let game = self.sim.engine.mode != 0;
        if self.selected_unit_ids.is_empty() || self.selection_machine.looking() || !game {
            return;
        }
        if self.selection_inventory().is_none() {
            return;
        }
        let at = self.menu_now();
        if let Some(h) = self.hud.as_mut() {
            let (left, right) = h
                .prompt_tags()
                .map(|t| t.selection_prompts(command_bar::INVENTORY_STRINGS))
                .unwrap_or_default();
            h.console
                .set(&left, &right, command_bar::SELECTION_MODE_INVENTORY);
        }
        self.detach_menu.set(MENU_INVENTORY, at);
        self.detach_menu
            .follow_mode(command_bar::SELECTION_MODE_INVENTORY, at);
    }

    pub(super) fn inventory_select_slot(&mut self, slot: i32, drop: bool, from_menu: bool) -> bool {
        if self.selected_unit_ids.is_empty()
            || self.selection_machine.looking()
            || self.sim.engine.mode == 0
        {
            if from_menu {
                self.clear_local_order_marks(true);
            }
            return false;
        }
        let Some(inv) = self.selection_inventory() else {
            if from_menu {
                self.clear_local_order_marks(true);
            }
            return false;
        };
        if slot >= inv.items.len() as i32 || slot < command_bar::INVENTORY_SLOT_NONE {
            return false;
        }
        let changed = if drop {
            slot >= 0
                && inv
                    .items
                    .get(slot as usize)
                    .is_some_and(|item| item.droppable)
        } else {
            true
        };
        if changed {
            let (projectile_definition, raw_slot) = if slot == command_bar::INVENTORY_SLOT_NONE {
                (-1, -1)
            } else {
                let proj = inv.items[slot as usize].projectile;
                let w = &self.sim.engine;
                let def_idx = w.projectile_definition_index(proj);
                let first_slot = self
                    .selected_monsters()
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
                (def_idx, first_slot)
            };
            let unit_ids = self.selected_unit_ids.clone();
            if drop {
                self.sim
                    .queue_local_inventory_drop(mandrake_sim::LocalInventoryDrop {
                        projectile_definition,
                        slot: raw_slot,
                        unit_ids,
                    });
                info!(
                    "Inventory: queued drop for slot {slot} (def {projectile_definition}, raw slot {raw_slot}) on {} unit(s)",
                    self.selected_unit_ids.len()
                );
            } else {
                self.sim
                    .queue_local_inventory(mandrake_sim::LocalInventory {
                        projectile_definition,
                        slot: raw_slot,
                        unit_ids,
                    });
                info!(
                    "Inventory: queued select for slot {slot} (def {projectile_definition}, raw slot {raw_slot}) on {} unit(s)",
                    self.selected_unit_ids.len()
                );
            }
        }
        if from_menu {
            self.clear_local_order_marks(true);
            let at = self.menu_now();
            if changed && !drop {
                self.detach_menu.set_inventory_eager_fade(slot, at);
            } else {
                self.detach_menu.set(-1, at);
            }
            self.detach_menu
                .follow_mode(command_bar::SELECTION_MODE_NORMAL, at);
        }
        self.sync_control_bar_inventory();
        changed
    }

    pub(super) fn inventory_number(&mut self, number: usize, shift: bool) -> bool {
        if self.selection_mode() != command_bar::SELECTION_MODE_INVENTORY {
            return false;
        }
        let slot = if number == 9 {
            command_bar::INVENTORY_SLOT_NONE
        } else {
            number as i32
        };
        self.inventory_select_slot(slot, shift, true);
        true
    }

    pub(super) fn cycle_inventory(&mut self, up: bool) {
        if self.selected_unit_ids.is_empty()
            || self.selection_machine.looking()
            || self.sim.engine.mode == 0
        {
            return;
        }
        let Some(inv) = self.selection_inventory() else {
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
        let next_slot = next - 1;
        if self.inventory_select_slot(next_slot, false, false) {
            let at = self.menu_now();
            self.detach_menu.set_inventory_eager_fade(next_slot, at);
        }
    }
}

pub(crate) fn detach_this_tick(sim: &mandrake_sim::Simulation) -> bool {
    sim.commands_by_tick
        .get(&sim.current_tick)
        .into_iter()
        .flatten()
        .any(|c| c.command_type == mandrake_rec::CommandType::Detach)
}

pub(crate) fn log_owners(sim: &mandrake_sim::Simulation) {
    let w = &sim.engine;
    let mut owners = std::collections::BTreeMap::<i16, usize>::new();
    for m in w.monsters.iter().filter(|m| m.identifier != -1) {
        *owners.entry(m.owner).or_default() += 1;
    }
    info!(
        "Detach Units: a DETACH ran in tick {}: monsters by owner {owners:?}",
        sim.current_tick - 1
    );
}

#[derive(Default)]
pub(crate) struct MenuImages {
    key: Option<(Vec<MenuRow>, Rect)>,
    rows: Vec<(
        Rect,
        Option<[u8; 3]>,
        mandrake_render::overlay::OverlayImage,
    )>,
    white: Option<mandrake_render::overlay::OverlayImage>,
}

impl MenuImages {
    pub(crate) fn update(
        &mut self,
        renderer: &mandrake_render::overlay::OverlayRenderer,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        tags: &PromptTags,
        rows: Vec<MenuRow>,
        frame: Rect,
    ) {
        if self.white.is_none() {
            self.white = Some(renderer.create_image(device, queue, 1, 1, &[0xff; 4]));
        }
        let key = (rows, frame);
        if self.key.as_ref() == Some(&key) {
            return;
        }
        self.rows = key
            .0
            .iter()
            .map(|row| {
                let (w, h, rgba) = row_rgba(tags, row);
                let fill = row.fill.map(|rgb| rgb.map(|c| (c >> 8) as u8));
                (
                    row_rect(frame, row),
                    fill,
                    renderer.create_image(device, queue, w, h, &rgba),
                )
            })
            .collect();
        self.key = Some(key);
    }

    pub(crate) fn draws(
        &self,
        band: u16,
        text: u16,
    ) -> Vec<mandrake_render::overlay::OverlayDraw<'_>> {
        use mandrake_render::overlay::{OverlayDraw, OverlayLayer, transparency_alpha};
        let layer = OverlayLayer::PostRasterization(1);
        let Some(white) = &self.white else {
            return Vec::new();
        };
        let mut draws = Vec::new();
        for (r, fill, image) in &self.rows {
            if let Some(rgb) = fill {
                draws.push(OverlayDraw::fill(
                    layer,
                    white,
                    [r.left, r.top, r.right - r.left, r.bottom - r.top],
                    *rgb,
                    transparency_alpha(band),
                ));
            }
            draws.push(OverlayDraw::at(
                layer,
                image,
                r.left,
                r.top,
                transparency_alpha(text),
            ));
        }
        draws
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn backslash_is_the_detach_units_key() {
        use crate::controls::{Binding, ControlAction, Controls};
        let backslash = Binding::parse("Backslash").unwrap();
        let controls = Controls::default();
        assert_eq!(controls.bindings(ControlAction::DetachUnits), [backslash]);
        assert_eq!(ControlAction::DetachUnits.config_name(), "detach_units");
    }
}
