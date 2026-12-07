use anyhow::{Result, bail};
use mandrake_common::FourCC;
use mandrake_tag::m3::{
    GlliTag, GrspSlot, GrspTag, LoliTag, M3AmsoTag, M3EditableLpgrTag, M3EditableMesh,
    M3EditableMonsterTag, M3EditableProjectileGroupTag, M3EditableProjectileTag,
    M3EditableSceneryTag, M3EditableUnitTag, M3JpegTag, M3MediTag, M3MeshTag, M3TempTag, M3TextTag,
    M3WindTag, SkanTag, SkmdTag, SpriTag, TxstStack, TxstTag, TxstTexture,
};
use mandrake_tag::map_action::MeshMapActions;
use mandrake_tag::stli::StringListTag;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MvpTagGroupInfo {
    pub group: FourCC,
    pub label: &'static str,
}

pub const MVP_CREATABLE_GROUPS: &[MvpTagGroupInfo] = &[
    MvpTagGroupInfo {
        group: FourCC(*b"mesh"),
        label: "Mesh (mesh)",
    },
    MvpTagGroupInfo {
        group: FourCC(*b"txst"),
        label: "Texture Stack (txst)",
    },
    MvpTagGroupInfo {
        group: FourCC(*b"glli"),
        label: "Global Light (glli)",
    },
    MvpTagGroupInfo {
        group: FourCC(*b"loli"),
        label: "Local Light (loli)",
    },
    MvpTagGroupInfo {
        group: FourCC(*b"grsp"),
        label: "Ground Sprites (grsp)",
    },
    MvpTagGroupInfo {
        group: FourCC(*b"medi"),
        label: "Media (medi)",
    },
    MvpTagGroupInfo {
        group: FourCC(*b"amso"),
        label: "Ambient Sound (amso)",
    },
    MvpTagGroupInfo {
        group: FourCC(*b"wind"),
        label: "Wind (wind)",
    },
    MvpTagGroupInfo {
        group: FourCC(*b"stli"),
        label: "String List (stli)",
    },
    MvpTagGroupInfo {
        group: FourCC(*b"text"),
        label: "Text (text)",
    },
    MvpTagGroupInfo {
        group: FourCC(*b"temp"),
        label: "Template (temp)",
    },
    MvpTagGroupInfo {
        group: FourCC(*b"unit"),
        label: "Unit (unit)",
    },
    MvpTagGroupInfo {
        group: FourCC(*b"mons"),
        label: "Monster (mons)",
    },
    MvpTagGroupInfo {
        group: FourCC(*b"proj"),
        label: "Projectile (proj)",
    },
    MvpTagGroupInfo {
        group: FourCC(*b"prgr"),
        label: "Projectile Group (prgr)",
    },
    MvpTagGroupInfo {
        group: FourCC(*b"lpgr"),
        label: "Local Projectile Group (lpgr)",
    },
    MvpTagGroupInfo {
        group: FourCC(*b"scen"),
        label: "Scenery (scen)",
    },
];

pub fn group_display_name(group: FourCC) -> &'static str {
    match &group.0 {
        b"mesh" => "Mesh",
        b"txst" => "Texture Stack",
        b"glli" => "Global Light",
        b"loli" => "Local Light",
        b"grsp" => "Ground Sprites",
        b"medi" => "Media",
        b"amso" => "Ambient Sound",
        b"wind" => "Wind",
        b"stli" => "String List",
        b"text" => "Text",
        b"temp" => "Template",
        b"unit" => "Unit",
        b"mons" => "Monster",
        b"scen" => "Scenery",
        b"proj" => "Projectile",
        b"prgr" => "Projectile Group",
        b"lpgr" => "Local Projectile Group",
        b"skmd" => "Skeletal Model",
        b"skan" => "Skeletal Animation",
        b"soun" => "Sound",
        b"soli" => "Sound List",
        b"jpeg" => "JPEG Image",
        b"spri" => "Sprite",
        b"part" => "Particle System",
        b"meef" => "Mesh Effect",
        b"obje" => "Object",
        b"phys" => "Physics",
        b"ligh" => "Lightning",
        b"form" => "Formation",
        b"obpc" => "Observer Constants",
        b"arti" => "Artifact",
        b"conn" => "Connector",
        b".256" => "Collection (.256)",
        b"core" => "Collection Reference",
        b"pref" => "Preferences",
        _ => "Tag",
    }
}

pub fn default_tag_version(group: FourCC) -> i16 {
    match &group.0 {
        b"mesh" => 11,
        b"unit" | b"scen" | b"proj" => 2,
        _ => 1,
    }
}

pub fn validate_fourcc_input(raw: &str) -> std::result::Result<FourCC, String> {
    let bytes = raw.as_bytes();
    if bytes.len() != 4 {
        return Err(format!(
            "Tag ID must be exactly 4 ASCII characters (got {})",
            bytes.len()
        ));
    }
    if !bytes.iter().all(|b| b.is_ascii_graphic() || *b == b' ') {
        return Err("Tag ID must contain only printable ASCII characters".to_owned());
    }
    let arr: [u8; 4] = [bytes[0], bytes[1], bytes[2], bytes[3]];
    let val = u32::from_be_bytes(arr);
    if val == 0 || val == u32::MAX {
        return Err("Tag ID cannot be empty or reserved".to_owned());
    }
    Ok(FourCC(arr))
}

pub fn default_payload_for_group(group: FourCC, name: &str) -> Result<Vec<u8>> {
    match &group.0 {
        b"mesh" => {
            let mesh = M3EditableMesh::new_flat(2, 2)?;
            Ok(mesh.to_bytes()?)
        }
        b"glli" => {
            let glli = GlliTag {
                colors: [
                    [0x4000, 0x4000, 0x4800, 0xffff],
                    [0xd000, 0xc800, 0xb800, 0xffff],
                    [0x3000, 0x3800, 0x4400, 0xffff],
                    [0x2000, 0x2000, 0x2400, 0xffff],
                ],
                vectors: [0, 32768, 56756, 0, -32768, 56756],
                extension: None,
            };
            Ok(glli.to_bytes())
        }
        b"loli" => {
            let loli = LoliTag {
                flags: 0,
                words: [0; 22],
                extension: None,
            };
            Ok(loli.to_bytes())
        }
        b"grsp" => {
            let empty_slot = || GrspSlot {
                sprite_or_model_tag: None,
                density: 0,
                mask_filename: String::new(),
                mask_jfif: Vec::new(),
            };
            let grsp = GrspTag {
                slots: [empty_slot(), empty_slot(), empty_slot(), empty_slot()],
            };
            Ok(grsp.to_bytes()?)
        }
        b"txst" => {
            let width = 16u16;
            let height = 16u16;
            let rgb = vec![0x64u8; usize::from(width) * usize::from(height) * 3];
            let tex = TxstTexture::encode_jpeg_rgb(width, height, &rgb, 85)?;
            let txst = TxstTag {
                stacks: vec![TxstStack {
                    flags: 0,
                    textures: vec![tex],
                }],
            };
            Ok(txst.to_bytes()?)
        }
        b"medi" => Ok(M3MediTag::default().to_bytes()),
        b"amso" => Ok(M3AmsoTag::default().to_bytes()),
        b"wind" => Ok(M3WindTag::default().to_bytes()),
        b"stli" => {
            let strings = if name.trim().is_empty() {
                Vec::new()
            } else {
                vec![name.trim().to_owned()]
            };
            Ok(StringListTag { strings }.to_bytes())
        }
        b"text" => Ok(M3TextTag::default().to_bytes()),
        b"temp" => Ok(M3TempTag::default().to_bytes()),
        b"unit" => Ok(M3EditableUnitTag::default().to_bytes()),
        b"mons" => Ok(M3EditableMonsterTag::default().to_bytes()),
        b"proj" => Ok(M3EditableProjectileTag::default().to_bytes()),
        b"prgr" => Ok(M3EditableProjectileGroupTag::default().to_bytes()),
        b"lpgr" => Ok(M3EditableLpgrTag::default().to_bytes()),
        b"scen" => Ok(M3EditableSceneryTag::default().to_bytes()),
        _ => bail!(
            "Creating default payloads for '{}' tags is not supported yet",
            group
        ),
    }
}

#[derive(Clone, Debug)]
pub struct DecodedPreview {
    pub label: String,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Clone, Debug, Default)]
pub struct TagInspection {
    pub summary_lines: Vec<(String, String)>,
    pub referenced_tags: Vec<(FourCC, FourCC, String)>,
    pub text_body: Option<String>,
    pub previews: Vec<DecodedPreview>,
    pub parse_error: Option<String>,
}

fn push_ref(
    refs: &mut Vec<(FourCC, FourCC, String)>,
    group: &[u8; 4],
    id: Option<FourCC>,
    label: &str,
) {
    if let Some(id) = id {
        refs.push((FourCC(*group), id, label.to_owned()));
    }
}

pub fn inspect_tag(group: FourCC, data: &[u8]) -> TagInspection {
    let mut out = TagInspection::default();
    match &group.0 {
        b"mesh" => match M3MeshTag::from_bytes(data) {
            Ok(mesh) => {
                let h = &mesh.header;
                out.summary_lines.push((
                    "Submeshes".to_owned(),
                    format!("{} x {}", mesh.mesh.submesh_w, mesh.mesh.submesh_h),
                ));
                out.summary_lines.push((
                    "Cells".to_owned(),
                    format!(
                        "{} x {} ({} total)",
                        mesh.mesh.cell_width, mesh.mesh.cell_height, mesh.mesh.total_cells
                    ),
                ));
                out.summary_lines.push((
                    "Starting Teams".to_owned(),
                    h.starting_locations.to_string(),
                ));
                out.summary_lines.push((
                    "Edge Margins (L/T/R/B)".to_owned(),
                    format!(
                        "{}, {}, {}, {}",
                        h.edge_margins[0], h.edge_margins[1], h.edge_margins[2], h.edge_margins[3]
                    ),
                ));
                out.summary_lines
                    .push(("Flags".to_owned(), format!("{:#010x}", h.flags)));
                out.summary_lines.push((
                    "Marker Palettes".to_owned(),
                    mesh.mesh.palettes.len().to_string(),
                ));
                out.summary_lines
                    .push(("Markers".to_owned(), mesh.mesh.markers.len().to_string()));
                if let Ok(actions) = MeshMapActions::from_mesh_bytes(data) {
                    out.summary_lines
                        .push(("Map Actions".to_owned(), actions.actions.len().to_string()));
                }

                push_ref(
                    &mut out.referenced_tags,
                    b"txst",
                    h.terrain_txst,
                    "Terrain Colormap",
                );
                push_ref(
                    &mut out.referenced_tags,
                    b"txst",
                    h.detail_txst,
                    "Detail Texture",
                );
                push_ref(
                    &mut out.referenced_tags,
                    b"glli",
                    h.global_lighting_tag,
                    "Global Light",
                );
                push_ref(
                    &mut out.referenced_tags,
                    b"grsp",
                    h.ground_sprites_tag,
                    "Ground Sprites",
                );
                push_ref(&mut out.referenced_tags, b"medi", h.media_tag, "Media");
                push_ref(&mut out.referenced_tags, b"part", h.weather_tag, "Weather");
                push_ref(
                    &mut out.referenced_tags,
                    b"amso",
                    h.ambient_sound_tag,
                    "Ambient Sound",
                );
                push_ref(&mut out.referenced_tags, b"wind", h.wind_tag, "Wind");
                push_ref(
                    &mut out.referenced_tags,
                    b"stli",
                    h.string_list_tag,
                    "String List",
                );
                push_ref(
                    &mut out.referenced_tags,
                    b"stli",
                    h.hints_stli,
                    "Hints String List",
                );
                push_ref(
                    &mut out.referenced_tags,
                    b"text",
                    h.journal_text_tag,
                    "Journal Text",
                );
                push_ref(&mut out.referenced_tags, b"mesh", h.next_mesh, "Next Mesh");
                push_ref(
                    &mut out.referenced_tags,
                    b"jpeg",
                    h.victory_jpeg,
                    "Victory Image",
                );
                push_ref(
                    &mut out.referenced_tags,
                    b"jpeg",
                    h.defeat_jpeg,
                    "Defeat Image",
                );
                push_ref(
                    &mut out.referenced_tags,
                    b"text",
                    h.victory_text,
                    "Victory Text",
                );
                push_ref(
                    &mut out.referenced_tags,
                    b"text",
                    h.defeat_text,
                    "Defeat Text",
                );
            }
            Err(e) => out.parse_error = Some(e.to_string()),
        },
        b"txst" => match TxstTag::from_bytes(data) {
            Ok(txst) => {
                let total_textures: usize = txst.stacks.iter().map(|s| s.textures.len()).sum();
                out.summary_lines
                    .push(("Stacks".to_owned(), txst.stacks.len().to_string()));
                out.summary_lines
                    .push(("Total Textures".to_owned(), total_textures.to_string()));
                for (si, stack) in txst.stacks.iter().enumerate().take(8) {
                    if let Some(tex) = stack.textures.first() {
                        out.summary_lines.push((
                            format!("Stack {si}"),
                            format!(
                                "{}x{} {:?} ({} layer(s), {} bytes)",
                                tex.width,
                                tex.height,
                                tex.format,
                                stack.textures.len(),
                                tex.data.len()
                            ),
                        ));
                        if out.previews.len() < 4
                            && tex.width > 0
                            && tex.height > 0
                            && let Ok(rgba) = tex.decode_rgba()
                        {
                            out.previews.push(DecodedPreview {
                                label: format!(
                                    "Stack {si} ({}x{}, {:?})",
                                    tex.width, tex.height, tex.format
                                ),
                                width: u32::from(tex.width),
                                height: u32::from(tex.height),
                                rgba,
                            });
                        }
                    }
                }
            }
            Err(e) => out.parse_error = Some(e.to_string()),
        },
        b"glli" => match GlliTag::from_bytes(data) {
            Ok(glli) => {
                for (i, c) in glli.colors.iter().enumerate() {
                    out.summary_lines.push((
                        format!("Color {i} (RGBA16)"),
                        format!("[{}, {}, {}, {}]", c[0], c[1], c[2], c[3]),
                    ));
                }
                out.summary_lines.push((
                    "Primary Vector".to_owned(),
                    format!(
                        "({}, {}, {})",
                        glli.vectors[0], glli.vectors[1], glli.vectors[2]
                    ),
                ));
                out.summary_lines.push((
                    "Secondary Vector".to_owned(),
                    format!(
                        "({}, {}, {})",
                        glli.vectors[3], glli.vectors[4], glli.vectors[5]
                    ),
                ));
                if let Some(ext) = glli.extension {
                    out.summary_lines
                        .push(("Extension".to_owned(), format!("{ext:#010x}")));
                }
            }
            Err(e) => out.parse_error = Some(e.to_string()),
        },
        b"loli" => match LoliTag::from_bytes(data) {
            Ok(loli) => {
                out.summary_lines
                    .push(("Flags".to_owned(), format!("{:#010x}", loli.flags)));
                out.summary_lines.push((
                    "Format".to_owned(),
                    if loli.extension.is_some() {
                        "Extended (60 bytes)".to_owned()
                    } else {
                        "Base (48 bytes)".to_owned()
                    },
                ));
            }
            Err(e) => out.parse_error = Some(e.to_string()),
        },
        b"grsp" => match GrspTag::from_bytes(data) {
            Ok(grsp) => {
                for (i, slot) in grsp.slots.iter().enumerate() {
                    let tag_label = slot
                        .sprite_or_model_tag
                        .map_or_else(|| "None".to_owned(), |id| id.to_string());
                    out.summary_lines.push((
                        format!("Slot {i}"),
                        format!(
                            "tag={tag_label}, density={}, mask={} bytes ({})",
                            slot.density,
                            slot.mask_jfif.len(),
                            if slot.mask_filename.is_empty() {
                                "no filename"
                            } else {
                                &slot.mask_filename
                            }
                        ),
                    ));
                    if let Ok(Some(mask)) = slot.decode_density_mask() {
                        let mut rgba = Vec::with_capacity(mask.pixels.len() * 4);
                        for v in mask.pixels {
                            rgba.extend_from_slice(&[v, v, v, 255]);
                        }
                        out.previews.push(DecodedPreview {
                            label: format!(
                                "Slot {i} Density Mask ({}x{})",
                                mask.width, mask.height
                            ),
                            width: u32::from(mask.width),
                            height: u32::from(mask.height),
                            rgba,
                        });
                    }
                }
            }
            Err(e) => out.parse_error = Some(e.to_string()),
        },
        b"medi" => match M3MediTag::from_bytes(data) {
            Ok(medi) => {
                out.summary_lines
                    .push(("Flags".to_owned(), format!("{:#010x}", medi.flags)));
                out.summary_lines.push((
                    "Opacity (min / max / depth)".to_owned(),
                    format!(
                        "{} / {} / {}",
                        medi.min_opacity, medi.max_opacity, medi.max_opacity_depth
                    ),
                ));
                out.summary_lines.push((
                    "Reflection Tint Fraction".to_owned(),
                    medi.reflection_tint_fraction.to_string(),
                ));
                out.summary_lines.push((
                    "Reflection Transparency".to_owned(),
                    medi.reflection_transparency.to_string(),
                ));
                push_ref(
                    &mut out.referenced_tags,
                    b"txst",
                    medi.texture_stack,
                    "Surface Texture Stack",
                );
                push_ref(
                    &mut out.referenced_tags,
                    b"lpgr",
                    medi.surface_effect_lpgr,
                    "Surface Effect LPGR",
                );
            }
            Err(e) => out.parse_error = Some(e.to_string()),
        },
        b"amso" => match M3AmsoTag::from_bytes(data) {
            Ok(amso) => {
                out.summary_lines
                    .push(("Flags".to_owned(), format!("{:#010x}", amso.flags)));
                out.summary_lines.push((
                    "Radius (inner / outer)".to_owned(),
                    format!("{} / {}", amso.inner_radius, amso.outer_radius),
                ));
                out.summary_lines.push((
                    "Period (lower / delta)".to_owned(),
                    format!("{} / {}", amso.period_lower_bound, amso.period_delta),
                ));
                for (i, &snd) in amso.sound_tags.iter().enumerate() {
                    push_ref(
                        &mut out.referenced_tags,
                        b"soun",
                        snd,
                        &format!("Sound {i}"),
                    );
                }
            }
            Err(e) => out.parse_error = Some(e.to_string()),
        },
        b"wind" => match M3WindTag::from_bytes(data) {
            Ok(wind) => {
                out.summary_lines
                    .push(("Flags".to_owned(), format!("{:#010x}", wind.flags)));
                out.summary_lines.push((
                    "Velocity Lower".to_owned(),
                    format!("{:?}", wind.velocity_lower_bound),
                ));
                out.summary_lines.push((
                    "Velocity Delta".to_owned(),
                    format!("{:?}", wind.velocity_delta),
                ));
                out.summary_lines.push((
                    "Max Adjustment / Tick".to_owned(),
                    wind.maximum_adjustment_per_tick.to_string(),
                ));
            }
            Err(e) => out.parse_error = Some(e.to_string()),
        },
        b"stli" => match StringListTag::from_bytes(data) {
            Ok(stli) => {
                out.summary_lines
                    .push(("Strings".to_owned(), stli.len().to_string()));
                let numbered: Vec<String> = stli
                    .strings
                    .iter()
                    .enumerate()
                    .map(|(i, s)| format!("[{i}] {s}"))
                    .collect();
                out.text_body = Some(numbered.join("\n"));
            }
            Err(e) => out.parse_error = Some(e.to_string()),
        },
        b"text" => {
            let parsed = M3TextTag::from_bytes(data);
            out.summary_lines
                .push(("Characters".to_owned(), parsed.text.len().to_string()));
            out.text_body = Some(parsed.text);
        }
        b"temp" => {
            let parsed = M3TempTag::from_bytes(data);
            out.summary_lines
                .push(("Characters".to_owned(), parsed.text.len().to_string()));
            out.text_body = Some(parsed.text);
        }
        b"jpeg" => match M3JpegTag::from_bytes(data) {
            Ok(jpeg) => {
                if let Ok((w, h)) = jpeg.dimensions() {
                    out.summary_lines
                        .push(("Dimensions".to_owned(), format!("{w} x {h}")));
                }
                if let Ok(decoded) = jpeg.decode_rgba() {
                    out.previews.push(DecodedPreview {
                        label: format!("JPEG ({}x{})", decoded.width, decoded.height),
                        width: u32::from(decoded.width),
                        height: u32::from(decoded.height),
                        rgba: decoded.pixels,
                    });
                }
            }
            Err(e) => out.parse_error = Some(e.to_string()),
        },
        b"skmd" => match SkmdTag::from_bytes(data) {
            Ok(skmd) => {
                out.summary_lines
                    .push(("Parts".to_owned(), skmd.parts.len().to_string()));
                push_ref(
                    &mut out.referenced_tags,
                    b"skan",
                    skmd.skan_tag,
                    "Animation",
                );
                for (i, part) in skmd.parts.iter().enumerate() {
                    push_ref(
                        &mut out.referenced_tags,
                        b"txst",
                        part.texture_stack,
                        &format!("Part {i} Texture"),
                    );
                }
            }
            Err(e) => out.parse_error = Some(e.to_string()),
        },
        b"skan" => match SkanTag::from_bytes(data) {
            Ok(skan) => {
                out.summary_lines
                    .push(("Animations".to_owned(), skan.animations.len().to_string()));
                out.summary_lines
                    .push(("States".to_owned(), skan.states.len().to_string()));
            }
            Err(e) => out.parse_error = Some(e.to_string()),
        },
        b"spri" => match SpriTag::from_bytes(data) {
            Ok(spri) => {
                out.summary_lines
                    .push(("Layers".to_owned(), spri.layers.len().to_string()));
                out.summary_lines
                    .push(("Animations".to_owned(), spri.animations.len().to_string()));
                for (i, layer) in spri.layers.iter().enumerate() {
                    push_ref(
                        &mut out.referenced_tags,
                        b"txst",
                        layer.texture_stack,
                        &format!("Layer {i} Texture"),
                    );
                }
            }
            Err(e) => out.parse_error = Some(e.to_string()),
        },
        b"unit" => match M3EditableUnitTag::from_bytes(data) {
            Ok(unit) => {
                out.summary_lines
                    .push(("Flags".to_owned(), format!("{:#010x}", unit.flags)));
                out.summary_lines.push((
                    "Primary Color (RGB16)".to_owned(),
                    format!(
                        "[{}, {}, {}]",
                        unit.primary_color[0], unit.primary_color[1], unit.primary_color[2]
                    ),
                ));
                out.summary_lines.push((
                    "Secondary Color (RGB16)".to_owned(),
                    format!(
                        "[{}, {}, {}]",
                        unit.secondary_color[0], unit.secondary_color[1], unit.secondary_color[2]
                    ),
                ));
                let set_slots = unit.txst_slots.iter().filter(|s| s.is_some()).count();
                out.summary_lines.push((
                    "Texture Slots".to_owned(),
                    format!("{set_slots} / {}", M3EditableUnitTag::TXST_SLOT_COUNT),
                ));
                push_ref(
                    &mut out.referenced_tags,
                    b"mons",
                    unit.monster_tag,
                    "Monster",
                );
                for (i, &slot) in unit.txst_slots.iter().enumerate() {
                    push_ref(
                        &mut out.referenced_tags,
                        b"txst",
                        slot,
                        &format!("Texture Slot {i}"),
                    );
                }
            }
            Err(e) => out.parse_error = Some(e.to_string()),
        },
        b"mons" => match M3EditableMonsterTag::from_bytes(data) {
            Ok(mons) => {
                out.summary_lines
                    .push(("Flags".to_owned(), format!("{:#010x}", mons.flags)));
                out.summary_lines
                    .push(("Sight Range".to_owned(), mons.sight_range.to_string()));
                out.summary_lines
                    .push(("Movement Speed".to_owned(), mons.movement_speed.to_string()));
                out.summary_lines
                    .push(("Turn Rate".to_owned(), mons.turn_rate.to_string()));
                out.summary_lines.push((
                    "Radius / Height".to_owned(),
                    format!("{} / {}", mons.radius, mons.height),
                ));
                out.summary_lines.push((
                    "Active Attacks".to_owned(),
                    format!(
                        "{} / {}",
                        mons.clamped_attack_count(),
                        M3EditableMonsterTag::MAX_ATTACKS
                    ),
                ));
                let impassable = mons
                    .terrain_speed_factors
                    .iter()
                    .filter(|&&sf| sf == 0)
                    .count();
                out.summary_lines.push((
                    "Impassable Terrains".to_owned(),
                    format!(
                        "{impassable} / {}",
                        M3EditableMonsterTag::TERRAIN_TYPE_COUNT
                    ),
                ));
                out.summary_lines.push((
                    "Max Ammo / Max Mana".to_owned(),
                    format!("{} / {}", mons.max_ammo, mons.max_mana),
                ));
                push_ref(
                    &mut out.referenced_tags,
                    b"skmd",
                    mons.skmd_tag,
                    "Skeletal Model",
                );
                push_ref(&mut out.referenced_tags, b"obje", mons.object_tag, "Object");
                push_ref(
                    &mut out.referenced_tags,
                    b"lpgr",
                    mons.lpgr_tag,
                    "Local Group",
                );
                push_ref(
                    &mut out.referenced_tags,
                    b"proj",
                    mons.proj_ammo,
                    "Ammo Projectile",
                );
                push_ref(
                    &mut out.referenced_tags,
                    b"prgr",
                    mons.prgr_exploding,
                    "Exploding Group",
                );
                push_ref(
                    &mut out.referenced_tags,
                    b"prgr",
                    mons.prgr_dying,
                    "Dying Group",
                );
                push_ref(
                    &mut out.referenced_tags,
                    b"prgr",
                    mons.prgr_melee_death,
                    "Melee Death Group",
                );
                for (i, atk) in mons
                    .attacks
                    .iter()
                    .take(mons.clamped_attack_count())
                    .enumerate()
                {
                    push_ref(
                        &mut out.referenced_tags,
                        b"proj",
                        atk.projectile_tag,
                        &format!("Attack {} Projectile", i + 1),
                    );
                }
                for (i, &stli) in mons.stli_refs.iter().enumerate() {
                    push_ref(
                        &mut out.referenced_tags,
                        b"stli",
                        stli,
                        &format!("String List {i}"),
                    );
                }
                for (i, &prgr) in mons.extra_prgr_refs.iter().enumerate() {
                    push_ref(
                        &mut out.referenced_tags,
                        b"prgr",
                        prgr,
                        &format!("Extra Group {i}"),
                    );
                }
                for (i, &soun) in mons.sound_tags.iter().enumerate() {
                    push_ref(
                        &mut out.referenced_tags,
                        b"soun",
                        soun,
                        &format!("Sound {i}"),
                    );
                }
            }
            Err(e) => out.parse_error = Some(e.to_string()),
        },
        b"proj" => match M3EditableProjectileTag::from_bytes(data) {
            Ok(proj) => {
                out.summary_lines
                    .push(("Flags".to_owned(), format!("{:#010x}", proj.flags)));
                out.summary_lines.push((
                    "Class / Carry Class".to_owned(),
                    format!("{} / {}", proj.class, proj.carry_class),
                ));
                out.summary_lines.push((
                    "Speed (base ± delta)".to_owned(),
                    format!("{} ± {}", proj.speed, proj.speed_delta),
                ));
                out.summary_lines.push((
                    "Lifespan (base ± delta)".to_owned(),
                    format!("{} ± {}", proj.lifespan, proj.lifespan_delta),
                ));
                out.summary_lines.push((
                    "Damage".to_owned(),
                    format!(
                        "type={}, amount {} ± {}, radius {} ± {}",
                        proj.damage.damage_type,
                        proj.damage.damage_min,
                        proj.damage.damage_delta,
                        proj.damage.radius_min,
                        proj.damage.radius_delta
                    ),
                ));
                push_ref(&mut out.referenced_tags, b"skmd", proj.visual_tag, "Visual");
                push_ref(&mut out.referenced_tags, b"obje", proj.object_tag, "Object");
                push_ref(
                    &mut out.referenced_tags,
                    b"prgr",
                    proj.detonation_group,
                    "Detonation Group",
                );
                push_ref(
                    &mut out.referenced_tags,
                    b"ligh",
                    proj.lightning_tag,
                    "Lightning",
                );
                push_ref(
                    &mut out.referenced_tags,
                    b"proj",
                    proj.secondary_projectile,
                    "Secondary Projectile",
                );
                push_ref(
                    &mut out.referenced_tags,
                    b"prgr",
                    proj.secondary_group,
                    "Secondary Group",
                );
                push_ref(
                    &mut out.referenced_tags,
                    b"prgr",
                    proj.prgr_7c,
                    "Extra Group",
                );
                push_ref(
                    &mut out.referenced_tags,
                    b"txst",
                    proj.txst_64,
                    "Primary Texture Stack",
                );
                push_ref(
                    &mut out.referenced_tags,
                    b"txst",
                    proj.texture_stack,
                    "Effect Texture Stack",
                );
                push_ref(
                    &mut out.referenced_tags,
                    b"arti",
                    proj.artifact_tag,
                    "Artifact",
                );
                push_ref(
                    &mut out.referenced_tags,
                    b"lpgr",
                    proj.lpgr_tag,
                    "Local Group",
                );
                for (i, &snd) in proj.sounds.iter().enumerate() {
                    push_ref(
                        &mut out.referenced_tags,
                        b"soun",
                        snd,
                        &format!("Sound {i}"),
                    );
                }
            }
            Err(e) => out.parse_error = Some(e.to_string()),
        },
        b"prgr" => match M3EditableProjectileGroupTag::from_bytes(data) {
            Ok(prgr) => {
                out.summary_lines
                    .push(("Flags".to_owned(), format!("{:#010x}", prgr.flags)));
                out.summary_lines.push((
                    "Parts".to_owned(),
                    format!(
                        "{} / {}",
                        prgr.part_count(),
                        M3EditableProjectileGroupTag::MAX_PARTS
                    ),
                ));
                push_ref(
                    &mut out.referenced_tags,
                    b"meef",
                    prgr.mesh_effect,
                    "Mesh Effect",
                );
                push_ref(&mut out.referenced_tags, b"soun", prgr.sound, "Sound");
                push_ref(
                    &mut out.referenced_tags,
                    b"lpgr",
                    prgr.local_group,
                    "Local Group",
                );
                for (i, part) in prgr.parts.iter().enumerate() {
                    push_ref(
                        &mut out.referenced_tags,
                        b"proj",
                        part.projectile_tag,
                        &format!("Part {i} Projectile"),
                    );
                    push_ref(
                        &mut out.referenced_tags,
                        b"proj",
                        part.alt_projectile_tag,
                        &format!("Part {i} Alt Projectile"),
                    );
                }
            }
            Err(e) => out.parse_error = Some(e.to_string()),
        },
        b"lpgr" => match M3EditableLpgrTag::from_bytes(data) {
            Ok(lpgr) => {
                out.summary_lines
                    .push(("Flags".to_owned(), format!("{:#010x}", lpgr.flags)));
                out.summary_lines.push((
                    "Scale (base ± delta)".to_owned(),
                    format!("{} ± {}", lpgr.scale_base, lpgr.scale_delta),
                ));
                out.summary_lines.push((
                    "Target Count (base ± delta)".to_owned(),
                    format!("{} ± {}", lpgr.target_count_base, lpgr.target_count_delta),
                ));
                out.summary_lines.push((
                    "Initial Radius (base ± delta)".to_owned(),
                    format!(
                        "{} ± {}",
                        lpgr.initial_radius_base, lpgr.initial_radius_delta
                    ),
                ));
                out.summary_lines.push((
                    "Lifespan (base ± delta)".to_owned(),
                    format!("{} ± {}", lpgr.lifespan_base, lpgr.lifespan_delta),
                ));
                out.summary_lines.push((
                    "Duration (base ± delta)".to_owned(),
                    format!("{} ± {}", lpgr.duration_base, lpgr.duration_delta),
                ));
                push_ref(&mut out.referenced_tags, b"spri", lpgr.sprite_tag, "Sprite");
                push_ref(
                    &mut out.referenced_tags,
                    b"phys",
                    lpgr.physics_tag,
                    "Physics",
                );
                push_ref(
                    &mut out.referenced_tags,
                    b"lpgr",
                    lpgr.next_lpgr_tag,
                    "Next LPGR",
                );
                push_ref(
                    &mut out.referenced_tags,
                    b"loli",
                    lpgr.local_light_tag,
                    "Local Light",
                );
            }
            Err(e) => out.parse_error = Some(e.to_string()),
        },
        b"scen" => match M3EditableSceneryTag::from_bytes(data) {
            Ok(scen) => {
                out.summary_lines
                    .push(("Flags".to_owned(), format!("{:#010x}", scen.flags)));
                out.summary_lines.push((
                    "Sequences (intact / destroyed)".to_owned(),
                    format!(
                        "{} / {}",
                        scen.sequence_index, scen.destroyed_sequence_index
                    ),
                ));
                for (i, &skmd) in scen.skmd_tags.iter().enumerate() {
                    let label = match i {
                        0 => "Intact Model",
                        1 => "Destroyed Model",
                        _ => "Extra Model",
                    };
                    push_ref(&mut out.referenced_tags, b"skmd", skmd, label);
                }
                push_ref(&mut out.referenced_tags, b"obje", scen.object_tag, "Object");
                push_ref(
                    &mut out.referenced_tags,
                    b"proj",
                    scen.projectile_tag,
                    "Projectile",
                );
                for (i, &prgr) in scen.prgr_tags.iter().enumerate() {
                    let label = match i {
                        0 => "Impact Group",
                        1 => "Destroyed Group",
                        2 => "Extra Group 3",
                        _ => "Extra Group 4",
                    };
                    push_ref(&mut out.referenced_tags, b"prgr", prgr, label);
                }
            }
            Err(e) => out.parse_error = Some(e.to_string()),
        },
        _ => {
            out.summary_lines
                .push(("Payload Size".to_owned(), format!("{} bytes", data.len())));
        }
    }
    out
}
