use std::ffi::OsString;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MetaserverLaunchIntent<'a> {
    EnterRoom {
        room_id: i16,
    },
    HostGame {
        room_id: i16,
    },
    JoinGame {
        room_id: i16,
        host_user_id: Option<u32>,
        game_name: Option<&'a str>,
    },
}

pub fn build_metaserver_room_args(room_id: i16) -> Vec<OsString> {
    vec![
        OsString::from("--metaserver-room"),
        OsString::from(room_id.to_string()),
    ]
}

pub fn build_metaserver_host_args(room_id: i16) -> Vec<OsString> {
    vec![
        OsString::from("--metaserver-room"),
        OsString::from(room_id.to_string()),
        OsString::from("--metaserver-host-game"),
    ]
}

pub fn build_metaserver_join_args(
    room_id: i16,
    host_user_id: Option<u32>,
    game_name: Option<&str>,
) -> Vec<OsString> {
    let mut args = build_metaserver_room_args(room_id);
    if let Some(uid) = host_user_id.filter(|&id| id > 0) {
        args.push(OsString::from("--metaserver-join-host"));
        args.push(OsString::from(uid.to_string()));
    }
    if let Some(name) = game_name.map(str::trim).filter(|s| !s.is_empty()) {
        args.push(OsString::from("--metaserver-join-game"));
        args.push(OsString::from(name));
    }
    args
}

pub fn build_metaserver_launch_args(intent: MetaserverLaunchIntent<'_>) -> Vec<OsString> {
    match intent {
        MetaserverLaunchIntent::EnterRoom { room_id } => build_metaserver_room_args(room_id),
        MetaserverLaunchIntent::HostGame { room_id } => build_metaserver_host_args(room_id),
        MetaserverLaunchIntent::JoinGame {
            room_id,
            host_user_id,
            game_name,
        } => build_metaserver_join_args(room_id, host_user_id, game_name),
    }
}
