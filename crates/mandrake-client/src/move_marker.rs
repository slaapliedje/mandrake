//! Move markers: the drawing and timing are in mandrake_sprites::move_marker, re-exported here;
//! loading the interface collection their sprites come from opens tag files, so it stays here.

use std::path::Path;

use mandrake_common::FourCC;
use mandrake_tag::{CollectionTag, TagLookup};

pub use mandrake_sprites::move_marker::*;

pub fn load_interface_collection_with_options(
    game_dir: &Path,
    plugins: &[&str],
    interface: Option<&str>,
    metaserver: Option<&str>,
) -> Option<CollectionTag> {
    let tags = TagLookup::open(&mandrake_tag::engine_interface_tag_files_with_options(
        game_dir, plugins, interface, metaserver,
    ));
    let inte = tags.get(
        FourCC(*b"inte"),
        mandrake_tag::interface::STANDARD_INTERFACE_DEFINITION,
    )?;
    let id = mandrake_tag::interface::InterfaceDefinition::from_bytes(&inte)
        .ok()?
        .collection?;
    CollectionTag::from_bytes(&tags.get(FourCC(*b".256"), id)?).ok()
}
