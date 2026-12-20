use bytemuck::{Pod, Zeroable};
use mandrake_render::pipeline::RenderPipelineConfig;
use mandrake_render::{FOG_WGSL, SCENE_UNIFORMS_WGSL, scene_constants};
use mandrake_tag::mesh::MeshTag;

use crate::util::{DynamicVertexBuffer, push_terrain_decal_quads, upload_rgba_texture_array};

pub const SEST_LAYER_CAPTAIN_RING: u32 = 0;
pub const SEST_LAYER_UNIT_RING: u32 = 1;
pub const SEST_LAYER_GLOW_RING: u32 = 2;
pub const SEST_LAYER_CAPTAIN_MANA_RING: u32 = 3;
pub const SEST_LAYER_UNIT_MANA_RING: u32 = 4;
pub const SEST_LAYER_VITALITY_FILL: u32 = 5;
pub const SEST_LAYER_VITALITY_OUTER: u32 = 6;

const GLOW_RING_RADIUS_PAD_CELLS: f32 = 0.01;
const GLOW_RING_HEIGHT_BIAS: f32 = 2.0 / 512.0;
const SELECTION_RING_HEIGHT_BIAS: f32 = 3.0 / 512.0;
const MAX_SELECTION_RADIUS_CELLS: f32 = 64.0;
const SOCKET_OFFSET_RIGHT: f32 = 0.65;
const SOCKET_OFFSET_DOWN: f32 = 0.367;
const MANA_SOCKET_ANGLE_DELTA_RAD: f32 = (25600.0 / 65536.0) * std::f32::consts::TAU;
const MANA_COLUMN_RGB: [f32; 3] = [0.3, 0.1, 1.0];
const ANIM_TICK_RATE_HZ: f32 = 30.0;
const CYLINDER_SEGMENTS: usize = 10;
const CYLINDER_UNIT_CIRCLE: [(f32, f32); CYLINDER_SEGMENTS + 1] = [
    (1.0, 0.0),
    (0.809_017, 0.587_785_24),
    (0.309_017, 0.951_056_54),
    (-0.309_017, 0.951_056_54),
    (-0.809_017, 0.587_785_24),
    (-1.0, 0.0),
    (-0.809_017, -0.587_785_24),
    (-0.309_017, -0.951_056_54),
    (0.309_017, -0.951_056_54),
    (0.809_017, -0.587_785_24),
    (1.0, 0.0),
];
const WATER_CELL_FLAGS: u16 = 0x1800;

#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Pod, Zeroable)]
pub struct M3SelectionVertex {
    pub position: [f32; 3],
    pub uv: [f32; 2],
    pub color: [f32; 4],
    pub layer: u32,
}

impl M3SelectionVertex {
    pub fn desc() -> wgpu::VertexBufferLayout<'static> {
        wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Self>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &[
                wgpu::VertexAttribute {
                    offset: 0,
                    shader_location: 0,
                    format: wgpu::VertexFormat::Float32x3,
                },
                wgpu::VertexAttribute {
                    offset: 12,
                    shader_location: 1,
                    format: wgpu::VertexFormat::Float32x2,
                },
                wgpu::VertexAttribute {
                    offset: 20,
                    shader_location: 2,
                    format: wgpu::VertexFormat::Float32x4,
                },
                wgpu::VertexAttribute {
                    offset: 36,
                    shader_location: 3,
                    format: wgpu::VertexFormat::Uint32,
                },
            ],
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum M3SelectionTeamKind {
    ControllableAlly,
    UncontrollableAlly,
    Enemy,
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub struct M3SelectionUnitDraw {
    pub cell_xy: [f32; 2],
    pub radius_cells: f32,
    pub height_cells: f32,
    pub team_kind: M3SelectionTeamKind,
    pub selected: bool,
    pub hovered: bool,
    pub show_status_bars: bool,
    pub submerged: bool,
    pub health_fraction: Option<f32>,
    pub mana_fraction: Option<f32>,
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub struct M3SelectionAnimState {
    pub glow_angle: f32,
    pub scroll_v: f32,
    pub pulse: f32,
    elapsed_ticks: f32,
}

impl Default for M3SelectionAnimState {
    fn default() -> Self {
        Self::at_ticks(0.0)
    }
}

impl M3SelectionAnimState {
    pub fn at_tick(tick: u32) -> Self {
        Self::at_ticks(tick as f32)
    }

    pub fn at_ticks(ticks: f32) -> Self {
        let t = ticks.max(0.0);
        let glow_angle = (-0.3 * t).rem_euclid(std::f32::consts::TAU);
        let scroll_v = (0.005 * t).rem_euclid(1.0);
        let span = 0.7f32;
        let phase = (0.055 * t).rem_euclid(span * 2.0);
        let tri = if phase <= span {
            phase
        } else {
            span * 2.0 - phase
        };
        let pulse = -0.2 + tri;
        Self {
            glow_angle,
            scroll_v,
            pulse,
            elapsed_ticks: t,
        }
    }

    pub fn at_elapsed_secs(elapsed_secs: f32) -> Self {
        Self::at_ticks(elapsed_secs.max(0.0) * ANIM_TICK_RATE_HZ)
    }

    pub fn advance(&mut self, dt_secs: f32) {
        if dt_secs > 0.0 && dt_secs.is_finite() {
            *self = Self::at_ticks(self.elapsed_ticks + dt_secs * ANIM_TICK_RATE_HZ);
        }
    }
}

fn cell_surface_height(mesh: &MeshTag, col: i32, row: i32) -> f32 {
    let cx = (col.max(0) as usize).min(mesh.cell_width as usize - 1);
    let cy = (row.max(0) as usize).min(mesh.cell_height as usize - 1);
    mesh.cell_at(cx, cy).map_or(0.0, |c| {
        let mut h = i32::from(c.physical_height);
        if (c.flags & WATER_CELL_FLAGS) != 0 && i32::from(c.media_height) > h {
            h = i32::from(c.media_height);
        }
        h as f32 / 512.0
    })
}

fn sample_surface_height(mesh: &MeshTag, col: f32, row: f32, include_water: bool) -> f32 {
    let max_c = (i32::from(mesh.cell_width) - 1).max(0);
    let max_r = (i32::from(mesh.cell_height) - 1).max(0);
    let c0 = (col.floor() as i32).clamp(0, max_c);
    let r0 = (row.floor() as i32).clamp(0, max_r);
    let c1 = (c0 + 1).min(max_c);
    let r1 = (r0 + 1).min(max_r);
    let fc = (col - c0 as f32).clamp(0.0, 1.0);
    let fr = (row - r0 as f32).clamp(0.0, 1.0);
    let height_at = |c: i32, r: i32| -> f32 {
        mesh.cell_at(c as usize, r as usize).map_or(0.0, |cell| {
            let mut h = i32::from(cell.physical_height);
            if include_water
                && (cell.flags & WATER_CELL_FLAGS) != 0
                && i32::from(cell.media_height) > h
            {
                h = i32::from(cell.media_height);
            }
            h as f32 / 512.0
        })
    };
    let h00 = height_at(c0, r0);
    let h10 = height_at(c1, r0);
    let h01 = height_at(c0, r1);
    let h11 = height_at(c1, r1);
    let h0 = h00 + (h10 - h00) * fc;
    let h1 = h01 + (h11 - h01) * fc;
    h0 + (h1 - h0) * fr
}

fn camera_ring_axes(camera_yaw: f32) -> ([f32; 2], [f32; 2]) {
    let (sin_y, cos_y) = camera_yaw.sin_cos();
    let u_axis = [-cos_y, -sin_y];
    let v_axis = [-sin_y, cos_y];
    (u_axis, v_axis)
}

#[allow(clippy::too_many_arguments)]
fn push_rotated_terrain_decal(
    vertices: &mut Vec<M3SelectionVertex>,
    mesh: &MeshTag,
    center_col: f32,
    center_row: f32,
    radius_cells: f32,
    u_axis: [f32; 2],
    v_axis: [f32; 2],
    height_bias: f32,
    color: [f32; 4],
    layer: u32,
) {
    if !center_col.is_finite()
        || !center_row.is_finite()
        || !radius_cells.is_finite()
        || !color[3].is_finite()
        || radius_cells <= 0.0
        || color[3] <= 1.0 / 256.0
    {
        return;
    }
    let radius_cells = radius_cells.min(MAX_SELECTION_RADIUS_CELLS);
    let cols = i32::from(mesh.cell_width);
    let rows = i32::from(mesh.cell_height);
    if cols < 2 || rows < 2 {
        return;
    }
    let half_w = cols as f32 * 0.5;
    let half_d = rows as f32 * 0.5;
    let extent = radius_cells * std::f32::consts::SQRT_2;
    let col0 = ((center_col - extent).floor() as i32).clamp(0, cols - 1);
    let col1 = ((center_col + extent).ceil() as i32).clamp(0, cols - 1);
    let row0 = ((center_row - extent).floor() as i32).clamp(0, rows - 1);
    let row1 = ((center_row + extent).ceil() as i32).clamp(0, rows - 1);
    if col0 >= col1 || row0 >= row1 {
        return;
    }

    let inv_span = 1.0 / (2.0 * radius_cells);
    push_terrain_decal_quads(vertices, col0, col1, row0, row1, |col, row| {
        let dx = col as f32 - center_col;
        let dy = row as f32 - center_row;
        let u = 0.5 + (dx * u_axis[0] + dy * u_axis[1]) * inv_span;
        let v = 0.5 + (dx * v_axis[0] + dy * v_axis[1]) * inv_span;
        let y = cell_surface_height(mesh, col, row) + height_bias;
        let world_x = half_w - col as f32;
        let world_z = row as f32 - half_d;
        M3SelectionVertex {
            position: [world_x, y, world_z],
            uv: [u, v],
            color,
            layer,
        }
    });
}

pub fn build_selection_ring_vertices(
    mesh: &MeshTag,
    units: &[M3SelectionUnitDraw],
    camera_yaw: f32,
    anim: M3SelectionAnimState,
    layer_count: u32,
) -> Vec<M3SelectionVertex> {
    let mut vertices = Vec::with_capacity(units.len().saturating_mul(96));
    build_selection_ring_vertices_into(mesh, units, camera_yaw, anim, layer_count, &mut vertices);
    vertices
}

fn build_selection_ring_vertices_into(
    mesh: &MeshTag,
    units: &[M3SelectionUnitDraw],
    camera_yaw: f32,
    anim: M3SelectionAnimState,
    layer_count: u32,
    vertices: &mut Vec<M3SelectionVertex>,
) {
    vertices.clear();
    if units.is_empty()
        || layer_count == 0
        || mesh.cell_width < 2
        || mesh.cell_height < 2
        || !camera_yaw.is_finite()
    {
        return;
    }
    let (cam_u, cam_v) = camera_ring_axes(camera_yaw);
    let (glow_sin, glow_cos) = anim.glow_angle.sin_cos();
    let glow_u = [glow_cos, glow_sin];
    let glow_v = [-glow_sin, glow_cos];
    let max_layer = layer_count - 1;

    for unit in units {
        if !unit.selected && !unit.hovered {
            continue;
        }
        if !unit.cell_xy[0].is_finite()
            || !unit.cell_xy[1].is_finite()
            || !unit.radius_cells.is_finite()
            || unit.radius_cells <= 0.0
        {
            continue;
        }
        let alpha_mult: f32 = if unit.selected { 1.0 } else { 0.33 };
        let radius = unit.radius_cells.min(MAX_SELECTION_RADIUS_CELLS);

        let glow_rgb = match unit.team_kind {
            M3SelectionTeamKind::ControllableAlly => [0.0, 1.0, 0.0],
            M3SelectionTeamKind::UncontrollableAlly => [0.0, 0.0, 1.0],
            M3SelectionTeamKind::Enemy => [1.0, 0.0, 0.0],
        };
        let glow_color = [
            glow_rgb[0],
            glow_rgb[1],
            glow_rgb[2],
            (alpha_mult * (128.0 / 255.0)).clamp(0.0, 1.0),
        ];
        push_rotated_terrain_decal(
            vertices,
            mesh,
            unit.cell_xy[0],
            unit.cell_xy[1],
            radius + GLOW_RING_RADIUS_PAD_CELLS,
            glow_u,
            glow_v,
            GLOW_RING_HEIGHT_BIAS,
            glow_color,
            SEST_LAYER_GLOW_RING.min(max_layer),
        );

        let ring_layer = if unit.mana_fraction.is_some() {
            SEST_LAYER_UNIT_MANA_RING
        } else {
            SEST_LAYER_UNIT_RING
        }
        .min(max_layer);
        let ring_color = match unit.team_kind {
            M3SelectionTeamKind::Enemy => [
                1.0,
                0.0,
                0.0,
                (alpha_mult * (204.0 / 255.0)).clamp(0.0, 1.0),
            ],
            M3SelectionTeamKind::UncontrollableAlly => [
                0.0,
                0.0,
                1.0,
                (alpha_mult * (128.0 / 255.0)).clamp(0.0, 1.0),
            ],
            M3SelectionTeamKind::ControllableAlly => {
                let alpha = if unit.selected {
                    ((anim.pulse * 255.0 + 128.0) * alpha_mult / 255.0).clamp(0.0, 1.0)
                } else {
                    (alpha_mult * (128.0 / 255.0)).clamp(0.0, 1.0)
                };
                [1.0, 1.0, 0.0, alpha]
            }
        };
        push_rotated_terrain_decal(
            vertices,
            mesh,
            unit.cell_xy[0],
            unit.cell_xy[1],
            radius,
            cam_u,
            cam_v,
            SELECTION_RING_HEIGHT_BIAS,
            ring_color,
            ring_layer,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn push_vertical_cylinder(
    vertices: &mut Vec<M3SelectionVertex>,
    center_world_x: f32,
    center_world_z: f32,
    cyl_radius: f32,
    y_bottom: f32,
    y_top: f32,
    u_offset: f32,
    v_bottom: f32,
    v_top: f32,
    color: [f32; 4],
    layer: u32,
) {
    if !y_bottom.is_finite()
        || !y_top.is_finite()
        || !cyl_radius.is_finite()
        || !color[3].is_finite()
        || y_top <= y_bottom
        || cyl_radius <= 0.0
        || color[3] <= 1.0 / 256.0
    {
        return;
    }
    let seg_f = CYLINDER_SEGMENTS as f32;
    for i in 0..CYLINDER_SEGMENTS {
        let (c0, s0) = CYLINDER_UNIT_CIRCLE[i];
        let (c1, s1) = CYLINDER_UNIT_CIRCLE[i + 1];
        let x0 = center_world_x + c0 * cyl_radius;
        let z0 = center_world_z + s0 * cyl_radius;
        let x1 = center_world_x + c1 * cyl_radius;
        let z1 = center_world_z + s1 * cyl_radius;
        let u0 = i as f32 / seg_f + u_offset;
        let u1 = (i + 1) as f32 / seg_f + u_offset;

        let vb0 = M3SelectionVertex {
            position: [x0, y_bottom, z0],
            uv: [u0, v_bottom],
            color,
            layer,
        };
        let vb1 = M3SelectionVertex {
            position: [x1, y_bottom, z1],
            uv: [u1, v_bottom],
            color,
            layer,
        };
        let vt1 = M3SelectionVertex {
            position: [x1, y_top, z1],
            uv: [u1, v_top],
            color,
            layer,
        };
        let vt0 = M3SelectionVertex {
            position: [x0, y_top, z0],
            uv: [u0, v_top],
            color,
            layer,
        };
        vertices.extend_from_slice(&[vb0, vb1, vt1, vb0, vt1, vt0]);
    }
}

fn mana_socket_offset() -> (f32, f32) {
    let (sin_d, cos_d) = MANA_SOCKET_ANGLE_DELTA_RAD.sin_cos();
    let u = SOCKET_OFFSET_RIGHT * cos_d - SOCKET_OFFSET_DOWN * sin_d;
    let v = SOCKET_OFFSET_RIGHT * sin_d + SOCKET_OFFSET_DOWN * cos_d;
    (u, v)
}

#[allow(clippy::too_many_arguments)]
fn push_column_pair(
    vertices: &mut Vec<M3SelectionVertex>,
    mesh: &MeshTag,
    half_w: f32,
    half_d: f32,
    socket_col: f32,
    socket_row: f32,
    cyl_r: f32,
    total_h: f32,
    submerged: bool,
    fraction: f32,
    fill_color: [f32; 4],
    outer_color: [f32; 4],
    anim: M3SelectionAnimState,
) {
    let world_x = half_w - socket_col;
    let world_z = socket_row - half_d;
    let base_y =
        sample_surface_height(mesh, socket_col, socket_row, submerged) + SELECTION_RING_HEIGHT_BIAS;
    let f = fraction.clamp(0.0, 1.0);
    if f > 0.0 {
        let v_top = (1.0 - 0.5 * f).clamp(0.5, 1.0);
        push_vertical_cylinder(
            vertices,
            world_x,
            world_z,
            cyl_r,
            base_y,
            base_y + total_h * f,
            anim.scroll_v,
            0.0,
            v_top,
            fill_color,
            SEST_LAYER_VITALITY_FILL,
        );
    }
    push_vertical_cylinder(
        vertices,
        world_x,
        world_z,
        cyl_r,
        base_y,
        base_y + total_h,
        0.0,
        anim.scroll_v,
        1.0 + anim.scroll_v,
        outer_color,
        SEST_LAYER_VITALITY_OUTER,
    );
}

pub fn build_vitality_column_vertices(
    mesh: &MeshTag,
    units: &[M3SelectionUnitDraw],
    camera_yaw: f32,
    anim: M3SelectionAnimState,
    layer_count: u32,
) -> Vec<M3SelectionVertex> {
    let mut vertices = Vec::with_capacity(units.len().saturating_mul(CYLINDER_SEGMENTS * 12));
    build_vitality_column_vertices_into(mesh, units, camera_yaw, anim, layer_count, &mut vertices);
    vertices
}

fn build_vitality_column_vertices_into(
    mesh: &MeshTag,
    units: &[M3SelectionUnitDraw],
    camera_yaw: f32,
    anim: M3SelectionAnimState,
    layer_count: u32,
    vertices: &mut Vec<M3SelectionVertex>,
) {
    vertices.clear();
    if units.is_empty()
        || layer_count <= SEST_LAYER_VITALITY_OUTER
        || mesh.cell_width < 2
        || mesh.cell_height < 2
        || !camera_yaw.is_finite()
    {
        return;
    }
    let half_w = f32::from(mesh.cell_width) * 0.5;
    let half_d = f32::from(mesh.cell_height) * 0.5;
    let (cam_u, cam_v) = camera_ring_axes(camera_yaw);
    let (mana_u, mana_v) = mana_socket_offset();

    for unit in units {
        if !unit.selected && !unit.hovered && !unit.show_status_bars {
            continue;
        }
        if !unit.cell_xy[0].is_finite()
            || !unit.cell_xy[1].is_finite()
            || !unit.radius_cells.is_finite()
            || !unit.height_cells.is_finite()
            || unit.radius_cells <= 0.0
            || unit.height_cells <= 0.0
        {
            continue;
        }
        let Some(health_fraction) = unit.health_fraction.filter(|v| v.is_finite()) else {
            continue;
        };
        let alpha_mult: f32 = if unit.selected || unit.show_status_bars {
            1.0
        } else {
            0.33
        };
        let radius = unit.radius_cells.min(MAX_SELECTION_RADIUS_CELLS);
        let cyl_r = (radius * 512.0).trunc() * 0.002_967_359 * 0.09 * 0.95;
        let total_h = unit.height_cells.min(MAX_SELECTION_RADIUS_CELLS * 2.0);

        let vit_col = unit.cell_xy[0]
            + (SOCKET_OFFSET_RIGHT * cam_u[0] + SOCKET_OFFSET_DOWN * cam_v[0]) * radius;
        let vit_row = unit.cell_xy[1]
            + (SOCKET_OFFSET_RIGHT * cam_u[1] + SOCKET_OFFSET_DOWN * cam_v[1]) * radius;
        let f = health_fraction.clamp(0.0, 1.0);
        let r_col = ((1.0 - f) * 1.25).clamp(0.0, 1.0);
        let vit_fill_color = [
            r_col,
            f,
            0.0,
            ((0.5 * r_col + 0.6) * alpha_mult).clamp(0.0, 1.0),
        ];
        let vit_outer_color = [r_col, f, (0.4 - r_col).clamp(0.0, 1.0), alpha_mult];
        push_column_pair(
            vertices,
            mesh,
            half_w,
            half_d,
            vit_col,
            vit_row,
            cyl_r,
            total_h,
            unit.submerged,
            f,
            vit_fill_color,
            vit_outer_color,
            anim,
        );

        if let Some(mana_fraction) = unit.mana_fraction
            && mana_fraction.is_finite()
        {
            let mana_col = unit.cell_xy[0] + (mana_u * cam_u[0] + mana_v * cam_v[0]) * radius;
            let mana_row = unit.cell_xy[1] + (mana_u * cam_u[1] + mana_v * cam_v[1]) * radius;
            let mana_color = [
                MANA_COLUMN_RGB[0],
                MANA_COLUMN_RGB[1],
                MANA_COLUMN_RGB[2],
                alpha_mult,
            ];
            push_column_pair(
                vertices,
                mesh,
                half_w,
                half_d,
                mana_col,
                mana_row,
                cyl_r,
                total_h,
                unit.submerged,
                mana_fraction,
                mana_color,
                mana_color,
                anim,
            );
        }
    }
}

pub struct M3SelectionRenderer {
    ring_pipeline: wgpu::RenderPipeline,
    column_pipeline: wgpu::RenderPipeline,
    texture_bind_group: wgpu::BindGroup,
    layer_count: u32,
    ring_vb: DynamicVertexBuffer<M3SelectionVertex>,
    column_vb: DynamicVertexBuffer<M3SelectionVertex>,
}

impl M3SelectionRenderer {
    pub fn shader_src() -> String {
        format!(
            "{}{}{}",
            SCENE_UNIFORMS_WGSL,
            include_str!("../shaders/m3_selection.wgsl"),
            FOG_WGSL
        )
    }

    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        scene_bind_group_layout: &wgpu::BindGroupLayout,
        config: &RenderPipelineConfig,
        layers: &[(u32, u32, Vec<u8>)],
    ) -> Option<Self> {
        let (texture, layer_count) =
            upload_rgba_texture_array(device, queue, "M3 Selection Texture Array", layers)?;

        let view = texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        let clamp_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("M3 Selection Clamp Sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let repeat_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("M3 Selection Repeat Sampler"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        let texture_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("M3 Selection Texture Bind Group Layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2Array,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                ],
            });

        let texture_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("M3 Selection Texture Bind Group"),
            layout: &texture_bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&clamp_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&repeat_sampler),
                },
            ],
        });

        let shader_src = Self::shader_src();
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("M3 Selection Shader"),
            source: wgpu::ShaderSource::Wgsl(shader_src.into()),
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("M3 Selection Pipeline Layout"),
            bind_group_layouts: &[
                Some(scene_bind_group_layout),
                Some(&texture_bind_group_layout),
            ],
            immediate_size: 0,
        });

        let constants = scene_constants(config.target_format);
        let make_pipeline = |label: &str, fs_entry: &str, depth_bias: wgpu::DepthBiasState| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_main"),
                    buffers: &[Some(M3SelectionVertex::desc())],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(fs_entry),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: config.target_format,
                        blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: wgpu::PipelineCompilationOptions {
                        constants,
                        ..Default::default()
                    },
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    strip_index_format: None,
                    front_face: wgpu::FrontFace::Ccw,
                    cull_mode: None,
                    unclipped_depth: false,
                    polygon_mode: wgpu::PolygonMode::Fill,
                    conservative: false,
                },
                depth_stencil: config.depth_format.map(|format| wgpu::DepthStencilState {
                    format,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(wgpu::CompareFunction::LessEqual),
                    stencil: wgpu::StencilState::default(),
                    bias: depth_bias,
                }),
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };

        let ring_pipeline = make_pipeline(
            "M3 Selection Ring Pipeline",
            "fs_ring",
            wgpu::DepthBiasState {
                constant: -2,
                slope_scale: -1.0,
                clamp: 0.0,
            },
        );
        let column_pipeline = make_pipeline(
            "M3 Selection Column Pipeline",
            "fs_column",
            wgpu::DepthBiasState::default(),
        );

        Some(Self {
            ring_pipeline,
            column_pipeline,
            texture_bind_group,
            layer_count,
            ring_vb: DynamicVertexBuffer::new(),
            column_vb: DynamicVertexBuffer::new(),
        })
    }

    pub fn update(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        mesh: &MeshTag,
        units: &[M3SelectionUnitDraw],
        camera_yaw: f32,
        anim: M3SelectionAnimState,
    ) {
        build_selection_ring_vertices_into(
            mesh,
            units,
            camera_yaw,
            anim,
            self.layer_count,
            &mut self.ring_vb.scratch,
        );
        self.ring_vb
            .upload_scratch(device, queue, "M3 Selection Ring Vertex Buffer", 128);
        build_vitality_column_vertices_into(
            mesh,
            units,
            camera_yaw,
            anim,
            self.layer_count,
            &mut self.column_vb.scratch,
        );
        self.column_vb
            .upload_scratch(device, queue, "M3 Selection Column Vertex Buffer", 128);
    }

    pub fn has_vertices(&self) -> bool {
        self.ring_vb.count > 0 || self.column_vb.count > 0
    }

    pub fn draw<'a>(
        &'a self,
        render_pass: &mut wgpu::RenderPass<'a>,
        scene_bind_group: &'a wgpu::BindGroup,
    ) {
        if self.ring_vb.count > 0
            && let Some(buf) = &self.ring_vb.buffer
        {
            render_pass.set_pipeline(&self.ring_pipeline);
            render_pass.set_bind_group(0, scene_bind_group, &[]);
            render_pass.set_bind_group(1, &self.texture_bind_group, &[]);
            render_pass.set_vertex_buffer(0, buf.slice(..));
            render_pass.draw(0..self.ring_vb.count, 0..1);
        }
        if self.column_vb.count > 0
            && let Some(buf) = &self.column_vb.buffer
        {
            render_pass.set_pipeline(&self.column_pipeline);
            render_pass.set_bind_group(0, scene_bind_group, &[]);
            render_pass.set_bind_group(1, &self.texture_bind_group, &[]);
            render_pass.set_vertex_buffer(0, buf.slice(..));
            render_pass.draw(0..self.column_vb.count, 0..1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mandrake_tag::mesh::Myth2Cell;

    fn flat_mesh(cols: u16, rows: u16, height: i16) -> MeshTag {
        let mut raw = vec![0u8; mandrake_tag::m3::M3MeshTag::HEADER_SIZE + 1024 * 32];
        raw[0x08..0x0a].copy_from_slice(&1u16.to_be_bytes());
        raw[0x0a..0x0c].copy_from_slice(&1u16.to_be_bytes());
        raw[0x18..0x1c]
            .copy_from_slice(&(mandrake_tag::m3::M3MeshTag::HEADER_SIZE as u32).to_be_bytes());
        raw[0x1c..0x20].copy_from_slice(&((1024 * 32) as u32).to_be_bytes());
        let mut mesh = mandrake_tag::m3::M3MeshTag::from_bytes(&raw)
            .expect("valid minimal M3 mesh")
            .mesh;
        mesh.cell_width = cols;
        mesh.cell_height = rows;
        let cell = Myth2Cell {
            physical_height: height,
            ..Default::default()
        };
        mesh.cells = vec![cell; usize::from(cols) * usize::from(rows)];
        mesh
    }

    #[test]
    fn selected_controllable_unit_emits_green_glow_ring_and_yellow_directional_ring() {
        let mesh = flat_mesh(16, 16, 512);
        let unit = M3SelectionUnitDraw {
            cell_xy: [8.0, 8.0],
            radius_cells: 0.65,
            height_cells: 1.8,
            team_kind: M3SelectionTeamKind::ControllableAlly,
            selected: true,
            hovered: false,
            show_status_bars: false,
            submerged: false,
            health_fraction: Some(0.75),
            mana_fraction: None,
        };
        let verts =
            build_selection_ring_vertices(&mesh, &[unit], 0.0, M3SelectionAnimState::at_tick(5), 7);
        let glow: Vec<_> = verts
            .iter()
            .filter(|v| v.layer == SEST_LAYER_GLOW_RING)
            .collect();
        let dir: Vec<_> = verts
            .iter()
            .filter(|v| v.layer == SEST_LAYER_UNIT_RING)
            .collect();
        assert!(!glow.is_empty(), "glowing bottom ring vertices emitted");
        assert!(
            !dir.is_empty(),
            "directional selection ring vertices emitted"
        );
        assert_eq!(
            [glow[0].color[0], glow[0].color[1], glow[0].color[2]],
            [0.0, 1.0, 0.0]
        );
        assert_eq!(
            [dir[0].color[0], dir[0].color[1], dir[0].color[2]],
            [1.0, 1.0, 0.0]
        );
        assert!(
            glow[0].position[1] < dir[0].position[1],
            "glowing ring sits beneath directional ring"
        );
    }

    #[test]
    fn world_space_selection_ring_projected_diameter_grows_when_zooming_in() {
        let mesh = flat_mesh(16, 16, 0);
        let unit = M3SelectionUnitDraw {
            cell_xy: [8.0, 8.0],
            radius_cells: 0.65,
            height_cells: 1.8,
            team_kind: M3SelectionTeamKind::ControllableAlly,
            selected: true,
            hovered: false,
            show_status_bars: false,
            submerged: false,
            health_fraction: Some(1.0),
            mana_fraction: None,
        };
        let verts =
            build_selection_ring_vertices(&mesh, &[unit], 0.0, M3SelectionAnimState::at_tick(0), 7);
        let min_x = verts
            .iter()
            .map(|v| v.position[0])
            .fold(f32::INFINITY, f32::min);
        let max_x = verts
            .iter()
            .map(|v| v.position[0])
            .fold(f32::NEG_INFINITY, f32::max);
        let world_span = max_x - min_x;
        assert!(
            world_span >= 1.3,
            "world-space ring decal covers unit diameter"
        );

        let far_cam = mandrake_view::camera::Camera::new([0.0, 0.0, 0.0], 14.0, 0.0, 0.65);
        let near_cam = mandrake_view::camera::Camera::new([0.0, 0.0, 0.0], 3.5, 0.0, 0.65);
        let proj_span = |cam: &mandrake_view::camera::Camera| -> f32 {
            let vp = cam.view_proj_matrix(4.0 / 3.0);
            let p0 = vp.transform_point3([-0.65, 0.0, 0.0]);
            let p1 = vp.transform_point3([0.65, 0.0, 0.0]);
            (p1[0] - p0[0]).abs() * 400.0
        };
        let far_px = proj_span(&far_cam);
        let near_px = proj_span(&near_cam);
        assert!(
            near_px > far_px * 3.0,
            "projected 3D ring diameter must grow as camera zooms in: far={far_px}, near={near_px}"
        );
    }

    #[test]
    fn vitality_column_emits_inner_fill_and_outer_casing_cylinders() {
        let mesh = flat_mesh(16, 16, 512);
        let unit = M3SelectionUnitDraw {
            cell_xy: [8.0, 8.0],
            radius_cells: 0.65,
            height_cells: 2.0,
            team_kind: M3SelectionTeamKind::ControllableAlly,
            selected: true,
            hovered: false,
            show_status_bars: false,
            submerged: false,
            health_fraction: Some(0.5),
            mana_fraction: None,
        };
        let verts = build_vitality_column_vertices(
            &mesh,
            &[unit],
            0.0,
            M3SelectionAnimState::at_tick(0),
            7,
        );
        let fill: Vec<_> = verts
            .iter()
            .filter(|v| v.layer == SEST_LAYER_VITALITY_FILL)
            .collect();
        let outer: Vec<_> = verts
            .iter()
            .filter(|v| v.layer == SEST_LAYER_VITALITY_OUTER)
            .collect();
        assert_eq!(fill.len(), CYLINDER_SEGMENTS * 6);
        assert_eq!(outer.len(), CYLINDER_SEGMENTS * 6);
        let fill_max_y = fill
            .iter()
            .map(|v| v.position[1])
            .fold(f32::NEG_INFINITY, f32::max);
        let outer_max_y = outer
            .iter()
            .map(|v| v.position[1])
            .fold(f32::NEG_INFINITY, f32::max);
        assert!(
            fill_max_y < outer_max_y,
            "half-health fill is shorter than outer casing"
        );
    }

    #[test]
    fn anim_state_advances_identically_at_30fps_and_240fps_over_one_second() {
        let mut anim_30 = M3SelectionAnimState::default();
        for _ in 0..30 {
            anim_30.advance(1.0 / 30.0);
        }
        let mut anim_240 = M3SelectionAnimState::default();
        for _ in 0..240 {
            anim_240.advance(1.0 / 240.0);
        }
        let expected = M3SelectionAnimState::at_tick(30);
        for (label, got) in [("30fps", anim_30), ("240fps", anim_240)] {
            assert!(
                (got.glow_angle - expected.glow_angle).abs() < 1e-4,
                "{label} glow_angle mismatch: got={}, expected={}",
                got.glow_angle,
                expected.glow_angle
            );
            assert!(
                (got.scroll_v - expected.scroll_v).abs() < 1e-4,
                "{label} scroll_v mismatch: got={}, expected={}",
                got.scroll_v,
                expected.scroll_v
            );
            assert!(
                (got.pulse - expected.pulse).abs() < 1e-4,
                "{label} pulse mismatch: got={}, expected={}",
                got.pulse,
                expected.pulse
            );
        }
        let from_secs = M3SelectionAnimState::at_elapsed_secs(1.0);
        assert!((from_secs.glow_angle - expected.glow_angle).abs() < 1e-5);
        assert!((from_secs.scroll_v - expected.scroll_v).abs() < 1e-5);
        assert!((from_secs.pulse - expected.pulse).abs() < 1e-5);
    }

    #[test]
    fn mana_column_emits_blue_cylinders_and_mana_ring_layer_only_when_mana_present() {
        let mesh = flat_mesh(16, 16, 512);
        let non_caster = M3SelectionUnitDraw {
            cell_xy: [8.0, 8.0],
            radius_cells: 0.65,
            height_cells: 2.0,
            team_kind: M3SelectionTeamKind::ControllableAlly,
            selected: true,
            hovered: false,
            show_status_bars: false,
            submerged: false,
            health_fraction: Some(1.0),
            mana_fraction: None,
        };
        let caster = M3SelectionUnitDraw {
            mana_fraction: Some(0.6),
            ..non_caster
        };

        let anim = M3SelectionAnimState::at_tick(4);
        let non_caster_cols = build_vitality_column_vertices(&mesh, &[non_caster], 0.0, anim, 7);
        let caster_cols = build_vitality_column_vertices(&mesh, &[caster], 0.0, anim, 7);
        assert_eq!(non_caster_cols.len(), CYLINDER_SEGMENTS * 12);
        assert_eq!(caster_cols.len(), CYLINDER_SEGMENTS * 24);

        let is_blue = |v: &M3SelectionVertex| {
            (v.color[0] - MANA_COLUMN_RGB[0]).abs() < 1e-5
                && (v.color[1] - MANA_COLUMN_RGB[1]).abs() < 1e-5
                && (v.color[2] - MANA_COLUMN_RGB[2]).abs() < 1e-5
        };
        assert!(
            !non_caster_cols.iter().any(is_blue),
            "non-mana unit must not emit blue mana column vertices"
        );
        let mana_verts: Vec<_> = caster_cols.iter().filter(|v| is_blue(v)).collect();
        assert_eq!(mana_verts.len(), CYLINDER_SEGMENTS * 12);

        let mana_fill_max_y = mana_verts
            .iter()
            .filter(|v| v.layer == SEST_LAYER_VITALITY_FILL)
            .map(|v| v.position[1])
            .fold(f32::NEG_INFINITY, f32::max);
        let mana_outer_max_y = mana_verts
            .iter()
            .filter(|v| v.layer == SEST_LAYER_VITALITY_OUTER)
            .map(|v| v.position[1])
            .fold(f32::NEG_INFINITY, f32::max);
        assert!(
            mana_fill_max_y < mana_outer_max_y,
            "60% mana fill must be shorter than outer casing"
        );

        let caster_rings = build_selection_ring_vertices(&mesh, &[caster], 0.0, anim, 7);
        assert!(
            caster_rings
                .iter()
                .any(|v| v.layer == SEST_LAYER_UNIT_MANA_RING),
            "caster selection ring must use mana ring texture layer"
        );
    }

    #[test]
    fn m3_selection_wgsl_parses_cleanly() {
        let src = M3SelectionRenderer::shader_src();
        let module = naga::front::wgsl::parse_str(&src)
            .unwrap_or_else(|e| panic!("M3 selection WGSL parse failed: {e:?}"));
        let mut validator = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        );
        validator
            .validate(&module)
            .unwrap_or_else(|e| panic!("M3 selection WGSL validation failed: {e:?}"));
        let eps: Vec<&str> = module
            .entry_points
            .iter()
            .map(|e| e.name.as_str())
            .collect();
        for expected in ["vs_main", "fs_ring", "fs_column"] {
            assert!(eps.contains(&expected), "missing entry point {expected}");
        }
        let body = include_str!("../shaders/m3_selection.wgsl");
        assert!(
            !body.contains("scene_out("),
            "m3_selection.wgsl must output display sRGB directly instead of scene_out()"
        );
    }

    #[test]
    fn m3_selection_wgsl_uniform_texture_sampling() {
        let src = M3SelectionRenderer::shader_src();
        let module = naga::front::wgsl::parse_str(&src)
            .unwrap_or_else(|e| panic!("M3 selection WGSL parse failed: {e:?}"));
        for entry in ["fs_ring", "fs_column"] {
            crate::shader_uniformity_tests::assert_fragment_entry_uniform_sampling(
                &module,
                "m3_selection.wgsl",
                entry,
            );
        }
    }

    #[test]
    fn selection_ignores_non_finite_and_clamps_huge_radius() {
        let mesh = flat_mesh(16, 16, 0);
        let nan_unit = M3SelectionUnitDraw {
            cell_xy: [f32::NAN, 8.0],
            radius_cells: 1.0,
            height_cells: 2.0,
            team_kind: M3SelectionTeamKind::ControllableAlly,
            selected: true,
            hovered: false,
            show_status_bars: false,
            submerged: false,
            health_fraction: Some(1.0),
            mana_fraction: None,
        };
        let huge_unit = M3SelectionUnitDraw {
            cell_xy: [8.0, 8.0],
            radius_cells: 1e9,
            height_cells: 2.0,
            team_kind: M3SelectionTeamKind::ControllableAlly,
            selected: true,
            hovered: false,
            show_status_bars: false,
            submerged: false,
            health_fraction: Some(1.0),
            mana_fraction: None,
        };
        let anim = M3SelectionAnimState::at_tick(0);
        assert!(build_selection_ring_vertices(&mesh, &[nan_unit], 0.0, anim, 7).is_empty());
        assert!(build_vitality_column_vertices(&mesh, &[nan_unit], 0.0, anim, 7).is_empty());
        let huge_rings = build_selection_ring_vertices(&mesh, &[huge_unit], 0.0, anim, 7);
        assert!(!huge_rings.is_empty());
        assert!(huge_rings.len() <= 15 * 15 * 6 * 2);
    }

    #[test]
    fn non_monster_object_highlight_emits_blue_rings_without_vitality_column() {
        let mesh = flat_mesh(16, 16, 512);
        let object_ring = M3SelectionUnitDraw {
            cell_xy: [8.0, 8.0],
            radius_cells: 0.5,
            height_cells: 0.0,
            team_kind: M3SelectionTeamKind::UncontrollableAlly,
            selected: true,
            hovered: false,
            show_status_bars: false,
            submerged: false,
            health_fraction: None,
            mana_fraction: None,
        };
        let anim = M3SelectionAnimState::at_tick(3);
        let rings = build_selection_ring_vertices(&mesh, &[object_ring], 0.0, anim, 7);
        let cols = build_vitality_column_vertices(&mesh, &[object_ring], 0.0, anim, 7);
        assert!(
            cols.is_empty(),
            "interactive object highlight must not emit a vitality column"
        );
        let glow: Vec<_> = rings
            .iter()
            .filter(|v| v.layer == SEST_LAYER_GLOW_RING)
            .collect();
        let dir: Vec<_> = rings
            .iter()
            .filter(|v| v.layer == SEST_LAYER_UNIT_RING)
            .collect();
        assert!(!glow.is_empty());
        assert!(!dir.is_empty());
        assert_eq!(glow[0].color, [0.0, 0.0, 1.0, 128.0 / 255.0]);
        assert_eq!(dir[0].color, [0.0, 0.0, 1.0, 128.0 / 255.0]);
    }

    #[test]
    fn status_bars_only_emits_health_and_mana_columns_without_selection_rings() {
        let mesh = flat_mesh(16, 16, 512);
        let unselected_bars = M3SelectionUnitDraw {
            cell_xy: [8.0, 8.0],
            radius_cells: 0.65,
            height_cells: 2.0,
            team_kind: M3SelectionTeamKind::ControllableAlly,
            selected: false,
            hovered: false,
            show_status_bars: true,
            submerged: false,
            health_fraction: Some(0.75),
            mana_fraction: Some(0.5),
        };
        let hidden_unit = M3SelectionUnitDraw {
            show_status_bars: false,
            ..unselected_bars
        };
        let anim = M3SelectionAnimState::at_tick(4);

        assert!(
            build_selection_ring_vertices(&mesh, &[unselected_bars], 0.0, anim, 7).is_empty(),
            "status-bars-only unit must not emit selection rings"
        );
        let cols = build_vitality_column_vertices(&mesh, &[unselected_bars], 0.0, anim, 7);
        assert_eq!(
            cols.len(),
            CYLINDER_SEGMENTS * 24,
            "status-bars-only caster must emit both vitality and mana columns"
        );
        let mana_outer = cols
            .iter()
            .find(|v| {
                v.layer == SEST_LAYER_VITALITY_OUTER
                    && (v.color[0] - MANA_COLUMN_RGB[0]).abs() < 1e-5
                    && (v.color[2] - MANA_COLUMN_RGB[2]).abs() < 1e-5
            })
            .expect("mana outer column vertex");
        assert_eq!(mana_outer.color[3], 1.0);

        assert!(build_selection_ring_vertices(&mesh, &[hidden_unit], 0.0, anim, 7).is_empty());
        assert!(build_vitality_column_vertices(&mesh, &[hidden_unit], 0.0, anim, 7).is_empty());
    }

    #[test]
    fn vitality_column_uses_exact_unit_radius_and_height_across_unit_sizes() {
        let mesh = flat_mesh(16, 16, 0);
        let anim = M3SelectionAnimState::at_tick(0);

        let measure = |radius_cells: f32, height_cells: f32| -> (f32, f32, f32) {
            let unit = M3SelectionUnitDraw {
                cell_xy: [8.0, 8.0],
                radius_cells,
                height_cells,
                team_kind: M3SelectionTeamKind::ControllableAlly,
                selected: true,
                hovered: false,
                show_status_bars: false,
                submerged: false,
                health_fraction: Some(1.0),
                mana_fraction: None,
            };
            let verts = build_vitality_column_vertices(&mesh, &[unit], 0.0, anim, 7);
            let outer: Vec<_> = verts
                .iter()
                .filter(|v| v.layer == SEST_LAYER_VITALITY_OUTER)
                .collect();
            assert_eq!(outer.len(), CYLINDER_SEGMENTS * 6);
            let min_y = outer
                .iter()
                .map(|v| v.position[1])
                .fold(f32::INFINITY, f32::min);
            let max_y = outer
                .iter()
                .map(|v| v.position[1])
                .fold(f32::NEG_INFINITY, f32::max);
            let min_x = outer
                .iter()
                .map(|v| v.position[0])
                .fold(f32::INFINITY, f32::min);
            let max_x = outer
                .iter()
                .map(|v| v.position[0])
                .fold(f32::NEG_INFINITY, f32::max);
            let min_z = outer
                .iter()
                .map(|v| v.position[2])
                .fold(f32::INFINITY, f32::min);
            let max_z = outer
                .iter()
                .map(|v| v.position[2])
                .fold(f32::NEG_INFINITY, f32::max);
            let center_x = 0.5 * (min_x + max_x);
            let center_z = 0.5 * (min_z + max_z);
            let socket_dist = center_x.hypot(center_z);
            let cyl_radius = 0.5 * (max_x - min_x);
            (max_y - min_y, cyl_radius, socket_dist)
        };

        let (trow_h, trow_cyl_r, trow_dist) = measure(563.0 / 512.0, 1528.0 / 512.0);
        let (warrior_h, warrior_cyl_r, warrior_dist) = measure(215.0 / 512.0, 677.0 / 512.0);
        let (spider_h, _spider_cyl_r, _spider_dist) = measure(422.0 / 512.0, 418.0 / 512.0);
        let (dwarf_h, dwarf_cyl_r, _dwarf_dist) = measure(184.0 / 512.0, 413.0 / 512.0);

        assert!((trow_h - 1528.0 / 512.0).abs() < 1e-4);
        assert!((trow_cyl_r - 563.0 * 0.002_967_359 * 0.09 * 0.95).abs() < 1e-4);
        let expected_trow_dist = SOCKET_OFFSET_RIGHT.hypot(SOCKET_OFFSET_DOWN) * (563.0 / 512.0);
        assert!((trow_dist - expected_trow_dist).abs() < 1e-4);
        assert!(
            trow_dist - trow_cyl_r > 307.0 / 512.0,
            "Trow Iron Warrior vitality column must sit outside its collision radius"
        );

        assert!((warrior_h - 677.0 / 512.0).abs() < 1e-4);
        assert!(trow_h > warrior_h * 2.0);
        assert!(trow_cyl_r > warrior_cyl_r * 2.0);
        assert!(trow_dist > warrior_dist * 2.0);

        assert!(
            (spider_h - 418.0 / 512.0).abs() < 1e-4,
            "wide low units must keep their exact height instead of clamping to radius * 1.4"
        );
        assert!((dwarf_h - 413.0 / 512.0).abs() < 1e-4);
        assert!(
            (dwarf_cyl_r - 184.0 * 0.002_967_359 * 0.09 * 0.95).abs() < 1e-4,
            "small units must scale cylinder radius proportionally to their ring socket"
        );
    }
}
