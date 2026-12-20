use std::ops::Range;
use std::path::{Path, PathBuf};

#[cfg(not(target_arch = "wasm32"))]
use mandrake_m3_in_m2::{COMPACT_BASE_ARCHIVE_NAME, import_m3_mp_assets};
use mandrake_m3_in_m2::{
    M3_MAPS_SUBDIR, M3BalanceOverlay, M3InM2Map, M3MapsetCatalog, M3MapsetEntry, M3MpMapEntry,
    M3PatchOptions, VirtualPluginDescriptor, discover_m3_assets, is_m3_virtual_url,
    load_m3_in_m2_map_from_archive, load_m3_in_m2_map_from_catalog,
};
use mandrake_m3_in_m2_render::{
    M3InM2Gpu, M3InM2Visuals, M3LandscapeEdit, M3StainBitmap, M3WorldTargets,
};
use mandrake_rec::header::PluginInfo;
use mandrake_render::{BillboardRenderer, TerrainRenderer};
use mandrake_session::m3_in_m2::{M3PluginMatch, M3VirtualRefusal, check_m3_rec_plugins};
use mandrake_tag::TagArchive;
use mandrake_view::billboard::{BILLBOARD_FLAG_FIRE_ANY, BillboardInstance, SpritePassOrder};
use tracing::info;

use crate::corpse::LandscapeEdit;
use crate::render_passes::{SpriteAtlases, WorldTargets};
use crate::scenery_billboards::ObjectShadow;
use crate::sprite_manager::ClientSpriteManager;

pub(crate) struct LoadedM3InM2 {
    pub(crate) map: M3InM2Map,
    pub(crate) visuals: M3InM2Visuals,
    pub(crate) virtual_plugin: Option<VirtualPluginDescriptor>,
}

fn mandrake_dir_for_conf(conf_path: Option<&Path>) -> anyhow::Result<PathBuf> {
    crate::settings::mandrake_m3_dir_for_conf(conf_path).ok_or_else(|| {
        anyhow::anyhow!("Cannot resolve Mandrake user directory for Myth III map assets")
    })
}

pub(crate) fn resolve_cli_balance_mapset(
    catalog: &M3MapsetCatalog,
    balance_spec: &str,
) -> anyhow::Result<M3MapsetEntry> {
    let path = Path::new(balance_spec);
    if path.is_file() {
        let text = std::fs::read_to_string(path)
            .map_err(|e| anyhow::anyhow!("--m3-balance {}: {e}", path.display()))?;
        let overlay = M3BalanceOverlay::from_toml(&text)
            .map_err(|e| anyhow::anyhow!("--m3-balance {}: {e}", path.display()))?;
        let target = overlay.target.clone();
        return catalog
            .build_balance_mapset(overlay, Some(path.to_path_buf()))
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "--m3-balance {}: target Myth III mapset '{target}' is not available",
                    path.display()
                )
            });
    }
    catalog
        .find_balance_mapset(balance_spec)
        .cloned()
        .ok_or_else(|| {
            anyhow::anyhow!(
                "--m3-balance {balance_spec:?}: balance overlay not found as file or in <mandrake_dir>/{M3_MAPS_SUBDIR}/"
            )
        })
}

pub(crate) fn register_cli_balance_into_catalog(
    catalog: &mut M3MapsetCatalog,
    balance_spec: &str,
) -> anyhow::Result<()> {
    let path = Path::new(balance_spec);
    if !path.is_file() {
        return Ok(());
    }
    let text = std::fs::read_to_string(path)
        .map_err(|e| anyhow::anyhow!("--m3-balance {}: {e}", path.display()))?;
    let overlay = M3BalanceOverlay::from_toml(&text)
        .map_err(|e| anyhow::anyhow!("--m3-balance {}: {e}", path.display()))?;
    let target = overlay.target.clone();
    catalog
        .register_balance_overlay(overlay, Some(path.to_path_buf()))
        .ok_or_else(|| {
            anyhow::anyhow!(
                "--m3-balance {}: target Myth III mapset '{target}' is not available",
                path.display()
            )
        })?;
    Ok(())
}

pub(crate) fn find_map_in_mapset<'a>(
    mapset: &'a M3MapsetEntry,
    query: &str,
) -> Option<&'a M3MpMapEntry> {
    if query.len() == 4
        && let Ok(bytes) = <[u8; 4]>::try_from(query.as_bytes())
    {
        let target = mandrake_common::FourCC::new(bytes);
        if let Some(map) = mapset.maps.iter().find(|m| m.id == target) {
            return Some(map);
        }
    }
    let q = query.to_ascii_lowercase();
    if let Some(map) = mapset
        .maps
        .iter()
        .find(|m| m.name.to_ascii_lowercase() == q)
    {
        return Some(map);
    }
    mapset
        .maps
        .iter()
        .find(|m| m.name.to_ascii_lowercase().contains(&q))
}

pub(crate) fn load_m3_map_for_cli(
    conf_path: Option<&Path>,
    explicit_m3_dir: Option<&Path>,
    mesh_query: &str,
    m3_balance: Option<&str>,
    m2_archive: &TagArchive,
) -> anyhow::Result<LoadedM3InM2> {
    let mandrake_dir = mandrake_dir_for_conf(conf_path)?;
    let sources = discover_m3_assets(&mandrake_dir, explicit_m3_dir);
    let catalog = M3MapsetCatalog::build(sources.clone())
        .map_err(|e| anyhow::anyhow!("Myth III map catalog: {e}"))?;

    let (map, virtual_plugin) = if let Some(bal_spec) = m3_balance {
        let mapset = resolve_cli_balance_mapset(&catalog, bal_spec)?;
        if let Some(ov) = mapset.balance.as_ref() {
            ov.require_valid_m2_units(m2_archive)
                .map_err(|e| anyhow::anyhow!("--m3-balance {bal_spec:?}: {e}"))?;
        }
        let entry = find_map_in_mapset(&mapset, mesh_query).ok_or_else(|| {
            anyhow::anyhow!(
                "Myth III map '{mesh_query}' not found in balance mapset '{}'",
                mapset.display_name
            )
        })?;
        let map = load_m3_in_m2_map_from_catalog(&catalog, &mapset, entry.id, m2_archive)
            .map_err(|e| anyhow::anyhow!("Myth III map '{}' ({}): {e}", entry.name, entry.id))?;
        (map, Some(mapset.plugin))
    } else if let Some((mapset, entry)) = catalog.find_map(mesh_query) {
        let map = load_m3_in_m2_map_from_catalog(&catalog, mapset, entry.id, m2_archive)
            .map_err(|e| anyhow::anyhow!("Myth III map '{}' ({}): {e}", entry.name, entry.id))?;
        (map, Some(mapset.plugin.clone()))
    } else if let Some(base) = sources.base.as_ref() {
        let m3_archive = base
            .open_archive()
            .map_err(|e| anyhow::anyhow!("Myth III base archive: {e}"))?;
        let map = load_m3_in_m2_map_from_archive(
            m3_archive,
            mesh_query,
            m2_archive,
            M3PatchOptions::default(),
        )
        .map_err(|e| anyhow::anyhow!("Myth III map '{mesh_query}': {e}"))?;
        (
            map,
            catalog.stock_mapset().map(|mapset| mapset.plugin.clone()),
        )
    } else {
        anyhow::bail!(
            "Myth III map '{mesh_query}' not found (no Myth III base assets or matching self-contained pack in {})",
            mandrake_dir.join(M3_MAPS_SUBDIR).display()
        );
    };

    let visuals = M3InM2Visuals::from_map(&map);
    info!(
        "Loaded M3-in-M2 map '{}' ({}): {}x{} cells, txst {:?}, detail {:?}, water {:?}, glli {:?}",
        map.mesh_name,
        map.mesh_id,
        map.m3_mesh.mesh.cell_width,
        map.m3_mesh.mesh.cell_height,
        map.m3_mesh.terrain_txst,
        map.m3_mesh.detail_txst,
        map.m3_mesh.media_tag,
        map.m3_mesh.global_lighting_tag,
    );
    Ok(LoadedM3InM2 {
        map,
        visuals,
        virtual_plugin,
    })
}

pub(crate) fn has_m3_virtual_plugin(plugins: &[PluginInfo]) -> bool {
    plugins.iter().any(|p| is_m3_virtual_url(&p.url))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn load_m3_map_for_virtual_plugins(
    conf_path: Option<&Path>,
    explicit_m3_dir: Option<&Path>,
    m3_balance: Option<&str>,
    experimental_enabled: bool,
    mesh_id: mandrake_common::FourCC,
    plugins: &[PluginInfo],
    is_network: bool,
    m2_archive: &TagArchive,
) -> anyhow::Result<Option<LoadedM3InM2>> {
    if !has_m3_virtual_plugin(plugins) {
        return Ok(None);
    }
    let notice = |refusal: &M3VirtualRefusal| {
        if is_network {
            refusal.join_notice_str()
        } else {
            refusal.film_notice_str()
        }
    };
    if !experimental_enabled {
        anyhow::bail!("{}", notice(&M3VirtualRefusal::Disabled));
    }
    let mandrake_dir = mandrake_dir_for_conf(conf_path)?;
    let sources = discover_m3_assets(&mandrake_dir, explicit_m3_dir);
    let mut catalog = M3MapsetCatalog::build(sources)
        .map_err(|e| anyhow::anyhow!("Myth III map catalog: {e}"))?;
    if let Some(bal_spec) = m3_balance {
        register_cli_balance_into_catalog(&mut catalog, bal_spec)?;
    }
    let mapset = match check_m3_rec_plugins(plugins, true, Some(&catalog)) {
        Ok(M3PluginMatch::NotM3) => return Ok(None),
        Ok(M3PluginMatch::Matched(mapset)) => mapset,
        Err(refusal) => anyhow::bail!("{}", notice(&refusal)),
    };
    let map = load_m3_in_m2_map_from_catalog(&catalog, mapset, mesh_id, m2_archive)
        .map_err(|e| anyhow::anyhow!("Myth III map '{mesh_id}': {e}"))?;
    let visuals = M3InM2Visuals::from_map(&map);
    info!(
        "Loaded M3-in-M2 map '{}' ({}) from virtual plugin '{}'",
        map.mesh_name, map.mesh_id, mapset.plugin.name
    );
    Ok(Some(LoadedM3InM2 {
        map,
        visuals,
        virtual_plugin: Some(mapset.plugin.clone()),
    }))
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn run_import_m3_mp_assets_cli(
    source: &Path,
    conf_path: Option<&Path>,
) -> anyhow::Result<()> {
    let mandrake_dir = mandrake_dir_for_conf(conf_path)?;
    let out_path = mandrake_dir
        .join(M3_MAPS_SUBDIR)
        .join(COMPACT_BASE_ARCHIVE_NAME);
    let report = import_m3_mp_assets(source, &out_path).map_err(|e| {
        anyhow::anyhow!(
            "Failed to import Myth III MP assets from {}: {e}",
            source.display()
        )
    })?;
    let mib = report.output_bytes as f64 / (1024.0 * 1024.0);
    println!(
        "Imported Myth III MP assets to {}: {} maps, {} tags, {:.2} MiB ({} bytes), checksum {:#010x}",
        report.out_path.display(),
        report.mesh_count,
        report.tag_count,
        mib,
        report.output_bytes,
        report.virtual_checksum,
    );
    Ok(())
}

pub(crate) fn update_m3_landscape_edits_and_shadows(
    m3_gpu: &mut M3InM2Gpu,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    encoder: &mut wgpu::CommandEncoder,
    sprite_mgr: &ClientSpriteManager,
    edits: &[LandscapeEdit],
    moving_shadows: &[ObjectShadow],
) {
    let media = sprite_mgr.scenery_objects.media.as_deref();
    m3_gpu.update_landscape_edits_and_shadows(
        device,
        queue,
        encoder,
        edits.len(),
        |idx| match &edits[idx] {
            LandscapeEdit::Bloody { point, .. } => M3LandscapeEdit::Bloody { point: *point },
            LandscapeEdit::Footstep { point } => M3LandscapeEdit::Footstep { point: *point },
            LandscapeEdit::Stain(s) => {
                let bitmap = sprite_mgr
                    .corpse_sprites
                    .stains
                    .get(&(s.collection, s.sequence))
                    .and_then(|stain| {
                        let bm = stain.bitmap(s.random)?;
                        Some(M3StainBitmap {
                            width: bm.width,
                            height: bm.height,
                            key_x: bm.key_x,
                            key_y: bm.key_y,
                            mask: &bm.mask,
                            color: &bm.color,
                            color_table: &stain.color_table,
                        })
                    });
                M3LandscapeEdit::Stain {
                    point: [s.point[0], s.point[1]],
                    bitmap,
                }
            }
        },
        moving_shadows.len(),
        |idx| moving_shadows[idx].overlay(),
        |m2_px, m2_py| media.is_some_and(|m| m.coverage.pixel_is_media(m2_px, m2_py)),
    );
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn encode_m3_world<'a>(
    m3_gpu: &M3InM2Gpu,
    device: &wgpu::Device,
    encoder: &mut wgpu::CommandEncoder,
    targets: &WorldTargets<'_>,
    terrain_renderer: &TerrainRenderer,
    billboard_renderer: &BillboardRenderer,
    atlases: SpriteAtlases<'a>,
    billboard_buf: &wgpu::Buffer,
    billboards: &[BillboardInstance],
    sprite_order: &SpritePassOrder,
    fire: Option<&mandrake_render::fire::FireShading>,
    gtao: Option<&mandrake_render::GtaoPass>,
) {
    let m3_targets = M3WorldTargets {
        color: targets.color,
        interface: targets.interface,
        depth: targets.depth,
        color_texture: targets.color_texture,
    };
    m3_gpu.encode_world(
        device,
        encoder,
        &m3_targets,
        terrain_renderer,
        billboard_renderer,
        billboard_buf,
        billboards,
        sprite_order,
        fire,
        gtao,
        |range: Range<u32>,
         exclude_fire: bool,
         f: &mut dyn FnMut(&'a wgpu::BindGroup, Range<u32>)| {
            if exclude_fire {
                atlases.for_each_run_excluding(billboards, range, BILLBOARD_FLAG_FIRE_ANY, f);
            } else {
                atlases.for_each_run(billboards, range, f);
            }
        },
    );
}

#[cfg(all(test, feature = "slow-tests", not(target_arch = "wasm32")))]
#[path = "m3_in_m2_net_tests.rs"]
mod net_tests;

#[cfg(test)]
mod tests {
    #[cfg(feature = "slow-tests")]
    use super::*;

    #[cfg(feature = "slow-tests")]
    use mandrake_common::FourCC;

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn import_m3_mp_assets_cli_writes_only_to_mandrake_dir_not_myth2_dir() {
        use mandrake_common::FourCC;
        use mandrake_tag::{
            MonolithTag, SBMonoHeader, SBTagHeader, encode_c_string, write_monolith,
        };

        let tmp =
            std::env::temp_dir().join(format!("mandrake-client-import-cli-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let m2_dir = tmp.join("myth2");
        let m3_dir = tmp.join("myth3");
        let mandrake_dir = tmp.join("mandrake_portable");
        std::fs::create_dir_all(m2_dir.join("tags")).unwrap();
        std::fs::create_dir_all(m3_dir.join("tags")).unwrap();
        std::fs::create_dir_all(&mandrake_dir).unwrap();

        let mut mesh = vec![0u8; 0x400];
        mesh[0x4c..0x50].copy_from_slice(&(0x0010_0001u32).to_be_bytes());
        let tag = MonolithTag {
            header: SBTagHeader {
                identifier: 0,
                flags: 0,
                tag_type_idx: 0,
                name: encode_c_string("100 Pepper Heights"),
                tag_type: FourCC(*b"mesh"),
                tag_id: FourCC(*b"10ph"),
                tag_data_offset: 0,
                tag_data_size: mesh.len() as i32,
                user_data: 0,
                version: 1,
                destination: 0,
                owner_index: 0,
                signature: SBTagHeader::SIGNATURE,
            },
            data: mesh,
        };
        let header = SBMonoHeader {
            r#type: 3,
            version: 0,
            name: encode_c_string("small"),
            description: [0; 64],
            entry_tag_count: 0,
            tag_list_count: 0,
            checksum: [1, 2, 3, 4],
            flags: 0,
            size: 0,
            header_checksum: [0; 4],
            padding: [0; 4],
            signature: SBMonoHeader::SIG_DNG2,
        };
        std::fs::write(
            m3_dir.join("tags").join("small.tag"),
            write_monolith(&header, &[], &[tag]).unwrap(),
        )
        .unwrap();

        let conf_path = mandrake_dir.join("mandrake.toml");
        std::fs::write(&conf_path, "").unwrap();
        super::run_import_m3_mp_assets_cli(&m3_dir, Some(&conf_path))
            .expect("import MP assets into mandrake dir");

        let imported = mandrake_dir
            .join(super::M3_MAPS_SUBDIR)
            .join(super::COMPACT_BASE_ARCHIVE_NAME);
        assert!(imported.is_file(), "expected {}", imported.display());
        assert!(!m2_dir.join(super::M3_MAPS_SUBDIR).exists());
        assert!(!m2_dir.join("m3_assets").exists());
        assert_eq!(std::fs::read_dir(m2_dir.join("tags")).unwrap().count(), 0);

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
