use std::collections::HashMap;
use std::path::Path;

use anyhow::{Context, Result, bail};
use mandrake_common::FourCC;
use mandrake_m3_render::tag_data;
use mandrake_tag::m3::{
    GlliTag, LoliTag, M3_MARKER_TYPE_LOCAL_PROJ_GROUP, M3_MARKER_TYPE_PROJECTILE,
    M3EditableLpgrTag, M3MonsterVisuals, M3ProjectileTag, M3SceneryTag, M3UnitTag, SkmdTag,
};
use mandrake_tag::mesh::{MarkerPaletteEntry, MeshTag};
use mandrake_tag::{ObjectDefinition, TagArchive};
use mandrake_view::m3::{M3GlobalLight, M3LocalLightParams};

use crate::colormap_paint::{ColormapCanvas, DirtyTilePatch};

const MARKER_FLAG_INVISIBLE: u32 = 0x0001;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LightmapBakeOptions {
    pub sun_shadow_strength: f32,
    pub enable_terrain_shadows: bool,
    pub soft_blur_radius: u32,
    pub include_loli_lights: bool,
    pub include_scenery_shadows: bool,
    pub ambient_floor: f32,
    pub bake_to_colormap_blend: f32,
}

impl Default for LightmapBakeOptions {
    fn default() -> Self {
        Self {
            sun_shadow_strength: 0.75,
            enable_terrain_shadows: true,
            soft_blur_radius: 2,
            include_loli_lights: true,
            include_scenery_shadows: true,
            ambient_floor: 0.12,
            bake_to_colormap_blend: 0.5,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SceneryShadowCaster {
    pub cell_x: f32,
    pub cell_y: f32,
    pub base_height: f32,
    pub radius_cells: f32,
    pub height_cells: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BakedLocalLight {
    pub cell_x: f32,
    pub cell_y: f32,
    pub height: f32,
    pub radius_cells: f32,
    pub color: [f32; 3],
    pub intensity: f32,
}

impl BakedLocalLight {
    pub fn from_loli(cell_x: f32, cell_y: f32, height: f32, loli: &LoliTag) -> Self {
        let lp = M3LocalLightParams::from_loli(loli);
        Self {
            cell_x,
            cell_y,
            height,
            radius_cells: lp.radius_cells,
            color: lp.color,
            intensity: lp.intensity,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BakedLightmap {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl BakedLightmap {
    pub fn pixel_rgb(&self, x: u32, y: u32) -> Option<[u8; 3]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let idx = (y as usize * self.width as usize + x as usize) * 4;
        Some([self.rgba[idx], self.rgba[idx + 1], self.rgba[idx + 2]])
    }

    pub fn bake_onto_colormap(
        &self,
        canvas: &mut ColormapCanvas,
        blend: f32,
    ) -> Vec<DirtyTilePatch> {
        let blend = blend.clamp(0.0, 1.0);
        if blend <= 0.0
            || self.width == 0
            || self.height == 0
            || canvas.width() == 0
            || canvas.height() == 0
        {
            return Vec::new();
        }
        let lm_w = self.width as usize;
        let lm_h = self.height as usize;
        if self.rgba.len() < lm_w * lm_h * 4 {
            return Vec::new();
        }
        let canvas_w = canvas.width() as f32;
        let canvas_h = canvas.height() as f32;
        let scale_x = lm_w as f32 / canvas_w;
        let scale_y = lm_h as f32 / canvas_h;

        canvas.mutate_all_pixels(|px, py, orig| {
            let fx = (px as f32 + 0.5) * scale_x - 0.5;
            let fy = (py as f32 + 0.5) * scale_y - 0.5;
            let lm = sample_rgba_bilinear_norm(&self.rgba, lm_w, lm_h, fx, fy);
            [
                blend_channel(orig[0], lm[0], blend),
                blend_channel(orig[1], lm[1], blend),
                blend_channel(orig[2], lm[2], blend),
            ]
        })
    }

    pub fn export_png(&self, path: &Path) -> Result<()> {
        if self.width == 0 || self.height == 0 {
            bail!(
                "cannot export empty lightmap ({}x{})",
                self.width,
                self.height
            );
        }
        let img = image::RgbaImage::from_raw(self.width, self.height, self.rgba.clone())
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "lightmap buffer length {} does not match {}x{}x4",
                    self.rgba.len(),
                    self.width,
                    self.height
                )
            })?;
        img.save(path)
            .with_context(|| format!("failed to save baked lightmap PNG to {}", path.display()))
    }
}

pub struct GlliLightmapBaker;

impl GlliLightmapBaker {
    pub fn bake(
        mesh: &MeshTag,
        light: &M3GlobalLight,
        options: &LightmapBakeOptions,
        local_lights: &[BakedLocalLight],
        scenery_casters: &[SceneryShadowCaster],
    ) -> BakedLightmap {
        let cw = usize::from(mesh.cell_width);
        let ch = usize::from(mesh.cell_height);
        let cell_count = cw.saturating_mul(ch);
        if cw == 0 || ch == 0 || cell_count == 0 {
            return BakedLightmap {
                width: 1,
                height: 1,
                rgba: vec![255, 255, 255, 255],
            };
        }

        let mut heights = vec![0.0f32; cell_count];
        let mut min_height = f32::INFINITY;
        let mut max_height = f32::NEG_INFINITY;
        for (i, dst) in heights.iter_mut().enumerate() {
            let h = mesh
                .cells
                .get(i)
                .map_or(0.0, |c| f32::from(c.physical_height) / 512.0);
            *dst = h;
            min_height = min_height.min(h);
            max_height = max_height.max(h);
        }

        let sun_dir = vec3_normalize(light.sun_dir);
        let fill_dir = vec3_normalize(light.fill_dir);

        let mut sun_vis = vec![1.0f32; cell_count];

        if options.enable_terrain_shadows {
            compute_terrain_sun_visibility(&heights, cw, ch, max_height, sun_dir, &mut sun_vis);
        }

        if options.include_scenery_shadows && !scenery_casters.is_empty() {
            apply_scenery_shadow_casters(
                &heights,
                cw,
                ch,
                min_height,
                sun_dir,
                scenery_casters,
                &mut sun_vis,
            );
        }

        if options.soft_blur_radius > 0 {
            sun_vis = gaussian_blur_scalar(&sun_vis, cw, ch, options.soft_blur_radius.min(16));
        }

        let shadow_strength = options.sun_shadow_strength.clamp(0.0, 1.0);
        let ambient_floor = options.ambient_floor.clamp(0.0, 1.0);
        let mut rgb_accum = vec![[0.0f32; 3]; cell_count];

        for cy in 0..ch {
            for cx in 0..cw {
                let hl = heights[cy * cw + cx.saturating_sub(1)];
                let hr = heights[cy * cw + (cx + 1).min(cw - 1)];
                let hu = heights[cy.saturating_sub(1) * cw + cx];
                let hd = heights[(cy + 1).min(ch - 1) * cw + cx];
                let n = vec3_normalize([hr - hl, 2.0, hu - hd]);
                let hemi = (0.5 + n[1] * 0.5).clamp(0.0, 1.0);
                let ndl1 = vec3_dot(n, sun_dir).max(0.0);
                let ndl2 = vec3_dot(n, fill_dir).max(0.0);
                let idx = cy * cw + cx;
                let vis = 1.0 - shadow_strength * (1.0 - sun_vis[idx]);
                for c in 0..3 {
                    rgb_accum[idx][c] = light.shadow_color[c]
                        + light.ambient_color[c] * hemi
                        + light.sun_color[c] * ndl1 * vis
                        + light.fill_color[c] * ndl2;
                }
            }
        }

        if options.include_loli_lights && !local_lights.is_empty() {
            for pl in local_lights {
                if pl.radius_cells <= 1e-4 || pl.intensity <= 0.0 {
                    continue;
                }
                let r = pl.radius_cells;
                let r_sq = r * r;
                let min_c = pl.cell_x - r;
                let max_c = pl.cell_x + r;
                let min_r = pl.cell_y - r;
                let max_r = pl.cell_y + r;
                if max_c < 0.0 || min_c > (cw - 1) as f32 || max_r < 0.0 || min_r > (ch - 1) as f32
                {
                    continue;
                }
                let x0 = min_c.floor().max(0.0) as usize;
                let y0 = min_r.floor().max(0.0) as usize;
                let x1 = max_c.ceil().min((cw - 1) as f32) as usize;
                let y1 = max_r.ceil().min((ch - 1) as f32) as usize;
                if x0 > x1 || y0 > y1 {
                    continue;
                }
                for cy in y0..=y1 {
                    let dy = pl.cell_y - cy as f32;
                    let row_off = cy * cw;
                    for cx in x0..=x1 {
                        let dx = pl.cell_x - cx as f32;
                        let idx = row_off + cx;
                        let dz = pl.height - heights[idx];
                        let dist_sq = dx * dx + dy * dy + dz * dz;
                        if dist_sq < r_sq {
                            let atten = 1.0 - dist_sq.sqrt() / r;
                            let weight = pl.intensity * atten;
                            rgb_accum[idx][0] += pl.color[0] * weight;
                            rgb_accum[idx][1] += pl.color[1] * weight;
                            rgb_accum[idx][2] += pl.color[2] * weight;
                        }
                    }
                }
            }
        }

        let mut rgba = vec![255u8; cell_count * 4];
        for (i, rgb) in rgb_accum.iter().enumerate() {
            let off = i * 4;
            for c in 0..3 {
                let v = rgb[c].clamp(ambient_floor, 1.0);
                rgba[off + c] = (v * 255.0).round() as u8;
            }
            rgba[off + 3] = 255;
        }

        BakedLightmap {
            width: cw as u32,
            height: ch as u32,
            rgba,
        }
    }

    pub fn bake_from_glli(
        mesh: &MeshTag,
        glli: &GlliTag,
        options: &LightmapBakeOptions,
        local_lights: &[BakedLocalLight],
        scenery_casters: &[SceneryShadowCaster],
    ) -> BakedLightmap {
        let light = M3GlobalLight::from_glli(glli);
        Self::bake(mesh, &light, options, local_lights, scenery_casters)
    }

    pub fn prepare_inputs_with_archive(
        mesh: &MeshTag,
        glli: Option<&GlliTag>,
        archive: Option<&TagArchive>,
        options: &LightmapBakeOptions,
    ) -> (
        M3GlobalLight,
        Vec<BakedLocalLight>,
        Vec<SceneryShadowCaster>,
    ) {
        let light = glli.map(M3GlobalLight::from_glli).unwrap_or_default();
        let scenery_casters = if options.include_scenery_shadows {
            collect_scenery_shadow_casters(mesh, archive)
        } else {
            Vec::new()
        };
        let local_lights = match (options.include_loli_lights, archive) {
            (true, Some(arch)) => collect_baked_local_lights(mesh, arch),
            _ => Vec::new(),
        };
        (light, local_lights, scenery_casters)
    }

    pub fn bake_with_archive(
        mesh: &MeshTag,
        glli: Option<&GlliTag>,
        archive: Option<&TagArchive>,
        options: &LightmapBakeOptions,
    ) -> BakedLightmap {
        let (light, local_lights, scenery_casters) =
            Self::prepare_inputs_with_archive(mesh, glli, archive, options);
        Self::bake(mesh, &light, options, &local_lights, &scenery_casters)
    }
}

pub fn collect_scenery_shadow_casters(
    mesh: &MeshTag,
    archive: Option<&TagArchive>,
) -> Vec<SceneryShadowCaster> {
    let mut casters = Vec::new();
    let mut scen_dims: HashMap<FourCC, (f32, f32)> = HashMap::new();

    for marker in &mesh.markers {
        if marker.marker_type != MarkerPaletteEntry::TYPE_SCENERY
            || (marker.flags & MARKER_FLAG_INVISIBLE) != 0
        {
            continue;
        }
        let (radius_cells, height_cells) = if let Some(arch) = archive
            && let Some(pal) = mesh
                .palettes
                .iter()
                .filter(|p| p.marker_type == marker.marker_type)
                .nth(marker.palette_index as usize)
        {
            *scen_dims.entry(pal.tag_id).or_insert_with(|| {
                resolve_scenery_cylinder_dims(arch, pal.tag_id).unwrap_or((0.75, 2.5))
            })
        } else {
            (0.75, 2.5)
        };

        casters.push(SceneryShadowCaster {
            cell_x: marker.x as f32 / 512.0,
            cell_y: marker.y as f32 / 512.0,
            base_height: marker.z as f32 / 512.0,
            radius_cells,
            height_cells,
        });
    }
    casters
}

pub fn collect_baked_local_lights(mesh: &MeshTag, archive: &TagArchive) -> Vec<BakedLocalLight> {
    let mut lights = Vec::new();
    let mut skmd_lolis: HashMap<FourCC, Vec<([f32; 3], FourCC)>> = HashMap::new();
    let mut loli_cache: HashMap<FourCC, Option<M3LocalLightParams>> = HashMap::new();
    let mut scen_skmd: HashMap<FourCC, Option<(FourCC, f32)>> = HashMap::new();
    let mut unit_skmd: HashMap<FourCC, Option<(FourCC, f32)>> = HashMap::new();
    let mut proj_skmd: HashMap<FourCC, Option<(FourCC, f32)>> = HashMap::new();
    let mut lpgr_loli: HashMap<FourCC, Option<FourCC>> = HashMap::new();

    for marker in &mesh.markers {
        if (marker.flags & MARKER_FLAG_INVISIBLE) != 0 {
            continue;
        }
        let Some(pal) = mesh
            .palettes
            .iter()
            .filter(|p| p.marker_type == marker.marker_type)
            .nth(marker.palette_index as usize)
        else {
            continue;
        };

        let cell_x = marker.x as f32 / 512.0;
        let cell_y = marker.y as f32 / 512.0;
        let base_h = marker.z as f32 / 512.0;

        if marker.marker_type == M3_MARKER_TYPE_LOCAL_PROJ_GROUP {
            let loli_opt = *lpgr_loli.entry(pal.tag_id).or_insert_with(|| {
                let raw = tag_data(archive, b"lpgr", pal.tag_id)?;
                M3EditableLpgrTag::from_bytes(&raw).ok()?.local_light_tag
            });
            if let Some(loli_id) = loli_opt
                && let Some(lp) = lookup_loli_params(archive, loli_id, &mut loli_cache)
            {
                lights.push(BakedLocalLight {
                    cell_x,
                    cell_y,
                    height: base_h,
                    radius_cells: lp.radius_cells,
                    color: lp.color,
                    intensity: lp.intensity,
                });
            }
            continue;
        }

        let skmd_ref = match marker.marker_type {
            MarkerPaletteEntry::TYPE_SCENERY => *scen_skmd.entry(pal.tag_id).or_insert_with(|| {
                let raw = tag_data(archive, b"scen", pal.tag_id)?;
                let scen = M3SceneryTag::from_bytes(&raw).ok()?;
                Some((scen.intact_skmd?, object_scale(archive, scen.object_tag)))
            }),
            MarkerPaletteEntry::TYPE_UNIT => *unit_skmd.entry(pal.tag_id).or_insert_with(|| {
                let u_raw = tag_data(archive, b"unit", pal.tag_id)?;
                let unit = M3UnitTag::from_bytes(&u_raw).ok()?;
                let m_raw = tag_data(archive, b"mons", unit.monster_tag)?;
                let mons = M3MonsterVisuals::from_bytes(&m_raw).ok()?;
                Some((mons.skmd_tag?, object_scale(archive, mons.object_tag)))
            }),
            M3_MARKER_TYPE_PROJECTILE => *proj_skmd.entry(pal.tag_id).or_insert_with(|| {
                let raw = tag_data(archive, b"proj", pal.tag_id)?;
                let proj = M3ProjectileTag::from_bytes(pal.tag_id, &raw).ok()?;
                Some((proj.skmd_tag?, object_scale(archive, proj.object_tag)))
            }),
            _ => None,
        };

        if let Some((skmd_id, obj_scale)) = skmd_ref {
            let attachments = skmd_lolis
                .entry(skmd_id)
                .or_insert_with(|| extract_skmd_loli_attachments(archive, skmd_id));
            let yaw = -(f32::from(marker.yaw as u16) / 65536.0) * std::f32::consts::TAU;
            let (sy, cy) = yaw.sin_cos();
            for &(local, loli_id) in attachments.iter() {
                if let Some(lp) = lookup_loli_params(archive, loli_id, &mut loli_cache) {
                    let lx = local[0] * obj_scale;
                    let ly = local[1] * obj_scale;
                    let lz = local[2] * obj_scale;
                    let rx = lx * cy + lz * sy;
                    let rz = -lx * sy + lz * cy;
                    lights.push(BakedLocalLight {
                        cell_x: cell_x - rx,
                        cell_y: cell_y + rz,
                        height: base_h + ly,
                        radius_cells: lp.radius_cells,
                        color: lp.color,
                        intensity: lp.intensity,
                    });
                }
            }
        }
    }

    lights
}

fn object_scale(archive: &TagArchive, object_tag: Option<FourCC>) -> f32 {
    let Some(id) = object_tag else {
        return 1.0;
    };
    let Some(raw) = tag_data(archive, b"obje", id) else {
        return 1.0;
    };
    let Ok(obje) = ObjectDefinition::from_bytes(id, &raw) else {
        return 1.0;
    };
    if obje.scale == 0 {
        1.0
    } else {
        f32::from(obje.scale) / 256.0
    }
}

fn resolve_scenery_cylinder_dims(archive: &TagArchive, scen_id: FourCC) -> Option<(f32, f32)> {
    let raw = tag_data(archive, b"scen", scen_id)?;
    let scen = M3SceneryTag::from_bytes(&raw).ok()?;
    let scale = object_scale(archive, scen.object_tag);
    if let Some(skmd_id) = scen.intact_skmd
        && let Some(skmd_raw) = tag_data(archive, b"skmd", skmd_id)
        && let Ok(skmd) = SkmdTag::from_bytes(&skmd_raw)
        && let Some(part) = skmd.parts.first()
    {
        let part_scale = if part.scale.is_finite() && part.scale > 0.0 {
            part.scale
        } else {
            1.0
        };
        let mut max_r = 0.0f32;
        let mut max_h = 0.0f32;
        for bone in &part.bones {
            let bx = bone.bind_position[0] * part_scale * scale;
            let by = bone.bind_position[1] * part_scale * scale;
            let bz = bone.bind_position[2] * part_scale * scale;
            max_r = max_r.max(bx.hypot(by));
            max_h = max_h.max(bz);
        }
        if max_r > 0.1 || max_h > 0.2 {
            let radius = (max_r.max(0.5 * scale)).clamp(0.35, 8.0);
            let height = (max_h.max(1.5 * scale)).clamp(0.75, 16.0);
            return Some((radius, height));
        }
    }
    Some((
        (0.75 * scale).clamp(0.35, 8.0),
        (2.5 * scale).clamp(0.75, 16.0),
    ))
}

fn extract_skmd_loli_attachments(archive: &TagArchive, skmd_id: FourCC) -> Vec<([f32; 3], FourCC)> {
    let Some(raw) = tag_data(archive, b"skmd", skmd_id) else {
        return Vec::new();
    };
    let Ok(skmd) = SkmdTag::from_bytes(&raw) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for part in &skmd.parts {
        let scale = if part.scale.is_finite() && part.scale > 0.0 {
            part.scale
        } else {
            1.0
        };
        for bone in &part.bones {
            if let Some(loli_id) = bone.loli_tag {
                let bp = bone.bind_position;
                out.push(([bp[0] * scale, bp[2] * scale, -bp[1] * scale], loli_id));
            }
        }
    }
    out
}

fn lookup_loli_params(
    archive: &TagArchive,
    loli_id: FourCC,
    cache: &mut HashMap<FourCC, Option<M3LocalLightParams>>,
) -> Option<M3LocalLightParams> {
    *cache.entry(loli_id).or_insert_with(|| {
        let raw = tag_data(archive, b"loli", loli_id)?;
        let loli = LoliTag::from_bytes(&raw).ok()?;
        Some(M3LocalLightParams::from_loli(&loli))
    })
}

fn compute_terrain_sun_visibility(
    heights: &[f32],
    cw: usize,
    ch: usize,
    max_height: f32,
    sun_dir: [f32; 3],
    sun_vis: &mut [f32],
) {
    if sun_dir[1] <= 1e-4 {
        sun_vis.fill(0.0);
        return;
    }
    // World X maps to (half_w - col), so moving toward sun_dir in cell space steps by (-sun_dir.x, +sun_dir.z).
    let step_col = -sun_dir[0];
    let step_row = sun_dir[2];
    let horiz = step_col.hypot(step_row);
    if horiz <= 1e-5 {
        return;
    }
    let ds = 0.5f32;
    let dc = (step_col / horiz) * ds;
    let dr = (step_row / horiz) * ds;
    let dh = (sun_dir[1] / horiz) * ds;
    let max_c = (cw - 1) as f32;
    let max_r = (ch - 1) as f32;
    let eps = 0.02f32;

    for cy in 0..ch {
        let row_off = cy * cw;
        for cx in 0..cw {
            let start_h = heights[row_off + cx];
            let mut c = cx as f32 + dc;
            let mut r = cy as f32 + dr;
            let mut ray_h = start_h + dh;
            let mut occluded = false;
            while c >= 0.0 && c <= max_c && r >= 0.0 && r <= max_r && ray_h <= max_height + eps {
                let sample_h = sample_height_bilinear(heights, cw, ch, c, r);
                if sample_h > ray_h + eps {
                    occluded = true;
                    break;
                }
                c += dc;
                r += dr;
                ray_h += dh;
            }
            if occluded {
                sun_vis[row_off + cx] = 0.0;
            }
        }
    }
}

fn apply_scenery_shadow_casters(
    heights: &[f32],
    cw: usize,
    ch: usize,
    min_height: f32,
    sun_dir: [f32; 3],
    casters: &[SceneryShadowCaster],
    sun_vis: &mut [f32],
) {
    if sun_dir[1] <= 1e-4 {
        return;
    }
    let ray_dx = -sun_dir[0];
    let ray_dy = sun_dir[2];
    let ray_dz = sun_dir[1];
    let inv_sun_y = 1.0 / ray_dz.max(0.05);

    for caster in casters {
        if caster.radius_cells <= 1e-4 || caster.height_cells <= 1e-4 {
            continue;
        }
        let top_h = caster.base_height + caster.height_cells;
        let max_drop = (top_h - min_height).max(caster.height_cells);
        let proj_col = -ray_dx * inv_sun_y * max_drop;
        let proj_row = -ray_dy * inv_sun_y * max_drop;
        let min_c = caster.cell_x.min(caster.cell_x + proj_col) - caster.radius_cells;
        let max_c = caster.cell_x.max(caster.cell_x + proj_col) + caster.radius_cells;
        let min_r = caster.cell_y.min(caster.cell_y + proj_row) - caster.radius_cells;
        let max_r = caster.cell_y.max(caster.cell_y + proj_row) + caster.radius_cells;

        if max_c < 0.0 || min_c > (cw - 1) as f32 || max_r < 0.0 || min_r > (ch - 1) as f32 {
            continue;
        }
        let x0 = min_c.floor().max(0.0) as usize;
        let y0 = min_r.floor().max(0.0) as usize;
        let x1 = max_c.ceil().min((cw - 1) as f32) as usize;
        let y1 = max_r.ceil().min((ch - 1) as f32) as usize;
        if x0 > x1 || y0 > y1 {
            continue;
        }

        for cy in y0..=y1 {
            let row_off = cy * cw;
            for cx in x0..=x1 {
                let idx = row_off + cx;
                if sun_vis[idx] <= 0.0 {
                    continue;
                }
                if ray_hits_cylinder(
                    [cx as f32, cy as f32, heights[idx] + 0.02],
                    [ray_dx, ray_dy, ray_dz],
                    caster,
                ) {
                    sun_vis[idx] = 0.0;
                }
            }
        }
    }
}

fn ray_hits_cylinder(origin: [f32; 3], dir: [f32; 3], caster: &SceneryShadowCaster) -> bool {
    let ox = origin[0] - caster.cell_x;
    let oy = origin[1] - caster.cell_y;
    let r_sq = caster.radius_cells * caster.radius_cells;
    let z_min = caster.base_height;
    let z_max = caster.base_height + caster.height_cells;

    let a = dir[0] * dir[0] + dir[1] * dir[1];
    let (t_cyl_enter, t_cyl_exit) = if a < 1e-8 {
        if ox * ox + oy * oy > r_sq {
            return false;
        }
        (0.0f32, f32::INFINITY)
    } else {
        let b = ox * dir[0] + oy * dir[1];
        let c = ox * ox + oy * oy - r_sq;
        let disc = b * b - a * c;
        if disc < 0.0 {
            return false;
        }
        let sqrt_disc = disc.sqrt();
        ((-b - sqrt_disc) / a, (-b + sqrt_disc) / a)
    };

    if t_cyl_exit <= 0.02 {
        return false;
    }

    let (t_z_enter, t_z_exit) = if dir[2].abs() < 1e-8 {
        if origin[2] < z_min || origin[2] > z_max {
            return false;
        }
        (0.0f32, f32::INFINITY)
    } else {
        let t0 = (z_min - origin[2]) / dir[2];
        let t1 = (z_max - origin[2]) / dir[2];
        (t0.min(t1), t0.max(t1))
    };

    let t_enter = t_cyl_enter.max(t_z_enter).max(0.02);
    let t_exit = t_cyl_exit.min(t_z_exit);
    t_exit >= t_enter
}

fn sample_height_bilinear(heights: &[f32], cw: usize, ch: usize, c: f32, r: f32) -> f32 {
    let x0 = (c.floor() as usize).min(cw - 1);
    let y0 = (r.floor() as usize).min(ch - 1);
    let x1 = (x0 + 1).min(cw - 1);
    let y1 = (y0 + 1).min(ch - 1);
    let tx = (c - x0 as f32).clamp(0.0, 1.0);
    let ty = (r - y0 as f32).clamp(0.0, 1.0);
    let h00 = heights[y0 * cw + x0];
    let h10 = heights[y0 * cw + x1];
    let h01 = heights[y1 * cw + x0];
    let h11 = heights[y1 * cw + x1];
    let top = h00 * (1.0 - tx) + h10 * tx;
    let bot = h01 * (1.0 - tx) + h11 * tx;
    top * (1.0 - ty) + bot * ty
}

fn gaussian_blur_scalar(src: &[f32], width: usize, height: usize, radius: u32) -> Vec<f32> {
    let r = radius as usize;
    if r == 0 || width == 0 || height == 0 {
        return src.to_vec();
    }
    let sigma = (r as f32 * 0.5).max(0.5);
    let inv_two_sigma_sq = 1.0 / (2.0 * sigma * sigma);
    let mut kernel = Vec::with_capacity(2 * r + 1);
    let mut sum = 0.0f32;
    for i in -(r as isize)..=(r as isize) {
        let d = i as f32;
        let w = (-d * d * inv_two_sigma_sq).exp();
        kernel.push(w);
        sum += w;
    }
    for w in &mut kernel {
        *w /= sum;
    }

    let mut temp = vec![0.0f32; width * height];
    for y in 0..height {
        let row = y * width;
        for x in 0..width {
            let mut acc = 0.0f32;
            for (k, &kw) in kernel.iter().enumerate() {
                let sx =
                    (x as isize + k as isize - r as isize).clamp(0, width as isize - 1) as usize;
                acc += src[row + sx] * kw;
            }
            temp[row + x] = acc;
        }
    }

    let mut out = vec![0.0f32; width * height];
    for y in 0..height {
        let row = y * width;
        for x in 0..width {
            let mut acc = 0.0f32;
            for (k, &kw) in kernel.iter().enumerate() {
                let sy =
                    (y as isize + k as isize - r as isize).clamp(0, height as isize - 1) as usize;
                acc += temp[sy * width + x] * kw;
            }
            out[row + x] = acc;
        }
    }
    out
}

fn sample_rgba_bilinear_norm(rgba: &[u8], w: usize, h: usize, fx: f32, fy: f32) -> [f32; 3] {
    let cx = fx.clamp(0.0, (w - 1) as f32);
    let cy = fy.clamp(0.0, (h - 1) as f32);
    let x0 = cx.floor() as usize;
    let y0 = cy.floor() as usize;
    let x1 = (x0 + 1).min(w - 1);
    let y1 = (y0 + 1).min(h - 1);
    let tx = cx - x0 as f32;
    let ty = cy - y0 as f32;
    let i00 = (y0 * w + x0) * 4;
    let i10 = (y0 * w + x1) * 4;
    let i01 = (y1 * w + x0) * 4;
    let i11 = (y1 * w + x1) * 4;
    std::array::from_fn(|c| {
        let top = f32::from(rgba[i00 + c]) * (1.0 - tx) + f32::from(rgba[i10 + c]) * tx;
        let bot = f32::from(rgba[i01 + c]) * (1.0 - tx) + f32::from(rgba[i11 + c]) * tx;
        ((top * (1.0 - ty) + bot * ty) / 255.0).clamp(0.0, 1.0)
    })
}

fn blend_channel(orig: u8, light_norm: f32, blend: f32) -> u8 {
    let factor = (1.0 - blend) + light_norm * blend;
    (f32::from(orig) * factor).round().clamp(0.0, 255.0) as u8
}

fn vec3_dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn vec3_normalize(v: [f32; 3]) -> [f32; 3] {
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if len > 1e-6 {
        [v[0] / len, v[1] / len, v[2] / len]
    } else {
        [0.0, 1.0, 0.0]
    }
}
