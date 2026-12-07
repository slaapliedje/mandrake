pub mod defs;
pub mod env;
pub mod gameplay;
pub mod grsp;
pub mod jpeg;
pub mod lighting;
pub mod mesh;
pub mod plugins;
pub mod skan;
pub mod skmd;
pub mod spri;
pub mod txst;
pub mod writer;

pub use defs::{
    M3_MARKER_TYPE_LOCAL_PROJ_GROUP, M3_MARKER_TYPE_PROJECTILE, M3LpgrTag, M3MeshHeader, M3MeshTag,
    M3MonsterVisuals, M3ProjectileTag, M3SceneryTag, M3UnitTag,
};
pub use env::{M3AmsoTag, M3MediTag, M3MediTexLayer, M3TempTag, M3TextTag, M3WindTag};
pub use gameplay::{
    M3_DAMAGE_TYPE_DREAM, M3_DAMAGE_TYPE_EXPLOSION, M3_DAMAGE_TYPE_FIRE, M3_DAMAGE_TYPE_HEALING,
    M3_DAMAGE_TYPE_HEALING_M3, M3_DAMAGE_TYPE_HOLDING, M3_DAMAGE_TYPE_LIGHTNING,
    M3_DAMAGE_TYPE_MAGIC, M3_DAMAGE_TYPE_NONE, M3_DAMAGE_TYPE_STONING, M3_DAMAGE_TYPE_TAIN,
    M3_DAMAGE_TYPES, M3EditableDamage, M3EditableLpgrTag, M3EditableMonsterAttack,
    M3EditableMonsterTag, M3EditableProjectileGroupPart, M3EditableProjectileGroupTag,
    M3EditableProjectileTag, M3EditableSceneryTag, M3EditableUnitTag,
};
pub use grsp::{GrspSlot, GrspTag};
pub use jpeg::{
    DecodedJpeg, M3JpegTag, MAX_JPEG_DIMENSION, decode_jfif_luma, decode_jfif_rgb,
    decode_jfif_rgba, encode_jfif_luma, encode_jfif_rgb,
};
pub use lighting::{GlliTag, LoliTag, MeefTag};
pub use mesh::{M3_MAX_SUBMESH_DIM, M3EditableMesh, M3MarkerExtra};
pub use plugins::{
    M3_BALLISTIC_PLUGIN, M3_BASE_ARCHIVES, M3_PATCH_ARCHIVE, M3PluginInfo, M3TagFiles,
    m3_ballistic_plugin, m3_entry_tag_display_name, m3_entry_tags, m3_installed_plugins,
    m3_local_archive, m3_read_entry_tags, m3_tag_files, m3_tag_files_with_plugins,
    open_m3_tag_files, open_m3_tags, open_m3_tags_with_plugins, read_loose_m3_tag,
};
pub use skan::{
    SkanAnimation, SkanBone, SkanBonePose, SkanFrame, SkanState, SkanStateAnim, SkanTag,
};
pub use skmd::{SkmdBone, SkmdGroupDesc, SkmdPart, SkmdTag};
pub use spri::{SpriAnimation, SpriLayer, SpriTag};
pub use txst::{
    M3_TERRAIN_TILE_INNER, M3_TERRAIN_TILE_SIZE, TxstFormat, TxstStack, TxstTag, TxstTexture,
    collapse_terrain_detail, slice_colormap_to_txst, terrain_txst_tile_dims,
    update_terrain_txst_tiles,
};
pub use writer::{
    build_m3_entry_tags_from_tags, build_m3_plugin, collect_m3_dependencies, m3_crc32,
    m3_crc32_update, make_m3_entry_tag, save_loose_m3_tag, write_loose_m3_tag,
};

use std::path::Path;

pub fn is_m3_data_dir(game_dir: &Path) -> bool {
    plugins::is_dng2_archive(&game_dir.join("tags").join("small.tag"))
}

pub(crate) fn be_f32(data: &[u8], offset: usize) -> Option<f32> {
    let end = offset.checked_add(4)?;
    let bytes: [u8; 4] = data.get(offset..end)?.try_into().ok()?;
    Some(f32::from_be_bytes(bytes))
}

pub(crate) fn le_u32(data: &[u8], offset: usize) -> Option<u32> {
    let end = offset.checked_add(4)?;
    let bytes: [u8; 4] = data.get(offset..end)?.try_into().ok()?;
    Some(u32::from_le_bytes(bytes))
}
