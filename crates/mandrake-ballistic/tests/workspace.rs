use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use mandrake_ballistic::app::BallisticApp;
use mandrake_ballistic::catalog::{OriginFilter, TagCatalog, TagKey, TagOrigin};
use mandrake_ballistic::data_dir::{
    DataDirValidation, normalize_myth3_dir, read_myth3_dir_from_toml, validate_myth3_dir,
};
use mandrake_ballistic::defaults::{MVP_CREATABLE_GROUPS, inspect_tag, validate_fourcc_input};
use mandrake_ballistic::launch::prepare_plugin_for_launch;
use mandrake_ballistic::parse_cli;
use mandrake_ballistic::project::PluginProject;
use mandrake_ballistic::theme::{
    BALLISTIC_STATE_NAME, BallisticPalette, BallisticState, BallisticTheme,
};
use mandrake_common::FourCC;
use mandrake_tag::archive_writer::{MonolithTag, write_monolith};
use mandrake_tag::header::{SBEntryTag, SBMonoHeader, SBTagHeader, encode_c_string};
use mandrake_tag::m3::{
    GlliTag, GrspTag, LoliTag, M3AmsoTag, M3EditableLpgrTag, M3EditableMesh, M3EditableMonsterTag,
    M3EditableProjectileGroupTag, M3EditableProjectileTag, M3EditableSceneryTag, M3EditableUnitTag,
    M3MediTag, M3MeshTag, M3TempTag, M3TextTag, M3WindTag, TxstTag, m3_entry_tag_display_name,
    make_m3_entry_tag, open_m3_tags_with_plugins, save_loose_m3_tag,
};
use mandrake_tag::stli::StringListTag;
use mandrake_tag::tag_files::{TYPE_PATCH, TYPE_PLUGIN};

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "mandrake_ballistic_test_{label}_{}_{n}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn make_header(group: &[u8; 4], id: &[u8; 4], name: &str, version: i16) -> SBTagHeader {
    SBTagHeader {
        identifier: 0,
        flags: 0,
        tag_type_idx: 0,
        name: encode_c_string(name),
        tag_type: FourCC(*group),
        tag_id: FourCC(*id),
        tag_data_offset: 0,
        tag_data_size: 0,
        user_data: 0,
        version,
        destination: 0,
        owner_index: 0,
        signature: SBTagHeader::SIGNATURE,
    }
}

fn make_tag(group: &[u8; 4], id: &[u8; 4], name: &str, data: &[u8]) -> MonolithTag {
    MonolithTag {
        header: make_header(group, id, name, if group == b"mesh" { 11 } else { 1 }),
        data: data.to_vec(),
    }
}

fn write_archive(
    path: &Path,
    archive_type: i16,
    name: &str,
    entries: &[SBEntryTag],
    tags: &[MonolithTag],
) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create archive parent dir");
    }
    let header = SBMonoHeader {
        r#type: archive_type,
        version: 0,
        name: encode_c_string(name),
        description: [0; 64],
        entry_tag_count: 0,
        tag_list_count: 0,
        checksum: [0; 4],
        flags: 0,
        size: 0,
        header_checksum: [0; 4],
        padding: [0; 4],
        signature: SBMonoHeader::SIG_DNG2,
    };
    let bytes = write_monolith(&header, entries, tags).expect("write monolith");
    fs::write(path, bytes).expect("write archive file");
}

fn make_linked_mesh_bytes() -> Vec<u8> {
    let mut mesh = M3EditableMesh::new_flat(2, 2).expect("flat mesh");
    mesh.header.terrain_txst = Some(FourCC(*b"tx01"));
    mesh.header.global_lighting_tag = Some(FourCC(*b"gl01"));
    mesh.header.string_list_tag = Some(FourCC(*b"st01"));
    mesh.header.media_tag = Some(FourCC(*b"md01"));
    mesh.header.ambient_sound_tag = Some(FourCC(*b"am01"));
    mesh.header.wind_tag = Some(FourCC(*b"wd01"));
    mesh.header.journal_text_tag = Some(FourCC(*b"tx99"));
    mesh.to_bytes().expect("serialize mesh")
}

fn build_synthetic_m3_dir(label: &str) -> TempDir {
    let tmp = TempDir::new(label);
    let root = tmp.path();

    let mesh_bytes = make_linked_mesh_bytes();
    let glli_bytes = GlliTag {
        colors: [[0x5000; 4]; 4],
        vectors: [0, 32768, 56756, 0, -32768, 56756],
        extension: None,
    }
    .to_bytes();
    let txst_bytes = mandrake_ballistic::defaults::default_payload_for_group(
        FourCC(*b"txst"),
        "terrain colormap",
    )
    .expect("default txst");
    let stli_bytes = StringListTag {
        strings: vec!["Synthetic Valley".to_owned()],
    }
    .to_bytes();
    let medi_bytes = M3MediTag::default().to_bytes();
    let amso_bytes = M3AmsoTag::default().to_bytes();
    let wind_bytes = M3WindTag::default().to_bytes();
    let journal_bytes = M3TextTag {
        text: "Journal entry line 1\nLine 2".to_owned(),
    }
    .to_bytes();

    write_archive(
        &root.join("tags/small.tag"),
        3,
        "small",
        &[make_m3_entry_tag(
            FourCC(*b"m001"),
            2,
            "01 valley",
            "Synthetic Valley",
        )],
        &[
            make_tag(b"mesh", b"m001", "01 valley", &mesh_bytes),
            make_tag(b"glli", b"gl01", "daylight", &glli_bytes),
            make_tag(b"stli", b"st01", "valley strings", &stli_bytes),
            make_tag(b"medi", b"md01", "river water", &medi_bytes),
            make_tag(b"amso", b"am01", "valley breeze", &amso_bytes),
            make_tag(b"wind", b"wd01", "gentle wind", &wind_bytes),
            make_tag(b"text", b"tx99", "valley journal", &journal_bytes),
            make_tag(b"text", b"dup1", "base shared", b"from_base"),
        ],
    );

    write_archive(
        &root.join("tags/large.tag"),
        3,
        "large",
        &[],
        &[make_tag(b"txst", b"tx01", "valley colormap", &txst_bytes)],
    );

    write_archive(
        &root.join("plugins/ffPatch.tag"),
        TYPE_PATCH,
        "ffPatch",
        &[],
        &[
            make_tag(b"text", b"dup1", "patch shared", b"from_patch"),
            make_tag(b"text", b"pt01", "patch only", b"patch_payload"),
        ],
    );

    write_archive(
        &root.join("plugins/ballistic.tag"),
        TYPE_PLUGIN,
        "ballistic",
        &[],
        &[make_tag(b"skmd", b"soso", "sound source", b"helper_model")],
    );

    write_archive(
        &root.join("plugins/ExtraPack.tag"),
        TYPE_PLUGIN,
        "ExtraPack",
        &[],
        &[
            make_tag(b"text", b"dup1", "plugin shared", b"from_plugin"),
            make_tag(b"text", b"pl01", "extra plugin note", b"plugin_payload"),
        ],
    );

    save_loose_m3_tag(
        root,
        &make_header(b"text", b"dup1", "local shared", 1),
        b"from_local",
    )
    .expect("write local override");
    save_loose_m3_tag(
        root,
        &make_header(b"text", b"lc01", "local only", 1),
        b"local_payload",
    )
    .expect("write local tag");

    tmp
}

#[test]
fn data_dir_validation_normalization_and_toml_reading() {
    assert_eq!(validate_myth3_dir(None), DataDirValidation::Unconfigured);

    let empty = TempDir::new("empty_dir");
    assert!(matches!(
        validate_myth3_dir(Some(empty.path())),
        DataDirValidation::Invalid { .. }
    ));

    let m3 = build_synthetic_m3_dir("validate");
    assert_eq!(
        normalize_myth3_dir(&m3.path().join("tags")),
        m3.path().to_path_buf()
    );

    let validation = validate_myth3_dir(Some(m3.path()));
    match validation {
        DataDirValidation::Valid {
            ballistic_plugin,
            has_patch,
            plugin_count,
            has_local,
        } => {
            assert!(ballistic_plugin.is_some());
            assert!(has_patch);
            assert_eq!(plugin_count, 1);
            assert!(has_local);
        }
        other => panic!("expected Valid, got {other:?}"),
    }

    let conf_dir = TempDir::new("toml_conf");
    let toml_path = conf_dir.path().join("mandrake.toml");
    fs::write(
        &toml_path,
        format!(
            "[game]\nmyth3_data = \"{}\"\n",
            m3.path().to_string_lossy().replace('\\', "\\\\")
        ),
    )
    .expect("write mandrake.toml");
    assert_eq!(
        read_myth3_dir_from_toml(&toml_path),
        Some(m3.path().to_path_buf())
    );
}

#[test]
fn catalog_loads_layers_tracks_origins_filters_and_finds_duplicates() {
    let m3 = build_synthetic_m3_dir("catalog");
    let catalog = TagCatalog::load(m3.path()).expect("load catalog");

    assert!(catalog.ballistic_plugin().is_some());
    assert_eq!(catalog.installed_plugins().len(), 1);
    assert_eq!(catalog.installed_plugins()[0].file_name, "ExtraPack.tag");

    let groups = catalog.groups();
    let group_ids: Vec<&str> = groups.iter().map(|g| g.group.as_str()).collect();
    let mut sorted = group_ids.clone();
    sorted.sort();
    assert_eq!(group_ids, sorted, "groups must be sorted alphabetically");
    assert!(group_ids.contains(&"mesh"));
    assert!(group_ids.contains(&"txst"));
    assert!(group_ids.contains(&"text"));

    let dup_key = TagKey::new(FourCC(*b"text"), FourCC(*b"dup1"));
    let winning = catalog.get(dup_key).expect("dup1 present");
    assert_eq!(winning.origin, TagOrigin::Local);
    assert_eq!(catalog.read_tag_bytes(dup_key).unwrap(), b"from_local");

    let patch_key = TagKey::new(FourCC(*b"text"), FourCC(*b"pt01"));
    assert_eq!(
        catalog.get(patch_key).unwrap().origin,
        TagOrigin::Patch("ffPatch.tag".to_owned())
    );

    let plugin_key = TagKey::new(FourCC(*b"text"), FourCC(*b"pl01"));
    assert_eq!(
        catalog.get(plugin_key).unwrap().origin,
        TagOrigin::Plugin("ExtraPack.tag".to_owned())
    );

    let base_mesh = TagKey::new(FourCC(*b"mesh"), FourCC(*b"m001"));
    assert_eq!(
        catalog.get(base_mesh).unwrap().origin,
        TagOrigin::Base("small.tag".to_owned())
    );

    let dups = catalog.find_duplicates();
    assert_eq!(dups.len(), 1);
    assert_eq!(dups[0].key, dup_key);
    assert_eq!(dups[0].occurrences.len(), 4);
    assert_eq!(
        dups[0].occurrences[0].origin,
        TagOrigin::Base("small.tag".to_owned())
    );
    assert_eq!(
        dups[0].occurrences[1].origin,
        TagOrigin::Patch("ffPatch.tag".to_owned())
    );
    assert_eq!(
        dups[0].occurrences[2].origin,
        TagOrigin::Plugin("ExtraPack.tag".to_owned())
    );
    assert_eq!(dups[0].occurrences[3].origin, TagOrigin::Local);

    let by_name = catalog.filter_tags("valley", None, Some(OriginFilter::All));
    assert!(by_name.iter().any(|e| e.key == base_mesh));
    let only_local = catalog.filter_tags("", None, Some(OriginFilter::Local));
    assert_eq!(only_local.len(), 2);
}

#[test]
fn project_creates_every_mvp_tag_type_with_valid_roundtrip_payload() {
    let mut project = PluginProject::new_empty();
    assert!(!project.dirty);

    for (idx, info) in MVP_CREATABLE_GROUPS.iter().enumerate() {
        let id_str = format!("t{:03}", idx);
        let id = validate_fourcc_input(&id_str).expect("valid fourcc");
        let key = project
            .create_tag(info.group, id, &format!("test {}", info.group))
            .expect("create mvp tag");
        let tag = project.get_tag(key).expect("tag stored");
        let inspection = inspect_tag(info.group, &tag.data);
        assert!(
            inspection.parse_error.is_none(),
            "inspect_tag failed for {}: {:?}",
            info.group,
            inspection.parse_error
        );

        match &info.group.0 {
            b"mesh" => {
                let parsed = M3MeshTag::from_bytes(&tag.data).expect("parse mesh");
                assert_eq!(parsed.mesh.submesh_w, 2);
                assert_eq!(parsed.mesh.submesh_h, 2);
            }
            b"txst" => {
                let parsed = TxstTag::from_bytes(&tag.data).expect("parse txst");
                assert_eq!(parsed.stacks.len(), 1);
                let rgba = parsed.stacks[0].textures[0]
                    .decode_rgba()
                    .expect("decode default txst");
                assert_eq!(rgba.len(), 16 * 16 * 4);
            }
            b"glli" => {
                GlliTag::from_bytes(&tag.data).expect("parse glli");
            }
            b"loli" => {
                LoliTag::from_bytes(&tag.data).expect("parse loli");
            }
            b"grsp" => {
                GrspTag::from_bytes(&tag.data).expect("parse grsp");
            }
            b"medi" => {
                M3MediTag::from_bytes(&tag.data).expect("parse medi");
            }
            b"amso" => {
                M3AmsoTag::from_bytes(&tag.data).expect("parse amso");
            }
            b"wind" => {
                M3WindTag::from_bytes(&tag.data).expect("parse wind");
            }
            b"stli" => {
                let stli = StringListTag::from_bytes(&tag.data).expect("parse stli");
                assert_eq!(stli.get(0), Some("test stli"));
            }
            b"text" => {
                let _ = M3TextTag::from_bytes(&tag.data);
            }
            b"temp" => {
                let _ = M3TempTag::from_bytes(&tag.data);
            }
            b"unit" => {
                M3EditableUnitTag::from_bytes(&tag.data).expect("parse unit");
                assert_eq!(tag.header.version, 2);
            }
            b"mons" => {
                M3EditableMonsterTag::from_bytes(&tag.data).expect("parse mons");
                assert_eq!(tag.header.version, 1);
            }
            b"proj" => {
                M3EditableProjectileTag::from_bytes(&tag.data).expect("parse proj");
                assert_eq!(tag.header.version, 2);
            }
            b"prgr" => {
                M3EditableProjectileGroupTag::from_bytes(&tag.data).expect("parse prgr");
                assert_eq!(tag.header.version, 1);
            }
            b"lpgr" => {
                M3EditableLpgrTag::from_bytes(&tag.data).expect("parse lpgr");
                assert_eq!(tag.header.version, 1);
            }
            b"scen" => {
                M3EditableSceneryTag::from_bytes(&tag.data).expect("parse scen");
                assert_eq!(tag.header.version, 2);
            }
            other => panic!("unexpected MVP group {other:?}"),
        }
    }

    assert!(project.dirty);
    assert_eq!(project.tags.len(), MVP_CREATABLE_GROUPS.len());
    assert_eq!(project.entry_tags.len(), 1);
}

#[test]
fn project_full_lifecycle_dependencies_save_and_runtime_open() {
    let m3 = build_synthetic_m3_dir("lifecycle");
    let catalog = TagCatalog::load(m3.path()).expect("load catalog");

    let mut project = PluginProject::new_empty();
    project.set_metadata(
        "Valley Remix".to_owned(),
        "https://example.invalid/valley".to_owned(),
    );
    assert!(project.dirty);

    let mesh_key = TagKey::new(FourCC(*b"mesh"), FourCC(*b"m001"));
    assert!(
        project
            .copy_from_catalog(&catalog, mesh_key)
            .expect("copy mesh")
    );
    assert!(
        !project
            .copy_from_catalog(&catalog, mesh_key)
            .expect("idempotent copy")
    );
    assert_eq!(project.entry_tags.len(), 1);
    assert_eq!(project.entry_tags[0].tag_id, FourCC(*b"m001"));

    let summary = project
        .collect_dependencies(&catalog, None)
        .expect("collect dependencies");
    assert_eq!(summary.roots, 1);
    assert!(
        summary
            .added
            .contains(&TagKey::new(FourCC(*b"txst"), FourCC(*b"tx01")))
    );
    assert!(
        summary
            .added
            .contains(&TagKey::new(FourCC(*b"glli"), FourCC(*b"gl01")))
    );
    assert!(
        summary
            .added
            .contains(&TagKey::new(FourCC(*b"stli"), FourCC(*b"st01")))
    );
    assert!(
        summary
            .added
            .contains(&TagKey::new(FourCC(*b"medi"), FourCC(*b"md01")))
    );
    assert!(
        summary
            .added
            .contains(&TagKey::new(FourCC(*b"amso"), FourCC(*b"am01")))
    );
    assert!(
        summary
            .added
            .contains(&TagKey::new(FourCC(*b"wind"), FourCC(*b"wd01")))
    );
    assert!(
        summary
            .added
            .contains(&TagKey::new(FourCC(*b"text"), FourCC(*b"tx99")))
    );

    let dup_key = project
        .duplicate_tag(
            Some(&catalog),
            mesh_key,
            FourCC(*b"m002"),
            "02 valley remix",
        )
        .expect("duplicate mesh");
    assert!(project.contains(dup_key));
    assert_eq!(project.entry_tags.len(), 2);

    assert!(
        project
            .duplicate_tag(Some(&catalog), mesh_key, FourCC(*b"m002"), "collide")
            .is_err()
    );

    let renamed_key = project
        .rename_or_reid_tag(dup_key, FourCC(*b"m003"), "03 valley final")
        .expect("rename/re-id mesh");
    assert!(!project.contains(dup_key));
    assert!(project.contains(renamed_key));
    assert!(
        project
            .entry_tags
            .iter()
            .any(|e| e.tag_id == FourCC(*b"m003"))
    );

    project.sync_entry_tags_from_meshes();
    let m001_entry = project
        .entry_tags
        .iter()
        .find(|e| e.tag_id == FourCC(*b"m001"))
        .expect("m001 entry");
    assert_eq!(m3_entry_tag_display_name(m001_entry), "01 valley");

    let custom_entry = make_m3_entry_tag(
        FourCC(*b"m003"),
        4,
        "03 valley final",
        "Valley Final Edition",
    );
    project.upsert_entry_tag(custom_entry);
    project.sync_entry_tags_from_meshes();
    let m003_entry = project
        .entry_tags
        .iter()
        .find(|e| e.tag_id == FourCC(*b"m003"))
        .expect("m003 entry");
    assert_eq!(
        m3_entry_tag_display_name(m003_entry),
        "Valley Final Edition"
    );

    assert!(project.delete_tag(TagKey::new(FourCC(*b"wind"), FourCC(*b"wd01"))));
    assert!(!project.contains(TagKey::new(FourCC(*b"wind"), FourCC(*b"wd01"))));

    let effective = project
        .effective_archive(Some(&catalog))
        .expect("effective archive");
    assert!(
        effective
            .find_tag_by_id(FourCC(*b"mesh"), FourCC(*b"m003"))
            .is_some()
    );
    assert!(
        effective
            .find_tag_by_id(FourCC(*b"wind"), FourCC(*b"wd01"))
            .is_some()
    );

    let plugin_path = m3.path().join("plugins/ValleyRemix.tag");
    project.save_as(&plugin_path).expect("save plugin");
    assert!(!project.dirty);
    assert_eq!(project.path.as_deref(), Some(plugin_path.as_path()));

    let reopened = PluginProject::open_file(&plugin_path).expect("reopen plugin");
    assert!(!reopened.dirty);
    assert_eq!(reopened.name, "Valley Remix");
    assert_eq!(reopened.url, "https://example.invalid/valley");
    assert_eq!(reopened.tags.len(), project.tags.len());
    assert_eq!(reopened.entry_tags.len(), 2);

    let runtime_archive =
        open_m3_tags_with_plugins(m3.path(), &["ValleyRemix"], false).expect("open via m3 runtime");
    let m003_entry_rt = runtime_archive
        .find_tag_by_id(FourCC(*b"mesh"), FourCC(*b"m003"))
        .expect("m003 visible to Mandrake runtime");
    let m003_bytes = runtime_archive
        .get_tag_data(m003_entry_rt)
        .expect("read m003 bytes");
    let parsed_rt = M3MeshTag::from_bytes(&m003_bytes).expect("parse m003 from runtime archive");
    assert_eq!(parsed_rt.mesh.submesh_w, 2);

    project
        .create_tag(FourCC(*b"text"), FourCC(*b"tmp1"), "temporary")
        .expect("create temp tag");
    assert!(project.dirty);
    project.revert().expect("revert to saved file");
    assert!(!project.dirty);
    assert!(!project.contains(TagKey::new(FourCC(*b"text"), FourCC(*b"tmp1"))));
}

#[test]
fn build_from_local_packages_loose_tags() {
    let m3 = build_synthetic_m3_dir("from_local");
    let project = PluginProject::build_from_local(m3.path()).expect("build from local");
    assert!(project.dirty);
    assert_eq!(project.tags.len(), 2);
    assert!(project.contains(TagKey::new(FourCC(*b"text"), FourCC(*b"dup1"))));
    assert!(project.contains(TagKey::new(FourCC(*b"text"), FourCC(*b"lc01"))));
}

#[test]
fn cli_and_fourcc_validation() {
    let parsed = parse_cli([
        "mandrake-ballistic".to_owned(),
        "--m3-data".to_owned(),
        "/games/m3".to_owned(),
        "--plugin".to_owned(),
        "/games/m3/plugins/test.tag".to_owned(),
    ])
    .expect("parse cli");
    assert_eq!(parsed.m3_data, Some(PathBuf::from("/games/m3")));
    assert_eq!(
        parsed.plugin,
        Some(PathBuf::from("/games/m3/plugins/test.tag"))
    );
    assert!(parse_cli(["mandrake-ballistic".to_owned(), "--unknown".to_owned()]).is_err());

    assert_eq!(validate_fourcc_input("m001"), Ok(FourCC(*b"m001")));
    assert!(validate_fourcc_input("abc").is_err());
    assert!(validate_fourcc_input("abcde").is_err());
    assert!(validate_fourcc_input("a\nb ").is_err());
}

#[test]
fn atomic_plugin_saves_replace_without_temp_leaks() {
    let m3 = build_synthetic_m3_dir("atomic_save");
    let plugins_dir = m3.path().join("plugins");
    let target = plugins_dir.join("AtomicTest.tag");

    let mut project = PluginProject::new_empty();
    project
        .create_tag(FourCC(*b"text"), FourCC(*b"t001"), "first")
        .expect("create first tag");
    project.save_as(&target).expect("initial save_as");
    assert_eq!(PluginProject::open_file(&target).unwrap().tags.len(), 1);

    project
        .create_tag(FourCC(*b"text"), FourCC(*b"t002"), "second")
        .expect("create second tag");
    project.save().expect("overwrite save");
    assert_eq!(PluginProject::open_file(&target).unwrap().tags.len(), 2);

    let mut unsaved = PluginProject::new_empty();
    unsaved
        .create_tag(FourCC(*b"text"), FourCC(*b"t003"), "preview")
        .expect("create preview tag");
    let staged = prepare_plugin_for_launch(&mut unsaved, m3.path()).expect("stage preview");
    assert!(staged.temp_file.as_ref().is_some_and(|p| p.is_file()));

    let leftover_temps: Vec<String> = fs::read_dir(&plugins_dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.ends_with(".tmp"))
        .collect();
    assert!(
        leftover_temps.is_empty(),
        "unexpected temp files left in plugins/: {leftover_temps:?}"
    );
}

#[test]
fn ballistic_theme_state_parse_and_save_preserves_unrelated_keys() {
    let tmp = TempDir::new("theme_state");

    assert_eq!(BallisticState::default().theme, BallisticTheme::System);
    assert_eq!(BallisticState::parse("").theme, BallisticTheme::System);
    assert_eq!(
        BallisticState::parse("[ballistic]\ntheme = \"unknown\"\n").theme,
        BallisticTheme::System
    );
    assert_eq!(
        BallisticState::parse("[ballistic]\ntheme = \"LIGHT\"\n").theme,
        BallisticTheme::Light
    );
    assert_eq!(
        BallisticState::parse("[ballistic]\ntheme = \"dark\"\n").theme,
        BallisticTheme::Dark
    );

    assert_eq!(
        BallisticTheme::System.to_egui_preference(),
        egui::ThemePreference::System
    );
    assert_eq!(
        BallisticTheme::Light.to_egui_preference(),
        egui::ThemePreference::Light
    );
    assert_eq!(
        BallisticTheme::Dark.to_egui_preference(),
        egui::ThemePreference::Dark
    );

    let seed = "\
# Ballistic user config
[ballistic]
# Unrelated editor setting
grid_snap = true

[custom]
note = \"keep me\"
";
    fs::write(tmp.path().join(BALLISTIC_STATE_NAME), seed).expect("write seed ballistic.toml");

    for theme in BallisticTheme::ALL {
        let state = BallisticState {
            theme,
            ..Default::default()
        };
        state.save(tmp.path()).expect("save ballistic.toml");
        let loaded = BallisticState::load(tmp.path());
        assert_eq!(loaded.theme, theme);

        let raw =
            fs::read_to_string(tmp.path().join(BALLISTIC_STATE_NAME)).expect("read ballistic.toml");
        assert!(raw.contains("# Ballistic user config"));
        assert!(raw.contains("grid_snap = true"));
        assert!(raw.contains("[custom]"));
        assert!(raw.contains("note = \"keep me\""));
    }
}

#[test]
fn parse_cli_supports_theme_and_capture_ui_and_rejects_invalid() {
    let default_cli = parse_cli(["mandrake-ballistic".to_owned()]).expect("empty args");
    assert_eq!(default_cli.theme, None);
    assert_eq!(default_cli.capture_ui_dir, None);

    for (arg, expected) in [
        ("system", BallisticTheme::System),
        ("light", BallisticTheme::Light),
        ("dark", BallisticTheme::Dark),
        ("Light", BallisticTheme::Light),
    ] {
        let cli = parse_cli([
            "mandrake-ballistic".to_owned(),
            "--theme".to_owned(),
            arg.to_owned(),
            "--capture-ui".to_owned(),
            "/tmp/ballistic-shots".to_owned(),
        ])
        .expect("parse valid --theme and --capture-ui");
        assert_eq!(cli.theme, Some(expected));
        assert_eq!(
            cli.capture_ui_dir,
            Some(PathBuf::from("/tmp/ballistic-shots"))
        );
    }

    assert!(parse_cli(["mandrake-ballistic".to_owned(), "--theme".to_owned()]).is_err());
    assert!(parse_cli(["mandrake-ballistic".to_owned(), "--capture-ui".to_owned()]).is_err());
    assert!(
        parse_cli([
            "mandrake-ballistic".to_owned(),
            "--theme".to_owned(),
            "sepia".to_owned(),
        ])
        .is_err()
    );
}

fn relative_luminance(c: egui::Color32) -> f64 {
    let channel = |v: u8| {
        let s = f64::from(v) / 255.0;
        if s <= 0.03928 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(c.r()) + 0.7152 * channel(c.g()) + 0.0722 * channel(c.b())
}

fn contrast_ratio(a: egui::Color32, b: egui::Color32) -> f64 {
    let la = relative_luminance(a);
    let lb = relative_luminance(b);
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

#[test]
fn configure_style_populates_dark_and_light_and_palettes_meet_wcag_contrast() {
    let ctx = egui::Context::default();
    BallisticApp::configure_style(&ctx);

    let dark_style = ctx.style_of(egui::Theme::Dark);
    let light_style = ctx.style_of(egui::Theme::Light);

    assert!(dark_style.visuals.dark_mode);
    assert!(!light_style.visuals.dark_mode);
    assert_eq!(dark_style.spacing.item_spacing, egui::Vec2::new(6.0, 4.0));
    assert_eq!(light_style.spacing.item_spacing, egui::Vec2::new(6.0, 4.0));
    assert_eq!(dark_style.spacing.button_padding, egui::Vec2::new(8.0, 4.0));
    assert_eq!(
        light_style.spacing.button_padding,
        egui::Vec2::new(8.0, 4.0)
    );
    assert_eq!(dark_style.spacing.interact_size.y, 22.0);
    assert_eq!(light_style.spacing.interact_size.y, 22.0);

    assert!(relative_luminance(dark_style.visuals.panel_fill) < 0.05);
    assert!(relative_luminance(light_style.visuals.panel_fill) > 0.85);
    assert!(
        contrast_ratio(
            dark_style.visuals.widgets.noninteractive.fg_stroke.color,
            dark_style.visuals.window_fill
        ) >= 11.0
    );
    assert!(
        contrast_ratio(
            light_style.visuals.widgets.noninteractive.fg_stroke.color,
            light_style.visuals.window_fill
        ) >= 12.0
    );
    assert!(
        contrast_ratio(
            light_style.visuals.selection.stroke.color,
            light_style.visuals.selection.bg_fill
        ) >= 4.5
    );
    assert!(
        contrast_ratio(
            dark_style.visuals.selection.stroke.color,
            dark_style.visuals.selection.bg_fill
        ) >= 4.5
    );

    let dark_pal = BallisticPalette::for_dark_mode(true);
    let light_pal = BallisticPalette::for_dark_mode(false);
    assert_eq!(dark_pal, BallisticPalette::dark());
    assert_eq!(light_pal, BallisticPalette::light());

    assert!(relative_luminance(dark_pal.canvas_bg) < 0.05);
    assert!(relative_luminance(dark_pal.card_bg) < 0.05);
    assert!(relative_luminance(light_pal.canvas_bg) > 0.85);
    assert!(relative_luminance(light_pal.card_bg) > 0.95);
    assert!(relative_luminance(light_pal.body_text) < 0.05);
    assert!(relative_luminance(dark_pal.body_text) > 0.70);

    let sample_origins = [
        TagOrigin::Base("small.tag".to_owned()),
        TagOrigin::Patch("ffPatch.tag".to_owned()),
        TagOrigin::Plugin("custom.tag".to_owned()),
        TagOrigin::Local,
        TagOrigin::Project,
    ];

    for (name, pal) in [("dark", dark_pal), ("light", light_pal)] {
        let pairs = [
            ("title_on_chrome", pal.title_text, pal.chrome_bg, 10.0),
            ("heading_on_card", pal.heading_text, pal.card_bg, 10.0),
            ("body_on_card", pal.body_text, pal.card_bg, 10.0),
            ("body_on_panel", pal.body_text, pal.panel_bg, 10.0),
            ("secondary_on_card", pal.secondary_text, pal.card_bg, 4.5),
            ("secondary_on_panel", pal.secondary_text, pal.panel_bg, 4.5),
            (
                "secondary_on_canvas",
                pal.secondary_text,
                pal.canvas_bg,
                4.5,
            ),
            (
                "secondary_on_legend",
                pal.secondary_text,
                pal.legend_bg,
                4.5,
            ),
            ("muted_on_card", pal.muted_text, pal.card_bg, 4.5),
            ("muted_on_panel", pal.muted_text, pal.panel_bg, 4.5),
            ("muted_on_canvas", pal.muted_text, pal.canvas_bg, 4.5),
            ("muted_on_chrome", pal.muted_text, pal.chrome_bg, 4.5),
            ("accent_on_card", pal.accent_text, pal.card_bg, 4.5),
            (
                "viewport_placeholder",
                pal.viewport_placeholder_text,
                pal.viewport_placeholder_bg,
                4.5,
            ),
            ("status_ok_on_panel", pal.status_ok_text, pal.panel_bg, 4.5),
            (
                "status_ok_on_canvas",
                pal.status_ok_text,
                pal.canvas_bg,
                4.5,
            ),
            (
                "status_warn_on_card",
                pal.status_warn_text,
                pal.card_bg,
                4.5,
            ),
            (
                "status_error_on_card",
                pal.status_error_text,
                pal.card_bg,
                4.5,
            ),
            (
                "status_error_on_panel",
                pal.status_error_text,
                pal.panel_bg,
                4.5,
            ),
            ("info_banner", pal.info_banner_text, pal.info_banner_bg, 6.0),
            ("warn_banner", pal.warn_banner_text, pal.warn_banner_bg, 6.0),
            (
                "readonly_banner",
                pal.readonly_banner_text,
                pal.readonly_banner_bg,
                6.0,
            ),
            (
                "error_banner",
                pal.error_banner_text,
                pal.error_banner_bg,
                6.0,
            ),
            (
                "error_banner_detail",
                pal.error_banner_detail_text,
                pal.error_banner_bg,
                6.0,
            ),
            ("primary_btn", pal.primary_btn_text, pal.primary_btn_bg, 4.5),
            ("run_btn", pal.run_btn_text, pal.run_btn_bg, 4.5),
            (
                "run_btn_disabled",
                pal.run_btn_disabled_text,
                pal.run_btn_disabled_bg,
                4.5,
            ),
            ("danger_btn", pal.danger_btn_text, pal.danger_btn_bg, 4.5),
            ("meta_badge", pal.meta_badge_text, pal.meta_badge_bg, 4.5),
            ("badge_valid", pal.badge_text, pal.badge_valid_bg, 4.5),
            (
                "badge_ballistic",
                pal.badge_text,
                pal.badge_ballistic_bg,
                4.5,
            ),
            (
                "badge_unconfigured",
                pal.badge_text,
                pal.badge_unconfigured_bg,
                4.5,
            ),
            ("badge_invalid", pal.badge_text, pal.badge_invalid_bg, 4.5),
        ];

        for (pair_name, fg, bg, min_ratio) in pairs {
            let ratio = contrast_ratio(fg, bg);
            assert!(
                ratio >= min_ratio,
                "{name} palette `{pair_name}` contrast {ratio:.2} < {min_ratio:.1} (fg={fg:?}, bg={bg:?})"
            );
        }

        for origin in &sample_origins {
            let bg = pal.origin_color(origin);
            let ratio = contrast_ratio(pal.badge_text, bg);
            assert!(
                ratio >= 4.5,
                "{name} palette origin badge `{}` contrast {ratio:.2} < 4.5 (bg={bg:?})",
                origin.short_label()
            );
        }
    }
}
