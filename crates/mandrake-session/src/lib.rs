pub mod action;
pub mod catalog;
pub mod chat_commands;
pub mod films;
pub mod front_end;
pub mod m3;
pub mod m3_in_m2;
pub mod metaserver;
pub mod metaserver_scoring;
pub mod net;
pub mod net_game;
pub mod plugin_fetch;
pub mod progress;
pub mod report;
pub mod rules;
pub mod saves;
pub mod screen;
pub mod session;
#[cfg(test)]
#[path = "../../mandrake-common/tests/support/require_data.rs"]
pub(crate) mod test_data;
pub mod text;
pub mod tfl;

pub use action::{Action, GameEvent, GameStart, LevelStart, Request};
pub use catalog::Catalog;
pub use films::{FilmFile, FilmFolder, FilmGame, PreviewImage};
pub use front_end::{FrameInput, FrameOutput, FrontEnd, SoundCue, UiEvent, UiKey};
pub use mandrake_rec::saved_game::Snapshot;
pub use metaserver::{
    MetaserverAction, MetaserverConfig, MetaserverEvent, MetaserverPlugin, MetaserverRequest,
    MetaserverRoom, MetaserverScreen, MetaserverSession, MetaserverSessionEvent,
    MetaserverSettings, MetaserverStartupAction, MetaserverStartupTarget,
};
pub use net::{NetEvent, NetRequest, NetScreen};
pub use plugin_fetch::{
    MissingPluginSpec, PluginFetchConfirmItem, PluginFetchEvent, PluginFetchModal,
    PluginFetchSource,
};
pub use progress::Progress;
pub use report::{
    EpiloguePage, FilmPages, Graph, GraphLine, PostgameReport, RankRow, ReportSection, SectionKind,
};
pub use saves::{SaveFile, SaveFolder};
pub use screen::{
    Briefing, Cutscene, DeleteFilm, DeleteSave, Difficulty, FilmDetails, Films, Hints,
    INTRO_CUTSCENE, LevelEntry, Loading, MainMenu, MenuTrack, Narration, NewGame, Overlay, Paused,
    Postgame, PostgameExits, RenameFilm, Restoring, SaveDetails, SaveFilm, SaveGame, SavedGames,
    Screen,
};
pub use session::Session;
pub use text::Text;
