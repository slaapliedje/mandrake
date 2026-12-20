use std::path::PathBuf;

use mandrake_common::FourCC;
use mandrake_rec::header::MonsterInitializer;

use crate::films::FilmFolder;
use crate::net::{GameDescription, NetEvent, NetGameStart, NetRequest, NetSettings};
use crate::saves::{SaveFile, SaveFolder};
use crate::text::Text;

use crate::progress::Progress;
use crate::report::PostgameReport;

#[derive(Clone, PartialEq, Eq)]
pub enum Action {
    NewGame {
        all_levels: bool,
        include_secret: bool,
    },
    Tutorial,
    ReplayIntro,
    Quit,
    ChooseCampaign {
        index: usize,
        all_levels: bool,
        include_secret: bool,
    },
    ChooseLevel(FourCC),
    ChooseDifficulty(i16),
    StartLevel,
    Cancel,
    BriefingDone,
    OpenPause,
    Resume,
    OpenHints,
    CloseHints,
    SetShowHints(bool),
    SetHintIndex(i16),
    RestartLevel,
    QuitToMenu,
    NextLevel,
    SkipLevel,
    NarrationDone,
    OpenFilms,
    ChooseFilm(usize),
    ViewFilm,
    ReplayLastFilm,
    CloseReport,
    SaveFilm,
    SaveFilmAs(Text),
    DeleteFilm,
    ConfirmDeleteFilm,
    RenameFilm,
    RenameFilmAs(Text),
    CloseNotice,
    OpenSavedGames,
    ChooseSave(usize),
    OpenSave,
    DeleteSave,
    ConfirmDeleteSave,
    SaveGame,
    LoadNetSave,
    ClearNetSave,
    SaveGameAs(Text),
    ReplaceSave,
    LastSavedGame,
    Quicksave,
    Ok,
    ReloadPlugins,
    FindMissingPlugins,
    ConfirmPluginFetch,
    CancelPluginFetch,
    DismissPluginFetchNotice,
    Multiplayer,
    SetNetPlayer {
        name: Text,
        team: Text,
        icon: u16,
        colors: [u16; 8],
    },
    ChooseOther,
    ChooseMetaserver,
    HostGame {
        name: Text,
        password: Text,
        port: u16,
    },
    JoinByAddress {
        address: Text,
        password: Text,
    },
    JoinLanGame {
        address: Text,
        password: Text,
    },
    SetReady(bool),
    OpenOptions,
    SetGameOptions(Box<GameDescription>),
    SelectTflPlugin(u32),
    SetGamePassword(Text),
    StartNetGame,
    LobbyChat(Text),
    LobbyChatTo(crate::net::ChatTo, Text),
    ChatCommand(crate::chat_commands::DotCommand),
    TeamButton(Option<i32>),
    TeamKick(i32),
    TeamLock,
    Kick(i32),
    Lock(bool),
    Leave,
    RestartNetGame,
    SaveReplay {
        name: Text,
    },
    SetTradeCounts(Vec<i16>),
}

impl std::fmt::Debug for Action {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NewGame {
                all_levels,
                include_secret,
            } => f
                .debug_struct("NewGame")
                .field("all_levels", all_levels)
                .field("include_secret", include_secret)
                .finish(),
            Self::Tutorial => f.write_str("Tutorial"),
            Self::ReplayIntro => f.write_str("ReplayIntro"),
            Self::Quit => f.write_str("Quit"),
            Self::ChooseCampaign {
                index,
                all_levels,
                include_secret,
            } => f
                .debug_struct("ChooseCampaign")
                .field("index", index)
                .field("all_levels", all_levels)
                .field("include_secret", include_secret)
                .finish(),
            Self::ChooseLevel(mesh) => f.debug_tuple("ChooseLevel").field(mesh).finish(),
            Self::ChooseDifficulty(diff) => f.debug_tuple("ChooseDifficulty").field(diff).finish(),
            Self::StartLevel => f.write_str("StartLevel"),
            Self::Cancel => f.write_str("Cancel"),
            Self::BriefingDone => f.write_str("BriefingDone"),
            Self::OpenPause => f.write_str("OpenPause"),
            Self::Resume => f.write_str("Resume"),
            Self::OpenHints => f.write_str("OpenHints"),
            Self::CloseHints => f.write_str("CloseHints"),
            Self::SetShowHints(show) => f.debug_tuple("SetShowHints").field(show).finish(),
            Self::SetHintIndex(idx) => f.debug_tuple("SetHintIndex").field(idx).finish(),
            Self::RestartLevel => f.write_str("RestartLevel"),
            Self::QuitToMenu => f.write_str("QuitToMenu"),
            Self::NextLevel => f.write_str("NextLevel"),
            Self::SkipLevel => f.write_str("SkipLevel"),
            Self::NarrationDone => f.write_str("NarrationDone"),
            Self::OpenFilms => f.write_str("OpenFilms"),
            Self::ChooseFilm(idx) => f.debug_tuple("ChooseFilm").field(idx).finish(),
            Self::ViewFilm => f.write_str("ViewFilm"),
            Self::ReplayLastFilm => f.write_str("ReplayLastFilm"),
            Self::CloseReport => f.write_str("CloseReport"),
            Self::SaveFilm => f.write_str("SaveFilm"),
            Self::SaveFilmAs(name) => f.debug_tuple("SaveFilmAs").field(name).finish(),
            Self::DeleteFilm => f.write_str("DeleteFilm"),
            Self::ConfirmDeleteFilm => f.write_str("ConfirmDeleteFilm"),
            Self::RenameFilm => f.write_str("RenameFilm"),
            Self::RenameFilmAs(name) => f.debug_tuple("RenameFilmAs").field(name).finish(),
            Self::CloseNotice => f.write_str("CloseNotice"),
            Self::OpenSavedGames => f.write_str("OpenSavedGames"),
            Self::ChooseSave(idx) => f.debug_tuple("ChooseSave").field(idx).finish(),
            Self::OpenSave => f.write_str("OpenSave"),
            Self::DeleteSave => f.write_str("DeleteSave"),
            Self::ConfirmDeleteSave => f.write_str("ConfirmDeleteSave"),
            Self::SaveGame => f.write_str("SaveGame"),
            Self::LoadNetSave => f.write_str("LoadNetSave"),
            Self::ClearNetSave => f.write_str("ClearNetSave"),
            Self::SaveGameAs(name) => f.debug_tuple("SaveGameAs").field(name).finish(),
            Self::ReplaceSave => f.write_str("ReplaceSave"),
            Self::LastSavedGame => f.write_str("LastSavedGame"),
            Self::Quicksave => f.write_str("Quicksave"),
            Self::Ok => f.write_str("Ok"),
            Self::ReloadPlugins => f.write_str("ReloadPlugins"),
            Self::FindMissingPlugins => f.write_str("FindMissingPlugins"),
            Self::ConfirmPluginFetch => f.write_str("ConfirmPluginFetch"),
            Self::CancelPluginFetch => f.write_str("CancelPluginFetch"),
            Self::DismissPluginFetchNotice => f.write_str("DismissPluginFetchNotice"),
            Self::Multiplayer => f.write_str("Multiplayer"),
            Self::SetNetPlayer {
                name,
                team,
                icon,
                colors,
            } => f
                .debug_struct("SetNetPlayer")
                .field("name", name)
                .field("team", team)
                .field("icon", icon)
                .field("colors", colors)
                .finish(),
            Self::ChooseOther => f.write_str("ChooseOther"),
            Self::ChooseMetaserver => f.write_str("ChooseMetaserver"),
            Self::HostGame {
                name,
                password: _,
                port,
            } => f
                .debug_struct("HostGame")
                .field("name", name)
                .field("password", &"<REDACTED>")
                .field("port", port)
                .finish(),
            Self::JoinByAddress {
                address,
                password: _,
            } => f
                .debug_struct("JoinByAddress")
                .field("address", address)
                .field("password", &"<REDACTED>")
                .finish(),
            Self::JoinLanGame {
                address,
                password: _,
            } => f
                .debug_struct("JoinLanGame")
                .field("address", address)
                .field("password", &"<REDACTED>")
                .finish(),
            Self::SetReady(ready) => f.debug_tuple("SetReady").field(ready).finish(),
            Self::OpenOptions => f.write_str("OpenOptions"),
            Self::SetGameOptions(desc) => f.debug_tuple("SetGameOptions").field(desc).finish(),
            Self::SelectTflPlugin(checksum) => {
                f.debug_tuple("SelectTflPlugin").field(checksum).finish()
            }
            Self::SetGamePassword(_) => f
                .debug_tuple("SetGamePassword")
                .field(&"<REDACTED>")
                .finish(),
            Self::StartNetGame => f.write_str("StartNetGame"),
            Self::LobbyChat(text) => f.debug_tuple("LobbyChat").field(text).finish(),
            Self::LobbyChatTo(to, text) => {
                f.debug_tuple("LobbyChatTo").field(to).field(text).finish()
            }
            Self::ChatCommand(cmd) => f.debug_tuple("ChatCommand").field(cmd).finish(),
            Self::TeamButton(id) => f.debug_tuple("TeamButton").field(id).finish(),
            Self::TeamKick(id) => f.debug_tuple("TeamKick").field(id).finish(),
            Self::TeamLock => f.write_str("TeamLock"),
            Self::Kick(id) => f.debug_tuple("Kick").field(id).finish(),
            Self::Lock(locked) => f.debug_tuple("Lock").field(locked).finish(),
            Self::Leave => f.write_str("Leave"),
            Self::RestartNetGame => f.write_str("RestartNetGame"),
            Self::SaveReplay { name } => f.debug_struct("SaveReplay").field("name", name).finish(),
            Self::SetTradeCounts(counts) => f.debug_tuple("SetTradeCounts").field(counts).finish(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Request {
    LoadGame(GameStart),
    BeginPlay,
    SetPaused(bool),
    DropGame,
    SaveProgress(Progress),
    ListFilms,
    ListSaves,
    SaveFilm {
        name: Text,
    },
    DeleteFilm {
        file_name: Vec<u8>,
    },
    DeleteSave {
        file_name: Vec<u8>,
    },
    RenameFilm {
        file_name: Vec<u8>,
        name: Text,
    },
    TakeSnapshot,
    SaveGame {
        name: Text,
    },
    Autosave,
    Quicksave,
    PlayCutscene {
        name: String,
    },
    Exit,
    Net(NetRequest),
    SaveNetPlayer(NetSettings),
    DescribeNetGame(Box<crate::films::FilmGame>),
    NetChatTo(crate::net::ChatTo, Text),
    ReloadPlugins,
    ResolveMissingPlugins {
        source: crate::plugin_fetch::PluginFetchSource,
        explicit: bool,
        plugins: Vec<crate::plugin_fetch::MissingPluginSpec>,
    },
    StartPluginFetch {
        source: crate::plugin_fetch::PluginFetchSource,
        items: Vec<crate::plugin_fetch::PluginFetchConfirmItem>,
    },
    CancelPluginFetch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LevelStart {
    NewGame,
    #[default]
    ChangeMap,
    Restart,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GameStart {
    pub start: LevelStart,
    pub mesh: FourCC,
    pub difficulty: i16,
    pub plugins: Vec<String>,
    pub veterans: Vec<MonsterInitializer>,
    pub reset_rankings: bool,
    pub film: Option<PathBuf>,
    pub restore: bool,
    pub net: Option<NetGameStart>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum GameEvent {
    Loaded,
    LoadFailed(String),
    LoadingProgress {
        name: Option<crate::Text>,
        fraction: i16,
        visible: bool,
    },
    MissionAdvanced(u32),
    MapOver {
        report: PostgameReport,
        veterans: Vec<MonsterInitializer>,
    },
    FilmsListed(FilmFolder),
    SavesListed(SaveFolder),
    Restoring {
        ticks: u32,
    },
    FilmSaved(Option<Vec<u8>>),
    FilmRenamed(Vec<u8>),
    Snapshot(mandrake_rec::saved_game::Snapshot),
    GameSaved(Option<SaveFile>),
    IntroFound(bool),
    CutsceneOver,
    Net(NetEvent),
    PluginFetch(crate::plugin_fetch::PluginFetchEvent),
}

#[cfg(test)]
mod debug_redaction_tests {
    use super::*;

    #[test]
    fn action_debug_redacts_passwords() {
        let secret = "netsecret99";
        let secret_bytes = secret.as_bytes();
        let actions = [
            Action::HostGame {
                name: Text(b"Arena".to_vec()),
                password: Text(secret_bytes.to_vec()),
                port: 3453,
            },
            Action::JoinByAddress {
                address: Text(b"127.0.0.1:3453".to_vec()),
                password: Text(secret_bytes.to_vec()),
            },
            Action::JoinLanGame {
                address: Text(b"127.0.0.1:3453".to_vec()),
                password: Text(secret_bytes.to_vec()),
            },
            Action::SetGamePassword(Text(secret_bytes.to_vec())),
        ];
        for action in actions {
            let rendered = format!("{action:?}");
            assert!(rendered.contains("<REDACTED>"), "{rendered}");
            assert!(!rendered.contains(secret), "{rendered}");
            assert!(
                !rendered.contains(&format!("{secret_bytes:?}")),
                "{rendered}"
            );
        }
    }
}
