pub mod detail;
pub mod enhanced_fire;
pub mod ground_marker;
pub mod lightning;
pub mod lpgr;
pub mod model;
pub mod point_shadow;
pub mod selection;
pub mod shadow_map;
pub mod skmd_assets;
pub mod terrain_stain;
pub mod textures;
pub mod tree_sway;
pub(crate) mod util;
pub mod water;

pub fn billboard_instances_as_bytes(
    instances: &[mandrake_view::billboard::BillboardInstance],
) -> &[u8] {
    bytemuck::cast_slice(instances)
}

pub use detail::{
    M3DetailMipChain, M3DetailRenderer, M3DetailStagedSpec, M3DetailTextures, M3DetailUniforms,
    PreparedM3DetailLayer, compute_detail_array_layout, detail_array_limits,
    prepare_detail_layer_mips, prepare_m3_detail_staging,
};
pub use enhanced_fire::{
    EnhancedFireKind, FireFrameParams, FireSparkInstance, FireVolumeInstance,
    GroundFireCardInstance, M3EnhancedFireRenderer, VOLUME_KIND_EXPLOSION, VOLUME_KIND_FIREBALL,
    VOLUME_KIND_FLAME, VOLUME_KIND_FLAME_CROWN, VOLUME_KIND_MAGIC_BLAST, VOLUME_KIND_RIBBON,
    VOLUME_KIND_SMOKE, classify_fire_sprite,
};
pub use ground_marker::{
    M3_GROUND_MARKER_HALF_EXTENT_FIXED, M3GroundMarkerDraw, M3GroundMarkerRenderer,
    M3GroundMarkerVertex, build_ground_marker_vertices,
};
pub use lightning::{
    M3LightningBoltDraw, M3LightningDef, M3LightningRenderer, M3LightningTextureSlot,
    M3LightningVertex, build_lightning_vertices, build_lightning_vertices_into,
};
pub use lpgr::{
    LPGR_FLAG_DECREMENT_TARGET_ON_DEATH, LPGR_FLAG_DIES_BELOW_SURFACE, LPGR_FLAG_DIES_WHEN_EMPTY,
    LPGR_FLAG_RADIAL_ROTATION, LPGR_FLAG_USE_OWNER_COLOR, LocalRng, LpgrDef, LpgrGroup,
    LpgrGroupState, LpgrParticle, LpgrTargetBounds, M3_BILLBOARD_FLAG_PREMULT_ADDITIVE, PhysDef,
    SpriAnimDef, SpriDef, SpriLayerDef,
};
pub use model::{
    M3DynamicVertexBuffer, M3GpuStaticPart, M3InstanceBuffer, M3InstancedBatch, M3LightUniforms,
    M3ModelRenderer, M3ModelUniforms,
};
pub use point_shadow::{M3PointShadowRenderer, M3PointShadowSlotDraws};
pub use selection::{
    M3SelectionAnimState, M3SelectionRenderer, M3SelectionTeamKind, M3SelectionUnitDraw,
    M3SelectionVertex, SEST_LAYER_CAPTAIN_MANA_RING, SEST_LAYER_CAPTAIN_RING, SEST_LAYER_GLOW_RING,
    SEST_LAYER_UNIT_MANA_RING, SEST_LAYER_UNIT_RING, SEST_LAYER_VITALITY_FILL,
    SEST_LAYER_VITALITY_OUTER, build_selection_ring_vertices, build_vitality_column_vertices,
};
pub use shadow_map::{M3ShadowMapRenderer, M3ShadowMapUniforms};
pub use skmd_assets::{
    M3BoneAttachment, M3BoneEffectTag, M3LocalBounds, M3StaticSkmd, M3StaticSkmdPart,
    UploadedSkmdPart, load_static_skmd_cached, upload_skmd_part_pose,
};
pub use terrain_stain::{
    M3StainDirtyCoalescer, M3TerrainStainSurface, STAIN_DIRTY_TILE_SIZE, coalesce_stain_dirty_rects,
};
pub use textures::{
    DecodedTxstPart, TXST_LAYER_ENVMAP_GLOSS, TXST_LAYER_SELF_ILLUM, TXST_LAYER_TYPE_MASK,
    TxstBindGroupCache, TxstBindGroupKey, apply_m3_team_colors_modulate,
    decode_txst_m3_spri_rgba_at, decode_txst_material_mask, decode_txst_part_rgba,
    decode_txst_part_with_mask, decode_txst_part_with_mask_from_bytes, decode_txst_sprite_rgba_at,
    load_m3_mesh_envmap_rgba, tag_data,
};
pub use water::{
    M3WaterRenderer, M3WaterUniforms, M3WaterVertex, apply_m3_render_heights, m3_cell_render_height,
};

#[cfg(test)]
pub(crate) mod shader_uniformity_tests {
    use std::collections::HashSet;
    use std::future::Future;
    use std::pin::pin;
    use std::task::{Context, Poll, Waker};

    fn block_on<F: Future>(fut: F) -> F::Output {
        let mut f = pin!(fut);
        let waker = Waker::noop();
        let mut cx = Context::from_waker(waker);
        loop {
            match f.as_mut().poll(&mut cx) {
                Poll::Ready(v) => return v,
                Poll::Pending => std::thread::yield_now(),
            }
        }
    }

    fn expr_is_implicit_derivative(expr: &naga::Expression) -> bool {
        matches!(
            expr,
            naga::Expression::ImageSample {
                level: naga::SampleLevel::Auto,
                ..
            } | naga::Expression::Derivative { .. }
        )
    }

    fn range_has_implicit_derivative(
        func: &naga::Function,
        range: &naga::Range<naga::Expression>,
    ) -> bool {
        range
            .clone()
            .any(|h| expr_is_implicit_derivative(&func.expressions[h]))
    }

    fn fn_uses_implicit_derivative(
        module: &naga::Module,
        handle: naga::Handle<naga::Function>,
        visited: &mut HashSet<naga::Handle<naga::Function>>,
    ) -> bool {
        if !visited.insert(handle) {
            return false;
        }
        let func = &module.functions[handle];
        if func
            .expressions
            .iter()
            .any(|(_, e)| expr_is_implicit_derivative(e))
        {
            return true;
        }
        block_calls_implicit_derivative(module, &func.body, visited)
    }

    fn block_calls_implicit_derivative(
        module: &naga::Module,
        block: &naga::Block,
        visited: &mut HashSet<naga::Handle<naga::Function>>,
    ) -> bool {
        block.iter().any(|stmt| match stmt {
            naga::Statement::Call { function, .. } => {
                fn_uses_implicit_derivative(module, *function, visited)
            }
            naga::Statement::Block(b) => block_calls_implicit_derivative(module, b, visited),
            naga::Statement::If { accept, reject, .. } => {
                block_calls_implicit_derivative(module, accept, visited)
                    || block_calls_implicit_derivative(module, reject, visited)
            }
            naga::Statement::Switch { cases, .. } => cases
                .iter()
                .any(|c| block_calls_implicit_derivative(module, &c.body, visited)),
            naga::Statement::Loop {
                body, continuing, ..
            } => {
                block_calls_implicit_derivative(module, body, visited)
                    || block_calls_implicit_derivative(module, continuing, visited)
            }
            _ => false,
        })
    }

    fn block_has_implicit_derivative(
        module: &naga::Module,
        func: &naga::Function,
        block: &naga::Block,
    ) -> bool {
        block.iter().any(|stmt| match stmt {
            naga::Statement::Emit(range) => range_has_implicit_derivative(func, range),
            naga::Statement::Call { function, .. } => {
                fn_uses_implicit_derivative(module, *function, &mut HashSet::new())
            }
            naga::Statement::Block(b) => block_has_implicit_derivative(module, func, b),
            naga::Statement::If { accept, reject, .. } => {
                block_has_implicit_derivative(module, func, accept)
                    || block_has_implicit_derivative(module, func, reject)
            }
            naga::Statement::Switch { cases, .. } => cases
                .iter()
                .any(|c| block_has_implicit_derivative(module, func, &c.body)),
            naga::Statement::Loop {
                body, continuing, ..
            } => {
                block_has_implicit_derivative(module, func, body)
                    || block_has_implicit_derivative(module, func, continuing)
            }
            _ => false,
        })
    }

    fn block_contains_kill(block: &naga::Block) -> bool {
        block.iter().any(|stmt| match stmt {
            naga::Statement::Kill => true,
            naga::Statement::Block(b) => block_contains_kill(b),
            naga::Statement::If { accept, reject, .. } => {
                block_contains_kill(accept) || block_contains_kill(reject)
            }
            naga::Statement::Switch { cases, .. } => {
                cases.iter().any(|c| block_contains_kill(&c.body))
            }
            naga::Statement::Loop {
                body, continuing, ..
            } => block_contains_kill(body) || block_contains_kill(continuing),
            _ => false,
        })
    }

    pub(crate) fn assert_function_no_implicit_derivatives(module: &naga::Module, fn_name: &str) {
        let (handle, _) = module
            .functions
            .iter()
            .find(|(_, f)| f.name.as_deref() == Some(fn_name))
            .unwrap_or_else(|| panic!("missing function {fn_name}"));
        assert!(
            !fn_uses_implicit_derivative(module, handle, &mut HashSet::new()),
            "function {fn_name} must not call textureSample or implicit derivatives"
        );
    }

    pub(crate) fn assert_fragment_entry_uniform_sampling(
        module: &naga::Module,
        shader_name: &str,
        entry_name: &str,
    ) {
        let ep = module
            .entry_points
            .iter()
            .find(|e| e.name == entry_name && e.stage == naga::ShaderStage::Fragment)
            .unwrap_or_else(|| {
                panic!("missing fragment entry point {entry_name} in {shader_name}")
            });
        let mut seen_kill = false;
        for stmt in ep.function.body.iter() {
            match stmt {
                naga::Statement::Emit(range) => {
                    if seen_kill && range_has_implicit_derivative(&ep.function, range) {
                        panic!(
                            "{shader_name}::{entry_name} calls textureSample or implicit derivative after discard"
                        );
                    }
                }
                naga::Statement::Call { function, .. } => {
                    if seen_kill
                        && fn_uses_implicit_derivative(module, *function, &mut HashSet::new())
                    {
                        let callee = module.functions[*function]
                            .name
                            .as_deref()
                            .unwrap_or("<unnamed>");
                        panic!(
                            "{shader_name}::{entry_name} calls {callee} (which uses implicit derivatives) after discard"
                        );
                    }
                }
                naga::Statement::Kill => {
                    seen_kill = true;
                }
                naga::Statement::If { accept, reject, .. } => {
                    assert!(
                        !block_has_implicit_derivative(module, &ep.function, accept)
                            && !block_has_implicit_derivative(module, &ep.function, reject),
                        "{shader_name}::{entry_name} calls textureSample or implicit derivative inside an `if` branch"
                    );
                    if block_contains_kill(accept) || block_contains_kill(reject) {
                        seen_kill = true;
                    }
                }
                naga::Statement::Switch { cases, .. } => {
                    for c in cases {
                        assert!(
                            !block_has_implicit_derivative(module, &ep.function, &c.body),
                            "{shader_name}::{entry_name} calls textureSample or implicit derivative inside a `switch` branch"
                        );
                        if block_contains_kill(&c.body) {
                            seen_kill = true;
                        }
                    }
                }
                naga::Statement::Loop {
                    body, continuing, ..
                } => {
                    assert!(
                        !block_has_implicit_derivative(module, &ep.function, body)
                            && !block_has_implicit_derivative(module, &ep.function, continuing),
                        "{shader_name}::{entry_name} calls textureSample or implicit derivative inside a loop"
                    );
                    if block_contains_kill(body) || block_contains_kill(continuing) {
                        seen_kill = true;
                    }
                }
                naga::Statement::Block(b) => {
                    if seen_kill && block_has_implicit_derivative(module, &ep.function, b) {
                        panic!(
                            "{shader_name}::{entry_name} calls textureSample or implicit derivative after discard"
                        );
                    }
                    if block_contains_kill(b) {
                        seen_kill = true;
                    }
                }
                _ => {}
            }
        }
    }

    #[test]
    fn all_m3_shaders_compile_cleanly_in_wgpu() {
        let shaders: [(&str, String); 13] = [
            ("m3_model.wgsl", crate::M3ModelRenderer::shader_src()),
            (
                "m3_selection.wgsl",
                crate::M3SelectionRenderer::shader_src(),
            ),
            (
                "m3_ground_marker.wgsl",
                crate::M3GroundMarkerRenderer::shader_src(),
            ),
            ("m3_detail.wgsl", crate::M3DetailRenderer::shader_src()),
            ("m3_water.wgsl", crate::M3WaterRenderer::shader_src()),
            (
                "m3_lightning.wgsl",
                crate::M3LightningRenderer::shader_src(),
            ),
            (
                "m3_shadow_map.wgsl",
                crate::M3ShadowMapRenderer::CASTER_SHADER_SRC.to_string(),
            ),
            (
                "m3_shadow_recv.wgsl",
                crate::M3ShadowMapRenderer::receiver_shader_src(),
            ),
            (
                "m3_point_shadow_depth.wgsl",
                crate::M3PointShadowRenderer::DEPTH_SHADER_SRC.to_string(),
            ),
            (
                "m3_fire_ground.wgsl",
                crate::M3EnhancedFireRenderer::ground_card_shader_src().to_string(),
            ),
            (
                "m3_fire_volume.wgsl",
                crate::M3EnhancedFireRenderer::volume_shader_src().to_string(),
            ),
            (
                "m3_fire_sparks.wgsl",
                crate::M3EnhancedFireRenderer::spark_shader_src().to_string(),
            ),
            (
                "m3_fire_post.wgsl",
                crate::M3EnhancedFireRenderer::post_shader_src().to_string(),
            ),
        ];

        for (name, src) in &shaders {
            let module = naga::front::wgsl::parse_str(src)
                .unwrap_or_else(|e| panic!("WGSL parse failed for {name}: {e:?}"));
            let mut validator = naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::all(),
            );
            validator
                .validate(&module)
                .unwrap_or_else(|e| panic!("WGSL validation failed for {name}: {e:?}"));
            if *name != "m3_detail.wgsl" {
                for ep in &module.entry_points {
                    if ep.stage == naga::ShaderStage::Fragment {
                        assert_fragment_entry_uniform_sampling(&module, name, &ep.name);
                    }
                }
            }
        }

        let instance = wgpu::Instance::default();
        let Some(adapter) = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            force_fallback_adapter: false,
            ..Default::default()
        }))
        .ok()
        .or_else(|| {
            block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                force_fallback_adapter: true,
                ..Default::default()
            }))
            .ok()
        }) else {
            return;
        };
        let Ok((device, _queue)) = block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            ..Default::default()
        })) else {
            return;
        };

        for (name, src) in &shaders {
            let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
            let _module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(name),
                source: wgpu::ShaderSource::Wgsl(src.as_str().into()),
            });
            let err = block_on(scope.pop());
            assert!(
                err.is_none(),
                "wgpu shader compilation failed for {name}: {err:?}"
            );
        }
    }
}
