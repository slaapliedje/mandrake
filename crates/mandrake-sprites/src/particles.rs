use mandrake_common::FourCC;
use mandrake_common::LocalRandom;
use mandrake_sim::particles::ParticleSystem;
use mandrake_tag::collection::INSTANCE_FLAG_VELOCITY_ALIGNED;
use mandrake_view::billboard::SpriteFrames;
use mandrake_view::billboard::{
    BILLBOARD_FLAG_MIRROR_Y, BILLBOARD_FLAG_PRERENDER_LAYER, BillboardInstance,
};
use mandrake_view::media::{ShadingSlot, build_tinting_shader};
use mandrake_view::model_surfaces::WorldFrame;
use mandrake_view::projectile::{EngineViewRows, InstanceRect, VelocityQuad};
use mandrake_view::view_region::{RegionView, ViewRegion};

use crate::media;
use crate::unit_anim::SequenceVisual;

const MAX_PARTICLES: usize = 0x100;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParticleDefinition {
    pub flags: u32,
    pub collection_reference: FourCC,
    pub min_depth: i32,
    pub fade_start: i32,
    pub fade_end: i32,
    pub sequence: i16,
    pub count: i16,
    pub scale: i16,
    pub ambient_sound: Option<FourCC>,
    pub splash_group: Option<FourCC>,
    pub splash_tries: i16,
    pub splash_period: i16,
    pub velocity: [i32; 3],
    pub velocity_range: [i32; 3],
    pub grid: i16,
    pub top: i16,
    pub floor: i16,
    pub cell_shift: u32,
    pub first_bitmap: bool,
}

const FLAG_FADES: u32 = 4;

const TFL_GRID: i16 = 4;
const TFL_TOP: i16 = 0xc00;
const TFL_FLOOR: i16 = 0;
const TFL_CELL_SHIFT: u32 = 10;

impl ParticleDefinition {
    pub fn parse(d: &[u8]) -> Option<Self> {
        if d.len() < 0x66 {
            return None;
        }
        let i16_at = |o: usize| i16::from_be_bytes([d[o], d[o + 1]]);
        let i32_at = |o: usize| i32::from_be_bytes([d[o], d[o + 1], d[o + 2], d[o + 3]]);
        let grid = i16_at(0x5c);
        if grid <= 0 || grid & (grid - 1) != 0 {
            return None;
        }
        Some(Self {
            flags: i32_at(0) as u32,
            collection_reference: FourCC::new([d[4], d[5], d[6], d[7]]),
            min_depth: i32_at(0x08),
            fade_start: i32_at(0x0c),
            fade_end: i32_at(0x10),
            sequence: i16_at(0x14),
            count: i16_at(0x16).clamp(0, 0x100),
            scale: i16_at(0x1a),
            ambient_sound: Some(FourCC::new([d[0x54], d[0x55], d[0x56], d[0x57]]))
                .filter(|a| !matches!(u32::from_be_bytes(a.0), 0 | 0xffff_ffff)),
            splash_group: Some(FourCC::new([d[0x58], d[0x59], d[0x5a], d[0x5b]]))
                .filter(|g| !matches!(u32::from_be_bytes(g.0), 0 | 0xffff_ffff)),
            splash_tries: i16_at(0x62),
            splash_period: i16_at(0x64),
            velocity: [i32_at(0x1c), i32_at(0x20), i32_at(0x24)],
            velocity_range: [i32_at(0x28), i32_at(0x2c), i32_at(0x30)],
            grid,
            top: i16_at(0x5e),
            floor: i16_at(0x60),
            cell_shift: 9,
            first_bitmap: false,
        })
    }

    pub fn parse_tfl(d: &[u8]) -> Option<Self> {
        if d.len() < 0x5c {
            return None;
        }
        let mut padded = d.to_vec();
        padded.resize(padded.len().max(0x66), 0);
        padded[0x5c..0x5e].copy_from_slice(&TFL_GRID.to_be_bytes());
        let mut def = Self::parse(&padded)?;
        def.count = i16::from_be_bytes([d[0x16], d[0x17]]);
        def.top = TFL_TOP;
        def.floor = TFL_FLOOR;
        def.splash_tries = 0;
        def.splash_period = 0;
        def.cell_shift = TFL_CELL_SHIFT;
        def.first_bitmap = true;
        Some(def)
    }

    pub fn parse_m3(d: &[u8]) -> Option<Self> {
        let mut def = Self::parse(d)?;
        def.count = i16::from_be_bytes([d[0x16], d[0x17]]).clamp(0, 2048);
        Some(def)
    }
}

pub fn observer_intensity(
    system: &ParticleSystem,
    point: (i32, i32),
    mesh_cells: (i32, i32),
) -> u16 {
    let mut system = system.clone();
    system.definition.flags &= !2;
    system
        .intensity([point.0, point.1, 0], mesh_cells)
        .unwrap_or(0)
}

pub fn splash_intensity(system: &ParticleSystem, point: (i32, i32), mesh_cells: (i32, i32)) -> u16 {
    if system.definition.flags & 2 != 0 {
        0
    } else {
        observer_intensity(system, point, mesh_cells)
    }
}

fn target_count(count: i16, intensity: u16) -> i16 {
    ((i32::from(count) * i32::from(intensity)) >> 16) as i16
}

pub fn ambient_volume(active: i16, count: i16) -> i16 {
    if count == 0 {
        return 0;
    }
    ((i32::from(active) << 8) / i32::from(count)) as i16
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SequenceShape {
    pub views: i16,
    pub frames: i16,
    pub ticks_per_frame: i16,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Particle {
    used: bool,
    view: i16,
    frame: i16,
    phase: u16,
    position: [i32; 3],
    next: i16,
    velocity: [i32; 3],
}

#[derive(Clone, Debug)]
pub struct ParticleField {
    definition: ParticleDefinition,
    shape: SequenceShape,
    particles: Vec<Particle>,
    first_free: usize,
    end: usize,
    active: i16,
    side: i32,
    cells: Vec<i16>,
    random: LocalRandom,
}

fn drawn(random: &mut LocalRandom, range: i32) -> i32 {
    if range > 0 {
        (i32::from(random.next_u16()).wrapping_mul(range)) >> 16
    } else {
        0
    }
}

impl ParticleField {
    pub fn for_map(
        definition: ParticleDefinition,
        shape: SequenceShape,
        intensity: u16,
        seed: u32,
    ) -> Self {
        let mut random = LocalRandom::new(seed);
        let mut field = Self::for_map_on(definition, shape, intensity, &mut random);
        field.random = random;
        field
    }

    pub fn for_map_on(
        definition: ParticleDefinition,
        shape: SequenceShape,
        intensity: u16,
        random: &mut LocalRandom,
    ) -> Self {
        let n = definition.grid as usize;
        let mut field = Self {
            side: i32::from(definition.grid) << definition.cell_shift,
            definition,
            shape,
            particles: vec![Particle::default(); MAX_PARTICLES],
            first_free: 0,
            end: 0,
            active: 0,
            cells: vec![-1; n * n],
            random: LocalRandom::new(0),
        };
        std::mem::swap(&mut field.random, random);
        for _ in 0..target_count(field.definition.count, intensity) {
            field.spawn();
        }
        std::mem::swap(&mut field.random, random);
        field
    }

    pub fn random_mut(&mut self) -> &mut LocalRandom {
        &mut self.random
    }

    fn cell_of(&self, x: i32, y: i32) -> usize {
        let shift = self.definition.cell_shift;
        ((y >> shift) * i32::from(self.definition.grid) + (x >> shift)) as usize
    }

    fn new_datum(&mut self) -> Option<usize> {
        let i = (self.first_free..MAX_PARTICLES).find(|&i| !self.particles[i].used)?;
        self.first_free = i + 1;
        self.end = self.end.max(i + 1);
        self.active += 1;
        self.particles[i] = Particle {
            used: true,
            ..Particle::default()
        };
        Some(i)
    }

    fn delete_datum(&mut self, i: usize) {
        self.particles[i].used = false;
        self.first_free = self.first_free.min(i);
        if i + 1 == self.end {
            while self.end > 0 {
                self.end -= 1;
                if self.end == 0 || self.particles[self.end - 1].used {
                    break;
                }
            }
        }
        self.active -= 1;
    }

    fn spawn(&mut self) {
        let Some(i) = self.new_datum() else {
            return;
        };
        let def = &self.definition;
        let r = &mut self.random;
        let x = drawn(r, self.side);
        let y = drawn(r, self.side);
        let velocity = [0, 1, 2].map(|k| {
            ((def.velocity[k] >> 8) + drawn(r, def.velocity_range[k] >> 8)).wrapping_shl(8)
        });
        let view = drawn(r, i32::from(self.shape.views)) as i16;
        let frame = drawn(r, i32::from(self.shape.frames)) as i16;
        let p = &mut self.particles[i];
        p.position = [x, y, i32::from(def.top)];
        p.velocity = velocity;
        p.view = view;
        p.frame = frame;
    }

    pub fn ambient_sound(&self) -> Option<FourCC> {
        self.definition.ambient_sound
    }

    pub fn ambient_volume(&self) -> i16 {
        ambient_volume(self.active, self.definition.count)
    }

    pub fn update(&mut self, ticks: i32, intensity: u16, wind: Option<[i32; 3]>) {
        let target = target_count(self.definition.count, intensity);
        if self.active < target {
            for _ in 0..target - self.active {
                self.spawn();
            }
        }
        let ticks_per_frame = i32::from(self.shape.ticks_per_frame).max(1);
        let frames = i32::from(self.shape.frames);
        let wind = wind.unwrap_or([0; 3]);
        self.cells.fill(-1);
        let mut i = 0;
        while i < self.end {
            if !self.particles[i].used {
                i += 1;
                continue;
            }
            let side = self.side;
            let (floor, top) = (self.definition.floor, self.definition.top);
            let p = &mut self.particles[i];
            if frames > 1 {
                let phase = (i32::from(p.phase) + ticks) & 0xffff;
                p.phase = (phase % ticks_per_frame) as u16;
                p.frame = ((phase / ticks_per_frame + i32::from(p.frame)) % frames) as i16;
            }
            let step = |k: usize, p: &Particle| {
                (p.velocity[k].wrapping_add(wind[k]).wrapping_mul(ticks) >> 16) + p.position[k]
            };
            let x = step(0, p).wrapping_add(side) & (side - 1);
            let y = step(1, p).wrapping_add(side) & (side - 1);
            let mut z = step(2, p);
            let mut delete = false;
            if z < i32::from(floor) {
                z = i32::from(top);
                delete = target < self.active;
            }
            p.position = [x, y, z];
            if delete {
                self.delete_datum(i);
            } else {
                let cell = self.cell_of(x, y);
                let p = &mut self.particles[i];
                p.next = self.cells[cell];
                self.cells[cell] = i as i16;
            }
            i += 1;
        }
    }

    pub fn surfaces(
        &self,
        view: &RegionView,
        region: &ViewRegion,
        sprites: &ParticleSprites,
        fraction: i32,
        wind: Option<[i32; 3]>,
    ) -> Vec<ParticleSurface> {
        let def = &self.definition;
        let n = i32::from(def.grid);
        let ints = view.integers();
        let wind_v = wind.unwrap_or([0; 3]);
        let mut out = Vec::new();
        for row in region.first_row..region.last_row {
            let Some((first, last)) = region.span(row) else {
                continue;
            };
            for col in i32::from(first)..i32::from(last) {
                let mut next = self.cells[((row % n) * n + col % n) as usize];
                while next >= 0 {
                    let p = &self.particles[next as usize];
                    next = p.next;
                    // A loop, not an array `map`: on the 68k the closure was not inlined.
                    let mut moved = [0i32; 3];
                    for k in 0..3 {
                        let v = p.velocity[k].wrapping_add(wind_v[k]);
                        moved[k] =
                            p.position[k] + ((i64::from(v) * i64::from(fraction)) >> 32) as i32;
                    }
                    let world = [
                        (((col / n) * n) << def.cell_shift) + moved[0],
                        (((row / n) * n) << def.cell_shift) + moved[1],
                        moved[2],
                    ];
                    if let Some(s) =
                        particle_surface_with(def, p, world, (view, &ints), sprites, wind)
                    {
                        out.push(s);
                    }
                }
            }
        }
        out
    }

    pub fn load_state(&mut self, text: &str) -> Result<usize, String> {
        self.particles.fill(Particle::default());
        self.cells.fill(-1);
        let (mut count, mut end) = (0, 0);
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            let v: Vec<i32> = line
                .split_whitespace()
                .map(str::parse)
                .collect::<Result<_, _>>()
                .map_err(|e| format!("{line:?}: {e}"))?;
            let [index, view, frame, phase, x, y, z, vx, vy, vz] = v[..] else {
                return Err(format!("{line:?}: not 10 fields"));
            };
            let i = usize::try_from(index)
                .ok()
                .filter(|&i| i < MAX_PARTICLES)
                .ok_or_else(|| format!("{line:?}: index"))?;
            if !(0..self.side).contains(&x) || !(0..self.side).contains(&y) {
                return Err(format!("{line:?}: position out of bounds"));
            }
            let cell = self.cell_of(x, y);
            let Some(&head) = self.cells.get(cell) else {
                return Err(format!("{line:?}: position out of bounds"));
            };
            self.particles[i] = Particle {
                used: true,
                view: view as i16,
                frame: frame as i16,
                phase: phase as u16,
                position: [x, y, z],
                next: head,
                velocity: [vx, vy, vz],
            };
            self.cells[cell] = i as i16;
            count += 1;
            end = end.max(i + 1);
        }
        self.active = count as i16;
        self.end = end;
        self.first_free = 0;
        Ok(count)
    }

    /// How many particles are alive (none on a map whose weather is off or hasn't started).
    pub fn active(&self) -> i16 {
        self.active
    }

    /// The drops in view as lines on the screen, for a renderer that draws them itself (the
    /// Apollo V4's CPU). Unlike [`Self::surfaces`] this needs no [`ViewRegion`] (on the V4 it
    /// cost more than drawing the rain): the field's tile is repeated over the map within the
    /// fade distance (`reach` when the definition does not fade), each repeat is tested against
    /// the view as a whole, then each drop on its own.
    ///
    /// - The view region holds the map cells whose ground is on the screen, or up to a tenth of
    ///   its height above it; here each drop's own ground point is tested instead, with
    ///   `ground(x, y)` giving the ground's height at a world point.
    /// - As in the original, a drop is listed only when its image's upright rectangle is inside
    ///   the view.
    /// - The field falls to a fixed floor, so on high ground many drops are inside the hill,
    ///   where the PC's depth test hides them: a drop below the ground is left out. Drops are not
    ///   hidden behind hills.
    ///
    /// On cr01 the result is the client's list less the drops inside the ground, give or take a
    /// few at the screen's edges. `map` is the map's size in world units. The drops are placed
    /// with the region view's projection (pixels in the view), which has the centre objects use,
    /// a few pixels off the camera's: unnoticeable for rain, and much cheaper on the V4.
    #[allow(clippy::too_many_arguments)]
    pub fn screen_streaks(
        &self,
        view: &RegionView,
        ground: &dyn Fn(i32, i32) -> i32,
        sprites: &ParticleSprites,
        fraction: i32,
        wind: Option<[i32; 3]>,
        map: (i32, i32),
        reach: i32,
        out: &mut Vec<ScreenStreak>,
    ) {
        out.clear();
        let def = &self.definition;
        let fades = def.flags & FLAG_FADES != 0;
        let far = if fades { def.fade_end } else { reach };
        let ints = view.integers();
        let wind_v = wind.unwrap_or([0; 3]);
        let side = self.side;
        let [ex, ey] = [view.eye[0] as i32, view.eye[1] as i32];
        let tiles = |e: i32, size: i32| {
            let lo = (e - far).max(0) / side;
            let hi = (e + far).min(size - 1).max(0) / side;
            lo..=hi
        };
        // What doesn't depend on the tile, once per particle: its position between ticks, its
        // image and that image's rectangle, its streak's direction, and its offset in view
        // coordinates (the view transform is linear: a drop's view coordinates are its tile's
        // plus its own, to within a unit).
        let eye_i = [view.eye[0] as i32, view.eye[1] as i32, view.eye[2] as i32];
        let mut drops = Vec::with_capacity(self.end);
        for p in self.particles[..self.end].iter().filter(|p| p.used) {
            let mut moved = [0i32; 3];
            for k in 0..3 {
                let v = p.velocity[k].wrapping_add(wind_v[k]);
                // `v * fraction >> 32`, without the 68k's 64-bit multiply call (`fraction` is a
                // part of 65536).
                let low = ((v as u32 & 0xffff) * fraction as u32) >> 16;
                moved[k] = p.position[k] + (((v >> 16) * fraction + low as i32) >> 16);
            }
            let Some(mut q) = self.prepare(p, sprites, wind) else {
                continue;
            };
            q.moved = moved;
            q.offset = ints.view_coords_i([
                eye_i[0] + moved[0],
                eye_i[1] + moved[1],
                eye_i[2] + moved[2],
            ]);
            drops.push(q);
        }
        if drops.is_empty() {
            return;
        }
        // The original's cull (`particle_surface_with`): the image's upright rectangle, even for
        // a streak, wholly inside the view. A screen edge is `centre + edge * focal / ahead`;
        // multiplied through by `ahead` (> 0), each test is a sum of view coordinates > 0. So is
        // each limit on the depth. The sums are linear, so each is a part of the drop's own plus
        // one of its tile's: the tests are six compares a drop, and the largest of a group's
        // parts rejects the whole group. Focal and centre in 16ths of a pixel.
        let focal16 = (view.focal * 16.0) as i32;
        let [cx16, cy16] = view.center.map(|c| c * 16);
        let [w16, h16] = view.size.map(|c| c * 16);
        let sums = |[right, up, depth]: [i32; 3], [left_e, right_e, top_e, bottom_e]: [i32; 4]| {
            let ahead = -depth;
            [
                ahead,
                -ahead,
                (right + left_e) * focal16 + cx16 * ahead,
                (w16 - cx16) * ahead - (right + right_e) * focal16,
                cy16 * ahead - (up + top_e) * focal16,
                (up + bottom_e) * focal16 - (cy16 - h16) * ahead,
            ]
        };
        // The drops by where they are in the tile, on a grid of BUCKETS x BUCKETS: a repeat only
        // partly in view then walks the drops of its parts in view.
        const BUCKETS: i32 = 4;
        const SUMS: usize = 6;
        let bucket_of = |m: [i32; 3]| {
            let b = |c: i32| (c * BUCKETS / side.max(1)).clamp(0, BUCKETS - 1);
            (b(m[1]) * BUCKETS + b(m[0])) as usize
        };
        let mut starts = [0u32; (BUCKETS * BUCKETS) as usize + 1];
        for q in &drops {
            starts[bucket_of(q.moved) + 1] += 1;
        }
        for k in 1..starts.len() {
            starts[k] += starts[k - 1];
        }
        let mut order = vec![([0i32; SUMS], 0u32); drops.len()];
        let mut fill = starts;
        let mut most = [i32::MIN; SUMS];
        let mut bucket_most = [[i32::MIN; SUMS]; (BUCKETS * BUCKETS) as usize];
        for (i, q) in drops.iter().enumerate() {
            let b = bucket_of(q.moved);
            let own = sums(q.offset, q.rect);
            for k in 0..SUMS {
                most[k] = most[k].max(own[k]);
                bucket_most[b][k] = bucket_most[b][k].max(own[k]);
            }
            order[fill[b] as usize] = (own, i as u32);
            fill[b] += 1;
        }
        for ty in tiles(ey, map.1) {
            for tx in tiles(ex, map.0) {
                let (ox, oy) = (tx * side, ty * side);
                let base = ints.view_coords_i([ox, oy, 0]);
                let [near, end, left, right, top, bottom] = sums(base, [0; 4]);
                let (near, end) = (def.min_depth - near, -far - end);
                let (left, right, top, bottom) = (-left, -right, -top, -bottom);
                // Written out: an iterator's `all` became calls on the 68k. Those that reject the
                // most come first.
                let inside = |own: &[i32; SUMS]| {
                    own[4] > top
                        && own[5] > bottom
                        && own[2] > left
                        && own[3] > right
                        && own[0] > near
                        && own[1] > end
                };
                if !inside(&most) {
                    continue;
                }
                for (b, bucket) in bucket_most.iter().enumerate() {
                    if !inside(bucket) {
                        continue;
                    }
                    for (own, i) in &order[starts[b] as usize..starts[b + 1] as usize] {
                        if !inside(own) {
                            continue;
                        }
                        let q = &drops[*i as usize];
                        let depth = base[2] + q.offset[2];
                        let world = [ox + q.moved[0], oy + q.moved[1], q.moved[2]];
                        if world[0] >= map.0 || world[1] >= map.1 {
                            continue;
                        }
                        let ahead = -depth;
                        let k = view.focal / ahead as f32;
                        let floor_z = ground(world[0], world[1]);
                        if world[2] < floor_z {
                            continue;
                        }
                        // The ground point on the screen (x in (0, w), y in (-h / 10, h)), tested
                        // in integers like the rectangle above: the renderer's projection cost a
                        // float divide and a call for each of the many drops that end here.
                        let [gr, gu, gd] = ints.view_coords_i([world[0], world[1], floor_z]);
                        let ga = -gd;
                        let ground_seen = ga > 0
                            && gr * focal16 > -cx16 * ga
                            && gr * focal16 < (w16 - cx16) * ga
                            && gu * focal16 < (cy16 + h16 / 10) * ga
                            && gu * focal16 > (cy16 - h16) * ga;
                        if !ground_seen {
                            continue;
                        }
                        let mut transparency = 0;
                        if fades && -depth > def.fade_start {
                            let f = (-depth - def.fade_start) as f32
                                / (def.fade_end - def.fade_start) as f32;
                            transparency = (f * 65536.0).min(65535.0) as u16;
                        }
                        let Some(shape) = streak_shape(&ints, view, q, world, k) else {
                            continue;
                        };
                        out.push(ScreenStreak {
                            bitmap: q.index as u16,
                            transparency,
                            depth: ahead,
                            shape,
                        });
                    }
                }
            }
        }
    }
}

impl ParticleField {
    /// A live particle's image, rectangle and streak direction (`moved` and `offset` zero).
    fn prepare(
        &self,
        p: &Particle,
        sprites: &ParticleSprites,
        wind: Option<[i32; 3]>,
    ) -> Option<Prepared> {
        let def = &self.definition;
        let (view_index, frame) = if def.first_bitmap {
            (0, 0)
        } else {
            (p.view, p.frame)
        };
        let index = sprites.index(view_index, frame)?;
        let bitmap = sprites.bitmaps[index].as_ref()?;
        let scaled = |word: i16| (i32::from(word) * sprites.scale) >> 8;
        let rect = bitmap.rect;
        let rect = [
            scaled(rect.left),
            scaled(rect.right),
            scaled(rect.top),
            scaled(rect.bottom),
        ];
        let direction = if bitmap.flags & INSTANCE_FLAG_VELOCITY_ALIGNED == 0 {
            None
        } else {
            let v = match wind {
                None => p.velocity,
                Some(w) => [w[0], w[1], p.velocity[2].wrapping_add(w[2])],
            };
            let [vx, vy, vz] = v.map(|c| (c >> 16) as f32);
            let len = (vx * vx + vy * vy + vz * vz).sqrt();
            if len == 0.0 {
                return None;
            }
            Some([vx / len, vy / len, vz / len])
        };
        Some(Prepared {
            moved: [0; 3],
            offset: [0; 3],
            index,
            rect,
            direction,
            mirror: bitmap.flags & 1 != 0,
        })
    }
}

/// A drop's shape on the screen at `world`, `k` = focal / its distance ahead.
fn streak_shape(
    ints: &mandrake_view::view_region::ViewIntegers<'_>,
    view: &RegionView,
    q: &Prepared,
    world: [i32; 3],
    k: f32,
) -> Option<StreakShape> {
    // View coordinates to the view's pixels (`None` behind the eye): the region view's
    // projection, one divide (the renderer's, through a closure, cost a call and a float
    // transform for each end of each drop drawn).
    let (cxf, cyf) = (view.center[0] as f32, view.center[1] as f32);
    let to_screen = |[r, u, d]: [i32; 3]| {
        (d < 0).then(|| {
            let k = view.focal / -d as f32;
            [cxf + r as f32 * k, cyf - u as f32 * k]
        })
    };
    let [left_e, right_e, top_e, bottom_e] = q.rect;
    Some(match q.direction {
        None => {
            // The screen rectangle of `particle_surface_with`, about the projected centre.
            let [sx, sy] = to_screen(ints.view_coords_i(world))?;
            StreakShape::Sprite {
                x: [sx + left_e as f32 * k, sx + right_e as f32 * k],
                y: [sy - top_e as f32 * k, sy - bottom_e as f32 * k],
                mirror: q.mirror,
            }
        }
        Some(u) => {
            // Float coordinates through `view_coords`'s cheap conversion (a plain `as` costs
            // float compares on the 68080).
            let w = [world[0] as f32, world[1] as f32, world[2] as f32];
            let end = |a: i32| {
                let a = a as f32;
                to_screen(ints.view_coords([w[0] - a * u[0], w[1] - a * u[1], w[2] - a * u[2]]))
            };
            StreakShape::Line {
                ends: [end(left_e)?, end(right_e)?],
                width: (top_e - bottom_e) as f32 * k,
            }
        }
    })
}

/// The V4's rain: a fixed number of the field's drops kept in front of the camera. Each falls
/// with a live particle's speed and image (and the wind); one that leaves the view, falls into
/// the ground or goes past the fade is placed again at a random point in view. The original's
/// field repeats its tile over the whole map and tests every copy of every drop (on cr01 about
/// 1,400 a frame for 90 on screen); this projects only the drops it keeps. A look for the V4,
/// not the original's method: where the drops are differs, how many, how they look and fall
/// does not.
pub struct NearRain {
    drops: Vec<NearDrop>,
    random: LocalRandom,
    /// The time of the last call, in 65536ths of a tick.
    last: Option<i64>,
}

struct NearDrop {
    world: [f32; 3],
    /// World units a tick.
    velocity: [f32; 3],
    image: Prepared,
}

impl NearRain {
    pub fn new(seed: u32) -> Self {
        Self {
            drops: Vec::new(),
            random: LocalRandom::new(seed),
            last: None,
        }
    }

    fn unit(&mut self) -> f32 {
        f32::from(self.random.next_u16()) / 65536.0
    }

    /// Keeps `count` drops falling in view and lists them as [`ParticleField::screen_streaks`]
    /// does. `time` is the game time in 65536ths of a tick.
    #[allow(clippy::too_many_arguments)]
    pub fn streaks(
        &mut self,
        field: &ParticleField,
        view: &RegionView,
        ground: &dyn Fn(i32, i32) -> i32,
        sprites: &ParticleSprites,
        time: i64,
        wind: Option<[i32; 3]>,
        reach: i32,
        count: usize,
        out: &mut Vec<ScreenStreak>,
    ) {
        out.clear();
        let def = &field.definition;
        let fades = def.flags & FLAG_FADES != 0;
        let far = if fades { def.fade_end } else { reach };
        let near = def.min_depth.max(1);
        if far <= near {
            return;
        }
        let ticks = self
            .last
            .map_or(0.0, |l| ((time - l).clamp(0, 8 << 16)) as f32 / 65536.0);
        self.last = Some(time);
        let ints = view.integers();
        let (top, floor) = (i32::from(def.top) as f32, i32::from(def.floor) as f32);
        let live: Vec<&Particle> = field.particles[..field.end]
            .iter()
            .filter(|p| p.used)
            .collect();
        if live.is_empty() {
            self.drops.clear();
            return;
        }
        let wind_v = wind.unwrap_or([0; 3]);
        self.drops.truncate(count);
        let [cx16, cy16] = view.center.map(|c| c * 16);
        let [w16, h16] = view.size.map(|c| c * 16);
        let focal16 = (view.focal * 16.0) as i32;
        let mut k = 0;
        // Placing a drop can fail (no rain where the view looks), so tries are limited a frame.
        let mut tries = 8 * count + 16;
        // The ground's height where the view's centre meets it, for placing drops.
        let plane = {
            let a = &view.axes;
            let at = |d: f32| [0, 1, 2].map(|c| view.eye[c] - d * a[2][c]);
            let below = |p: [f32; 3]| p[2] < ground(p[0] as i32, p[1] as i32) as f32;
            let (mut lo, mut hi) = (near as f32, far as f32);
            if below(at(hi)) {
                for _ in 0..8 {
                    let mid = 0.5 * (lo + hi);
                    if below(at(mid)) {
                        hi = mid;
                    } else {
                        lo = mid;
                    }
                }
            }
            let p = at(lo);
            ground(p[0] as i32, p[1] as i32) as f32
        };
        let (near_f, far_f) = (near as f32, far as f32);
        let h = view.size[1] as f32;
        // How far a ray rises or falls a unit ahead gives where it meets the ground, taken as
        // flat at that height.
        let ray_end = |dz: f32| {
            if dz < 0.0 {
                ((view.eye[2] - plane) / -dz).clamp(near_f, far_f)
            } else {
                far_f
            }
        };
        // The rain in front of each band of screen rows (the cube of how far its rays reach),
        // summed: new drops pick a band from it.
        const BANDS: usize = 32;
        let mut cdf = [0f32; BANDS + 1];
        for b in 0..BANDS {
            let sy = (0.5 - (b as f32 + 0.5) / BANDS as f32) * 0.9 * h;
            let a = &view.axes;
            let share = (ray_end(sy * a[1][2] / view.focal - a[2][2]) - near_f) / (far_f - near_f);
            cdf[b + 1] = cdf[b] + share * share * share;
        }
        let pick = |cdf: &[f32; BANDS + 1], r: f32| {
            (cdf[BANDS] > 0.0).then(|| cdf[1..].iter().position(|&c| r < c).unwrap_or(BANDS - 1))
        };
        while k < count {
            if k == self.drops.len() {
                if tries == 0 {
                    break;
                }
                tries -= 1;
                // A new drop at a random point in view: a row band in proportion to the rain in
                // front of it, then a distance whose density grows with its square (the largest
                // of three draws): together they fill the view's volume evenly.
                let Some(band) = pick(&cdf, self.unit() * cdf[BANDS]) else {
                    break;
                };
                let sy = (0.5 - (band as f32 + self.unit()) / BANDS as f32) * 0.9 * h;
                let sx = (self.unit() - 0.5) * 0.9 * view.size[0] as f32;
                let a = &view.axes;
                let ray = [
                    (sx * a[0][0] + sy * a[1][0]) / view.focal - a[2][0],
                    (sx * a[0][1] + sy * a[1][1]) / view.focal - a[2][1],
                    (sx * a[0][2] + sy * a[1][2]) / view.focal - a[2][2],
                ];
                let end = ray_end(ray[2]);
                let u = self.unit().max(self.unit()).max(self.unit());
                let d = near_f + u * (end - near_f);
                let world = [
                    view.eye[0] + d * ray[0],
                    view.eye[1] + d * ray[1],
                    view.eye[2] + d * ray[2],
                ];
                if world[2] < floor
                    || world[2] > top
                    || world[2]
                        < ground(
                            mandrake_view::f32_to_i32(world[0]),
                            mandrake_view::f32_to_i32(world[1]),
                        ) as f32
                {
                    continue;
                }
                let p = live[(usize::from(self.random.next_u16()) * live.len()) >> 16];
                let Some(image) = field.prepare(p, sprites, wind) else {
                    continue;
                };
                let velocity =
                    [0, 1, 2].map(|c| p.velocity[c].wrapping_add(wind_v[c]) as f32 / 65536.0);
                self.drops.push(NearDrop {
                    world,
                    velocity,
                    image,
                });
            }
            let q = &mut self.drops[k];
            for c in 0..3 {
                q.world[c] += q.velocity[c] * ticks;
            }
            let world = [
                mandrake_view::f32_to_i32(q.world[0]),
                mandrake_view::f32_to_i32(q.world[1]),
                mandrake_view::f32_to_i32(q.world[2]),
            ];
            let [right, up, depth] = ints.view_coords_i(world);
            let ahead = -depth;
            let [left_e, right_e, top_e, bottom_e] = q.image.rect;
            let gone = ahead <= near
                || ahead >= far
                || world[2] < ground(world[0], world[1])
                || (right + left_e) * focal16 <= -cx16 * ahead
                || (right + right_e) * focal16 >= (w16 - cx16) * ahead
                || (up + top_e) * focal16 >= cy16 * ahead
                || (up + bottom_e) * focal16 <= (cy16 - h16) * ahead;
            if gone {
                self.drops.swap_remove(k);
                continue;
            }
            let mut transparency = 0;
            if fades && ahead > def.fade_start {
                let f = (ahead - def.fade_start) as f32 / (def.fade_end - def.fade_start) as f32;
                transparency = (f * 65536.0).min(65535.0) as u16;
            }
            if let Some(shape) =
                streak_shape(&ints, view, &q.image, world, view.focal / ahead as f32)
            {
                out.push(ScreenStreak {
                    bitmap: q.image.index as u16,
                    transparency,
                    depth: ahead,
                    shape,
                });
            }
            k += 1;
        }
    }
}

/// A live particle's part of [`ParticleField::screen_streaks`] that is the same in every tile.
struct Prepared {
    moved: [i32; 3],
    offset: [i32; 3],
    index: usize,
    /// The image's rectangle (left, right, top, bottom), scaled.
    rect: [i32; 4],
    /// The streak's direction for a velocity-aligned image.
    direction: Option<[f32; 3]>,
    mirror: bool,
}

/// How a drop is drawn on the screen (see [`ParticleField::screen_streaks`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum StreakShape {
    /// A velocity-aligned drop: a line from the image's left end to its right end (the image's
    /// x runs along the streak), `width` pixels across.
    Line { ends: [[f32; 2]; 2], width: f32 },
    /// A drop drawn upright (snow): the image's left and right edges `x` and top and bottom `y`
    /// in pixels.
    Sprite {
        x: [f32; 2],
        y: [f32; 2],
        mirror: bool,
    },
}

/// A drop on the screen: its image (an index for [`ParticleSprites::atlas_index`]), its fade
/// (0 opaque, 65535 gone), how far ahead of the eye it is (world units, for fog) and its shape.
/// Positions are pixels in the view.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScreenStreak {
    pub bitmap: u16,
    pub transparency: u16,
    pub depth: i32,
    pub shape: StreakShape,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParticleShape {
    Streak([i16; 3]),
    Rectangle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParticleSurface {
    pub world: [i32; 3],
    pub view: i16,
    pub frame: i16,
    pub transparency: u16,
    pub shape: ParticleShape,
}

#[cfg(test)]
fn particle_surface(
    def: &ParticleDefinition,
    p: &Particle,
    world: [i32; 3],
    view: &RegionView,
    sprites: &ParticleSprites,
    wind: Option<[i32; 3]>,
) -> Option<ParticleSurface> {
    particle_surface_with(def, p, world, (view, &view.integers()), sprites, wind)
}

fn particle_surface_with(
    def: &ParticleDefinition,
    p: &Particle,
    world: [i32; 3],
    (view, ints): (&RegionView, &mandrake_view::view_region::ViewIntegers<'_>),
    sprites: &ParticleSprites,
    wind: Option<[i32; 3]>,
) -> Option<ParticleSurface> {
    let [right, up, depth] = ints.view_coords([world[0] as f32, world[1] as f32, world[2] as f32]);
    let fades = def.flags & FLAG_FADES != 0;
    if depth >= -def.min_depth || (fades && depth <= -def.fade_end) {
        return None;
    }
    let (view_index, frame) = if def.first_bitmap {
        (0, 0)
    } else {
        (p.view, p.frame)
    };
    let bitmap = sprites.bitmap(view_index, frame)?;
    let scale = i32::from(def.scale);
    let scaled = |word: i16| (i32::from(word) * scale) >> 8;
    let k = view.focal / depth as f32;
    let [cx, cy] = view.center.map(|c| c as f32);
    let x0 = mandrake_view::f32_to_i32(cx - (right + scaled(bitmap.rect.left)) as f32 * k);
    let x1 = mandrake_view::f32_to_i32(cx - (right + scaled(bitmap.rect.right)) as f32 * k);
    let y0 = mandrake_view::f32_to_i32((up + scaled(bitmap.rect.top)) as f32 * k + cy);
    let y1 = mandrake_view::f32_to_i32((up + scaled(bitmap.rect.bottom)) as f32 * k + cy);
    if x0 <= 0 || x1 >= view.size[0] || y0 <= 0 || y1 >= view.size[1] || x0 >= x1 || y0 >= y1 {
        return None;
    }
    let mut transparency = 0;
    if fades {
        let d = i32::from(depth.wrapping_neg() as i16);
        if d > def.fade_start {
            let f = (d - def.fade_start) as f32 / (def.fade_end - def.fade_start) as f32;
            transparency = (f * 65536.0) as i64 as u16;
        }
    }
    let shape = if bitmap.flags & INSTANCE_FLAG_VELOCITY_ALIGNED == 0 {
        ParticleShape::Rectangle
    } else {
        let word = |v: i32| (v >> 16) as i16;
        ParticleShape::Streak(match wind {
            None => p.velocity.map(word),
            Some(w) => [
                word(w[0]),
                word(w[1]),
                word(p.velocity[2].wrapping_add(w[2])),
            ],
        })
    };
    Some(ParticleSurface {
        world,
        view: view_index,
        frame,
        transparency,
        shape,
    })
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParticleBitmap {
    atlas_index: usize,
    world_size: [f32; 2],
    rect: InstanceRect,
    flags: u32,
}

#[derive(Clone, Debug, Default)]
pub struct ParticleSprites {
    bitmaps: Vec<Option<ParticleBitmap>>,
    frames: usize,
    scale: i32,
    core: media::CoreRef,
}

impl ParticleSprites {
    pub fn new(
        visual: &SequenceVisual,
        flags: impl Fn(usize, usize) -> u32,
        scale: i16,
        core: media::CoreRef,
        anchor: impl Fn(usize) -> [f32; 2],
    ) -> Self {
        Self::with_pixel_scale(visual, flags, scale, core, anchor, 1.0)
    }

    pub fn with_pixel_scale(
        visual: &SequenceVisual,
        flags: impl Fn(usize, usize) -> u32,
        scale: i16,
        core: media::CoreRef,
        anchor: impl Fn(usize) -> [f32; 2],
        pixel_scale: f32,
    ) -> Self {
        let frames = visual.frames.len();
        let views = usize::from(visual.sequence.num_views).max(1);
        let mut bitmaps = Vec::with_capacity(views * frames);
        for view in 0..views {
            #[allow(clippy::needless_range_loop)]
            for frame in 0..frames {
                let sprite = visual.frames[frame]
                    .views
                    .get(view)
                    .and_then(Option::as_ref);
                bitmaps.push(sprite.map(|s| {
                    let world_size = s.world_size.map(|v| v * pixel_scale);
                    ParticleBitmap {
                        atlas_index: s.atlas_index,
                        world_size,
                        rect: InstanceRect::from_sprite(world_size, anchor(s.atlas_index)),
                        flags: flags(view, frame),
                    }
                }));
            }
        }
        Self {
            bitmaps,
            frames,
            scale: i32::from(scale),
            core,
        }
    }

    pub fn refresh_atlas_entries(
        &mut self,
        upgraded: &std::collections::BTreeMap<usize, [f32; 2]>,
        anchor: impl Fn(usize) -> [f32; 2],
    ) {
        for bitmap in self.bitmaps.iter_mut().flatten() {
            if let Some(&[rx, ry]) = upgraded.get(&bitmap.atlas_index) {
                bitmap.world_size[0] *= rx;
                bitmap.world_size[1] *= ry;
                bitmap.rect =
                    InstanceRect::from_sprite(bitmap.world_size, anchor(bitmap.atlas_index));
            }
        }
    }

    pub fn shade(&self, global_tint: media::CoreTint) -> [u8; 8] {
        let tint = self.core.resolve(global_tint);
        let slot = ShadingSlot {
            kind: -1,
            ..ShadingSlot::default()
        };
        build_tinting_shader(slot, tint.fraction, tint.color, slot)
    }

    fn bitmap(&self, view: i16, frame: i16) -> Option<&ParticleBitmap> {
        let (v, f) = (usize::try_from(view).ok()?, usize::try_from(frame).ok()?);
        self.bitmaps.get(v * self.frames + f)?.as_ref()
    }

    fn index(&self, view: i16, frame: i16) -> Option<usize> {
        let (v, f) = (usize::try_from(view).ok()?, usize::try_from(frame).ok()?);
        let i = v * self.frames + f;
        (i < self.bitmaps.len()).then_some(i)
    }

    /// How many images the drops can show ([`ScreenStreak::bitmap`] is below this).
    pub fn bitmap_count(&self) -> usize {
        self.bitmaps.len()
    }

    /// Image `i`'s place in the sprite atlas, if the collection has it.
    pub fn atlas_index(&self, i: usize) -> Option<usize> {
        Some(self.bitmaps.get(i)?.as_ref()?.atlas_index)
    }

    pub fn instances(
        &self,
        surfaces: &[ParticleSurface],
        atlas: &dyn SpriteFrames,
        frame: WorldFrame,
        axes: ([f32; 3], [f32; 3], [f32; 3]),
        shade: [u8; 8],
    ) -> Vec<BillboardInstance> {
        let rows = EngineViewRows::from_camera_axes(axes.0, axes.1, axes.2);
        let k = self.scale as f32 / 256.0;
        let mut out = Vec::with_capacity(surfaces.len());
        for s in surfaces {
            let Some(bitmap) = self.bitmap(s.view, s.frame) else {
                continue;
            };
            let w = s.world;
            let position = frame.from_engine([w[0] as f32, w[1] as f32, w[2] as f32]);
            let (size, flip) = match s.shape {
                ParticleShape::Streak(_) => (bitmap.world_size, false),
                ParticleShape::Rectangle => (
                    [bitmap.world_size[0] * k, bitmap.world_size[1] * k],
                    bitmap.flags & 1 != 0,
                ),
            };
            let Some(base) =
                atlas.create_instance_with_world_size(bitmap.atlas_index, position, size, flip)
            else {
                continue;
            };
            // Finished in place in the list: each move of the 112-byte instance is a memcpy call
            // on the 68k, and this runs for every raindrop.
            out.push(base);
            let instance = out.last_mut().expect("just pushed");
            match s.shape {
                ParticleShape::Streak(velocity) => {
                    VelocityQuad::new(&rows, velocity, bitmap.rect, self.scale, false)
                        .apply(instance, false);
                }
                ParticleShape::Rectangle => {
                    if bitmap.flags & 2 != 0 {
                        instance.flags |= BILLBOARD_FLAG_MIRROR_Y;
                    }
                }
            }
            instance.apply_shade(shade);
            instance.flags |= BILLBOARD_FLAG_PRERENDER_LAYER;
            if s.transparency != 0 {
                instance.tint[3] *= mandrake_view::media::surface_opacity(s.transparency);
            }
        }
        out
    }
}

#[derive(Clone, Debug)]
pub struct LocalWind {
    period: i32,
    period_range: i32,
    rate: i32,
    base: [i32; 3],
    range: [i32; 3],
    countdown: i32,
    velocity: [i32; 3],
    target: [i32; 3],
    random: LocalRandom,
}

impl LocalWind {
    pub fn new_on(d: &[u8], random: &mut LocalRandom) -> Option<Self> {
        let i32_at = |o: usize| Some(i32::from_be_bytes(d.get(o..o + 4)?.try_into().ok()?));
        let mut w = Self {
            period: i32_at(0x04)?,
            period_range: i32_at(0x08)?,
            rate: i32_at(0x0c)?,
            base: [i32_at(0x10)?, i32_at(0x14)?, i32_at(0x18)?],
            range: [i32_at(0x1c)?, i32_at(0x20)?, i32_at(0x24)?],
            countdown: 0,
            velocity: [0; 3],
            target: [0; 3],
            random: LocalRandom::new(0),
        };
        std::mem::swap(&mut w.random, random);
        w.change();
        std::mem::swap(&mut w.random, random);
        w.velocity = w.target;
        Some(w)
    }

    fn change(&mut self) {
        self.countdown = if self.period_range > 0 {
            self.period + (i32::from(self.random.next_u16()).wrapping_mul(self.period_range) >> 16)
        } else {
            self.period
        };
        for k in 0..3 {
            let d = if (self.range[k] & !0xff) > 0 {
                i32::from(self.random.next_u16()).wrapping_mul(self.range[k] >> 8) >> 16
            } else {
                0
            };
            self.target[k] = (self.base[k] & !0xff).wrapping_add(d << 8);
        }
    }

    pub fn update(&mut self, ticks: i32) {
        self.countdown -= ticks;
        let step = self.rate.wrapping_mul(ticks);
        if self.countdown < 1 {
            self.change();
        }
        for k in 0..3 {
            let (v, t) = (self.velocity[k], self.target[k]);
            self.velocity[k] = if t < v {
                (v - step).max(t)
            } else if v < t {
                (v + step).min(t)
            } else {
                v
            };
        }
    }

    pub fn velocity(&self) -> [i32; 3] {
        self.velocity
    }

    pub fn random_mut(&mut self) -> &mut LocalRandom {
        &mut self.random
    }
}

pub fn definition_of_mesh(
    mesh_data: &[u8],
    tag: impl Fn(&[u8; 4], FourCC) -> Option<Vec<u8>>,
) -> Option<ParticleDefinition> {
    let id: [u8; 4] = mesh_data.get(0x50..0x54)?.try_into().ok()?;
    if matches!(u32::from_be_bytes(id), 0 | 0xffff_ffff) {
        return None;
    }
    ParticleDefinition::parse(&tag(b"part", FourCC::new(id))?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rain() -> ParticleDefinition {
        ParticleDefinition {
            flags: 5,
            collection_reference: FourCC::new(*b"rain"),
            min_depth: 2048,
            fade_start: 14336,
            fade_end: 18432,
            sequence: 0,
            count: 80,
            scale: 192,
            ambient_sound: Some(FourCC::new(*b"amra")),
            splash_group: Some(FourCC::new(*b"fosp")),
            splash_tries: 1,
            splash_period: 8,
            velocity: [-7 << 16, -7 << 16, -65 << 16],
            velocity_range: [0xe0001, 0xe0001, 0x140001],
            grid: 8,
            top: 2048,
            floor: -512,
            cell_shift: 9,
            first_bitmap: false,
        }
    }

    const TFL_RAIN: &str = "00000004 6d617261 00000400 00001c00 00002400 000000c8 000300c0 fff90000 \
         fff90000 ffbf0000 000e0001 000e0001 00140001 01000100 01000100 0a8c0a8d 00000000 01c2012d \
         0a8c0a8d 99996667 03840000 616d7261 6d617772";

    fn tfl_rain_bytes() -> Vec<u8> {
        let hex: String = TFL_RAIN.chars().filter(|c| !c.is_whitespace()).collect();
        let mut b: Vec<u8> = (0..hex.len() / 2)
            .map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap())
            .collect();
        b.resize(0x80, 0);
        b
    }

    #[test]
    fn a_tfl_part_tag_keeps_myth_ii_s_fields_and_tfl_s_square() {
        let d = ParticleDefinition::parse_tfl(&tfl_rain_bytes()).unwrap();
        assert_eq!(d.collection_reference, FourCC::new(*b"mara"));
        assert_eq!(
            (d.flags, d.min_depth, d.fade_start, d.fade_end),
            (4, 0x400, 0x1c00, 0x2400)
        );
        assert_eq!((d.sequence, d.count, d.scale), (0, 200, 0xc0));
        assert_eq!(d.velocity, [-7 << 16, -7 << 16, -65 << 16]);
        assert_eq!(d.velocity_range, [0xe0001, 0xe0001, 0x140001]);
        assert_eq!(d.ambient_sound, Some(FourCC::new(*b"amra")));
        assert_eq!(d.splash_group, Some(FourCC::new(*b"mawr")));
        assert_eq!((d.grid, d.top, d.floor, d.cell_shift), (4, 0xc00, 0, 10));
        assert!(d.first_bitmap);
    }

    #[test]
    fn a_local_wind_moves_toward_its_targets() {
        let tag: Vec<u8> = [
            0,
            0x1e,
            0x5b,
            0x2666,
            -40 << 16,
            -40 << 16,
            0,
            0x50_0001,
            0x50_0001,
            0,
        ]
        .iter()
        .flat_map(|v: &i32| v.to_be_bytes())
        .collect();
        let mut w = LocalWind::new_on(&tag, &mut LocalRandom::new(0)).unwrap();
        assert_eq!(w.velocity(), w.target);
        assert!((30..=30 + 0x5b).contains(&w.countdown));
        for _ in 0..2000 {
            let before = w.velocity();
            w.update(1);
            for (now, before) in w.velocity().iter().zip(before).take(2) {
                assert!((-40 << 16..=40 << 16).contains(now));
                assert!((now - before).abs() <= 0x2666);
            }
            assert_eq!(w.velocity()[2], 0);
        }
    }

    #[test]
    fn tfl_particles_and_wind_draw_from_a_shared_generator() {
        let d = ParticleDefinition::parse_tfl(&tfl_rain_bytes()).unwrap();
        let shape = SequenceShape {
            views: 1,
            frames: 0,
            ticks_per_frame: 1,
        };
        let own = ParticleField::for_map(d.clone(), shape, 0xffff, 9);
        let mut shared = LocalRandom::new(9);
        let f = ParticleField::for_map_on(d.clone(), shape, 0xffff, &mut shared);
        assert_eq!((shared, f.active()), (own.random, own.active()));
        assert_eq!(f.random, LocalRandom::new(0));
        let mut f = ParticleField::for_map_on(d, shape, 0, &mut shared);
        let before = shared;
        std::mem::swap(f.random_mut(), &mut shared);
        for _ in 0..30 {
            f.update(1, 0xffff, None);
        }
        std::mem::swap(f.random_mut(), &mut shared);
        assert_ne!(shared, before);
        assert_eq!(f.random, LocalRandom::new(0));
        let tag: Vec<u8> = [
            0,
            30,
            0x5b,
            0x2666,
            -40 << 16,
            -40 << 16,
            0,
            0x50_0001,
            0x50_0001,
            0,
        ]
        .iter()
        .flat_map(|v: &i32| v.to_be_bytes())
        .collect();
        let mut r = LocalRandom::new(4);
        let w = LocalWind::new_on(&tag, &mut r).unwrap();
        let mut expected = LocalRandom::new(4);
        for _ in 0..3 {
            expected.next_u16();
        }
        assert_eq!((r, w.random), (expected, LocalRandom::new(0)));
    }

    #[test]
    fn tfl_particles_wrap_in_4096_and_fall_from_0xc00() {
        let d = ParticleDefinition::parse_tfl(&tfl_rain_bytes()).unwrap();
        let shape = SequenceShape {
            views: 1,
            frames: 0,
            ticks_per_frame: 1,
        };
        let mut f = ParticleField::for_map(d, shape, 0xffff, 0);
        assert_eq!(f.active(), 199);
        assert!(f.particles.iter().filter(|p| p.used).all(|p| {
            p.position[2] == 0xc00 && (0..0x1000).contains(&p.position[0]) && p.frame == 0
        }));
        for _ in 0..100 {
            f.update(1, 0xffff, None);
            assert!(f.particles.iter().filter(|p| p.used).all(|p| {
                (0..0x1000).contains(&p.position[0])
                    && (0..0x1000).contains(&p.position[1])
                    && (0..=0xc00).contains(&p.position[2])
            }));
        }
        let listed: usize = f
            .cells
            .iter()
            .map(|&c| {
                let (mut n, mut i) = (0, c);
                while i >= 0 {
                    n += 1;
                    i = f.particles[i as usize].next;
                }
                n
            })
            .sum();
        assert_eq!((f.cells.len(), listed), (16, f.active() as usize));
    }

    const SHAPE: SequenceShape = SequenceShape {
        views: 1,
        frames: 2,
        ticks_per_frame: 4,
    };

    #[test]
    fn update_moves_the_engines_particles_as_the_engine_does() {
        let text = include_str!("testdata/particles_cr01_t300.txt");
        let mut ticks: Vec<(i32, String)> = Vec::new();
        for line in text.lines().filter(|l| !l.starts_with('#')) {
            if let Some(t) = line.strip_prefix("T ") {
                ticks.push((t.parse().unwrap(), String::new()));
            } else {
                let last = ticks.last_mut().unwrap();
                last.1.push_str(line);
                last.1.push('\n');
            }
        }
        assert_eq!(ticks.len(), 7);
        let dump = |f: &ParticleField| -> String {
            let used = f.particles.iter().enumerate().filter(|(_, p)| p.used);
            used.map(|(i, p)| {
                let [x, y, z] = p.position;
                let [vx, vy, vz] = p.velocity;
                let (v, fr, ph) = (p.view, p.frame, p.phase);
                format!("{i} {v} {fr} {ph} {x} {y} {z} {vx} {vy} {vz}\n")
            })
            .collect()
        };
        let mut f = ParticleField::for_map(rain(), SHAPE, 0, 0);
        f.load_state(&ticks[0].1).unwrap();
        assert_eq!(f.active(), 39);
        assert_eq!(target_count(80, ((0xffff * 128) >> 8) as u16), 39);
        for (tick, want) in &ticks[1..] {
            f.update(1, ((0xffff * 128) >> 8) as u16, Some([-3840, -899840, 0]));
            assert_eq!(&dump(&f), want, "tick {tick}");
        }
    }

    #[test]
    fn the_rain_tag_parses() {
        let mut d = vec![0u8; 0x84];
        d[0..4].copy_from_slice(&5u32.to_be_bytes());
        d[4..8].copy_from_slice(b"rain");
        d[8..12].copy_from_slice(&2048i32.to_be_bytes());
        d[0x0c..0x10].copy_from_slice(&14336i32.to_be_bytes());
        d[0x10..0x14].copy_from_slice(&18432i32.to_be_bytes());
        d[0x16..0x18].copy_from_slice(&80i16.to_be_bytes());
        d[0x1a..0x1c].copy_from_slice(&192i16.to_be_bytes());
        d[0x1c..0x20].copy_from_slice(&(-7i32 << 16).to_be_bytes());
        d[0x20..0x24].copy_from_slice(&(-7i32 << 16).to_be_bytes());
        d[0x24..0x28].copy_from_slice(&(-65i32 << 16).to_be_bytes());
        d[0x28..0x2c].copy_from_slice(&0xe0001i32.to_be_bytes());
        d[0x2c..0x30].copy_from_slice(&0xe0001i32.to_be_bytes());
        d[0x30..0x34].copy_from_slice(&0x140001i32.to_be_bytes());
        d[0x54..0x58].copy_from_slice(b"amra");
        d[0x58..0x5c].copy_from_slice(b"fosp");
        d[0x5c..0x5e].copy_from_slice(&8i16.to_be_bytes());
        d[0x5e..0x60].copy_from_slice(&2048i16.to_be_bytes());
        d[0x60..0x62].copy_from_slice(&(-512i16).to_be_bytes());
        d[0x62..0x64].copy_from_slice(&1i16.to_be_bytes());
        d[0x64..0x66].copy_from_slice(&8i16.to_be_bytes());
        assert_eq!(ParticleDefinition::parse(&d), Some(rain()));
        assert_eq!(ParticleDefinition::parse(&d[..0x60]), None);
        d[0x5c..0x5e].copy_from_slice(&6i16.to_be_bytes());
        assert_eq!(ParticleDefinition::parse(&d), None);
    }

    #[test]
    fn a_new_particle_takes_its_draws_in_the_engines_order() {
        let f = ParticleField::for_map(rain(), SHAPE, 0xffff, 7);
        let mut r = LocalRandom::new(7);
        let d = |r: &mut LocalRandom, range: i32| (i32::from(r.next_u16()) * range) >> 16;
        let x = d(&mut r, 8 << 9);
        let y = d(&mut r, 8 << 9);
        let vx = ((-7 << 8) + d(&mut r, 0xe00)) << 8;
        let vy = ((-7 << 8) + d(&mut r, 0xe00)) << 8;
        let vz = ((-65 << 8) + d(&mut r, 0x1400)) << 8;
        let view = d(&mut r, 1) as i16;
        let frame = d(&mut r, 2) as i16;
        let p = f.particles[0];
        assert_eq!(p.position, [x, y, 2048]);
        assert_eq!(p.velocity, [vx, vy, vz]);
        assert_eq!((p.view, p.frame), (view, frame));
    }

    #[test]
    fn the_count_follows_the_intensity_up_at_once_and_down_at_the_floor() {
        let mut f = ParticleField::for_map(rain(), SHAPE, 0xffff, 7);
        assert_eq!(f.active(), 79);
        let lower = ((0xffff * 230) >> 8) as u16;
        f.update(1, lower, None);
        assert_eq!(f.active(), 79);
        for _ in 0..200 {
            f.update(1, lower, None);
        }
        assert_eq!(f.active(), 71);
        f.update(1, 0xffff, None);
        assert_eq!(f.active(), 79);
    }

    #[test]
    fn a_particle_moves_and_wraps_in_the_square() {
        let mut f = ParticleField::for_map(rain(), SHAPE, 0, 7);
        assert_eq!(f.active(), 0);
        f.spawn();
        let side = 8 << 9;
        f.particles[0].position = [1, side - 1, 100];
        f.particles[0].velocity = [-2 << 16, 3 << 16, -5 << 16];
        f.particles[0].frame = 0;
        f.update(1, 0, None);
        assert_eq!(f.particles[0].position, [side - 1, 2, 95]);
        f.update(2, 0, Some([1 << 16, 0, -(5 << 16)]));
        assert_eq!(f.particles[0].position, [side - 3, 8, 75]);
        assert_eq!(f.particles[0].velocity, [-2 << 16, 3 << 16, -5 << 16]);
        f.particles[0].position[2] = -510;
        f.update(1, 0, None);
        assert_eq!(f.active(), 0);
        assert_eq!(f.cells.iter().filter(|&&c| c >= 0).count(), 0);
    }

    #[test]
    fn the_frame_advances_every_ticks_per_frame() {
        let mut f = ParticleField::for_map(rain(), SHAPE, 0, 7);
        f.spawn();
        f.particles[0].frame = 0;
        let frames: Vec<i16> = (0..9)
            .map(|_| {
                f.update(1, 0x400, None);
                f.particles[0].frame
            })
            .collect();
        assert_eq!(frames, [0, 0, 0, 1, 1, 1, 1, 0, 0]);
    }

    #[test]
    fn the_datum_slots_are_reused_lowest_first() {
        let mut f = ParticleField::for_map(rain(), SHAPE, 0, 7);
        for _ in 0..3 {
            f.spawn();
        }
        assert_eq!(f.end, 3);
        f.delete_datum(2);
        assert_eq!(f.end, 2);
        f.delete_datum(0);
        assert_eq!((f.first_free, f.end, f.active()), (0, 2, 1));
        f.spawn();
        assert!(f.particles[0].used);
        assert_eq!((f.first_free, f.end, f.active()), (1, 2, 2));
        f.delete_datum(1);
        f.delete_datum(0);
        assert_eq!((f.end, f.active()), (0, 0));
    }

    fn view() -> RegionView {
        RegionView {
            eye: [0.0, 0.0, 0.0],
            axes: [[1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0]],
            extents: [0.5, -1.0, -0.5, 1.0],
            focal: 640.0,
            center: [640, 320],
            size: [1280, 640],
        }
    }

    fn sprites(flags: u32) -> ParticleSprites {
        ParticleSprites {
            bitmaps: vec![Some(ParticleBitmap {
                atlas_index: 0,
                world_size: [1.0, 0.25],
                rect: InstanceRect {
                    top: 64,
                    left: -256,
                    right: 256,
                    bottom: -64,
                },
                flags,
            })],
            frames: 1,
            scale: 256,
            core: media::CoreRef::default(),
        }
    }

    #[test]
    fn the_rain_core_tints_slot_0() {
        let mut s = sprites(INSTANCE_FLAG_VELOCITY_ALIGNED);
        s.core = media::CoreRef {
            tint: media::CoreTint {
                fraction: 0xc0,
                color: [10086, 16934, 17694],
            },
            global: false,
        };
        assert_eq!(
            s.shade(media::CoreTint::default()),
            [63, 0, 0, 0, 29, 49, 51, 0]
        );
    }

    fn at(position: [i32; 3], velocity: [i32; 3]) -> Particle {
        Particle {
            used: true,
            position,
            velocity,
            next: -1,
            ..Particle::default()
        }
    }

    #[test]
    fn nearer_than_the_minimum_or_past_the_fade_is_not_drawn() {
        let s = sprites(INSTANCE_FLAG_VELOCITY_ALIGNED);
        let draw = |y: i32| {
            particle_surface(
                &rain(),
                &at([0, y, 0], [0; 3]),
                [0, y, 0],
                &view(),
                &s,
                None,
            )
        };
        assert!(draw(2048).is_none(), "the depth must be under -2048");
        assert!(draw(2049).is_some());
        assert!(draw(18431).is_some());
        assert!(draw(18432).is_none());
    }

    #[test]
    fn the_fade_runs_from_its_start_to_its_end() {
        let s = sprites(INSTANCE_FLAG_VELOCITY_ALIGNED);
        let t = |y: i32| {
            particle_surface(
                &rain(),
                &at([0, y, 0], [0; 3]),
                [0, y, 0],
                &view(),
                &s,
                None,
            )
            .map(|s| s.transparency)
        };
        assert_eq!(t(14336), Some(0));
        assert_eq!(t(14336 + 2048), Some(0x8000));
        assert_eq!(t(14336 + 1024), Some(0x4000));
    }

    #[test]
    fn a_rectangle_not_wholly_on_screen_is_not_drawn() {
        let s = sprites(INSTANCE_FLAG_VELOCITY_ALIGNED);
        let draw = |x: i32, z: i32| {
            particle_surface(
                &rain(),
                &at([0; 3], [0; 3]),
                [x, 6400, z],
                &view(),
                &s,
                None,
            )
        };
        assert!(draw(0, 0).is_some());
        assert!(draw(-6190, 0).is_some());
        assert!(draw(-6220, 0).is_none());
        assert!(draw(6190, 0).is_some());
        assert!(draw(6220, 0).is_none());
        assert!(draw(0, 3100).is_some());
        assert!(draw(0, 3160).is_none());
        assert!(draw(0, -3100).is_some());
        assert!(draw(0, -3160).is_none());
    }

    #[test]
    fn the_streak_takes_the_winds_direction_in_x_and_y() {
        let s = sprites(INSTANCE_FLAG_VELOCITY_ALIGNED);
        let p = at([0; 3], [3 << 16, 4 << 16, -50 << 16]);
        let shape = |wind| {
            particle_surface(&rain(), &p, [0, 6400, 0], &view(), &s, wind)
                .unwrap()
                .shape
        };
        assert_eq!(shape(None), ParticleShape::Streak([3, 4, -50]));
        assert_eq!(
            shape(Some([1 << 16, -(2 << 16), -(5 << 16)])),
            ParticleShape::Streak([1, -2, -55])
        );
    }

    #[test]
    fn a_plain_bitmap_is_a_rectangle() {
        let p = at([0; 3], [0; 3]);
        let s = particle_surface(&rain(), &p, [0, 6400, 0], &view(), &sprites(0), None).unwrap();
        assert_eq!(s.shape, ParticleShape::Rectangle);
    }

    #[test]
    fn the_square_repeats_over_the_view_region() {
        let mut f = ParticleField::for_map(rain(), SHAPE, 0, 7);
        f.spawn();
        f.particles[0].position = [100, 200, 100];
        f.particles[0].velocity = [2 << 16, 0, 0];
        f.update(1, 0x400, None);
        assert_eq!(f.particles[0].position, [102, 200, 100]);
        let region = ViewRegion {
            first_row: 8,
            last_row: 9,
            spans: vec![(0, 9)],
            built: vec![(0, 9)],
            rect_last_row: 9,
        };
        let s = f.surfaces(
            &view_far(),
            &region,
            &sprites(INSTANCE_FLAG_VELOCITY_ALIGNED),
            0,
            None,
        );
        let worlds: Vec<_> = s.iter().map(|s| s.world).collect();
        assert_eq!(worlds, [[102, 4296, 100], [4198, 4296, 100]]);
        let s = f.surfaces(
            &view_far(),
            &region,
            &sprites(INSTANCE_FLAG_VELOCITY_ALIGNED),
            0x8000,
            None,
        );
        assert_eq!(s[0].world, [103, 4296, 100]);
    }

    fn view_far() -> RegionView {
        RegionView {
            eye: [0.0, -2048.0, 0.0],
            ..view()
        }
    }

    /// A camera at `eye`, turned `yaw` and looking down by `pitch`.
    fn view_turned(eye: [f32; 3], yaw: f32, pitch: f32) -> RegionView {
        let ((sy, cy), (sp, cp)) = (yaw.sin_cos(), pitch.sin_cos());
        RegionView {
            eye,
            axes: [
                [cy, sy, 0.0],
                [-sy * sp, cy * sp, cp],
                [sy * cp, -cy * cp, sp],
            ],
            ..view()
        }
    }

    #[test]
    fn the_streaks_are_every_repeat_s_drops_in_view() {
        let s = sprites(INSTANCE_FLAG_VELOCITY_ALIGNED);
        let mut field = ParticleField::for_map(rain(), SHAPE, 0xffff, 5);
        let map = (128 << 9, 96 << 9);
        let ground = |x: i32, y: i32| ((x >> 5) ^ (y >> 6)) & 0x1ff;
        let mut random = LocalRandom::new(77);
        let mut unit = || f32::from(random.next_u16()) / 65536.0;
        let mut listed = 0;
        for step in 0..60 {
            field.update(1, 0xffff, None);
            let eye = [
                unit() * map.0 as f32,
                unit() * map.1 as f32,
                1024.0 + unit() * 4096.0,
            ];
            let view = view_turned(eye, unit() * 6.3, unit() * 1.2);
            let fraction = (unit() * 65536.0) as i32;
            let wind = (step % 2 == 0).then_some([3 << 16, -5 << 16, 0]);
            let mut out = Vec::new();
            field.screen_streaks(&view, &ground, &s, fraction, wind, map, 18432, &mut out);
            // The same by the rule itself, drop by drop.
            let ints = view.integers();
            let (f, [cx, cy]) = ((view.focal * 16.0) as i64, view.center.map(i64::from));
            let [w, h] = view.size.map(i64::from);
            let eye_i = view.eye.map(|v| v as i32);
            let mut expected = Vec::new();
            let columns = (map.0 - 1) / field.side + 1;
            for tile in 0..columns * ((map.1 - 1) / field.side + 1) {
                let o = [tile % columns * field.side, tile / columns * field.side, 0];
                // Only the repeats within the fade distance of the eye along the map's axes.
                if (0..2).any(|k| {
                    o[k] > eye_i[k] + 18432 || o[k] + field.side <= (eye_i[k] - 18432).max(0)
                }) {
                    continue;
                }
                let base = ints.view_coords_i(o);
                for p in field.particles.iter().filter(|p| p.used) {
                    let Some(q) = field.prepare(p, &s, wind) else {
                        continue;
                    };
                    let moved = [0, 1, 2].map(|k| {
                        let v = p.velocity[k] + wind.map_or(0, |w| w[k]);
                        p.position[k] + ((i64::from(v) * i64::from(fraction)) >> 32) as i32
                    });
                    let own = ints.view_coords_i([0, 1, 2].map(|k| eye_i[k] + moved[k]));
                    let [right, up, depth] = [0, 1, 2].map(|k| i64::from(base[k] + own[k]));
                    let ahead = -depth;
                    let [l, r, t, b] = q.rect.map(i64::from);
                    let at = [o[0] + moved[0], o[1] + moved[1], moved[2]];
                    if ahead <= 2048
                        || ahead >= 18432
                        || at[0] >= map.0
                        || at[1] >= map.1
                        || (right + l) * f <= -cx * 16 * ahead
                        || (right + r) * f >= (w - cx) * 16 * ahead
                        || (up + t) * f >= cy * 16 * ahead
                        || (up + b) * f <= (cy - h) * 16 * ahead
                    {
                        continue;
                    }
                    let floor = ground(at[0], at[1]);
                    let [gr, gu, gd] = ints.view_coords_i([at[0], at[1], floor]).map(i64::from);
                    if at[2] < floor
                        || gd >= 0
                        || gr * f <= cx * 16 * gd
                        || gr * f >= (cx - w) * 16 * gd
                        || gu * f >= -(cy * 16 + h * 16 / 10) * gd
                        || gu * f <= -(cy - h) * 16 * gd
                    {
                        continue;
                    }
                    let Some(shape) = streak_shape(&ints, &view, &q, at, view.focal / ahead as f32)
                    else {
                        continue;
                    };
                    expected.push((ahead as i32, format!("{shape:?}")));
                }
            }
            let mut out: Vec<_> = out
                .iter()
                .map(|d| (d.depth, format!("{:?}", d.shape)))
                .collect();
            out.sort();
            expected.sort();
            assert_eq!(out, expected);
            listed += out.len();
        }
        assert!(listed > 1000, "{listed}");
    }

    #[test]
    fn the_observer_intensity_ignores_flag_2() {
        let def = mandrake_sim::particles::ParticleSystemDefinition {
            flags: 2,
            scale_x: [0x100, 0x100],
            scale_y: [0x100, 0x100],
            ..Default::default()
        };
        let system = ParticleSystem {
            definition: def,
            state: 0,
            timer: 0,
            transitioning: false,
            transition_duration: 0,
            previous_intensity: 0,
            intensity: 0xffff,
            multiplier: 0x100,
        };
        assert_eq!(system.intensity([0; 3], (64, 64)), Ok(0));
        assert_eq!(observer_intensity(&system, (0, 0), (64, 64)), 0xffff);
    }

    #[test]
    fn load_state_rejects_out_of_bounds_coordinates() {
        let mut field = ParticleField::for_map(rain(), SHAPE, 0, 1);
        assert!(field.load_state("0 0 0 0 -1 0 0 0 0 0").is_err());
        assert!(field.load_state("0 0 0 0 0 -10 0 0 0 0").is_err());
        assert!(field.load_state("0 0 0 0 999999 0 0 0 0 0").is_err());
        assert_eq!(field.load_state("0 0 0 0 10 20 30 0 0 0").unwrap(), 1);
    }

    #[test]
    fn parse_m3_preserves_counts_above_256_without_changing_myth2_parse() {
        let mut raw = vec![0u8; 0x84];
        raw[0x16..0x18].copy_from_slice(&600i16.to_be_bytes());
        raw[0x5c..0x5e].copy_from_slice(&8i16.to_be_bytes());
        let m2 = ParticleDefinition::parse(&raw).expect("parse myth2");
        let m3 = ParticleDefinition::parse_m3(&raw).expect("parse m3");
        assert_eq!(m2.count, 256);
        assert_eq!(m3.count, 600);
    }
}
