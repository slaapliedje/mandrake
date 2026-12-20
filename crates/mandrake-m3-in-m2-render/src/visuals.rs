use mandrake_common::FourCC;
use mandrake_m3_in_m2::{DecodedRgbaImage, M3InM2Map, box_downsample_rgba, decode_dot256_rgba};
use mandrake_tag::m3::{GlliTag, TxstTag};
use mandrake_tag::{MeshTag, TagArchive};
use mandrake_view::billboard::{
    BILLBOARD_FLAG_FACING_ARROW, BILLBOARD_FLAG_FIRE_EXPLOSION, BILLBOARD_FLAG_FIRE_FLAME,
    BILLBOARD_FLAG_INTERFACE_RECT, BILLBOARD_FLAG_MEDIA_EFFECT, BILLBOARD_FLAG_SUBMERGED,
    BillboardInstance,
};
use mandrake_view::m3::{M3GlobalLight, build_m3_landscape_rgba, build_m3_terrain_lightmap_rgba};
use mandrake_view::media::{SUBMERGED_COPY_TRANSPARENCY, surface_opacity};
use mandrake_view::model::ModelVertex;

pub const SMALL_PROP_MAX_HEIGHT: f32 = 1.0;

fn read_tag(archive: &TagArchive, group: &[u8; 4], id: FourCC) -> Option<Vec<u8>> {
    let entry = archive.find_tag_by_id(FourCC::new(*group), id)?;
    archive.get_tag_data(entry).ok()
}

pub fn part_vertical_height(vertices: &[ModelVertex]) -> f32 {
    if vertices.is_empty() {
        return 0.0;
    }
    let mut min_y = f32::INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for v in vertices {
        let y = v.position[1];
        if y.is_finite() {
            min_y = min_y.min(y);
            max_y = max_y.max(y);
        }
    }
    if min_y.is_finite() && max_y.is_finite() && max_y >= min_y {
        max_y - min_y
    } else {
        0.0
    }
}

pub fn classify_is_small_prop(local_vertical_height: f32, object_scale: f32) -> bool {
    let world_height = local_vertical_height.max(0.0) * object_scale.max(0.0);
    world_height < SMALL_PROP_MAX_HEIGHT
}

#[derive(Clone, Debug)]
pub struct M3TerrainLightmap {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub cell_width: u16,
    pub cell_height: u16,
}

impl M3TerrainLightmap {
    pub fn from_mesh(mesh: &MeshTag, light: &M3GlobalLight) -> Self {
        let (width, height, rgba) = build_m3_terrain_lightmap_rgba(mesh, light);
        Self {
            width,
            height,
            rgba,
            cell_width: mesh.cell_width,
            cell_height: mesh.cell_height,
        }
    }

    pub fn sample_rgb(&self, u: f32, v: f32) -> [f32; 3] {
        if self.width == 0 || self.height == 0 || self.rgba.len() < 4 {
            return [1.0, 1.0, 1.0];
        }
        let fx = u.clamp(0.0, 1.0) * (self.width - 1) as f32;
        let fy = v.clamp(0.0, 1.0) * (self.height - 1) as f32;
        let x0 = (fx.floor() as u32).min(self.width - 1);
        let y0 = (fy.floor() as u32).min(self.height - 1);
        let x1 = (x0 + 1).min(self.width - 1);
        let y1 = (y0 + 1).min(self.height - 1);
        let tx = fx - x0 as f32;
        let ty = fy - y0 as f32;

        let px = |x: u32, y: u32| -> [f32; 3] {
            let idx = ((y * self.width + x) * 4) as usize;
            [
                f32::from(self.rgba[idx]) / 255.0,
                f32::from(self.rgba[idx + 1]) / 255.0,
                f32::from(self.rgba[idx + 2]) / 255.0,
            ]
        };
        let c00 = px(x0, y0);
        let c10 = px(x1, y0);
        let c01 = px(x0, y1);
        let c11 = px(x1, y1);
        let mut out = [0.0f32; 3];
        for i in 0..3 {
            let top = c00[i] + (c10[i] - c00[i]) * tx;
            let bot = c01[i] + (c11[i] - c01[i]) * tx;
            let v = top + (bot - top) * ty;
            // Lift the shadow floor so 2D sprites stay legible in deep baked shadows.
            out[i] = (0.32 + v * 0.90).clamp(0.32, 1.15);
        }
        out
    }

    pub fn tint_world_billboards(&self, billboards: &mut [BillboardInstance]) {
        let half_w = f32::from(self.cell_width) * 0.5;
        let half_h = f32::from(self.cell_height) * 0.5;
        let inv_w = 1.0 / f32::from(self.cell_width).max(1.0);
        let inv_h = 1.0 / f32::from(self.cell_height).max(1.0);
        let submerged_base_alpha = surface_opacity(SUBMERGED_COPY_TRANSPARENCY);
        for b in billboards {
            if (b.flags & BILLBOARD_FLAG_SUBMERGED) != 0 && submerged_base_alpha > 0.0 {
                // Translucent M3 water blends over submerged legs, so restore the unit's own
                // opacity rather than double-attenuating with the opaque-water copy alpha.
                b.tint[3] = (b.tint[3] / submerged_base_alpha).min(1.0);
            }
            if (b.flags
                & (BILLBOARD_FLAG_INTERFACE_RECT
                    | BILLBOARD_FLAG_FACING_ARROW
                    | BILLBOARD_FLAG_FIRE_FLAME
                    | BILLBOARD_FLAG_FIRE_EXPLOSION
                    | BILLBOARD_FLAG_MEDIA_EFFECT))
                != 0
            {
                continue;
            }
            let u = (half_w - b.position[0]) * inv_w;
            let v = (b.position[2] + half_h) * inv_h;
            let rgb = self.sample_rgb(u, v);
            b.tint[0] *= rgb[0];
            b.tint[1] *= rgb[1];
            b.tint[2] *= rgb[2];
        }
    }
}

pub struct M3InM2Visuals {
    pub light: M3GlobalLight,
    pub lightmap: M3TerrainLightmap,
    pub landscape_rgba: Option<(u32, u32, Vec<u8>)>,
}

impl M3InM2Visuals {
    pub fn from_map(map: &M3InM2Map) -> Self {
        let light = map
            .m3_mesh
            .global_lighting_tag
            .and_then(|id| read_tag(&map.m3_archive, b"glli", id))
            .and_then(|d| GlliTag::from_bytes(&d).ok())
            .map(|g| M3GlobalLight::from_glli(&g))
            .unwrap_or_default();
        let lightmap = M3TerrainLightmap::from_mesh(&map.m3_mesh.mesh, &light);
        let landscape_rgba = map
            .m3_mesh
            .terrain_txst
            .and_then(|id| read_tag(&map.m3_archive, b"txst", id))
            .and_then(|d| TxstTag::from_bytes(&d).ok())
            .and_then(|txst| build_m3_landscape_rgba(&map.m3_mesh.mesh, &txst, None));
        Self {
            light,
            lightmap,
            landscape_rgba,
        }
    }

    pub fn overhead_minimap_rgba(&self, map: &M3InM2Map, max_dim: u32) -> Option<DecodedRgbaImage> {
        build_overhead_minimap_rgba(map, self.landscape_rgba.as_ref(), max_dim)
    }
}

pub fn build_overhead_minimap_rgba(
    map: &M3InM2Map,
    landscape_rgba: Option<&(u32, u32, Vec<u8>)>,
    max_dim: u32,
) -> Option<DecodedRgbaImage> {
    if let Some(raw) = map.overhead_map_256.as_deref()
        && let Some(decoded) = decode_dot256_rgba(raw)
    {
        return Some(box_downsample_rgba(&decoded, max_dim, max_dim));
    }
    let (w, h, rgba) = landscape_rgba?;
    if *w == 0 || *h == 0 || rgba.len() < (*w as usize * *h as usize * 4) {
        return None;
    }
    let src = DecodedRgbaImage {
        width: *w,
        height: *h,
        rgba: rgba.clone(),
    };
    let mut down = box_downsample_rgba(&src, max_dim, max_dim);
    // Slight brightness lift when falling back to raw terrain so it reads clearly in the HUD frame.
    for px in down.rgba.as_chunks_mut::<4>().0 {
        px[0] = (f32::from(px[0]) * 1.18).min(255.0) as u8;
        px[1] = (f32::from(px[1]) * 1.18).min(255.0) as u8;
        px[2] = (f32::from(px[2]) * 1.18).min(255.0) as u8;
        px[3] = 0xff;
    }
    Some(down)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_prop_classification_uses_scaled_vertical_height() {
        let low = [
            ModelVertex::new([0.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0]),
            ModelVertex::new([0.2, 0.45, 0.2], [0.0, 1.0, 0.0], [1.0, 1.0]),
        ];
        let tall = [
            ModelVertex::new([0.0, -0.2, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0]),
            ModelVertex::new([1.0, 3.8, 1.0], [0.0, 1.0, 0.0], [1.0, 1.0]),
        ];
        let low_h = part_vertical_height(&low);
        let tall_h = part_vertical_height(&tall);
        assert!((low_h - 0.45).abs() < 1e-5);
        assert!((tall_h - 4.0).abs() < 1e-5);

        assert!(classify_is_small_prop(low_h, 1.0));
        assert!(classify_is_small_prop(low_h, 2.0));
        assert!(!classify_is_small_prop(low_h, 2.5));
        assert!(!classify_is_small_prop(tall_h, 1.0));
        assert!(classify_is_small_prop(tall_h, 0.2));
        assert!(classify_is_small_prop(part_vertical_height(&[]), 1.0));
    }

    #[test]
    fn lightmap_tint_skips_ui_facing_arrows_and_fire_and_lifts_floor() {
        let lm = M3TerrainLightmap {
            width: 2,
            height: 2,
            rgba: vec![
                0, 0, 0, 255, 255, 255, 255, 255, 0, 0, 0, 255, 255, 255, 255, 255,
            ],
            cell_width: 10,
            cell_height: 10,
        };
        let dark = lm.sample_rgb(0.0, 0.0);
        let bright = lm.sample_rgb(1.0, 1.0);
        assert!((dark[0] - 0.32).abs() < 1e-4);
        assert!((bright[0] - 1.15).abs() < 1e-4);

        let mut billboards = [
            BillboardInstance {
                position: [5.0, 0.0, -5.0],
                tint: [1.0, 1.0, 1.0, 1.0],
                flags: 0,
                ..Default::default()
            },
            BillboardInstance {
                position: [5.0, 0.0, -5.0],
                tint: [1.0, 1.0, 1.0, 1.0],
                flags: BILLBOARD_FLAG_INTERFACE_RECT,
                ..Default::default()
            },
            BillboardInstance {
                position: [5.0, 0.0, -5.0],
                tint: [1.0, 1.0, 1.0, 1.0],
                flags: BILLBOARD_FLAG_FACING_ARROW,
                ..Default::default()
            },
            BillboardInstance {
                position: [5.0, 0.0, -5.0],
                tint: [1.0, 1.0, 1.0, 1.0],
                flags: BILLBOARD_FLAG_FIRE_FLAME,
                ..Default::default()
            },
            BillboardInstance {
                position: [5.0, 0.0, -5.0],
                tint: [1.0, 1.0, 1.0, 1.0],
                flags: BILLBOARD_FLAG_FIRE_EXPLOSION,
                ..Default::default()
            },
        ];
        lm.tint_world_billboards(&mut billboards);
        assert!((billboards[0].tint[0] - 0.32).abs() < 1e-4);
        for skipped in &billboards[1..] {
            assert_eq!(skipped.tint, [1.0, 1.0, 1.0, 1.0]);
        }
    }

    #[test]
    fn lightmap_tint_restores_submerged_alpha_and_skips_media_effects() {
        let lm = M3TerrainLightmap {
            width: 2,
            height: 2,
            rgba: vec![
                0, 0, 0, 255, 255, 255, 255, 255, 0, 0, 0, 255, 255, 255, 255, 255,
            ],
            cell_width: 10,
            cell_height: 10,
        };
        let base_alpha = surface_opacity(SUBMERGED_COPY_TRANSPARENCY);
        let mut billboards = [
            BillboardInstance {
                position: [5.0, 0.0, -5.0],
                tint: [1.0, 1.0, 1.0, base_alpha],
                flags: BILLBOARD_FLAG_SUBMERGED,
                ..Default::default()
            },
            BillboardInstance {
                position: [5.0, 0.0, -5.0],
                tint: [1.0, 1.0, 1.0, base_alpha * 0.5],
                flags: BILLBOARD_FLAG_SUBMERGED,
                ..Default::default()
            },
            BillboardInstance {
                position: [5.0, 0.0, -5.0],
                tint: [1.0, 1.0, 1.0, 1.0],
                flags: BILLBOARD_FLAG_MEDIA_EFFECT,
                ..Default::default()
            },
        ];
        lm.tint_world_billboards(&mut billboards);
        assert!((billboards[0].tint[0] - 0.32).abs() < 1e-4);
        assert!((billboards[0].tint[3] - 1.0).abs() < 1e-4);
        assert!((billboards[1].tint[3] - 0.5).abs() < 1e-4);
        assert_eq!(billboards[2].tint, [1.0, 1.0, 1.0, 1.0]);
    }
}
