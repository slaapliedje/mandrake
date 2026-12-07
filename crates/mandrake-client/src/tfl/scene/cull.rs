use mandrake_view::camera::Camera;

use crate::object_sprites::DrawnObject;

use super::{observer_view, world_frame};

const FALLBACK_CULL_RADIUS_WORLD: f32 = 4096.0;
const REFLECTION_RIPPLE_PAD_WORLD: f32 = 256.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct TflViewRegionKey {
    target: [u32; 3],
    distance: u32,
    yaw: u32,
    pitch: u32,
    fov_y: u32,
    principal_offset_y: u32,
    near: u32,
    far: u32,
    size: (u32, u32),
    bars: (i32, i32),
    cells: (u32, u32),
    ground_version: u64,
}

impl TflViewRegionKey {
    pub(super) fn of(
        camera: &Camera,
        size: (u32, u32),
        bars: (i32, i32),
        cells: (u32, u32),
        ground_version: u64,
    ) -> Self {
        Self {
            target: camera.target.map(f32::to_bits),
            distance: camera.distance.to_bits(),
            yaw: camera.yaw.to_bits(),
            pitch: camera.pitch.to_bits(),
            fov_y: camera.fov_y.to_bits(),
            principal_offset_y: camera.principal_offset_y.to_bits(),
            near: camera.near.to_bits(),
            far: camera.far.to_bits(),
            size,
            bars,
            cells,
            ground_version,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct TflViewFrustum {
    eye: [f32; 3],
    right: [f32; 3],
    up: [f32; 3],
    forward: [f32; 3],
    top: f32,
    left: f32,
    bottom: f32,
    right_ext: f32,
    top_scale: f32,
    left_scale: f32,
    bottom_scale: f32,
    right_scale: f32,
}

impl TflViewFrustum {
    pub(super) fn from_region_view(view: &mandrake_view::view_region::RegionView) -> Self {
        let [top, left, bottom, right_ext] = view.extents;
        Self {
            eye: view.eye,
            right: view.axes[0],
            up: view.axes[1],
            forward: [-view.axes[2][0], -view.axes[2][1], -view.axes[2][2]],
            top,
            left,
            bottom,
            right_ext,
            top_scale: (1.0 + top * top).sqrt(),
            left_scale: (1.0 + left * left).sqrt(),
            bottom_scale: (1.0 + bottom * bottom).sqrt(),
            right_scale: (1.0 + right_ext * right_ext).sqrt(),
        }
    }

    pub(super) fn sphere_intersects(&self, world: [i32; 3], radius: f32) -> bool {
        let dx = world[0] as f32 - self.eye[0];
        let dy = world[1] as f32 - self.eye[1];
        let dz = world[2] as f32 - self.eye[2];
        let z = dx * self.forward[0] + dy * self.forward[1] + dz * self.forward[2];
        if z < -radius {
            return false;
        }
        let x = dx * self.right[0] + dy * self.right[1] + dz * self.right[2];
        if x - self.left * z < -radius * self.left_scale
            || self.right_ext * z - x < -radius * self.right_scale
        {
            return false;
        }
        let y = dx * self.up[0] + dy * self.up[1] + dz * self.up[2];
        y - self.bottom * z >= -radius * self.bottom_scale
            && self.top * z - y >= -radius * self.top_scale
    }
}

pub(super) struct TflViewRegionEntry {
    pub(super) key: TflViewRegionKey,
    pub(super) version: u64,
    pub(super) view: mandrake_view::view_region::RegionView,
    pub(super) region: mandrake_view::view_region::ViewRegion,
    pub(super) frustum: TflViewFrustum,
    pub(super) outline: Option<crate::minimap::OutlineView>,
}

#[derive(Default)]
pub(super) struct TflViewRegionCache {
    entries: [Option<TflViewRegionEntry>; 2],
    next_version: u64,
    #[cfg(test)]
    pub(super) builds: usize,
}

impl TflViewRegionCache {
    pub(super) fn get_by_version(&self, version: u64) -> Option<&TflViewRegionEntry> {
        self.entries
            .iter()
            .flatten()
            .find(|entry| entry.version == version)
    }

    pub(super) fn get(
        &self,
        camera: &Camera,
        size: (u32, u32),
        bars: (i32, i32),
        cells: (u32, u32),
        ground_version: u64,
    ) -> Option<&TflViewRegionEntry> {
        let key = TflViewRegionKey::of(camera, size, bars, cells, ground_version);
        self.entries.iter().flatten().find(|entry| entry.key == key)
    }

    pub(super) fn resolve(
        &mut self,
        camera: &Camera,
        size: (u32, u32),
        bars: (i32, i32),
        cells: (u32, u32),
        ground_version: u64,
        cell_flags: &[mandrake_tag::tfl::TflCell],
    ) -> &TflViewRegionEntry {
        let key = TflViewRegionKey::of(camera, size, bars, cells, ground_version);
        if self.entries[0].as_ref().is_some_and(|e| e.key == key) {
            return self.entries[0].as_ref().unwrap();
        }
        if self.entries[1].as_ref().is_some_and(|e| e.key == key) {
            self.entries.swap(0, 1);
            return self.entries[0].as_ref().unwrap();
        }
        let (view, region) = tfl_region_parts(camera, size, bars, cells, cell_flags);
        let frustum = TflViewFrustum::from_region_view(&view);
        self.next_version = self.next_version.wrapping_add(1);
        #[cfg(test)]
        {
            self.builds += 1;
        }
        let entry = TflViewRegionEntry {
            key,
            version: self.next_version,
            view,
            region,
            frustum,
            outline: None,
        };
        let prev = self.entries[0].replace(entry);
        self.entries[1] = prev;
        self.entries[0].as_ref().unwrap()
    }

    pub(super) fn resolve_outline(
        &mut self,
        camera: &Camera,
        size: (u32, u32),
        bars: (i32, i32),
        cells: (u32, u32),
        ground_version: u64,
        cell_flags: &[mandrake_tag::tfl::TflCell],
    ) -> &crate::minimap::OutlineView {
        self.resolve(camera, size, bars, cells, ground_version, cell_flags);
        let entry = self.entries[0].as_mut().unwrap();
        entry.outline.get_or_insert_with(|| {
            crate::tfl_minimap::view_outline_from_parts(
                &entry.view,
                &entry.region,
                cells,
                cell_flags,
            )
        })
    }
}

pub(super) fn object_in_view(
    region: &mandrake_view::view_region::ViewRegion,
    frustum: &TflViewFrustum,
    o: &DrawnObject,
    reflected: bool,
    bounds: Option<crate::tfl_objects::SequenceCullBounds>,
    extra_pad: f32,
) -> bool {
    let col = o.world[0] >> 10;
    let row = o.world[1] >> 10;
    if crate::region_view::object_cell_in_region(region, col, row) {
        return true;
    }
    let radius = match bounds {
        Some(b) if b.velocity_aligned => return true,
        Some(b) => b.max_radius_world * (o.scale.max(0) as f32 / 256.0) + extra_pad,
        None => {
            if o.velocity != [0; 3] {
                return true;
            }
            FALLBACK_CULL_RADIUS_WORLD + extra_pad
        }
    };
    if frustum.sphere_intersects(o.world, radius) {
        return true;
    }
    if reflected {
        let mirrored = [o.world[0], o.world[1], -o.world[2]];
        if frustum.sphere_intersects(mirrored, radius + REFLECTION_RIPPLE_PAD_WORLD) {
            return true;
        }
    }
    false
}

pub(crate) fn tfl_region(
    camera: &Camera,
    size: (u32, u32),
    (cols, rows): (u32, u32),
    cells: &[mandrake_tag::tfl::TflCell],
) -> mandrake_view::view_region::ViewRegion {
    tfl_region_parts(camera, size, (0, 0), (cols, rows), cells).1
}

pub(super) fn tfl_region_parts(
    camera: &Camera,
    size: (u32, u32),
    bars: (i32, i32),
    (cols, rows): (u32, u32),
    cells: &[mandrake_tag::tfl::TflCell],
) -> (
    mandrake_view::view_region::RegionView,
    mandrake_view::view_region::ViewRegion,
) {
    let view = crate::region_view::region_view_in(camera, world_frame((cols, rows)), size, bars);
    let vertex = |c: i32, r: i32| {
        let (c, r) = (c.clamp(0, cols as i32 - 1), r.clamp(0, rows as i32 - 1));
        let z = cells
            .get(r as usize * cols as usize + c as usize)
            .map_or(0, |cell| {
                let z = i32::from(cell.physical_height);
                if cell.flags & 1 != 0 { z.max(0) } else { z }
            });
        [(c << 10) as f32, (r << 10) as f32, z as f32]
    };
    let trig = mandrake_tfl_sim::trig::trig();
    let region = mandrake_view::view_region::build_tfl_view_region(
        &view,
        observer_view(camera, (cols, rows)).facing,
        (cols as i32, rows as i32),
        (&trig.cosine, &trig.sine),
        &vertex,
    );
    (view, region)
}
