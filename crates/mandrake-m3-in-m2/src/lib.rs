pub mod authoring;
pub mod balance;
pub mod catalog;
pub mod demo_packager;
pub mod discovery;
pub mod error;
pub mod importer;
pub mod manifest;
pub mod map;
pub mod patch;
pub mod preview;
pub mod units;
pub mod virtual_plugin;

pub use authoring::{
    BaseAssetViolation, BaseAssetViolationKind, M2UnitInfo, M3_BASE_ARCHIVE_NAMES,
    MONS_POINT_COST_OFFSET, TeamPointBudget, TeamPointImbalance, TeamUnitBreakdown,
    build_balance_overlay_from_meshes, check_team_point_imbalance, collect_solid_m3_scenery_cells,
    compute_team_point_budgets, index_m2_units, is_m2_impassable_cell_flags,
    is_m2_terrain_impassable_at, m2_unit_point_cost, read_m2_monster_point_cost,
    validate_self_contained_pack_tags,
};
pub use balance::{
    BALANCE_SCHEMA_V, BalanceDiagnostic, M3_BALANCE_EXT, M3BalanceOverlay, MapBalanceOverride,
    PaletteBalanceRule, is_balance_overlay_filename,
};
pub use catalog::{
    LEVEL_HIDDEN, LEVEL_LISTED, LEVEL_NET_TYPES, LEVEL_SOLO, LEVEL_TRADING, LEVEL_VETERANS,
    M3MapsetCatalog, M3MapsetEntry, M3MpMapEntry, enumerate_mp_maps,
};
pub use demo_packager::{
    ArchiveSupplementStats, FOUNDATION_ARCHIVE_NAMES, M3DemoPackageReport,
    REQUIRED_DEMO_PLUGIN_NAMES, build_m3_web_demo_data,
};
pub use discovery::{
    M3_ASSETS_SUBDIR, M3_MAPS_SUBDIR, M3AssetSources, M3BalanceFile, M3BaseSource, M3PluginFile,
    discover_m3_assets, discover_m3_assets_strict, discover_m3_assets_with_dirs,
    is_non_redistributable_m3_archive, m3_download_filename, m3_download_filename_for_url,
    verify_m3_balance_download, verify_m3_download_archive, verify_m3_download_for_catalog,
};
pub use error::{M3InM2Error, Result};
pub use importer::{ImportReport, import_m3_mp_assets};
pub use manifest::{M3M2_MANIFEST_TAG_GROUP, M3M2_MANIFEST_TAG_ID, M3M2Manifest};
pub use map::{
    M3InM2Map, load_m3_in_m2_map, load_m3_in_m2_map_from_archive, load_m3_in_m2_map_from_catalog,
};
pub use patch::{M3PatchOptions, M3PatchSummary, patch_m3_mesh_for_m2};
pub use preview::{
    DecodedRgbaImage, box_downsample_rgba, decode_dot256_rgba, decode_dot256_tag,
    decode_map_preview_rgba,
};
pub use units::{
    DEFAULT_FALLBACK_UNIT, DIRECT_1_TO_1_MP_UNITS, FOURCC_COLLISION_OVERRIDES, LEGACY_UNIT_ALIASES,
    M3_ONLY_MP_OVERRIDES, UnitMapping, UnitMappingSource, classify_m3_monster,
    lookup_curated_override, map_m3_unit_to_m2, map_m3_unit_to_m2_optional,
};
pub use virtual_plugin::{
    COMPACT_BASE_ARCHIVE_NAME, M3_VIRTUAL_URL_PREFIX, MAX_PLUGIN_NAME_BYTES, PATCH_SCHEMA_V,
    ParsedVirtualUrl, STOCK_MAPSET_NAME, VirtualPluginDescriptor, VirtualPluginKind,
    compute_mp_content_crc, derive_virtual_checksum, format_virtual_plugin_name, is_m3_virtual_url,
    is_solid_m3_scenery_flags, parse_m3_virtual_url,
};
