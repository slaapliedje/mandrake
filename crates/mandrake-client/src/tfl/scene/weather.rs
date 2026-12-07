use mandrake_common::LocalRandom;
use mandrake_view::billboard::BillboardInstance;
use mandrake_view::camera::Camera;
use tracing::info;

use crate::object_history::FRACTION_ONE;
use crate::tfl_game::TflReplay;
use crate::tfl_map::TflMap;
use crate::tfl_objects::TflSprites;

#[cfg(all(test, feature = "slow-tests"))]
use super::cull::tfl_region_parts;
use super::world_frame;

pub(super) const WEATHER_WARM_UP_TICKS: u32 = 300;

pub(in crate::tfl) struct TflWeather {
    pub(in crate::tfl) field: crate::particles::ParticleField,
    pub(super) wind: Option<crate::particles::LocalWind>,
    pub(super) visual: crate::unit_anim::SequenceVisual,
    pub(super) flags: Vec<u32>,
    pub(super) scale: i16,
    pub(super) sprites: Option<crate::particles::ParticleSprites>,
    pub(super) tick: u32,
    pub(in crate::tfl) fraction: i32,
}

impl TflWeather {
    pub(super) fn new(
        map: &TflMap,
        replay: &TflReplay,
        sprites: &mut TflSprites,
        eye: (i32, i32),
        random: &mut LocalRandom,
    ) -> Option<Self> {
        let sim = replay.sim()?;
        sim.particles.as_ref()?;
        let tag = sim.particle_system_tag()?;
        let definition = crate::particles::ParticleDefinition::parse_tfl(&map.tag(b"part", tag)?)?;
        let index = usize::try_from(definition.sequence).ok()?;
        let (visual, flags) =
            sprites.particle_sequence(map, definition.collection_reference, index)?;
        let shape = crate::particles::SequenceShape {
            views: visual.sequence.num_views as i16,
            frames: 0,
            ticks_per_frame: visual.sequence.ticks_per_frame,
        };
        let scale = definition.scale;
        let field = crate::particles::ParticleField::for_map_on(
            definition,
            shape,
            weather_density(replay, eye),
            random,
        );
        let wind = map
            .tag(b"mesh", map.mesh.mesh_id)
            .and_then(|m| {
                Some(mandrake_common::FourCC::new(
                    m.get(0xe4..0xe8)?.try_into().ok()?,
                ))
            })
            .filter(|id| !matches!(u32::from_be_bytes(id.0), 0 | 0xffff_ffff))
            .and_then(|id| crate::particles::LocalWind::new_on(&map.tag(b"wind", id)?, random));
        let mut w = Self {
            field,
            wind,
            visual,
            flags,
            scale,
            sprites: None,
            tick: replay.tick().saturating_sub(WEATHER_WARM_UP_TICKS),
            fraction: FRACTION_ONE,
        };
        w.follow(replay, eye, random);
        info!("TFL weather: part {tag}, sequence {index}");
        Some(w)
    }

    pub(in crate::tfl) fn follow(
        &mut self,
        replay: &TflReplay,
        eye: (i32, i32),
        random: &mut LocalRandom,
    ) {
        let now = replay.tick();
        if now <= self.tick {
            return;
        }
        let density = weather_density(replay, eye);
        for _ in self.tick..now {
            if let Some(w) = self.wind.as_mut() {
                std::mem::swap(w.random_mut(), random);
                w.update(1);
                std::mem::swap(w.random_mut(), random);
            }
            let wind = self
                .wind
                .as_ref()
                .map(crate::particles::LocalWind::velocity);
            std::mem::swap(self.field.random_mut(), random);
            self.field.update(1, density, wind);
            std::mem::swap(self.field.random_mut(), random);
        }
        self.tick = now;
    }

    #[cfg(all(test, feature = "slow-tests"))]
    pub(in crate::tfl) fn billboards(
        &self,
        camera: &Camera,
        size: (u32, u32),
        cells_across: (u32, u32),
        cells: &[mandrake_tag::tfl::TflCell],
        atlas: &mandrake_render::TextureAtlas,
    ) -> Vec<BillboardInstance> {
        let (view, region) = tfl_region_parts(camera, size, (0, 0), cells_across, cells);
        self.billboards_in(camera, &view, &region, cells_across, atlas)
    }

    pub(super) fn billboards_in(
        &self,
        camera: &Camera,
        view: &mandrake_view::view_region::RegionView,
        region: &mandrake_view::view_region::ViewRegion,
        (cols, rows): (u32, u32),
        atlas: &mandrake_render::TextureAtlas,
    ) -> Vec<BillboardInstance> {
        let Some(sprites) = self.sprites.as_ref() else {
            return Vec::new();
        };
        let frame = world_frame((cols, rows));
        let surfaces = self.field.surfaces(
            view,
            region,
            sprites,
            self.fraction - FRACTION_ONE,
            self.wind
                .as_ref()
                .map(crate::particles::LocalWind::velocity),
        );
        sprites.instances(
            &surfaces,
            atlas,
            frame,
            camera.view_axes(),
            sprites.shade(Default::default()),
        )
    }

    pub(super) fn make_sprites(&mut self, atlas: &mandrake_render::TextureAtlas) {
        self.sprites = Some(crate::particles::ParticleSprites::with_pixel_scale(
            &self.visual,
            crate::sprite_manager::frame_flags(&self.flags, self.visual.frames.len().max(1)),
            self.scale,
            crate::media::CoreRef::default(),
            |index| crate::sprite_manager::atlas_anchor(atlas, index),
            crate::tfl_objects::TFL_SPRITE_SCALE,
        ));
    }
}

pub(super) fn weather_density(replay: &TflReplay, (x, y): (i32, i32)) -> u16 {
    replay
        .sim()
        .and_then(|s| {
            let mesh = &s.data.mesh;
            s.particles
                .as_ref()?
                .density(x, y, mesh.cell_width as i16, mesh.cell_height as i16)
        })
        .unwrap_or(0)
}
