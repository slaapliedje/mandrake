use std::sync::{Arc, OnceLock};

use super::pipelines::SharedWaterShaders;

pub(super) const SUBMERGED_HEIGHT_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rg16Float;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Category4PipelineKey {
    pub(super) format: wgpu::TextureFormat,
    pub(super) depth_format: Option<wgpu::TextureFormat>,
}

pub(super) struct WaterCategory4;

impl WaterCategory4 {
    pub(super) const SHADER_SRC: &'static str = concat!(
        include_str!("../../shaders/scene_uniforms.wgsl"),
        include_str!("../../shaders/filter_helpers.wgsl"),
        include_str!("../../shaders/billboard_atlas_single.wgsl"),
        include_str!("../../shaders/billboard.wgsl"),
        include_str!("../../shaders/reflection_edge_fade.wgsl"),
        include_str!("../../shaders/fog.wgsl"),
        include_str!("../../shaders/water_billboard.wgsl")
    );
}

pub(super) struct CachedWaterCategory4 {
    shaders: Arc<SharedWaterShaders>,
    uniform_bgl: wgpu::BindGroupLayout,
    texture_bgl: wgpu::BindGroupLayout,
    key: Category4PipelineKey,
    plain_layout: OnceLock<wgpu::PipelineLayout>,
    soft_layout: OnceLock<wgpu::PipelineLayout>,
    reflection: OnceLock<wgpu::RenderPipeline>,
    soft_reflection: OnceLock<wgpu::RenderPipeline>,
    submerged: OnceLock<wgpu::RenderPipeline>,
}

impl CachedWaterCategory4 {
    pub(super) fn new(
        shaders: Arc<SharedWaterShaders>,
        billboards: &crate::billboard::BillboardRenderer,
        key: Category4PipelineKey,
    ) -> Self {
        Self {
            shaders,
            uniform_bgl: billboards.uniform_bind_group_layout.clone(),
            texture_bgl: billboards.texture_bind_group_layout.clone(),
            key,
            plain_layout: OnceLock::new(),
            soft_layout: OnceLock::new(),
            reflection: OnceLock::new(),
            soft_reflection: OnceLock::new(),
            submerged: OnceLock::new(),
        }
    }

    fn plain_layout(&self) -> &wgpu::PipelineLayout {
        self.plain_layout.get_or_init(|| {
            self.shaders
                .device
                .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("Water Category 4 Layout"),
                    bind_group_layouts: &[Some(&self.uniform_bgl), Some(&self.texture_bgl)],
                    immediate_size: 0,
                })
        })
    }

    fn soft_layout(&self) -> &wgpu::PipelineLayout {
        self.soft_layout.get_or_init(|| {
            let edge =
                crate::reflection_edge::ReflectionEdge::bind_group_layout(&self.shaders.device);
            self.shaders
                .device
                .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("Water Category 4 Soft Layout"),
                    bind_group_layouts: &[
                        Some(&self.uniform_bgl),
                        Some(&self.texture_bgl),
                        Some(&edge),
                    ],
                    immediate_size: 0,
                })
        })
    }

    fn color_target(format: wgpu::TextureFormat) -> Option<wgpu::ColorTargetState> {
        Some(wgpu::ColorTargetState {
            format,
            blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
            write_mask: wgpu::ColorWrites::ALL,
        })
    }

    fn build_pipeline(
        &self,
        label: &str,
        layout: &wgpu::PipelineLayout,
        entries: (&str, &str),
        targets: &[Option<wgpu::ColorTargetState>],
        compare: wgpu::CompareFunction,
        constants: &[(&str, f64)],
    ) -> wgpu::RenderPipeline {
        let (vertex_entry, entry) = entries;
        let shader = self.shaders.category4();
        self.shaders
            .device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module: shader,
                    entry_point: Some(vertex_entry),
                    buffers: &[Some(
                        <crate::billboard::BillboardInstance as crate::vertex::VertexLayout>::desc(
                        ),
                    )],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: shader,
                    entry_point: Some(entry),
                    targets,
                    compilation_options: wgpu::PipelineCompilationOptions {
                        constants,
                        ..Default::default()
                    },
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: self.key.depth_format.map(|format| wgpu::DepthStencilState {
                    format,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(compare),
                    stencil: wgpu::StencilState::default(),
                    bias: wgpu::DepthBiasState::default(),
                }),
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
    }

    pub(super) fn reflection(&self) -> &wgpu::RenderPipeline {
        self.reflection.get_or_init(|| {
            let srgb = if self.key.format.is_srgb() { 1.0 } else { 0.0 };
            let constants = [("WATER_SRGB", srgb)];
            self.build_pipeline(
                "Water Reflections Pipeline",
                self.plain_layout(),
                ("vs_water_reflection", "fs_water_reflection"),
                &[Self::color_target(self.key.format)],
                wgpu::CompareFunction::Always,
                &constants,
            )
        })
    }

    pub(super) fn soft_reflection(&self) -> &wgpu::RenderPipeline {
        self.soft_reflection.get_or_init(|| {
            let srgb = if self.key.format.is_srgb() { 1.0 } else { 0.0 };
            let constants = [("WATER_SRGB", srgb)];
            self.build_pipeline(
                "Water Soft Reflections Pipeline",
                self.soft_layout(),
                ("vs_water_reflection", "fs_water_reflection_soft"),
                &[Self::color_target(self.key.format)],
                wgpu::CompareFunction::Always,
                &constants,
            )
        })
    }

    pub(super) fn submerged(&self) -> &wgpu::RenderPipeline {
        self.submerged.get_or_init(|| {
            let srgb = if self.key.format.is_srgb() { 1.0 } else { 0.0 };
            let submerged_constants = [("WATER_SRGB", srgb), ("SPRITE_HEIGHT_FOG_AFTER", 1.0)];
            self.build_pipeline(
                "Water Submerged Pipeline",
                self.plain_layout(),
                ("vs_water_submerged", "fs_water_submerged"),
                &[
                    Self::color_target(self.key.format),
                    Self::color_target(SUBMERGED_HEIGHT_FORMAT),
                ],
                wgpu::CompareFunction::LessEqual,
                &submerged_constants,
            )
        })
    }

    #[cfg(test)]
    pub(super) fn is_soft_reflection_compiled(&self) -> bool {
        self.soft_reflection.get().is_some()
    }

    #[cfg(test)]
    pub(super) fn is_hard_reflection_compiled(&self) -> bool {
        self.reflection.get().is_some()
    }
}
