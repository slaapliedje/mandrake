use mandrake_tag::font::TextLocale;
use mandrake_tag::m3::M3MeshTag;
use mandrake_view::camera::Camera;

use super::bitmaps::*;
use super::gpu::*;
use super::minimap::*;
use super::strings::*;
use super::*;

#[test]
fn minimap_projection_round_trips_cell_coordinates() {
    let defs = M3HudDialogDefs::default();
    let layout = M3HudLayout::compute((1280, 720), &defs, 1.0);
    let (px, py) = layout.cell_to_minimap_px(64.0, 32.0, 128, 128);
    assert!(layout.minimap.contains(px, py));
    let (cx, cy) = layout
        .minimap_px_to_cell(px as f32, py as f32, 128, 128)
        .expect("inside minimap");
    assert!((cx - 64.0).abs() < 1.5);
    assert!((cy - 32.0).abs() < 1.5);

    assert!(layout.minimap_px_to_cell(0.0, 0.0, 128, 128).is_none());
}

#[test]
fn hit_test_detects_pause_hints_minimap_and_bars() {
    let defs = M3HudDialogDefs::default();
    let layout = M3HudLayout::compute((1280, 720), &defs, 1.0);

    let pause_x = (layout.pause_button.left + layout.pause_button.right) as f32 * 0.5;
    let pause_y = (layout.pause_button.top + layout.pause_button.bottom) as f32 * 0.5;
    assert_eq!(
        layout.hit_test(pause_x, pause_y, true, true, 128, 128),
        M3HudAction::TogglePause
    );

    let hints_x = (layout.hints_button.left + layout.hints_button.right) as f32 * 0.5;
    let hints_y = (layout.hints_button.top + layout.hints_button.bottom) as f32 * 0.5;
    assert_eq!(
        layout.hit_test(hints_x, hints_y, true, true, 128, 128),
        M3HudAction::ToggleHints
    );

    let status_btn = layout.map_buttons[4];
    let sx = (status_btn.left + status_btn.right) as f32 * 0.5;
    let sy = (status_btn.top + status_btn.bottom) as f32 * 0.5;
    assert_eq!(
        layout.hit_test(sx, sy, true, true, 128, 128),
        M3HudAction::ToggleStatusBar
    );

    let sb_x = (layout.status_bar.left + layout.status_bar.right) as f32 * 0.5;
    let sb_y = (layout.status_bar.top + layout.status_bar.bottom) as f32 * 0.5;
    assert_eq!(
        layout.hit_test(sb_x, sb_y, true, true, 128, 128),
        M3HudAction::Consumed
    );
    assert_eq!(
        layout.hit_test(sb_x, sb_y, true, false, 128, 128),
        M3HudAction::None
    );

    let mm_x = (layout.minimap.left + layout.minimap.right) as f32 * 0.5;
    let mm_y = (layout.minimap.top + layout.minimap.bottom) as f32 * 0.5;
    match layout.hit_test(mm_x, mm_y, true, true, 128, 128) {
        M3HudAction::MinimapJump { cell_x, cell_y } => {
            assert!((cell_x - 64.0).abs() < 2.0);
            assert!((cell_y - 64.0).abs() < 2.0);
        }
        other => panic!("expected MinimapJump, got {other:?}"),
    }
    assert_eq!(
        layout.hit_test(mm_x, mm_y, false, true, 128, 128),
        M3HudAction::None
    );

    let first_bottom = layout.bottom_buttons[0];
    let bx = (first_bottom.left + first_bottom.right) as f32 * 0.5;
    let by = (first_bottom.top + first_bottom.bottom) as f32 * 0.5;
    assert_eq!(
        layout.hit_test(bx, by, true, true, 128, 128),
        M3HudAction::BottomCommand(0)
    );

    let center_world = layout.hit_test(640.0, 360.0, true, true, 128, 128);
    assert_eq!(center_world, M3HudAction::None);
}

#[test]
fn layout_bars_stay_within_viewport_bounds() {
    let defs = M3HudDialogDefs::default();
    for &(w, h) in &[(640u32, 480u32), (800, 600), (1280, 720), (1920, 1080)] {
        let layout = M3HudLayout::compute((w, h), &defs, 1.0);
        assert_eq!(layout.scale, 1.0);
        assert_eq!(layout.top_bar.left, 0);
        assert_eq!(layout.top_bar.right, w as i32);
        assert!(layout.minimap.right <= w as i32);
        assert!(layout.minimap.top >= layout.top_bar.bottom);
        assert_eq!(layout.bottom_bar.bottom, h as i32);
        assert!(layout.subtitle_bar.bottom <= layout.bottom_bar.top);
        assert_eq!(layout.bottom_buttons.len(), BOTTOM_BUTTON_COUNT);
        assert_eq!(layout.unit_set_buttons.len(), UNIT_SET_COUNT);
    }
}

#[test]
fn frustum_projection_produces_four_in_bounds_cells() {
    let cam = Camera::new([0.0, 0.0, 0.0], 20.0, 0.0, 0.7);
    let corners =
        project_camera_frustum_cells(&cam, 16.0 / 9.0, 128, 128).expect("frustum corners");
    for (cx, cy) in corners {
        assert!((0.0..=128.0).contains(&cx));
        assert!((0.0..=128.0).contains(&cy));
    }

    let defs = M3HudDialogDefs::default();
    let layout = M3HudLayout::compute((640, 480), &defs, 1.0);
    let (px_low, _) = layout.cell_to_minimap_px(16.0, 64.0, 128, 128);
    let (px_high, _) = layout.cell_to_minimap_px(112.0, 64.0, 128, 128);
    assert!(px_low > px_high);

    let cam_rot = Camera::new([0.0, 0.0, 0.0], 20.0, 1.2, 0.7);
    let corners_rot =
        project_camera_frustum_cells(&cam_rot, 16.0 / 9.0, 128, 128).expect("rotated frustum");
    assert_ne!(corners[0], corners_rot[0]);
}

#[test]
fn frustum_trapezoid_stays_compact_across_pitches_and_aspects() {
    let dist = |a: (f32, f32), b: (f32, f32)| -> f32 {
        ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt()
    };
    for pitch in [0.27, 0.35, 0.45, 0.54, 0.7, 1.1] {
        for aspect in [4.0 / 3.0, 16.0 / 9.0] {
            let cam = Camera::new([0.0, 0.0, 0.0], 18.0, 0.85, pitch);
            let c = project_camera_frustum_cells(&cam, aspect, 256, 256).expect("frustum corners");
            let far_w = dist(c[0], c[1]);
            let near_w = dist(c[2], c[3]);
            let far_mid = ((c[0].0 + c[1].0) * 0.5, (c[0].1 + c[1].1) * 0.5);
            let near_mid = ((c[2].0 + c[3].0) * 0.5, (c[2].1 + c[3].1) * 0.5);
            let depth = dist(far_mid, near_mid);
            assert!(
                (far_w - 30.0).abs() < 1e-3,
                "pitch={pitch} aspect={aspect} far_w={far_w}"
            );
            assert!(
                (near_w - 14.0).abs() < 1e-3,
                "pitch={pitch} aspect={aspect} near_w={near_w}"
            );
            assert!(
                (depth - 35.0).abs() < 1e-3,
                "pitch={pitch} aspect={aspect} depth={depth}"
            );
        }
    }
}

#[test]
fn minimap_dot_colors_match_team_and_controllable() {
    assert_eq!(minimap_unit_dot_color(0, 0, true), [0, 255, 0]);
    assert_eq!(minimap_unit_dot_color(0, 0, false), [0, 0, 255]);
    assert_eq!(minimap_unit_dot_color(1, 0, false), [255, 0, 0]);

    assert_eq!(minimap_unit_dot_color(3, 3, true), [0, 255, 0]);
    assert_eq!(minimap_unit_dot_color(3, 3, false), [0, 0, 255]);
    assert_eq!(minimap_unit_dot_color(0, 3, true), [255, 0, 0]);
    assert_eq!(minimap_unit_dot_color(0, 3, false), [255, 0, 0]);

    assert_eq!(minimap_unit_dot_color(0, -1, true), [255, 0, 0]);
    assert_eq!(minimap_unit_dot_color(3, -1, false), [255, 0, 0]);
}

#[test]
fn team_vitality_pct_tracks_damage_and_casualties() {
    assert_eq!(compute_team_vitality_pct(&[], 0), 100);
    let full = [(0, true, 100, 100), (0, true, 50, 50), (1, true, 10, 100)];
    assert_eq!(compute_team_vitality_pct(&full, 0), 100);

    let damaged = [(0, true, 50, 100), (0, false, 50, 50), (1, true, 100, 100)];
    assert_eq!(compute_team_vitality_pct(&damaged, 0), 33);

    let wiped = [(0, false, 0, 100), (0, false, 0, 50)];
    assert_eq!(compute_team_vitality_pct(&wiped, 0), 0);
}

#[test]
fn hud_button_frame_distinguishes_states() {
    assert_eq!(hud_button_frame(true, false, false, false), 0);
    assert_eq!(hud_button_frame(false, false, false, false), 1);
    assert_eq!(hud_button_frame(true, true, false, false), 2);
    assert_eq!(hud_button_frame(true, false, true, false), 2);
    assert_eq!(hud_button_frame(true, true, true, true), 1);
}

#[test]
fn selected_unit_summary_formats_single_same_type_and_mixed() {
    assert!(format_selected_unit_summary(&[]).is_none());

    let single = format_selected_unit_summary(&[M3SelectedUnitInfo {
        singular_name: "Barbarian",
        plural_name: "Barbarians",
        individual_name: Some("Connacht"),
        flavor: Some("“...the gathered wood carried upon his back...”"),
        portrait_tag: Some(FourCC(*b"PCoG")),
        ammo_icon_tag: None,
        ammo_remaining: 0,
        is_local_team: true,
        vitality: 80,
        max_vitality: 100,
        kills: 6,
        experience: 6,
        levels_survived: 0,
    }])
    .expect("single summary");
    assert_eq!(single.heading, "Connacht (Barbarian)");
    assert_eq!(single.details, "Vitality: 80%   Kills: 6");
    assert_eq!(
        single.description.as_deref(),
        Some("“...the gathered wood carried upon his back...”")
    );
    assert_eq!(single.portrait_tag, Some(FourCC(*b"PCoG")));
    assert_eq!(single.total_kills, 6);
    assert_eq!(single.experience, 6);
    assert_eq!(single.levels_survived, 0);
    assert!(!single.is_veteran);

    let same_type = format_selected_unit_summary(&[
        M3SelectedUnitInfo {
            singular_name: "Hearth Guard",
            plural_name: "Hearth Guardsmen",
            individual_name: Some("Alaric"),
            flavor: Some("Guard flavor"),
            portrait_tag: Some(FourCC(*b"PWar")),
            ammo_icon_tag: None,
            ammo_remaining: 0,
            is_local_team: true,
            vitality: 100,
            max_vitality: 100,
            kills: 2,
            experience: 2,
            levels_survived: 0,
        },
        M3SelectedUnitInfo {
            singular_name: "Hearth Guard",
            plural_name: "Hearth Guardsmen",
            individual_name: Some("Ulrik"),
            flavor: Some("Guard flavor"),
            portrait_tag: Some(FourCC(*b"PWar")),
            ammo_icon_tag: None,
            ammo_remaining: 0,
            is_local_team: true,
            vitality: 50,
            max_vitality: 100,
            kills: 1,
            experience: 1,
            levels_survived: 0,
        },
    ])
    .expect("same-type summary");
    assert_eq!(same_type.heading, "2 Hearth Guardsmen");
    assert_eq!(same_type.details, "Avg Vitality: 75%   Kills: 3");
    assert_eq!(same_type.description.as_deref(), Some("Alaric, Ulrik."));
    assert_eq!(same_type.portrait_tag, Some(FourCC(*b"PWar")));
    assert!(!same_type.is_veteran);

    let mixed = format_selected_unit_summary(&[
        M3SelectedUnitInfo {
            singular_name: "Barbarian",
            plural_name: "Barbarians",
            individual_name: Some("Connacht"),
            flavor: Some("Connacht flavor"),
            portrait_tag: Some(FourCC(*b"PCoG")),
            ammo_icon_tag: None,
            ammo_remaining: 0,
            is_local_team: true,
            vitality: 100,
            max_vitality: 100,
            kills: 5,
            experience: 5,
            levels_survived: 1,
        },
        M3SelectedUnitInfo {
            singular_name: "Berserk",
            plural_name: "Berserks",
            individual_name: None,
            flavor: None,
            portrait_tag: Some(FourCC(*b"PBer")),
            ammo_icon_tag: None,
            ammo_remaining: 0,
            is_local_team: true,
            vitality: 100,
            max_vitality: 100,
            kills: 0,
            experience: 0,
            levels_survived: 0,
        },
        M3SelectedUnitInfo {
            singular_name: "Berserk",
            plural_name: "Berserks",
            individual_name: None,
            flavor: None,
            portrait_tag: Some(FourCC(*b"PBer")),
            ammo_icon_tag: None,
            ammo_remaining: 0,
            is_local_team: true,
            vitality: 50,
            max_vitality: 100,
            kills: 2,
            experience: 2,
            levels_survived: 0,
        },
    ])
    .expect("mixed summary");
    assert_eq!(mixed.heading, "1 Barbarian, 2 Berserks");
    assert_eq!(mixed.details, "Avg Vitality: 83%   Kills: 7");
    assert_eq!(mixed.description.as_deref(), Some("Connacht."));
    assert_eq!(mixed.portrait_tag, Some(FourCC(*b"PBer")));
    assert!(mixed.is_veteran);

    let unnamed_multi = format_selected_unit_summary(&[
        M3SelectedUnitInfo {
            singular_name: "Thrall",
            plural_name: "Thrall",
            individual_name: None,
            flavor: None,
            portrait_tag: None,
            ammo_icon_tag: None,
            ammo_remaining: 0,
            is_local_team: true,
            vitality: 100,
            max_vitality: 100,
            kills: 0,
            experience: 0,
            levels_survived: 0,
        },
        M3SelectedUnitInfo {
            singular_name: "Thrall",
            plural_name: "Thrall",
            individual_name: Some(""),
            flavor: None,
            portrait_tag: None,
            ammo_icon_tag: None,
            ammo_remaining: 0,
            is_local_team: true,
            vitality: 100,
            max_vitality: 100,
            kills: 0,
            experience: 0,
            levels_survived: 0,
        },
    ])
    .expect("unnamed multi summary");
    assert_eq!(unnamed_multi.heading, "2 Thrall");
    assert_eq!(unnamed_multi.description, None);
}

#[test]
fn status_body_font_tier_scales_by_bar_width() {
    assert_eq!(status_body_font_tier(640), StatusBodyFontTier::Small);
    assert_eq!(status_body_font_tier(1024), StatusBodyFontTier::Small);
    assert_eq!(status_body_font_tier(1025), StatusBodyFontTier::Medium);
    assert_eq!(status_body_font_tier(1280), StatusBodyFontTier::Medium);
    assert_eq!(status_body_font_tier(1281), StatusBodyFontTier::Large);
    assert_eq!(status_body_font_tier(1920), StatusBodyFontTier::Large);
}

#[test]
fn mac_roman_encoding_preserves_smart_quotes_and_ellipsis() {
    let encoded = encode_mac_roman("“\u{2026}wood\u{2019}s\u{2026}”");
    assert_eq!(
        encoded,
        vec![0xd2, 0xc9, b'w', b'o', b'o', b'd', 0xd5, b's', 0xc9, 0xd3]
    );
}

#[test]
fn hud_640x480_layout_matches_unit_set_map_bar_status_minimap_and_event_banner() {
    let defs = M3HudDialogDefs::default();
    let layout = M3HudLayout::compute((640, 480), &defs, 1.0);
    assert_eq!(layout.unit_set_bar.left, 112);
    assert_eq!(layout.unit_set_bar.top, 96);
    assert_eq!(layout.map_bar.left, 516);
    assert_eq!(layout.map_bar.top, 96);
    assert_eq!(layout.status_bar.top, 126);
    assert_eq!(layout.status_bar.width(), STATUS_BAR_BASE_WIDTH);
    assert_eq!(layout.status_bar.height(), STATUS_BAR_BASE_HEIGHT);
    assert_eq!(layout.minimap.left, 526);
    assert_eq!(layout.minimap.top, 126);
    assert_eq!(layout.minimap.width(), 96);
    assert_eq!(layout.minimap.height(), 96);
    assert_eq!(layout.event_banner_bar.left, 0);
    assert_eq!(layout.event_banner_bar.right, 640);
    assert_eq!(layout.event_banner_bar.top, 435);
    assert_eq!(layout.event_banner_bar.bottom, 455);
}

#[test]
fn status_bar_and_event_banner_render_expected_regions() {
    let locale = TextLocale::from_stli_bytes(&[]);
    let full = render_status_bar_bitmap(None, None, None, None, &locale, "Defense", "Light", 100);
    let partial = render_status_bar_bitmap(None, None, None, None, &locale, "Defense", "Light", 70);
    assert_eq!(full.width, STATUS_BAR_BASE_WIDTH);
    assert_eq!(full.height, STATUS_BAR_BASE_HEIGHT);
    let row = (30 * full.width) as usize;
    assert_eq!(full.pixels[row + 280], STATUS_BAR_FILL_ARGB);
    assert_eq!(partial.pixels[row + 280], STATUS_BAR_FILL_ARGB);
    assert_eq!(
        full.pixels[(22 * full.width + 100) as usize],
        0x0000_0000,
        "gap between plig header and vitality row must remain transparent"
    );
    assert_eq!(
        full.pixels[(40 * full.width + 100) as usize],
        0x0000_0000,
        "gap between vitality row and plig footer must remain transparent"
    );

    let banner = render_event_banner_bitmap(640, 20, None, &locale, "Casualty.");
    assert_eq!(banner.width, 640);
    assert_eq!(banner.height, 20);
    assert_eq!(banner.pixels[0], 0xff00_0000);
}

#[test]
fn subtitle_tracker_holds_fades_and_expires() {
    let mut tracker = M3SubtitleTracker::default();
    assert_eq!(tracker.current(0), None);

    tracker.push(
        100,
        "The time for running is over. We must make our stand here.",
    );
    assert_eq!(
        tracker.current(100),
        Some((
            "The time for running is over. We must make our stand here.",
            255
        ))
    );
    assert_eq!(
        tracker.current(100 + M3_SUBTITLE_HOLD_TICKS),
        Some((
            "The time for running is over. We must make our stand here.",
            255
        ))
    );

    let mid_fade = tracker
        .current(100 + M3_SUBTITLE_HOLD_TICKS + M3_SUBTITLE_FADE_TICKS / 2)
        .expect("still visible mid-fade");
    assert_eq!(
        mid_fade.0,
        "The time for running is over. We must make our stand here."
    );
    assert!(mid_fade.1 > 0 && mid_fade.1 < 255);

    let last_visible = tracker
        .current(100 + M3_SUBTITLE_TOTAL_TICKS - 1)
        .expect("visible on final fade tick");
    assert!(last_visible.1 > 0 && last_visible.1 < mid_fade.1);

    assert_eq!(tracker.current(100 + M3_SUBTITLE_TOTAL_TICKS), None);
    assert_eq!(tracker.current(1000), None);
}

#[test]
fn subtitle_tracker_replaces_on_new_nonempty_line_and_ignores_empty() {
    let mut tracker = M3SubtitleTracker::default();
    tracker.push(10, "First line");
    tracker.push(50, "");
    assert_eq!(tracker.current(50), Some(("First line", 255)));

    tracker.push(80, "Second line");
    assert_eq!(tracker.current(120), Some(("Second line", 255)));
    assert_eq!(tracker.current(80 + M3_SUBTITLE_TOTAL_TICKS), None);

    tracker.push(200, "Third line");
    tracker.clear();
    assert_eq!(tracker.current(200), None);
}

#[test]
fn ui_scale_preserves_native_640x480_and_scales_1080p_and_4k_hit_testing() {
    use crate::ui_scale::UiScaleMode;

    let defs = M3HudDialogDefs::default();

    for mode in [UiScaleMode::Native, UiScaleMode::Zoom(200)] {
        let ui = UiScale::new(mode, 640, 480);
        assert!(!ui.is_scaled(), "640x480 must remain 1:1 native ({mode:?})");
        assert_eq!(ui.logical, (640, 480));
        assert_eq!(ui.factor, 1.0);
        let layout = M3HudLayout::compute_for_ui(ui, &defs, 1.0);
        assert_eq!(layout, M3HudLayout::compute((640, 480), &defs, 1.0));
    }

    let cases = [
        ((1920, 1080), UiScaleMode::Native, (1920, 1080), false),
        ((1920, 1080), UiScaleMode::Zoom(150), (1280, 720), true),
        ((1920, 1080), UiScaleMode::Zoom(200), (960, 540), true),
        ((3840, 2160), UiScaleMode::Zoom(200), (1920, 1080), true),
        ((3840, 2160), UiScaleMode::Zoom(300), (1280, 720), true),
        ((3840, 2160), UiScaleMode::Lines768, (1365, 768), true),
    ];

    for ((w, h), mode, expected_logical, expected_scaled) in cases {
        let ui = UiScale::new(mode, w, h);
        assert_eq!(ui.logical, expected_logical, "{w}x{h} {mode:?}");
        assert_eq!(ui.is_scaled(), expected_scaled, "{w}x{h} {mode:?}");

        let layout = M3HudLayout::compute_for_ui(ui, &defs, 1.0);
        assert_eq!(layout.scale, 1.0, "{w}x{h} {mode:?}");
        assert_eq!(layout.top_bar.right, expected_logical.0 as i32);
        assert_eq!(layout.bottom_bar.bottom, expected_logical.1 as i32);

        let (sx, sy) = ui.axis_factors();
        let center_win = |r: Rect| -> (f32, f32) {
            let cx = f64::from(r.left + r.right) * 0.5;
            let cy = f64::from(r.top + r.bottom) * 0.5;
            ((cx * sx) as f32, (cy * sy) as f32)
        };

        let (px, py) = center_win(layout.pause_button);
        assert_eq!(
            layout.hit_test_window(px, py, ui, true, true, 128, 128),
            M3HudAction::TogglePause,
            "pause {w}x{h} {mode:?}"
        );

        let (hx, hy) = center_win(layout.hints_button);
        assert_eq!(
            layout.hit_test_window(hx, hy, ui, true, true, 128, 128),
            M3HudAction::ToggleHints,
            "hints {w}x{h} {mode:?}"
        );

        let (ux, uy) = center_win(layout.unit_set_buttons[3]);
        assert_eq!(
            layout.hit_test_window(ux, uy, ui, true, true, 128, 128),
            M3HudAction::UnitSetButton(3),
            "unit set {w}x{h} {mode:?}"
        );

        let (stx, sty) = center_win(layout.map_buttons[4]);
        assert_eq!(
            layout.hit_test_window(stx, sty, ui, true, true, 128, 128),
            M3HudAction::ToggleStatusBar,
            "status toggle {w}x{h} {mode:?}"
        );

        let (sbx, sby) = center_win(layout.status_bar);
        assert_eq!(
            layout.hit_test_window(sbx, sby, ui, true, true, 128, 128),
            M3HudAction::Consumed,
            "status bar {w}x{h} {mode:?}"
        );

        let (mmx, mmy) = center_win(layout.minimap);
        match layout.hit_test_window(mmx, mmy, ui, true, true, 128, 128) {
            M3HudAction::MinimapJump { cell_x, cell_y } => {
                assert!((cell_x - 64.0).abs() < 2.0, "{w}x{h} {mode:?}");
                assert!((cell_y - 64.0).abs() < 2.0, "{w}x{h} {mode:?}");
            }
            other => panic!("expected MinimapJump at {w}x{h} {mode:?}, got {other:?}"),
        }

        let (bx, by) = center_win(layout.bottom_buttons[5]);
        assert_eq!(
            layout.hit_test_window(bx, by, ui, true, true, 128, 128),
            M3HudAction::BottomCommand(5),
            "bottom cmd {w}x{h} {mode:?}"
        );

        assert_eq!(
            layout.hit_test_window(w as f32 * 0.5, h as f32 * 0.5, ui, true, true, 128, 128),
            M3HudAction::None,
            "world center {w}x{h} {mode:?}"
        );
    }
}

#[test]
fn fps_frame_rect_clears_minimap_map_bar_and_status_bar() {
    let defs = M3HudDialogDefs::default();
    for &(w, h) in &[(640u32, 480u32), (1280, 720), (1920, 1080)] {
        let layout = M3HudLayout::compute((w, h), &defs, 1.0);
        let with_mm = fps_frame_rect(&layout, Some(layout.minimap.bottom));
        assert!(with_mm.top > layout.minimap.bottom);
        assert_eq!(with_mm.right, layout.minimap.right);
        assert!(with_mm.top < layout.subtitle_bar.top);

        let without_mm = fps_frame_rect(&layout, None);
        assert!(without_mm.top > layout.map_bar.bottom);
        assert_eq!(without_mm.right, layout.minimap.right);
        assert!(without_mm.top < with_mm.top);
    }
}

#[test]
fn scrolling_minimap_view_clamps_to_edges_and_round_trips_clicks() {
    let defs = M3HudDialogDefs::default();
    for &(w, h) in &[(640u32, 480u32), (1280, 720), (1920, 1080)] {
        let ui = UiScale::new(crate::ui_scale::UiScaleMode::Native, w, h);
        let layout = M3HudLayout::compute_for_ui(ui, &defs, 1.0);
        let center_view = MinimapView::compute_explored(
            &layout,
            ui,
            true,
            (256, 256),
            (128, 128),
            (64, 64),
            (0, 0),
        );
        assert!(center_view.rect.left >= 0);
        assert!(center_view.rect.right <= w as i32);
        assert_eq!(center_view.rect.right, layout.minimap.right);
        assert_eq!(center_view.src, [0, 0, 128, 128]);
        assert!((center_view.u0 - 0.25).abs() < 1e-6);
        assert!((center_view.v0 - 0.25).abs() < 1e-6);

        let (px, py) = center_view.cell_to_px(128.0, 128.0, 256, 256);
        let (rx, ry) = center_view
            .px_to_cell(px as f32, py as f32, 256, 256)
            .expect("center pixel maps back to cell");
        assert!((rx - 128.0).abs() < 2.5, "{w}x{h} rx={rx}");
        assert!((ry - 128.0).abs() < 2.5, "{w}x{h} ry={ry}");

        let tl_view = MinimapView::compute_explored(
            &layout,
            ui,
            true,
            (256, 256),
            (128, 128),
            (-10, -10),
            (0, 0),
        );
        assert_eq!(tl_view.u0, 0.0);
        assert_eq!(tl_view.v0, 0.0);

        let br_view = MinimapView::compute_explored(
            &layout,
            ui,
            true,
            (256, 256),
            (128, 128),
            (200, 200),
            (0, 0),
        );
        assert!((br_view.u0 - 0.5).abs() < 1e-6);
        assert!((br_view.v0 - 0.5).abs() < 1e-6);

        let full_view = MinimapView::full(layout.minimap, (160, 160));
        assert_eq!(full_view.rect, layout.minimap);
        assert_eq!(full_view.src, [0, 0, 160, 160]);
    }
}

#[test]
fn minimap_pen_and_eraser_hit_test_strokes_and_scrolling_projection() {
    let defs = M3HudDialogDefs::default();
    let ui = UiScale::new(crate::ui_scale::UiScaleMode::Native, 1280, 960);
    let layout = M3HudLayout::compute_for_ui(ui, &defs, 1.0);

    let pencil = layout.map_buttons[1];
    let eraser = layout.map_buttons[2];
    assert_eq!(
        layout.hit_test_with_minimap(
            (pencil.left + pencil.right) as f32 * 0.5,
            (pencil.top + pencil.bottom) as f32 * 0.5,
            true,
            true,
            false,
            128,
            128,
            None,
        ),
        M3HudAction::ToggleMinimapPen
    );
    assert_eq!(
        layout.hit_test_with_minimap(
            (eraser.left + eraser.right) as f32 * 0.5,
            (eraser.top + eraser.bottom) as f32 * 0.5,
            true,
            true,
            false,
            128,
            128,
            None,
        ),
        M3HudAction::ClearMinimapDrawings
    );

    let full_view = MinimapView::full(layout.minimap, (160, 160));
    let scroll_view =
        MinimapView::compute_explored(&layout, ui, true, (256, 256), (128, 128), (64, 64), (0, 0));
    for (view, cw, ch) in [(full_view, 128u16, 128u16), (scroll_view, 256u16, 256u16)] {
        let cx = (view.rect.left + view.rect.right) as f32 * 0.5;
        let cy = (view.rect.top + view.rect.bottom) as f32 * 0.5;
        let (cell_x, cell_y) = view.px_to_cell(cx, cy, cw, ch).expect("center cell");
        let (px, py) = view.cell_to_px(cell_x, cell_y, cw, ch);
        assert!((px as f32 - cx).abs() <= 2.0);
        assert!((py as f32 - cy).abs() <= 2.0);
    }

    let mut state = M3HudState::default();
    state.begin_minimap_stroke(20.0, 30.0);
    state.extend_minimap_stroke(20.01, 30.01);
    assert_eq!(state.minimap_strokes[0].len(), 1);
    state.extend_minimap_stroke(25.0, 35.0);
    assert_eq!(state.minimap_strokes[0].len(), 2);

    for i in 0..(MAX_MINIMAP_STROKE_POINTS + 50) {
        state.extend_minimap_stroke(30.0 + i as f32, 40.0);
    }
    let total_pts: usize = state.minimap_strokes.iter().map(Vec::len).sum();
    assert_eq!(total_pts, MAX_MINIMAP_STROKE_POINTS);

    state.clear_minimap_strokes();
    assert!(state.minimap_strokes.is_empty());
}

#[test]
fn dirty_keys_borrowed_matches_without_allocating() {
    let summary = M3SelectedUnitSummary {
        heading: "Warrior".to_owned(),
        details: "Veteran".to_owned(),
        description: Some("Frontline infantry".to_owned()),
        total_kills: 3,
        experience: 3,
        levels_survived: 1,
        is_veteran: true,
        portrait_tag: Some(FourCC(*b"upic")),
        single_selection: true,
        ammo_icon: None,
    };
    let titles = vec!["Mission One".to_owned()];
    let top = TopBarKey {
        width: 640,
        title_lines: titles.clone(),
        selected_summary: Some(summary.clone()),
        pause_hovered: false,
        pause_pressed: false,
        hints_hovered: true,
        hints_pressed: false,
        history_hovered: false,
        history_pressed: false,
        paused: false,
        hints_open: false,
        dialogue_history_open: false,
        inventory_open: false,
        carried_artifact_text: None,
    };
    assert!(top.matches(
        640,
        &titles,
        Some(&summary),
        false,
        false,
        true,
        false,
        false,
        false,
        false,
        false,
        false,
        false,
        None,
    ));
    assert!(!top.matches(
        641,
        &titles,
        Some(&summary),
        false,
        false,
        true,
        false,
        false,
        false,
        false,
        false,
        false,
        false,
        None,
    ));
    assert!(!top.matches(
        640, &titles, None, false, false, true, false, false, false, false, false, false, false,
        None,
    ));
    assert!(!top.matches(
        640,
        &["Other".to_owned()],
        Some(&summary),
        false,
        false,
        true,
        false,
        false,
        false,
        false,
        false,
        false,
        false,
        None,
    ));
    assert!(!top.matches(
        640,
        &titles,
        Some(&summary),
        false,
        false,
        true,
        false,
        false,
        false,
        false,
        false,
        false,
        true,
        None,
    ));
    assert!(!top.matches(
        640,
        &titles,
        Some(&summary),
        false,
        false,
        true,
        false,
        false,
        false,
        false,
        false,
        false,
        false,
        Some("Artifact: Tain"),
    ));
    assert!(!top.matches(
        640,
        &titles,
        Some(&summary),
        false,
        false,
        true,
        false,
        false,
        false,
        false,
        false,
        true,
        false,
        None,
    ));

    let status = StatusBarKey {
        mission_title: "Mission One".to_owned(),
        team_name: "Light".to_owned(),
        team_vitality_pct: 85,
    };
    assert!(status.matches("Mission One", "Light", 85));
    assert!(!status.matches("Mission Two", "Light", 85));
    assert!(!status.matches("Mission One", "Dark", 85));
    assert!(!status.matches("Mission One", "Light", 84));

    let sub = SubtitleKey {
        width: 400,
        height: 48,
        text: "Forward!".to_owned(),
    };
    assert!(sub.matches(400, 48, "Forward!"));
    assert!(!sub.matches(401, 48, "Forward!"));
    assert!(!sub.matches(400, 49, "Forward!"));
    assert!(!sub.matches(400, 48, "Retreat!"));
}

#[test]
fn rasterize_minimap_line_and_rect_clip_and_draw_1px_and_2px() {
    let w = 16i32;
    let h = 16i32;
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    let clip = Rect::new(10, 10, 10 + h, 10 + w);
    let drew = rasterize_minimap_line(
        &mut rgba,
        w,
        h,
        (10, 10),
        (12, 12),
        (20, 12),
        [255, 255, 255],
        230,
        clip,
        1,
    );
    assert!(drew);
    let lit_1px = rgba.as_chunks::<4>().0.iter().filter(|p| p[3] > 0).count();
    assert_eq!(lit_1px, 9);

    rgba.fill(0);
    let drew2 = rasterize_minimap_line(
        &mut rgba,
        w,
        h,
        (10, 10),
        (12, 14),
        (16, 14),
        [245, 32, 32],
        235,
        clip,
        2,
    );
    assert!(drew2);
    let lit_2px = rgba.as_chunks::<4>().0.iter().filter(|p| p[3] > 0).count();
    assert_eq!(lit_2px, 12);
}

#[test]
fn load_overhead_map_rgba_rejects_truncated_fallback_landscape() {
    let short = [0u8; 16];
    assert!(resample_fallback_overhead_rgba(256, 256, &short).is_none());
    assert!(resample_fallback_overhead_rgba(u32::MAX, u32::MAX, &short).is_none());
    assert!(resample_fallback_overhead_rgba(0, 256, &short).is_none());
}

#[test]
fn popup_tracker_holds_fades_and_expires() {
    let mut tracker = M3PopupTracker::default();
    assert_eq!(tracker.current(0), None);
    tracker.push(
        100,
        "Game Speed",
        Some("Double".to_owned()),
        M3_POPUP_SPEED_HOLD_TICKS,
    );
    let held = tracker.current(100).expect("active at start");
    assert_eq!(held.title, "Game Speed");
    assert_eq!(held.value.as_deref(), Some("Double"));
    assert_eq!(held.text_alpha, 255);
    assert_eq!(held.band_alpha, 127);

    let end_hold = tracker
        .current(100 + M3_POPUP_SPEED_HOLD_TICKS)
        .expect("still held at hold boundary");
    assert_eq!(end_hold.text_alpha, 255);
    assert_eq!(end_hold.band_alpha, 127);

    let mut prev_text = end_hold.text_alpha;
    let mut prev_band = end_hold.band_alpha;
    for step in 1..M3_POPUP_FADE_TICKS {
        let fading = tracker
            .current(100 + M3_POPUP_SPEED_HOLD_TICKS + step)
            .expect("visible during fade");
        assert!(fading.text_alpha < prev_text);
        assert!(fading.band_alpha < prev_band);
        prev_text = fading.text_alpha;
        prev_band = fading.band_alpha;
    }
    assert_eq!(
        tracker.current(100 + M3_POPUP_SPEED_HOLD_TICKS + M3_POPUP_FADE_TICKS),
        None
    );

    tracker.push(200, "", None, M3_POPUP_SPEED_HOLD_TICKS);
    assert_eq!(tracker.current(200), None);
    tracker.push(200, "GAME PAUSED", None, M3_POPUP_ACTION_HOLD_TICKS);
    assert!(tracker.current(200).is_some());
    tracker.clear();
    assert_eq!(tracker.current(200), None);
}

#[test]
fn top_bar_experience_icons_match_thresholds_order_and_veteran_cap() {
    assert_eq!(top_bar_experience_icon_sequences(0, 0), Vec::<i32>::new());
    assert_eq!(
        top_bar_experience_icon_sequences(1, 0),
        vec![SEQ_ICON_SWORD1]
    );
    assert_eq!(
        top_bar_experience_icon_sequences(4, 0),
        vec![
            SEQ_ICON_SWORD1,
            SEQ_ICON_SWORD1,
            SEQ_ICON_SWORD1,
            SEQ_ICON_SWORD1,
        ]
    );
    assert_eq!(
        top_bar_experience_icon_sequences(5, 0),
        vec![SEQ_ICON_SHIELD1]
    );
    assert_eq!(
        top_bar_experience_icon_sequences(6, 0),
        vec![SEQ_ICON_SHIELD1, SEQ_ICON_SWORD1]
    );
    assert_eq!(
        top_bar_experience_icon_sequences(25, 0),
        vec![SEQ_ICON_CROWN]
    );
    assert_eq!(
        top_bar_experience_icon_sequences(100, 0),
        vec![SEQ_ICON_COMET]
    );
    assert_eq!(
        top_bar_experience_icon_sequences(0, 1),
        vec![SEQ_ICON_VETERAN]
    );
    assert_eq!(
        top_bar_experience_icon_sequences(0, 5),
        vec![SEQ_ICON_VETERAN]
    );
    assert_eq!(
        top_bar_experience_icon_sequences(131, 3),
        vec![
            SEQ_ICON_VETERAN,
            SEQ_ICON_COMET,
            SEQ_ICON_CROWN,
            SEQ_ICON_SHIELD1,
            SEQ_ICON_SWORD1,
        ]
    );
    assert_eq!(
        top_bar_experience_icon_sequences(127, 7),
        vec![
            SEQ_ICON_VETERAN,
            SEQ_ICON_COMET,
            SEQ_ICON_CROWN,
            SEQ_ICON_SWORD1,
            SEQ_ICON_SWORD1,
        ]
    );
    let capped = top_bar_experience_icon_sequences(99, 2);
    assert_eq!(capped.len(), MAX_TOP_BAR_ICONS);
    assert_eq!(
        capped,
        vec![
            SEQ_ICON_VETERAN,
            SEQ_ICON_CROWN,
            SEQ_ICON_CROWN,
            SEQ_ICON_CROWN,
            SEQ_ICON_SHIELD1,
            SEQ_ICON_SHIELD1,
            SEQ_ICON_SHIELD1,
            SEQ_ICON_SHIELD1,
            SEQ_ICON_SWORD1,
            SEQ_ICON_SWORD1,
            SEQ_ICON_SWORD1,
            SEQ_ICON_SWORD1,
        ]
    );
}

#[test]
fn veteran_status_requires_levels_survived_not_kill_count() {
    let fresh_five = format_selected_unit_summary(&[M3SelectedUnitInfo {
        singular_name: "Berserk",
        plural_name: "Berserks",
        individual_name: Some("Bryn"),
        flavor: None,
        portrait_tag: None,
        ammo_icon_tag: None,
        ammo_remaining: 0,
        is_local_team: true,
        vitality: 100,
        max_vitality: 100,
        kills: 5,
        experience: 5,
        levels_survived: 0,
    }])
    .expect("fresh summary");
    assert!(!fresh_five.is_veteran);
    assert_eq!(fresh_five.experience, 5);
    assert_eq!(fresh_five.levels_survived, 0);

    let vet_zero = format_selected_unit_summary(&[M3SelectedUnitInfo {
        singular_name: "Heron Guard",
        plural_name: "Heron Guards",
        individual_name: Some("Alden"),
        flavor: None,
        portrait_tag: None,
        ammo_icon_tag: None,
        ammo_remaining: 0,
        is_local_team: true,
        vitality: 100,
        max_vitality: 100,
        kills: 0,
        experience: 0,
        levels_survived: 1,
    }])
    .expect("vet summary");
    assert!(vet_zero.is_veteran);
    assert_eq!(vet_zero.experience, 0);
    assert_eq!(vet_zero.levels_survived, 1);

    let carried_vet = format_selected_unit_summary(&[M3SelectedUnitInfo {
        singular_name: "Dwarf",
        plural_name: "Dwarves",
        individual_name: Some("Bram"),
        flavor: None,
        portrait_tag: None,
        ammo_icon_tag: None,
        ammo_remaining: 0,
        is_local_team: true,
        vitality: 100,
        max_vitality: 100,
        kills: 0,
        experience: 15,
        levels_survived: 2,
    }])
    .expect("carried vet summary");
    assert!(carried_vet.is_veteran);
    assert_eq!(carried_vet.total_kills, 0);
    assert_eq!(carried_vet.experience, 15);
    assert_eq!(carried_vet.levels_survived, 2);
}

#[test]
fn subtitle_tracker_accumulates_deduplicated_bounded_dialogue_history() {
    let mut tracker = M3SubtitleTracker::default();
    assert!(tracker.history().is_empty());

    tracker.push(10, "The devils! They are coming!");
    tracker.push(15, "   ");
    tracker.push(20, "The devils! They are coming!");
    tracker.push(40, "Anyone who can hold a sword, gather to the Shrine!");
    tracker.push(
        80,
        "The time for running is over. We must make our stand here.",
    );
    tracker.push(120, "The devils! They are coming!");

    assert_eq!(
        tracker.history(),
        &[
            "The devils! They are coming!".to_owned(),
            "Anyone who can hold a sword, gather to the Shrine!".to_owned(),
            "The time for running is over. We must make our stand here.".to_owned(),
            "The devils! They are coming!".to_owned(),
        ]
    );

    let mut capped = M3SubtitleTracker::default();
    for i in 0..(M3_DIALOGUE_HISTORY_MAX + 25) {
        capped.push(i as u32, format!("Line {i}"));
    }
    assert_eq!(capped.history().len(), M3_DIALOGUE_HISTORY_MAX);
    assert_eq!(
        capped.history().first().map(String::as_str),
        Some("Line 25")
    );
    assert_eq!(
        capped.history().last().map(String::as_str),
        Some("Line 224")
    );
}

#[test]
fn dialogue_history_hit_test_toggles_scrolls_and_consumes_panel_clicks() {
    let defs = M3HudDialogDefs::default();
    for &(w, h) in &[(640u32, 480u32), (1024, 768), (1280, 720), (1920, 1080)] {
        let layout = M3HudLayout::compute((w, h), &defs, 1.0);
        let tx =
            (layout.history_toggle_button.left + layout.history_toggle_button.right) as f32 * 0.5;
        let ty =
            (layout.history_toggle_button.top + layout.history_toggle_button.bottom) as f32 * 0.5;
        assert_eq!(
            layout.hit_test_with_history(tx, ty, true, false, false, 128, 128),
            M3HudAction::ToggleDialogueHistory,
            "{w}x{h}: clicking top bar up-arrow must toggle dialogue history"
        );

        let panel = layout.dialogue_history_panel_rect(false, true);
        assert!(panel.top >= layout.unit_set_bar.bottom);
        assert!(panel.bottom <= layout.subtitle_bar.top);
        assert!(panel.right <= layout.minimap.left);

        let panel_with_sb = layout.dialogue_history_panel_rect(true, true);
        assert!(
            panel_with_sb.top >= layout.status_bar.bottom,
            "{w}x{h}: panel must clear status bar when status bar is visible"
        );

        let px = (panel.left + panel.right) as f32 * 0.5;
        let py = (panel.top + panel.bottom) as f32 * 0.5;
        assert_eq!(
            layout.hit_test_with_history(px, py, true, false, false, 128, 128),
            M3HudAction::None,
            "{w}x{h}: clicks in panel area pass through when collapsed"
        );
        assert_eq!(
            layout.hit_test_with_history(px, py, true, false, true, 128, 128),
            M3HudAction::Consumed,
            "{w}x{h}: clicks inside open panel must be consumed"
        );

        let (up_btn, down_btn) = M3HudLayout::dialogue_history_scroll_buttons(panel, layout.scale);
        let ux = (up_btn.left + up_btn.right) as f32 * 0.5;
        let uy = (up_btn.top + up_btn.bottom) as f32 * 0.5;
        let dx = (down_btn.left + down_btn.right) as f32 * 0.5;
        let dy = (down_btn.top + down_btn.bottom) as f32 * 0.5;
        assert_eq!(
            layout.hit_test_with_history(ux, uy, true, false, true, 128, 128),
            M3HudAction::ScrollDialogueHistory(1)
        );
        assert_eq!(
            layout.hit_test_with_history(dx, dy, true, false, true, 128, 128),
            M3HudAction::ScrollDialogueHistory(-1)
        );
    }
}

#[test]
fn scaled_hud_layer_cache_reuses_unchanged_layer_and_isolates_cursor_and_units_rev() {
    let Ok((device, queue)) = pollster::block_on(crate::headless_render::headless_device(
        "M3 Scaled HUD Cache",
    )) else {
        return;
    };
    let cell_count = 32 * 32;
    let cell_bytes = cell_count * 32;
    let mut raw = vec![0u8; M3MeshTag::HEADER_SIZE + cell_bytes];
    raw[0x08..0x0a].copy_from_slice(&1u16.to_be_bytes());
    raw[0x0a..0x0c].copy_from_slice(&1u16.to_be_bytes());
    raw[0x18..0x1c].copy_from_slice(&(M3MeshTag::HEADER_SIZE as u32).to_be_bytes());
    raw[0x1c..0x20].copy_from_slice(&(cell_bytes as u32).to_be_bytes());
    let mesh = M3MeshTag::from_bytes(&raw).expect("synthetic M3 mesh");
    let archive = TagArchive::from_tfl_tags("test", Vec::new());

    let format = wgpu::TextureFormat::Rgba8Unorm;
    let mut hud = M3HudGpu::new(&device, &queue, &archive, &mesh, None, format);
    let cursor_rgba = vec![255u8; 4 * 4 * 4];
    let cursor_img = hud
        .overlay
        .create_image(&device, &queue, 4, 4, &cursor_rgba);
    hud.cursors[M3CursorKind::Default.slot()] = Some((cursor_img, (0, 0)));

    let (w, h) = (1280u32, 960u32);
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("M3 Scaled HUD Cache Target"),
        size: wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = target.create_view(&wgpu::TextureViewDescriptor::default());
    let mut camera = Camera::new([0.0, 0.0, 0.0], 20.0, 0.0, 0.5);
    let ui = UiScale::new(crate::ui_scale::UiScaleMode::Lines768, w, h);
    assert!(ui.is_scaled());

    let mut state = M3HudState {
        overhead_map_visible: true,
        units: vec![M3HudUnit {
            world_pos: [0.0, 0.0, 0.0],
            cell_pos: (16.0, 16.0),
            team: 0,
            controllable: true,
            is_ambient: false,
            submerged: false,
            selected: false,
            hovered: false,
            health_fraction: 1.0,
            radius_cells: 0.5,
            mons_tag: FourCC(*b"warr"),
        }],
        units_rev: 1,
        ..M3HudState::default()
    };

    let render_once = |hud: &mut M3HudGpu, state: &M3HudState, cam: &Camera| {
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("M3 Scaled HUD Cache Pass"),
        });
        hud.render(&device, &queue, &mut encoder, &view, ui, None, cam, state);
        queue.submit(std::iter::once(encoder.finish()));
    };

    render_once(&mut hud, &state, &camera);
    assert_eq!(hud.scaled_layer_encodes, 1);
    assert_eq!(hud.visibility_sync_scans, 1);
    assert_eq!(hud.minimap_dot_scans, 1);
    assert_eq!(hud.minimap_overlay_uploads, 1);

    for _ in 0..4 {
        render_once(&mut hud, &state, &camera);
    }
    assert_eq!(hud.scaled_layer_encodes, 1);
    assert_eq!(hud.visibility_sync_scans, 1);
    assert_eq!(hud.minimap_dot_scans, 1);
    assert_eq!(hud.minimap_overlay_uploads, 1);

    state.cursor = Some(M3HudCursor {
        pos: (200.0, 200.0),
        kind: M3CursorKind::Default,
    });
    render_once(&mut hud, &state, &camera);
    assert_eq!(hud.scaled_layer_encodes, 1);
    assert_eq!(hud.cursor_layer_encodes, 1);

    render_once(&mut hud, &state, &camera);
    assert_eq!(hud.scaled_layer_encodes, 1);
    assert_eq!(hud.cursor_layer_encodes, 1);

    state.cursor = Some(M3HudCursor {
        pos: (320.0, 240.0),
        kind: M3CursorKind::Default,
    });
    render_once(&mut hud, &state, &camera);
    assert_eq!(hud.scaled_layer_encodes, 1);
    assert_eq!(hud.cursor_layer_encodes, 2);

    state.paused = true;
    render_once(&mut hud, &state, &camera);
    assert_eq!(hud.scaled_layer_encodes, 2);

    render_once(&mut hud, &state, &camera);
    assert_eq!(hud.scaled_layer_encodes, 2);

    camera.target[0] += 4.0;
    render_once(&mut hud, &state, &camera);
    assert_eq!(hud.minimap_overlay_uploads, 2);
    assert_eq!(hud.minimap_dot_scans, 1);
    assert_eq!(hud.scaled_layer_encodes, 3);

    state.units[0].selected = true;
    state.units_rev = 2;
    render_once(&mut hud, &state, &camera);
    assert_eq!(hud.visibility_sync_scans, 2);
    assert_eq!(hud.minimap_dot_scans, 2);
    assert_eq!(hud.minimap_overlay_uploads, 3);
    assert_eq!(hud.scaled_layer_encodes, 4);
}
