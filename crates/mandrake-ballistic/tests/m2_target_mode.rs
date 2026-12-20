use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use mandrake_ballistic::m2_target::{
    export_m3_dependent_plugin, export_self_contained_pack, project_manifest,
    upsert_project_manifest,
};
use mandrake_ballistic::map_linter::{
    LintCategory, LintSeverity, M2LintContext, lint_mesh, lint_mesh_with_m2_target,
};
use mandrake_ballistic::mesh_edit::{NewMeshSpec, create_new_mesh_in_project, make_palette_entry};
use mandrake_ballistic::project::PluginProject;
use mandrake_common::FourCC;
use mandrake_m3_in_m2::{
    M3M2Manifest, MONS_POINT_COST_OFFSET, check_team_point_imbalance, compute_team_point_budgets,
};
use mandrake_tag::TagArchive;
use mandrake_tag::archive_writer::{MonolithTag, write_monolith};
use mandrake_tag::header::{SBMonoHeader, SBTagHeader, encode_c_string};
use mandrake_tag::m3::{
    M3_MARKER_TYPE_LOCAL_PROJ_GROUP, M3_MARKER_TYPE_PROJECTILE, M3EditableMesh,
};
use mandrake_tag::mesh::{MarkerEntry, MarkerPaletteEntry};

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "mandrake_ballistic_m2_target_{label}_{}_{n}",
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

fn make_tag(group: [u8; 4], id: [u8; 4], name: &str, data: Vec<u8>) -> MonolithTag {
    MonolithTag {
        header: SBTagHeader {
            identifier: 0,
            flags: 0,
            tag_type_idx: 0,
            name: encode_c_string(name),
            tag_type: FourCC(group),
            tag_id: FourCC(id),
            tag_data_offset: 0,
            tag_data_size: data.len() as i32,
            user_data: 0,
            version: 1,
            destination: 0,
            owner_index: 0,
            signature: SBTagHeader::SIGNATURE,
        },
        data,
    }
}

fn make_synthetic_m2_archive(units: &[([u8; 4], &str, i16)]) -> TagArchive {
    let mut tags = Vec::new();
    for &(id, name, cost) in units {
        let mut unit_bytes = vec![0u8; 16];
        unit_bytes[0..4].copy_from_slice(&id);
        unit_bytes[4..8].copy_from_slice(b"core");
        tags.push(make_tag(*b"unit", id, name, unit_bytes));

        let mut mons_bytes = vec![0u8; MONS_POINT_COST_OFFSET + 4];
        mons_bytes[MONS_POINT_COST_OFFSET..MONS_POINT_COST_OFFSET + 2]
            .copy_from_slice(&cost.to_be_bytes());
        tags.push(make_tag(*b"mons", id, name, mons_bytes));
    }

    let hdr = SBMonoHeader {
        r#type: 0,
        version: 1,
        name: encode_c_string("synthetic m2"),
        description: [0; 64],
        entry_tag_count: 0,
        tag_list_count: 0,
        checksum: [0; 4],
        flags: 0,
        size: 0,
        header_checksum: [0; 4],
        padding: [0; 4],
        signature: SBMonoHeader::SIG_MTH2,
    };
    let bytes = write_monolith(&hdr, &[], &tags).expect("write synthetic m2 monolith");
    TagArchive::from_bytes(bytes).expect("parse synthetic m2 archive")
}

fn make_marker(
    marker_type: i16,
    palette_index: i16,
    marker_id: i16,
    x: i32,
    y: i32,
    flags: u32,
) -> MarkerEntry {
    MarkerEntry {
        flags,
        marker_type,
        palette_index,
        marker_id,
        difficulty_flags: 0,
        x,
        y,
        z: 0,
        yaw: 0,
        pitch: 0,
        roll: 0,
        type_data: [0; 32],
    }
}

fn make_scenery_bytes(flags: u32) -> Vec<u8> {
    let mut bytes = vec![0u8; 0x80];
    bytes[0..4].copy_from_slice(&flags.to_be_bytes());
    bytes
}

#[test]
fn m2_target_linter_detects_missing_unit_obstacles_impassable_imbalance_and_marker_type_9() {
    let synth_m2 = make_synthetic_m2_archive(&[(*b"wam1", "Warrior", 3), (*b"trow", "Trow", 30)]);

    let mut project = PluginProject::new_empty();
    let created = create_new_mesh_in_project(
        &mut project,
        &NewMeshSpec {
            mesh_id: FourCC(*b"ln01"),
            name: "Lint Test".to_owned(),
            pixel_width: 504,
            pixel_height: 504,
        },
    )
    .expect("create mesh");

    // Add a solid tree scenery tag (`flags & 0x0001 != 0`)
    project.tags.push(make_tag(
        *b"scen",
        *b"tr01",
        "Solid Tree",
        make_scenery_bytes(0x0001),
    ));

    let raw = project
        .get_tag(created.mesh_key)
        .expect("mesh")
        .data
        .clone();
    let mut editable = M3EditableMesh::from_bytes(&raw).expect("parse mesh");

    // Mark cell (10, 10) as impassable terrain type 14
    let cell_w = usize::from(editable.mesh.cell_width);
    editable.mesh.cells[10 * cell_w + 10].flags = 0x00ee;

    // Palettes:
    // unit 0: team 0, trow (30 pts) -> 2 units = 60 pts
    // unit 1: team 1, wam1 (3 pts) -> 1 unit = 3 pts (imbalanced!)
    // unit 2: team 0, zzzz (missing in M2!)
    // scenery 0: tr01 (solid tree at cell 5, 5)
    // projectile 0 (M3 type 9) & lpgr 0 (M3 type 10)
    editable.mesh.palettes.push(make_palette_entry(
        MarkerPaletteEntry::TYPE_UNIT,
        FourCC(*b"trow"),
        0,
        0,
        0,
    ));
    editable.mesh.palettes.push(make_palette_entry(
        MarkerPaletteEntry::TYPE_UNIT,
        FourCC(*b"wam1"),
        1,
        0,
        0,
    ));
    editable.mesh.palettes.push(make_palette_entry(
        MarkerPaletteEntry::TYPE_UNIT,
        FourCC(*b"zzzz"),
        0,
        0,
        0,
    ));
    editable.mesh.palettes.push(make_palette_entry(
        MarkerPaletteEntry::TYPE_SCENERY,
        FourCC(*b"tr01"),
        -1,
        0,
        0,
    ));
    editable.mesh.palettes.push(make_palette_entry(
        M3_MARKER_TYPE_PROJECTILE,
        FourCC(*b"arfa"),
        -1,
        0,
        0,
    ));
    editable.mesh.palettes.push(make_palette_entry(
        M3_MARKER_TYPE_LOCAL_PROJ_GROUP,
        FourCC(*b"lp01"),
        -1,
        0,
        0,
    ));

    // Markers:
    // Solid tree at cell (5, 5)
    editable.mesh.markers.push(make_marker(
        MarkerPaletteEntry::TYPE_SCENERY,
        0,
        50,
        5 * 512 + 256,
        5 * 512 + 256,
        0,
    ));
    // Unit overlapping solid tree at cell (5, 5)
    editable.mesh.markers.push(make_marker(
        MarkerPaletteEntry::TYPE_UNIT,
        0,
        100,
        5 * 512 + 200,
        5 * 512 + 200,
        0,
    ));
    // Unit on impassable cell (10, 10)
    editable.mesh.markers.push(make_marker(
        MarkerPaletteEntry::TYPE_UNIT,
        0,
        101,
        10 * 512 + 256,
        10 * 512 + 256,
        0,
    ));
    // Team 1 unit on walkable cell (12, 12)
    editable.mesh.markers.push(make_marker(
        MarkerPaletteEntry::TYPE_UNIT,
        1,
        200,
        12 * 512 + 256,
        12 * 512 + 256,
        0,
    ));

    // Standard Myth III lint emits zero Myth2Target issues
    let standard = lint_mesh(&editable, &project, None);
    assert_eq!(standard.count_by_category(LintCategory::Myth2Target), 0);

    // Myth II Target Mode lint catches every single M3-in-M2 issue
    let m2_opts = M2LintContext::new(&synth_m2, true);
    let report = lint_mesh_with_m2_target(&editable, &project, None, Some(m2_opts));
    let codes: Vec<&str> = report.issues.iter().map(|i| i.code).collect();

    assert!(
        codes.contains(&"m2.missing_unit"),
        "expected m2.missing_unit in {codes:?}"
    );
    assert!(
        codes.contains(&"m2.unit_on_solid_obstacle"),
        "expected m2.unit_on_solid_obstacle in {codes:?}"
    );
    assert!(
        codes.contains(&"m2.unit_on_impassable_cell"),
        "expected m2.unit_on_impassable_cell in {codes:?}"
    );
    assert!(
        codes.contains(&"m2.team_point_imbalance"),
        "expected m2.team_point_imbalance in {codes:?}"
    );
    assert_eq!(
        codes
            .iter()
            .filter(|&&c| c == "m2.stripped_marker_type")
            .count(),
        2,
        "expected 2 m2.stripped_marker_type warnings (types 9 and 10) in {codes:?}"
    );
    assert!(
        report
            .issues
            .iter()
            .any(|i| i.code == "m2.missing_unit" && i.severity == LintSeverity::Error)
    );

    // Verify point budgets & imbalance calculation directly
    let budgets = compute_team_point_budgets(&editable.mesh, &synth_m2, None, true);
    let t0 = budgets.iter().find(|b| b.team_index == 0).expect("team 0");
    let t1 = budgets.iter().find(|b| b.team_index == 1).expect("team 1");
    assert_eq!(t0.total_points, 60);
    assert_eq!(t1.total_points, 3);
    let imb = check_team_point_imbalance(&budgets, 0.15).expect("imbalance detected");
    assert_eq!(imb.max_team, 0);
    assert_eq!(imb.min_team, 1);
    assert_eq!(imb.difference, 57);
}

#[test]
fn exports_preserve_native_m2_units_and_per_mesh_list_for_unconverted_and_native_projects() {
    let tmp = TempDir::new("export_manifest_preservation");
    let synth_m2 = make_synthetic_m2_archive(&[(*b"wam1", "Warrior", 3)]);

    let make_base_project = |mesh_id: FourCC| {
        let mut project = PluginProject::new_empty();
        project.name = "Manifest Test".to_owned();
        let _ = create_new_mesh_in_project(
            &mut project,
            &NewMeshSpec {
                mesh_id,
                name: "Test Mesh".to_owned(),
                pixel_width: 504,
                pixel_height: 504,
            },
        )
        .expect("create mesh");
        project
    };

    let mesh_a = FourCC(*b"ex01");
    let mesh_b = FourCC(*b"ex02");

    let unconverted = make_base_project(mesh_a);
    let dep_unconverted_path = tmp.path().join("dep_unconverted.tag");
    let dep_unconverted_report =
        export_m3_dependent_plugin(&unconverted, None, &dep_unconverted_path)
            .expect("export unconverted M3-dependent plugin");
    assert!(dep_unconverted_report.requires_m3_base);
    assert!(!dep_unconverted_report.native_m2_units);
    let dep_unconverted_manifest = project_manifest(
        &PluginProject::open_file(&dep_unconverted_path).expect("reopen dep unconverted"),
    )
    .expect("manifest present");
    assert!(!dep_unconverted_manifest.native_m2_units);
    assert!(dep_unconverted_manifest.native_m2_unit_meshes.is_empty());

    let pack_unconverted_path = tmp.path().join("pack_unconverted.tag");
    let pack_unconverted_report =
        export_self_contained_pack(&unconverted, None, Some(&synth_m2), &pack_unconverted_path)
            .expect("export unconverted self-contained pack");
    assert!(!pack_unconverted_report.requires_m3_base);
    assert!(!pack_unconverted_report.native_m2_units);
    let pack_unconverted_manifest = project_manifest(
        &PluginProject::open_file(&pack_unconverted_path).expect("reopen pack unconverted"),
    )
    .expect("manifest present");
    assert!(!pack_unconverted_manifest.native_m2_units);
    assert!(pack_unconverted_manifest.native_m2_unit_meshes.is_empty());

    let mut native_all = make_base_project(mesh_a);
    upsert_project_manifest(
        &mut native_all,
        &M3M2Manifest {
            native_m2_units: true,
            native_m2_unit_meshes: vec![mesh_a, mesh_b],
            requires_m3_base: true,
            redistributable: true,
            ..Default::default()
        },
    );
    let dep_native_path = tmp.path().join("dep_native.tag");
    let dep_native_report = export_m3_dependent_plugin(&native_all, None, &dep_native_path)
        .expect("export native M3-dependent plugin");
    assert!(dep_native_report.native_m2_units);
    let dep_native_manifest =
        project_manifest(&PluginProject::open_file(&dep_native_path).expect("reopen dep native"))
            .expect("manifest present");
    assert!(dep_native_manifest.native_m2_units);
    assert_eq!(
        dep_native_manifest.native_m2_unit_meshes,
        vec![mesh_a, mesh_b]
    );

    let pack_native_path = tmp.path().join("pack_native.tag");
    let pack_native_report =
        export_self_contained_pack(&native_all, None, Some(&synth_m2), &pack_native_path)
            .expect("export native self-contained pack");
    assert!(pack_native_report.native_m2_units);
    let pack_native_manifest =
        project_manifest(&PluginProject::open_file(&pack_native_path).expect("reopen pack native"))
            .expect("manifest present");
    assert!(pack_native_manifest.native_m2_units);
    assert_eq!(
        pack_native_manifest.native_m2_unit_meshes,
        vec![mesh_a, mesh_b]
    );

    let mut per_mesh_native = make_base_project(mesh_a);
    upsert_project_manifest(
        &mut per_mesh_native,
        &M3M2Manifest {
            native_m2_units: false,
            native_m2_unit_meshes: vec![mesh_a],
            requires_m3_base: false,
            redistributable: true,
            ..Default::default()
        },
    );
    let dep_per_mesh_path = tmp.path().join("dep_per_mesh.tag");
    let dep_per_mesh_report =
        export_m3_dependent_plugin(&per_mesh_native, None, &dep_per_mesh_path)
            .expect("export per-mesh M3-dependent plugin");
    assert!(!dep_per_mesh_report.native_m2_units);
    let dep_per_mesh_manifest = project_manifest(
        &PluginProject::open_file(&dep_per_mesh_path).expect("reopen dep per-mesh"),
    )
    .expect("manifest present");
    assert!(!dep_per_mesh_manifest.native_m2_units);
    assert_eq!(dep_per_mesh_manifest.native_m2_unit_meshes, vec![mesh_a]);

    let pack_per_mesh_path = tmp.path().join("pack_per_mesh.tag");
    let pack_per_mesh_report =
        export_self_contained_pack(&per_mesh_native, None, Some(&synth_m2), &pack_per_mesh_path)
            .expect("export per-mesh self-contained pack");
    assert!(!pack_per_mesh_report.native_m2_units);
    let pack_per_mesh_manifest = project_manifest(
        &PluginProject::open_file(&pack_per_mesh_path).expect("reopen pack per-mesh"),
    )
    .expect("manifest present");
    assert!(!pack_per_mesh_manifest.native_m2_units);
    assert_eq!(pack_per_mesh_manifest.native_m2_unit_meshes, vec![mesh_a]);
}
