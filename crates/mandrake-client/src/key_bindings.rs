use mandrake_render::overlay::{OverlayDraw, OverlayImage, OverlayLayer, OverlayRenderer};
use mandrake_tag::Rect;

use crate::controls::{Binding, ControlAction, Controls, MythKey};

pub use mandrake_hud::key_bindings::*;

fn client_label(action: ControlAction) -> &'static str {
    use ControlAction as A;
    match action {
        A::Quit => "Quit",
        A::GameSpeedDown => "Game Speed Down",
        A::GameSpeedUp => "Game Speed Up",
        A::Screenshot => "Screenshot",
        A::ToggleFpsDisplay => "Frame Rate",
        A::ToggleFullscreen => "Full Screen",
        A::Quicksave => "Quicksave",
        A::ToggleStatusBar => "Status Bar",
        A::ToggleControlBar => "Control Bar",
        A::ShowScores => "Show Scores",
        A::ToggleScores => "Toggle Scores",
        A::ShowKeyBindings => "Show Key Bindings",
        A::ToggleReplayHud => "Replay HUD",
        A::DarkenLighting => "Darken Lighting",
        A::BrightenLighting => "Brighten Lighting",
        other => other.config_name(),
    }
}

fn action_name(names: &KeyNames, action: ControlAction) -> Vec<u8> {
    action
        .engine_id()
        .and_then(|id| names.actions.get(usize::from(id)))
        .filter(|s| !s.is_empty())
        .cloned()
        .unwrap_or_else(|| client_label(action).as_bytes().to_vec())
}

fn key_name(names: &KeyNames, key: MythKey) -> Vec<u8> {
    names
        .keys
        .get(usize::from(key.0))
        .filter(|s| !s.is_empty())
        .cloned()
        .unwrap_or_else(|| key.name().as_bytes().to_vec())
}

fn binding_name(names: &KeyNames, b: &Binding) -> Vec<u8> {
    let mut out = Vec::new();
    for (on, key) in [
        (b.modifiers.ctrl, MythKey::CONTROL),
        (b.modifiers.shift, MythKey::SHIFT),
        (b.modifiers.alt, MythKey::ALT_COMMAND),
    ] {
        if on {
            out.extend(key_name(names, key));
            out.push(b'+');
        }
    }
    out.extend(key_name(names, b.key));
    out
}

pub(crate) fn myth2_order() -> Vec<ControlAction> {
    ControlAction::ALL
        .iter()
        .copied()
        .filter(|a| a.engine_id().is_some() && a.preset_index().is_none())
        .collect()
}

pub(crate) fn rows(
    controls: &Controls,
    order: &[ControlAction],
    names: &KeyNames,
) -> Vec<KeyBindingRow> {
    let client = ControlAction::ALL
        .iter()
        .copied()
        .filter(|a| a.engine_id().is_none() && !order.contains(a));
    order
        .iter()
        .copied()
        .chain(client)
        .flat_map(|a| {
            controls.bindings(a).iter().map(move |b| KeyBindingRow {
                action: action_name(names, a),
                key: binding_name(names, b),
            })
        })
        .collect()
}

#[derive(Default)]
pub(crate) struct KeyBindingsImage {
    key: Option<(Vec<KeyBindingRow>, Rect)>,
    image: Option<(Rect, OverlayImage)>,
}

impl KeyBindingsImage {
    pub(crate) fn update(
        &mut self,
        renderer: &OverlayRenderer,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        rows: Option<&[KeyBindingRow]>,
        frame: Rect,
        style: &KeyBindingsStyle<'_>,
    ) {
        let Some(rows) = rows else {
            self.key = None;
            self.image = None;
            return;
        };
        if self
            .key
            .as_ref()
            .is_some_and(|(r, f)| r.as_slice() == rows && *f == frame)
        {
            return;
        }
        self.key = Some((rows.to_vec(), frame));
        self.image = image(rows, frame, style).map(|(r, bmp)| {
            let image = renderer.create_image(
                device,
                queue,
                bmp.width as u32,
                bmp.height as u32,
                &rgba(&bmp),
            );
            (r, image)
        });
    }

    pub(crate) fn draws(&self) -> Option<OverlayDraw<'_>> {
        let (r, image) = self.image.as_ref()?;
        Some(OverlayDraw::at(
            OverlayLayer::PostRasterization(PRIORITY),
            image,
            r.left,
            r.top,
            0xff,
        ))
    }
}

/// Myth II's table for these controls, in the game's order with its names.
pub(crate) fn set_myth2_rows(hud: &mut crate::hud::Hud, controls: Option<&Controls>) {
    let rows = controls.map(|c| rows(c, &myth2_order(), &hud.tags.key_names));
    hud.set_key_rows(rows);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names() -> KeyNames {
        let mut actions = vec![Vec::new(); 54];
        actions[2] = b"Move Forward".to_vec();
        actions[12] = b"Stop".to_vec();
        let mut keys = vec![Vec::new(); 100];
        keys[0x20] = b"W key".to_vec();
        KeyNames { actions, keys }
    }

    #[test]
    fn rows_are_the_live_bindings_with_the_games_names() {
        let (c, d) = crate::controls::Controls::with_override(
            "[bindings]\nmove_forward = [\"W\", \"Ctrl+Up\"]\nstop_units = []\n",
            "user.toml",
        );
        assert!(d.is_empty(), "{d:?}");
        let rows = rows(&c, &myth2_order(), &names());
        assert_eq!(rows[0].action, b"Move Forward".to_vec());
        assert_eq!(rows[0].key, b"W key".to_vec());
        assert_eq!(rows[1].key, b"Control+Up Arrow".to_vec());
        assert!(!rows.iter().any(|r| r.action == b"Stop".to_vec()));
        let f8 = rows
            .iter()
            .position(|r| r.action == b"Show Key Bindings".to_vec());
        assert_eq!(rows[f8.unwrap()].key, b"F8".to_vec());
        assert!(f8.unwrap() > rows.iter().position(|r| r.key == b"Tab".to_vec()).unwrap());
    }

    #[test]
    fn the_layout_is_tfls_two_columns() {
        assert_eq!(rows_per_column(28, (640, 480)), 14);
        assert_eq!(rows_per_column(27, (640, 480)), 14);
        assert_eq!(row_rect(0, 14), Rect::new(3, 3, 28, 313));
        assert_eq!(row_rect(13, 14), Rect::new(328, 3, 353, 313));
        assert_eq!(row_rect(14, 14), Rect::new(3, 323, 28, 633));
        assert_eq!(rows_per_column(44, (1024, 480)), 19);
        assert_eq!(row_rect(38, 19), Rect::new(3, 643, 28, 953));
        assert_eq!(rows_per_column(44, (640, 480)), 22);
    }
}
