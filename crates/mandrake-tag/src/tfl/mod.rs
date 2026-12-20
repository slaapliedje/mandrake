pub mod defs;
pub mod game;
pub mod gor;
pub mod loose;
pub mod menus;
pub mod mesh;
pub mod model;
pub mod monster;
pub mod shading;

pub use crate::tag_files::{
    TflExternalPlugin, find_tfl_external_plugin_by_checksum,
    find_tfl_external_plugin_by_checksum_in_vfs, find_tfl_external_plugin_by_name,
    find_tfl_external_plugin_by_name_in_vfs, open_tfl_tags, open_tfl_tags_with_plugin,
    open_tfl_tags_with_plugin_in_vfs, tfl_data_checksums, tfl_data_checksums_in_vfs,
    tfl_external_plugins, tfl_external_plugins_in_vfs, tfl_private_checksum,
    tfl_private_checksum_in_vfs, tfl_tag_files, tfl_tag_files_with_plugin,
    tfl_tag_files_with_plugin_in_vfs,
};
pub use defs::{
    TFL_REFERENCE_FIELDS, TFL_TAG_DEFINITIONS, TflDefinition, TflObjectDefinition,
    TflTagDefinition, tfl_tag_definition,
};
pub use game::Game;
pub use gor::{
    GorHeader, GorTagEntry, GorTagHeader, read_gor_directory, read_gor_header, write_gor,
};
pub use loose::{loose_archive, loose_archive_in_vfs, read_loose_tag};
pub use menus::{
    TFL_MAIN_MENU, TFL_SCREENS, TflInterfaceDefinition, TflMainMenuButton, TflMenuAction,
    TflScreen, TflStringList, pack_tfl_text_tag, tfl_dialog, tfl_ditl, tfl_font,
    tfl_menu_collection, tfl_menu_sound, tfl_screen, tfl_text,
};
pub use mesh::{
    TFL_MESH_VERSION, TflCell, TflExtraMarker, TflMesh, TflMeshPatch, compute_tfl_cell_normal_word,
    decode_tfl_media_coverage_rows, encode_tfl_media_coverage, patch_tfl_mesh_bytes,
    quantize_tfl_mesh_normal, tfl_mesh_normal_table,
};
pub use model::{
    TFL_GEOMETRY_VERSION, TFL_MODEL_VERSION, TflModel, TflModelCell, tfl_geometry, tfl_model,
};
pub use monster::{TFL_MONSTER_DEFINITION_SIZE, TflMonsterDefinition};
pub use shading::{TFL_SHADING_LEVELS, landscape_shading_table, tfl_team_colors};
