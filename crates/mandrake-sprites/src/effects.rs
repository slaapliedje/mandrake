//! Finding the tags a map's effects need: particle systems, local projectiles (fire, markers,
//! ambient sources).

use crate::media;
use crate::particles;
use crate::projectile_local;
use mandrake_common::FourCC;
use mandrake_tag::{MeshTag, TagArchive};

pub fn particle_tags(
    small_archive: &TagArchive,
    large_archive: Option<&TagArchive>,
    mesh_tag: &MeshTag,
) -> Option<(particles::ParticleDefinition, FourCC)> {
    let tag = |group: &[u8; 4], id: FourCC| {
        crate::decode::find_tag_data(small_archive, large_archive, *group, id, false)
    };
    let mesh_data = tag(b"mesh", mesh_tag.mesh_id)?;
    let definition = particles::definition_of_mesh(&mesh_data, tag)?;
    let reference = definition.collection_reference;
    let collection = tag(b"core", reference)
        .and_then(|core| Some(FourCC::new(core.get(0..4)?.try_into().ok()?)))
        .filter(|id| !matches!(u32::from_be_bytes(id.0), 0 | 0xffff_ffff))
        .unwrap_or(reference);
    Some((definition, collection))
}

pub fn marker_local_groups(mesh_tag: &MeshTag) -> impl Iterator<Item = FourCC> + '_ {
    mesh_tag
        .palettes
        .iter()
        .filter(|p| p.marker_type == mandrake_tag::mesh::MarkerPaletteEntry::TYPE_WAYPOINT)
        .map(|p| p.tag_id)
}

pub fn fire_local_groups(
    tag: &projectile_local::TagPayload<'_>,
    mesh_tag: &MeshTag,
) -> impl Iterator<Item = FourCC> {
    let fire =
        tag(b"mesh", mesh_tag.mesh_id).is_some_and(|m| m.get(0x4c).is_some_and(|b| b & 1 != 0));
    projectile_local::FIRE_GROUPS
        .into_iter()
        .filter(move |_| fire)
}

pub fn ambient_local_sources(
    small_archive: &TagArchive,
    large_archive: Option<&TagArchive>,
    mesh_tag: &MeshTag,
) -> (
    Option<(projectile_local::AmbientSource, u16)>,
    Option<projectile_local::AmbientSource>,
) {
    let archives: Vec<&TagArchive> = large_archive
        .iter()
        .copied()
        .chain(std::iter::once(small_archive))
        .collect();
    let media_effect = media::MediaLocalEffect::of_mesh(mesh_tag, &archives).map(|e| {
        (
            projectile_local::AmbientSource {
                group: e.group,
                tries: e.tries,
                period: e.period,
            },
            e.chance,
        )
    });
    let splashes = particle_tags(small_archive, large_archive, mesh_tag).and_then(|(d, _)| {
        Some(projectile_local::AmbientSource {
            group: d.splash_group?,
            tries: d.splash_tries,
            period: d.splash_period,
        })
    });
    (media_effect, splashes)
}

pub fn local_projectile_tags<'a>(
    small_archive: &'a TagArchive,
    large_archive: Option<&'a TagArchive>,
) -> impl Fn(&[u8; 4], FourCC) -> Option<Vec<u8>> + 'a {
    move |group, id| crate::decode::find_tag_data(small_archive, large_archive, *group, id, false)
}
