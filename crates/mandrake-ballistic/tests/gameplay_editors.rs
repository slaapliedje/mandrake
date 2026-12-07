use std::path::PathBuf;

use egui::{Event, Key, Modifiers, Pos2, Rect, Vec2};
use mandrake_ballistic::app::BallisticApp;
use mandrake_ballistic::catalog::TagKey;
use mandrake_ballistic::defaults::{
    MVP_CREATABLE_GROUPS, default_payload_for_group, default_tag_version, inspect_tag,
};
use mandrake_ballistic::importers::save_rgba_png;
use mandrake_ballistic::mesh_edit::{cmd_add_palette, cmd_place_marker, make_palette_entry};
use mandrake_ballistic::tag_editors::{
    LpgrEditorState, MonsterEditorState, ProjectileEditorState, ProjectileGroupEditorState,
    SceneryEditorState, TagEditUndo, TagEditorSession, UnitEditorState,
};
use mandrake_ballistic::theme::BallisticTheme;
use mandrake_ballistic::viewport::OffscreenTarget;
use mandrake_common::FourCC;
use mandrake_tag::m3::{
    M3EditableDamage, M3EditableLpgrTag, M3EditableMesh, M3EditableMonsterAttack,
    M3EditableMonsterTag, M3EditableProjectileGroupPart, M3EditableProjectileGroupTag,
    M3EditableProjectileTag, M3EditableSceneryTag, M3EditableUnitTag,
};
use mandrake_tag::mesh::MarkerPaletteEntry;

fn fc(bytes: &[u8; 4]) -> FourCC {
    FourCC(*bytes)
}

fn run_frame(
    ctx: &egui::Context,
    app: &mut BallisticApp,
    time: f64,
    events: Vec<Event>,
) -> egui::FullOutput {
    let input = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1360.0, 860.0))),
        time: Some(time),
        events,
        ..Default::default()
    };
    let mut out = ctx.run_ui(input, |ui| {
        app.render_root_ui(ui);
    });
    out.textures_delta.clear();
    out
}

fn headless_render_state_opt() -> Option<egui_wgpu::RenderState> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
        ..Default::default()
    }))
    .or_else(|_| {
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: None,
            force_fallback_adapter: true,
            ..Default::default()
        }))
    })
    .ok()?;
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("Ballistic Gameplay Editors Test Device"),
        ..Default::default()
    }))
    .ok()?;
    let target_format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let renderer = egui_wgpu::Renderer::new(
        &device,
        target_format,
        egui_wgpu::RendererOptions::default(),
    );
    Some(egui_wgpu::RenderState {
        adapter,
        available_adapters: Vec::new(),
        instance,
        device,
        queue,
        target_format,
        renderer: std::sync::Arc::new(egui::mutex::RwLock::new(renderer)),
    })
}

fn load_system_fonts(ctx: &egui::Context) {
    let mut defs = egui::FontDefinitions::default();
    let sans_candidates = [
        "/usr/share/fonts/noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/TTF/DejaVuSans.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    ];
    let mono_candidates = [
        "/usr/share/fonts/noto/NotoSansMono-Regular.ttf",
        "/usr/share/fonts/TTF/DejaVuSansMono.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
    ];
    if let Some(bytes) = sans_candidates.iter().find_map(|p| std::fs::read(p).ok()) {
        defs.font_data.insert(
            "system_sans".to_owned(),
            std::sync::Arc::new(egui::FontData::from_owned(bytes)),
        );
        defs.families
            .entry(egui::FontFamily::Proportional)
            .or_default()
            .insert(0, "system_sans".to_owned());
    }
    if let Some(bytes) = mono_candidates.iter().find_map(|p| std::fs::read(p).ok()) {
        defs.font_data.insert(
            "system_mono".to_owned(),
            std::sync::Arc::new(egui::FontData::from_owned(bytes)),
        );
        defs.families
            .entry(egui::FontFamily::Monospace)
            .or_default()
            .insert(0, "system_mono".to_owned());
    }
    ctx.set_fonts(defs);
}

fn render_app_to_png(
    state: &egui_wgpu::RenderState,
    ctx: &egui::Context,
    app: &mut BallisticApp,
    size: (u32, u32),
    scroll_y: f32,
    time_sec: &mut f64,
    out_path: &std::path::Path,
) {
    let (width, height) = size;
    let mut full_output = egui::FullOutput::default();
    for step in 0..4 {
        let mut events = Vec::new();
        if step == 1 && scroll_y != 0.0 {
            events.push(Event::PointerMoved(Pos2::new(
                width as f32 * 0.5,
                height as f32 * 0.5,
            )));
            events.push(Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: Vec2::new(0.0, scroll_y),
                modifiers: Modifiers::NONE,
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
            });
        }
        *time_sec += 0.25;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(
                Pos2::ZERO,
                Vec2::new(width as f32, height as f32),
            )),
            time: Some(*time_sec),
            events,
            ..Default::default()
        };
        full_output = ctx.run_ui(input, |ui| {
            app.render_root_ui(ui);
        });
        let mut renderer = state.renderer.write();
        for (id, deltas) in &full_output.textures_delta.set {
            for delta in deltas {
                renderer.update_texture(&state.device, &state.queue, *id, delta);
            }
        }
        if step < 3 {
            for id in &full_output.textures_delta.free {
                renderer.free_texture(id);
            }
            full_output.textures_delta.clear();
        }
    }

    let paint_jobs = ctx.tessellate(full_output.shapes, full_output.pixels_per_point);
    let screen_desc = egui_wgpu::ScreenDescriptor {
        size_in_pixels: [width, height],
        pixels_per_point: full_output.pixels_per_point,
    };
    let target = OffscreenTarget::new(&state.device, width, height);

    {
        let mut renderer = state.renderer.write();
        let mut encoder = state
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Ballistic Gameplay UI Capture Encoder"),
            });
        let extra_cmds = renderer.update_buffers(
            &state.device,
            &state.queue,
            &mut encoder,
            &paint_jobs,
            &screen_desc,
        );
        {
            let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Ballistic Gameplay UI Capture Pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target.color_srgb,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            let mut pass = pass.forget_lifetime();
            renderer.render(&mut pass, &paint_jobs, &screen_desc);
        }
        let mut submit_cmds = extra_cmds;
        submit_cmds.push(encoder.finish());
        state.queue.submit(submit_cmds);
        for id in &full_output.textures_delta.free {
            renderer.free_texture(id);
        }
        full_output.textures_delta.clear();
    }

    let rgba = target
        .readback_rgba(&state.device, &state.queue)
        .expect("readback captured UI frame");
    if let Some(parent) = out_path.parent() {
        std::fs::create_dir_all(parent).expect("create screenshot output dir");
    }
    save_rgba_png(out_path, width, height, &rgba).expect("save screenshot PNG");
}

#[test]
fn tag_edit_undo_stack_semantics_and_capacity() {
    let mut undo = TagEditUndo::<i32>::with_capacity(3);
    let mut cur = 10;

    assert!(!undo.can_undo());
    assert!(!undo.can_redo());
    assert!(!undo.undo(&mut cur));
    assert!(!undo.redo(&mut cur));

    undo.record(cur, &cur);
    assert!(!undo.can_undo());

    for next in [20, 30, 40, 50] {
        let before = cur;
        cur = next;
        undo.record(before, &cur);
    }
    assert_eq!(undo.undo_len(), 3);
    assert!(undo.can_undo());
    assert!(!undo.can_redo());

    assert!(undo.undo(&mut cur));
    assert_eq!(cur, 40);
    assert!(undo.undo(&mut cur));
    assert_eq!(cur, 30);
    assert!(undo.undo(&mut cur));
    assert_eq!(cur, 20);
    assert!(!undo.undo(&mut cur));
    assert_eq!(cur, 20);

    assert!(undo.redo(&mut cur));
    assert_eq!(cur, 30);

    let before = cur;
    cur = 99;
    undo.record(before, &cur);
    assert!(!undo.can_redo());
    assert!(undo.undo(&mut cur));
    assert_eq!(cur, 30);

    undo.clear();
    assert!(!undo.can_undo());
    assert!(!undo.can_redo());
}

#[test]
fn default_tag_version_and_default_payloads_match_stock_specs() {
    assert_eq!(default_tag_version(fc(b"mesh")), 11);
    assert_eq!(default_tag_version(fc(b"unit")), 2);
    assert_eq!(default_tag_version(fc(b"scen")), 2);
    assert_eq!(default_tag_version(fc(b"proj")), 2);
    assert_eq!(default_tag_version(fc(b"mons")), 1);
    assert_eq!(default_tag_version(fc(b"prgr")), 1);
    assert_eq!(default_tag_version(fc(b"lpgr")), 1);

    let expected = [
        (fc(b"unit"), M3EditableUnitTag::SIZE),
        (fc(b"mons"), M3EditableMonsterTag::SIZE),
        (fc(b"proj"), M3EditableProjectileTag::SIZE),
        (fc(b"prgr"), M3EditableProjectileGroupTag::SIZE),
        (fc(b"lpgr"), M3EditableLpgrTag::SIZE),
        (fc(b"scen"), M3EditableSceneryTag::SIZE),
    ];

    for (group, size) in expected {
        assert!(
            MVP_CREATABLE_GROUPS.iter().any(|g| g.group == group),
            "{group} must be in MVP_CREATABLE_GROUPS"
        );
        assert!(
            TagEditorSession::supports_group(group),
            "{group} must be supported by TagEditorSession"
        );
        let payload = default_payload_for_group(group, "Test Tag").expect("default payload");
        assert_eq!(payload.len(), size, "unexpected default size for {group}");
        let inspection = inspect_tag(group, &payload);
        assert!(
            inspection.parse_error.is_none(),
            "inspect_tag failed for {group}: {:?}",
            inspection.parse_error
        );
        assert!(
            !inspection.summary_lines.is_empty(),
            "inspect_tag should produce summary lines for {group}"
        );
    }
}

#[test]
fn unit_editor_roundtrip_edit_undo_redo() {
    let mut orig = M3EditableUnitTag::default().to_bytes();
    orig[0x7f] = 0x5a;
    let mut ed = UnitEditorState::from_bytes(&orig).expect("unit state");
    assert_eq!(ed.to_bytes(), orig);
    assert!(!ed.dirty);

    ed.apply_edit(|u| {
        u.monster_tag = Some(fc(b"mwar"));
        u.flags = 0x0000_0005;
        u.txst_slots[0] = Some(fc(b"port"));
        u.txst_slots[2] = Some(fc(b"var2"));
        u.primary_color = [0xf000, 0x2000, 0x1000];
        u.secondary_color = [0x1000, 0x6000, 0xd000];
    });
    assert!(ed.dirty);
    assert!(ed.can_undo());
    let edited = ed.to_bytes();
    assert_ne!(edited, orig);
    assert_eq!(edited[0x7f], 0x5a);

    let reparsed = M3EditableUnitTag::from_bytes(&edited).expect("reparse edited unit");
    assert_eq!(reparsed.monster_tag, Some(fc(b"mwar")));
    assert_eq!(reparsed.primary_color, [0xf000, 0x2000, 0x1000]);
    assert_eq!(reparsed.secondary_color, [0x1000, 0x6000, 0xd000]);
    assert_eq!(reparsed.txst_slots[0], Some(fc(b"port")));
    assert_eq!(reparsed.txst_slots[2], Some(fc(b"var2")));

    assert!(ed.undo());
    assert_eq!(ed.to_bytes(), orig);
    assert!(!ed.dirty);
    assert!(ed.can_redo());

    assert!(ed.redo());
    assert_eq!(ed.to_bytes(), edited);
    assert!(ed.dirty);

    ed.mark_clean();
    assert!(!ed.dirty);
}

#[test]
fn monster_editor_roundtrip_edit_undo_redo() {
    let mut orig = M3EditableMonsterTag::default().to_bytes();
    orig[0x3fe] = 0xbe;
    let mut ed = MonsterEditorState::from_bytes(&orig).expect("monster state");
    assert_eq!(ed.to_bytes(), orig);

    ed.apply_edit(|m| {
        m.flags = 0x4000_0008;
        m.skmd_tag = Some(fc(b"swar"));
        m.object_tag = Some(fc(b"owar"));
        m.sight_range = 4096;
        m.movement_speed = 64;
        m.turn_rate = 1024;
        m.radius = 220;
        m.height = 512;
        m.terrain_costs[6] = 2;
        m.terrain_speed_factors[6] = 255;
        m.terrain_speed_factors[3] = 0;
        m.attack_count = 2;
        m.attacks[0] = M3EditableMonsterAttack {
            projectile_tag: Some(fc(b"swrd")),
            min_range: 0,
            max_range: 512,
            repetitions: 1,
            velocity_min: 100,
            recovery_time: 24,
            ..M3EditableMonsterAttack::default()
        };
        m.prgr_dying = Some(fc(b"pdie"));
        m.sound_tags[0] = Some(fc(b"satk"));
        m.max_mana = 120;
        m.mana_regen = 3;
    });

    let edited = ed.to_bytes();
    assert_ne!(edited, orig);
    assert_eq!(edited[0x3fe], 0xbe);

    let reparsed = M3EditableMonsterTag::from_bytes(&edited).expect("reparse edited mons");
    assert_eq!(reparsed.skmd_tag, Some(fc(b"swar")));
    assert_eq!(reparsed.terrain_speed_factors[6], 255);
    assert_eq!(reparsed.terrain_speed_factors[3], 0);
    assert_eq!(reparsed.attacks[0].projectile_tag, Some(fc(b"swrd")));
    assert_eq!(reparsed.sound_tags[0], Some(fc(b"satk")));
    assert_eq!(reparsed.max_mana, 120);

    assert!(ed.undo());
    assert_eq!(ed.to_bytes(), orig);
    assert!(!ed.dirty);

    assert!(ed.redo());
    assert_eq!(ed.to_bytes(), edited);
    assert!(ed.dirty);
}

#[test]
fn projectile_editor_roundtrip_edit_undo_redo() {
    let mut orig = M3EditableProjectileTag::default().to_bytes();
    orig[0xfd] = 0x77;
    let mut ed = ProjectileEditorState::from_bytes(&orig).expect("proj state");
    assert_eq!(ed.to_bytes(), orig);

    ed.apply_edit(|p| {
        p.flags = 0x0000_2000;
        p.visual_tag = Some(fc(b"arw1"));
        p.detonation_group = Some(fc(b"boom"));
        p.speed = 420;
        p.speed_delta = 30;
        p.lifespan = 180;
        p.turn_rate = 512;
        p.damage = M3EditableDamage {
            damage_type: 2,
            flags: 0x1008,
            damage_min: 18,
            damage_delta: 6,
            radius_min: 512,
            radius_delta: 128,
            rate_of_expansion: 64,
            velocity_scale: 256,
        };
        p.sounds[0] = Some(fc(b"sfly"));
    });

    let edited = ed.to_bytes();
    assert_ne!(edited, orig);
    assert_eq!(edited[0xfd], 0x77);
    let reparsed = M3EditableProjectileTag::from_bytes(&edited).expect("reparse edited proj");
    assert_eq!(reparsed.visual_tag, Some(fc(b"arw1")));
    assert_eq!(reparsed.damage.damage_type, 2);
    assert_eq!(reparsed.damage.damage_min, 18);
    assert_eq!(reparsed.damage.radius_min, 512);

    assert!(ed.undo());
    assert_eq!(ed.to_bytes(), orig);
    assert!(ed.redo());
    assert_eq!(ed.to_bytes(), edited);
}

#[test]
fn projectile_group_editor_parts_ops_and_undo_redo() {
    let mut orig = M3EditableProjectileGroupTag::default().to_bytes();
    orig[0x1e] = 0x42;
    let mut ed = ProjectileGroupEditorState::from_bytes(&orig).expect("prgr state");
    assert_eq!(ed.to_bytes(), orig);

    ed.apply_edit(|g| {
        g.flags = 0x11;
        g.mesh_effect = Some(fc(b"mf01"));
        g.sound = Some(fc(b"snd1"));
        g.local_group = Some(fc(b"lpg1"));
    });
    assert!(ed.add_part());
    ed.apply_edit(|g| {
        g.parts[0].projectile_tag = Some(fc(b"p001"));
        g.parts[0].count_min = 3;
        g.parts[0].count_delta = 2;
    });
    assert!(ed.duplicate_part(0));
    ed.apply_edit(|g| {
        g.parts[1].projectile_tag = Some(fc(b"p002"));
        g.parts[1].count_min = 5;
    });
    assert!(ed.move_part_up(1));
    assert_eq!(ed.value.parts[0].projectile_tag, Some(fc(b"p002")));
    assert_eq!(ed.value.parts[1].projectile_tag, Some(fc(b"p001")));

    assert!(ed.move_part_down(0));
    assert_eq!(ed.value.parts[0].projectile_tag, Some(fc(b"p001")));
    assert_eq!(ed.value.parts[1].projectile_tag, Some(fc(b"p002")));

    let two_parts_bytes = ed.to_bytes();
    assert_eq!(two_parts_bytes[0x1e], 0x42);

    assert!(ed.remove_part(0));
    assert_eq!(ed.value.parts.len(), 1);
    assert_eq!(ed.value.parts[0].projectile_tag, Some(fc(b"p002")));

    assert!(ed.undo());
    assert_eq!(ed.to_bytes(), two_parts_bytes);
    assert!(ed.redo());
    assert_eq!(ed.value.parts.len(), 1);

    while ed.value.parts.len() < M3EditableProjectileGroupTag::MAX_PARTS {
        assert!(ed.add_part());
    }
    assert_eq!(ed.value.parts.len(), 15);
    assert!(!ed.add_part());
    assert!(!ed.duplicate_part(0));

    let full_bytes = ed.to_bytes();
    let reparsed =
        M3EditableProjectileGroupTag::from_bytes(&full_bytes).expect("reparse full prgr");
    assert_eq!(reparsed.parts.len(), 15);

    while ed.undo() {}
    assert_eq!(ed.to_bytes(), orig);
    assert!(!ed.dirty);
}

#[test]
fn lpgr_and_scenery_editors_roundtrip_edit_undo_redo() {
    let mut lpgr_orig = M3EditableLpgrTag::default().to_bytes();
    lpgr_orig[0x7e] = 0xa1;
    let mut lpgr_ed = LpgrEditorState::from_bytes(&lpgr_orig).expect("lpgr state");
    lpgr_ed.apply_edit(|l| {
        l.flags = 0x04;
        l.sprite_tag = Some(fc(b"spr1"));
        l.physics_tag = Some(fc(b"phy1"));
        l.next_lpgr_tag = Some(fc(b"lpg2"));
        l.local_light_tag = Some(fc(b"lol1"));
        l.scale_base = 256;
        l.target_count_base = 24;
        l.initial_radius_base = 1024;
        l.lifespan_base = 90;
        l.duration_base = 120;
        l.fade_in_base = 10;
        l.fade_out_base = 20;
        l.z_offset = 64;
        l.z_vel = 12;
        l.z_accel = -2;
        l.delay_base = 5;
    });
    let lpgr_edited = lpgr_ed.to_bytes();
    assert_eq!(lpgr_edited[0x7e], 0xa1);
    assert!(lpgr_ed.undo());
    assert_eq!(lpgr_ed.to_bytes(), lpgr_orig);
    assert!(lpgr_ed.redo());
    assert_eq!(lpgr_ed.to_bytes(), lpgr_edited);

    let mut scen_orig = M3EditableSceneryTag::default().to_bytes();
    scen_orig[0x7d] = 0x3c;
    let mut scen_ed = SceneryEditorState::from_bytes(&scen_orig).expect("scen state");
    scen_ed.apply_edit(|s| {
        s.flags = 0x0080;
        s.skmd_tags = [Some(fc(b"tre1")), Some(fc(b"tre2")), Some(fc(b"tre3"))];
        s.sound_or_core_tag = Some(fc(b"sndt"));
        s.object_tag = Some(fc(b"obtr"));
        s.projectile_tag = Some(fc(b"prtr"));
        s.sequence_index = 0;
        s.destroyed_sequence_index = 1;
        s.prgr_tags = [
            Some(fc(b"pg01")),
            Some(fc(b"pg02")),
            Some(fc(b"pg03")),
            Some(fc(b"pg04")),
        ];
    });
    let scen_edited = scen_ed.to_bytes();
    assert_eq!(scen_edited[0x7d], 0x3c);
    assert!(scen_ed.undo());
    assert_eq!(scen_ed.to_bytes(), scen_orig);
    assert!(scen_ed.redo());
    assert_eq!(scen_ed.to_bytes(), scen_edited);
}

fn populate_sample_project(app: &mut BallisticApp) -> Vec<TagKey> {
    let proj = app.project_mut();

    let unit_key = proj
        .create_tag(fc(b"unit"), fc(b"uwar"), "Berserk Warrior")
        .expect("create unit");
    let unit = M3EditableUnitTag {
        monster_tag: Some(fc(b"mwar")),
        flags: 0x0000_0003,
        txst_slots: [Some(fc(b"tx01")), Some(fc(b"tx02")), None, None],
        primary_color: [0xd800, 0x2400, 0x1e00],
        secondary_color: [0x2000, 0x5c00, 0xb800],
        ..M3EditableUnitTag::default()
    };
    proj.replace_tag_data(unit_key, unit.to_bytes());

    let mons_key = proj
        .create_tag(fc(b"mons"), fc(b"mwar"), "Berserk Monster")
        .expect("create mons");
    let mons = M3EditableMonsterTag {
        flags: 0x4000_0000,
        sight_range: 4096,
        movement_speed: 92,
        turn_rate: 1280,
        radius: 192,
        height: 512,
        monster_class: 1,
        carry_class: 2,
        max_ammo: 12,
        max_mana: 100,
        mana_regen: 4,
        explode_threshold: 32,
        flinch_threshold: 12,
        terrain_costs: [4, 6, 8, -1, 3, 5, 1, 2, 3, 5, 2, 2, 1, -1, -1, -1],
        terrain_speed_factors: [
            192, 160, 110, 0, 224, 180, 255, 240, 210, 150, 220, 215, 255, 0, 0, 0,
        ],
        attack_count: 2,
        attacks: [
            M3EditableMonsterAttack {
                flags: 0x0005,
                miss_fraction: 3200,
                projectile_tag: Some(fc(b"paxe")),
                min_range: 0,
                max_range: 384,
                repetitions: 1,
                velocity_min: 180,
                velocity_delta: 20,
                error: 12,
                recovery_time: 22,
                recovery_exp: 4,
                mana_cost: 0,
                ..M3EditableMonsterAttack::default()
            },
            M3EditableMonsterAttack {
                flags: 0x0009,
                miss_fraction: 4800,
                projectile_tag: Some(fc(b"pfrb")),
                min_range: 512,
                max_range: 4096,
                repetitions: 1,
                velocity_min: 420,
                velocity_delta: 40,
                error: 24,
                recovery_time: 45,
                recovery_exp: 6,
                mana_cost: 25,
                ..M3EditableMonsterAttack::default()
            },
            M3EditableMonsterAttack::default(),
            M3EditableMonsterAttack::default(),
        ],
        prgr_dying: Some(fc(b"gdth")),
        ..M3EditableMonsterTag::default()
    };
    proj.replace_tag_data(mons_key, mons.to_bytes());

    let proj_key = proj
        .create_tag(fc(b"proj"), fc(b"pfrb"), "Fireball Bolt")
        .expect("create proj");
    let prj = M3EditableProjectileTag {
        flags: 0x0000_2000,
        detonation_group: Some(fc(b"gdth")),
        speed: 460,
        speed_delta: 35,
        lifespan: 160,
        lifespan_delta: 15,
        turn_rate: 640,
        contrail_ticks: 2,
        contrail_count: 4,
        damage: M3EditableDamage {
            damage_type: 2,
            flags: 0x1008,
            damage_min: 24,
            damage_delta: 8,
            radius_min: 768,
            radius_delta: 128,
            rate_of_expansion: 96,
            velocity_scale: 320,
        },
        ..M3EditableProjectileTag::default()
    };
    proj.replace_tag_data(proj_key, prj.to_bytes());

    let prgr_key = proj
        .create_tag(fc(b"prgr"), fc(b"gdth"), "Fireball Burst")
        .expect("create prgr");
    let prgr = M3EditableProjectileGroupTag {
        flags: 0x0000_0001,
        local_group: Some(fc(b"lsmk")),
        parts: vec![
            M3EditableProjectileGroupPart {
                projectile_tag: Some(fc(b"pfrb")),
                flags: 0x0001,
                count_min: 4,
                count_delta: 2,
                height_min: 64,
                height_delta: 32,
                threshold: 128,
                ..M3EditableProjectileGroupPart::default()
            },
            M3EditableProjectileGroupPart {
                projectile_tag: Some(fc(b"paxe")),
                alt_projectile_tag: Some(fc(b"pfrb")),
                flags: 0x0004,
                count_min: 2,
                count_delta: 1,
                height_min: 128,
                height_delta: 64,
                threshold: 256,
                ..M3EditableProjectileGroupPart::default()
            },
        ],
        ..M3EditableProjectileGroupTag::default()
    };
    proj.replace_tag_data(prgr_key, prgr.to_bytes());

    let lpgr_key = proj
        .create_tag(fc(b"lpgr"), fc(b"lsmk"), "Ember Plume")
        .expect("create lpgr");
    let lpgr = M3EditableLpgrTag {
        flags: 0x0000_0002,
        scale_base: 256,
        scale_delta: 64,
        target_count_base: 18,
        target_count_delta: 6,
        initial_radius_base: 512,
        initial_radius_delta: 128,
        lifespan_base: 75,
        lifespan_delta: 20,
        duration_base: 120,
        fade_in_base: 12,
        fade_out_base: 24,
        z_offset: 48,
        z_vel: 16,
        z_accel: -1,
        ..M3EditableLpgrTag::default()
    };
    proj.replace_tag_data(lpgr_key, lpgr.to_bytes());

    let scen_key = proj
        .create_tag(fc(b"scen"), fc(b"soak"), "Ancient Oak")
        .expect("create scen");
    let scen = M3EditableSceneryTag {
        flags: 0x0000_0080,
        sequence_index: 0,
        destroyed_sequence_index: 1,
        prgr_tags: [None, Some(fc(b"gdth")), None, None],
        ..M3EditableSceneryTag::default()
    };
    proj.replace_tag_data(scen_key, scen.to_bytes());

    vec![unit_key, mons_key, proj_key, prgr_key, lpgr_key, scen_key]
}

#[test]
fn headless_ui_renders_all_six_gameplay_editors_and_shortcuts_work() {
    let ctx = egui::Context::default();
    BallisticApp::configure_style(&ctx);

    let mut app = BallisticApp::new(None, None);
    let keys = populate_sample_project(&mut app);

    let mut t = 0.0;
    for theme in [BallisticTheme::Dark, BallisticTheme::Light] {
        app.select_theme(&ctx, theme);
        for &key in &keys {
            app.open_tab(&ctx, key);
            let out = run_frame(&ctx, &mut app, t, Vec::new());
            t += 0.25;
            assert!(
                !out.shapes.is_empty(),
                "expected rendered shapes for {key} in {theme:?}"
            );
            assert!(
                app.tag_editor(key).is_some(),
                "tag editor session must be created for {key}"
            );
        }
    }

    let unit_key = keys[0];
    app.open_tab(&ctx, unit_key);
    let _ = run_frame(&ctx, &mut app, t, Vec::new());
    t += 0.25;

    let original_bytes = app
        .tag_editor(unit_key)
        .expect("unit editor")
        .serialize_bytes()
        .expect("serialize original unit");

    if let Some(TagEditorSession::Unit(ed)) = app.tag_editor_mut(unit_key) {
        ed.apply_edit(|u| {
            u.flags = 0x0000_00aa;
            u.primary_color = [0x1111, 0x2222, 0x3333];
        });
    } else {
        panic!("expected Unit tag editor session");
    }
    let edited_bytes = app
        .tag_editor(unit_key)
        .expect("unit editor")
        .serialize_bytes()
        .expect("serialize edited unit");
    assert_ne!(edited_bytes, original_bytes);

    let ctrl_z = Event::Key {
        key: Key::Z,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::COMMAND,
    };
    let _ = run_frame(&ctx, &mut app, t, vec![ctrl_z]);
    t += 0.25;
    assert_eq!(
        app.tag_editor(unit_key).unwrap().serialize_bytes().unwrap(),
        original_bytes,
        "Ctrl+Z must undo active gameplay tag editor"
    );

    let ctrl_y = Event::Key {
        key: Key::Y,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::COMMAND,
    };
    let _ = run_frame(&ctx, &mut app, t, vec![ctrl_y]);
    t += 0.25;
    assert_eq!(
        app.tag_editor(unit_key).unwrap().serialize_bytes().unwrap(),
        edited_bytes,
        "Ctrl+Y must redo active gameplay tag editor"
    );

    let ctrl_z_2 = Event::Key {
        key: Key::Z,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::COMMAND,
    };
    let _ = run_frame(&ctx, &mut app, t, vec![ctrl_z_2]);
    t += 0.25;
    assert_eq!(
        app.tag_editor(unit_key).unwrap().serialize_bytes().unwrap(),
        original_bytes
    );

    let cmd_shift_z = Event::Key {
        key: Key::Z,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::COMMAND | Modifiers::SHIFT,
    };
    let _ = run_frame(&ctx, &mut app, t, vec![cmd_shift_z]);
    assert_eq!(
        app.tag_editor(unit_key).unwrap().serialize_bytes().unwrap(),
        edited_bytes,
        "Cmd+Shift+Z must redo active gameplay tag editor"
    );

    assert!(app.apply_tag_editor(&ctx, unit_key));
    assert_eq!(
        app.project_mut().get_tag(unit_key).unwrap().data,
        edited_bytes
    );
    assert!(!app.tag_editor(unit_key).unwrap().is_dirty());
}

#[test]
fn apply_gameplay_tag_edit_triggers_live_viewport_marker_sync() {
    let Some(wgpu_state) = headless_render_state_opt() else {
        return;
    };
    let ctx = egui::Context::default();
    BallisticApp::configure_style(&ctx);

    let mut app = BallisticApp::new_with_wgpu(None, None, Some(wgpu_state));
    let keys = populate_sample_project(&mut app);
    let unit_key = keys[0];

    let mesh_key = app
        .project_mut()
        .create_tag(fc(b"mesh"), fc(b"m001"), "Live Sync Map")
        .expect("create mesh");
    let mut editable = M3EditableMesh::new_flat(1, 1).expect("flat 1x1 mesh");
    let pal = make_palette_entry(MarkerPaletteEntry::TYPE_UNIT, unit_key.id, 0, 0, 0);
    cmd_add_palette(&mut editable, pal);
    cmd_place_marker(&mut editable, 0, 16.0, 16.0).expect("place unit marker");
    app.project_mut()
        .replace_tag_data(mesh_key, editable.to_bytes().expect("mesh bytes"));

    app.open_tab(&ctx, mesh_key);
    let mut t = 0.0;
    for _ in 0..2 {
        let _ = run_frame(&ctx, &mut app, t, Vec::new());
        t += 0.25;
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(app.viewport().scene().is_some(), "viewport scene loaded");

    app.open_tab(&ctx, unit_key);
    let _ = run_frame(&ctx, &mut app, t, Vec::new());
    if let Some(TagEditorSession::Unit(ed)) = app.tag_editor_mut(unit_key) {
        ed.apply_edit(|u| {
            u.primary_color = [0xffff, 0x8000, 0x0000];
        });
    }
    assert!(app.apply_tag_editor(&ctx, unit_key));
    assert!(
        app.viewport().is_dirty(),
        "saving an edited gameplay tag must mark the 3D viewport dirty via sync_live_tag_edit"
    );
}

#[test]
fn capture_gameplay_editor_screenshots_when_requested() {
    let Ok(dir_os) = std::env::var("BALLISTIC_CAPTURE_GAMEPLAY_DIR") else {
        return;
    };
    let out_dir = PathBuf::from(dir_os);
    let state = headless_render_state_opt().expect("headless wgpu required for UI capture");

    let targets: &[(&str, usize, f32)] = &[
        ("unit", 0, 0.0),
        ("mons", 1, 0.0),
        ("mons_terrain", 1, -680.0),
        ("proj", 2, 0.0),
        ("prgr", 3, 0.0),
        ("lpgr", 4, 0.0),
        ("scen", 5, 0.0),
    ];

    for (theme_name, theme) in [
        ("dark", BallisticTheme::Dark),
        ("light", BallisticTheme::Light),
    ] {
        let ctx = egui::Context::default();
        load_system_fonts(&ctx);
        BallisticApp::configure_style(&ctx);
        let mut app = BallisticApp::new(None, None);
        app.select_theme(&ctx, theme);
        let keys = populate_sample_project(&mut app);
        let mut time_sec = 0.0;

        for &(label, idx, scroll_y) in targets {
            let key = keys[idx];
            app.open_tab(&ctx, key);
            if label == "unit" {
                time_sec += 0.25;
                let mut init_out = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(
                            Pos2::ZERO,
                            Vec2::new(1360.0, 860.0),
                        )),
                        time: Some(time_sec),
                        ..Default::default()
                    },
                    |ui| app.render_root_ui(ui),
                );
                {
                    let mut renderer = state.renderer.write();
                    for (id, deltas) in &init_out.textures_delta.set {
                        for delta in deltas {
                            renderer.update_texture(&state.device, &state.queue, *id, delta);
                        }
                    }
                    for id in &init_out.textures_delta.free {
                        renderer.free_texture(id);
                    }
                }
                init_out.textures_delta.clear();
                if let Some(TagEditorSession::Unit(ed)) = app.tag_editor_mut(key) {
                    ed.apply_edit(|u| u.flags = 0x0000_0007);
                }
            }
            let out_path = out_dir.join(format!("{theme_name}_{label}.png"));
            render_app_to_png(
                &state,
                &ctx,
                &mut app,
                (1360, 860),
                scroll_y,
                &mut time_sec,
                &out_path,
            );
        }
    }
}

#[test]
fn damage_type_options_match_authoritative_m3_ids() {
    use mandrake_ballistic::tag_editors::gameplay_editors::DAMAGE_TYPE_OPTIONS;
    use mandrake_tag::m3::M3_DAMAGE_TYPES;

    assert_eq!(DAMAGE_TYPE_OPTIONS, M3_DAMAGE_TYPES);
    let label_of = |id: i16| {
        DAMAGE_TYPE_OPTIONS
            .iter()
            .find(|&&(k, _)| k == id)
            .map(|&(_, label)| label)
    };
    assert_eq!(label_of(0), Some("Explosion (0)"));
    assert_eq!(label_of(1), Some("Magic (1)"));
    assert_eq!(label_of(2), Some("Holding (2)"));
    assert_eq!(label_of(3), Some("Healing (M3) (3)"));
    assert_eq!(label_of(6), Some("Stoning (6)"));
    assert_eq!(label_of(8), Some("Lightning (8)"));
    assert_eq!(label_of(10), Some("Healing (10)"));
    assert_eq!(label_of(11), Some("Dream (11)"));
    assert_eq!(label_of(12), Some("Tain (12)"));
}

#[test]
fn tag_editor_undo_coalesces_continuous_edits_and_clears_dirty_on_saved() {
    use mandrake_ballistic::tag_editors::{GlliEditorState, TextEditorState};
    use mandrake_tag::m3::M3TextTag;

    let ctx = egui::Context::default();
    let mut undo = TagEditUndo::<i32>::default();
    let widget_id = egui::Id::unique("drag_coalesce_test");

    let mut val = 10i32;
    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 200.0));
    let drag_start = Pos2::new(60.0, 40.0);

    let mut run_drag_step = |time: f64, events: Vec<Event>, next_val: i32| {
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                time: Some(time),
                events,
                ..Default::default()
            },
            |ui| {
                let rect = Rect::from_min_size(Pos2::new(20.0, 20.0), Vec2::new(100.0, 40.0));
                let resp = ui.interact(rect, widget_id, egui::Sense::drag());
                let before = val;
                if resp.dragged() {
                    val = next_val;
                }
                undo.record_with_ui(ui.ctx(), before, &val);
            },
        );
        out.textures_delta.clear();
    };

    run_drag_step(0.0, Vec::new(), 10);
    run_drag_step(
        0.02,
        vec![
            Event::PointerMoved(drag_start),
            Event::PointerButton {
                pos: drag_start,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ],
        10,
    );
    for step in 1..=20 {
        run_drag_step(
            0.02 + step as f64 * 0.016,
            vec![Event::PointerMoved(Pos2::new(
                drag_start.x + step as f32 * 2.0,
                drag_start.y,
            ))],
            10 + step,
        );
    }
    run_drag_step(
        0.5,
        vec![Event::PointerButton {
            pos: Pos2::new(drag_start.x + 40.0, drag_start.y),
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }],
        30,
    );

    assert_eq!(val, 30);
    assert_eq!(
        undo.undo_len(),
        1,
        "20-frame continuous drag must coalesce into a single undo entry"
    );
    assert!(undo.undo(&mut val));
    assert_eq!(val, 10);

    let glli_bytes = default_payload_for_group(fc(b"glli"), "glli").expect("default glli");
    let mut glli_ed = GlliEditorState::from_bytes(&glli_bytes).expect("glli editor");
    let orig_glli = glli_ed.value.clone();
    glli_ed.value.colors[0][0] = 12345;
    glli_ed.record_discrete(orig_glli);
    assert!(glli_ed.undo());
    assert!(
        !glli_ed.dirty,
        "undoing back to saved state must clear dirty on GlliEditorState"
    );
    assert!(glli_ed.redo());
    assert!(glli_ed.dirty);
    glli_ed.mark_clean();
    assert!(!glli_ed.dirty);

    let text_bytes = M3TextTag {
        text: "initial".to_owned(),
    }
    .to_bytes();
    let mut text_ed = TextEditorState::from_bytes(&text_bytes, false);
    let orig_text = text_ed.value.clone();
    text_ed.value.push_str(" edited");
    text_ed.record_discrete(orig_text);
    assert!(text_ed.undo());
    assert!(
        !text_ed.dirty,
        "undoing back to saved state must clear dirty on TextEditorState"
    );
}

#[test]
fn edit_menu_undo_redo_dispatches_to_active_tag_editor() {
    let ctx = egui::Context::default();
    BallisticApp::configure_style(&ctx);
    let mut app = BallisticApp::new_with_wgpu(None, None, None);
    let keys = populate_sample_project(&mut app);
    let unit_key = keys[0];

    app.open_tab(&ctx, unit_key);
    let _ = run_frame(&ctx, &mut app, 0.0, Vec::new());
    let original_bytes = app.tag_editor(unit_key).unwrap().serialize_bytes().unwrap();
    if let Some(TagEditorSession::Unit(ed)) = app.tag_editor_mut(unit_key) {
        ed.apply_edit(|u| u.flags = 0x1234_5678);
    }
    let edited_bytes = app.tag_editor(unit_key).unwrap().serialize_bytes().unwrap();
    assert_ne!(original_bytes, edited_bytes);

    fn find_text_center(shapes: &[egui::epaint::ClippedShape], needle: &str) -> Option<Pos2> {
        fn visit(shape: &egui::Shape, needle: &str) -> Option<Pos2> {
            match shape {
                egui::Shape::Text(t) if t.galley.text().contains(needle) => {
                    Some(t.pos + t.galley.size() * 0.5)
                }
                egui::Shape::Vec(v) => v.iter().find_map(|s| visit(s, needle)),
                _ => None,
            }
        }
        shapes.iter().find_map(|cs| visit(&cs.shape, needle))
    }

    let click_at = |ctx: &egui::Context, app: &mut BallisticApp, t: &mut f64, pos: Pos2| {
        let _ = run_frame(
            ctx,
            app,
            *t,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
        *t += 0.05;
        let out = run_frame(
            ctx,
            app,
            *t,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
        *t += 0.05;
        out
    };

    let mut t = 0.1;
    let base_out = run_frame(&ctx, &mut app, t, Vec::new());
    t += 0.05;
    let edit_pos = find_text_center(&base_out.shapes, "Edit").expect("find Edit menu button");
    let _ = click_at(&ctx, &mut app, &mut t, edit_pos);
    let menu_out = run_frame(&ctx, &mut app, t, Vec::new());
    t += 0.05;
    let undo_pos = find_text_center(&menu_out.shapes, "Undo  (Ctrl+Z)").expect("find Edit -> Undo");
    let _ = click_at(&ctx, &mut app, &mut t, undo_pos);
    assert_eq!(
        app.tag_editor(unit_key).unwrap().serialize_bytes().unwrap(),
        original_bytes,
        "Edit -> Undo menu must undo active tag editor"
    );
    assert!(!app.tag_editor(unit_key).unwrap().is_dirty());

    let _ = click_at(&ctx, &mut app, &mut t, edit_pos);
    let menu_out2 = run_frame(&ctx, &mut app, t, Vec::new());
    t += 0.05;
    let redo_pos =
        find_text_center(&menu_out2.shapes, "Redo  (Ctrl+Y)").expect("find Edit -> Redo");
    let _ = click_at(&ctx, &mut app, &mut t, redo_pos);
    assert_eq!(
        app.tag_editor(unit_key).unwrap().serialize_bytes().unwrap(),
        edited_bytes,
        "Edit -> Redo menu must redo active tag editor"
    );
    assert!(app.tag_editor(unit_key).unwrap().is_dirty());
}
