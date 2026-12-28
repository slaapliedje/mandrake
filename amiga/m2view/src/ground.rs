//! The marks a battle leaves on the ground, from the sim's events into the landscape's tiles, as the
//! client's `landscape_edit`.

use m2soft::maggie::MaggieLandscape;
use m2soft::marks::GroundMarks;
use mandrake_common::LocalRandom;
use mandrake_sprites::corpse::LandscapeEdit;
use mandrake_sprites::landscape_edit::apply_landscape_edit;
use mandrake_sprites::sprite_manager::SpriteManager;
use mandrake_view::landscape::{LandscapeTexels, PixelRect, ShadeOverlay};
use std::path::Path;
use std::time::{Duration, Instant};

pub struct Ground<'a> {
    marks: GroundMarks<'a>,
    random: LocalRandom,
    pub ready_ms: u128,
    edits: u32,
    texels: u64,
    apply_time: Duration,
    encode_time: Duration,
    longest: Duration,
}

impl<'a> Ground<'a> {
    /// `cache`: where the colour blend table is kept, one file a palette (it takes the V4 seconds).
    pub fn new(
        mut texels: LandscapeTexels,
        overlays: Vec<ShadeOverlay<'a>>,
        size: (u32, u32),
        cache: Option<&Path>,
    ) -> Self {
        let t = Instant::now();
        let key = texels
            .palette()
            .iter()
            .flatten()
            .fold(0xcbf2_9ce4_8422_2325u64, |h, &c| {
                (h ^ u64::from(c)).wrapping_mul(0x0000_0100_0000_01b3)
            });
        let file = cache.map(|d| d.join(format!("m2blend-{key:016x}.bin")));
        if let Some(table) = file.as_ref().and_then(|f| std::fs::read(f).ok()) {
            texels.set_blend_table(table);
        }
        if texels.blend_table().is_none() {
            texels.prepare_stains();
            if let (Some(f), Some(table)) = (&file, texels.blend_table()) {
                let _ = std::fs::write(f, table);
            }
        }
        Self {
            marks: GroundMarks::new(texels, overlays, size),
            random: LocalRandom::new(0),
            ready_ms: t.elapsed().as_millis(),
            edits: 0,
            texels: 0,
            apply_time: Duration::ZERO,
            encode_time: Duration::ZERO,
            longest: Duration::ZERO,
        }
    }

    pub fn apply(&mut self, edit: &LandscapeEdit, sprites: &SpriteManager) {
        let t = Instant::now();
        let rect = apply_landscape_edit(sprites, &mut self.marks.texels, edit, &mut self.random);
        if let Some(rect) = rect {
            self.marks.changed(rect);
            self.edits += 1;
        }
        self.apply_time += t.elapsed();
    }

    /// Up to `budget` texels of the changes in `view` into the tiles; how many there were.
    pub fn encode(
        &mut self,
        tiles: &mut MaggieLandscape,
        budget: u32,
        view: &dyn Fn(PixelRect) -> bool,
    ) -> u32 {
        let t = Instant::now();
        let texels = self.marks.encode(tiles, budget, view);
        self.texels += u64::from(texels);
        let t = t.elapsed();
        self.encode_time += t;
        self.longest = self.longest.max(t);
        texels
    }

    pub fn report(&self, frames: u32) -> String {
        let ms = |d: Duration| d.as_secs_f64() * 1000.0;
        format!(
            "ground marks: {} ({:.2} ms a frame to paint), {} texels encoded ({:.2} ms a frame, at most {:.1})",
            self.edits,
            ms(self.apply_time) / f64::from(frames.max(1)),
            self.texels,
            ms(self.encode_time) / f64::from(frames.max(1)),
            ms(self.longest)
        )
    }
}
