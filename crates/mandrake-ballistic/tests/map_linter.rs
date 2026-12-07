use mandrake_ballistic::app::BallisticApp;
use mandrake_ballistic::catalog::TagKey;
use mandrake_ballistic::map_linter::{
    LintCategory, LintFilterState, LintReport, LintSeverity, LintTarget, lint_mesh,
    render_linter_panel,
};
use mandrake_ballistic::mesh_edit::make_palette_entry;
use mandrake_ballistic::picking::{MESH_FLAG_CELL_IS_MEDIA, MESH_FLAG_CELL_VOID};
use mandrake_ballistic::project::PluginProject;
use mandrake_common::FourCC;
use mandrake_tag::archive_writer::MonolithTag;
use mandrake_tag::header::{SBTagHeader, encode_c_string};
use mandrake_tag::m3::{
    M3_MARKER_TYPE_LOCAL_PROJ_GROUP, M3_MARKER_TYPE_PROJECTILE, M3EditableMesh, TxstFormat,
    TxstStack, TxstTag, TxstTexture,
};
use mandrake_tag::map_action::{MapActionParameter, MapActionRecord};
use mandrake_tag::mesh::{MarkerEntry, MarkerPaletteEntry};
use mandrake_tag::unit::{MONSTER_TERRAIN_SPEEDS_OFFSET, TERRAIN_TYPE_COUNT};

fn add_raw_tag(
    project: &mut PluginProject,
    group: &[u8; 4],
    id: &[u8; 4],
    name: &str,
    data: Vec<u8>,
) {
    let header = SBTagHeader {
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
    };
    project.tags.push(MonolithTag { header, data });
}

fn make_txst_bytes(stack_count: usize) -> Vec<u8> {
    let tex = TxstTexture {
        format: TxstFormat::Raw8,
        flags: 0,
        width: 1,
        height: 1,
        metadata: [0; 3],
        data: vec![128],
    };
    let stacks = (0..stack_count)
        .map(|_| TxstStack {
            flags: 0,
            textures: vec![tex.clone()],
        })
        .collect();
    TxstTag { stacks }.to_bytes().expect("serialize txst")
}

fn make_unit_bytes(monster_tag: &[u8; 4]) -> Vec<u8> {
    let mut buf = vec![0xffu8; 128];
    buf[0..4].copy_from_slice(monster_tag);
    buf[4..8].copy_from_slice(&0u32.to_be_bytes());
    buf
}

fn make_mons_bytes(passable_terrain_types: &[usize]) -> Vec<u8> {
    let mut buf = vec![0u8; 1024];
    for t in 0..TERRAIN_TYPE_COUNT {
        let passable = passable_terrain_types.contains(&t);
        buf[MONSTER_TERRAIN_SPEEDS_OFFSET + t] = if passable { 0xff } else { 0 };
    }
    buf
}

fn make_marker(
    marker_type: i16,
    palette_index: i16,
    marker_id: i16,
    cell_x: i32,
    cell_y: i32,
) -> MarkerEntry {
    MarkerEntry {
        flags: 0,
        marker_type,
        palette_index,
        marker_id,
        difficulty_flags: 0,
        x: cell_x * 512 + 256,
        y: cell_y * 512 + 256,
        z: 0,
        yaw: 0,
        pitch: 0,
        roll: 0,
        type_data: [0u8; 32],
    }
}

fn make_action(id: u16, tag: &[u8; 4], parameters: Vec<MapActionParameter>) -> MapActionRecord {
    MapActionRecord {
        identifier: id,
        kind: 0,
        tag: u32::from_be_bytes(*tag),
        flags: 0,
        delay: 0,
        delay_range: 0,
        field_1c: 0,
        time: 0,
        param_offset: 0,
        param_size: 0,
        parameters,
    }
}

fn make_clean_fixture() -> (M3EditableMesh, PluginProject) {
    let mut editable = M3EditableMesh::new_flat(2, 2).expect("flat 2x2 submesh");
    editable.header.edge_margins = [4, 4, 4, 4];
    editable.header.starting_locations = 2;
    editable.header.terrain_txst = Some(FourCC(*b"tx01"));
    editable.header.global_lighting_tag = Some(FourCC(*b"gl01"));
    editable.header.detail_txst = Some(FourCC(*b"dt01"));
    editable.header.ground_sprites_tag = Some(FourCC(*b"gr01"));
    editable.header.ambient_sound_tag = Some(FourCC(*b"am01"));
    editable.header.wind_tag = Some(FourCC(*b"wd01"));
    editable.header.string_list_tag = Some(FourCC(*b"st01"));

    let mut project = PluginProject::new_empty();
    add_raw_tag(
        &mut project,
        b"txst",
        b"tx01",
        "Terrain",
        make_txst_bytes(16),
    );
    add_raw_tag(&mut project, b"txst", b"dt01", "Detail", make_txst_bytes(1));
    add_raw_tag(&mut project, b"glli", b"gl01", "Lighting", vec![0u8; 64]);
    add_raw_tag(
        &mut project,
        b"grsp",
        b"gr01",
        "Ground Sprites",
        vec![0u8; 32],
    );
    add_raw_tag(&mut project, b"amso", b"am01", "Ambient", vec![0u8; 64]);
    add_raw_tag(&mut project, b"wind", b"wd01", "Wind", vec![0u8; 32]);
    add_raw_tag(&mut project, b"stli", b"st01", "Strings", vec![0u8; 16]);
    add_raw_tag(
        &mut project,
        b"unit",
        b"un01",
        "Warrior",
        make_unit_bytes(b"mn01"),
    );
    add_raw_tag(
        &mut project,
        b"mons",
        b"mn01",
        "Warrior Mons",
        make_mons_bytes(&[6, 7]),
    );
    add_raw_tag(&mut project, b"scen", b"sc01", "Oak Tree", vec![0u8; 128]);
    add_raw_tag(&mut project, b"soun", b"sn01", "Horn", vec![0u8; 32]);

    editable.mesh.palettes.push(make_palette_entry(
        MarkerPaletteEntry::TYPE_UNIT,
        FourCC(*b"un01"),
        0,
        0,
        0,
    ));
    editable.mesh.palettes.push(make_palette_entry(
        MarkerPaletteEntry::TYPE_SCENERY,
        FourCC(*b"sc01"),
        -1,
        0,
        0,
    ));
    editable
        .mesh
        .markers
        .push(make_marker(MarkerPaletteEntry::TYPE_UNIT, 0, 10001, 20, 20));
    editable
        .mesh
        .markers
        .push(make_marker(MarkerPaletteEntry::TYPE_SCENERY, 0, 1, 25, 25));

    editable.map_actions.actions.push(make_action(
        1,
        b"move",
        vec![
            MapActionParameter {
                kind: 2,
                count: 1,
                name: FourCC(*b"subj"),
                values: vec![10001],
            },
            MapActionParameter {
                kind: 3,
                count: 1,
                name: FourCC(*b"acos"),
                values: vec![2],
            },
            MapActionParameter {
                kind: 13,
                count: 1,
                name: FourCC(*b"dest"),
                values: vec![30 * 512, 30 * 512],
            },
        ],
    ));
    editable.map_actions.actions.push(make_action(
        2,
        b"soun",
        vec![MapActionParameter {
            kind: 11,
            count: 1,
            name: FourCC(*b"soun"),
            values: vec![u32::from_be_bytes(*b"sn01") as i32],
        }],
    ));

    (editable, project)
}

#[test]
fn clean_flat_mesh_has_zero_issues() {
    let (editable, project) = make_clean_fixture();
    let report = lint_mesh(&editable, &project, None);
    assert!(
        report.is_empty(),
        "expected clean fixture to have 0 issues, got: {:#?}",
        report.issues
    );
    assert_eq!(report.error_count(), 0);
    assert_eq!(report.warning_count(), 0);
    assert_eq!(report.info_count(), 0);
    assert!(!report.has_errors());
}

#[test]
fn map_action_rules_detect_duplicates_broken_refs_and_oob_points() {
    let (mut editable, project) = make_clean_fixture();
    editable
        .map_actions
        .actions
        .push(make_action(0, b"acli", vec![]));
    editable.map_actions.actions.push(make_action(
        2,
        b"acli",
        vec![MapActionParameter {
            kind: 3,
            count: 1,
            name: FourCC(*b"acti"),
            values: vec![999],
        }],
    ));
    editable.map_actions.actions.push(make_action(
        3,
        b"move",
        vec![
            MapActionParameter {
                kind: 2,
                count: 2,
                name: FourCC(*b"subj"),
                values: vec![12345, 1],
            },
            MapActionParameter {
                kind: 9,
                count: 1,
                name: FourCC(*b"prgr"),
                values: vec![u32::from_be_bytes(*b"badp") as i32],
            },
            MapActionParameter {
                kind: 10,
                count: 1,
                name: FourCC(*b"stli"),
                values: vec![u32::from_be_bytes(*b"bads") as i32],
            },
            MapActionParameter {
                kind: 11,
                count: 1,
                name: FourCC(*b"soun"),
                values: vec![u32::from_be_bytes(*b"badn") as i32],
            },
            MapActionParameter {
                kind: 12,
                count: 1,
                name: FourCC(*b"proj"),
                values: vec![u32::from_be_bytes(*b"badj") as i32],
            },
            MapActionParameter {
                kind: 22,
                count: 1,
                name: FourCC(*b"scen"),
                values: vec![u32::from_be_bytes(*b"badc") as i32],
            },
            MapActionParameter {
                kind: 13,
                count: 1,
                name: FourCC(*b"dest"),
                values: vec![-100, 1024],
            },
            MapActionParameter {
                kind: 14,
                count: 1,
                name: FourCC(*b"rect"),
                values: vec![0, 0, 100 * 512, 1024],
            },
            MapActionParameter {
                kind: 18,
                count: 1,
                name: FourCC(*b"cam3"),
                values: vec![1024, 99 * 512, 512],
            },
        ],
    ));

    let report = lint_mesh(&editable, &project, None);
    let codes: Vec<&str> = report.issues.iter().map(|i| i.code).collect();

    assert!(codes.contains(&"action.reserved_id"), "codes={codes:?}");
    assert!(codes.contains(&"action.duplicate_id"), "codes={codes:?}");
    assert!(
        codes.contains(&"action.broken_action_ref"),
        "codes={codes:?}"
    );
    assert!(
        codes.contains(&"action.broken_marker_ref"),
        "codes={codes:?}"
    );
    assert!(
        codes.contains(&"action.wrong_marker_type"),
        "codes={codes:?}"
    );
    assert_eq!(
        codes
            .iter()
            .filter(|&&c| c == "action.broken_tag_ref")
            .count(),
        5
    );
    assert_eq!(
        codes.iter().filter(|&&c| c == "action.point_oob").count(),
        3
    );

    let broken_act = report
        .issues
        .iter()
        .find(|i| i.code == "action.broken_action_ref")
        .unwrap();
    assert_eq!(broken_act.severity, LintSeverity::Error);
    assert_eq!(broken_act.category, LintCategory::MapActions);
    assert_eq!(broken_act.target, LintTarget::MapAction(2));
    assert_eq!(broken_act.target.resolve_action_index(&editable), Some(1));
}

#[test]
fn marker_and_palette_rules_detect_duplicates_palettes_tags_bounds_and_spawns() {
    let (mut editable, project) = make_clean_fixture();

    editable.mesh.palettes.push(make_palette_entry(
        MarkerPaletteEntry::TYPE_SOUND,
        FourCC(*b"noam"),
        -1,
        0,
        0,
    ));
    editable.mesh.palettes.push(make_palette_entry(
        M3_MARKER_TYPE_PROJECTILE,
        FourCC(*b"nopr"),
        -1,
        0,
        0,
    ));
    editable.mesh.palettes.push(make_palette_entry(
        M3_MARKER_TYPE_LOCAL_PROJ_GROUP,
        FourCC(*b"nolp"),
        -1,
        0,
        0,
    ));
    editable.mesh.palettes.push(make_palette_entry(
        MarkerPaletteEntry::TYPE_MODEL,
        FourCC(*b"nogm"),
        -1,
        0,
        0,
    ));
    editable.mesh.palettes.push(make_palette_entry(
        MarkerPaletteEntry::TYPE_MODEL_ANIM,
        FourCC(*b"noan"),
        -1,
        0,
        0,
    ));

    let void_c = 15usize;
    let void_r = 15usize;
    let cw = usize::from(editable.mesh.cell_width);
    editable.mesh.cells[void_r * cw + void_c].flags |= MESH_FLAG_CELL_VOID;
    editable.mesh.markers.push(make_marker(
        MarkerPaletteEntry::TYPE_UNIT,
        0,
        10001,
        void_c as i32,
        void_r as i32,
    ));

    editable
        .mesh
        .markers
        .push(make_marker(MarkerPaletteEntry::TYPE_SCENERY, 0, 0, 18, 18));
    editable
        .mesh
        .markers
        .push(make_marker(MarkerPaletteEntry::TYPE_SCENERY, 0, 0, 19, 19));

    editable
        .mesh
        .markers
        .push(make_marker(MarkerPaletteEntry::TYPE_UNIT, 1, 10002, 22, 22));

    let mut oob = make_marker(MarkerPaletteEntry::TYPE_SCENERY, 0, 2, 10, 10);
    oob.x = -512;
    editable.mesh.markers.push(oob);

    editable
        .mesh
        .markers
        .push(make_marker(MarkerPaletteEntry::TYPE_UNIT, 0, 10003, 1, 20));

    editable
        .mesh
        .markers
        .push(make_marker(MarkerPaletteEntry::TYPE_SCENERY, 0, 4, 1, 21));

    let imp_c = 28usize;
    let imp_r = 28usize;
    editable.mesh.cells[imp_r * cw + imp_c].flags = 0x0055;
    editable.mesh.markers.push(make_marker(
        MarkerPaletteEntry::TYPE_UNIT,
        0,
        10004,
        imp_c as i32,
        imp_r as i32,
    ));

    let mut buried = make_marker(MarkerPaletteEntry::TYPE_SCENERY, 0, 3, 24, 24);
    buried.z = -5 * 512;
    editable.mesh.markers.push(buried);

    let mut sky = make_marker(MarkerPaletteEntry::TYPE_SCENERY, 0, 5, 26, 26);
    sky.z = 40 * 512;
    editable.mesh.markers.push(sky);

    editable.mesh.cells[30 * cw + 30].model_index = 6 * 512;

    let report = lint_mesh(&editable, &project, None);
    let has = |code: &str| report.issues.iter().any(|i| i.code == code);

    assert_eq!(
        report
            .issues
            .iter()
            .filter(|i| i.code == "palette.missing_tag")
            .count(),
        5
    );
    assert!(has("marker.duplicate_id"));
    assert_eq!(
        report
            .issues
            .iter()
            .filter(|i| i.code == "marker.duplicate_id")
            .count(),
        2
    );
    assert!(has("marker.invalid_palette"));
    assert!(has("marker.out_of_bounds"));
    assert_eq!(
        report
            .issues
            .iter()
            .filter(|i| i.code == "marker.inside_edge_margin")
            .count(),
        2
    );
    assert!(has("marker.unit_on_void"));
    assert!(has("marker.unit_on_impassable"));
    assert_eq!(
        report
            .issues
            .iter()
            .filter(|i| i.code == "marker.height_anomaly")
            .count(),
        2
    );
    assert!(has("terrain.height_divergence"));

    let div_issue = report
        .issues
        .iter()
        .find(|i| i.code == "terrain.height_divergence")
        .unwrap();
    assert_eq!(div_issue.target, LintTarget::Cell(30, 30));

    let dup_issue = report
        .issues
        .iter()
        .find(|i| i.code == "marker.duplicate_id")
        .unwrap();
    assert!(dup_issue.target.resolve_marker_index(&editable).is_some());
}

#[test]
fn triangle_nibble_passability_and_immobile_unit_handling() {
    let (mut editable, mut project) = make_clean_fixture();
    let cw = usize::from(editable.mesh.cell_width);

    editable.mesh.cells[20 * cw + 20].flags = 0x0065;
    editable.mesh.markers[0].x = 20 * 512 + 100;
    editable.mesh.markers[0].y = 20 * 512 + 400;
    let passable_report = lint_mesh(&editable, &project, None);
    assert!(
        !passable_report
            .issues
            .iter()
            .any(|i| i.code == "marker.unit_on_impassable")
    );

    editable.mesh.markers[0].x = 20 * 512 + 400;
    editable.mesh.markers[0].y = 20 * 512 + 100;
    let blocked_report = lint_mesh(&editable, &project, None);
    assert!(
        blocked_report
            .issues
            .iter()
            .any(|i| i.code == "marker.unit_on_impassable")
    );

    add_raw_tag(
        &mut project,
        b"unit",
        b"stat",
        "Dummy",
        make_unit_bytes(b"msta"),
    );
    add_raw_tag(
        &mut project,
        b"mons",
        b"msta",
        "Dummy Mons",
        make_mons_bytes(&[]),
    );
    editable.mesh.palettes.push(make_palette_entry(
        MarkerPaletteEntry::TYPE_UNIT,
        FourCC(*b"stat"),
        0,
        0,
        0,
    ));
    editable.mesh.markers[0].palette_index = 1;
    let stationary_report = lint_mesh(&editable, &project, None);
    assert!(
        !stationary_report
            .issues
            .iter()
            .any(|i| i.code == "marker.unit_on_impassable")
    );
}

#[test]
fn palette_missing_monster_tag_is_detected() {
    let (mut editable, mut project) = make_clean_fixture();
    add_raw_tag(
        &mut project,
        b"unit",
        b"un99",
        "Broken Unit",
        make_unit_bytes(b"nomn"),
    );
    editable.mesh.palettes.push(make_palette_entry(
        MarkerPaletteEntry::TYPE_UNIT,
        FourCC(*b"un99"),
        0,
        0,
        0,
    ));

    let report = lint_mesh(&editable, &project, None);
    let issue = report
        .issues
        .iter()
        .find(|i| i.code == "palette.missing_monster_tag")
        .expect("missing monster tag issue");
    assert_eq!(issue.severity, LintSeverity::Error);
    assert_eq!(issue.target, LintTarget::Palette(2));
}

#[test]
fn mesh_header_and_media_rules_detect_all_mismatches() {
    let (mut editable, mut project) = make_clean_fixture();

    editable.header.global_lighting_tag = Some(FourCC(*b"badg"));
    editable.header.detail_txst = Some(FourCC(*b"badd"));
    editable.header.ground_sprites_tag = Some(FourCC(*b"bads"));
    editable.header.ambient_sound_tag = Some(FourCC(*b"bada"));
    editable.header.wind_tag = Some(FourCC(*b"badw"));
    editable.header.string_list_tag = Some(FourCC(*b"badl"));

    project.replace_tag_data(
        TagKey::new(FourCC(*b"txst"), FourCC(*b"tx01")),
        make_txst_bytes(4),
    );

    editable.header.starting_locations = 0;
    editable.header.edge_margins = [32, 32, 32, 32];
    editable.mesh.cells[10].flags |= MESH_FLAG_CELL_IS_MEDIA;

    let report = lint_mesh(&editable, &project, None);
    let count = |code: &str| report.issues.iter().filter(|i| i.code == code).count();

    assert_eq!(count("header.missing_tag"), 6);
    assert_eq!(count("header.txst_stack_count"), 1);
    assert_eq!(count("header.starting_locations"), 1);
    assert_eq!(count("header.edge_margins"), 1);
    assert_eq!(count("media.missing_tag"), 1);

    let (mut editable2, mut project2) = make_clean_fixture();
    add_raw_tag(&mut project2, b"medi", b"md01", "Water", vec![0u8; 128]);
    editable2.header.media_tag = Some(FourCC(*b"md01"));
    editable2.header.starting_locations = 17;
    editable2.header.edge_margins = [-1, 4, 4, 4];
    project2.replace_tag_data(
        TagKey::new(FourCC(*b"txst"), FourCC(*b"tx01")),
        vec![0u8; 2],
    );
    let report2 = lint_mesh(&editable2, &project2, None);
    let unused = report2
        .issues
        .iter()
        .find(|i| i.code == "media.unused_tag")
        .expect("media.unused_tag info");
    assert_eq!(unused.severity, LintSeverity::Info);
    assert_eq!(unused.category, LintCategory::Media);
    assert!(
        report2
            .issues
            .iter()
            .any(|i| i.code == "header.txst_invalid")
    );
    assert!(
        report2
            .issues
            .iter()
            .any(|i| i.code == "header.starting_locations")
    );
    assert!(
        report2
            .issues
            .iter()
            .any(|i| i.code == "header.edge_margins")
    );

    let (mut editable3, project3) = make_clean_fixture();
    editable3.header.terrain_txst = None;
    editable3.header.global_lighting_tag = None;
    let report3 = lint_mesh(&editable3, &project3, None);
    assert!(
        report3
            .issues
            .iter()
            .any(|i| i.code == "header.missing_terrain_txst")
    );
    assert!(
        report3
            .issues
            .iter()
            .any(|i| i.code == "header.missing_glli")
    );
}

#[test]
fn filter_state_and_panel_render_and_jump_in_light_and_dark_themes() {
    let (mut editable, project) = make_clean_fixture();
    editable.header.starting_locations = 0;
    editable.mesh.cells[5].flags |= MESH_FLAG_CELL_IS_MEDIA;
    let report = lint_mesh(&editable, &project, None);
    assert!(report.error_count() >= 2);
    assert_eq!(report.count_by_category(LintCategory::Media), 1);

    let mut filter = LintFilterState::default();
    assert_eq!(report.filtered_issues(&filter).len(), report.issues.len());

    filter.category = Some(LintCategory::Media);
    assert_eq!(report.filtered_issues(&filter).len(), 1);
    filter.category = None;

    filter.search_query = "starting_locations".to_owned();
    assert_eq!(report.filtered_issues(&filter).len(), 1);
    filter.search_query.clear();

    filter.show_errors = false;
    assert_eq!(report.filtered_issues(&filter).len(), 0);
    filter.show_errors = true;

    let ctx = egui::Context::default();
    BallisticApp::configure_style(&ctx);

    for theme in [egui::Theme::Dark, egui::Theme::Light] {
        ctx.set_theme(theme);
        let mut jump_result = None;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            jump_result = render_linter_panel(ui, &report, &mut filter);
        });
        out.textures_delta.clear();
        assert_eq!(jump_result, None);
    }

    let mut single_report = LintReport::default();
    single_report.issues.push(report.issues[0].clone());
    let expected_target = single_report.issues[0].target;

    let row_click_pos = egui::pos2(120.0, 48.0);
    let mut layout_out = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(800.0, 300.0),
            )),
            ..Default::default()
        },
        |ui| {
            let _ = render_linter_panel(ui, &single_report, &mut filter);
        },
    );
    layout_out.textures_delta.clear();

    let mut press_in = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::pos2(0.0, 0.0),
            egui::vec2(800.0, 300.0),
        )),
        ..Default::default()
    };
    press_in
        .events
        .push(egui::Event::PointerMoved(row_click_pos));
    press_in.events.push(egui::Event::PointerButton {
        pos: row_click_pos,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::NONE,
    });
    let mut press_out = ctx.run_ui(press_in, |ui| {
        let _ = render_linter_panel(ui, &single_report, &mut filter);
    });
    press_out.textures_delta.clear();

    let mut release_in = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::pos2(0.0, 0.0),
            egui::vec2(800.0, 300.0),
        )),
        ..Default::default()
    };
    release_in
        .events
        .push(egui::Event::PointerMoved(row_click_pos));
    release_in.events.push(egui::Event::PointerButton {
        pos: row_click_pos,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::NONE,
    });
    let mut jumped = None;
    let mut release_out = ctx.run_ui(release_in, |ui| {
        jumped = render_linter_panel(ui, &single_report, &mut filter);
    });
    release_out.textures_delta.clear();
    assert_eq!(jumped, Some(expected_target));

    let empty_report = LintReport::default();
    for theme in [egui::Theme::Dark, egui::Theme::Light] {
        ctx.set_theme(theme);
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let target = render_linter_panel(ui, &empty_report, &mut filter);
            assert_eq!(target, None);
        });
        out.textures_delta.clear();
    }
}

#[test]
fn negative_terrain_cost_marks_unit_impassable() {
    let (mut editable, mut project) = make_clean_fixture();
    let mut mons = mandrake_tag::m3::M3EditableMonsterTag {
        terrain_speed_factors: [100; 16],
        terrain_costs: [1; 16],
        ..Default::default()
    };
    mons.terrain_costs[5] = -1;
    add_raw_tag(&mut project, b"mons", b"mneg", "CostMons", mons.to_bytes());

    let unit = mandrake_tag::m3::M3EditableUnitTag {
        monster_tag: Some(FourCC(*b"mneg")),
        ..Default::default()
    };
    add_raw_tag(&mut project, b"unit", b"uneg", "CostUnit", unit.to_bytes());

    let unit_pal_idx = editable
        .mesh
        .palettes
        .iter()
        .filter(|p| p.marker_type == MarkerPaletteEntry::TYPE_UNIT)
        .count() as i16;
    editable.mesh.palettes.push(make_palette_entry(
        MarkerPaletteEntry::TYPE_UNIT,
        FourCC(*b"uneg"),
        0,
        0,
        0,
    ));
    editable.mesh.palette_count = editable.mesh.palettes.len() as u32;
    let cw = usize::from(editable.mesh.cell_width);
    editable.mesh.cells[10 * cw + 10].flags = (5u16 << 4) | 5u16;
    editable.mesh.markers.push(MarkerEntry {
        flags: 0,
        marker_type: MarkerPaletteEntry::TYPE_UNIT,
        palette_index: unit_pal_idx,
        marker_id: 77,
        difficulty_flags: 0,
        x: 10 * 512 + 256,
        y: 10 * 512 + 256,
        z: 0,
        yaw: 0,
        pitch: 0,
        roll: 0,
        type_data: [0u8; 32],
    });
    editable
        .marker_extras
        .push(mandrake_tag::m3::M3MarkerExtra::default());
    editable.mesh.marker_count = editable.mesh.markers.len() as u32;

    let report = lint_mesh(&editable, &project, None);
    assert!(
        report
            .issues
            .iter()
            .any(|i| i.code == "marker.unit_on_impassable"),
        "negative terrain_costs[t] must trigger marker.unit_on_impassable even with non-zero speeds: {:?}",
        report.issues
    );
}
