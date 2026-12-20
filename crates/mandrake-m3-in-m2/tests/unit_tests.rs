use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use mandrake_common::FourCC;
use mandrake_m3_in_m2::*;
use mandrake_tag::m3::{
    M3_DAMAGE_TYPE_FIRE, M3_MARKER_TYPE_LOCAL_PROJ_GROUP, M3_MARKER_TYPE_PROJECTILE,
    M3EditableMonsterAttack, M3EditableMonsterTag, M3EditableProjectileGroupPart,
    M3EditableProjectileGroupTag, M3EditableProjectileTag, M3MediTag, M3SceneryTag, M3TextTag,
    M3UnitTag,
};
use mandrake_tag::mesh::{MediaCoverage, MeshLod};
use mandrake_tag::{
    MarkerEntry, MarkerPaletteEntry, MeshHeightMode, MeshTag, MonolithTag, SBMonoHeader,
    SBTagHeader, TagArchive, encode_c_string, write_monolith,
};

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "mandrake_m3_in_m2_{label}_{}_{n}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn make_tag(group: &[u8; 4], id: &[u8; 4], name: &str, data: &[u8]) -> MonolithTag {
    MonolithTag {
        header: SBTagHeader {
            identifier: 0,
            flags: 0,
            tag_type_idx: 0,
            name: encode_c_string(name),
            tag_type: FourCC(*group),
            tag_id: FourCC(*id),
            tag_data_offset: 0,
            tag_data_size: data.len() as i32,
            user_data: 0,
            version: 1,
            destination: 0,
            owner_index: 0,
            signature: SBTagHeader::SIGNATURE,
        },
        data: data.to_vec(),
    }
}

fn write_test_archive(path: &Path, archive_type: i16, name: &str, tags: &[MonolithTag]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let header = SBMonoHeader {
        r#type: archive_type,
        version: 0,
        name: encode_c_string(name),
        description: [0; 64],
        entry_tag_count: 0,
        tag_list_count: 0,
        checksum: [0x12, 0x34, 0x56, 0x78],
        flags: 0,
        size: 0,
        header_checksum: [0; 4],
        padding: [0; 4],
        signature: SBMonoHeader::SIG_DNG2,
    };
    let bytes = write_monolith(&header, &[], tags).expect("write monolith");
    fs::write(path, bytes).expect("write file");
}

fn make_m3_scen_bytes(flags: u32) -> Vec<u8> {
    let mut raw = vec![0u8; M3SceneryTag::SIZE];
    raw[0..4].copy_from_slice(&flags.to_be_bytes());
    raw[0x04..0x08].copy_from_slice(&[0xff; 4]);
    raw[0x08..0x0c].copy_from_slice(&[0xff; 4]);
    raw[0x1c..0x20].copy_from_slice(&[0xff; 4]);
    raw[0x38..0x3c].copy_from_slice(&[0xff; 4]);
    raw[0x3c..0x40].copy_from_slice(&[0xff; 4]);
    raw
}

fn make_m3_unit_bytes(mons_id: [u8; 4]) -> Vec<u8> {
    let mut raw = vec![0u8; M3UnitTag::SIZE];
    raw[0..4].copy_from_slice(&mons_id);
    raw
}

struct SyntheticMeshBuilder {
    header: Vec<u8>,
    submesh_w: u16,
    cells: Vec<(i16, u16, i16, i16)>,
    palettes: Vec<(i16, i16, FourCC, [u8; 24])>,
    markers: Vec<(u32, i16, i16, i16, i32, i32, i32)>,
    media_coverage: Option<Vec<u8>>,
    mesh_lod_words: Option<Vec<u16>>,
}

impl SyntheticMeshBuilder {
    fn new(submesh_w: u16, submesh_h: u16, phys_h: i16, cell_flags: u16) -> Self {
        let mut header = vec![0u8; MeshTag::HEADER_SIZE];
        header[0x00..0x04].copy_from_slice(b"m3tx");
        header[0x04..0x08].copy_from_slice(b"pehw");
        header[0x08..0x0a].copy_from_slice(&submesh_w.to_be_bytes());
        header[0x0a..0x0c].copy_from_slice(&submesh_h.to_be_bytes());
        header[0x44..0x48].copy_from_slice(b"glli");
        header[0x4c..0x50]
            .copy_from_slice(&(LEVEL_NET_TYPES | LEVEL_LISTED | LEVEL_TRADING).to_be_bytes());
        header[0x50..0x54].copy_from_slice(b"weat");
        header[0x54..0x58].copy_from_slice(&4i32.to_be_bytes());
        header[0x7c..0x80].copy_from_slice(b"m3am");
        header[0x80..0x84].copy_from_slice(&3u32.to_be_bytes());
        header[0x84..0x88].copy_from_slice(&128u32.to_be_bytes());
        header[0x88..0x8c].copy_from_slice(&256u32.to_be_bytes());
        header[0x8c..0x90].copy_from_slice(b"m3st");
        header[0x94..0x98].copy_from_slice(b"m3pg");
        header[0x98..0x9c].copy_from_slice(b"m3ov");
        header[0xe4..0xe8].copy_from_slice(b"m3wn");

        let count = (submesh_w as usize * 32) * (submesh_h as usize * 32);
        Self {
            header,
            submesh_w,
            cells: vec![(phys_h, cell_flags, -1024, -1); count],
            palettes: Vec::new(),
            markers: Vec::new(),
            media_coverage: None,
            mesh_lod_words: None,
        }
    }

    fn set_media(&mut self, id: [u8; 4]) {
        self.header[0x04..0x08].copy_from_slice(&id);
    }

    fn set_all_media_height(&mut self, media_h: i16) {
        for cell in &mut self.cells {
            cell.2 = media_h;
        }
    }

    fn set_cell(&mut self, cx: usize, cy: usize, phys_h: i16, flags: u16) {
        let cw = self.submesh_w as usize * 32;
        self.cells[cy * cw + cx] = (phys_h, flags, -1024, -1);
    }

    fn set_cell_full(
        &mut self,
        cx: usize,
        cy: usize,
        phys_h: i16,
        flags: u16,
        media_h: i16,
        model_index: i16,
    ) {
        let cw = self.submesh_w as usize * 32;
        self.cells[cy * cw + cx] = (phys_h, flags, media_h, model_index);
    }

    fn set_media_coverage(&mut self, bytes: Vec<u8>) {
        self.media_coverage = Some(bytes);
    }

    fn set_mesh_lod(&mut self, words: Vec<u16>) {
        self.mesh_lod_words = Some(words);
    }

    fn add_palette(&mut self, mtype: i16, tag: [u8; 4]) -> i16 {
        self.add_palette_with_data(mtype, 0, tag, [0u8; 24])
    }

    fn add_palette_with_data(
        &mut self,
        mtype: i16,
        flags: i16,
        tag: [u8; 4],
        user_data: [u8; 24],
    ) -> i16 {
        let idx = self.palettes.iter().filter(|(t, ..)| *t == mtype).count() as i16;
        self.palettes.push((mtype, flags, FourCC(tag), user_data));
        idx
    }

    fn add_marker(&mut self, flags: u32, mtype: i16, pidx: i16, id: i16, pos: (i32, i32, i32)) {
        self.markers
            .push((flags, mtype, pidx, id, pos.0, pos.1, pos.2));
    }

    fn build(mut self) -> Vec<u8> {
        let cells_off = 0u32;
        let cells_size = (self.cells.len() * MeshTag::CELL_SIZE) as u32;
        let pal_off = cells_size;
        let pal_size = (self.palettes.len() * MarkerPaletteEntry::SIZE) as u32;
        let mkr_off = pal_off + pal_size;
        let mkr_size = (self.markers.len() * MarkerEntry::SIZE) as u32;
        let mut tail_off = mkr_off + mkr_size;

        self.header[12..16].copy_from_slice(&cells_off.to_be_bytes());
        self.header[16..20].copy_from_slice(&cells_size.to_be_bytes());
        self.header[36..40].copy_from_slice(&(self.palettes.len() as u32).to_be_bytes());
        self.header[40..44].copy_from_slice(&pal_off.to_be_bytes());
        self.header[52..56].copy_from_slice(&(self.markers.len() as u32).to_be_bytes());
        self.header[56..60].copy_from_slice(&mkr_off.to_be_bytes());

        if let Some(ref cov) = self.media_coverage {
            let cov_size = cov.len() as u32;
            self.header[MediaCoverage::SECTION_OFFSET..MediaCoverage::SECTION_OFFSET + 4]
                .copy_from_slice(&tail_off.to_be_bytes());
            self.header[MediaCoverage::SECTION_OFFSET + 4..MediaCoverage::SECTION_OFFSET + 8]
                .copy_from_slice(&cov_size.to_be_bytes());
            tail_off += cov_size;
        }
        if let Some(ref lod) = self.mesh_lod_words {
            let lod_size = (lod.len() * 2) as u32;
            self.header[MeshLod::SECTION_OFFSET..MeshLod::SECTION_OFFSET + 4]
                .copy_from_slice(&tail_off.to_be_bytes());
            self.header[MeshLod::SECTION_OFFSET + 4..MeshLod::SECTION_OFFSET + 8]
                .copy_from_slice(&lod_size.to_be_bytes());
        }

        let mut out = self.header;
        for (ph, fl, mh, mi) in self.cells {
            let mut rec = [0u8; MeshTag::CELL_SIZE];
            rec[0..2].copy_from_slice(&ph.to_be_bytes());
            rec[4..6].copy_from_slice(&fl.to_be_bytes());
            rec[6..8].copy_from_slice(&(-1i16).to_be_bytes());
            rec[8..10].copy_from_slice(&mh.to_be_bytes());
            rec[10..12].copy_from_slice(&mi.to_be_bytes());
            out.extend_from_slice(&rec);
        }
        for (mtype, flags, tag, user_data) in self.palettes {
            let mut rec = [0u8; MarkerPaletteEntry::SIZE];
            rec[0..2].copy_from_slice(&mtype.to_be_bytes());
            rec[2..4].copy_from_slice(&flags.to_be_bytes());
            rec[4..8].copy_from_slice(&tag.0);
            rec[8..32].copy_from_slice(&user_data);
            out.extend_from_slice(&rec);
        }
        for (flags, mtype, pidx, id, x, y, z) in self.markers {
            let mut rec = [0u8; MarkerEntry::SIZE];
            rec[0..4].copy_from_slice(&flags.to_be_bytes());
            rec[4..6].copy_from_slice(&mtype.to_be_bytes());
            rec[6..8].copy_from_slice(&pidx.to_be_bytes());
            rec[8..10].copy_from_slice(&id.to_be_bytes());
            rec[12..16].copy_from_slice(&x.to_be_bytes());
            rec[16..20].copy_from_slice(&y.to_be_bytes());
            rec[20..24].copy_from_slice(&z.to_be_bytes());
            out.extend_from_slice(&rec);
        }
        if let Some(cov) = self.media_coverage {
            out.extend_from_slice(&cov);
        }
        if let Some(lod) = self.mesh_lod_words {
            for word in lod {
                out.extend_from_slice(&word.to_be_bytes());
            }
        }
        out
    }
}

fn synthetic_m2_archive() -> TagArchive {
    let mut tags = vec![
        make_tag(b"medi", b"wate", "water", &[0u8; 64]),
        make_tag(b"medi", b"icte", "lava", &[0u8; 64]),
        make_tag(b"scen", b"nelf", "light flag", &[0u8; 64]),
        make_tag(b"scen", b"neko", "koth flag", &[0u8; 64]),
    ];
    let mut all_units: Vec<[u8; 4]> = Vec::new();
    for &(src, dst) in FOURCC_COLLISION_OVERRIDES {
        all_units.push(src);
        all_units.push(dst);
    }
    for &(_, dst) in M3_ONLY_MP_OVERRIDES {
        all_units.push(dst);
    }
    for &u in DIRECT_1_TO_1_MP_UNITS {
        all_units.push(u);
    }
    for &(_, dst) in LEGACY_UNIT_ALIASES {
        all_units.push(dst);
    }
    all_units.sort();
    all_units.dedup();
    for u in all_units {
        tags.push(make_tag(b"unit", &u, "unit", &[0u8; 8]));
    }
    TagArchive::from_monolith_tags("synthetic_m2", tags).unwrap()
}

#[test]
fn virtual_plugin_urls_and_checksums() {
    assert_eq!(
        VirtualPluginKind::Base.current_url(),
        format!("mandrake://myth3/base/v{PATCH_SCHEMA_V}")
    );
    assert_eq!(
        VirtualPluginKind::Plugin.current_url(),
        format!("mandrake://myth3/plug/v{PATCH_SCHEMA_V}")
    );
    assert_eq!(
        VirtualPluginKind::Pack.current_url(),
        format!("mandrake://myth3/pack/v{PATCH_SCHEMA_V}")
    );
    assert_eq!(
        VirtualPluginKind::Balance.current_url(),
        format!("mandrake://myth3/bal/v{PATCH_SCHEMA_V}")
    );

    for kind in [
        VirtualPluginKind::Base,
        VirtualPluginKind::Plugin,
        VirtualPluginKind::Pack,
        VirtualPluginKind::Balance,
    ] {
        let url = kind.url(PATCH_SCHEMA_V);
        assert!(is_m3_virtual_url(&url));
        assert_eq!(
            parse_m3_virtual_url(&url),
            Some(ParsedVirtualUrl {
                kind,
                schema_v: PATCH_SCHEMA_V,
            })
        );
    }

    assert!(!is_m3_virtual_url("https://example.com/plugin"));
    assert_eq!(parse_m3_virtual_url("mandrake://myth3/unknown/v1"), None);
    assert_eq!(parse_m3_virtual_url("mandrake://myth3/base/1"), None);
    assert_eq!(parse_m3_virtual_url("mandrake://myth3/base/v"), None);
    assert_eq!(parse_m3_virtual_url("mandrake://myth3/base/v1/extra"), None);

    let c1 = derive_virtual_checksum(1, 0x1234_5678);
    let c2 = derive_virtual_checksum(1, 0x1234_5678);
    let c3 = derive_virtual_checksum(2, 0x1234_5678);
    let c4 = derive_virtual_checksum(1, 0x8765_4321);
    assert_eq!(c1, c2);
    assert_ne!(c1, c3);
    assert_ne!(c1, c4);

    let long_name = format_virtual_plugin_name(
        VirtualPluginKind::Plugin,
        "A Very Long Community Myth III Map Pack Name",
    );
    assert!(long_name.len() <= MAX_PLUGIN_NAME_BYTES);
    assert!(long_name.starts_with("M3: "));
    assert_eq!(
        format_virtual_plugin_name(VirtualPluginKind::Base, "ignored"),
        STOCK_MAPSET_NAME
    );
}

#[test]
fn mp_content_crc_is_order_independent_and_scenery_sensitive() {
    let mut b1 = SyntheticMeshBuilder::new(1, 1, 0, 0x0066);
    b1.add_palette(MarkerPaletteEntry::TYPE_SCENERY, *b"petr");
    let mesh1 = b1.build();

    let mut b2 = SyntheticMeshBuilder::new(1, 1, 100, 0x0066);
    b2.add_palette(MarkerPaletteEntry::TYPE_SCENERY, *b"pero");
    let mesh2 = b2.build();

    let arch_a = TagArchive::from_monolith_tags(
        "a",
        vec![
            make_tag(b"mesh", b"10ph", "10ph", &mesh1),
            make_tag(b"mesh", b"20ca", "20ca", &mesh2),
            make_tag(b"scen", b"petr", "tree", &make_m3_scen_bytes(0x1c87)),
            make_tag(b"scen", b"pero", "rock", &make_m3_scen_bytes(0x0402)),
        ],
    )
    .unwrap();

    let crc_forward = compute_mp_content_crc(&arch_a, &[FourCC(*b"10ph"), FourCC(*b"20ca")]);
    let crc_reverse = compute_mp_content_crc(&arch_a, &[FourCC(*b"20ca"), FourCC(*b"10ph")]);
    assert_eq!(crc_forward, crc_reverse);

    let arch_b = TagArchive::from_monolith_tags(
        "b",
        vec![
            make_tag(b"mesh", b"10ph", "10ph", &mesh1),
            make_tag(b"mesh", b"20ca", "20ca", &mesh2),
            make_tag(b"scen", b"petr", "tree", &make_m3_scen_bytes(0x0400)),
            make_tag(b"scen", b"pero", "rock", &make_m3_scen_bytes(0x0402)),
        ],
    )
    .unwrap();
    let crc_changed_scen = compute_mp_content_crc(&arch_b, &[FourCC(*b"10ph"), FourCC(*b"20ca")]);
    assert_ne!(crc_forward, crc_changed_scen);
}

#[test]
fn manifest_round_trip_and_validation() {
    let manifest = M3M2Manifest {
        schema: 1,
        native_m2_units: false,
        native_m2_unit_meshes: vec![FourCC(*b"10ph"), FourCC(*b"60tr")],
        requires_m3_base: false,
        redistributable: true,
        name: Some("Open Arena Pack".into()),
    };
    let toml_str = manifest.to_toml();
    let parsed = M3M2Manifest::from_toml(&toml_str).expect("parse manifest");
    assert_eq!(parsed, manifest);
    assert!(parsed.uses_native_m2_units(FourCC(*b"10ph")));
    assert!(!parsed.uses_native_m2_units(FourCC(*b"40fr")));

    let text_payload = M3TextTag { text: toml_str }.to_bytes();
    let arch = TagArchive::from_monolith_tags(
        "pack",
        vec![make_tag(b"text", b"m3m2", "m3m2", &text_payload)],
    )
    .unwrap();
    assert_eq!(M3M2Manifest::from_archive(&arch).unwrap(), Some(manifest));

    assert!(M3M2Manifest::from_toml("schema = 0").is_err());
    assert!(M3M2Manifest::from_toml("native_m2_units = \"yes\"").is_err());
    assert!(M3M2Manifest::from_toml("native_m2_unit_meshes = [\"bad\"]").is_err());
}

#[test]
fn unit_mapping_covers_all_46_curated_entries_collisions_and_fallbacks() {
    assert_eq!(
        FOURCC_COLLISION_OVERRIDES.len()
            + M3_ONLY_MP_OVERRIDES.len()
            + DIRECT_1_TO_1_MP_UNITS.len(),
        46
    );

    let m2 = synthetic_m2_archive();

    let mut mons_missile = M3EditableMonsterTag {
        attack_count: 1,
        ..M3EditableMonsterTag::default()
    };
    mons_missile.attacks[0] = M3EditableMonsterAttack {
        flags: 0x0200,
        ..M3EditableMonsterAttack::default()
    };
    let mons_undead = M3EditableMonsterTag {
        flags: 0x0000_0400,
        ..M3EditableMonsterTag::default()
    };
    let mons_giant = M3EditableMonsterTag {
        flags: 0x0000_1000,
        ..M3EditableMonsterTag::default()
    };
    let mons_ambient = M3EditableMonsterTag {
        monster_class: 5,
        ..M3EditableMonsterTag::default()
    };

    let m3 = TagArchive::from_monolith_tags(
        "m3_custom",
        vec![
            make_tag(
                b"unit",
                b"xmis",
                "custom missile",
                &make_m3_unit_bytes(*b"mmis"),
            ),
            make_tag(b"mons", b"mmis", "custom missile", &mons_missile.to_bytes()),
            make_tag(
                b"unit",
                b"xund",
                "custom undead",
                &make_m3_unit_bytes(*b"mund"),
            ),
            make_tag(b"mons", b"mund", "custom undead", &mons_undead.to_bytes()),
            make_tag(
                b"unit",
                b"xgnt",
                "custom giant",
                &make_m3_unit_bytes(*b"mgnt"),
            ),
            make_tag(b"mons", b"mgnt", "custom giant", &mons_giant.to_bytes()),
            make_tag(
                b"unit",
                b"xamb",
                "custom ambient",
                &make_m3_unit_bytes(*b"mamb"),
            ),
            make_tag(b"mons", b"mamb", "custom ambient", &mons_ambient.to_bytes()),
        ],
    )
    .unwrap();

    for &(src, dst) in FOURCC_COLLISION_OVERRIDES {
        let res = map_m3_unit_to_m2(FourCC(src), &m2, &m3, false);
        assert_eq!(res.m2_tag, FourCC(dst), "collision {}", FourCC(src));
        assert_eq!(res.source, UnitMappingSource::CuratedOverride);

        let native = map_m3_unit_to_m2(FourCC(src), &m2, &m3, true);
        assert_eq!(native.m2_tag, FourCC(src));
        assert_eq!(native.source, UnitMappingSource::NativeM2);
    }

    for &(src, dst) in M3_ONLY_MP_OVERRIDES {
        let res = map_m3_unit_to_m2(FourCC(src), &m2, &m3, false);
        assert_eq!(res.m2_tag, FourCC(dst), "m3-only {}", FourCC(src));
        assert_eq!(res.source, UnitMappingSource::CuratedOverride);
    }

    for &tag in DIRECT_1_TO_1_MP_UNITS {
        let res = map_m3_unit_to_m2(FourCC(tag), &m2, &m3, false);
        assert_eq!(res.m2_tag, FourCC(tag), "direct {}", FourCC(tag));
        assert_eq!(res.source, UnitMappingSource::DirectMatch);
    }

    for &(src, dst) in LEGACY_UNIT_ALIASES {
        let res = map_m3_unit_to_m2(FourCC(src), &m2, &m3, false);
        assert_eq!(res.m2_tag, FourCC(dst), "legacy {}", FourCC(src));
        assert_eq!(res.source, UnitMappingSource::CuratedOverride);
    }

    assert_eq!(
        map_m3_unit_to_m2(FourCC(*b"xmis"), &m2, &m3, false).m2_tag,
        FourCC(*b"arch")
    );
    assert_eq!(
        map_m3_unit_to_m2(FourCC(*b"xund"), &m2, &m3, false).m2_tag,
        FourCC(*b"thmy")
    );
    assert_eq!(
        map_m3_unit_to_m2(FourCC(*b"xgnt"), &m2, &m3, false).m2_tag,
        FourCC(*b"ogre")
    );
    assert_eq!(
        map_m3_unit_to_m2(FourCC(*b"xamb"), &m2, &m3, false).m2_tag,
        FourCC(*b"peas")
    );
    let unknown = map_m3_unit_to_m2(FourCC(*b"zzzz"), &m2, &m3, false);
    assert_eq!(unknown.m2_tag, DEFAULT_FALLBACK_UNIT);
    assert_eq!(unknown.source, UnitMappingSource::DefaultFallback);
}

#[test]
fn patch_m3_mesh_handles_z_normalization_type9_and_obstacles() {
    let m2 = synthetic_m2_archive();

    let mut lava_proj = M3EditableProjectileTag::default();
    lava_proj.damage.damage_type = M3_DAMAGE_TYPE_FIRE;
    let mut lava_prgr = M3EditableProjectileGroupTag::default();
    lava_prgr.parts.push(M3EditableProjectileGroupPart {
        projectile_tag: Some(FourCC(*b"lprj")),
        ..M3EditableProjectileGroupPart::default()
    });
    let mut lava_medi = M3MediTag::default();
    lava_medi.projectile_groups[0] = Some(FourCC(*b"lprg"));

    let m3 = TagArchive::from_monolith_tags(
        "m3_test",
        vec![
            make_tag(b"scen", b"petr", "tree", &make_m3_scen_bytes(0x1c87)),
            make_tag(
                b"scen",
                b"50tr",
                "volcano tree",
                &make_m3_scen_bytes(0x1c82),
            ),
            make_tag(b"scen", b"60wg", "wall gate", &make_m3_scen_bytes(0x0400)),
            make_tag(b"scen", b"pero", "pebble", &make_m3_scen_bytes(0x0402)),
            make_tag(b"medi", b"lava", "custom magma", &lava_medi.to_bytes()),
            make_tag(b"prgr", b"lprg", "lava splash", &lava_prgr.to_bytes()),
            make_tag(b"proj", b"lprj", "lava burn", &lava_proj.to_bytes()),
        ],
    )
    .unwrap();

    let mut builder = SyntheticMeshBuilder::new(1, 1, -512, 0x0866);
    builder.set_media(*b"lava");
    builder.set_all_media_height(-512);
    builder.set_cell_full(4, 4, -512, 0x02ff, -512, -1);

    let obs_p = builder.add_palette(MarkerPaletteEntry::TYPE_OBSERVER, *b"obsv");
    let flag_p = builder.add_palette(MarkerPaletteEntry::TYPE_SCENERY, *b"nelf");
    let tree_p = builder.add_palette(MarkerPaletteEntry::TYPE_SCENERY, *b"petr");
    let tree50_p = builder.add_palette(MarkerPaletteEntry::TYPE_SCENERY, *b"50tr");
    let gate_p = builder.add_palette(MarkerPaletteEntry::TYPE_SCENERY, *b"60wg");
    let pebble_p = builder.add_palette(MarkerPaletteEntry::TYPE_SCENERY, *b"pero");
    let dwmo_p = builder.add_palette(MarkerPaletteEntry::TYPE_UNIT, *b"dwmo");
    let amso_p = builder.add_palette(MarkerPaletteEntry::TYPE_SOUND, *b"m3am");
    let proj9_p = builder.add_palette(M3_MARKER_TYPE_PROJECTILE, *b"arfa");
    let lpgr10_p = builder.add_palette(M3_MARKER_TYPE_LOCAL_PROJ_GROUP, *b"m3lp");

    builder.add_marker(
        0,
        MarkerPaletteEntry::TYPE_OBSERVER,
        obs_p,
        1,
        (1024, 1024, 0),
    );
    builder.add_marker(
        0,
        MarkerPaletteEntry::TYPE_SCENERY,
        flag_p,
        2,
        (1024, 1024, 200),
    );
    builder.add_marker(
        0,
        MarkerPaletteEntry::TYPE_UNIT,
        dwmo_p,
        3,
        (1536, 1536, -1000),
    );
    builder.add_marker(
        0,
        MarkerPaletteEntry::TYPE_UNIT,
        dwmo_p,
        4,
        (1536, 1536, 200),
    );
    builder.add_marker(
        0,
        MarkerPaletteEntry::TYPE_SCENERY,
        tree_p,
        5,
        (2 * 512 + 100, 2 * 512 + 100, -512),
    );
    builder.add_marker(
        0,
        MarkerPaletteEntry::TYPE_SCENERY,
        tree50_p,
        6,
        (3 * 512 + 100, 3 * 512 + 100, -512),
    );
    builder.add_marker(
        1,
        MarkerPaletteEntry::TYPE_SCENERY,
        tree_p,
        7,
        (5 * 512 + 100, 5 * 512 + 100, -512),
    );
    builder.add_marker(
        0,
        MarkerPaletteEntry::TYPE_SCENERY,
        tree_p,
        8,
        (4 * 512 + 100, 4 * 512 + 100, -512),
    );
    builder.add_marker(
        0,
        MarkerPaletteEntry::TYPE_SCENERY,
        gate_p,
        9,
        (6 * 512 + 100, 6 * 512 + 100, -512),
    );
    builder.add_marker(
        0,
        MarkerPaletteEntry::TYPE_SCENERY,
        pebble_p,
        10,
        (7 * 512 + 100, 7 * 512 + 100, -512),
    );
    builder.add_marker(
        0,
        MarkerPaletteEntry::TYPE_SOUND,
        amso_p,
        11,
        (1024, 1024, -512),
    );
    builder.add_marker(
        0,
        M3_MARKER_TYPE_PROJECTILE,
        proj9_p,
        12,
        (1024, 1024, -512),
    );
    builder.add_marker(
        0,
        M3_MARKER_TYPE_LOCAL_PROJ_GROUP,
        lpgr10_p,
        13,
        (1024, 1024, -512),
    );

    let raw = builder.build();
    let (patched_bytes, patched, summary) =
        patch_m3_mesh_for_m2(&raw, FourCC(*b"test"), &m2, &m3, M3PatchOptions::default()).unwrap();

    assert_eq!(summary.mapped_media, Some(FourCC(*b"icte")));
    assert_eq!(patched.media_tag, FourCC(*b"icte"));
    assert_eq!(patched.landscape_tag, FourCC([0xff; 4]));
    assert_eq!(&patched_bytes[0x80..0x8c], &[0u8; 12]);

    let unit_pal = patched
        .palettes
        .iter()
        .find(|p| p.marker_type == MarkerPaletteEntry::TYPE_UNIT)
        .unwrap();
    assert_eq!(unit_pal.tag_id, FourCC(*b"dwar"));

    assert!(
        patched
            .palettes
            .iter()
            .all(|p| p.marker_type != 9 && p.marker_type != 10)
    );
    assert!(
        patched
            .markers
            .iter()
            .all(|m| m.marker_type != 9 && m.marker_type != 10)
    );
    assert_eq!(summary.stripped_other_palettes, 2);
    assert_eq!(summary.stripped_other_markers, 2);

    let by_id = |id: i16| patched.markers.iter().find(|m| m.marker_id == id).unwrap();
    assert_eq!(by_id(1).z, -512);
    assert_eq!(by_id(2).z, -512);
    assert_eq!(by_id(3).z, -512);
    assert_eq!(by_id(4).z, 200);

    let cw = patched.cell_width as usize;
    assert_eq!(patched.cells[2 * cw + 2].flags, 0x08ee);
    assert_eq!(patched.cells[3 * cw + 3].flags, 0x08ee);
    assert_eq!(patched.cells[4 * cw + 4].flags, 0x02ff);
    assert_eq!(patched.cells[5 * cw + 5].flags, 0x0866);
    assert_eq!(patched.cells[6 * cw + 6].flags, 0x0866);
    assert_eq!(patched.cells[7 * cw + 7].flags, 0x0866);
    assert_eq!(summary.blocked_obstacle_cells, 2);

    let (_, patched_native, _) = patch_m3_mesh_for_m2(
        &raw,
        FourCC(*b"test"),
        &m2,
        &m3,
        M3PatchOptions {
            native_m2_units: true,
            balance: None,
        },
    )
    .unwrap();
    let native_unit_pal = patched_native
        .palettes
        .iter()
        .find(|p| p.marker_type == MarkerPaletteEntry::TYPE_UNIT)
        .unwrap();
    assert_eq!(native_unit_pal.tag_id, FourCC(*b"dwmo"));
}

#[test]
fn discovery_priority_prefers_full_dir_then_drop_in_then_compact() {
    let tmp = TempDir::new("priority");
    let mandrake_dir = tmp.0.join("mandrake");
    let m3_dir = tmp.0.join("myth3");
    let mesh_bytes = SyntheticMeshBuilder::new(1, 1, 0, 0x0066).build();
    let tags = [make_tag(
        b"mesh",
        b"10ph",
        "100 Pepper Heights",
        &mesh_bytes,
    )];

    write_test_archive(
        &mandrake_dir
            .join(M3_MAPS_SUBDIR)
            .join(COMPACT_BASE_ARCHIVE_NAME),
        0,
        "compact",
        &tags,
    );
    let s1 = discover_m3_assets_strict(&mandrake_dir, Some(&m3_dir));
    assert!(matches!(s1.base, Some(M3BaseSource::CompactImport { .. })));

    write_test_archive(
        &mandrake_dir.join(M3_ASSETS_SUBDIR).join("small.tag"),
        3,
        "small",
        &tags,
    );
    let s2 = discover_m3_assets_strict(&mandrake_dir, Some(&m3_dir));
    assert!(matches!(s2.base, Some(M3BaseSource::DropInAssets { .. })));

    write_test_archive(&m3_dir.join("tags").join("small.tag"), 3, "small", &tags);
    let s3 = discover_m3_assets_strict(&mandrake_dir, Some(&m3_dir));
    assert!(matches!(s3.base, Some(M3BaseSource::FullDir { .. })));
}

#[test]
fn discovery_supports_self_contained_pack_with_no_m3_base() {
    let tmp = TempDir::new("self_contained");
    let mandrake_dir = tmp.0.join("mandrake");
    fs::create_dir_all(mandrake_dir.join(M3_MAPS_SUBDIR)).unwrap();

    let mesh_bytes = SyntheticMeshBuilder::new(1, 1, 0, 0x0066).build();
    let self_manifest = M3M2Manifest {
        schema: PATCH_SCHEMA_V,
        native_m2_units: true,
        native_m2_unit_meshes: Vec::new(),
        requires_m3_base: false,
        redistributable: true,
        name: Some("Standalone Arena".into()),
    };
    let manifest_raw = M3TextTag {
        text: self_manifest.to_toml(),
    }
    .to_bytes();

    write_test_archive(
        &mandrake_dir
            .join(M3_MAPS_SUBDIR)
            .join("StandaloneArena.tag"),
        1,
        "StandaloneArena",
        &[
            make_tag(b"mesh", b"90sa", "90 Standalone Arena", &mesh_bytes),
            make_tag(b"text", b"m3m2", "m3m2", &manifest_raw),
        ],
    );
    write_test_archive(
        &mandrake_dir.join(M3_MAPS_SUBDIR).join("NeedsBase.tag"),
        1,
        "NeedsBase",
        &[make_tag(b"mesh", b"91nb", "91 Needs Base", &mesh_bytes)],
    );
    write_test_archive(
        &mandrake_dir.join(M3_MAPS_SUBDIR).join("ffPatch.tag"),
        1,
        "ffPatch",
        &[make_tag(b"mesh", b"92ff", "92 Patch", &mesh_bytes)],
    );
    write_test_archive(
        &mandrake_dir.join(M3_MAPS_SUBDIR).join("ballistic.tag"),
        1,
        "ballistic",
        &[make_tag(b"mesh", b"93bl", "93 Ballistic", &mesh_bytes)],
    );

    let sources = discover_m3_assets_strict(&mandrake_dir, None);
    assert!(!sources.has_base());
    assert_eq!(sources.plugins.len(), 2);

    let catalog = M3MapsetCatalog::build(sources).unwrap();
    assert!(catalog.stock_mapset().is_none());
    assert_eq!(catalog.mapsets.len(), 1);
    let pack = &catalog.mapsets[0];
    assert_eq!(pack.plugin.kind, VirtualPluginKind::Pack);
    assert_eq!(
        pack.plugin.url,
        format!("mandrake://myth3/pack/v{PATCH_SCHEMA_V}")
    );
    assert!(!pack.plugin.requires_m3_base);
    assert!(pack.uses_native_m2_units(FourCC(*b"90sa")));
    assert_eq!(pack.maps.len(), 1);
    assert_eq!(pack.maps[0].id, FourCC(*b"90sa"));
    assert_eq!(
        catalog
            .find_by_virtual_plugin(&pack.plugin.url, pack.plugin.checksum)
            .map(|m| m.display_name.as_str()),
        Some("Myth III: Standalone Arena")
    );
}

#[test]
fn box_downsample_preserves_aspect_and_averages() {
    let mut rgba = Vec::with_capacity(4 * 4 * 4);
    for y in 0..4 {
        for x in 0..4 {
            let v = if x < 2 && y < 2 { 100 } else { 200 };
            rgba.extend_from_slice(&[v, v, v, 255]);
        }
    }
    let src = DecodedRgbaImage {
        width: 4,
        height: 4,
        rgba,
    };
    let down = box_downsample_rgba(&src, 2, 2);
    assert_eq!(down.width, 2);
    assert_eq!(down.height, 2);
    assert_eq!(&down.rgba[0..4], &[100, 100, 100, 255]);
    assert_eq!(&down.rgba[4..8], &[200, 200, 200, 255]);
}

#[test]
fn balance_overlay_parse_canonical_roundtrip_and_checksum_invariance() {
    let toml_a = r#"
# Competitive balance pack with comments and custom formatting
schema = 1
name = "M3 Competitive Balance v1"
target = "base"

[global.unit_map]
trow = "ogre"
dwmo = "dwpa"

[maps.10ph]
allow_trading = true
allow_veterans = false
game_types_mask = 0x0ef7

[maps.10ph.unit_map]
nesk = "dawa"
ghpr = "fetc"

[[maps.10ph.palettes]]
team = 0
match_unit = "wam1"
unit = "bers"
max_count = 8

[[maps.10ph.palettes]]
palette_index = 2
unit = "dwmo"
trade_only = true
"#;

    let toml_b = r#"
target = "base"
name = "M3 Competitive Balance v1"
schema = 1

[maps.10ph.unit_map]
ghpr = "fetc"
nesk = "dawa"

[maps.10ph]
game_types_mask = 3831
allow_veterans = false
allow_trading = true

[[maps.10ph.palettes]]
max_count = 8
unit = "bers"
match_unit = "wam1"
team = 0

[[maps.10ph.palettes]]
trade_only = true
unit = "dwmo"
palette_index = 2
disable = false

[global.unit_map]
dwmo = "dwpa"
trow = "ogre"
"#;

    let ov_a = M3BalanceOverlay::from_toml(toml_a).expect("parse toml_a");
    let ov_b = M3BalanceOverlay::from_toml(toml_b).expect("parse toml_b");
    assert_eq!(ov_a, ov_b);
    assert_eq!(ov_a.to_canonical_toml(), ov_b.to_canonical_toml());
    assert_eq!(ov_a.canonical_crc32(), ov_b.canonical_crc32());

    let canonical = ov_a.to_canonical_toml();
    let reparsed = M3BalanceOverlay::from_toml(&canonical).expect("reparse canonical");
    assert_eq!(reparsed, ov_a);
    assert_eq!(reparsed.to_canonical_toml(), canonical);

    let mut ov_c = ov_a.clone();
    ov_c.maps.get_mut(&FourCC(*b"10ph")).unwrap().palettes[0].max_count = Some(7);
    assert_ne!(ov_c.canonical_crc32(), ov_a.canonical_crc32());
}

#[test]
fn balance_overlay_validation_rejects_bad_inputs_and_reports_unknown_m2_units() {
    let bad_schema = "schema = 2\nname = \"Bad\"\ntarget = \"base\"\n";
    let err = M3BalanceOverlay::from_toml(bad_schema).unwrap_err();
    assert!(err.to_string().contains("schema"), "{err}");

    let unknown_key = "schema = 1\nname = \"Bad\"\ntarget = \"base\"\nextra = 1\n";
    let err = M3BalanceOverlay::from_toml(unknown_key).unwrap_err();
    assert!(err.to_string().contains("unknown key"), "{err}");

    let bad_fourcc =
        "schema = 1\nname = \"Bad\"\ntarget = \"base\"\n[global.unit_map]\nshort = \"wam1\"\n";
    let err = M3BalanceOverlay::from_toml(bad_fourcc).unwrap_err();
    assert!(err.to_string().contains("FourCC"), "{err}");

    let contradictory = "schema = 1\nname = \"Bad\"\ntarget = \"base\"\n[[maps.10ph.palettes]]\ndisable = true\ntrade_only = true\n";
    let err = M3BalanceOverlay::from_toml(contradictory).unwrap_err();
    assert!(err.to_string().contains("disable"), "{err}");

    let tmp = TempDir::new("bal_validate");
    let m2_path = tmp.0.join("m2.tag");
    write_test_archive(
        &m2_path,
        0,
        "m2",
        &[make_tag(b"unit", b"wam1", "Warrior", &[0; 16])],
    );
    let m2 =
        TagArchive::open_lazy(mandrake_common::game_vfs(), &m2_path.to_string_lossy()).unwrap();

    let ov = M3BalanceOverlay::from_toml(
        r#"
schema = 1
name = "Check Units"
target = "base"
[global.unit_map]
arch = "nope"
[maps.10ph.unit_map]
dwar = "wam1"
[[maps.10ph.palettes]]
unit = "xxxx"
"#,
    )
    .unwrap();

    let diags = ov.validate_against_m2_archive(&m2);
    assert_eq!(diags.len(), 2);
    assert_eq!(diags[0].unit_tag, FourCC(*b"nope"));
    assert_eq!(diags[1].unit_tag, FourCC(*b"xxxx"));
    assert!(ov.require_valid_m2_units(&m2).is_err());
}

#[test]
fn balance_overlay_patcher_applies_precedence_max_count_disable_trade_only_and_flags() {
    let tmp = TempDir::new("bal_patch");
    let m2_path = tmp.0.join("m2.tag");
    let m3_path = tmp.0.join("m3.tag");

    write_test_archive(
        &m2_path,
        0,
        "m2",
        &[
            make_tag(b"unit", b"wam1", "Warrior", &[0; 16]),
            make_tag(b"unit", b"dwar", "Dwarf", &[0; 16]),
            make_tag(b"unit", b"dwmo", "Dwarf Mortar", &[0; 16]),
            make_tag(b"unit", b"bers", "Berserk", &[0; 16]),
            make_tag(b"unit", b"arch", "Archer", &[0; 16]),
            make_tag(b"unit", b"fetc", "Fetch", &[0; 16]),
        ],
    );
    write_test_archive(
        &m3_path,
        0,
        "m3",
        &[make_tag(b"unit", b"dwmo", "M3 Dwarf", &[0; 16])],
    );

    let vfs = mandrake_common::game_vfs();
    let m2 = TagArchive::open_lazy(vfs, &m2_path.to_string_lossy()).unwrap();
    let m3 = TagArchive::open_lazy(vfs, &m3_path.to_string_lossy()).unwrap();

    let mut builder = SyntheticMeshBuilder::new(1, 1, 0, 0x0066);
    let mut ud0 = [0u8; 24];
    ud0[0..2].copy_from_slice(&0i16.to_be_bytes());
    let u0 = builder.add_palette_with_data(MarkerPaletteEntry::TYPE_UNIT, 0x0002, *b"dwmo", ud0);
    let u1 = builder.add_palette_with_data(MarkerPaletteEntry::TYPE_UNIT, 0x0002, *b"wam1", ud0);
    let mut ud1 = [0u8; 24];
    ud1[0..2].copy_from_slice(&1i16.to_be_bytes());
    let u2 = builder.add_palette_with_data(MarkerPaletteEntry::TYPE_UNIT, 0x0008, *b"arch", ud1);
    let u3 = builder.add_palette_with_data(MarkerPaletteEntry::TYPE_UNIT, 0x0002, *b"dwar", ud1);

    builder.add_marker(0, MarkerPaletteEntry::TYPE_UNIT, u0, 100, (512, 512, 0));
    builder.add_marker(0, MarkerPaletteEntry::TYPE_UNIT, u1, 30, (512, 512, 0));
    builder.add_marker(0, MarkerPaletteEntry::TYPE_UNIT, u1, 10, (512, 512, 0));
    builder.add_marker(0, MarkerPaletteEntry::TYPE_UNIT, u1, 20, (512, 512, 0));
    builder.add_marker(0, MarkerPaletteEntry::TYPE_UNIT, u1, 40, (512, 512, 0));
    builder.add_marker(0, MarkerPaletteEntry::TYPE_UNIT, u2, 50, (512, 512, 0));
    builder.add_marker(0, MarkerPaletteEntry::TYPE_UNIT, u3, 60, (512, 512, 0));

    let raw = builder.build();
    let overlay = M3BalanceOverlay::from_toml(
        r#"
schema = 1
name = "Synthetic Balance"
target = "base"

[global.unit_map]
dwar = "bers"
arch = "wam1"

[maps.test]
allow_trading = true
allow_veterans = false
game_types_mask = 0x0005

[maps.test.unit_map]
arch = "fetc"

[[maps.test.palettes]]
team = 0
match_unit = "dwmo"
disable = true

[[maps.test.palettes]]
team = 0
match_unit = "wam1"
unit = "dwmo"
max_count = 2

[[maps.test.palettes]]
team = 1
match_unit = "arch"
trade_only = true
"#,
    )
    .unwrap();

    let (patched_bytes, patched, summary) = patch_m3_mesh_for_m2(
        &raw,
        FourCC(*b"test"),
        &m2,
        &m3,
        M3PatchOptions {
            native_m2_units: false,
            balance: Some(&overlay),
        },
    )
    .unwrap();

    let patched_flags = MeshTag::flags_from_bytes(&patched_bytes);
    assert_eq!(patched_flags & LEVEL_NET_TYPES, 0x0005);
    assert_ne!(patched_flags & LEVEL_TRADING, 0);
    assert_eq!(patched_flags & LEVEL_VETERANS, 0);
    assert_eq!(summary.balance_disabled_palettes, 1);
    assert_eq!(summary.balance_overridden_units, 3);
    assert_eq!(summary.balance_trade_only_palettes, 1);
    assert_eq!(summary.balance_stripped_unit_markers, 3);

    let live_unit_pals: Vec<_> = patched
        .palettes
        .iter()
        .filter(|p| p.marker_type == MarkerPaletteEntry::TYPE_UNIT)
        .collect();
    assert_eq!(live_unit_pals.len(), 3);
    assert_eq!(live_unit_pals[0].tag_id, FourCC(*b"dwmo"));
    assert_eq!(live_unit_pals[1].tag_id, FourCC(*b"fetc"));
    assert_eq!(live_unit_pals[1].flags as u16 & 0x0002, 0x0002);
    assert_eq!(live_unit_pals[1].flags as u16 & 0x0008, 0);
    assert_eq!(live_unit_pals[2].tag_id, FourCC(*b"bers"));

    let live_markers: Vec<_> = patched
        .markers
        .iter()
        .filter(|m| m.marker_type == MarkerPaletteEntry::TYPE_UNIT)
        .collect();
    let kept_ids: Vec<i16> = live_markers.iter().map(|m| m.marker_id).collect();
    assert_eq!(kept_ids, vec![10, 20, 50, 60]);
    assert_eq!(live_markers[0].palette_index, 0);
    assert_eq!(live_markers[1].palette_index, 0);
    assert_eq!(live_markers[2].palette_index, 1);
    assert_ne!(
        live_markers[2].flags & 1,
        0,
        "trade_only marker must have invisible flag"
    );
    assert_eq!(live_markers[3].palette_index, 2);
}

#[test]
fn discovery_and_catalog_build_balance_mapset_with_flag_overrides_and_download_verify() {
    let tmp = TempDir::new("bal_catalog");
    let mandrake_dir = tmp.0.join("mandrake");
    let maps_dir = mandrake_dir.join(M3_MAPS_SUBDIR);
    fs::create_dir_all(&maps_dir).unwrap();

    let mesh_bytes = SyntheticMeshBuilder::new(1, 1, 0, 0x0066).build();
    write_test_archive(
        &mandrake_dir.join(M3_ASSETS_SUBDIR).join("small.tag"),
        3,
        "small",
        &[make_tag(
            b"mesh",
            b"10ph",
            "100 Pepper Heights",
            &mesh_bytes,
        )],
    );

    let bal_toml = r#"
schema = 1
name = "Ladder Balance v1"
target = "base"

[maps.10ph]
allow_trading = true
allow_veterans = false
game_types_mask = 0x0003
"#;
    let bal_path = maps_dir.join("ladder.m3m2.toml");
    fs::write(&bal_path, bal_toml).unwrap();

    let sources = discover_m3_assets_strict(&mandrake_dir, None);
    assert_eq!(sources.balances.len(), 1);
    let catalog = M3MapsetCatalog::build(sources).unwrap();
    assert_eq!(catalog.mapsets.len(), 2);

    let stock = catalog.stock_mapset().unwrap();
    let bal = catalog
        .find_balance_mapset("ladder")
        .expect("balance mapset found by stem");
    assert_eq!(bal.display_name, "Myth III: Ladder Balance v1");
    assert_eq!(bal.plugin.kind, VirtualPluginKind::Balance);
    assert_eq!(
        bal.plugin.url,
        format!("mandrake://myth3/bal/v{PATCH_SCHEMA_V}")
    );
    assert_eq!(bal.plugin.name, "M3: Ladder Balance v1");

    let ov = M3BalanceOverlay::from_toml(bal_toml).unwrap();
    let expected_crc = derive_virtual_checksum(
        PATCH_SCHEMA_V,
        stock.plugin.content_crc ^ ov.canonical_crc32(),
    );
    assert_eq!(bal.plugin.checksum, expected_crc);
    assert_ne!(bal.plugin.checksum, stock.plugin.checksum);

    let map = bal.maps.iter().find(|m| m.id == FourCC(*b"10ph")).unwrap();
    assert!(map.allow_trading);
    assert!(!map.allow_veterans);
    assert_eq!(map.game_types_mask, 0x0003);

    let (_, served_path) = catalog
        .find_redistributable_plugin_by_checksum(bal.plugin.checksum)
        .expect("balance overlay is redistributable");
    assert_eq!(served_path, bal_path.as_path());

    assert_eq!(
        m3_download_filename_for_url(
            bal.plugin.name.as_bytes(),
            &bal.plugin.url,
            bal.plugin.checksum
        )
        .as_deref(),
        Some("Ladder Balance v1.m3m2.toml")
    );
    verify_m3_balance_download(
        &bal_path,
        &bal.plugin.url,
        bal.plugin.checksum,
        1024 * 1024,
        Some(&catalog),
        catalog.stock_mp_content_crc,
    )
    .expect("verify downloaded balance overlay");
    assert!(
        verify_m3_balance_download(
            &bal_path,
            &bal.plugin.url,
            bal.plugin.checksum ^ 1,
            1024 * 1024,
            Some(&catalog),
            catalog.stock_mp_content_crc,
        )
        .is_err()
    );
}

#[test]
fn patch_m3_mesh_compacts_scenery_and_ambient_palette_indices() {
    let m2 = TagArchive::from_monolith_tags(
        "m2_compact_test",
        vec![
            make_tag(b"scen", b"nelf", "lmoth flag", &[0u8; 64]),
            make_tag(b"scen", b"nect", "ctf flag", &[0u8; 64]),
            make_tag(b"amso", b"m2am", "m2 ambient", &[0u8; 64]),
        ],
    )
    .unwrap();
    let m3 = TagArchive::from_monolith_tags(
        "m3_compact_test",
        vec![
            make_tag(b"scen", b"m3sa", "m3 tree a", &make_m3_scen_bytes(0x0400)),
            make_tag(b"scen", b"m3sb", "m3 rock b", &make_m3_scen_bytes(0x0400)),
            make_tag(b"amso", b"m3am", "m3 ambient", &[0u8; 64]),
        ],
    )
    .unwrap();

    let mut builder = SyntheticMeshBuilder::new(1, 1, 0, 0x0066);

    let mut nelf_ud = [0u8; 24];
    nelf_ud[0..2].copy_from_slice(&(-1i16).to_be_bytes());
    nelf_ud[4..8].copy_from_slice(&0x0000_0004u32.to_be_bytes());

    let mut nect_ud = [0u8; 24];
    nect_ud[0..2].copy_from_slice(&1i16.to_be_bytes());
    nect_ud[4..8].copy_from_slice(&0x0000_0020u32.to_be_bytes());

    let s_m3a = builder.add_palette(MarkerPaletteEntry::TYPE_SCENERY, *b"m3sa");
    let s_nelf =
        builder.add_palette_with_data(MarkerPaletteEntry::TYPE_SCENERY, 0, *b"nelf", nelf_ud);
    let s_m3b = builder.add_palette(MarkerPaletteEntry::TYPE_SCENERY, *b"m3sb");
    let s_nect =
        builder.add_palette_with_data(MarkerPaletteEntry::TYPE_SCENERY, 0, *b"nect", nect_ud);

    let a_m3 = builder.add_palette(MarkerPaletteEntry::TYPE_SOUND, *b"m3am");
    let a_m2 = builder.add_palette(MarkerPaletteEntry::TYPE_SOUND, *b"m2am");

    builder.add_marker(
        0,
        MarkerPaletteEntry::TYPE_SCENERY,
        s_m3a,
        10,
        (512, 512, 0),
    );
    builder.add_marker(
        0,
        MarkerPaletteEntry::TYPE_SCENERY,
        s_nelf,
        11,
        (1024, 1024, 0),
    );
    builder.add_marker(
        0,
        MarkerPaletteEntry::TYPE_SCENERY,
        s_m3b,
        12,
        (1536, 1536, 0),
    );
    builder.add_marker(
        0,
        MarkerPaletteEntry::TYPE_SCENERY,
        s_nect,
        13,
        (2048, 2048, 0),
    );
    builder.add_marker(0, MarkerPaletteEntry::TYPE_SOUND, a_m3, 20, (512, 1024, 0));
    builder.add_marker(0, MarkerPaletteEntry::TYPE_SOUND, a_m2, 21, (1024, 512, 0));

    let raw = builder.build();
    let (_, patched, summary) =
        patch_m3_mesh_for_m2(&raw, FourCC(*b"test"), &m2, &m3, M3PatchOptions::default()).unwrap();

    assert_eq!(summary.kept_scenery_palettes, 2);
    assert_eq!(summary.stripped_scenery_palettes, 2);
    assert_eq!(summary.stripped_ambient_palettes, 1);

    let by_id = |id: i16| patched.markers.iter().find(|m| m.marker_id == id).unwrap();

    assert_eq!(by_id(10).marker_type, -1);
    assert_eq!(by_id(12).marker_type, -1);
    assert_eq!(by_id(20).marker_type, -1);

    let m_nelf = by_id(11);
    assert_eq!(m_nelf.marker_type, MarkerPaletteEntry::TYPE_SCENERY);
    assert_eq!(m_nelf.palette_index, 0);
    let p_nelf = patched.palette_for_marker(m_nelf).unwrap();
    assert_eq!(p_nelf.tag_id, FourCC(*b"nelf"));
    assert_eq!(p_nelf.team_index(), -1);
    assert_eq!(&p_nelf.user_data[4..8], &nelf_ud[4..8]);

    let m_nect = by_id(13);
    assert_eq!(m_nect.marker_type, MarkerPaletteEntry::TYPE_SCENERY);
    assert_eq!(m_nect.palette_index, 1);
    let p_nect = patched.palette_for_marker(m_nect).unwrap();
    assert_eq!(p_nect.tag_id, FourCC(*b"nect"));
    assert_eq!(p_nect.team_index(), 1);
    assert_eq!(&p_nect.user_data[4..8], &nect_ud[4..8]);

    let m_amso = by_id(21);
    assert_eq!(m_amso.marker_type, MarkerPaletteEntry::TYPE_SOUND);
    assert_eq!(m_amso.palette_index, 0);
    let p_amso = patched.palette_for_marker(m_amso).unwrap();
    assert_eq!(p_amso.tag_id, FourCC(*b"m2am"));
}

#[test]
fn import_m3_mp_assets_collects_media_projectile_groups_and_fire_projectiles() {
    let tmp = TempDir::new("import_medi_prgr_proj");
    let m3_dir = tmp.0.join("myth3");
    let compact_path = tmp.0.join("out").join(COMPACT_BASE_ARCHIVE_NAME);

    let mut lava_proj = M3EditableProjectileTag::default();
    lava_proj.damage.damage_type = M3_DAMAGE_TYPE_FIRE;
    let mut lava_prgr = M3EditableProjectileGroupTag::default();
    lava_prgr.parts.push(M3EditableProjectileGroupPart {
        projectile_tag: Some(FourCC(*b"lvpr")),
        ..M3EditableProjectileGroupPart::default()
    });
    let mut lava_medi = M3MediTag::default();
    lava_medi.projectile_groups[0] = Some(FourCC(*b"lvpg"));

    let mut mesh_builder = SyntheticMeshBuilder::new(1, 1, 0, 0x0066);
    mesh_builder.set_media(*b"m3lv");
    let mesh_bytes = mesh_builder.build();

    write_test_archive(
        &m3_dir.join("tags").join("small.tag"),
        3,
        "small",
        &[
            make_tag(b"mesh", b"10lv", "100 Thermal River", &mesh_bytes),
            make_tag(b"medi", b"m3lv", "orange river", &lava_medi.to_bytes()),
            make_tag(b"prgr", b"lvpg", "river burn group", &lava_prgr.to_bytes()),
            make_tag(b"proj", b"lvpr", "river burn proj", &lava_proj.to_bytes()),
        ],
    );

    let report = import_m3_mp_assets(&m3_dir, &compact_path).expect("import compact MP base");
    assert_eq!(report.mesh_count, 1);

    let vfs = mandrake_common::game_vfs();
    let full_archive = TagArchive::open_lazy(
        vfs,
        &m3_dir.join("tags").join("small.tag").to_string_lossy(),
    )
    .expect("open full archive");
    let compact_archive =
        TagArchive::open_lazy(vfs, &compact_path.to_string_lossy()).expect("open compact archive");

    assert!(
        compact_archive
            .find_tag_by_id(FourCC(*b"medi"), FourCC(*b"m3lv"))
            .is_some()
    );
    assert!(
        compact_archive
            .find_tag_by_id(FourCC(*b"prgr"), FourCC(*b"lvpg"))
            .is_some()
    );
    assert!(
        compact_archive
            .find_tag_by_id(FourCC(*b"proj"), FourCC(*b"lvpr"))
            .is_some()
    );

    let m2 = synthetic_m2_archive();
    let (_, _, full_summary) = patch_m3_mesh_for_m2(
        &mesh_bytes,
        FourCC(*b"10lv"),
        &m2,
        &full_archive,
        M3PatchOptions::default(),
    )
    .expect("patch with full archive");
    let (_, _, compact_summary) = patch_m3_mesh_for_m2(
        &mesh_bytes,
        FourCC(*b"10lv"),
        &m2,
        &compact_archive,
        M3PatchOptions::default(),
    )
    .expect("patch with compact archive");

    assert_eq!(full_summary.mapped_media, Some(FourCC(*b"icte")));
    assert_eq!(compact_summary.mapped_media, Some(FourCC(*b"icte")));
}

#[test]
fn patch_m3_mesh_handles_overflowing_header_offsets_without_panic() {
    let m2 = synthetic_m2_archive();
    let m3 = TagArchive::from_monolith_tags("empty_m3", Vec::new()).unwrap();

    let mut malformed = vec![0u8; MeshTag::HEADER_SIZE];
    malformed[8..10].copy_from_slice(&u16::MAX.to_be_bytes());
    malformed[10..12].copy_from_slice(&u16::MAX.to_be_bytes());
    malformed[12..16].copy_from_slice(&u32::MAX.to_be_bytes());
    malformed[36..40].copy_from_slice(&u32::MAX.to_be_bytes());
    malformed[40..44].copy_from_slice(&(u32::MAX - 4).to_be_bytes());
    malformed[52..56].copy_from_slice(&u32::MAX.to_be_bytes());
    malformed[56..60].copy_from_slice(&(u32::MAX - 4).to_be_bytes());

    let res = patch_m3_mesh_for_m2(
        &malformed,
        FourCC(*b"bad1"),
        &m2,
        &m3,
        M3PatchOptions::default(),
    );
    assert!(res.is_err());

    let mut valid_cells_bad_tables = SyntheticMeshBuilder::new(1, 1, 0, 0x0066).build();
    valid_cells_bad_tables[36..40].copy_from_slice(&10u32.to_be_bytes());
    valid_cells_bad_tables[40..44].copy_from_slice(&(u32::MAX - 2).to_be_bytes());
    valid_cells_bad_tables[52..56].copy_from_slice(&10u32.to_be_bytes());
    valid_cells_bad_tables[56..60].copy_from_slice(&(u32::MAX - 2).to_be_bytes());

    let _ = patch_m3_mesh_for_m2(
        &valid_cells_bad_tables,
        FourCC(*b"bad2"),
        &m2,
        &m3,
        M3PatchOptions::default(),
    );
}

#[test]
fn manifest_escapes_control_chars_and_validates_fourccs() {
    let manifest = M3M2Manifest {
        schema: 1,
        native_m2_units: false,
        native_m2_unit_meshes: vec![FourCC(*b"10ph"), FourCC(*b"a\"b\\")],
        requires_m3_base: false,
        redistributable: true,
        name: Some("Line 1\nLine \"2\"\r\t\\path\x07\x1b\x7fend".into()),
    };
    let toml_str = manifest.to_toml();
    assert!(!toml_str.contains('\r'));
    assert!(!toml_str.contains('\t'));
    assert!(!toml_str.contains('\x07'));
    assert!(!toml_str.contains('\x1b'));
    assert!(!toml_str.contains('\x7f'));

    let parsed = M3M2Manifest::from_toml(&toml_str).expect("round-trip escaped manifest");
    assert_eq!(parsed, manifest);

    for bad_toml in [
        "native_m2_unit_meshes = [\"ab\\nc\"]\n",
        "native_m2_unit_meshes = [\"ab\\tc\"]\n",
        "native_m2_unit_meshes = [\"\\u0001abc\"]\n",
        "native_m2_unit_meshes = [\"\\u007Fabc\"]\n",
    ] {
        assert!(
            M3M2Manifest::from_toml(bad_toml).is_err(),
            "expected rejection for {bad_toml:?}"
        );
    }

    let injected = M3M2Manifest {
        native_m2_unit_meshes: vec![FourCC(*b"a\nb\0")],
        ..M3M2Manifest::default()
    };
    let emitted = injected.to_toml();
    assert!(emitted.contains("\\n"));
    assert!(emitted.contains("\\u0000"));
    assert!(M3M2Manifest::from_toml(&emitted).is_err());
}

#[test]
fn discovery_fails_closed_on_corrupt_archive_or_invalid_manifest() {
    let tmp = TempDir::new("discovery_fail_closed");
    let maps_dir = tmp.0.join(M3_MAPS_SUBDIR);
    fs::create_dir_all(&maps_dir).unwrap();

    let missing_path = maps_dir.join("does_not_exist.tag");
    assert!(is_non_redistributable_m3_archive(&missing_path));

    let corrupt_path = maps_dir.join("corrupt.tag");
    fs::write(&corrupt_path, b"not a valid monolith archive").unwrap();
    assert!(is_non_redistributable_m3_archive(&corrupt_path));

    let mesh_bytes = SyntheticMeshBuilder::new(1, 1, 0, 0x0066).build();

    let bad_manifest_path = maps_dir.join("bad_manifest.tag");
    let bad_manifest_bytes = M3TextTag {
        text: "schema = 0\nredistributable = [broken\n".to_owned(),
    }
    .to_bytes();
    write_test_archive(
        &bad_manifest_path,
        1,
        "Bad Manifest Plugin",
        &[
            make_tag(b"mesh", b"10bm", "100 Bad Manifest Map", &mesh_bytes),
            make_tag(b"text", b"m3m2", "m3m2", &bad_manifest_bytes),
        ],
    );
    assert!(is_non_redistributable_m3_archive(&bad_manifest_path));

    let no_manifest_path = maps_dir.join("plain_plugin.tag");
    write_test_archive(
        &no_manifest_path,
        1,
        "Plain Plugin",
        &[make_tag(b"mesh", b"10pl", "100 Plain Map", &mesh_bytes)],
    );
    assert!(!is_non_redistributable_m3_archive(&no_manifest_path));

    let redist_path = maps_dir.join("redist_pack.tag");
    let redist_bytes = M3TextTag {
        text: M3M2Manifest {
            requires_m3_base: false,
            redistributable: true,
            name: Some("Redist Pack".into()),
            ..M3M2Manifest::default()
        }
        .to_toml(),
    }
    .to_bytes();
    write_test_archive(
        &redist_path,
        1,
        "Redist Pack",
        &[
            make_tag(b"mesh", b"10rd", "100 Redist Map", &mesh_bytes),
            make_tag(b"text", b"m3m2", "m3m2", &redist_bytes),
        ],
    );
    assert!(!is_non_redistributable_m3_archive(&redist_path));

    let non_redist_path = maps_dir.join("non_redist_pack.tag");
    let non_redist_bytes = M3TextTag {
        text: M3M2Manifest {
            requires_m3_base: false,
            redistributable: false,
            name: Some("Non Redist Pack".into()),
            ..M3M2Manifest::default()
        }
        .to_toml(),
    }
    .to_bytes();
    write_test_archive(
        &non_redist_path,
        1,
        "Non Redist Pack",
        &[
            make_tag(b"mesh", b"10nr", "100 Non Redist Map", &mesh_bytes),
            make_tag(b"text", b"m3m2", "m3m2", &non_redist_bytes),
        ],
    );
    assert!(is_non_redistributable_m3_archive(&non_redist_path));

    let sources = discover_m3_assets_with_dirs(None, Some(&maps_dir), None);
    let bad_plugin = sources
        .plugins
        .iter()
        .find(|p| p.file_name == "bad_manifest.tag")
        .expect("bad_manifest plugin discovered");
    assert!(!bad_plugin.redistributable);
    assert!(bad_plugin.manifest.is_none());

    let plain_plugin = sources
        .plugins
        .iter()
        .find(|p| p.file_name == "plain_plugin.tag")
        .expect("plain_plugin discovered");
    assert!(plain_plugin.redistributable);

    let redist_plugin = sources
        .plugins
        .iter()
        .find(|p| p.file_name == "redist_pack.tag")
        .expect("redist_pack discovered");
    assert!(redist_plugin.redistributable);

    let non_redist_plugin = sources
        .plugins
        .iter()
        .find(|p| p.file_name == "non_redist_pack.tag")
        .expect("non_redist_pack discovered");
    assert!(!non_redist_plugin.redistributable);
}

#[test]
fn patch_m3_mesh_remaps_sloped_terrain_and_preserves_obstacles() {
    let m2 = synthetic_m2_archive();
    let m3 = TagArchive::from_monolith_tags(
        "m3_sloped_test",
        vec![make_tag(
            b"scen",
            b"petr",
            "tree",
            &make_m3_scen_bytes(0x1c87),
        )],
    )
    .unwrap();

    let mut builder = SyntheticMeshBuilder::new(1, 1, 0, 0x0066);
    builder.set_cell(1, 1, 0, 0x0044);
    builder.set_cell_full(2, 1, -1024, 0x1846, -1024, -1);
    builder.set_cell_full(3, 1, -1536, 0x0464, -1024, -1);
    builder.set_cell(4, 1, 0, 0x0055);
    builder.set_cell(5, 1, 0, 0x00ee);
    builder.set_cell(6, 1, 0, 0x02ff);
    builder.set_cell_full(7, 1, -1024, 0x0844, -1024, -1);
    builder.set_cell_full(8, 1, 0, 0x1d46, -1024, -400);

    let tree_p = builder.add_palette(MarkerPaletteEntry::TYPE_SCENERY, *b"petr");
    builder.add_marker(
        0,
        MarkerPaletteEntry::TYPE_SCENERY,
        tree_p,
        1,
        (7 * 512 + 100, 512 + 100, 0),
    );

    let raw = builder.build();
    let (_, patched, summary) =
        patch_m3_mesh_for_m2(&raw, FourCC(*b"slop"), &m2, &m3, M3PatchOptions::default()).unwrap();

    assert_eq!(summary.remapped_sloped_cells, 5);
    assert_eq!(summary.blocked_obstacle_cells, 1);

    let cw = patched.cell_width as usize;
    assert_eq!(patched.cells[cw + 1].flags, 0x0088);
    assert_eq!(patched.cells[cw + 2].flags, 0x1886);
    assert_eq!(patched.cells[cw + 3].flags, 0x0468);
    assert_eq!(patched.cells[cw + 4].flags, 0x0055);
    assert_eq!(patched.cells[cw + 5].flags, 0x00ee);
    assert_eq!(patched.cells[cw + 6].flags, 0x02ff);
    assert_eq!(patched.cells[cw + 7].flags, 0x08ee);
    assert_eq!(patched.cells[cw + 8].flags, 0x0086);
    assert_eq!(patched.cells[cw + 8].model_index, -1);
}

#[test]
fn patch_m3_mesh_normalizes_bridge_cells_mesh_lod_and_media_coverage() {
    let m2 = synthetic_m2_archive();
    let m3 = TagArchive::from_monolith_tags("m3_bridge_test", Vec::new()).unwrap();

    let mut builder = SyntheticMeshBuilder::new(1, 1, 256, 0x0066);
    builder.set_media(*b"pehw");
    builder.set_all_media_height(-1152);

    for cy in 8..=16 {
        for cx in 0..24 {
            builder.set_cell_full(cx, cy, -2048, 0x3d33, -1152, -1);
        }
    }
    for cy in 6..=18 {
        for cx in 10..=14 {
            builder.set_cell_full(cx, cy, 1068, 0x3d66, -1152, -3130);
        }
    }

    let cov_width = 32i16 * 8;
    let mut raw_cov = Vec::new();
    for py in 0..(32 * 8) {
        if (8 * 8..16 * 8).contains(&py) {
            raw_cov.extend_from_slice(&(-1i16).to_be_bytes());
            raw_cov.extend_from_slice(&(24i16 * 8 - 1).to_be_bytes());
        }
        raw_cov.extend_from_slice(&cov_width.to_be_bytes());
    }
    builder.set_media_coverage(raw_cov);
    builder.set_mesh_lod(vec![0xfff0u16; 16 * 16]);

    let raw = builder.build();
    let unpatched = MeshTag::from_bytes(&raw).unwrap();
    let cw = unpatched.cell_width;
    let ch = unpatched.cell_height;

    assert!(MeshLod::from_mesh_bytes(&raw, cw, ch).is_some());
    let orig_cov = MediaCoverage::from_mesh_bytes(&raw, cw, ch);

    let bridge_x = 12 * 512 + 256;
    let bridge_y = 12 * 512 + 256;
    let west_river_x = 4 * 512 + 256;
    let east_river_x = 18 * 512 + 256;
    let river_y = 12 * 512 + 256;
    let dry_bank_x = 28 * 512 + 256;

    assert_eq!(
        unpatched.mesh_height(bridge_x, bridge_y, MeshHeightMode::Surface),
        -1152
    );
    assert!(orig_cov.pixel_is_media(0, 12 * 8 + 4));
    assert!(orig_cov.point_is_media(bridge_x, bridge_y));
    assert!(orig_cov.point_is_media(east_river_x, river_y));

    let (patched_bytes, patched_mesh, summary) =
        patch_m3_mesh_for_m2(&raw, FourCC(*b"brid"), &m2, &m3, M3PatchOptions::default()).unwrap();
    assert_eq!(summary.mapped_media, Some(FourCC(*b"wate")));

    let bridge_cell = patched_mesh.cell_at(12, 12).unwrap();
    assert_eq!(bridge_cell.flags, 0x2066);
    assert_eq!(bridge_cell.flags & 0x0100, 0);
    assert_eq!(bridge_cell.model_index, -1);
    assert_eq!(bridge_cell.physical_height, 1068);
    assert_eq!(
        patched_mesh.mesh_height(bridge_x, bridge_y, MeshHeightMode::Surface),
        1068
    );

    let river_cell = patched_mesh.cell_at(4, 12).unwrap();
    assert_eq!(river_cell.flags, 0x3d33);
    assert_eq!(river_cell.model_index, -1);
    assert_eq!(
        patched_mesh.mesh_height(west_river_x, river_y, MeshHeightMode::Surface),
        -1152
    );
    assert_eq!(
        patched_mesh.mesh_height(east_river_x, river_y, MeshHeightMode::Surface),
        -1152
    );

    assert_eq!(
        &patched_bytes[MeshLod::SECTION_OFFSET..MeshLod::SECTION_OFFSET + 8],
        &[0u8; 8]
    );
    assert!(MeshLod::from_mesh_bytes(&patched_bytes, cw, ch).is_none());

    let patched_cov = MediaCoverage::from_mesh_bytes(&patched_bytes, cw, ch);
    assert!(patched_cov.pixel_is_media(0, 12 * 8 + 4));
    assert!(patched_cov.point_is_media(16, river_y));
    assert!(patched_cov.point_is_media(west_river_x, river_y));
    assert!(!patched_cov.point_is_media(bridge_x, bridge_y));
    assert!(patched_cov.point_is_media(east_river_x, river_y));
    assert!(!patched_cov.point_is_media(dry_bank_x, river_y));
    assert!(patched_bytes.len() > raw.len());

    let mut shrink_builder = SyntheticMeshBuilder::new(1, 1, -2048, 0x3d33);
    shrink_builder.set_media(*b"pehw");
    shrink_builder.set_all_media_height(-1152);
    for cy in 0..16 {
        for cx in 0..32 {
            shrink_builder.set_cell_full(cx, cy, 1068, 0x3d66, -1152, -500);
        }
    }
    let mut full_wet_cov = Vec::new();
    for _ in 0..(32 * 8) {
        full_wet_cov.extend_from_slice(&(-1i16).to_be_bytes());
        full_wet_cov.extend_from_slice(&cov_width.to_be_bytes());
    }
    shrink_builder.set_media_coverage(full_wet_cov);
    let shrink_raw = shrink_builder.build();
    let (shrink_patched_bytes, _, _) = patch_m3_mesh_for_m2(
        &shrink_raw,
        FourCC(*b"shrk"),
        &m2,
        &m3,
        M3PatchOptions::default(),
    )
    .unwrap();
    assert_eq!(shrink_patched_bytes.len(), shrink_raw.len());
    let shrink_cov = MediaCoverage::from_mesh_bytes(&shrink_patched_bytes, cw, ch);
    assert!(!shrink_cov.point_is_media(256, 4 * 512 + 256));
    assert!(shrink_cov.point_is_media(256, 24 * 512 + 256));

    let empty_m2 = TagArchive::from_monolith_tags("empty_m2", Vec::new()).unwrap();
    let (no_media_bytes, no_media_mesh, no_media_summary) = patch_m3_mesh_for_m2(
        &raw,
        FourCC(*b"brid"),
        &empty_m2,
        &m3,
        M3PatchOptions::default(),
    )
    .unwrap();
    assert_eq!(no_media_summary.mapped_media, None);
    assert_eq!(
        &no_media_bytes[MediaCoverage::SECTION_OFFSET..MediaCoverage::SECTION_OFFSET + 8],
        &[0u8; 8]
    );
    assert_eq!(no_media_mesh.cell_at(4, 12).unwrap().flags, 0x2033);
    assert_eq!(no_media_mesh.cell_at(12, 12).unwrap().flags, 0x2066);
}

#[test]
fn netgame_target_scenery_never_stamps_impassable_cells_and_schema_is_v3() {
    assert_eq!(PATCH_SCHEMA_V, 3);

    for flag_bits in [0x0449u32, 0x0409, 0x0009, 0x1888] {
        assert!(
            !is_solid_m3_scenery_flags(flag_bits),
            "netgame target scenery {flag_bits:#06x} must not be solid"
        );
    }
    assert!(is_solid_m3_scenery_flags(0x0001));
    assert!(is_solid_m3_scenery_flags(0x1880));

    let m2 = synthetic_m2_archive();
    let m3 = TagArchive::from_monolith_tags(
        "m3_netgame_flags",
        vec![
            make_tag(b"scen", b"fg49", "ctf flag", &make_m3_scen_bytes(0x0449)),
            make_tag(b"scen", b"fg09", "ball", &make_m3_scen_bytes(0x0409)),
            make_tag(b"scen", b"fg00", "target", &make_m3_scen_bytes(0x0009)),
            make_tag(b"scen", b"st01", "statue", &make_m3_scen_bytes(0x0001)),
            make_tag(b"scen", b"tr80", "tree", &make_m3_scen_bytes(0x1880)),
        ],
    )
    .unwrap();

    let mut builder = SyntheticMeshBuilder::new(1, 1, 1068, 0x3d66);
    builder.set_all_media_height(-1152);
    let p_fg49 = builder.add_palette(MarkerPaletteEntry::TYPE_SCENERY, *b"fg49");
    let p_fg09 = builder.add_palette(MarkerPaletteEntry::TYPE_SCENERY, *b"fg09");
    let p_fg00 = builder.add_palette(MarkerPaletteEntry::TYPE_SCENERY, *b"fg00");
    let p_st01 = builder.add_palette(MarkerPaletteEntry::TYPE_SCENERY, *b"st01");
    let p_tr80 = builder.add_palette(MarkerPaletteEntry::TYPE_SCENERY, *b"tr80");

    builder.add_marker(
        0,
        MarkerPaletteEntry::TYPE_SCENERY,
        p_fg49,
        1,
        (11 * 512 + 256, 11 * 512 + 256, 1068),
    );
    builder.add_marker(
        0,
        MarkerPaletteEntry::TYPE_SCENERY,
        p_fg09,
        2,
        (12 * 512 + 256, 12 * 512 + 256, 1068),
    );
    builder.add_marker(
        0,
        MarkerPaletteEntry::TYPE_SCENERY,
        p_fg00,
        3,
        (13 * 512 + 256, 13 * 512 + 256, 1068),
    );
    builder.add_marker(
        0,
        MarkerPaletteEntry::TYPE_SCENERY,
        p_st01,
        4,
        (2 * 512 + 256, 2 * 512 + 256, 1068),
    );
    builder.add_marker(
        0,
        MarkerPaletteEntry::TYPE_SCENERY,
        p_tr80,
        5,
        (3 * 512 + 256, 3 * 512 + 256, 1068),
    );

    let raw = builder.build();
    let (_, patched, summary) =
        patch_m3_mesh_for_m2(&raw, FourCC(*b"flag"), &m2, &m3, M3PatchOptions::default()).unwrap();

    assert_eq!(summary.stripped_scenery_palettes, 5);
    assert_eq!(summary.blocked_obstacle_cells, 2);
    assert_eq!(patched.cell_at(11, 11).unwrap().flags, 0x2066);
    assert_eq!(patched.cell_at(12, 12).unwrap().flags, 0x2066);
    assert_eq!(patched.cell_at(13, 13).unwrap().flags, 0x2066);
    assert_eq!(patched.cell_at(2, 2).unwrap().flags, 0x20ee);
    assert_eq!(patched.cell_at(3, 3).unwrap().flags, 0x20ee);
}
