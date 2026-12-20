use crate::hud;
use crate::interface_config::InterfaceConfig;
use crate::minimap;
use crate::region_view::VIEW_BARS;
use crate::ui_scale;
use mandrake_common::FourCC;
use mandrake_sim::Simulation;
use mandrake_tag::collection::CollectionTag;
use mandrake_tag::{InterfaceColorTable, MeshTag, TagArchive};
use std::path::Path;
use tracing::{info, warn};

#[allow(clippy::too_many_arguments)]
pub(crate) fn load_hud_with_metaserver_and_title(
    archive_path: &Path,
    plugins: &[&str],
    metaserver: Option<&str>,
    mesh_data: Option<&[u8]>,
    mesh_tag: &MeshTag,
    title_override: Option<&str>,
    sim: &Simulation,
    map_load_seed: Option<mandrake_math::BungieRng>,
    ((width, height), interface): ((u32, u32), InterfaceConfig),
) -> Option<hud::Hud> {
    let game_dir = archive_path.parent().and_then(Path::parent)?;
    hud::load_for_game(
        game_dir,
        plugins,
        interface.menu_art.plugin_name(),
        metaserver,
        mesh_data,
        mesh_tag,
        title_override,
        sim,
        map_load_seed,
        (width, height),
        (
            interface.control_bar,
            interface.film,
            interface.status_bar_visible,
        ),
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn load_minimap_with_metaserver(
    archive_path: &Path,
    plugins: &[&str],
    interface: Option<&str>,
    metaserver: Option<&str>,
    mesh_data: Option<&[u8]>,
    mesh_tag: &MeshTag,
    sim: &Simulation,
    (width, height): (u32, u32),
) -> Option<minimap::Minimap> {
    let game_dir = archive_path.parent().and_then(Path::parent)?;
    let mesh_flags = mesh_data
        .and_then(|d| d.get(0x4c..0x50))
        .map_or(0, |b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
    let Some(mut mm) = crate::world_view::myth2::minimap_start(sim).and_then(|start| {
        minimap::Minimap::load_with_options(
            game_dir,
            plugins,
            interface,
            metaserver,
            mesh_tag,
            mesh_flags,
            &start,
            (width as i32, height as i32),
        )
    }) else {
        warn!("Overhead map not loaded (no map collection or engine world)");
        return None;
    };
    if mesh_flags & hud::MESH_FLAG_MAP_HIDDEN_AT_START == 0 {
        mm.set_visible(true, 1);
    }
    info!(
        "Overhead map: {}x{} bitmap, window {:?}, explored only {}, zoom {}",
        mm.map.map_w, mm.map.map_h, mm.map.window, mm.map.explored_only, mm.map.zoom
    );
    Some(mm)
}

pub(crate) fn load_minimap_for_m3(
    m3: &crate::m3_in_m2_adapter::LoadedM3InM2,
    mesh_data: Option<&[u8]>,
    sim: &Simulation,
    (width, height): (u32, u32),
) -> Option<minimap::Minimap> {
    let mesh_flags = mesh_data
        .and_then(|d| d.get(0x4c..0x50))
        .map_or(0, |b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
    let start = crate::world_view::myth2::minimap_start(sim)?;
    let img = m3.visuals.overhead_minimap_rgba(&m3.map, 256)?;
    let mut mm = minimap::Minimap::from_rgba(
        &img.rgba,
        img.width,
        img.height,
        mesh_flags,
        &start,
        (width as i32, height as i32),
    )?;
    if mesh_flags & hud::MESH_FLAG_MAP_HIDDEN_AT_START == 0 {
        mm.set_visible(true, 1);
    }
    info!(
        "M3-in-M2 overhead map: {}x{} bitmap, window {:?} (from {})",
        mm.map.map_w,
        mm.map.map_h,
        mm.map.window,
        if m3.map.overhead_map_256.is_some() {
            ".256 overhead tag"
        } else {
            "landscape RGBA"
        }
    );
    Some(mm)
}

pub(crate) fn layout_interface(
    hud: Option<&mut hud::Hud>,
    map: Option<&mut minimap::OverheadMap>,
    ui: &ui_scale::UiScale,
) {
    let (lw, lh) = ui.logical;
    if let Some(hud) = hud {
        hud.layout(lw, lh);
    }
    if let Some(map) = map {
        map.rezoom((lw as i32, lh as i32));
    }
}

pub(crate) fn world_frame(width: u32, height: u32) -> ((i32, i32), (i32, i32)) {
    let (top, bottom) = VIEW_BARS.get();
    ((width as i32, height as i32 - top - bottom), (0, top))
}

pub(crate) fn load_interface_colors_with_metaserver(
    archive_path: &Path,
    archives: &[Option<&TagArchive>],
    plugins: &[&str],
    interface: Option<&str>,
    metaserver: Option<&str>,
) -> Option<InterfaceColorTable> {
    let coll_type = FourCC::new(*b".256");
    let id = mandrake_tag::interface::STANDARD_INTERFACE_COLLECTION;
    let decode = |arc: &TagArchive| -> Option<InterfaceColorTable> {
        let entry = arc.find_tag_by_id(coll_type, id)?;
        let data = arc.get_tag_data(entry).ok()?;
        let coll = CollectionTag::from_bytes(&data).ok()?;
        InterfaceColorTable::from_collection(&coll)
    };

    let mut table = archive_path
        .parent()
        .and_then(Path::parent)
        .and_then(|game_dir| {
            let files = mandrake_tag::engine_interface_tag_files_with_options(
                game_dir, plugins, interface, metaserver,
            );
            let tags = mandrake_tag::TagLookup::open(&files);
            let data = tags.get(coll_type, id)?;
            let coll = CollectionTag::from_bytes(&data).ok()?;
            InterfaceColorTable::from_collection(&coll)
        });
    if table.is_none() {
        table = archives.iter().flatten().find_map(|arc| decode(arc));
    }
    if table.is_none() {
        let vfs = mandrake_common::game_vfs();
        table = ["international small install", "international large install"]
            .iter()
            .filter_map(|name| archive_path.parent().map(|p| p.join(name)))
            .filter(|p| crate::game_files::exists(p))
            .filter_map(|p| TagArchive::open(vfs, &p.to_string_lossy()).ok())
            .find_map(|arc| decode(&arc));
    }

    match &table {
        Some(t) => info!("Loaded {} standard interface colors from 'stin'", t.len()),
        None => warn!("Standard interface collection 'stin' not found; selection frames disabled"),
    }
    table
}
