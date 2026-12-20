//! The engine's view of the map from a camera (its region of cells, the media's moving vertices)
//! and the ground under a screen point: shared by the client and the Apollo V4 port.

use crate::media;
use mandrake_tag::MeshTag;
use mandrake_view::camera::Camera;

pub fn engine_region_view(
    camera: &Camera,
    mesh_tag: &MeshTag,
    size: (u32, u32),
    bars: (i32, i32),
) -> mandrake_view::view_region::RegionView {
    let frame =
        mandrake_view::model_surfaces::WorldFrame::new(mesh_tag.cell_width, mesh_tag.cell_height);
    region_view_in(camera, frame, size, bars)
}

pub fn region_view_in(
    camera: &Camera,
    frame: mandrake_view::model_surfaces::WorldFrame,
    (width, height): (u32, u32),
    (top, bottom): (i32, i32),
) -> mandrake_view::view_region::RegionView {
    let (w, h) = (width as f32, height as f32);
    let focal = (h * 0.5) / (camera.fov_y * 0.5).tan();
    let cy_window = h * 0.5 * (1.0 - camera.principal_offset_y);
    let view_h = height as i32 - top - bottom;
    let conv = |v: [f32; 3]| [-v[0], v[2], v[1]];
    let (r, u, f) = camera.view_axes();
    mandrake_view::view_region::RegionView {
        eye: frame.to_engine(camera.eye_position()),
        axes: [conv(r), conv(u), conv(f).map(|c| -c)],
        extents: [
            (cy_window - top as f32) / focal,
            -(w * 0.5) / focal,
            (cy_window - top as f32 - view_h as f32) / focal,
            (w * 0.5) / focal,
        ],
        focal,
        center: {
            let [cx, cy] = camera.object_projection_center(width, height);
            [cx, cy - top]
        },
        size: [width as i32, view_h],
    }
}

pub fn engine_mesh_vertex<'a>(
    mesh_tag: &MeshTag,
    map: &'a media::MapMedia,
    local_time: i32,
) -> impl Fn(i32, i32) -> [f32; 3] + 'a {
    let (cw, ch) = (
        i32::from(mesh_tag.cell_width),
        i32::from(mesh_tag.cell_height),
    );
    let index = move |c: i32, r: i32| (r.clamp(0, ch - 1) * cw + c.clamp(0, cw - 1)) as usize;
    let sine = &mandrake_math::engine::trig_tables().sine;
    move |c: i32, r: i32| {
        let cell = map.cells[index(c, r)];
        let (x, y) = (c << 9, r << 9);
        let model = map.cell_models.get(index(c, r)).copied().unwrap_or(-1);
        let mesh_flags = map.surface.mesh_flags;
        let z = mandrake_view::media::mesh_vertex_height(
            cell.physical_height,
            cell.media_height,
            cell.flags,
            model,
            mesh_flags,
        );
        let o = if mandrake_view::media::is_media_vertex(cell.flags, model, mesh_flags) {
            map.surface.wobble.offset(c, r, local_time, sine)
        } else {
            [0; 3]
        };
        [
            (x + o[0]) as f32,
            (y + o[1]) as f32,
            (i32::from(z) + o[2]) as f32,
        ]
    }
}

pub fn frame_view_parts(
    camera: &Camera,
    mesh_tag: &MeshTag,
    map_media: Option<&media::MapMedia>,
    (width, height): (u32, u32),
    bars: (i32, i32),
    local_time: i32,
) -> Option<(
    mandrake_view::view_region::RegionView,
    mandrake_view::view_region::ViewRegion,
)> {
    let map = map_media?;
    let view = engine_region_view(camera, mesh_tag, (width, height), bars);
    let region = engine_view_region(&view, mesh_tag, map, local_time, true);
    Some((view, region))
}

pub fn engine_view_region(
    view: &mandrake_view::view_region::RegionView,
    mesh_tag: &MeshTag,
    map: &media::MapMedia,
    local_time: i32,
    dynamic_features: bool,
) -> mandrake_view::view_region::ViewRegion {
    use mandrake_view::media::{
        MESH_FLAG_MODEL_CELLS_NOT_MEDIA, is_media_vertex, mesh_vertex_height,
    };
    use mandrake_view::view_region::{REFLECTIVE_MEDIA_REACH, RegionMap, final_spans, walk_region};
    let (cw, ch) = (
        i32::from(mesh_tag.cell_width),
        i32::from(mesh_tag.cell_height),
    );
    let index = |c: i32, r: i32| (r.clamp(0, ch - 1) * cw + c.clamp(0, cw - 1)) as usize;
    let model_of = |c: i32, r: i32| map.cell_models.get(index(c, r)).copied().unwrap_or(-1);
    let mesh_flags = map.surface.mesh_flags;
    let models_not_media = mesh_flags & MESH_FLAG_MODEL_CELLS_NOT_MEDIA != 0;
    let vertex = engine_mesh_vertex(mesh_tag, map, local_time);
    let model_vertex = |c: i32, r: i32| model_of(c, r) != -1 && models_not_media;
    let near_reflective_media = |c: i32, r: i32| {
        model_of(c, r) != -1
            && map
                .reflective_media_distance
                .get(index(c, r))
                .is_some_and(|&d| d <= REFLECTIVE_MEDIA_REACH)
    };
    let region_map = RegionMap {
        width: cw,
        height: ch,
        min_cell_height: map.min_cell_height,
        small_region: false,
        vertex: &vertex,
        model_vertex: &model_vertex,
        dynamic_features,
        near_reflective_media: &near_reflective_media,
    };
    let walked = walk_region(view, &region_map);
    // `build_view_region`'s test for each vertex, written out in one place: through its chain of
    // `dyn` closures it took about 10% of the V4's time with rain on. Same values, same answers.
    let top = if dynamic_features {
        view.dynamic_top()
    } else {
        0
    };
    let integers = view.integers();
    let sine = &mandrake_math::engine::trig_tables().sine;
    final_spans(&walked, &|c: i32, r: i32| {
        let i = index(c, r);
        let model = map.cell_models.get(i).copied().unwrap_or(-1);
        if model != -1 && models_not_media {
            return true;
        }
        let near_media = dynamic_features
            && model != -1
            && map
                .reflective_media_distance
                .get(i)
                .is_some_and(|&d| d <= REFLECTIVE_MEDIA_REACH);
        let cell = map.cells[i];
        let z = mesh_vertex_height(
            cell.physical_height,
            cell.media_height,
            cell.flags,
            model,
            mesh_flags,
        );
        let o = if is_media_vertex(cell.flags, model, mesh_flags) {
            map.surface.wobble.offset(c, r, local_time, sine)
        } else {
            [0; 3]
        };
        let p = [(c << 9) + o[0], (r << 9) + o[1], i32::from(z) + o[2]];
        integers.clip_word_i(p, top, near_media) & 0x115 == 0
    })
}

pub fn engine_ground_pick(
    camera: &Camera,
    mesh_tag: &MeshTag,
    map_media: Option<&media::MapMedia>,
    size: (u32, u32),
    bars: (i32, i32),
    local_time: i32,
    cursor: (f32, f32),
) -> Option<(i32, i32)> {
    let map = map_media?;
    let (view, region) = frame_view_parts(camera, mesh_tag, Some(map), size, bars, local_time)?;
    let lod = map.lod.as_ref();
    let point = mandrake_view::mesh_pick::pick_ground(
        &view,
        &region,
        |col, row| {
            mandrake_view::landscape_mesh::block_triangles(mesh_tag, lod, col, row)
                .map(|(t, _)| t)
                .collect::<Vec<_>>()
        },
        engine_mesh_vertex(mesh_tag, map, local_time),
        [cursor.0 as i32, cursor.1 as i32 - bars.0],
    )?;
    Some((point[0], point[1]))
}

/// Where billboards outside the view region go when they can still cast a sun shadow into it.
pub struct SunCasterSink<'a> {
    pub out: &'a mut Vec<mandrake_view::billboard::BillboardInstance>,
    pub min_xz: [f32; 2],
    pub max_xz: [f32; 2],
}

impl SunCasterSink<'_> {
    #[inline]
    pub fn contains_xz(&self, pos: [f32; 3]) -> bool {
        pos[0] >= self.min_xz[0]
            && pos[0] <= self.max_xz[0]
            && pos[2] >= self.min_xz[1]
            && pos[2] <= self.max_xz[1]
    }
}
