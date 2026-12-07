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

pub use detail::{M3DetailRenderer, M3DetailTextures, M3DetailUniforms};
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
    TXST_LAYER_ENVMAP_GLOSS, TXST_LAYER_SELF_ILLUM, TXST_LAYER_TYPE_MASK, TxstBindGroupCache,
    TxstBindGroupKey, apply_m3_team_colors_modulate, decode_txst_m3_spri_rgba_at,
    decode_txst_material_mask, decode_txst_part_rgba, decode_txst_sprite_rgba_at,
    load_m3_mesh_envmap_rgba, tag_data,
};
pub use water::{
    M3WaterRenderer, M3WaterUniforms, M3WaterVertex, apply_m3_render_heights, m3_cell_render_height,
};
