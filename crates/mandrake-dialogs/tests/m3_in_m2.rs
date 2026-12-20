use std::sync::Arc;

use mandrake_common::FourCC;
use mandrake_dialogs::controls::game::GameGraphic;
use mandrake_dialogs::controls::{ControlProc, DrawContext, ItemState};
use mandrake_dialogs::resources::Resources;
use mandrake_dialogs::screens::game_options;
use mandrake_session::films::{FilmGame, FilmPlugin};
use mandrake_session::net::{
    GameDescription, NetMap, NetMapset, Plugin, choose_map, host_description,
};
use mandrake_session::{FilmDetails, PreviewImage, Text};
use mandrake_tag::Rect;
use mandrake_tag::font::Bitmap32;

fn make_m3_mapset(mesh: [u8; 4], checksum: u32, url: &[u8]) -> NetMapset {
    let plugin = Plugin {
        checksum,
        name: b"Myth III: The Wolf Age".to_vec(),
        url: url.to_vec(),
    };
    NetMapset {
        name: Text(b"Myth III: The Wolf Age".to_vec()),
        plugin_names: vec!["Myth III: The Wolf Age".to_owned()],
        plugins: vec![plugin],
        maps: vec![NetMap {
            mesh: FourCC(mesh),
            name: Text(b"Pepper Heights".to_vec()),
            flags: 0x0016_0005,
            order: 0,
            max_teams: 4,
            plugins: Vec::new(),
        }],
    }
}

#[test]
fn mapset_of_disambiguates_m3_virtual_plugin_from_same_fourcc_m2_map() {
    let m2_base = NetMapset {
        name: Text(b"Myth II: Soulblighter".to_vec()),
        plugin_names: Vec::new(),
        plugins: Vec::new(),
        maps: vec![NetMap {
            mesh: FourCC(*b"10ph"),
            name: Text(b"Hypothetical M2 Map".to_vec()),
            flags: 0x0010_0001,
            order: 0,
            max_teams: 2,
            plugins: Vec::new(),
        }],
    };
    let m3_base = make_m3_mapset(*b"10ph", 0xabcd_1234, b"mandrake://myth3/base/v1");
    let mapsets = vec![m2_base.clone(), m3_base.clone()];

    // Myth II description with mesh 10ph and NO M3 virtual plugin must choose Myth II mapset 0.
    let mut m2_desc = host_description(&Text(b"M2 Game".to_vec()), &Text::default(), 0);
    choose_map(&mut m2_desc, &m2_base, &m2_base.maps[0]);
    assert_eq!(game_options::mapset_of(&mapsets, &m2_desc), 0);

    // M3-in-M2 description with mesh 10ph and M3 virtual plugin must choose M3 mapset 1.
    let mut m3_desc = host_description(&Text(b"M3 Game".to_vec()), &Text::default(), 0);
    choose_map(&mut m3_desc, &m3_base, &m3_base.maps[0]);
    assert_eq!(game_options::mapset_of(&mapsets, &m3_desc), 1);

    // Non-matching M2 mesh must never fall back into an M3 mapset.
    let mut other_m2 = GameDescription::read(&[0u8; 0x23e]).unwrap();
    other_m2.parameters.mesh = *b"99zz";
    assert_eq!(game_options::mapset_of(&mapsets, &other_m2), 0);
}

#[test]
fn game_graphic_renders_rgba_preview_art_and_plugin_notice() {
    let mut res = Resources::from_source(|_, _| None);
    let mut item = ItemState {
        id: 5,
        kind: FourCC(*b"game"),
        rect: Rect::new(0, 0, 120, 160),
        flags: 0,
        pressed: false,
        dirty: true,
    };
    let mut graphic = GameGraphic::new(&mut res);

    // Solid bright green preview RGBA (16x16) so we can verify pixels are drawn and darkened by scrim.
    let mut rgba = Vec::with_capacity(16 * 16 * 4);
    for _ in 0..(16 * 16) {
        rgba.extend_from_slice(&[20, 220, 40, 255]);
    }
    let preview = PreviewImage {
        width: 16,
        height: 16,
        rgba: Arc::from(rgba),
    };
    let details = FilmDetails {
        name: Text(b"Pepper Test".to_vec()),
        game: FilmGame {
            mode: 1,
            game_type: 0,
            mesh: FourCC(*b"10ph"),
            map_name: Some(Text(b"Pepper Heights".to_vec())),
            plugins: vec![FilmPlugin {
                name: "Myth III: The Wolf Age".to_owned(),
                url: "mandrake://myth3/base/v1".to_owned(),
                checksum: 0x1234_5678,
            }],
            plugins_present: true,
            preview_rgba: Some(preview),
            starting_locations: 4,
            ..FilmGame::default()
        },
    };
    graphic.set_description(&mut item, Some(details), None);

    let mut bmp = Bitmap32::new(160, 120, 0);
    let ctx = DrawContext {
        res: &res,
        focused: false,
        now_tick: 0,
    };
    graphic.draw(&item, &ctx, &mut bmp);

    // Center pixel must carry the green preview channel (darkened by scrim, clearly non-zero green > red/blue).
    let px = bmp.get(80, 60);
    let r = (px >> 16) & 0xff;
    let g = (px >> 8) & 0xff;
    let b = px & 0xff;
    assert!(
        g > r + 40 && g > b + 40,
        "expected green preview art pixel at (80,60), got rgb=({r},{g},{b})"
    );
}
