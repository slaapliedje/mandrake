use crate::clock::Instant;
use crate::myth2_rig::Myth2RenderRig;
pub(crate) use mandrake_sprites::scenery_billboards::*;
use mandrake_tag::{MeshConnectorList, MeshTag};
use tracing::info;

pub(crate) fn refresh_static_scenery(
    rig: &mut Myth2RenderRig,
    mesh_tag: &MeshTag,
    connectors: &MeshConnectorList,
    sim: &mandrake_sim::Simulation,
    local_time: i32,
    camera_eye: [f32; 3],
) {
    let start = Instant::now();
    let (mut billboards, ripples, shadows) = generate_scenery_billboards_with_fire(
        mesh_tag,
        &rig.sprite_mgr,
        local_time,
        SceneryView::new(mesh_tag, camera_eye, &rig.scenery_animator, 0),
        SceneryPart::Static,
        rig.fire.is_some(),
    );
    billboards.extend(generate_connector_billboards(
        mesh_tag,
        connectors,
        &rig.sprite_mgr,
    ));
    if let Some((texels, _)) = &rig.landscape {
        rig.scenery_shadow_rects.extend(changed_shadow_rects(
            &rig.static_shadows,
            &shadows,
            (texels.width, texels.height),
        ));
    }
    rig.scenery_billboards = billboards;
    rig.scenery_ripples = ripples;
    rig.static_shadows = shadows;
    rig.on_static_scenery_rebuilt(mesh_tag);
    rig.static_lights =
        crate::lighting::extract_static_torch_lights(&rig.static_shadows, sim, mesh_tag);
    info!(
        "Scenery changed: {} static billboards rebuilt in {:?}",
        rig.scenery_billboards.len(),
        start.elapsed()
    );
}

fn changed_shadow_rects(
    old: &[ObjectShadow],
    new: &[ObjectShadow],
    (map_w, map_h): (u32, u32),
) -> Vec<mandrake_view::landscape::PixelRect> {
    let old_set: std::collections::HashSet<&ObjectShadow> = old.iter().collect();
    let new_set: std::collections::HashSet<&ObjectShadow> = new.iter().collect();
    let gone = old.iter().filter(|s| !new_set.contains(s));
    let came = new.iter().filter(|s| !old_set.contains(s));
    gone.chain(came)
        .filter_map(|s| s.overlay().pixel_rect(map_w, map_h))
        .collect()
}
