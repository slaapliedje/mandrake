mod bindings;
mod category4;
mod cells;
mod draw;
pub mod fft;
mod pipelines;
pub mod ripples;
mod shelter;
mod ssr;
#[cfg(test)]
mod tests;
mod uniforms;

use bindings::*;
use category4::*;
use cells::*;
use draw::CachedSurfaceDraw;
use mandrake_view::water::grid::*;
use mandrake_view::water::light::*;
use mandrake_view::water::settings::*;
use pipelines::*;
use shelter::*;
use ssr::*;
use uniforms::*;

pub use pipelines::SharedWaterPipelines;
pub use shelter::{FETCH_MAX, ShelterMap};

use crate::media::{MediaSurface, MediaWobble};
use crate::mesh::TerrainMesh;
use crate::pipeline::TerrainRenderer;
use crate::vertex::TerrainVertex;
use bytemuck::{Pod, Zeroable};

pub struct WaterShading {
    pipelines: std::sync::Arc<CachedWaterPipelines>,
    low_quality: bool,
    physical: bool,
    wet_enabled: bool,
    ssr_enabled: bool,
    ssr: Box<WaterSsr>,
    uniform_buffer: wgpu::Buffer,
    bind_groups: [wgpu::BindGroup; 2],
    refl_half_bind_groups: [wgpu::BindGroup; 2],
    bindings: Box<WaterBindings>,
    cached_surface_draw: Box<std::sync::Mutex<Option<CachedSurfaceDraw>>>,
    layer: Option<wgpu::Texture>,
    dummy_layer_texture: Option<wgpu::Texture>,
    submerged_texture: Option<wgpu::Texture>,
    submerged_height_texture: Option<wgpu::Texture>,
    category4: Option<std::sync::Arc<CachedWaterCategory4>>,
    display_format: wgpu::TextureFormat,
    ripples: Option<Box<crate::water::ripples::RippleField>>,
    wind: Option<mandrake_view::water::wind::RippleWind>,
    swell_direction_locked: bool,
    ripple_dir_state: Option<(f64, f64)>,
    fft: Option<Box<crate::water::fft::FftWaves>>,
    gust_drift: (Option<f64>, f64, f64, [f64; 2]),
    shelter: Option<Box<Shelter>>,
    sub_band_lut: wgpu::Texture,
    sub_band_key: Option<[u32; 3]>,
    min_wavelength: f32,
    floor_texture: wgpu::Texture,
    floor_fast_texture: wgpu::Texture,
    smooth_floor_texture: wgpu::Texture,
    map_colors: wgpu::Texture,
    cell_light: wgpu::Texture,
    color_mode: WaterColorMode,
    color_radius: f32,
    light_direction: Option<[f32; 3]>,
    sun_aligned_light: bool,
    fitted_light: Option<[f32; 3]>,
    specular: f32,
    light_fit_min_r2: f32,
    light_fallback: Option<(f32, f32)>,
    lowered: Option<wgpu::Buffer>,
    full: Option<FullGrid>,
    water_indices: Option<WaterIndices>,
    surface_mesh: Option<Box<SurfaceMesh>>,
    full_media_hash: Option<u64>,
    uniforms: WaterUniforms,
    wobble: MediaWobble,
    mesh_flags: u32,
}

impl Drop for WaterShading {
    fn drop(&mut self) {
        if let Some(tex) = &self.layer {
            tex.destroy();
        }
        if let Some(tex) = &self.dummy_layer_texture {
            tex.destroy();
        }
        if let Some(tex) = &self.submerged_texture {
            tex.destroy();
        }
        if let Some(tex) = &self.submerged_height_texture {
            tex.destroy();
        }
        self.sub_band_lut.destroy();
        self.floor_texture.destroy();
        self.floor_fast_texture.destroy();
        self.smooth_floor_texture.destroy();
        self.map_colors.destroy();
        self.cell_light.destroy();
        if let Some(buf) = &self.lowered {
            buf.destroy();
        }
    }
}

impl WaterShading {
    pub const SHADER_SRC: &'static str = concat!(
        include_str!("../../shaders/scene_uniforms.wgsl"),
        include_str!("../../shaders/filter_helpers.wgsl"),
        include_str!("../../shaders/terrain.wgsl"),
        include_str!("../../shaders/fog.wgsl"),
        include_str!("../../shaders/water_types.wgsl"),
        include_str!("../../shaders/water_simple.wgsl"),
        include_str!("../../shaders/water_bed_detail.wgsl"),
        include_str!("../../shaders/water_bed_media.wgsl"),
        include_str!("../../shaders/water_grid.wgsl"),
        include_str!("../../shaders/water_vs_bed.wgsl"),
        include_str!("../../shaders/water.wgsl"),
        include_str!("../../shaders/water_vs_surface.wgsl"),
        include_str!("../../shaders/water_fetch.wgsl"),
        include_str!("../../shaders/water_waves.wgsl"),
        include_str!("../../shaders/water_shore.wgsl"),
        include_str!("../../shaders/water_light.wgsl"),
        include_str!("../../shaders/water_column.wgsl"),
        include_str!("../../shaders/water_wet_terms.wgsl"),
        include_str!("../../shaders/water_wet.wgsl"),
        include_str!("../../shaders/water_bed.wgsl"),
        include_str!("../../shaders/water_surface.wgsl"),
        include_str!("../../shaders/water_non_physical.wgsl")
    );

    pub const REFL_HALF_SHADER_SRC: &'static str = concat!(
        include_str!("../../shaders/water_header_scene.wgsl"),
        include_str!("../../shaders/water_header_sun.wgsl"),
        include_str!("../../shaders/water_header_diffuse.wgsl"),
        include_str!("../../shaders/water_header_vertex.wgsl"),
        include_str!("../../shaders/fog.wgsl"),
        include_str!("../../shaders/water_types.wgsl"),
        include_str!("../../shaders/water_grid.wgsl"),
        include_str!("../../shaders/water.wgsl"),
        include_str!("../../shaders/water_vs_surface.wgsl"),
        include_str!("../../shaders/water_fetch.wgsl"),
        include_str!("../../shaders/water_waves.wgsl"),
        include_str!("../../shaders/water_refl_half.wgsl")
    );

    #[allow(clippy::too_many_arguments)]
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        terrain: &TerrainRenderer,
        mesh: &mandrake_tag::MeshTag,
        cell_size: f32,
        surface: MediaSurface,
        settings: &WaterSettings,
        display_format: wgpu::TextureFormat,
        billboards: &crate::billboard::BillboardRenderer,
    ) -> Self {
        Self::new_with_shared(
            device,
            queue,
            terrain,
            mesh,
            cell_size,
            surface,
            settings,
            display_format,
            billboards,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new_with_shared(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        terrain: &TerrainRenderer,
        mesh: &mandrake_tag::MeshTag,
        cell_size: f32,
        surface: MediaSurface,
        settings: &WaterSettings,
        display_format: wgpu::TextureFormat,
        billboards: &crate::billboard::BillboardRenderer,
        shared: Option<&SharedWaterPipelines>,
    ) -> Self {
        let local_shared;
        let shared = match shared {
            Some(s) => s,
            None => {
                local_shared = SharedWaterPipelines::new(device);
                &local_shared
            }
        };
        let (w, h, info) = grid_info(mesh, surface.mesh_flags);
        let wet: Vec<(u32, u32)> = (0..w * h)
            .filter(|&i| info[i as usize][3] > 0.5)
            .map(|i| (i % w, i / w))
            .collect();
        tracing::info!(
            "--water enhanced: {} media-height vertices, e.g. {:?}",
            wet.len(),
            wet.iter()
                .step_by((wet.len() / 8).max(1))
                .collect::<Vec<_>>()
        );
        let floor_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Water Floor Heights"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba32Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let (sw, sh) = smooth_floor_dims(w, h);
        let smooth_floor_usage = if cfg!(test) {
            wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::COPY_SRC
        } else {
            wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST
        };
        let low_quality = settings.low_quality;
        let offscreen_layers = settings.physical && !low_quality;
        let ssr_enabled = offscreen_layers && settings.ssr && settings.ssr_strength > 0.0;
        let wet_enabled = !low_quality && (settings.wet_sand || settings.physical);
        let (fast_w, fast_h) = if ssr_enabled {
            (w.max(1), h.max(1))
        } else {
            (1, 1)
        };
        let floor_fast_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Water Fast Bilinear Floor Heights"),
            size: wgpu::Extent3d {
                width: fast_w,
                height: fast_h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: smooth_floor_usage,
            view_formats: &[],
        });
        let floor_fast_view =
            floor_fast_texture.create_view(&wgpu::TextureViewDescriptor::default());
        let smooth_floor_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Water Smooth Floor Heights"),
            size: wgpu::Extent3d {
                width: sw,
                height: sh,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: smooth_floor_usage,
            view_formats: &[],
        });
        let smooth_floor_view =
            smooth_floor_texture.create_view(&wgpu::TextureViewDescriptor::default());
        let clamp_linear_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Water Clamp Linear Sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });

        let wobble = surface.wobble;
        let mut uniforms = initial(mesh, cell_size, &wobble, settings, display_format);
        let floor_view = floor_texture.create_view(&wgpu::TextureViewDescriptor::default());
        let ripples = if !low_quality && settings.ripples {
            crate::water::ripples::RippleField::new_with_shared(
                device,
                queue,
                &floor_view,
                (w, h),
                &info,
                [uniforms.grid[0], uniforms.grid[1], cell_size],
                settings.meters_per_cell,
                settings.ripple_strength,
                settings.ripple_damping,
                shared,
            )
            .map(Box::new)
        } else {
            None
        };
        if let Some(field) = &ripples {
            let r = field.region();
            uniforms.ripple = [1.0, r[0], r[1], r[2]];
        }
        let still = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Water Ripples Still"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let still = still.create_view(&wgpu::TextureViewDescriptor::default());
        let uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Water Uniforms"),
            size: std::mem::size_of::<WaterUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&uniform_buffer, 0, bytemuck::bytes_of(&uniforms));

        let layout = shared.water_layout();
        let refl_half_bgl = shared.refl_half_layout();
        let map_colors = cell_texture(device, mesh, "Water Map Colours");
        let cell_light = cell_texture(device, mesh, "Water Cell Light");
        write_cell_texture(
            queue,
            &cell_light,
            mesh,
            &vec![
                128u8;
                usize::from(mesh.cell_width).max(1) * usize::from(mesh.cell_height).max(1) * 4
            ],
        );
        let (fft, fft_view) = if !low_quality && settings.wind_ripples {
            let fft = Box::new(crate::water::fft::FftWaves::new_with_shared(
                device,
                crate::water::fft::FftSettings {
                    min_wavelength: settings.ripple_min_wavelength,
                    max_wavelength: settings.ripple_max_wavelength,
                    choppiness: settings.choppiness,
                },
                shared,
            ));
            let view = fft.texture().create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D2Array),
                ..Default::default()
            });
            (Some(fft), view)
        } else {
            let dummy = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("Water Waves Unused"),
                size: wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: crate::water::fft::LAYERS,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba16Float,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let view = dummy.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D2Array),
                ..Default::default()
            });
            (None, view)
        };
        let wave_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Water Wave Sampler"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let fetch = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Water Fetch"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let fetch_view = fetch.create_view(&wgpu::TextureViewDescriptor::default());
        let shelter = (!low_quality && settings.shelter && settings.wind_ripples)
            .then(|| ShelterMap::new(&info, (w, h), settings.meters_per_cell));
        let coverage = coverage(&info, (w as usize, h as usize), mesh);
        let flow = flow_field(&info, (w as usize, h as usize), mesh);
        let static_gba: Vec<[u8; 3]> = coverage
            .iter()
            .zip(&flow)
            .map(|(&g, &[b, a])| [g, b, a])
            .collect();
        let initial: Vec<u8> = static_gba
            .iter()
            .flat_map(|&[g, b, a]| [255, g, b, a])
            .collect();
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &fetch,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &initial,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(w * 4),
                rows_per_image: Some(h),
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        let sub_band_usage = if cfg!(test) {
            wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::COPY_SRC
        } else {
            wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST
        };
        let sub_band_lut = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Water Sub-Band Variance LUT"),
            size: wgpu::Extent3d {
                width: SUB_BAND_LUT_LEN as u32,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R16Float,
            usage: sub_band_usage,
            view_formats: &[],
        });
        let zero_lut = [0u16; SUB_BAND_LUT_LEN];
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &sub_band_lut,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            bytemuck::cast_slice(&zero_lut),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some((SUB_BAND_LUT_LEN * 2) as u32),
                rows_per_image: Some(1),
            },
            wgpu::Extent3d {
                width: SUB_BAND_LUT_LEN as u32,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        let sub_band_lut_view = sub_band_lut.create_view(&wgpu::TextureViewDescriptor::default());
        let map_colors_view = map_colors.create_view(&wgpu::TextureViewDescriptor::default());
        let cell_light_view = cell_light.create_view(&wgpu::TextureViewDescriptor::default());
        let ssr = Box::new(WaterSsr::new_with_shared(device, queue, shared.ssr()));
        let layer = reflection_layer_texture(device, display_format, (1, 1));
        let submerged = reflection_layer_texture(device, display_format, (1, 1));
        let submerged_height = reflection_layer_texture(device, SUBMERGED_HEIGHT_FORMAT, (1, 1));
        let bindings = Box::new(WaterBindings {
            layout: layout.clone(),
            uniform: uniform_buffer.clone(),
            floor: floor_view.clone(),
            map_colors: map_colors_view,
            cell_light: cell_light_view,
            ripple: match &ripples {
                Some(field) => [field.views()[0].clone(), field.views()[1].clone()],
                None => [still.clone(), still],
            },
            fft: fft_view,
            sampler: wave_sampler,
            fetch: fetch_view,
            layer: layer.create_view(&wgpu::TextureViewDescriptor::default()),
            submerged: submerged.create_view(&wgpu::TextureViewDescriptor::default()),
            submerged_height: submerged_height.create_view(&wgpu::TextureViewDescriptor::default()),
            smooth_floor: smooth_floor_view,
            clamp_linear_sampler,
            sub_band_lut: sub_band_lut_view,
            refl_half: ssr.refl_dummy_view(),
            refl_half_layout: refl_half_bgl.clone(),
            ssr_half: ssr.dummy_view(),
            floor_fast: floor_fast_view,
        });
        let bind_groups = bindings.groups(device);
        let refl_half_bind_groups = bindings.refl_half_groups(device);
        let pipelines = shared.water_pipelines(terrain, display_format);
        let category4 = offscreen_layers
            .then(|| shared.category4_pipelines(billboards, terrain.config.depth_format));
        let (active_layer, dummy_layer_texture) = if offscreen_layers {
            (Some(layer), None)
        } else {
            (None, Some(layer))
        };
        let water = Self {
            pipelines,
            low_quality,
            physical: settings.physical,
            wet_enabled,
            ssr_enabled,
            ssr,
            uniform_buffer,
            bind_groups,
            refl_half_bind_groups,
            bindings,
            cached_surface_draw: Box::new(std::sync::Mutex::new(None)),
            layer: active_layer,
            dummy_layer_texture,
            submerged_texture: Some(submerged),
            submerged_height_texture: Some(submerged_height),
            category4,
            display_format,
            ripples,
            fft,
            shelter: shelter.map(|map| Box::new(Shelter::new(fetch, map, static_gba))),
            sub_band_lut,
            sub_band_key: None,
            min_wavelength: settings.ripple_min_wavelength,
            gust_drift: (
                None,
                f64::from(settings.gust_speed),
                f64::from(settings.gust_scale.max(1e-3)),
                [0.0; 2],
            ),
            wind: (settings.wind_ripples || low_quality).then(|| {
                let shore_waves = if settings.shore_waves.is_finite() {
                    settings.shore_waves.clamp(0.0, 1.0)
                } else {
                    0.0
                };
                mandrake_view::water::wind::RippleWind::with_calm_breeze(
                    settings.meters_per_cell,
                    settings.ripple_calm,
                    settings.ripple_wind_scale,
                    0.68 * (1.0 - shore_waves),
                    32.0_f64.to_radians(),
                )
            }),
            swell_direction_locked: false,
            ripple_dir_state: None,
            floor_texture,
            floor_fast_texture,
            smooth_floor_texture,
            map_colors,
            cell_light,
            color_mode: settings.color_mode,
            color_radius: settings.color_radius,
            light_direction: settings.light_direction,
            sun_aligned_light: settings.sun_aligned_light,
            fitted_light: None,
            specular: settings.specular,
            light_fit_min_r2: settings.light_fit_min_r2,
            light_fallback: settings.light_fallback,
            lowered: None,
            full: None,
            water_indices: None,
            surface_mesh: None,
            full_media_hash: None,
            uniforms,
            wobble,
            mesh_flags: surface.mesh_flags,
        };
        water.write_floor(queue, (w, h), &info);
        water
    }

    pub fn prewarm(&self, detail: bool, soft_edge: bool) {
        if self.low_quality {
            if detail {
                let _ = self.pipelines.bed_media_detail();
                let _ = self.pipelines.low_bed_under_detail();
            } else {
                let _ = self.pipelines.bed_media();
                let _ = self.pipelines.low_bed_under();
            }
            let _ = self.pipelines.bed_dry();
            let _ = self.pipelines.low_surface_depth();
            let _ = self.pipelines.low_keep();
            let _ = self.pipelines.low_surface();
            return;
        }
        if detail {
            let _ = self.pipelines.bed_media_detail();
            let _ = self.pipelines.bed_under_detail();
        } else {
            let _ = self.pipelines.bed_media();
            let _ = self.pipelines.bed_under();
        }
        let _ = self.pipelines.bed_dry();
        let _ = self.pipelines.surface_depth();
        if self.physical {
            let _ = self.pipelines.surface();
        } else {
            let _ = self.pipelines.keep();
            let _ = self.pipelines.surface_under();
        }
        if self.wet_enabled {
            let _ = self.pipelines.wet();
        }
        if self.ssr_enabled {
            let _ = self.pipelines.refl_half();
            self.ssr.prewarm();
        }
        if let Some(c4) = &self.category4 {
            let _ = c4.submerged();
            if soft_edge {
                let _ = c4.soft_reflection();
            } else {
                let _ = c4.reflection();
            }
        }
    }

    pub fn update_terrain(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        mesh: &mandrake_tag::MeshTag,
        terrain: &TerrainMesh,
    ) {
        let vertices = terrain.lowered_vertices(mesh);
        if terrain.is_plain_grid() {
            let hash = media_flags_hash(mesh, self.mesh_flags);
            if self.full.is_some() && self.full_media_hash == Some(hash) {
                self.update_floor(queue, mesh);
                self.upload_lowered_vertices(device, queue, &vertices);
                return;
            }
            let full = crate::mesh::landscape_triangles(mesh, None);
            self.set_lowered(device, queue, mesh, &vertices, Some(&full));
            self.full_media_hash = Some(hash);
            return;
        }
        self.full_media_hash = None;
        if let Ok(mut guard) = self.cached_surface_draw.lock() {
            *guard = None;
        }
        let (w, h, info) = self.update_floor_returning(queue, mesh);
        self.full = None;
        self.upload_lowered_vertices(device, queue, &vertices);
        self.update_detail_water_indices(device, queue, terrain, &vertices, (w, h), &info);
    }

    pub fn set_lowered(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        mesh: &mandrake_tag::MeshTag,
        vertices: &[TerrainVertex],
        full: Option<&[([u32; 3], bool)]>,
    ) {
        let (w, h, info) = self.update_floor_returning(queue, mesh);
        self.water_indices = None;
        self.full_media_hash = None;
        if let Ok(mut guard) = self.cached_surface_draw.lock() {
            *guard = None;
        }
        match full {
            Some(tris) => {
                let mut indices: Vec<u32> = Vec::with_capacity(tris.len() * 3);
                for (tri, media) in tris {
                    if *media {
                        indices.extend_from_slice(tri);
                    }
                }
                let media = indices.len() as u32;
                let mut far_dry: Vec<u32> = Vec::new();
                for (tri, media) in tris {
                    if *media {
                        continue;
                    }
                    if triangle_near_water(*tri, vertices, (w, h), &info) {
                        indices.extend_from_slice(tri);
                    } else {
                        far_dry.extend_from_slice(tri);
                    }
                }
                let near = indices.len() as u32;
                indices.extend_from_slice(&far_dry);
                let total = indices.len() as u32;
                let bytes: &[u8] = bytemuck::cast_slice(&indices);
                let buffer = match self.full.take() {
                    Some(existing) if existing.indices.size() >= bytes.len() as u64 => {
                        if !bytes.is_empty() {
                            queue.write_buffer(&existing.indices, 0, bytes);
                        }
                        existing.indices
                    }
                    _ => {
                        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                            label: Some("Water Full Grid Indices"),
                            size: (indices.len().max(1) * 4) as u64,
                            usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
                            mapped_at_creation: false,
                        });
                        if !bytes.is_empty() {
                            queue.write_buffer(&buffer, 0, bytes);
                        }
                        buffer
                    }
                };
                self.full = Some(FullGrid {
                    indices: buffer,
                    media,
                    near,
                    total,
                });
                self.upload_surface_mesh(
                    device,
                    queue,
                    vertices,
                    &indices[..near as usize],
                    (w, h),
                    &info,
                );
            }
            None => {
                self.full = None;
                self.set_surface_subdiv(queue, 1);
                self.surface_mesh = None;
            }
        }
        self.upload_lowered_vertices(device, queue, vertices);
    }

    fn upload_lowered_vertices(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        vertices: &[TerrainVertex],
    ) {
        let bytes: &[u8] = bytemuck::cast_slice(vertices);
        match &self.lowered {
            Some(buffer) if buffer.size() == bytes.len() as u64 => {
                queue.write_buffer(buffer, 0, bytes);
            }
            _ => {
                let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Water Lowered Terrain"),
                    size: bytes.len().max(4) as u64,
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                if !bytes.is_empty() {
                    queue.write_buffer(&buffer, 0, bytes);
                }
                self.lowered = Some(buffer);
            }
        }
    }

    fn update_detail_water_indices(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        terrain: &TerrainMesh,
        vertices: &[TerrainVertex],
        grid_size: (u32, u32),
        info: &[[f32; 4]],
    ) {
        let Some(drawn) = terrain.drawn_indices() else {
            self.water_indices = None;
            return;
        };
        let media_end = (terrain.num_media_indices as usize).min(drawn.len());
        let mut indices: Vec<u32> = Vec::with_capacity(media_end + (drawn.len() - media_end) / 4);
        indices.extend_from_slice(&drawn[..media_end]);
        let media = indices.len() as u32;
        for &tri in drawn[media_end..].as_chunks::<3>().0 {
            if triangle_near_water(tri, vertices, grid_size, info) {
                indices.extend_from_slice(&tri);
            }
        }
        let near = indices.len() as u32;
        let bytes: &[u8] = bytemuck::cast_slice(&indices);
        let buffer = match self.water_indices.take() {
            Some(existing) if existing.indices.size() >= bytes.len() as u64 => {
                if !bytes.is_empty() {
                    queue.write_buffer(&existing.indices, 0, bytes);
                }
                existing.indices
            }
            _ => {
                let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Water Detail Near Indices"),
                    size: (indices.len().max(1) * 4) as u64,
                    usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                if !bytes.is_empty() {
                    queue.write_buffer(&buffer, 0, bytes);
                }
                buffer
            }
        };
        self.water_indices = Some(WaterIndices {
            indices: buffer,
            media,
            near,
        });
        self.upload_surface_mesh(
            device,
            queue,
            vertices,
            &indices[..near as usize],
            grid_size,
            info,
        );
    }

    fn set_surface_subdiv(&mut self, queue: &wgpu::Queue, subdiv: u32) {
        let inv = 1.0 / (subdiv.max(1) as f32);
        if (self.uniforms.fft[3] - inv).abs() > 1e-6 {
            self.uniforms.fft[3] = inv;
            queue.write_buffer(&self.uniform_buffer, 0, bytemuck::bytes_of(&self.uniforms));
        }
    }

    fn upload_surface_mesh(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        base_vertices: &[TerrainVertex],
        near_indices: &[u32],
        grid_size: (u32, u32),
        info: &[[f32; 4]],
    ) {
        if self.low_quality {
            self.set_surface_subdiv(queue, 1);
            self.surface_mesh = None;
            return;
        }
        let (verts, indices, subdiv) =
            build_subdivided_surface_mesh(base_vertices, near_indices, grid_size, info);
        self.set_surface_subdiv(queue, subdiv);
        if subdiv <= 1 || verts.is_empty() || indices.is_empty() {
            self.surface_mesh = None;
            return;
        }
        let v_bytes: &[u8] = bytemuck::cast_slice(&verts);
        let i_bytes: &[u8] = bytemuck::cast_slice(&indices);
        let count = indices.len() as u32;
        match self.surface_mesh.take() {
            Some(mut existing)
                if existing.vertices.size() >= v_bytes.len() as u64
                    && existing.indices.size() >= i_bytes.len() as u64 =>
            {
                queue.write_buffer(&existing.vertices, 0, v_bytes);
                queue.write_buffer(&existing.indices, 0, i_bytes);
                existing.count = count;
                existing.subdiv = subdiv;
                self.surface_mesh = Some(existing);
            }
            _ => {
                use wgpu::util::DeviceExt;
                let v_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("Water Subdivided Surface Vertices"),
                    contents: v_bytes,
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                });
                let i_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("Water Subdivided Surface Indices"),
                    contents: i_bytes,
                    usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
                });
                self.surface_mesh = Some(Box::new(SurfaceMesh {
                    vertices: v_buf,
                    indices: i_buf,
                    count,
                    subdiv,
                }));
            }
        }
    }

    pub fn set_landscape(
        &mut self,
        queue: &wgpu::Queue,
        mesh: &mandrake_tag::MeshTag,
        texels: &crate::landscape::LandscapeTexels,
        rgba: &[u8],
    ) {
        let size = (texels.width, texels.height);
        self.set_map_colors(queue, mesh, rgba, size);
        if let Some(light) = cell_light(mesh, texels) {
            let n = (light.len() / 4).max(1) as f32;
            let mean: Vec<f32> = (0..3)
                .map(|k| {
                    light
                        .iter()
                        .skip(k)
                        .step_by(4)
                        .map(|&v| f32::from(v))
                        .sum::<f32>()
                        / n
                        / 127.5
                })
                .collect();
            tracing::info!(
                "--water enhanced: mean light on the cells from the baked shading {mean:.3?}"
            );
            let (cw, ch) = (usize::from(mesh.cell_width), usize::from(mesh.cell_height));
            let wet =
                |c: usize, r: usize| mesh.cell_at(c, r).is_some_and(|v| v.flags & 0x1800 != 0);
            let (mut under, mut shore) = (([0.0f32; 3], 0.0f32), ([0.0f32; 3], 0.0f32));
            for r in 0..ch {
                for c in 0..cw {
                    let near = (r.saturating_sub(2)..(r + 3).min(ch))
                        .any(|y| (c.saturating_sub(2)..(c + 3).min(cw)).any(|x| wet(x, y)));
                    let slot = if wet(c, r) {
                        &mut under
                    } else if near {
                        &mut shore
                    } else {
                        continue;
                    };
                    for k in 0..3 {
                        slot.0[k] += f32::from(light[(r * cw + c) * 4 + k]) / 127.5;
                    }
                    slot.1 += 1.0;
                }
            }
            let avg = |(sum, n): ([f32; 3], f32)| sum.map(|v| v / n.max(1.0));
            tracing::info!(
                "--water enhanced: baked light under the water {:.3?} ({} cells), on the dry shore within 2 cells {:.3?} ({} cells)",
                avg(under),
                under.1,
                avg(shore),
                shore.1
            );
            write_cell_texture(queue, &self.cell_light, mesh, &light);
        }
        if self.light_direction.is_none() {
            let fit = fit_light(mesh, texels.shade(), size);
            let usable = fit.filter(|f| {
                f.r2 >= self.light_fit_min_r2
                    && f.spread >= FLAT_SHADING_SPREAD
                    && f.direction[1] > 0.0
            });
            let fallback = self
                .light_fallback
                .map(|(elevation, azimuth)| light_from_angles(elevation, azimuth));
            let verdict = match (usable, fallback) {
                (Some(_), _) => "the fitted direction".to_string(),
                (None, Some(d)) => format!(
                    "poor fit or flat shading: the shared direction [{:.3}, {:.3}, {:.3}] (light_fallback)",
                    d[0], d[1], d[2]
                ),
                (None, None) => "poor fit or flat shading, directional highlights off".to_string(),
            };
            match fit {
                Some(f) => {
                    let d = f.direction;
                    let elevation = d[1].clamp(-1.0, 1.0).asin().to_degrees();
                    let azimuth = d[2].atan2(-d[0]).to_degrees();
                    tracing::info!(
                        "--water enhanced: light fitted to the baked shading: render-space direction [{:.3}, {:.3}, {:.3}] (elevation {elevation:.1} deg, map azimuth {azimuth:.1} deg), R2 {:.3}, shading spread {:.1} levels, {} dry cells: {verdict}",
                        d[0],
                        d[1],
                        d[2],
                        f.r2,
                        f.spread,
                        f.cells,
                    );
                }
                None => {
                    tracing::info!("--water enhanced: no light fit (too few dry cells): {verdict}")
                }
            }
            self.fitted_light = usable.map(|f| f.direction);
            match self.fitted_light.or(fallback) {
                Some(d) => self.uniforms.light = [d[0], d[1], d[2], self.specular],
                None => self.uniforms.light[3] = 0.0,
            }
        }
        queue.write_buffer(&self.uniform_buffer, 0, bytemuck::bytes_of(&self.uniforms));
    }

    pub fn set_light_direction(&mut self, queue: &wgpu::Queue, direction: Option<[f32; 3]>) {
        self.light_direction = direction;
        self.sun_aligned_light = direction.is_some();
        self.uniforms.optics[2] = 0.0;
        let resolved = direction.map(normalized).or(self.fitted_light).or_else(|| {
            self.light_fallback
                .map(|(elevation, azimuth)| light_from_angles(elevation, azimuth))
        });
        match resolved {
            Some(d) => self.uniforms.light = [d[0], d[1], d[2], self.specular],
            None => self.uniforms.light[3] = 0.0,
        }
        queue.write_buffer(&self.uniform_buffer, 0, bytemuck::bytes_of(&self.uniforms));
    }

    pub fn requires_rebuild_for(&self, settings: &WaterSettings, cell_size: f32) -> bool {
        let per_cell = settings.meters_per_cell / cell_size.max(1e-4);
        let want_wet = !settings.low_quality && (settings.wet_sand || settings.physical);
        let want_wind = settings.wind_ripples || settings.low_quality;
        let want_fft = !settings.low_quality && settings.wind_ripples;
        let want_ripples = !settings.low_quality && settings.ripples;
        let want_shelter = !settings.low_quality && settings.shelter && settings.wind_ripples;
        let want_ssr = settings.physical
            && !settings.low_quality
            && settings.ssr
            && settings.ssr_strength > 0.0;
        let has_floor_fast = (
            self.floor_fast_texture.width(),
            self.floor_fast_texture.height(),
        ) == (self.floor_texture.width(), self.floor_texture.height());
        let max_wavelength = std::f32::consts::TAU / self.uniforms.fetch[3].max(1e-6);
        settings.low_quality != self.low_quality
            || settings.physical != self.physical
            || want_wet != self.wet_enabled
            || want_wind != self.wind.is_some()
            || want_fft != self.fft.is_some()
            || want_ripples != self.ripples.is_some()
            || want_shelter != self.shelter.is_some()
            || (want_ssr && !has_floor_fast)
            || settings.color_mode != self.color_mode
            || (settings.color_mode == WaterColorMode::Map
                && (settings.color_radius - self.color_radius).abs() > 1e-4)
            || (per_cell - self.uniforms.fetch[2]).abs() > 1e-4
            || (want_fft && (settings.ripple_min_wavelength - self.min_wavelength).abs() > 1e-4)
            || (want_fft && (settings.ripple_max_wavelength - max_wavelength).abs() > 1e-3)
    }

    pub fn update_settings(
        &mut self,
        queue: &wgpu::Queue,
        mesh: &mandrake_tag::MeshTag,
        cell_size: f32,
        settings: &WaterSettings,
    ) -> bool {
        if self.requires_rebuild_for(settings, cell_size) {
            return false;
        }
        let wobble = self.wobble;
        let mut next = build_uniforms(mesh, cell_size, &wobble, settings, self.display_format);
        next.phase[0] = self.uniforms.phase[0];
        next.absorb[3] = self.uniforms.absorb[3];
        next.ripple = self.uniforms.ripple;
        next.fft[1] = self.uniforms.fft[1];
        next.fft[3] = self.uniforms.fft[3];
        next.spectrum = self.uniforms.spectrum;
        next.fetch[1] = self.uniforms.fetch[1];
        next.glint[3] = self.uniforms.glint[3];
        next.gust[2] = self.uniforms.gust[2];
        next.gust[3] = self.uniforms.gust[3];
        next.falloff[3] = self.uniforms.falloff[3];
        next.swell_wave[3] = self.uniforms.swell_wave[3];

        self.ssr_enabled =
            !self.low_quality && settings.physical && settings.ssr && settings.ssr_strength > 0.0;
        if let Some(fft) = self.fft.as_mut() {
            fft.set_choppiness(settings.choppiness);
        }
        if let Some(wind) = self.wind.as_mut() {
            let shore_waves = if settings.shore_waves.is_finite() {
                settings.shore_waves.clamp(0.0, 1.0)
            } else {
                0.0
            };
            wind.set_params(
                settings.meters_per_cell,
                settings.ripple_calm,
                settings.ripple_wind_scale,
            );
            wind.set_calm_directionality(0.68 * (1.0 - shore_waves));
        }
        if let Some(ripples) = self.ripples.as_mut() {
            ripples.set_params(queue, settings.ripple_strength, settings.ripple_damping);
        }

        self.gust_drift.1 = f64::from(settings.gust_speed);
        self.gust_drift.2 = f64::from(settings.gust_scale.max(1e-3));
        self.specular = settings.specular;
        self.light_fit_min_r2 = settings.light_fit_min_r2;
        self.light_fallback = settings.light_fallback;
        self.light_direction = settings.light_direction;
        self.sun_aligned_light = settings.sun_aligned_light;
        let resolved_light = settings
            .light_direction
            .map(normalized)
            .or(self.fitted_light)
            .or_else(|| {
                settings
                    .light_fallback
                    .map(|(elevation, azimuth)| light_from_angles(elevation, azimuth))
            });
        match resolved_light {
            Some(d) => next.light = [d[0], d[1], d[2], settings.specular],
            None => next.light[3] = 0.0,
        }
        self.uniforms = next;
        queue.write_buffer(&self.uniform_buffer, 0, bytemuck::bytes_of(&self.uniforms));
        true
    }

    fn set_map_colors(
        &mut self,
        queue: &wgpu::Queue,
        mesh: &mandrake_tag::MeshTag,
        rgba: &[u8],
        (width, height): (u32, u32),
    ) {
        if self.color_mode != WaterColorMode::Map {
            return;
        }
        let Some(colors) = map_water_colors(
            mesh,
            self.mesh_flags,
            rgba,
            (width, height),
            self.color_radius,
        ) else {
            return;
        };
        write_cell_texture(queue, &self.map_colors, mesh, &colors);
        self.uniforms.absorb[3] = 1.0;
        queue.write_buffer(&self.uniform_buffer, 0, bytemuck::bytes_of(&self.uniforms));
    }

    pub fn lowered_buffer(&self) -> Option<&wgpu::Buffer> {
        self.lowered.as_ref()
    }

    pub fn update_floor(&self, queue: &wgpu::Queue, mesh: &mandrake_tag::MeshTag) {
        let (w, h, floor) = grid_info(mesh, self.mesh_flags);
        self.write_floor(queue, (w, h), &floor);
    }

    fn update_floor_returning(
        &self,
        queue: &wgpu::Queue,
        mesh: &mandrake_tag::MeshTag,
    ) -> (u32, u32, Vec<[f32; 4]>) {
        let (w, h, floor) = grid_info(mesh, self.mesh_flags);
        self.write_floor(queue, (w, h), &floor);
        (w, h, floor)
    }

    fn write_floor(&self, queue: &wgpu::Queue, (w, h): (u32, u32), floor: &[[f32; 4]]) {
        if (w, h) != (self.floor_texture.width(), self.floor_texture.height()) {
            return;
        }
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.floor_texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            bytemuck::cast_slice(floor),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(w * 16),
                rows_per_image: Some(h),
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        if (
            self.floor_fast_texture.width(),
            self.floor_fast_texture.height(),
        ) == (w, h)
        {
            let fast_floor = build_floor_fast(w, h, floor);
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.floor_fast_texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                bytemuck::cast_slice(&fast_floor),
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(w * 8),
                    rows_per_image: Some(h),
                },
                wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
            );
        }
        let (sw, sh) = smooth_floor_dims(w, h);
        let meters_per_cell = self.uniforms.fetch[2] / self.uniforms.grid[2].max(1.0e-4);
        let smooth = build_smooth_floor_texels(w, h, floor, meters_per_cell);
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.smooth_floor_texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            bytemuck::cast_slice(&smooth),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(sw * 8),
                rows_per_image: Some(sh),
            },
            wgpu::Extent3d {
                width: sw,
                height: sh,
                depth_or_array_layers: 1,
            },
        );
    }

    pub fn update(&mut self, queue: &wgpu::Queue, local_time: i32) {
        let phase =
            (local_time.wrapping_mul(i32::from(self.wobble.frequency[2])) as u32 & 0xffff) as f32;
        if self.uniforms.phase[0] != phase {
            self.uniforms.phase[0] = phase;
            queue.write_buffer(&self.uniform_buffer, 0, bytemuck::bytes_of(&self.uniforms));
        }
    }

    pub fn set_wind(&mut self, queue: &wgpu::Queue, seconds: f64, wind: Option<[i32; 3]>) {
        self.set_wind_encoded(None, queue, seconds, wind);
    }

    pub fn set_wind_encoded(
        &mut self,
        encoder: Option<&mut wgpu::CommandEncoder>,
        queue: &wgpu::Queue,
        seconds: f64,
        wind: Option<[i32; 3]>,
    ) {
        if let Some(ripple_wind) = self.wind.as_mut() {
            let (u, windiness, direction) = ripple_wind.update(wind);
            match ripple_wind.take_log() {
                Some((true, line)) => tracing::info!("{line}"),
                Some((false, line)) => tracing::debug!("{line}"),
                None => {}
            }
            let eff_direction =
                step_ripple_direction(&mut self.ripple_dir_state, seconds, direction);
            let u_f32 = u as f32;
            self.uniforms.fetch[1] = u_f32;
            self.uniforms.falloff[3] = ripple_wind.game_wind_blend(wind);
            if !self.swell_direction_locked {
                self.uniforms.swell_wave[3] = direction as f32;
                if wind.is_some() {
                    self.swell_direction_locked = true;
                }
            }
            if let Some(fft) = self.fft.as_mut() {
                match encoder {
                    Some(enc) => {
                        fft.encode_update(Some(enc), queue, seconds, u, windiness, eff_direction)
                    }
                    None => fft.schedule_update(queue, seconds, u, windiness, eff_direction),
                }
                let k_lo = f64::from(self.uniforms.fetch[3]);
                let k_hi = std::f64::consts::TAU / f64::from(self.min_wavelength.max(1e-3));
                let developed = crate::water::fft::developed_peak(u) as f32;
                let saturation = crate::water::fft::saturation(u, k_lo, k_hi) as f32;
                let lowest = crate::water::fft::band(crate::water::fft::CASCADES - 1).1 as f32;
                let k_hi_f32 = k_hi as f32;
                self.uniforms.spectrum = [developed, saturation, lowest, k_hi_f32];
                let lut_key = [u_f32.to_bits(), developed.to_bits(), saturation.to_bits()];
                if self.sub_band_key != Some(lut_key) {
                    self.sub_band_key = Some(lut_key);
                    self.uniforms.fft[1] =
                        sub_band_variance(developed, lowest, k_hi_f32, saturation);
                    if self.shelter.is_some() {
                        let lut =
                            build_sub_band_lut(u_f32, developed, saturation, lowest, k_hi_f32);
                        queue.write_texture(
                            wgpu::TexelCopyTextureInfo {
                                texture: &self.sub_band_lut,
                                mip_level: 0,
                                origin: wgpu::Origin3d::ZERO,
                                aspect: wgpu::TextureAspect::All,
                            },
                            bytemuck::cast_slice(&lut),
                            wgpu::TexelCopyBufferLayout {
                                offset: 0,
                                bytes_per_row: Some((SUB_BAND_LUT_LEN * 2) as u32),
                                rows_per_image: Some(1),
                            },
                            wgpu::Extent3d {
                                width: SUB_BAND_LUT_LEN as u32,
                                height: 1,
                                depth_or_array_layers: 1,
                            },
                        );
                    }
                }
            }
            self.uniforms.glint[3] = (seconds % 3600.0) as f32;
            if let Some(shelter) = self.shelter.as_mut() {
                shelter.update(queue, eff_direction, windiness);
            }
            let (last, speed, scale, offset) = &mut self.gust_drift;
            let dt = last.map_or(0.0, |t| (seconds - t).clamp(0.0, 0.5));
            *last = Some(seconds);
            let step = u * *speed * dt / *scale;
            for (o, d) in offset
                .iter_mut()
                .zip([eff_direction.cos(), eff_direction.sin()])
            {
                *o = (*o - d * step).rem_euclid(4096.0);
            }
            self.uniforms.gust[2] = offset[0] as f32;
            self.uniforms.gust[3] = offset[1] as f32;
            queue.write_buffer(&self.uniform_buffer, 0, bytemuck::bytes_of(&self.uniforms));
        } else {
            let clock = (seconds % 3600.0) as f32;
            if (self.uniforms.glint[3] - clock).abs() > 1.0e-5 {
                self.uniforms.glint[3] = clock;
                queue.write_buffer(&self.uniform_buffer, 0, bytemuck::bytes_of(&self.uniforms));
            }
        }
    }

    pub fn is_physical(&self) -> bool {
        self.physical
    }

    pub fn is_low_quality(&self) -> bool {
        self.low_quality
    }

    pub fn uses_offscreen_layers(&self) -> bool {
        self.physical && !self.low_quality
    }

    pub fn ensure_reflection_layer(&mut self, device: &wgpu::Device, (width, height): (u32, u32)) {
        let Some(layer) = &self.layer else {
            return;
        };
        let mut dirty = false;
        if (layer.width(), layer.height()) != (width.max(1), height.max(1)) {
            let next_layer = reflection_layer_texture(device, self.display_format, (width, height));
            let next_submerged =
                reflection_layer_texture(device, self.display_format, (width, height));
            let next_submerged_height =
                reflection_layer_texture(device, SUBMERGED_HEIGHT_FORMAT, (width, height));
            self.bindings.layer = next_layer.create_view(&wgpu::TextureViewDescriptor::default());
            self.bindings.submerged =
                next_submerged.create_view(&wgpu::TextureViewDescriptor::default());
            self.bindings.submerged_height =
                next_submerged_height.create_view(&wgpu::TextureViewDescriptor::default());
            if let Some(old) = self.layer.replace(next_layer) {
                old.destroy();
            }
            if let Some(old) = self.submerged_texture.replace(next_submerged) {
                old.destroy();
            }
            if let Some(old) = self.submerged_height_texture.replace(next_submerged_height) {
                old.destroy();
            }
            dirty = true;
        }
        if let Some((ssr_view, refl_view)) =
            self.ssr
                .ensure_targets(device, (width, height), self.ssr_enabled)
        {
            self.bindings.ssr_half = ssr_view;
            self.bindings.refl_half = refl_view;
            self.refl_half_bind_groups = self.bindings.refl_half_groups(device);
            dirty = true;
        }
        if dirty {
            self.bind_groups = self.bindings.groups(device);
        }
    }

    pub fn capture_ssr_scene(
        &self,
        device: Option<&wgpu::Device>,
        queue: Option<&wgpu::Queue>,
        encoder: &mut wgpu::CommandEncoder,
        color_texture: Option<&wgpu::Texture>,
        depth_view: &wgpu::TextureView,
    ) {
        if let Some(fft) = &self.fft {
            fft.encode_pending(encoder);
        }
        if !self.uses_offscreen_layers() {
            return;
        }
        self.ssr.capture(
            device,
            queue,
            encoder,
            color_texture,
            depth_view,
            self.ssr_enabled,
        );
        self.encode_refl_half_pass(encoder);
    }

    pub fn reflection_layer(&self) -> Option<&wgpu::TextureView> {
        self.layer.as_ref().map(|_| &self.bindings.layer)
    }

    pub fn submerged_layer(&self) -> Option<(&wgpu::TextureView, &wgpu::TextureView)> {
        self.layer
            .as_ref()
            .map(|_| (&self.bindings.submerged, &self.bindings.submerged_height))
    }

    pub fn flush_waves(&mut self, queue: &wgpu::Queue) {
        if let Some(fft) = self.fft.as_mut() {
            fft.flush(queue);
        }
        if let Some(shelter) = self.shelter.as_mut() {
            shelter.receive(queue, true);
        }
    }

    pub fn step_ripples(
        &mut self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        dt: f32,
        disturbances: &[crate::water::ripples::Disturbance],
    ) {
        if let Some(fft) = &self.fft {
            fft.encode_pending(encoder);
        }
        if let Some(field) = self.ripples.as_mut() {
            field.step(queue, encoder, dt, disturbances);
        }
    }

    pub fn has_ripples(&self) -> bool {
        self.ripples.is_some()
    }

    pub fn lowered_vertex_buffer(&self) -> Option<&wgpu::Buffer> {
        self.lowered.as_ref()
    }
}

fn media_flags_hash(mesh: &mandrake_tag::MeshTag, mesh_flags: u32) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    let mix = |h: &mut u64, v: u64| {
        *h ^= v;
        *h = h.wrapping_mul(0x0000_0100_0000_01b3);
    };
    mix(&mut h, u64::from(mesh.cell_width));
    mix(&mut h, u64::from(mesh.cell_height));
    mix(&mut h, u64::from(mesh_flags));
    for cell in &mesh.cells {
        mix(
            &mut h,
            u64::from(cell.flags & 0x1900) | (u64::from(cell.model_index as u16) << 16),
        );
    }
    h
}

pub(super) fn vertex_near_water(v: &TerrainVertex, (w, h): (u32, u32), info: &[[f32; 4]]) -> bool {
    if w == 0 || h == 0 {
        return false;
    }
    let last_c = (w - 1) as i32;
    let last_r = (h - 1) as i32;
    let gx = (v.uv[0] * last_c as f32 * 2.0).round() * 0.5;
    let gy = (v.uv[1] * last_r as f32 * 2.0).round() * 0.5;
    let c0 = (gx.floor() as i32).clamp(0, last_c) as usize;
    let c1 = (gx.ceil() as i32).clamp(0, last_c) as usize;
    let r0 = (gy.floor() as i32).clamp(0, last_r) as usize;
    let r1 = (gy.ceil() as i32).clamp(0, last_r) as usize;
    let w = w as usize;
    info.get(r0 * w + c0).is_some_and(|p| p[2] > 0.5)
        || info.get(r0 * w + c1).is_some_and(|p| p[2] > 0.5)
        || info.get(r1 * w + c0).is_some_and(|p| p[2] > 0.5)
        || info.get(r1 * w + c1).is_some_and(|p| p[2] > 0.5)
}

pub(super) fn triangle_near_water(
    tri: [u32; 3],
    vertices: &[TerrainVertex],
    grid_size: (u32, u32),
    info: &[[f32; 4]],
) -> bool {
    tri.iter().any(|&i| {
        vertices
            .get(i as usize)
            .is_some_and(|v| vertex_near_water(v, grid_size, info))
    })
}

struct FullGrid {
    indices: wgpu::Buffer,
    media: u32,
    near: u32,
    total: u32,
}

struct WaterIndices {
    indices: wgpu::Buffer,
    media: u32,
    near: u32,
}

pub(super) struct SurfaceMesh {
    pub(super) vertices: wgpu::Buffer,
    pub(super) indices: wgpu::Buffer,
    pub(super) count: u32,
    pub(super) subdiv: u32,
}

fn vertex_surface_flags(v: &TerrainVertex, (w, h): (u32, u32), info: &[[f32; 4]]) -> (bool, bool) {
    if w == 0 || h == 0 {
        return (false, false);
    }
    let last_c = (w - 1) as i32;
    let last_r = (h - 1) as i32;
    let gx = (v.uv[0] * last_c as f32 * 2.0).round() * 0.5;
    let gy = (v.uv[1] * last_r as f32 * 2.0).round() * 0.5;
    let c0 = (gx.floor() as i32).clamp(0, last_c) as usize;
    let c1 = (gx.ceil() as i32).clamp(0, last_c) as usize;
    let r0 = (gy.floor() as i32).clamp(0, last_r) as usize;
    let r1 = (gy.ceil() as i32).clamp(0, last_r) as usize;
    let wu = w as usize;
    let corners = [r0 * wu + c0, r0 * wu + c1, r1 * wu + c0, r1 * wu + c1];
    let has_level = corners
        .iter()
        .all(|&idx| info.get(idx).is_some_and(|p| p[2] > 0.5));
    let is_wet = corners.iter().any(|&idx| {
        info.get(idx)
            .is_some_and(|p| p[2] > 0.5 && (p[3] > 0.5 || p[1] + 0.35 >= p[0]))
    });
    (has_level, is_wet)
}

fn build_subdivided_surface_mesh(
    base_vertices: &[TerrainVertex],
    near_indices: &[u32],
    (w, h): (u32, u32),
    info: &[[f32; 4]],
) -> (Vec<TerrainVertex>, Vec<u32>, u32) {
    if near_indices.len() < 3 || w < 2 || h < 2 {
        return (Vec::new(), Vec::new(), 1);
    }
    let mut wet_tris: Vec<[u32; 3]> = Vec::with_capacity(near_indices.len() / 3);
    for &tri in near_indices.as_chunks::<3>().0 {
        let (Some(va), Some(vb), Some(vc)) = (
            base_vertices.get(tri[0] as usize),
            base_vertices.get(tri[1] as usize),
            base_vertices.get(tri[2] as usize),
        ) else {
            continue;
        };
        let (la, wa) = vertex_surface_flags(va, (w, h), info);
        let (lb, wb) = vertex_surface_flags(vb, (w, h), info);
        let (lc, wc) = vertex_surface_flags(vc, (w, h), info);
        if la && lb && lc && (wa || wb || wc) {
            wet_tris.push(tri);
        }
    }
    let num_tris = wet_tris.len();
    if num_tris == 0 {
        return (Vec::new(), Vec::new(), 1);
    }
    let k: u32 = if num_tris <= 18_000 {
        3
    } else if num_tris <= 65_000 {
        2
    } else {
        return (Vec::new(), Vec::new(), 1);
    };
    let cols_f = (w - 1) as f32;
    let rows_f = (h - 1) as f32;
    let inv_k = 1.0 / (k as f32);
    let est_verts = (num_tris * (k as usize) * (k as usize) / 2).max(16);
    let mut vert_map: std::collections::HashMap<(i32, i32), u32> =
        std::collections::HashMap::with_capacity(est_verts);
    let mut out_verts: Vec<TerrainVertex> = Vec::with_capacity(est_verts);
    let mut out_indices: Vec<u32> = Vec::with_capacity(num_tris * 3 * (k as usize) * (k as usize));

    for [ia, ib, ic] in wet_tris {
        let (va, vb, vc) = (
            base_vertices[ia as usize],
            base_vertices[ib as usize],
            base_vertices[ic as usize],
        );
        let mut local = [0u32; 16];
        for r in 0..=k {
            for c in 0..=(k - r) {
                let w_a = (k - r - c) as f32 * inv_k;
                let w_b = c as f32 * inv_k;
                let w_c = r as f32 * inv_k;
                let uv = [
                    va.uv[0] * w_a + vb.uv[0] * w_b + vc.uv[0] * w_c,
                    va.uv[1] * w_a + vb.uv[1] * w_b + vc.uv[1] * w_c,
                ];
                let key = (
                    (uv[0] * cols_f * 24.0).round() as i32,
                    (uv[1] * rows_f * 24.0).round() as i32,
                );
                let idx = *vert_map.entry(key).or_insert_with(|| {
                    let position = [
                        va.position[0] * w_a + vb.position[0] * w_b + vc.position[0] * w_c,
                        va.position[1] * w_a + vb.position[1] * w_b + vc.position[1] * w_c,
                        va.position[2] * w_a + vb.position[2] * w_b + vc.position[2] * w_c,
                    ];
                    let id = out_verts.len() as u32;
                    out_verts.push(TerrainVertex {
                        position,
                        uv,
                        cell_flags: va.cell_flags,
                    });
                    id
                });
                local[(r * 4 + c) as usize] = idx;
            }
        }
        for r in 0..k {
            for c in 0..(k - r) {
                out_indices.extend_from_slice(&[
                    local[(r * 4 + c) as usize],
                    local[(r * 4 + c + 1) as usize],
                    local[((r + 1) * 4 + c) as usize],
                ]);
            }
        }
        for r in 0..(k - 1) {
            for c in 0..(k - 1 - r) {
                out_indices.extend_from_slice(&[
                    local[(r * 4 + c + 1) as usize],
                    local[((r + 1) * 4 + c + 1) as usize],
                    local[((r + 1) * 4 + c) as usize],
                ]);
            }
        }
    }
    (out_verts, out_indices, k)
}

pub(super) const SUB_BAND_LUT_LEN: usize = 256;

pub(super) fn sub_band_variance(k_p: f32, lowest: f32, k_hi: f32, saturation: f32) -> f32 {
    let to = 4.0 * k_hi;
    if to <= lowest || lowest <= 0.0 {
        return 0.0;
    }
    let d = (to / lowest).ln() / 6.0;
    let mut sum = 0.0f32;
    for i in 0..6 {
        let k = lowest * ((i as f32 + 0.5) * d).exp();
        let x = k_p / k;
        let y = k / k_hi;
        sum += (-x * x - y * y).exp();
    }
    saturation * sum * d
}

pub(super) fn fetch_peak_for_r(r: f32, wind_u: f32, developed: f32) -> f32 {
    const WATER_G: f32 = 9.81;
    let fetch = ((r * (1.0 + FETCH_MAX).log2()).exp2() - 1.0).max(0.05);
    let w_p = 22.0 * (WATER_G * WATER_G / (wind_u.max(0.1) * fetch)).cbrt();
    (w_p * w_p / WATER_G).max(developed)
}

pub(super) fn build_sub_band_lut(
    wind_u: f32,
    developed: f32,
    saturation: f32,
    lowest: f32,
    k_hi: f32,
) -> [u16; SUB_BAND_LUT_LEN] {
    std::array::from_fn(|i| {
        let r = i as f32 / (SUB_BAND_LUT_LEN - 1) as f32;
        let k_p = fetch_peak_for_r(r, wind_u, developed);
        let v = sub_band_variance(k_p, lowest, k_hi, saturation);
        crate::rife46::f32_to_f16(v)
    })
}

pub(super) const SMOOTH_FLOOR_SCALE: u32 = 4;

const CATMULL_WEIGHTS: [[f32; 4]; 4] = [
    [0.0, 1.0, 0.0, 0.0],
    [-0.0703125, 0.8671875, 0.2265625, -0.0234375],
    [-0.0625, 0.5625, 0.5625, -0.0625],
    [-0.0234375, 0.2265625, 0.8671875, -0.0703125],
];

pub(super) fn smooth_floor_dims(w: u32, h: u32) -> (u32, u32) {
    (
        w.saturating_sub(1) * SMOOTH_FLOOR_SCALE + 1,
        h.saturating_sub(1) * SMOOTH_FLOOR_SCALE + 1,
    )
}

pub(super) fn upsample_smooth_floor(w: u32, h: u32, floor: &[[f32; 4]]) -> Vec<u16> {
    let (sw, sh) = smooth_floor_dims(w, h);
    let (w, h, sw, sh) = (w as usize, h as usize, sw as usize, sh as usize);
    if w == 0 || h == 0 || floor.len() < w * h {
        return vec![0; sw * sh];
    }
    let last_c = (w - 1) as isize;
    let last_r = (h - 1) as isize;
    let mut horiz = vec![0.0f32; sw * h];
    for r in 0..h {
        let row_in = &floor[r * w..(r + 1) * w];
        let row_out = &mut horiz[r * sw..(r + 1) * sw];
        for (sx, dst) in row_out.iter_mut().enumerate() {
            let c = (sx / 4) as isize;
            let phase = sx % 4;
            if phase == 0 {
                *dst = row_in[c as usize][0];
            } else {
                let wt = CATMULL_WEIGHTS[phase];
                let s = |i: isize| row_in[i.clamp(0, last_c) as usize][0];
                *dst = wt[0] * s(c - 1) + wt[1] * s(c) + wt[2] * s(c + 1) + wt[3] * s(c + 2);
            }
        }
    }
    let mut out = vec![0u16; sw * sh];
    for sy in 0..sh {
        let r = (sy / 4) as isize;
        let phase = sy % 4;
        let out_row = &mut out[sy * sw..(sy + 1) * sw];
        if phase == 0 {
            let src_row = &horiz[r as usize * sw..(r as usize + 1) * sw];
            for (dst, &v) in out_row.iter_mut().zip(src_row.iter()) {
                *dst = crate::rife46::f32_to_f16(v);
            }
        } else {
            let wt = CATMULL_WEIGHTS[phase];
            let r0 = (r - 1).clamp(0, last_r) as usize * sw;
            let r1 = r.clamp(0, last_r) as usize * sw;
            let r2 = (r + 1).clamp(0, last_r) as usize * sw;
            let r3 = (r + 2).clamp(0, last_r) as usize * sw;
            for sx in 0..sw {
                let v = wt[0] * horiz[r0 + sx]
                    + wt[1] * horiz[r1 + sx]
                    + wt[2] * horiz[r2 + sx]
                    + wt[3] * horiz[r3 + sx];
                out_row[sx] = crate::rife46::f32_to_f16(v);
            }
        }
    }
    out
}

pub(super) fn build_smooth_floor_texels(
    w: u32,
    h: u32,
    floor: &[[f32; 4]],
    meters_per_cell: f32,
) -> Vec<[u16; 4]> {
    let (sw, sh) = smooth_floor_dims(w, h);
    let (wu, hu, swu, shu) = (w as usize, h as usize, sw as usize, sh as usize);
    let catmull = upsample_smooth_floor(w, h, floor);
    if wu < 2 || hu < 2 || floor.len() < wu * hu {
        return catmull.into_iter().map(|r| [r, 0, 0, 0]).collect();
    }
    let shore = shore_wave_field(floor, (wu, hu), meters_per_cell);
    let mut out = vec![[0u16; 4]; swu * shu];
    for sy in 0..shu {
        let r0 = (sy / 4).min(hu - 1);
        let r1 = (r0 + 1).min(hu - 1);
        let fy = (sy % 4) as f32 * 0.25;
        let row0 = &shore[r0 * wu..(r0 + 1) * wu];
        let row1 = &shore[r1 * wu..(r1 + 1) * wu];
        let cat_row = &catmull[sy * swu..(sy + 1) * swu];
        let dst_row = &mut out[sy * swu..(sy + 1) * swu];
        for sx in 0..swu {
            let c0 = (sx / 4).min(wu - 1);
            let c1 = (c0 + 1).min(wu - 1);
            let fx = (sx % 4) as f32 * 0.25;
            let s00 = row0[c0];
            let s10 = row0[c1];
            let s01 = row1[c0];
            let s11 = row1[c1];
            let bilerp = |k: usize| {
                let top = s00[k] + (s10[k] - s00[k]) * fx;
                let bot = s01[k] + (s11[k] - s01[k]) * fx;
                top + (bot - top) * fy
            };
            dst_row[sx] = [
                cat_row[sx],
                crate::rife46::f32_to_f16(bilerp(0)),
                crate::rife46::f32_to_f16(bilerp(1)),
                crate::rife46::f32_to_f16(bilerp(2)),
            ];
        }
    }
    out
}

pub(super) const FLOOR_FAST_NEG_INF: f32 = -1.0e4;
pub(super) const FLOOR_FAST_DRY_RADIUS: usize = 42;

fn sliding_window_max_1d(
    src: &[f32],
    dst: &mut [f32],
    radius: usize,
    prefix: &mut [f32],
    suffix: &mut [f32],
) {
    let n = src.len();
    if n == 0 {
        return;
    }
    let block = 2 * radius + 1;
    for i in 0..n {
        prefix[i] = if i % block == 0 {
            src[i]
        } else {
            prefix[i - 1].max(src[i])
        };
    }
    for i in (0..n).rev() {
        suffix[i] = if i + 1 == n || (i + 1) % block == 0 {
            src[i]
        } else {
            suffix[i + 1].max(src[i])
        };
    }
    for (i, out) in dst.iter_mut().enumerate() {
        let lo = i.saturating_sub(radius);
        let hi = (i + radius).min(n - 1);
        *out = if lo / block < hi / block {
            suffix[lo].max(prefix[hi])
        } else if lo % block == 0 {
            prefix[hi]
        } else {
            suffix[lo]
        };
    }
}

pub(super) fn build_floor_fast(w: u32, h: u32, floor: &[[f32; 4]]) -> Vec<[u16; 4]> {
    let (wu, hu) = (w as usize, h as usize);
    let total = wu * hu;
    if wu == 0 || hu == 0 || floor.len() < total {
        return vec![[0; 4]; total.max(1)];
    }
    let dry_y: Vec<f32> = floor[..total]
        .iter()
        .map(|info| {
            if info[2] <= 0.5 || info[0] > info[1] + 0.01 {
                info[0]
            } else {
                FLOOR_FAST_NEG_INF
            }
        })
        .collect();
    let max_dim = wu.max(hu);
    let mut prefix = vec![0.0f32; max_dim];
    let mut suffix = vec![0.0f32; max_dim];
    let mut horiz = vec![FLOOR_FAST_NEG_INF; total];
    for r in 0..hu {
        sliding_window_max_1d(
            &dry_y[r * wu..(r + 1) * wu],
            &mut horiz[r * wu..(r + 1) * wu],
            FLOOR_FAST_DRY_RADIUS,
            &mut prefix[..wu],
            &mut suffix[..wu],
        );
    }
    let mut col_in = vec![0.0f32; hu];
    let mut col_out = vec![0.0f32; hu];
    let mut local_max_dry = vec![FLOOR_FAST_NEG_INF; total];
    for c in 0..wu {
        for r in 0..hu {
            col_in[r] = horiz[r * wu + c];
        }
        sliding_window_max_1d(
            &col_in,
            &mut col_out,
            FLOOR_FAST_DRY_RADIUS,
            &mut prefix[..hu],
            &mut suffix[..hu],
        );
        for r in 0..hu {
            local_max_dry[r * wu + c] = col_out[r];
        }
    }
    floor[..total]
        .iter()
        .zip(&local_max_dry)
        .map(|(info, &max_dry)| {
            let wet_level = if info[2] > 0.5 {
                info[1]
            } else {
                FLOOR_FAST_NEG_INF
            };
            [
                crate::rife46::f32_to_f16(info[0]),
                crate::rife46::f32_to_f16(wet_level),
                crate::rife46::f32_to_f16(max_dry),
                0,
            ]
        })
        .collect()
}

pub(super) fn step_ripple_direction(
    state: &mut Option<(f64, f64)>,
    seconds: f64,
    direction: f64,
) -> f64 {
    match *state {
        Some((last_s, cur_dir)) if seconds - last_s > 0.0 && seconds - last_s <= 5.0 => {
            let dt = (seconds - last_s).clamp(0.0, 0.5);
            let delta = (direction - cur_dir + std::f64::consts::PI)
                .rem_euclid(std::f64::consts::TAU)
                - std::f64::consts::PI;
            let alpha = 1.0 - (-dt / 12.0).exp();
            let max_step = 0.14 * dt;
            let next_dir =
                (cur_dir + (delta * alpha).clamp(-max_step, max_step) + std::f64::consts::PI)
                    .rem_euclid(std::f64::consts::TAU)
                    - std::f64::consts::PI;
            *state = Some((seconds, next_dir));
            next_dir
        }
        _ => {
            *state = Some((seconds, direction));
            direction
        }
    }
}
