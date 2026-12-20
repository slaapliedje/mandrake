use std::collections::HashMap;
use std::path::PathBuf;

use mandrake_common::FourCC;
use mandrake_dialogs::m3::metaserver::{
    BUTA, BUTA_TAB, GALI, GALI_LIST, GEID, GEID_CANCEL, GEID_EDIT, GEID_MESSAGE, GEID_OK,
    GEID_TITLE, LOTA, LOTA_TAB, NATA, NATA_TAB, NEMA, NEMA_BUDDY, NEMA_CHAT_EDIT, NEMA_CHAT_LOG,
    NEMA_ENTER_OR_JOIN, NEMA_FIND, NEMA_HOST_GAME, NEMA_LEAVE, NEMA_MUTE, NEMA_SAVE_FILM,
    NEMA_SEND, NEMA_STATS, ORTA, ORTA_TAB, PBLI, PBLI_LIST, PLLI, PLLI_LIST, POLI, POLI_LIST, ROLI,
    ROLI_LIST, ROTA, ROTA_TAB,
};
use mandrake_dialogs::m3::modals::{YESN, YESN_CANCEL, YESN_MESSAGE, YESN_OK, YESN_TITLE};
use mandrake_dialogs::m3::net::{
    GAME, GAME_ACCOUNT_EDIT, GAME_ACCOUNT_LABEL, GAME_INSTRUCTIONS, GAME_LOGIN, GAME_PASSWORD_EDIT,
    GAME_PASSWORD_LABEL, GAME_REMEMBER_PW, GAME_SERVER_EDIT, GAME_UPDATE_APP, GAME_WELCOME, LANN,
    LANN_DECAL, LANN_DECAL_LABEL, LANN_FLAG, LANN_GAMES_LABEL, LANN_HOST, LANN_IP_EDIT,
    LANN_IP_LABEL, LANN_JOIN, LANN_LAN_LIST, LANN_NICK_EDIT, LANN_NICK_LABEL, LANN_PRIMARY,
    LANN_PRIMARY_LABEL, LANN_SECONDARY, LANN_SECONDARY_LABEL, LANN_TEAM_EDIT, LANN_TEAM_LABEL,
    MUTI, OKDI, OKDI_MESSAGE, OKDI_OK, OKDI_TITLE, PROG, PROG_BAR, PROG_CANCEL, PROG_TEXT, TOBA,
    TOBA_EXIT, TOBA_PLAYMYTH, TOBA_TCPIP,
};
use mandrake_dialogs::m3::{self, DIBA, M3Dialogs};
use mandrake_dialogs::resources::Resources;
use mandrake_dialogs::screens::metaserver::{find_player, player_info};
use mandrake_net::game_description::GameDescription;
use mandrake_net::game_kind::M3_GAMEPLAY_VERSION;
use mandrake_net::metaserver::wire::{PLAYER_FLAG_ADMIN, PlayerInfoReply, RoomInfo};
use mandrake_session::metaserver::{
    ConnectStage, ErrorReturn, FindPlayerModal, GamePasswordPrompt, MetaserverConnecting,
    MetaserverError, MetaserverRoom, MetaserverScreen, PlayerInfoModal, RoomChatKind, RoomChatLine,
    RoomEntry, RoomGame, RoomPlayer, RoomTab, SearchPlayerResult, UrlPromptModal,
};
use mandrake_session::net::{HostOrJoin, NetPlayer, NetScreen};
use mandrake_session::{
    Action, FrameInput, MetaserverAction, MetaserverSettings, Screen, Text, UiEvent, UiKey,
};
use mandrake_tag::dialog::{DIALOG_HEADER_SIZE, DIALOG_ITEM_SIZE};
use mandrake_tag::font::Bitmap32;
use mandrake_tag::{DialogDefinition, DialogItem, Rect};

const CANVAS: (u32, u32) = m3::CANVAS;

fn make_item(kind: &[u8; 4], id: i16, rect: Rect, name: &[u8]) -> DialogItem {
    DialogItem {
        kind: FourCC(*kind),
        field_04: 0,
        id: id as u32,
        fields_08: [0; 4],
        rect,
        name: name.to_vec(),
    }
}

fn encode_dialog(def: &DialogDefinition) -> Vec<u8> {
    let mut out = vec![0u8; DIALOG_HEADER_SIZE + def.items.len() * DIALOG_ITEM_SIZE];
    out[0..2].copy_from_slice(&def.version.to_be_bytes());
    out[2..4].copy_from_slice(&(def.items.len() as i16).to_be_bytes());
    out[4..6].copy_from_slice(&(def.rect.top as i16).to_be_bytes());
    out[6..8].copy_from_slice(&(def.rect.left as i16).to_be_bytes());
    out[8..10].copy_from_slice(&(def.rect.bottom as i16).to_be_bytes());
    out[10..12].copy_from_slice(&(def.rect.right as i16).to_be_bytes());
    for (idx, item) in def.items.iter().enumerate() {
        let o = DIALOG_HEADER_SIZE + idx * DIALOG_ITEM_SIZE;
        out[o..o + 4].copy_from_slice(&item.kind.0);
        out[o + 4..o + 6].copy_from_slice(&item.field_04.to_be_bytes());
        out[o + 6..o + 8].copy_from_slice(&(item.id as u16).to_be_bytes());
        out[o + 16..o + 18].copy_from_slice(&(item.rect.top as i16).to_be_bytes());
        out[o + 18..o + 20].copy_from_slice(&(item.rect.left as i16).to_be_bytes());
        out[o + 20..o + 22].copy_from_slice(&(item.rect.bottom as i16).to_be_bytes());
        out[o + 22..o + 24].copy_from_slice(&(item.rect.right as i16).to_be_bytes());
    }
    for item in &def.items {
        out.extend_from_slice(&item.name);
        out.push(0);
    }
    out
}

fn synthetic_m3_resources() -> Resources {
    let mut tags: HashMap<(FourCC, FourCC), Vec<u8>> = HashMap::new();
    let add_bina = |tags: &mut HashMap<(FourCC, FourCC), Vec<u8>>,
                    id: FourCC,
                    rect: Rect,
                    items: Vec<DialogItem>| {
        let def = DialogDefinition {
            version: 1,
            rect,
            items,
        };
        tags.insert((FourCC(*b"bina"), id), encode_dialog(&def));
    };

    add_bina(&mut tags, DIBA, Rect::new(0, 0, 1200, 1600), vec![]);
    add_bina(&mut tags, MUTI, Rect::new(0, 0, 180, 700), vec![]);
    add_bina(
        &mut tags,
        TOBA,
        Rect::new(7, 703, 177, 1546),
        vec![
            make_item(b"butt", TOBA_EXIT, Rect::new(32, 609, 142, 818), b"EXIT"),
            make_item(b"butt", TOBA_TCPIP, Rect::new(32, 314, 142, 603), b"TCP/IP"),
            make_item(b"butt", TOBA_PLAYMYTH, Rect::new(15, 19, 160, 304), b""),
        ],
    );

    let shared_appearance = || {
        vec![
            make_item(b"bitm", LANN_FLAG, Rect::new(48, 812, 240, 1004), b""),
            make_item(b"colr", LANN_PRIMARY, Rect::new(282, 775, 600, 1115), b""),
            make_item(
                b"colr",
                LANN_SECONDARY,
                Rect::new(282, 1174, 600, 1514),
                b"",
            ),
            make_item(
                b"stat",
                LANN_NICK_LABEL,
                Rect::new(37, 1055, 76, 1564),
                b"Nickname:",
            ),
            make_item(b"edit", LANN_NICK_EDIT, Rect::new(89, 1069, 128, 1510), b""),
            make_item(
                b"stat",
                LANN_TEAM_LABEL,
                Rect::new(158, 1055, 197, 1564),
                b"Team:",
            ),
            make_item(
                b"edit",
                LANN_TEAM_EDIT,
                Rect::new(212, 1069, 251, 1510),
                b"",
            ),
            make_item(
                b"stat",
                LANN_PRIMARY_LABEL,
                Rect::new(294, 866, 333, 1135),
                b"Primary",
            ),
            make_item(
                b"stat",
                LANN_SECONDARY_LABEL,
                Rect::new(294, 1267, 333, 1536),
                b"Secondary",
            ),
            make_item(
                b"stat",
                LANN_DECAL_LABEL,
                Rect::new(613, 777, 652, 1556),
                b"Decal:",
            ),
            make_item(b"logo", LANN_DECAL, Rect::new(665, 780, 929, 1552), b""),
        ]
    };

    let mut game_items = shared_appearance();
    game_items.extend([
        make_item(
            b"stat",
            GAME_WELCOME,
            Rect::new(86, 240, 130, 678),
            b"Welcome To PlayMyth.net",
        ),
        make_item(
            b"stat",
            GAME_INSTRUCTIONS,
            Rect::new(159, 274, 275, 698),
            b"Enter login info",
        ),
        make_item(
            b"stat",
            GAME_ACCOUNT_LABEL,
            Rect::new(293, 274, 335, 698),
            b"Account Name",
        ),
        make_item(
            b"edit",
            GAME_ACCOUNT_EDIT,
            Rect::new(346, 278, 394, 696),
            b"",
        ),
        make_item(
            b"stat",
            GAME_PASSWORD_LABEL,
            Rect::new(451, 274, 493, 698),
            b"Password",
        ),
        make_item(
            b"edit",
            GAME_PASSWORD_EDIT,
            Rect::new(498, 281, 544, 696),
            b"",
        ),
        make_item(
            b"chek",
            GAME_REMEMBER_PW,
            Rect::new(591, 274, 647, 696),
            b"Remember Password",
        ),
        make_item(
            b"chek",
            GAME_UPDATE_APP,
            Rect::new(665, 274, 721, 696),
            b"Update PlayMyth Appearance",
        ),
        make_item(b"butt", GAME_LOGIN, Rect::new(827, 330, 914, 634), b"Login"),
    ]);
    add_bina(&mut tags, GAME, Rect::new(186, 0, 1165, 1600), game_items);

    let mut lann_items = shared_appearance();
    lann_items.extend([
        make_item(
            b"stat",
            LANN_GAMES_LABEL,
            Rect::new(93, 38, 132, 717),
            b"Games:",
        ),
        make_item(b"gaml", LANN_LAN_LIST, Rect::new(155, 42, 401, 720), b""),
        make_item(b"butt", LANN_HOST, Rect::new(450, 35, 529, 393), b"Host"),
        make_item(b"butt", LANN_JOIN, Rect::new(450, 425, 529, 728), b"Join"),
        make_item(b"stat", LANN_IP_LABEL, Rect::new(540, 35, 579, 266), b"IP"),
        make_item(b"edit", LANN_IP_EDIT, Rect::new(540, 278, 579, 720), b""),
    ]);
    add_bina(&mut tags, LANN, Rect::new(186, 0, 1165, 1600), lann_items);

    add_bina(
        &mut tags,
        NEMA,
        Rect::new(0, 0, 1200, 1600),
        vec![
            make_item(b"butt", NEMA_SEND, Rect::new(712, 72, 740, 228), b""),
            make_item(b"chat", NEMA_CHAT_LOG, Rect::new(756, 34, 1106, 1562), b""),
            make_item(
                b"edit",
                NEMA_CHAT_EDIT,
                Rect::new(1130, 35, 1171, 1389),
                b"",
            ),
            make_item(
                b"butt",
                NEMA_LEAVE,
                Rect::new(1127, 1424, 1171, 1587),
                b"Leave",
            ),
            make_item(b"butt", NEMA_MUTE, Rect::new(668, 23, 713, 139), b"Mute"),
            make_item(b"butt", NEMA_STATS, Rect::new(668, 176, 713, 292), b"Stats"),
            make_item(b"butt", NEMA_FIND, Rect::new(668, 323, 713, 439), b"Find"),
            make_item(b"butt", NEMA_BUDDY, Rect::new(668, 474, 713, 590), b"Buddy"),
            make_item(
                b"butt",
                NEMA_HOST_GAME,
                Rect::new(666, 1242, 710, 1405),
                b"Host Game",
            ),
            make_item(
                b"butt",
                NEMA_ENTER_OR_JOIN,
                Rect::new(666, 1418, 710, 1581),
                b"Enter Room",
            ),
            make_item(
                b"butt",
                NEMA_SAVE_FILM,
                Rect::new(666, 679, 710, 842),
                b"Save Film",
            ),
        ],
    );
    add_bina(
        &mut tags,
        ROTA,
        Rect::new(17, 46, 71, 242),
        vec![make_item(
            b"butt",
            ROTA_TAB,
            Rect::new(0, 0, 54, 196),
            b"Room",
        )],
    );
    add_bina(
        &mut tags,
        BUTA,
        Rect::new(12, 210, 66, 406),
        vec![make_item(
            b"butt",
            BUTA_TAB,
            Rect::new(0, 0, 54, 196),
            b"Buddy",
        )],
    );
    add_bina(
        &mut tags,
        ORTA,
        Rect::new(12, 378, 66, 574),
        vec![make_item(
            b"butt",
            ORTA_TAB,
            Rect::new(0, 0, 54, 196),
            b"Order",
        )],
    );
    add_bina(
        &mut tags,
        LOTA,
        Rect::new(12, 653, 66, 849),
        vec![make_item(
            b"butt",
            LOTA_TAB,
            Rect::new(0, 0, 54, 196),
            b"World",
        )],
    );
    add_bina(
        &mut tags,
        NATA,
        Rect::new(12, 812, 66, 1206),
        vec![make_item(
            b"butt",
            NATA_TAB,
            Rect::new(0, 0, 54, 394),
            b"Name",
        )],
    );
    add_bina(
        &mut tags,
        PLLI,
        Rect::new(81, 35, 651, 577),
        vec![make_item(
            b"plli",
            PLLI_LIST,
            Rect::new(40, 0, 570, 542),
            b"",
        )],
    );
    add_bina(
        &mut tags,
        PBLI,
        Rect::new(81, 35, 651, 577),
        vec![make_item(
            b"pbli",
            PBLI_LIST,
            Rect::new(40, 0, 570, 542),
            b"",
        )],
    );
    add_bina(
        &mut tags,
        POLI,
        Rect::new(81, 35, 651, 577),
        vec![make_item(
            b"poli",
            POLI_LIST,
            Rect::new(40, 0, 570, 542),
            b"",
        )],
    );
    add_bina(
        &mut tags,
        ROLI,
        Rect::new(81, 641, 651, 1562),
        vec![make_item(
            b"roli",
            ROLI_LIST,
            Rect::new(0, 0, 570, 921),
            b"",
        )],
    );
    add_bina(
        &mut tags,
        GALI,
        Rect::new(81, 641, 651, 1562),
        vec![make_item(
            b"gaml",
            GALI_LIST,
            Rect::new(0, 0, 570, 921),
            b"",
        )],
    );
    add_bina(
        &mut tags,
        PROG,
        Rect::new(0, 0, 422, 925),
        vec![
            make_item(
                b"butt",
                PROG_CANCEL,
                Rect::new(313, 351, 377, 561),
                b"Cancel",
            ),
            make_item(b"stat", PROG_TEXT, Rect::new(51, 52, 122, 876), b""),
            make_item(b"prog", PROG_BAR, Rect::new(184, 52, 284, 876), b""),
        ],
    );
    add_bina(
        &mut tags,
        OKDI,
        Rect::new(0, 0, 422, 925),
        vec![
            make_item(b"butt", OKDI_OK, Rect::new(314, 350, 378, 560), b"OK"),
            make_item(b"stat", OKDI_TITLE, Rect::new(51, 52, 92, 876), b""),
            make_item(b"stat", OKDI_MESSAGE, Rect::new(120, 47, 310, 886), b""),
        ],
    );
    add_bina(
        &mut tags,
        YESN,
        Rect::new(0, 0, 422, 925),
        vec![
            make_item(
                b"butt",
                YESN_CANCEL,
                Rect::new(319, 193, 377, 398),
                b"Cancel",
            ),
            make_item(b"butt", YESN_OK, Rect::new(319, 506, 377, 717), b"OK"),
            make_item(b"stat", YESN_TITLE, Rect::new(51, 52, 92, 876), b""),
            make_item(b"stat", YESN_MESSAGE, Rect::new(120, 47, 310, 886), b""),
        ],
    );
    add_bina(
        &mut tags,
        GEID,
        Rect::new(0, 0, 422, 925),
        vec![
            make_item(
                b"butt",
                GEID_CANCEL,
                Rect::new(318, 194, 376, 399),
                b"Cancel",
            ),
            make_item(b"butt", GEID_OK, Rect::new(318, 507, 376, 718), b"OK"),
            make_item(b"stat", GEID_TITLE, Rect::new(51, 52, 92, 876), b""),
            make_item(b"stat", GEID_MESSAGE, Rect::new(120, 47, 216, 886), b""),
            make_item(b"edit", GEID_EDIT, Rect::new(240, 198, 296, 716), b""),
        ],
    );
    add_bina(
        &mut tags,
        find_player::FIPL,
        Rect::new(134, 68, 354, 508),
        vec![
            make_item(
                b"butt",
                find_player::GO_TO_PLAYER,
                Rect::new(142, 125, 164, 214),
                b"Go To Player",
            ),
            make_item(
                b"butt",
                find_player::CANCEL,
                Rect::new(184, 353, 206, 413),
                b"Cancel",
            ),
            make_item(
                b"slst",
                find_player::RESULTS,
                Rect::new(52, 228, 165, 413),
                b"",
            ),
            make_item(
                b"stat",
                find_player::NAME_LABEL,
                Rect::new(54, 25, 72, 73),
                b"Name:",
            ),
            make_item(
                b"edit",
                find_player::QUERY_EDIT,
                Rect::new(54, 79, 70, 209),
                b"",
            ),
            make_item(
                b"butt",
                find_player::FIND_PLAYER,
                Rect::new(142, 27, 164, 116),
                b"Find Player",
            ),
            make_item(
                b"stat",
                find_player::INSTRUCTIONS,
                Rect::new(78, 25, 142, 216),
                b"Enter name",
            ),
        ],
    );
    add_bina(
        &mut tags,
        player_info::STAT,
        Rect::new(40, 10, 448, 570),
        vec![
            make_item(
                b"butt",
                player_info::OK,
                Rect::new(372, 476, 394, 536),
                b"OK",
            ),
            make_item(
                b"butt",
                player_info::CANCEL,
                Rect::new(372, 404, 394, 464),
                b"Cancel",
            ),
            make_item(
                b"stat",
                player_info::NAME,
                Rect::new(55, 26, 71, 200),
                b"Name:",
            ),
            make_item(
                b"stat",
                player_info::LOGIN,
                Rect::new(75, 26, 91, 200),
                b"Login:",
            ),
            make_item(
                b"stat",
                player_info::ORDER,
                Rect::new(95, 26, 129, 200),
                b"Order:",
            ),
            make_item(
                b"stat",
                player_info::CITY_LABEL,
                Rect::new(152, 36, 168, 80),
                b"City:",
            ),
            make_item(
                b"edit",
                player_info::CITY,
                Rect::new(153, 84, 169, 235),
                b"",
            ),
            make_item(
                b"stat",
                player_info::STATE_LABEL,
                Rect::new(178, 36, 194, 80),
                b"State:",
            ),
            make_item(
                b"edit",
                player_info::STATE,
                Rect::new(178, 84, 194, 235),
                b"",
            ),
            make_item(
                b"stat",
                player_info::COUNTRY_LABEL,
                Rect::new(203, 26, 219, 80),
                b"Country:",
            ),
            make_item(
                b"edit",
                player_info::COUNTRY,
                Rect::new(203, 84, 219, 235),
                b"",
            ),
            make_item(
                b"stat",
                player_info::QUOTE_LABEL,
                Rect::new(228, 36, 244, 80),
                b"Quote:",
            ),
            make_item(
                b"edit",
                player_info::QUOTE,
                Rect::new(228, 84, 350, 235),
                b"",
            ),
            make_item(
                b"chek",
                player_info::ORDER_SCORES,
                Rect::new(51, 279, 70, 433),
                b"Show Order Scores",
            ),
            make_item(
                b"slst",
                player_info::CATEGORIES,
                Rect::new(75, 284, 145, 488),
                b"",
            ),
            make_item(
                b"stat",
                player_info::RANK,
                Rect::new(156, 283, 173, 389),
                b"Rank:",
            ),
            make_item(
                b"stat",
                player_info::POINTS,
                Rect::new(201, 283, 218, 449),
                b"Points:",
            ),
            make_item(
                b"sacc",
                player_info::POINTS_BAR,
                Rect::new(218, 285, 231, 518),
                b"",
            ),
            make_item(
                b"stat",
                player_info::WINS,
                Rect::new(239, 283, 256, 449),
                b"Wins:",
            ),
            make_item(
                b"sacc",
                player_info::WINS_BAR,
                Rect::new(256, 285, 269, 518),
                b"",
            ),
            make_item(
                b"stat",
                player_info::DMG_INFLICTED,
                Rect::new(277, 283, 294, 449),
                b"Damage Inflicted:",
            ),
            make_item(
                b"sacc",
                player_info::DMG_INFLICTED_BAR,
                Rect::new(294, 285, 307, 518),
                b"",
            ),
            make_item(
                b"stat",
                player_info::DMG_RECEIVED,
                Rect::new(315, 283, 332, 449),
                b"Damage Received:",
            ),
            make_item(
                b"sacc",
                player_info::DMG_RECEIVED_BAR,
                Rect::new(332, 285, 345, 518),
                b"",
            ),
            make_item(
                b"bitm",
                player_info::AVATAR,
                Rect::new(54, 215, 74, 235),
                b"",
            ),
            make_item(
                b"bitm",
                player_info::RANK_BADGE,
                Rect::new(78, 215, 98, 235),
                b"",
            ),
            make_item(
                b"stat",
                player_info::GAMES,
                Rect::new(156, 395, 173, 518),
                b"Games:",
            ),
            make_item(
                b"stat",
                player_info::TOP_RANKED,
                Rect::new(175, 283, 192, 518),
                b"Top Ranked:",
            ),
        ],
    );

    tags.insert(
        (FourCC(*b"stli"), FourCC(*b"innn")),
        b"Body Count\rSteal the Bacon\rLast Man on the Hill\rCapture the Flag\r\0".to_vec(),
    );
    tags.insert(
        (FourCC(*b"stli"), FourCC(*b"inas")),
        b"Total\rBody Count\rCapture the Flag\r\0".to_vec(),
    );

    Resources::from_source(move |group, id| tags.get(&(group, id)).cloned())
}

fn click_at(x: i32, y: i32) -> [UiEvent; 3] {
    [
        UiEvent::PointerMoved { x, y },
        UiEvent::Button {
            left: true,
            pressed: true,
        },
        UiEvent::Button {
            left: true,
            pressed: false,
        },
    ]
}

fn center_of_control(dialogs: &M3Dialogs, dialog_id: FourCC, item_id: i16) -> (i32, i32) {
    let d = dialogs
        .stack()
        .find(dialog_id)
        .unwrap_or_else(|| panic!("dialog {dialog_id} not found"));
    let b = d.bounds();
    let r = d
        .control(item_id)
        .unwrap_or_else(|| panic!("item {item_id} not found in {dialog_id}"))
        .item
        .rect;
    (
        b.left + (r.left + r.right) / 2,
        b.top + (r.top + r.bottom) / 2,
    )
}

fn frame_input<'a>(now_ms: u64, events: &'a [UiEvent], shift_held: bool) -> FrameInput<'a> {
    FrameInput {
        now_ms,
        size: CANVAS,
        events,
        sound_busy: false,
        shift_held,
        ctrl_held: false,
    }
}

fn step_click(
    dialogs: &mut M3Dialogs,
    screen: &Screen<'_>,
    ms: Option<&MetaserverScreen<'_>>,
    x: i32,
    y: i32,
    t: &mut u64,
    shift: bool,
) -> mandrake_dialogs::MetaserverFrameOutput {
    let evs = click_at(x, y);
    *t += 50;
    let mut out = dialogs.frame_with_metaserver(screen, ms, &frame_input(*t, &evs, shift));
    // Advance past click-flash delay so the button press completes.
    *t += 200;
    let out2 = dialogs.frame_with_metaserver(screen, ms, &frame_input(*t, &[], shift));
    out.actions.extend(out2.actions);
    out.metaserver_actions.extend(out2.metaserver_actions);
    out.clicked_urls.extend(out2.clicked_urls);
    out
}

fn sample_room() -> MetaserverRoom {
    let mut desc1 = GameDescription::read(&[0u8; 0x23e]).unwrap();
    desc1.parameters.version = M3_GAMEPLAY_VERSION;
    desc1.parameters.max_players = 8;
    desc1.parameters.time_limit = 15 * 1800;
    desc1.player_count = 3;
    desc1.game_name = b"Wolf Age Brawl".to_vec();
    desc1.map_name = b"Pepper Heights".to_vec();

    let mut desc2 = GameDescription::read(&[0u8; 0x23e]).unwrap();
    desc2.parameters.version = M3_GAMEPLAY_VERSION;
    desc2.parameters.max_players = 6;
    desc2.parameters.time_limit = 20 * 1800;
    desc2.player_count = 4;
    desc2.game_name = b"Locked CTF Match".to_vec();
    desc2.map_name = b"Pepper Heights".to_vec();

    let mut room = MetaserverRoom {
        connected: true,
        user_id: 101,
        order_id: 7,
        is_guest: false,
        active_room_id: Some(0),
        pending_room_id: None,
        max_players_per_room: 50,
        rooms: vec![
            RoomEntry {
                info: RoomInfo {
                    room_id: 0,
                    player_count: 4,
                    host_ip: 0,
                    port: 6322,
                    game_count: 2,
                    room_type: 0,
                    room_flags: 0,
                    unused: [0; 4],
                },
                name: Text(b"Ash".to_vec()),
                is_ranked: false,
                is_tournament: false,
                supports_film_stream: false,
                is_full: false,
                is_locked: false,
            },
            RoomEntry {
                info: RoomInfo {
                    room_id: 1,
                    player_count: 12,
                    host_ip: 0,
                    port: 6323,
                    game_count: 3,
                    room_type: 1,
                    room_flags: 0,
                    unused: [0; 4],
                },
                name: Text(b"Bagrada".to_vec()),
                is_ranked: true,
                is_tournament: false,
                supports_film_stream: false,
                is_full: false,
                is_locked: false,
            },
            RoomEntry {
                info: RoomInfo {
                    room_id: 2,
                    player_count: 50,
                    host_ip: 0,
                    port: 6324,
                    game_count: 0,
                    room_type: 0,
                    room_flags: 0,
                    unused: [0; 4],
                },
                name: Text(b"Full Room".to_vec()),
                is_ranked: false,
                is_tournament: false,
                supports_film_stream: false,
                is_full: true,
                is_locked: false,
            },
        ],
        rooms_rev: 1,
        players: vec![
            RoomPlayer {
                player_id: 101,
                room_id: 0,
                name: Text(b"Connacht".to_vec()),
                team_name: Text(b"Heron Guard".to_vec()),
                icon_index: 1,
                caste_index: 3,
                rank_icon: 3,
                ranking: 10,
                order_id: 7,
                flags: 0,
                colors: [0xc000, 0x2000, 0x2000, 0, 0xe000, 0xc000, 0x4000, 0],
                in_game: false,
                is_admin: false,
                is_guest: false,
                is_buddy: false,
                is_gagged: false,
                version: 0x8c8,
                build: 4,
            },
            RoomPlayer {
                player_id: 202,
                room_id: 0,
                name: Text(b"Damas".to_vec()),
                team_name: Text(b"Wolf Clan".to_vec()),
                icon_index: 4,
                caste_index: 5,
                rank_icon: 5,
                ranking: 4,
                order_id: 7,
                flags: PLAYER_FLAG_ADMIN,
                colors: [0x2000, 0x4000, 0xd000, 0, 0xd000, 0xd000, 0xd000, 0],
                in_game: false,
                is_admin: true,
                is_guest: false,
                is_buddy: false,
                is_gagged: false,
                version: 0x8c8,
                build: 4,
            },
        ],
        players_rev: 1,
        games: vec![
            RoomGame {
                game_id: 501,
                creating_player_id: 101,
                host_ip: u32::from_be_bytes([127, 0, 0, 1]),
                host_address: "127.0.0.1".to_string(),
                port: 3453,
                room_id: 0,
                scoring: 0,
                seconds_remaining: 0,
                has_password: false,
                in_progress: false,
                allows_midgame: false,
                is_closed: false,
                incompatible: None,
                description: desc1,
            },
            RoomGame {
                game_id: 502,
                creating_player_id: 202,
                host_ip: u32::from_be_bytes([127, 0, 0, 1]),
                host_address: "127.0.0.1".to_string(),
                port: 3454,
                room_id: 0,
                scoring: 3,
                seconds_remaining: 420,
                has_password: true,
                in_progress: true,
                allows_midgame: true,
                is_closed: false,
                incompatible: None,
                description: desc2,
            },
        ],
        games_rev: 1,
        buddy_results: vec![SearchPlayerResult {
            player_id: 303,
            room_id: 1,
            room_name: Text(b"Bagrada".to_vec()),
            name: Text(b"Myrdred".to_vec()),
            team_name: Text(b"Avatara".to_vec()),
            rank_icon: 6,
            order_id: 7,
            flags: 0,
            in_game: false,
            colors: [0x3000, 0x9000, 0x3000, 0, 0xf000, 0xe000, 0x5000, 0],
        }],
        buddies_rev: 1,
        order_results: vec![SearchPlayerResult {
            player_id: 202,
            room_id: 0,
            room_name: Text(b"Ash".to_vec()),
            name: Text(b"Damas".to_vec()),
            team_name: Text(b"Wolf Clan".to_vec()),
            rank_icon: 5,
            order_id: 7,
            flags: 0,
            in_game: false,
            colors: [0x2000, 0x4000, 0xd000, 0, 0xd000, 0xd000, 0xd000, 0],
        }],
        order_rev: 1,
        active_tab: RoomTab::Players,
        buddies_tab_enabled: true,
        order_tab_enabled: true,
        selected_player: None,
        selected_game: None,
        ..MetaserverRoom::default()
    };
    room.push_chat(RoomChatLine {
        kind: RoomChatKind::Motd,
        sender_id: None,
        sender_name: Text::default(),
        color: [0; 4],
        text: Text(b"Welcome to Mandrake Myth III Metaserver!".to_vec()),
    });
    room.push_chat(RoomChatLine {
        kind: RoomChatKind::Chat,
        sender_id: Some(202),
        sender_name: Text(b"Damas".to_vec()),
        color: [0x8000, 0xc000, 0xffff, 0],
        text: Text(b"Anyone up for Body Count on Pepper Heights?".to_vec()),
    });
    room
}

#[test]
fn playmyth_signin_toba_switching_and_inline_host_override() {
    let mut dialogs = M3Dialogs::with_resources(synthetic_m3_resources());
    let settings = MetaserverSettings {
        host_override: Some("127.0.0.1:6321".to_string()),
        ..MetaserverSettings::default()
    };
    dialogs.set_metaserver_settings(Some(settings));

    // When metaserver is disabled, TOBA_PLAYMYTH stays disabled and LANN opens.
    let disabled_player = NetPlayer {
        metaserver: false,
        name: Text(b"Connacht".to_vec()),
        team: Text(b"Heron Guard".to_vec()),
        ..NetPlayer::default()
    };
    let mut t = 0u64;
    let screen_off = Screen::Net(NetScreen::Player(&disabled_player));
    let _ = dialogs.frame_with_metaserver(&screen_off, None, &frame_input(t, &[], false));
    assert!(dialogs.stack().find(LANN).is_some());
    assert!(dialogs.stack().find(GAME).is_none());
    assert!(
        !dialogs
            .stack()
            .find(TOBA)
            .unwrap()
            .is_enabled(TOBA_PLAYMYTH)
    );

    // Fresh open with metaserver enabled defaults to GAME (PlayMyth sign-in).
    dialogs.reset();
    let enabled_player = NetPlayer {
        metaserver: true,
        name: Text(b"Connacht".to_vec()),
        team: Text(b"Heron Guard".to_vec()),
        ..NetPlayer::default()
    };
    let screen_on = Screen::Net(NetScreen::Player(&enabled_player));
    t += 50;
    let _ = dialogs.frame_with_metaserver(&screen_on, None, &frame_input(t, &[], false));
    assert!(dialogs.stack().find(GAME).is_some());
    assert!(dialogs.stack().find(LANN).is_none());
    assert!(
        dialogs
            .stack()
            .find(TOBA)
            .unwrap()
            .is_enabled(TOBA_PLAYMYTH)
    );

    // Inline server edit is pre-populated from MetaserverSettings.host_override,
    // and empty account name captions GAME_LOGIN as "Guest".
    let game = dialogs.stack().find(GAME).unwrap();
    assert_eq!(game.edit_text_slice(GAME_SERVER_EDIT), b"127.0.0.1:6321");
    assert_eq!(
        game.control(GAME_LOGIN)
            .unwrap()
            .button()
            .unwrap()
            .caption(),
        b"Guest"
    );
    assert!(!game.is_enabled(GAME_REMEMBER_PW));

    // Typing into Account Name changes GAME_LOGIN caption to "Login" and enables Remember Password.
    let (ax, ay) = center_of_control(&dialogs, GAME, GAME_ACCOUNT_EDIT);
    let _ = step_click(&mut dialogs, &screen_on, None, ax, ay, &mut t, false);
    let typed = [UiEvent::Text('a'), UiEvent::Text('l'), UiEvent::Text('r')];
    t += 50;
    let out = dialogs.frame_with_metaserver(&screen_on, None, &frame_input(t, &typed, false));
    assert!(out.metaserver_actions.iter().any(|a| matches!(
        a,
        MetaserverAction::UpdateLogin { login, .. } if login.0 == b"alr"
    )));
    let game = dialogs.stack().find(GAME).unwrap();
    assert_eq!(
        game.control(GAME_LOGIN)
            .unwrap()
            .button()
            .unwrap()
            .caption(),
        b"Login"
    );
    assert!(game.is_enabled(GAME_REMEMBER_PW));

    // Edit nickname on PlayMyth tab, then switch to TCP/IP via TOBA_TCPIP and verify appearance is preserved!
    let (nx, ny) = center_of_control(&dialogs, GAME, LANN_NICK_EDIT);
    let _ = step_click(&mut dialogs, &screen_on, None, nx, ny, &mut t, false);
    t += 50;
    let _ = dialogs.frame_with_metaserver(
        &screen_on,
        None,
        &frame_input(t, &[UiEvent::Text('!')], false),
    );
    let expected_nick = dialogs
        .stack()
        .find(GAME)
        .unwrap()
        .edit_text_slice(LANN_NICK_EDIT)
        .to_vec();
    assert!(expected_nick.contains(&b'!'));

    let (tx, ty) = center_of_control(&dialogs, TOBA, TOBA_TCPIP);
    let out = step_click(&mut dialogs, &screen_on, None, tx, ty, &mut t, false);
    assert!(out.actions.contains(&Action::Ok));
    assert!(dialogs.stack().find(LANN).is_some());
    assert!(dialogs.stack().find(GAME).is_none());
    assert_eq!(
        dialogs
            .stack()
            .find(LANN)
            .unwrap()
            .edit_text_slice(LANN_NICK_EDIT),
        expected_nick.as_slice()
    );

    // Switch back to PlayMyth from HostOrJoin via TOBA_PLAYMYTH; emits Cancel back to Player and restores GAME.
    let hoj = HostOrJoin::default();
    let screen_hoj = Screen::Net(NetScreen::HostOrJoin(&hoj));
    let (px, py) = center_of_control(&dialogs, TOBA, TOBA_PLAYMYTH);
    let out = step_click(&mut dialogs, &screen_hoj, None, px, py, &mut t, false);
    assert!(out.actions.contains(&Action::Cancel));
    assert!(dialogs.stack().find(GAME).is_some());
    assert_eq!(
        dialogs
            .stack()
            .find(GAME)
            .unwrap()
            .edit_text_slice(LANN_NICK_EDIT),
        expected_nick.as_slice()
    );

    // Edit Server host override and click Login -> emits SetHostOverride + Connect!
    let (sx, sy) = center_of_control(&dialogs, GAME, GAME_SERVER_EDIT);
    let _ = step_click(&mut dialogs, &screen_on, None, sx, sy, &mut t, false);
    t += 50;
    let out = dialogs.frame_with_metaserver(
        &screen_on,
        None,
        &frame_input(t, &[UiEvent::Text('9')], false),
    );
    assert!(out.metaserver_actions.iter().any(|a| matches!(
        a,
        MetaserverAction::SetHostOverride(Some(h)) if h.contains('9')
    )));

    let (lx, ly) = center_of_control(&dialogs, GAME, GAME_LOGIN);
    let out = step_click(&mut dialogs, &screen_on, None, lx, ly, &mut t, false);
    assert!(out.metaserver_actions.iter().any(|a| matches!(
        a,
        MetaserverAction::Connect { login, guest: false, .. } if login.0 == b"alr"
    )));
}

#[test]
fn metaserver_room_tabs_actions_and_modals_work_end_to_end() {
    let mut dialogs = M3Dialogs::with_resources(synthetic_m3_resources());
    dialogs.set_metaserver_host_port(3453);
    dialogs.set_metaserver_game_name(Text(b"My M3 Game".to_vec()));
    let dummy_player = NetPlayer::default();
    let dummy_screen = Screen::Net(NetScreen::Player(&dummy_player));
    let mut t = 0u64;

    // 1. Connecting modal -> Cancel.
    let connecting = MetaserverConnecting {
        stage: ConnectStage::Login,
        message: Text(b"Connecting...".to_vec()),
        host: "127.0.0.1".to_string(),
        port: 6321,
    };
    let ms = MetaserverScreen::Connecting(&connecting);
    t += 50;
    let _ = dialogs.frame_with_metaserver(&dummy_screen, Some(&ms), &frame_input(t, &[], false));
    let (cx, cy) = center_of_control(&dialogs, PROG, PROG_CANCEL);
    let out = step_click(
        &mut dialogs,
        &dummy_screen,
        Some(&ms),
        cx,
        cy,
        &mut t,
        false,
    );
    assert!(out.metaserver_actions.contains(&MetaserverAction::Cancel));

    // 2. Standalone error modal -> DismissError.
    let err = MetaserverError {
        message: Text(b"Wrong password".to_vec()),
        code: Some(1),
        return_to: ErrorReturn::NetPlayer,
    };
    let ms = MetaserverScreen::Error(None, &err);
    t += 50;
    let _ = dialogs.frame_with_metaserver(&dummy_screen, Some(&ms), &frame_input(t, &[], false));
    let (ox, oy) = center_of_control(&dialogs, OKDI, OKDI_OK);
    let out = step_click(
        &mut dialogs,
        &dummy_screen,
        Some(&ms),
        ox,
        oy,
        &mut t,
        false,
    );
    assert!(
        out.metaserver_actions
            .contains(&MetaserverAction::DismissError)
    );

    // 3. Room lobby: Save Film hidden, World/Room right tabs toggle button 10 caption.
    let mut room = sample_room();
    let ms = MetaserverScreen::Room(&room);
    t += 50;
    let _ = dialogs.frame_with_metaserver(&dummy_screen, Some(&ms), &frame_input(t, &[], false));
    let nema = dialogs.stack().find(NEMA).unwrap();
    assert!(!nema.control(NEMA_SAVE_FILM).unwrap().item.visible());
    assert_eq!(
        nema.control(NEMA_ENTER_OR_JOIN)
            .unwrap()
            .button()
            .unwrap()
            .caption(),
        b"Join Game"
    );
    assert!(dialogs.stack().find(GALI).unwrap().is_panel_visible());
    assert!(!dialogs.stack().find(ROLI).unwrap().is_panel_visible());

    // Switch right tab to World -> ROLI visible, button 10 caption becomes "Enter Room".
    let (wx, wy) = center_of_control(&dialogs, LOTA, LOTA_TAB);
    let _ = step_click(
        &mut dialogs,
        &dummy_screen,
        Some(&ms),
        wx,
        wy,
        &mut t,
        false,
    );
    assert!(dialogs.stack().find(ROLI).unwrap().is_panel_visible());
    assert!(!dialogs.stack().find(GALI).unwrap().is_panel_visible());
    assert_eq!(
        dialogs
            .stack()
            .find(NEMA)
            .unwrap()
            .control(NEMA_ENTER_OR_JOIN)
            .unwrap()
            .button()
            .unwrap()
            .caption(),
        b"Enter Room"
    );

    // Click Buddy tab -> SelectTab(Buddies); Order tab -> SelectTab(Order).
    let (bx, by) = center_of_control(&dialogs, BUTA, BUTA_TAB);
    let out = step_click(
        &mut dialogs,
        &dummy_screen,
        Some(&ms),
        bx,
        by,
        &mut t,
        false,
    );
    assert!(
        out.metaserver_actions
            .contains(&MetaserverAction::SelectTab(RoomTab::Buddies))
    );
    let (orx, ory) = center_of_control(&dialogs, ORTA, ORTA_TAB);
    let out = step_click(
        &mut dialogs,
        &dummy_screen,
        Some(&ms),
        orx,
        ory,
        &mut t,
        false,
    );
    assert!(
        out.metaserver_actions
            .contains(&MetaserverAction::SelectTab(RoomTab::Order))
    );

    // Switch back to Room right tab and click Host Game (normal + Shift/Autohost) and Find and Leave.
    let (nx, ny) = center_of_control(&dialogs, NATA, NATA_TAB);
    let _ = step_click(
        &mut dialogs,
        &dummy_screen,
        Some(&ms),
        nx,
        ny,
        &mut t,
        false,
    );
    let (hx, hy) = center_of_control(&dialogs, NEMA, NEMA_HOST_GAME);
    let out = step_click(&mut dialogs, &dummy_screen, Some(&ms), hx, hy, &mut t, true);
    assert!(out.metaserver_actions.iter().any(|a| matches!(
        a,
        MetaserverAction::HostGame { name, port: 3453, autohost: true, .. }
            if name.0 == b"My M3 Game"
    )));
    let (fx, fy) = center_of_control(&dialogs, NEMA, NEMA_FIND);
    let out = step_click(
        &mut dialogs,
        &dummy_screen,
        Some(&ms),
        fx,
        fy,
        &mut t,
        false,
    );
    assert!(
        out.metaserver_actions
            .contains(&MetaserverAction::OpenFindPlayer)
    );

    // Type chat and press Return -> SendChat.
    let (ex, ey) = center_of_control(&dialogs, NEMA, NEMA_CHAT_EDIT);
    let _ = step_click(
        &mut dialogs,
        &dummy_screen,
        Some(&ms),
        ex,
        ey,
        &mut t,
        false,
    );
    let chat_evs = [
        UiEvent::Text('h'),
        UiEvent::Text('i'),
        UiEvent::Key {
            key: UiKey::Return,
            pressed: true,
            repeat: false,
            shift: false,
            alt: false,
        },
    ];
    t += 50;
    let out =
        dialogs.frame_with_metaserver(&dummy_screen, Some(&ms), &frame_input(t, &chat_evs, false));
    t += 200;
    let out2 = dialogs.frame_with_metaserver(&dummy_screen, Some(&ms), &frame_input(t, &[], false));
    assert!(
        out.metaserver_actions
            .iter()
            .chain(&out2.metaserver_actions)
            .any(|a| matches!(a, MetaserverAction::SendChat(txt) if txt.0 == b"hi"))
    );

    // Guest hides Order tab and disables Buddy tab.
    room.is_guest = true;
    room.buddies_tab_enabled = false;
    room.order_tab_enabled = false;
    let ms = MetaserverScreen::Room(&room);
    t += 50;
    let _ = dialogs.frame_with_metaserver(&dummy_screen, Some(&ms), &frame_input(t, &[], false));
    assert!(!dialogs.stack().find(BUTA).unwrap().is_enabled(BUTA_TAB));
    assert!(!dialogs.stack().find(ORTA).unwrap().is_panel_visible());

    // 4. Password modal (geid) over room -> SubmitGamePassword & Cancel.
    let pw = GamePasswordPrompt {
        game_id: 502,
        game_name: Text(b"Locked CTF Match".to_vec()),
        host_address: "127.0.0.1".to_string(),
        port: 3454,
        target_room_id: 0,
        password: Text(b"secret".to_vec()),
    };
    let ms = MetaserverScreen::PasswordPrompt(&room, &pw);
    t += 50;
    let _ = dialogs.frame_with_metaserver(&dummy_screen, Some(&ms), &frame_input(t, &[], false));
    let (okx, oky) = center_of_control(&dialogs, GEID, GEID_OK);
    let out = step_click(
        &mut dialogs,
        &dummy_screen,
        Some(&ms),
        okx,
        oky,
        &mut t,
        false,
    );
    assert!(out.metaserver_actions.iter().any(|a| matches!(
        a,
        MetaserverAction::SubmitGamePassword(p) if p.0 == b"secret"
    )));

    // 5. Find Player modal (fipl) centered over room -> SearchPlayers.
    let fp = FindPlayerModal {
        query: Text(b"Damas".to_vec()),
        searching: false,
        results: vec![SearchPlayerResult {
            player_id: 202,
            room_id: 1,
            room_name: Text(b"Bagrada".to_vec()),
            name: Text(b"Damas".to_vec()),
            team_name: Text(b"Wolf Clan".to_vec()),
            rank_icon: 5,
            order_id: 7,
            flags: 0,
            in_game: false,
            colors: [0; 8],
        }],
        selected: Some(0),
    };
    let ms = MetaserverScreen::FindPlayer(&room, &fp);
    t += 50;
    let _ = dialogs.frame_with_metaserver(&dummy_screen, Some(&ms), &frame_input(t, &[], false));
    let fipl_bounds = dialogs.stack().find(find_player::FIPL).unwrap().bounds();
    assert!(fipl_bounds.left > 400 && fipl_bounds.top > 300);
    let (fpx, fpy) = center_of_control(&dialogs, find_player::FIPL, find_player::FIND_PLAYER);
    let out = step_click(
        &mut dialogs,
        &dummy_screen,
        Some(&ms),
        fpx,
        fpy,
        &mut t,
        false,
    );
    assert!(out.metaserver_actions.iter().any(|a| matches!(
        a,
        MetaserverAction::SearchPlayers(q) if q.0 == b"Damas"
    )));

    // 6. Player Info modal (stat) centered over room -> ToggleOrderScores & Cancel.
    let mut info = PlayerInfoReply {
        user_id: 101,
        icon_index: 1,
        caste_icon: 3,
        order_id: 7,
        colors: [0; 8],
        totals: [250, 40],
        strings: [
            b"Connacht".to_vec(),
            b"connacht".to_vec(),
            b"Heron Guard".to_vec(),
            b"Muirthemne".to_vec(),
            b"West".to_vec(),
            b"Province".to_vec(),
            b"For the Light!".to_vec(),
        ],
        ..PlayerInfoReply::default()
    };
    info.scores[0].games_played = 12;
    info.scores[0].wins = 8;
    info.scores[0].points = 1420;
    info.scores[0].numerical_rank = 14;
    let pi = PlayerInfoModal {
        player_id: 101,
        is_self: true,
        loading: false,
        info: Some(Box::new(info)),
        show_order_scores: false,
        selected_category: 0,
        city: Text(b"Muirthemne".to_vec()),
        state: Text(b"West".to_vec()),
        country: Text(b"Province".to_vec()),
        quote: Text(b"For the Light!".to_vec()),
        dirty: false,
    };
    let ms = MetaserverScreen::PlayerInfo(&room, &pi);
    t += 50;
    let _ = dialogs.frame_with_metaserver(&dummy_screen, Some(&ms), &frame_input(t, &[], false));
    let stat_bounds = dialogs.stack().find(player_info::STAT).unwrap().bounds();
    assert!(stat_bounds.left > 400 && stat_bounds.top > 300);
    let (osx, osy) = center_of_control(&dialogs, player_info::STAT, player_info::ORDER_SCORES);
    let out = step_click(
        &mut dialogs,
        &dummy_screen,
        Some(&ms),
        osx,
        osy,
        &mut t,
        false,
    );
    assert!(
        out.metaserver_actions
            .contains(&MetaserverAction::ToggleOrderScores)
    );

    // 7. URL Prompt (yesn) over room -> ConfirmUrl & DeclineUrl.
    let url = UrlPromptModal {
        message: Text(b"Open external link?".to_vec()),
        url: Text(b"https://example.invalid/profile".to_vec()),
    };
    let ms = MetaserverScreen::UrlPrompt(Some(&room), &url);
    t += 50;
    let _ = dialogs.frame_with_metaserver(&dummy_screen, Some(&ms), &frame_input(t, &[], false));
    let (yx, yy) = center_of_control(&dialogs, YESN, YESN_OK);
    let out = step_click(
        &mut dialogs,
        &dummy_screen,
        Some(&ms),
        yx,
        yy,
        &mut t,
        false,
    );
    assert!(
        out.metaserver_actions
            .contains(&MetaserverAction::ConfirmUrl)
    );
    let (nx, ny) = center_of_control(&dialogs, YESN, YESN_CANCEL);
    let out = step_click(
        &mut dialogs,
        &dummy_screen,
        Some(&ms),
        nx,
        ny,
        &mut t,
        false,
    );
    assert!(
        out.metaserver_actions
            .contains(&MetaserverAction::DeclineUrl)
    );

    // 8. Leave button -> Disconnect.
    let ms = MetaserverScreen::Room(&room);
    t += 50;
    let _ = dialogs.frame_with_metaserver(&dummy_screen, Some(&ms), &frame_input(t, &[], false));
    let (lx, ly) = center_of_control(&dialogs, NEMA, NEMA_LEAVE);
    let out = step_click(
        &mut dialogs,
        &dummy_screen,
        Some(&ms),
        lx,
        ly,
        &mut t,
        false,
    );
    assert!(
        out.metaserver_actions
            .contains(&MetaserverAction::Disconnect)
    );
}

fn write_bitmap_png(bitmap: &Bitmap32, path: &std::path::Path) {
    let mut rgba = Vec::with_capacity((bitmap.width * bitmap.height * 4) as usize);
    for &px in &bitmap.pixels {
        let r = ((px >> 16) & 0xff) as u8;
        let g = ((px >> 8) & 0xff) as u8;
        let b = (px & 0xff) as u8;
        rgba.extend_from_slice(&[r, g, b, 255]);
    }
    let img = image::RgbaImage::from_raw(bitmap.width as u32, bitmap.height as u32, rgba).unwrap();
    img.save(path).unwrap();
}

#[test]
#[ignore]
fn render_real_m3_metaserver_screens() {
    let data_dir = PathBuf::from(std::env::var("MYTH3_DATA_DIR").expect("MYTH3_DATA_DIR"));
    let out_dir = PathBuf::from(std::env::var("M3_VISUAL_OUT_DIR").expect("M3_VISUAL_OUT_DIR"));
    std::fs::create_dir_all(&out_dir).unwrap();

    let archive = mandrake_tag::m3::open_m3_tags(&data_dir).expect("open_m3_tags");
    let mut dialogs = M3Dialogs::new(archive);
    let mut settings = MetaserverSettings {
        login: Text(b"connacht".to_vec()),
        save_password: true,
        update_appearance: true,
        host_override: Some("127.0.0.1:6321".to_string()),
        ..MetaserverSettings::default()
    };
    settings.set_password_plaintext(b"wolfage");
    dialogs.set_metaserver_settings(Some(settings));

    let player = NetPlayer {
        metaserver: true,
        name: Text(b"Connacht".to_vec()),
        team: Text(b"Heron Guard".to_vec()),
        colors: [0xc000, 0x2000, 0x2000, 0, 0xe000, 0xc000, 0x4000, 0],
        ..NetPlayer::default()
    };
    let screen_player = Screen::Net(NetScreen::Player(&player));
    let mut t = 0u64;

    // 1. PlayMyth sign-in (game)
    t += 50;
    let _ = dialogs.frame_with_metaserver(&screen_player, None, &frame_input(t, &[], false));
    write_bitmap_png(dialogs.canvas(), &out_dir.join("01_playmyth_signin.png"));

    // 2. TCP/IP tab (lann) after clicking TOBA_TCPIP
    let (tx, ty) = center_of_control(&dialogs, TOBA, TOBA_TCPIP);
    let _ = step_click(&mut dialogs, &screen_player, None, tx, ty, &mut t, false);
    write_bitmap_png(dialogs.canvas(), &out_dir.join("02_tcpip_tab.png"));

    // 3. Connecting modal
    let connecting = MetaserverConnecting {
        stage: ConnectStage::Login,
        message: Text(b"Connecting to 127.0.0.1:6321...".to_vec()),
        host: "127.0.0.1".to_string(),
        port: 6321,
    };
    let ms = MetaserverScreen::Connecting(&connecting);
    t += 50;
    let _ = dialogs.frame_with_metaserver(&screen_player, Some(&ms), &frame_input(t, &[], false));
    write_bitmap_png(dialogs.canvas(), &out_dir.join("03_connecting.png"));

    // 4. Room lobby (nema + plli + gali)
    let mut room = sample_room();
    room.selected_game = Some(501);
    let ms = MetaserverScreen::Room(&room);
    t += 50;
    let _ = dialogs.frame_with_metaserver(&screen_player, Some(&ms), &frame_input(t, &[], false));
    write_bitmap_png(dialogs.canvas(), &out_dir.join("04_room_games.png"));

    // 5. Room lobby World tab (nema + plli + roli)
    let (wx, wy) = center_of_control(&dialogs, LOTA, LOTA_TAB);
    let _ = step_click(
        &mut dialogs,
        &screen_player,
        Some(&ms),
        wx,
        wy,
        &mut t,
        false,
    );
    write_bitmap_png(dialogs.canvas(), &out_dir.join("05_room_world.png"));

    // 6. Password modal (geid)
    let pw = GamePasswordPrompt {
        game_id: 502,
        game_name: Text(b"Locked CTF Match".to_vec()),
        host_address: "127.0.0.1".to_string(),
        port: 3454,
        target_room_id: 0,
        password: Text(b"secret".to_vec()),
    };
    let ms = MetaserverScreen::PasswordPrompt(&room, &pw);
    t += 50;
    let _ = dialogs.frame_with_metaserver(&screen_player, Some(&ms), &frame_input(t, &[], false));
    write_bitmap_png(dialogs.canvas(), &out_dir.join("06_modal_password.png"));

    // 7. Find Player modal (fipl)
    let fp = FindPlayerModal {
        query: Text(b"Damas".to_vec()),
        searching: false,
        results: vec![SearchPlayerResult {
            player_id: 202,
            room_id: 1,
            room_name: Text(b"Bagrada".to_vec()),
            name: Text(b"Damas".to_vec()),
            team_name: Text(b"Wolf Clan".to_vec()),
            rank_icon: 5,
            order_id: 7,
            flags: 0,
            in_game: false,
            colors: [0; 8],
        }],
        selected: Some(0),
    };
    let ms = MetaserverScreen::FindPlayer(&room, &fp);
    t += 50;
    let _ = dialogs.frame_with_metaserver(&screen_player, Some(&ms), &frame_input(t, &[], false));
    write_bitmap_png(dialogs.canvas(), &out_dir.join("07_modal_find.png"));

    // 8. Stats modal (stat)
    let mut info = PlayerInfoReply {
        user_id: 101,
        icon_index: 1,
        caste_icon: 3,
        order_id: 7,
        colors: [0xc000, 0x2000, 0x2000, 0, 0xe000, 0xc000, 0x4000, 0],
        totals: [250, 40],
        strings: [
            b"Connacht".to_vec(),
            b"connacht".to_vec(),
            b"Heron Guard".to_vec(),
            b"Muirthemne".to_vec(),
            b"West".to_vec(),
            b"Province".to_vec(),
            b"For the Light!".to_vec(),
        ],
        ..PlayerInfoReply::default()
    };
    info.scores[0].games_played = 12;
    info.scores[0].wins = 8;
    info.scores[0].points = 1420;
    info.scores[0].damage_inflicted = 4200;
    info.scores[0].damage_received = 2100;
    info.scores[0].numerical_rank = 14;
    let pi = PlayerInfoModal {
        player_id: 101,
        is_self: true,
        loading: false,
        info: Some(Box::new(info)),
        show_order_scores: false,
        selected_category: 0,
        city: Text(b"Muirthemne".to_vec()),
        state: Text(b"West".to_vec()),
        country: Text(b"Province".to_vec()),
        quote: Text(b"For the Light!".to_vec()),
        dirty: false,
    };
    let ms = MetaserverScreen::PlayerInfo(&room, &pi);
    t += 50;
    let _ = dialogs.frame_with_metaserver(&screen_player, Some(&ms), &frame_input(t, &[], false));
    write_bitmap_png(dialogs.canvas(), &out_dir.join("08_modal_stats.png"));

    // 9. URL Prompt modal (yesn)
    let url = UrlPromptModal {
        message: Text(b"Open this web page in your browser?".to_vec()),
        url: Text(b"https://example.invalid/profile/101".to_vec()),
    };
    let ms = MetaserverScreen::UrlPrompt(Some(&room), &url);
    t += 50;
    let _ = dialogs.frame_with_metaserver(&screen_player, Some(&ms), &frame_input(t, &[], false));
    write_bitmap_png(dialogs.canvas(), &out_dir.join("09_modal_url.png"));
}

#[test]
#[ignore]
fn render_real_m3_lobby_screen() {
    use mandrake_common::game_options;
    use mandrake_net::player_data::{Appearance, PlayerData, fixed};
    use mandrake_session::films::FilmGame;
    use mandrake_session::net::{BackLog, ChatKind, ChatLine, HOST_ID, Lobby, LobbyScreen};
    use mandrake_session::{FilmDetails, FrontEnd};

    let data_dir = PathBuf::from(std::env::var("MYTH3_DATA_DIR").expect("MYTH3_DATA_DIR"));
    let out_dir = PathBuf::from(std::env::var("M3_VISUAL_OUT_DIR").expect("M3_VISUAL_OUT_DIR"));
    let filename = std::env::var("M3_LOBBY_PNG_NAME").unwrap_or_else(|_| "lobby.png".to_string());
    std::fs::create_dir_all(&out_dir).unwrap();

    let archive = mandrake_tag::m3::open_m3_tags(&data_dir).expect("open_m3_tags");
    let mut dialogs = M3Dialogs::new(archive);

    let make_player =
        |net_id: i32, team: i32, ready: u32, name: &[u8], team_name: &[u8], colors: [u16; 8]| {
            PlayerData {
                field_00: 0,
                field_02: 0,
                flags: 0,
                field_06: 0,
                team,
                net_id,
                ready,
                team_locked: 0,
                metaserver_id: 0,
                metaserver: 0,
                field_1d: 0,
                version: 0,
                build: 0,
                field_22: [0; 6],
                appearance: Appearance {
                    field_00: 0,
                    rank: 0,
                    name: fixed(name),
                    team_name: fixed(team_name),
                    colors,
                },
            }
        };

    let mut desc = GameDescription::read(&[0u8; 0x23e]).unwrap();
    desc.parameters.version = M3_GAMEPLAY_VERSION;
    desc.parameters.max_players = 8;
    desc.parameters.time_limit = 15 * 1800;
    desc.parameters.options = game_options::TEAMS
        | game_options::VETERANS
        | game_options::DEATHMATCH
        | game_options::UNIT_TRADING
        | game_options::ANTI_CLUMP;

    let mut chat = BackLog::default();
    chat.push(ChatLine::notice(b"Welcome to the Myth III Network Lobby!"));
    chat.push(ChatLine::said(
        Text(b"Connacht".to_vec()),
        Text(b"Everyone ready for Body Count on Pepper Heights?".to_vec()),
    ));
    chat.push(ChatLine {
        kind: ChatKind::Team,
        name: Text(b"Damas".to_vec()),
        text: Text(b"Let's take the high ground early.".to_vec()),
    });
    chat.push(ChatLine::said(
        Text(b"Myrdred".to_vec()),
        Text(b"Ready up, let's roll!".to_vec()),
    ));

    let details = FilmDetails {
        name: Text(b"Wolf Age Brawl - Championship Finals".to_vec()),
        game: FilmGame {
            mode: 0,
            game_type: 0,
            options: game_options::TEAMS
                | game_options::VETERANS
                | game_options::HOST_OBSERVER
                | game_options::DEATHMATCH
                | game_options::UNIT_TRADING
                | game_options::ANTI_CLUMP,
            time_limit: 15 * 1800,
            mesh: FourCC(*b"LM00"),
            difficulty: 4,
            captain: 1,
            planning_time: 90 * 30,
            flags: 0,
            build_number: 0,
            version_id: 0,
            plugins: Vec::new(),
            gameplay_version: M3_GAMEPLAY_VERSION as i16,
            version_of_id: 0,
            map_name: Some(Text(b"Pepper Heights".to_vec())),
            map_subtitle: None,
            players: Vec::new(),
            date: Text::default(),
            plugins_missing: false,
            plugins_present: true,
            art: Some(FourCC(*b"LM00")),
            art_plugins: Vec::new(),
            starting_locations: 4,
            preview_rgba: None,
            plugin_notice: None,
        },
    };

    let lobby = Lobby {
        host: true,
        owner: true,
        local_id: HOST_ID,
        players: vec![
            make_player(
                HOST_ID,
                HOST_ID,
                1,
                b"Connacht",
                b"Heron Guard",
                [0xc000, 0x2000, 0x2000, 0, 0xe000, 0xc000, 0x4000, 0],
            ),
            make_player(
                1,
                HOST_ID,
                1,
                b"Damas",
                b"Heron Guard",
                [0x2000, 0x5000, 0xc000, 0, 0xd000, 0xd000, 0xd000, 0],
            ),
            make_player(
                2,
                2,
                0,
                b"Myrdred",
                b"Dark Legion",
                [0x2000, 0x8000, 0x2000, 0, 0xe000, 0xe000, 0x2000, 0],
            ),
            make_player(
                3,
                -1,
                1,
                b"Ravanna",
                b"Lone Wolf",
                [0x8000, 0x2000, 0x8000, 0, 0xe000, 0xb000, 0x2000, 0],
            ),
        ],
        description: desc,
        chat,
        locked: false,
        can_start: true,
        host_controls: true,
        details: Some(details),
    };
    let replies = BackLog::default();
    let latencies = [(HOST_ID, 0u16), (1, 34), (2, 78), (3, 125)];
    let screen = Screen::Net(NetScreen::Lobby(LobbyScreen {
        lobby: &lobby,
        latencies: &latencies,
        replies: &replies,
        show_ping: true,
    }));

    let _ = dialogs.frame(&screen, &frame_input(50, &[], false));
    let typed: Vec<UiEvent> = "gl hf everyone!".chars().map(UiEvent::Text).collect();
    let _ = dialogs.frame(&screen, &frame_input(100, &typed, false));
    write_bitmap_png(dialogs.canvas(), &out_dir.join(filename));
}

#[test]
fn m3_direct_joining_does_not_open_lann_or_prefill_tcpip_ip() {
    use mandrake_session::MainMenu;
    use mandrake_session::net::{JoinFailed, JoinFailure, Joining};

    let mut dialogs = M3Dialogs::with_resources(synthetic_m3_resources());
    let mut t = 0u64;

    let joining = Joining {
        address: Text(b"203.0.113.42:3453".to_vec()),
        id: None,
        direct: true,
    };
    let screen_joining = Screen::Net(NetScreen::Joining(&joining));
    t += 50;
    let _ = dialogs.frame_with_metaserver(&screen_joining, None, &frame_input(t, &[], false));

    assert!(dialogs.stack().find(DIBA).is_some());
    assert!(dialogs.stack().find(PROG).is_some());
    assert!(dialogs.stack().find(LANN).is_none());
    assert!(dialogs.stack().find(MUTI).is_none());
    assert!(dialogs.stack().find(TOBA).is_none());

    let (cx, cy) = center_of_control(&dialogs, PROG, PROG_CANCEL);
    let cancel_out = step_click(&mut dialogs, &screen_joining, None, cx, cy, &mut t, false);
    assert!(cancel_out.actions.contains(&Action::Cancel));

    let failed = JoinFailed {
        reason: JoinFailure::Denied(Text(b"Join game denied.".to_vec())),
        text: Text::default(),
    };
    let screen_failed = Screen::Net(NetScreen::JoinFailed(&failed));
    t += 50;
    let _ = dialogs.frame_with_metaserver(&screen_failed, None, &frame_input(t, &[], false));
    assert!(dialogs.stack().find(PROG).is_none());
    assert!(dialogs.stack().find(OKDI).is_some());
    assert!(dialogs.stack().find(LANN).is_none());

    let (ox, oy) = center_of_control(&dialogs, OKDI, OKDI_OK);
    let ok_out = step_click(&mut dialogs, &screen_failed, None, ox, oy, &mut t, false);
    assert!(ok_out.actions.contains(&Action::Ok));

    let main_menu = MainMenu::default();
    t += 50;
    let _ = dialogs.frame_with_metaserver(
        &Screen::MainMenu(&main_menu),
        None,
        &frame_input(t, &[], false),
    );

    let hoj_empty = HostOrJoin::default();
    t += 50;
    let _ = dialogs.frame_with_metaserver(
        &Screen::Net(NetScreen::HostOrJoin(&hoj_empty)),
        None,
        &frame_input(t, &[], false),
    );
    let lann = dialogs.stack().find(LANN).expect("LANN opened for TCP/IP");
    assert_eq!(lann.edit_text_slice(LANN_IP_EDIT), b"");

    t += 50;
    let _ = dialogs.frame_with_metaserver(
        &Screen::MainMenu(&main_menu),
        None,
        &frame_input(t, &[], false),
    );

    let hoj_saved = HostOrJoin {
        address: Text(b"198.51.100.9:3453".to_vec()),
        ..HostOrJoin::default()
    };
    t += 50;
    let _ = dialogs.frame_with_metaserver(
        &Screen::Net(NetScreen::HostOrJoin(&hoj_saved)),
        None,
        &frame_input(t, &[], false),
    );
    let lann = dialogs
        .stack()
        .find(LANN)
        .expect("LANN opened with saved TCP/IP address");
    assert_eq!(lann.edit_text_slice(LANN_IP_EDIT), b"198.51.100.9:3453");
}

#[test]
fn playmyth_login_prefills_default_bagrada_host_without_spurious_override() {
    use mandrake_session::metaserver::DEFAULT_METASERVER_HOST;

    let mut dialogs = M3Dialogs::with_resources(synthetic_m3_resources());
    dialogs.set_metaserver_settings(Some(MetaserverSettings {
        host_override: None,
        ..MetaserverSettings::default()
    }));

    let player = NetPlayer {
        metaserver: true,
        name: Text(b"Connacht".to_vec()),
        team: Text(b"Heron Guard".to_vec()),
        ..NetPlayer::default()
    };
    let screen = Screen::Net(NetScreen::Player(&player));
    let mut t = 50u64;

    let open_out = dialogs.frame_with_metaserver(&screen, None, &frame_input(t, &[], false));
    assert!(
        !open_out
            .metaserver_actions
            .iter()
            .any(|a| matches!(a, MetaserverAction::SetHostOverride(_))),
        "opening with default host must not emit SetHostOverride"
    );

    let game = dialogs.stack().find(GAME).expect("GAME opened");
    assert_eq!(
        game.edit_text_slice(GAME_SERVER_EDIT),
        DEFAULT_METASERVER_HOST.as_bytes()
    );

    let (lx, ly) = center_of_control(&dialogs, GAME, GAME_LOGIN);
    let login_out = step_click(&mut dialogs, &screen, None, lx, ly, &mut t, false);
    assert!(
        !login_out
            .metaserver_actions
            .iter()
            .any(|a| matches!(a, MetaserverAction::SetHostOverride(_))),
        "clicking Login with unmodified default host must not emit SetHostOverride"
    );
    assert!(
        login_out
            .metaserver_actions
            .iter()
            .any(|a| matches!(a, MetaserverAction::Connect { guest: true, .. }))
    );

    let (sx, sy) = center_of_control(&dialogs, GAME, GAME_SERVER_EDIT);
    let _ = step_click(&mut dialogs, &screen, None, sx, sy, &mut t, false);
    let custom_events: Vec<UiEvent> = "custom.test:6322".chars().map(UiEvent::Text).collect();
    t += 50;
    let edit_out =
        dialogs.frame_with_metaserver(&screen, None, &frame_input(t, &custom_events, false));
    assert!(edit_out.metaserver_actions.iter().any(|a| matches!(
        a,
        MetaserverAction::SetHostOverride(Some(h)) if h == "custom.test:6322"
    )));

    let (ax, ay) = center_of_control(&dialogs, GAME, GAME_ACCOUNT_EDIT);
    let _ = step_click(&mut dialogs, &screen, None, ax, ay, &mut t, false);
    let _ = step_click(&mut dialogs, &screen, None, sx, sy, &mut t, false);
    let default_events: Vec<UiEvent> = "META.BAGRADA.NET".chars().map(UiEvent::Text).collect();
    t += 50;
    let reset_out =
        dialogs.frame_with_metaserver(&screen, None, &frame_input(t, &default_events, false));
    assert_eq!(
        dialogs
            .stack()
            .find(GAME)
            .expect("GAME still open")
            .edit_text_slice(GAME_SERVER_EDIT),
        b"META.BAGRADA.NET"
    );
    assert!(
        reset_out
            .metaserver_actions
            .contains(&MetaserverAction::SetHostOverride(None)),
        "editing back to default host must emit SetHostOverride(None)"
    );
}

fn encode_synthetic_font(line_height: i16) -> Vec<u8> {
    let ascent = line_height - 2;
    let descent: i16 = 2;
    let mut data = Vec::new();
    for c in *b" Aa0*" {
        for v in [i16::from(c), 8, 4, 4, 0, 4, 0, 0] {
            data.extend_from_slice(&v.to_be_bytes());
        }
        data.extend(std::iter::repeat_n(0u8, 16));
    }
    let mut header = vec![0u8; 64];
    header[4..6].copy_from_slice(&ascent.to_be_bytes());
    header[6..8].copy_from_slice(&descent.to_be_bytes());
    header[8..10].copy_from_slice(&0i16.to_be_bytes());
    header[0x0c..0x10].copy_from_slice(&5i32.to_be_bytes());
    header[0x10..0x14].copy_from_slice(&64u32.to_be_bytes());
    header[0x14..0x18].copy_from_slice(&(data.len() as u32).to_be_bytes());
    header.extend_from_slice(&data);
    header
}

fn synthetic_m3_resources_with_fonts() -> Resources {
    let base = synthetic_m3_resources();
    let fonts: HashMap<FourCC, Vec<u8>> = [
        (FourCC(*b"m3s1"), encode_synthetic_font(10)),
        (FourCC(*b"m3s2"), encode_synthetic_font(12)),
        (FourCC(*b"m3s3"), encode_synthetic_font(15)),
        (FourCC(*b"m3s4"), encode_synthetic_font(19)),
        (FourCC(*b"m3s5"), encode_synthetic_font(24)),
        (FourCC(*b"m3s6"), encode_synthetic_font(30)),
    ]
    .into_iter()
    .collect();
    let dialogs: HashMap<FourCC, Vec<u8>> = [
        DIBA,
        NEMA,
        ROTA,
        BUTA,
        ORTA,
        LOTA,
        NATA,
        PLLI,
        PBLI,
        POLI,
        ROLI,
        GALI,
        GEID,
        YESN,
        OKDI,
        find_player::FIPL,
        player_info::STAT,
    ]
    .into_iter()
    .filter_map(|id| {
        let def = base.dialog(id)?;
        Some((id, encode_dialog(&def)))
    })
    .collect();
    Resources::from_source(move |group, id| match &group.0 {
        b"font" => fonts.get(&id).cloned(),
        b"bina" => dialogs.get(&id).cloned(),
        b"stli" if id == FourCC(*b"innn") => {
            Some(b"Body Count\rSteal the Bacon\rCapture the Flag\r\0".to_vec())
        }
        b"stli" if id == FourCC(*b"inas") => {
            Some(b"Total\rBody Count\rCapture the Flag\r\0".to_vec())
        }
        _ => None,
    })
}

#[test]
fn m3_metaserver_uses_scaled_fonts_and_player_padding() {
    let mut dialogs = M3Dialogs::with_resources(synthetic_m3_resources_with_fonts());
    let dummy_player = NetPlayer::default();
    let dummy_screen = Screen::Net(NetScreen::Player(&dummy_player));
    let room = sample_room();
    let mut t = 50u64;

    let ms = MetaserverScreen::Room(&room);
    let _ = dialogs.frame_with_metaserver(&dummy_screen, Some(&ms), &frame_input(t, &[], false));

    for (dlg_id, list_id) in [(PLLI, PLLI_LIST), (PBLI, PBLI_LIST), (POLI, POLI_LIST)] {
        let list = dialogs
            .stack()
            .find(dlg_id)
            .expect("left list panel")
            .control(list_id)
            .expect("list control")
            .list()
            .expect("List");
        assert_eq!(list.player_name_padding(), 4);
        assert_eq!(list.line_height(), 24 + 8 + 4);
    }

    let chat = dialogs
        .stack()
        .find(NEMA)
        .expect("NEMA")
        .control(NEMA_CHAT_LOG)
        .expect("NEMA_CHAT_LOG")
        .list()
        .expect("chat list");
    assert_eq!(chat.line_height(), 24 + 2);

    let roli = dialogs
        .stack()
        .find(ROLI)
        .expect("ROLI")
        .control(ROLI_LIST)
        .expect("ROLI_LIST")
        .list()
        .expect("room list");
    assert_eq!(roli.line_height(), 30);

    let gali = dialogs
        .stack()
        .find(GALI)
        .expect("GALI")
        .control(GALI_LIST)
        .expect("GALI_LIST")
        .list()
        .expect("game list");
    assert_eq!(gali.line_height(), 19 * 2 + 8);

    let fp = FindPlayerModal::default();
    let ms = MetaserverScreen::FindPlayer(&room, &fp);
    t += 50;
    let _ = dialogs.frame_with_metaserver(&dummy_screen, Some(&ms), &frame_input(t, &[], false));
    let fp_list = dialogs
        .stack()
        .find(find_player::FIPL)
        .expect("FIPL")
        .control(find_player::RESULTS)
        .expect("RESULTS")
        .list()
        .expect("results list");
    assert_eq!(fp_list.line_height(), 15);

    let pi = PlayerInfoModal {
        player_id: 101,
        is_self: false,
        loading: false,
        info: None,
        show_order_scores: false,
        selected_category: 0,
        city: Text::default(),
        state: Text::default(),
        country: Text::default(),
        quote: Text::default(),
        dirty: false,
    };
    let ms = MetaserverScreen::PlayerInfo(&room, &pi);
    t += 50;
    let _ = dialogs.frame_with_metaserver(&dummy_screen, Some(&ms), &frame_input(t, &[], false));
    let pi_list = dialogs
        .stack()
        .find(player_info::STAT)
        .expect("STAT")
        .control(player_info::CATEGORIES)
        .expect("CATEGORIES")
        .list()
        .expect("categories list");
    assert_eq!(pi_list.line_height(), 15);
}

#[test]
fn m3_room_single_line_lists_tab_scoped_whisper_and_double_click_join_gate() {
    use mandrake_session::metaserver::GameIncompatibility;

    let mut dialogs = M3Dialogs::with_resources(synthetic_m3_resources_with_fonts());
    let dummy_player = NetPlayer::default();
    let dummy_screen = Screen::Net(NetScreen::Player(&dummy_player));
    let mut room = sample_room();
    room.rooms[0].name = Text(
        b"Ash Hall With An Extraordinarily Long Room Name That Must Never Wrap Into Multiple Lines"
            .to_vec(),
    );
    room.rooms[1].name = Text(b"Bagrada Tournament Arena".to_vec());

    let closed_desc = room.games[0].description.clone();
    room.games.push(RoomGame {
        game_id: 503,
        creating_player_id: 0,
        host_ip: u32::from_be_bytes([127, 0, 0, 1]),
        host_address: "127.0.0.1".to_string(),
        port: 3455,
        room_id: 0,
        scoring: 0,
        seconds_remaining: 300,
        has_password: false,
        in_progress: true,
        allows_midgame: false,
        is_closed: false,
        incompatible: None,
        description: closed_desc.clone(),
    });
    room.games.push(RoomGame {
        game_id: 504,
        creating_player_id: 0,
        host_ip: u32::from_be_bytes([127, 0, 0, 1]),
        host_address: "127.0.0.1".to_string(),
        port: 3456,
        room_id: 0,
        scoring: 0,
        seconds_remaining: 0,
        has_password: false,
        in_progress: false,
        allows_midgame: false,
        is_closed: true,
        incompatible: None,
        description: closed_desc.clone(),
    });
    room.games.push(RoomGame {
        game_id: 505,
        creating_player_id: 0,
        host_ip: u32::from_be_bytes([127, 0, 0, 1]),
        host_address: "127.0.0.1".to_string(),
        port: 3457,
        room_id: 0,
        scoring: 0,
        seconds_remaining: 0,
        has_password: false,
        in_progress: false,
        allows_midgame: false,
        is_closed: false,
        incompatible: Some(GameIncompatibility::VersionMismatch(Text(
            b"Different version.".to_vec(),
        ))),
        description: closed_desc,
    });

    let mut t = 50u64;
    let ms = MetaserverScreen::Room(&room);
    let _ = dialogs.frame_with_metaserver(&dummy_screen, Some(&ms), &frame_input(t, &[], false));

    let list_row_point = |dialogs: &M3Dialogs, dlg_id: FourCC, item_id: i16, row: i32, lh: i32| {
        let d = dialogs.stack().find(dlg_id).unwrap();
        let b = d.bounds();
        let r = d.control(item_id).unwrap().item.rect;
        (b.left + r.left + 20, b.top + r.top + 4 + row * lh + lh / 2)
    };

    let (wx, wy) = center_of_control(&dialogs, LOTA, LOTA_TAB);
    let _ = step_click(
        &mut dialogs,
        &dummy_screen,
        Some(&ms),
        wx,
        wy,
        &mut t,
        false,
    );
    let (rx, ry1) = list_row_point(&dialogs, ROLI, ROLI_LIST, 1, 30);
    let _ = step_click(
        &mut dialogs,
        &dummy_screen,
        Some(&ms),
        rx,
        ry1,
        &mut t,
        false,
    );
    let roli = dialogs
        .stack()
        .find(ROLI)
        .unwrap()
        .control(ROLI_LIST)
        .unwrap()
        .list()
        .unwrap();
    assert_eq!(roli.selected(), Some(1));
    assert_eq!(roli.selected_value(), Some(1));

    let fp = FindPlayerModal {
        query: Text(b"a".to_vec()),
        searching: false,
        results: vec![
            SearchPlayerResult {
                player_id: 202,
                room_id: 0,
                room_name: Text(
                    b"An Extraordinarily Long Room Name That Exceeds Find Player List Width"
                        .to_vec(),
                ),
                name: Text(b"LongPlayerNameOne".to_vec()),
                team_name: Text(b"Wolf Clan".to_vec()),
                rank_icon: 5,
                order_id: 7,
                flags: 0,
                in_game: false,
                colors: [0; 8],
            },
            SearchPlayerResult {
                player_id: 303,
                room_id: 1,
                room_name: Text(b"Bagrada".to_vec()),
                name: Text(b"Myrdred".to_vec()),
                team_name: Text(b"Avatara".to_vec()),
                rank_icon: 6,
                order_id: 7,
                flags: 0,
                in_game: false,
                colors: [0; 8],
            },
        ],
        selected: Some(0),
    };
    let ms_fp = MetaserverScreen::FindPlayer(&room, &fp);
    t += 50;
    let _ = dialogs.frame_with_metaserver(&dummy_screen, Some(&ms_fp), &frame_input(t, &[], false));
    let (fx, fy1) = list_row_point(&dialogs, find_player::FIPL, find_player::RESULTS, 1, 15);
    let fp_out = step_click(
        &mut dialogs,
        &dummy_screen,
        Some(&ms_fp),
        fx,
        fy1,
        &mut t,
        false,
    );
    assert!(
        fp_out
            .metaserver_actions
            .contains(&MetaserverAction::SelectSearchResult(Some(1)))
    );

    room.selected_player = Some(202);
    room.active_tab = RoomTab::Players;
    let ms = MetaserverScreen::Room(&room);
    t += 50;
    let _ = dialogs.frame_with_metaserver(&dummy_screen, Some(&ms), &frame_input(t, &[], false));
    let (nx, ny) = center_of_control(&dialogs, NATA, NATA_TAB);
    let _ = step_click(
        &mut dialogs,
        &dummy_screen,
        Some(&ms),
        nx,
        ny,
        &mut t,
        false,
    );
    let (px, py1) = list_row_point(&dialogs, PLLI, PLLI_LIST, 1, 36);
    let _ = step_click(
        &mut dialogs,
        &dummy_screen,
        Some(&ms),
        px,
        py1,
        &mut t,
        false,
    );

    let send_chat_line = |dialogs: &mut M3Dialogs,
                          ms: &MetaserverScreen<'_>,
                          text: &str,
                          t: &mut u64|
     -> Vec<MetaserverAction> {
        let (ex, ey) = center_of_control(dialogs, NEMA, NEMA_CHAT_EDIT);
        let _ = step_click(dialogs, &dummy_screen, Some(ms), ex, ey, t, false);
        let mut evs: Vec<UiEvent> = text.chars().map(UiEvent::Text).collect();
        evs.push(UiEvent::Key {
            key: UiKey::Return,
            pressed: true,
            repeat: false,
            shift: false,
            alt: false,
        });
        *t += 50;
        let out1 =
            dialogs.frame_with_metaserver(&dummy_screen, Some(ms), &frame_input(*t, &evs, false));
        *t += 200;
        let out2 =
            dialogs.frame_with_metaserver(&dummy_screen, Some(ms), &frame_input(*t, &[], false));
        out1.metaserver_actions
            .into_iter()
            .chain(out2.metaserver_actions)
            .collect()
    };

    let actions_players = send_chat_line(&mut dialogs, &ms, "secret", &mut t);
    assert!(actions_players.iter().any(|a| matches!(
        a,
        MetaserverAction::SendWhisper { target_id: 202, text } if text.0 == b"secret"
    )));

    room.active_tab = RoomTab::Buddies;
    let ms_buddies = MetaserverScreen::Room(&room);
    t += 50;
    let _ = dialogs.frame_with_metaserver(
        &dummy_screen,
        Some(&ms_buddies),
        &frame_input(t, &[], false),
    );
    let (bx, by0) = list_row_point(&dialogs, PBLI, PBLI_LIST, 0, 36);
    let _ = step_click(
        &mut dialogs,
        &dummy_screen,
        Some(&ms_buddies),
        bx,
        by0,
        &mut t,
        false,
    );
    let actions_buddies = send_chat_line(&mut dialogs, &ms_buddies, "public buddy", &mut t);
    assert!(
        actions_buddies
            .iter()
            .any(|a| matches!(a, MetaserverAction::SendChat(txt) if txt.0 == b"public buddy"))
    );
    assert!(
        !actions_buddies
            .iter()
            .any(|a| matches!(a, MetaserverAction::SendWhisper { .. }))
    );

    room.active_tab = RoomTab::Order;
    let ms_order = MetaserverScreen::Room(&room);
    t += 50;
    let _ =
        dialogs.frame_with_metaserver(&dummy_screen, Some(&ms_order), &frame_input(t, &[], false));
    let (ox, oy0) = list_row_point(&dialogs, POLI, POLI_LIST, 0, 36);
    let _ = step_click(
        &mut dialogs,
        &dummy_screen,
        Some(&ms_order),
        ox,
        oy0,
        &mut t,
        false,
    );
    let actions_order = send_chat_line(&mut dialogs, &ms_order, "public order", &mut t);
    assert!(
        actions_order
            .iter()
            .any(|a| matches!(a, MetaserverAction::SendChat(txt) if txt.0 == b"public order"))
    );
    assert!(
        !actions_order
            .iter()
            .any(|a| matches!(a, MetaserverAction::SendWhisper { .. }))
    );

    room.active_tab = RoomTab::Players;
    let double_click_game_row = |dialogs: &mut M3Dialogs,
                                 room_state: &MetaserverRoom,
                                 row: i32,
                                 t: &mut u64|
     -> Vec<MetaserverAction> {
        let ms_room = MetaserverScreen::Room(room_state);
        let (gx, gy) = list_row_point(dialogs, GALI, GALI_LIST, row, 46);
        let evs = click_at(gx, gy);
        *t += 600;
        let _ = dialogs.frame_with_metaserver(
            &dummy_screen,
            Some(&ms_room),
            &frame_input(*t, &[], false),
        );
        *t += 50;
        let out1 = dialogs.frame_with_metaserver(
            &dummy_screen,
            Some(&ms_room),
            &frame_input(*t, &evs, false),
        );
        *t += 150;
        let out_mid = dialogs.frame_with_metaserver(
            &dummy_screen,
            Some(&ms_room),
            &frame_input(*t, &[], false),
        );
        *t += 50;
        let out2 = dialogs.frame_with_metaserver(
            &dummy_screen,
            Some(&ms_room),
            &frame_input(*t, &evs, false),
        );
        out1.metaserver_actions
            .into_iter()
            .chain(out_mid.metaserver_actions)
            .chain(out2.metaserver_actions)
            .collect()
    };

    for (blocked_row, blocked_gid) in [(2, 503), (3, 504), (4, 505)] {
        room.selected_game = Some(blocked_gid);
        let actions = double_click_game_row(&mut dialogs, &room, blocked_row, &mut t);
        assert!(
            !actions
                .iter()
                .any(|a| matches!(a, MetaserverAction::JoinGame(_))),
            "double-clicking unjoinable game {blocked_gid} must not emit JoinGame: {actions:?}"
        );
    }

    room.selected_game = Some(501);
    let join_actions = double_click_game_row(&mut dialogs, &room, 0, &mut t);
    assert!(join_actions.contains(&MetaserverAction::JoinGame(501)));
}

fn encode_rendered_synthetic_font(line_height: i16) -> Vec<u8> {
    let ascent = line_height - 2;
    let descent: i16 = 2;
    let glyph_w = line_height;
    let glyph_h: i16 = 4;
    let pixel_count = (glyph_w * glyph_h) as usize;
    let mut data = Vec::new();
    for c in *b" Aa0*" {
        for v in [i16::from(c), glyph_w, glyph_w, glyph_h, 0, glyph_h, 0, 0] {
            data.extend_from_slice(&v.to_be_bytes());
        }
        data.extend(std::iter::repeat_n(0x00u8, pixel_count));
        if pixel_count & 1 != 0 {
            data.push(0);
        }
    }
    let mut header = vec![0u8; 64];
    header[4..6].copy_from_slice(&ascent.to_be_bytes());
    header[6..8].copy_from_slice(&descent.to_be_bytes());
    header[8..10].copy_from_slice(&0i16.to_be_bytes());
    header[0x0c..0x10].copy_from_slice(&5i32.to_be_bytes());
    header[0x10..0x14].copy_from_slice(&64u32.to_be_bytes());
    header[0x14..0x18].copy_from_slice(&(data.len() as u32).to_be_bytes());
    header.extend_from_slice(&data);
    header
}

#[test]
fn m3_lobby_uses_scaled_fonts_and_player_padding() {
    use mandrake_dialogs::m3::lobby::{GASA, GASA_GAME};
    use mandrake_session::films::FilmGame;
    use mandrake_session::net::{BackLog, HOST_ID, Lobby, LobbyScreen};
    use mandrake_session::{FilmDetails, FrontEnd};

    let base = synthetic_m3_resources();
    let fonts: HashMap<FourCC, Vec<u8>> = [
        (FourCC(*b"m3s1"), encode_rendered_synthetic_font(10)),
        (FourCC(*b"m3s2"), encode_rendered_synthetic_font(12)),
        (FourCC(*b"m3s3"), encode_rendered_synthetic_font(15)),
        (FourCC(*b"m3s4"), encode_rendered_synthetic_font(19)),
        (FourCC(*b"m3s5"), encode_rendered_synthetic_font(24)),
        (FourCC(*b"m3s6"), encode_rendered_synthetic_font(30)),
    ]
    .into_iter()
    .collect();
    let mut dialogs_map: HashMap<FourCC, Vec<u8>> = [DIBA, NEMA, PLLI]
        .into_iter()
        .filter_map(|id| {
            let def = base.dialog(id)?;
            Some((id, encode_dialog(&def)))
        })
        .collect();
    dialogs_map.insert(
        GASA,
        encode_dialog(&DialogDefinition {
            version: 1,
            rect: Rect::new(81, 641, 651, 1562),
            items: vec![make_item(
                b"game",
                GASA_GAME,
                Rect::new(0, 0, 570, 921),
                b"",
            )],
        }),
    );

    let res = Resources::from_source(move |group, id| match &group.0 {
        b"font" => fonts.get(&id).cloned(),
        b"bina" => dialogs_map.get(&id).cloned(),
        b"stli" if id == FourCC(*b"ingo") => Some(b"0\r1\r%s\r%s\r\0".to_vec()),
        b"stli" if id == FourCC(*b"innn") => {
            Some(b"Body Count\rSteal the Bacon\rCapture the Flag\r\0".to_vec())
        }
        _ => None,
    });

    let mut dialogs = M3Dialogs::with_resources(res);
    let desc = GameDescription::read(&[0u8; 0x23e]).unwrap();
    let details = FilmDetails {
        name: Text(b"A".to_vec()),
        game: FilmGame {
            mode: 0,
            game_type: 13,
            options: 0,
            time_limit: 0,
            mesh: FourCC(*b"LM00"),
            difficulty: 2,
            captain: -1,
            planning_time: 0,
            flags: 0,
            build_number: 0,
            version_id: 0,
            plugins: Vec::new(),
            gameplay_version: M3_GAMEPLAY_VERSION as i16,
            version_of_id: 0,
            map_name: Some(Text(b"A".to_vec())),
            map_subtitle: None,
            players: Vec::new(),
            date: Text::default(),
            plugins_missing: false,
            plugins_present: true,
            art: None,
            art_plugins: Vec::new(),
            starting_locations: 2,
            preview_rgba: None,
            plugin_notice: None,
        },
    };
    let lobby = Lobby {
        host: true,
        owner: true,
        local_id: HOST_ID,
        players: Vec::new(),
        description: desc,
        chat: BackLog::default(),
        locked: false,
        can_start: true,
        host_controls: true,
        details: Some(details),
    };
    let replies = BackLog::default();
    let screen = Screen::Net(NetScreen::Lobby(LobbyScreen {
        lobby: &lobby,
        latencies: &[],
        replies: &replies,
        show_ping: true,
    }));

    let _ = dialogs.frame(&screen, &frame_input(50, &[], false));
    let _ = dialogs.frame(&screen, &frame_input(100, &[UiEvent::Text('A')], false));

    let plli_list = dialogs
        .stack()
        .find(PLLI)
        .expect("PLLI")
        .control(PLLI_LIST)
        .expect("PLLI_LIST")
        .list()
        .expect("player list");
    assert_eq!(plli_list.player_name_padding(), 4);
    assert_eq!(plli_list.line_height(), 24 + 8 + 4);

    let chat_log = dialogs
        .stack()
        .find(NEMA)
        .expect("NEMA")
        .control(NEMA_CHAT_LOG)
        .expect("NEMA_CHAT_LOG")
        .list()
        .expect("chat log");
    assert_eq!(chat_log.line_height(), 24 + 2);

    let canvas = dialogs.canvas();
    let nema = dialogs.stack().find(NEMA).expect("NEMA");
    let edit_rect = nema
        .control(NEMA_CHAT_EDIT)
        .expect("NEMA_CHAT_EDIT")
        .item
        .rect;
    let edit_bounds = Rect::new(
        nema.bounds().top + edit_rect.top,
        nema.bounds().left + edit_rect.left,
        nema.bounds().top + edit_rect.bottom,
        nema.bounds().left + edit_rect.right,
    );
    let text_rgb = (u32::from(m3::TEXT_COLOR[0] >> 8) << 16)
        | (u32::from(m3::TEXT_COLOR[1] >> 8) << 8)
        | u32::from(m3::TEXT_COLOR[2] >> 8);
    let mut edit_min_x = i32::MAX;
    let mut edit_max_x = i32::MIN;
    for y in edit_bounds.top..edit_bounds.bottom {
        for x in edit_bounds.left..edit_bounds.right {
            let px = canvas.pixels[(y * canvas.width + x) as usize] & 0x00ff_ffff;
            if px == text_rgb {
                edit_min_x = edit_min_x.min(x);
                edit_max_x = edit_max_x.max(x);
            }
        }
    }
    assert_eq!(
        edit_max_x - edit_min_x + 1,
        24,
        "NEMA_CHAT_EDIT should render using slot 4 (24px) font"
    );

    let gasa = dialogs.stack().find(GASA).expect("GASA");
    let game_rect = gasa.control(GASA_GAME).expect("GASA_GAME").item.rect;
    let game_bounds = Rect::new(
        gasa.bounds().top + game_rect.top,
        gasa.bounds().left + game_rect.left,
        gasa.bounds().top + game_rect.bottom,
        gasa.bounds().left + game_rect.right,
    );
    let mut white_rows = Vec::new();
    let mut game_min_x = i32::MAX;
    let mut game_max_x = i32::MIN;
    for y in game_bounds.top..game_bounds.bottom {
        let mut row_has_white = false;
        for x in game_bounds.left..game_bounds.right {
            let px = canvas.pixels[(y * canvas.width + x) as usize] & 0x00ff_ffff;
            if px == 0x00ff_ffff {
                row_has_white = true;
                game_min_x = game_min_x.min(x);
                game_max_x = game_max_x.max(x);
            }
        }
        if row_has_white {
            white_rows.push(y);
        }
    }
    assert_eq!(
        game_max_x - game_min_x + 1,
        24,
        "GASA_GAME should render using slot 4 (24px) font"
    );
    let line_starts: Vec<i32> = white_rows
        .iter()
        .copied()
        .enumerate()
        .filter(|&(i, y)| i == 0 || y != white_rows[i - 1] + 1)
        .map(|(_, y)| y)
        .collect();
    assert!(
        line_starts.len() >= 2,
        "expected at least 2 rendered lines in GASA_GAME, got {line_starts:?}"
    );
    assert_eq!(
        line_starts[1] - line_starts[0],
        24,
        "GASA_GAME line pitch should match slot 4 (24px) font"
    );
}
