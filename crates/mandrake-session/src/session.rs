use std::path::PathBuf;

use mandrake_common::FourCC;
use mandrake_rec::header::MonsterInitializer;

use crate::action::{Action, GameEvent, GameStart, LevelStart, Request};
use crate::catalog::{Catalog, Level};
use crate::films::{self, FilmFile, FilmFolder};
use crate::progress::Progress;
use crate::report::PostgameReport;
use crate::rules::{self, PostgameChoice, PostgameRule};
use crate::saves::{self, SaveFile, SaveFolder};
use crate::screen::{
    Briefing, Cutscene, DeleteFilm, DeleteSave, FilmDetails, Films, ForcedGameplay, Hints,
    INTRO_CUTSCENE, Loading, MainMenu, Narration, NewGame, Overlay, Paused, Postgame, RenameFilm,
    Restoring, SaveDetails, SaveFilm, SaveGame, SavedGames, Screen,
};
#[path = "m3_flow.rs"]
mod m3_flow;
#[path = "net_flow.rs"]
mod net_flow;
#[path = "solo_flow.rs"]
mod solo_flow;
#[path = "tfl_flow.rs"]
mod tfl_flow;

pub const RESTORE_TICKS_PER_STEP: u32 = 0x708;

fn save_details_of(save: &SaveFile) -> SaveDetails {
    SaveDetails {
        level: save.game.map_name.clone().unwrap_or_default(),
        level_date: save.game.map_subtitle.clone().unwrap_or_default(),
        save_date: save.date.clone(),
        difficulty: Some(save.game.difficulty),
    }
}

#[derive(Debug)]
pub struct Session {
    catalog: Catalog,
    progress: Progress,
    main_menu: MainMenu,
    state: State,
    game: GameSetup,
    veterans: Vec<MonsterInitializer>,
    veterans_backup: Vec<MonsterInitializer>,
    reset_rankings: bool,
    net_load: Option<GameStart>,
    mission_advances: u32,
    requests: Vec<Request>,
    progress_changed: bool,
    films: FilmFolder,
    film_row: Option<usize>,
    saves: SaveFolder,
    restoring: (crate::text::Text, u32),
    save_film_wanted: bool,
    film_saved: Option<Vec<u8>>,
    film_deleted: Option<usize>,
    renamed_tags: Vec<(Vec<u8>, crate::text::Text)>,
    rename_tag_name: Option<crate::text::Text>,
    last_saved: Option<SaveFile>,
    last_saved_deleted: Option<mandrake_common::FourCC>,
    last_saved_gone: bool,
    autosave_next: bool,
    networking: Option<Box<crate::net::Networking>>,
    net: Option<net_flow::NetGame>,
    metaserver: Option<crate::metaserver::MetaserverSession>,
    pending_metaserver_startup_target: Option<crate::metaserver::MetaserverStartupTarget>,
    show_ping: bool,
    game_kind: crate::net::GameKind,
    tfl_data: crate::net::DataChecksums,
    tfl_private_checksum: u32,
    tfl_external_plugins: Vec<crate::net::TflExternalPlugin>,
    m3_foundation_checksum: Option<u32>,
    tfl: Option<Box<crate::tfl::TflGame>>,
    m3: Option<Box<crate::m3::M3Game>>,
    m3_in_m2_enabled: bool,
    m3_in_m2_catalog: Option<mandrake_m3_in_m2::M3MapsetCatalog>,
    plugin_auto_fetch: bool,
    plugin_fetch: Option<crate::plugin_fetch::PluginFetchModal>,
    checked_missing_plugins: Vec<crate::plugin_fetch::MissingPluginSpec>,
    pending_film_resume: Option<PathBuf>,
    refreshed_installed_plugins: Vec<crate::net::Plugin>,
}

#[derive(Debug)]
struct GameSetup {
    mesh: Option<FourCC>,
    plugin_checksum: i32,
    difficulty: i16,
    plugins: Vec<String>,
    film: Option<PathBuf>,
    restore: bool,
    start: LevelStart,
    net: Option<crate::net::NetGameStart>,
}

impl Default for GameSetup {
    fn default() -> Self {
        Self {
            mesh: None,
            plugin_checksum: -1,
            difficulty: 0,
            plugins: Vec::new(),
            film: None,
            restore: false,
            start: LevelStart::default(),
            net: None,
        }
    }
}

impl GameSetup {
    fn can_save_game(&self) -> bool {
        self.film.is_none() && self.net.is_none() && self.mesh != Some(rules::TUTORIAL)
    }
}

static HIDDEN_LOADING: Loading = Loading {
    name: crate::Text(Vec::new()),
    fraction: 0,
    visible: false,
};

#[derive(Debug)]
enum State {
    MainMenu,
    NewGame(NewGame),
    Briefing(Briefing),
    Loading(Loading),
    Playing(Option<OpenOverlay>),
    CampaignEnd(Narration, AfterMap),
    Postgame(AfterMap),
    Films(Films),
    FilmReport(PostgameReport),
    SavedGames(SavedGames),
    Restoring(Restoring),
    Cutscene(Cutscene, AfterFilm),
    Net(net_flow::NetState),
    Quit,
}

#[derive(Debug)]
enum AfterFilm {
    MainMenu,
    Load,
    Show(Box<State>),
    Tfl(crate::tfl::AfterMovie),
    M3(crate::m3::M3AfterCutscene),
}

#[derive(Debug)]
enum OpenOverlay {
    Hints(Hints),
    Paused(Paused),
    SaveGame(SaveGame),
    SavedGames(SavedGames),
    NewGame(NewGame),
    UnitTrading(crate::screen::UnitTrading),
}

#[derive(Debug)]
pub(crate) struct AfterMap {
    screen: Postgame,
    next_mesh: Option<FourCC>,
    skip_mesh: Option<FourCC>,
    network: Option<net_flow::NetEpilogue>,
}

impl Session {
    pub fn new(catalog: Catalog, progress: Progress) -> Self {
        let main_menu = MainMenu {
            new_game: true,
            tutorial: true,
            multiplayer: false,
            saved_games: false,
            films: false,
            intro: false,
            preferences: false,
            music: catalog.menu_music.clone(),
        };
        let game = GameSetup {
            difficulty: progress.difficulty,
            ..GameSetup::default()
        };
        Self {
            catalog,
            progress,
            main_menu,
            state: State::MainMenu,
            game,
            veterans: Vec::new(),
            veterans_backup: Vec::new(),
            reset_rankings: false,
            net_load: None,
            mission_advances: 0,
            requests: Vec::new(),
            progress_changed: false,
            films: FilmFolder::default(),
            film_row: None,
            saves: SaveFolder::default(),
            restoring: Default::default(),
            save_film_wanted: false,
            film_saved: None,
            film_deleted: None,
            renamed_tags: Vec::new(),
            rename_tag_name: None,
            last_saved: None,
            last_saved_deleted: None,
            last_saved_gone: false,
            autosave_next: false,
            networking: None,
            net: None,
            metaserver: None,
            pending_metaserver_startup_target: None,
            show_ping: true,
            game_kind: crate::net::GameKind::Myth2,
            tfl_data: [0, mandrake_net::tfl::NO_PLUGIN],
            tfl_private_checksum: mandrake_net::tfl::NO_PLUGIN,
            tfl_external_plugins: Vec::new(),
            m3_foundation_checksum: None,
            tfl: None,
            m3: None,
            m3_in_m2_enabled: false,
            m3_in_m2_catalog: None,
            plugin_auto_fetch: false,
            plugin_fetch: None,
            checked_missing_plugins: Vec::new(),
            pending_film_resume: None,
            refreshed_installed_plugins: Vec::new(),
        }
    }

    pub fn set_plugin_auto_fetch(&mut self, enabled: bool) {
        self.plugin_auto_fetch = enabled;
        if let Some(ms) = &mut self.metaserver {
            ms.set_auto_fetch_plugins(enabled);
        }
        self.recompute_metaserver_compatibility();
    }

    pub fn plugin_auto_fetch(&self) -> bool {
        self.plugin_auto_fetch
    }

    pub fn plugin_fetch_modal(&self) -> Option<&crate::plugin_fetch::PluginFetchModal> {
        self.plugin_fetch.as_ref()
    }

    pub fn refresh_plugins(&mut self, mut catalog: Catalog, installed: Vec<crate::net::Plugin>) {
        if matches!(
            self.state,
            State::Loading(_) | State::Playing(_) | State::Restoring(_)
        ) {
            tracing::warn!(
                screen = self.state.name(),
                "session: ignoring plugin refresh while a map or load is active"
            );
            return;
        }
        if self.m3_in_m2_enabled {
            catalog.replace_m3_mapsets(self.m3_in_m2_catalog.as_ref());
        }
        let previous_new_game = if let State::NewGame(current) = &self.state {
            let previous_checksum = self
                .catalog
                .campaigns
                .get(current.campaign)
                .map(|c| c.checksum);
            Some((previous_checksum, current.level, current.difficulty))
        } else {
            None
        };
        self.catalog = catalog;
        self.main_menu.music = self.catalog.menu_music.clone();
        self.refreshed_installed_plugins = installed.clone();
        self.net_plugins_refreshed(installed);
        if let Some((previous_checksum, previous_level, difficulty)) = previous_new_game {
            let mut next = self.new_game_dialog(false, false);
            if let Some(checksum) = previous_checksum
                && let Some(idx) = self
                    .catalog
                    .campaigns
                    .iter()
                    .position(|c| c.checksum == checksum)
            {
                next.campaign = idx;
                self.fill_level_list(&mut next, previous_level, false, false);
            }
            if usize::try_from(difficulty).is_ok_and(|d| d < next.difficulties.len()) {
                next.difficulty = difficulty;
            }
            self.state = State::NewGame(next);
        }
        if self.main_menu.films || matches!(self.state, State::Films(_)) {
            self.requests.push(Request::ListFilms);
        }
        if self.main_menu.saved_games || matches!(self.state, State::SavedGames(_)) {
            self.requests.push(Request::ListSaves);
        }
    }

    pub fn set_m3_in_m2(
        &mut self,
        enabled: bool,
        catalog: Option<mandrake_m3_in_m2::M3MapsetCatalog>,
    ) {
        self.m3_in_m2_enabled = enabled;
        if enabled {
            self.catalog.replace_m3_mapsets(catalog.as_ref());
            self.m3_in_m2_catalog = catalog;
        } else {
            self.catalog.replace_m3_mapsets(None);
            self.m3_in_m2_catalog = None;
        }
        self.refresh_open_game_options_mapsets();
        self.recompute_metaserver_compatibility();
    }

    pub fn m3_in_m2_enabled(&self) -> bool {
        self.m3_in_m2_enabled
    }

    pub fn m3_in_m2_catalog(&self) -> Option<&mandrake_m3_in_m2::M3MapsetCatalog> {
        self.m3_in_m2_catalog.as_ref()
    }

    pub fn set_tfl(&mut self, data: crate::net::DataChecksums) {
        self.game_kind = crate::net::GameKind::Tfl;
        self.tfl_data = data;
        self.tfl_private_checksum = data[1];
        self.recompute_metaserver_compatibility();
    }

    pub fn set_tfl_external_plugins(&mut self, plugins: Vec<crate::net::TflExternalPlugin>) {
        self.tfl_external_plugins = plugins.clone();
        if let Some(tfl) = self.tfl.as_mut() {
            tfl.external_plugins = plugins;
        }
        self.recompute_metaserver_compatibility();
    }

    pub fn tfl_external_plugins(&self) -> &[crate::net::TflExternalPlugin] {
        &self.tfl_external_plugins
    }

    pub fn tfl_data(&self) -> crate::net::DataChecksums {
        self.tfl_data
    }

    pub(super) fn tfl_plugin_entries(&self) -> Vec<crate::net::Plugin> {
        if self.tfl_external_plugins.is_empty() {
            return Vec::new();
        }
        let mut entries = Vec::with_capacity(self.tfl_external_plugins.len() + 1);
        entries.push(crate::net::Plugin {
            checksum: self.tfl_private_checksum,
            name: crate::net::TFL_NO_PLUGIN_LABEL.to_vec(),
            url: Vec::new(),
        });
        for plugin in &self.tfl_external_plugins {
            entries.push(crate::net::Plugin {
                checksum: plugin.checksum,
                name: mandrake_common::mac_roman::encode(&plugin.name),
                url: Vec::new(),
            });
        }
        entries
    }

    pub fn set_m3_net(&mut self, foundation_checksum: u32) {
        self.game_kind = crate::net::GameKind::Myth3;
        self.m3_foundation_checksum = Some(foundation_checksum);
        self.recompute_metaserver_compatibility();
    }

    pub fn set_m3_net_catalog(
        &mut self,
        foundation_checksum: u32,
        net_mapsets: Vec<crate::catalog::Campaign>,
        net_max_teams: Vec<crate::catalog::MaxTeams>,
    ) {
        self.set_m3_net(foundation_checksum);
        self.catalog.net_mapsets = net_mapsets;
        self.catalog.net_max_teams = net_max_teams;
    }

    pub fn game_kind(&self) -> crate::net::GameKind {
        self.game_kind
    }

    pub fn briefing_preload_game(&self) -> Option<GameStart> {
        if self.tfl.is_some()
            || self.m3.is_some()
            || self.net_load.is_some()
            || self.game.net.is_some()
            || self.game.film.is_some()
        {
            return None;
        }
        let pregame = match &self.state {
            State::Briefing(_) | State::Cutscene(_, AfterFilm::Load) => true,
            State::Cutscene(_, AfterFilm::Show(inner)) => {
                matches!(inner.as_ref(), State::Briefing(_))
            }
            _ => false,
        };
        pregame.then(|| self.solo_game_start()).flatten()
    }

    pub fn screen(&self) -> Screen<'_> {
        if let State::Playing(_) = &self.state
            && let Some(r) = self.net.as_ref().and_then(net_flow::NetGame::restoring)
        {
            return Screen::Restoring(r);
        }
        match &self.state {
            State::MainMenu => Screen::MainMenu(&self.main_menu),
            State::NewGame(new_game) => Screen::NewGame(new_game),
            State::Briefing(briefing) => Screen::Briefing(briefing),
            State::Loading(loading) => Screen::Loading(loading),
            State::Playing(overlay) => Screen::Playing {
                overlay: overlay.as_ref().map(|overlay| match overlay {
                    OpenOverlay::Hints(hints) => Overlay::Hints(hints),
                    OpenOverlay::Paused(paused) => Overlay::Paused(paused),
                    OpenOverlay::SaveGame(prompt) => Overlay::SaveGame(prompt),
                    OpenOverlay::SavedGames(saves) => Overlay::SavedGames(saves),
                    OpenOverlay::NewGame(new_game) => Overlay::NewGame(new_game),
                    OpenOverlay::UnitTrading(trading) => Overlay::UnitTrading(trading),
                }),
            },
            State::CampaignEnd(narration, _) => Screen::CampaignEnd(narration),
            State::Postgame(after) if after.network.is_some_and(|e| e.hidden()) => {
                Screen::Loading(&HIDDEN_LOADING)
            }
            State::Postgame(after) => Screen::Postgame(&after.screen),
            State::Films(films) => Screen::Films(films),
            State::FilmReport(report) => Screen::FilmReport(report),
            State::SavedGames(saves) => Screen::SavedGames(saves),
            State::Restoring(restoring) => Screen::Restoring(restoring),
            State::Cutscene(cutscene, _) => Screen::Cutscene(cutscene),
            State::Net(state) => {
                Screen::Net(net_flow::screen(state, self.net.as_ref(), self.show_ping))
            }
            State::Quit => Screen::Quit,
        }
    }

    pub fn act(&mut self, action: Action) {
        if self.plugin_fetch.is_some() {
            self.plugin_fetch_act(action);
            self.save_progress_if_changed();
            return;
        }
        if self.m3.is_some() {
            if self.m3_networked(Some(&action)) {
                self.myth2_act(action);
                self.m3_after_network();
                return;
            }
            self.m3_act(action);
            self.save_progress_if_changed();
            return;
        }
        let tfl_net = self.tfl.is_some() && self.tfl_networked(Some(&action));
        if self.tfl.is_some() && !tfl_net {
            self.tfl_act(action);
            self.save_progress_if_changed();
            return;
        }
        if tfl_net {
            self.myth2_act(action);
            self.tfl_after_network();
            return;
        }
        self.myth2_act(action);
    }

    fn myth2_act(&mut self, action: Action) {
        let Some(action) = self.net_act(action) else {
            self.save_progress_if_changed();
            return;
        };
        if action == Action::ReloadPlugins {
            if !matches!(
                self.state,
                State::Loading(_) | State::Playing(_) | State::Restoring(_) | State::Quit
            ) {
                self.requests.push(Request::ReloadPlugins);
            } else {
                tracing::debug!(screen = self.state.name(), "session: ignored ReloadPlugins");
            }
            self.save_progress_if_changed();
            return;
        }
        match &self.state {
            State::MainMenu => self.main_menu_act(action),
            State::NewGame(_) | State::Playing(Some(OpenOverlay::NewGame(_))) => {
                self.new_game_act(action);
            }
            State::Briefing(_) => match action {
                Action::BriefingDone => self.briefing_done(),
                action => tracing::debug!(?action, screen = "briefing", "session: ignored"),
            },
            State::Playing(Some(OpenOverlay::SaveGame(_))) => self.save_game_overlay_act(action),
            State::SavedGames(_) | State::Playing(Some(OpenOverlay::SavedGames(_))) => {
                self.saved_games_act(action);
            }
            State::Playing(_) => self.playing_act(action),
            State::CampaignEnd(..) => match action {
                Action::NarrationDone => {
                    let State::CampaignEnd(_, after) =
                        std::mem::replace(&mut self.state, State::MainMenu)
                    else {
                        unreachable!("matched above");
                    };
                    self.state = State::Postgame(after);
                    self.net_epilogue_opened();
                }
                action => tracing::debug!(?action, screen = "campaign end", "session: ignored"),
            },
            State::Postgame(_) => self.postgame_act(action),
            State::Films(_) => self.films_act(action),
            State::FilmReport(_) => match action {
                Action::CloseReport => self.state = State::MainMenu,
                action => tracing::debug!(?action, screen = "film report", "session: ignored"),
            },
            state => {
                tracing::debug!(?action, screen = state.name(), "session: ignored");
            }
        }
        self.save_progress_if_changed();
    }

    fn main_menu_act(&mut self, action: Action) {
        match action {
            Action::NewGame {
                all_levels,
                include_secret,
            } => self.open_new_game(all_levels, include_secret),
            Action::Tutorial => self.start_tutorial(),
            Action::OpenFilms if self.main_menu.films => {
                self.state = State::Films(Films::default());
                self.requests.push(Request::ListFilms);
            }
            Action::OpenSavedGames if self.main_menu.saved_games => {
                self.state = State::SavedGames(SavedGames::default());
                self.requests.push(Request::ListSaves);
            }
            Action::ReplayIntro if self.main_menu.intro => {
                self.play_cutscene(INTRO_CUTSCENE.to_owned(), AfterFilm::MainMenu);
            }
            Action::Quit => {
                self.state = State::Quit;
                self.requests.push(Request::Exit);
            }
            action => tracing::debug!(?action, screen = "main menu", "session: ignored"),
        }
    }

    fn new_game_act(&mut self, action: Action) {
        match (&mut self.state, action) {
            (
                State::NewGame(_) | State::Playing(Some(OpenOverlay::NewGame(_))),
                Action::ChooseCampaign {
                    index,
                    all_levels,
                    include_secret,
                },
            ) => self.choose_campaign(index, all_levels, include_secret),
            (
                State::NewGame(_) | State::Playing(Some(OpenOverlay::NewGame(_))),
                Action::ChooseLevel(mesh),
            ) => self.choose_level(mesh),
            (
                State::NewGame(new_game) | State::Playing(Some(OpenOverlay::NewGame(new_game))),
                Action::ChooseDifficulty(difficulty),
            ) => solo_flow::choose_difficulty(new_game, difficulty, "session"),
            (State::NewGame(_), Action::StartLevel) => self.start_new_game(),
            (State::Playing(Some(OpenOverlay::NewGame(new_game))), Action::StartLevel)
                if new_game.level.is_some() =>
            {
                self.requests.push(Request::DropGame);
                self.start_new_game();
            }
            (State::NewGame(_), Action::Cancel) => {
                self.remember_new_game_choices();
                self.set_last_saved(None);
                self.state = State::MainMenu;
            }
            (State::Playing(overlay @ Some(OpenOverlay::NewGame(_))), Action::Cancel) => {
                let Some(OpenOverlay::NewGame(new_game)) = overlay.take() else {
                    unreachable!("matched above");
                };
                self.remember_choices_of(&new_game);
                self.set_last_saved(None);
                self.requests.push(Request::SetPaused(false));
            }
            (State::Playing(Some(OpenOverlay::NewGame(_))), action) => {
                tracing::debug!(?action, "session: New Game is open over the game");
            }
            (state, action) => {
                tracing::debug!(?action, screen = state.name(), "session: ignored");
            }
        }
    }

    fn playing_act(&mut self, action: Action) {
        match (&mut self.state, action) {
            (State::Playing(overlay @ None), Action::OpenPause) => {
                let no_net_pause = self
                    .game
                    .net
                    .as_ref()
                    .is_some_and(|n| n.kind.commands().pause.is_none());
                let has_forced_end = self
                    .game
                    .net
                    .as_ref()
                    .is_some_and(|n| n.kind.commands().forced_end.is_some());
                let owner = self.net.as_ref().is_some_and(net_flow::NetGame::owner);
                let meta_died = self
                    .metaserver
                    .as_ref()
                    .is_some_and(crate::metaserver::MetaserverSession::connection_lost_in_game);
                *overlay = Some(OpenOverlay::Paused(Paused {
                    can_save: self.game.can_save_game()
                        || (self.game.net.is_some()
                            && self
                                .net
                                .as_ref()
                                .is_some_and(net_flow::NetGame::save_allowed)),
                    can_open: self.saves.any && self.game.net.is_none(),
                    can_revert: self.last_saved.is_some()
                        && self.game.film.is_none()
                        && self.game.net.is_none(),
                    can_restart: self.game.film.is_none() && self.game.net.is_none(),
                    replay: self.game.film.is_some(),
                    network: self.game.net.as_ref().map(|net| crate::screen::NetPause {
                        originator: net.host || owner,
                        rehost_items: (net.host || owner)
                            && has_forced_end
                            && !self.net.as_ref().is_some_and(net_flow::NetGame::game_over),
                        can_rehost: has_forced_end && !meta_died,
                    }),
                }));
                if !no_net_pause {
                    self.requests.push(Request::SetPaused(true));
                }
            }
            (State::Playing(None), Action::OpenHints) => self.open_hints(),
            (
                State::Playing(None | Some(OpenOverlay::Paused(_) | OpenOverlay::Hints(_))),
                Action::Quicksave,
            ) if self.game.can_save_game() => {
                self.requests.push(Request::Quicksave);
            }
            (State::Playing(Some(OpenOverlay::Paused(paused))), Action::OpenSavedGames)
                if paused.can_open =>
            {
                self.state = State::Playing(Some(OpenOverlay::SavedGames(SavedGames::default())));
                self.requests.push(Request::ListSaves);
            }
            (State::Playing(overlay @ Some(OpenOverlay::Hints(_))), Action::CloseHints) => {
                *overlay = None;
                self.requests.push(Request::SetPaused(false));
            }
            (State::Playing(Some(OpenOverlay::Hints(hints))), Action::SetShowHints(show)) => {
                hints.show_at_start = show;
                if self.progress.show_hints != show {
                    self.progress.show_hints = show;
                    self.progress_changed = true;
                }
            }
            (State::Playing(Some(OpenOverlay::Hints(_))), Action::SetHintIndex(index)) => {
                if self.progress.hint_index != index {
                    self.progress.hint_index = index;
                    self.progress_changed = true;
                }
            }
            (State::Playing(overlay @ Some(OpenOverlay::Paused(_))), Action::Resume) => {
                *overlay = None;
                if !self
                    .game
                    .net
                    .as_ref()
                    .is_some_and(|n| n.kind.commands().pause.is_none())
                {
                    self.requests.push(Request::SetPaused(false));
                }
            }
            (
                State::Playing(Some(OpenOverlay::Paused(paused))),
                action @ (Action::LastSavedGame | Action::RestartLevel),
            ) if paused
                .network
                .is_some_and(|n| n.rehost_items && n.can_rehost)
                && self
                    .game
                    .net
                    .as_ref()
                    .is_some_and(|n| n.kind.commands().forced_end.is_some()) =>
            {
                self.state = State::Playing(None);
                self.requests.push(Request::SetPaused(false));
                let kind = if action == Action::LastSavedGame {
                    2
                } else {
                    3
                };
                self.requests
                    .push(Request::Net(crate::net::NetRequest::ForceEnd(kind)));
            }
            (State::Playing(Some(OpenOverlay::Paused(paused))), Action::RestartLevel)
                if paused.can_restart =>
            {
                self.requests.push(Request::DropGame);
                self.restart_level();
            }
            (State::Playing(Some(OpenOverlay::Paused(paused))), Action::SaveGame)
                if paused.can_save =>
            {
                self.open_save_game();
            }
            (State::Playing(Some(OpenOverlay::Paused(paused))), Action::LastSavedGame)
                if paused.can_revert && self.last_saved_gone =>
            {
                self.revert_to_missing_save_in_game();
            }
            (State::Playing(Some(OpenOverlay::Paused(paused))), Action::LastSavedGame)
                if paused.can_revert =>
            {
                self.requests.push(Request::DropGame);
                self.revert_to_last_saved_game();
            }
            (State::Playing(Some(OpenOverlay::Paused(_))), Action::QuitToMenu) => {
                self.game.film = None;
                self.game.restore = false;
                self.requests.push(Request::DropGame);
                self.state = State::MainMenu;
            }
            (state, action) => {
                tracing::debug!(?action, screen = state.name(), "session: ignored");
            }
        }
    }

    pub(super) fn save_game_overlay_act(&mut self, action: Action) {
        let is_tfl = self.tfl.is_some();
        match (&mut self.state, action) {
            (State::Playing(Some(OpenOverlay::SaveGame(prompt))), Action::SaveGameAs(name))
                if prompt.replace.is_none() =>
            {
                self.save_game_as(name);
            }
            (State::Playing(Some(OpenOverlay::SaveGame(prompt))), Action::ReplaceSave) => {
                if let Some(name) = prompt.replace.take() {
                    self.save_game(name);
                }
            }
            (State::Playing(Some(OpenOverlay::SaveGame(prompt))), Action::Cancel)
                if prompt.replace.is_some() =>
            {
                prompt.replace = None;
            }
            (State::Playing(overlay @ Some(OpenOverlay::SaveGame(_))), Action::Cancel) => {
                *overlay = None;
                if !is_tfl {
                    self.requests.push(Request::SetPaused(false));
                }
            }
            (State::Playing(Some(OpenOverlay::SaveGame(_))), action) => {
                tracing::debug!(?action, "session: Save Game's prompt is open");
            }
            _ => {}
        }
    }

    fn postgame_act(&mut self, action: Action) {
        match (&mut self.state, action) {
            (State::Postgame(after), Action::SaveFilmAs(name))
                if after.screen.save_film.is_some() =>
            {
                self.save_film_as(name);
            }
            (State::Postgame(after), Action::Cancel) if after.screen.save_film.is_some() => {
                after.screen.save_film = None;
            }
            (State::Postgame(after), _) if after.screen.save_film.is_some() => {
                tracing::debug!("session: the Save Film prompt is open");
            }
            (State::Postgame(after), Action::SaveFilm) if after.screen.exits.save_film => {
                self.want_save_film();
            }
            (State::Postgame(after), Action::NextLevel) if after.screen.exits.next => {
                let mesh = after.next_mesh;
                self.autosave_next = mesh.is_some();
                self.change_level(mesh);
            }
            (State::Postgame(after), Action::SkipLevel) if after.screen.exits.skip => {
                let mesh = after.skip_mesh;
                self.change_level(mesh);
            }
            (State::Postgame(after), Action::RestartLevel) if after.screen.exits.restart => {
                self.restart_level();
            }
            (State::Postgame(after), Action::LastSavedGame) if after.screen.exits.last_saved => {
                self.revert_to_last_saved_game();
            }
            (State::Postgame(_), Action::QuitToMenu) => self.state = State::MainMenu,
            (state, action) => {
                tracing::debug!(?action, screen = state.name(), "session: ignored");
            }
        }
    }

    fn films_act(&mut self, action: Action) {
        match (&mut self.state, action) {
            (State::Films(films), Action::SaveFilmAs(name)) if films.save_film.is_some() => {
                self.save_film_as(name);
            }
            (State::Films(films), Action::Cancel) if films.save_film.is_some() => {
                films.save_film = None;
            }
            (State::Films(films), _) if films.save_film.is_some() => {
                tracing::debug!("session: the Save Film prompt is open");
            }
            (State::Films(films), Action::ConfirmDeleteFilm) if films.delete_film.is_some() => {
                self.delete_film();
            }
            (State::Films(films), Action::Cancel) if films.delete_film.is_some() => {
                films.delete_film = None;
            }
            (State::Films(films), _) if films.delete_film.is_some() => {
                tracing::debug!("session: Delete Film's question is open");
            }
            (State::Films(films), Action::CloseNotice)
                if films.rename_film.as_ref().is_some_and(|r| r.exists) =>
            {
                if let Some(prompt) = &mut films.rename_film {
                    prompt.exists = false;
                }
            }
            (State::Films(films), _) if films.rename_film.as_ref().is_some_and(|r| r.exists) => {
                tracing::debug!("session: the notice over Rename Film is open");
            }
            (State::Films(films), Action::RenameFilmAs(name)) if films.rename_film.is_some() => {
                self.rename_film_as(&name);
            }
            (State::Films(films), Action::Cancel) if films.rename_film.is_some() => {
                films.rename_film = None;
                self.renamed(None);
            }
            (State::Films(films), _) if films.rename_film.is_some() => {
                tracing::debug!("session: Rename Film's prompt is open");
            }
            (State::Films(films), Action::DeleteFilm) if films.delete => self.ask_delete_film(),
            (State::Films(films), Action::RenameFilm) if films.rename => self.open_rename_film(),
            (State::Films(films), Action::SaveFilm) if films.save_last => self.want_save_film(),
            (State::Films(_), Action::ChooseFilm(row)) => self.choose_film(Some(row)),
            (State::Films(films), Action::ViewFilm) if films.can_view && !films.find_plugins => {
                let row = films.selected;
                if let Some(film) = row.and_then(|row| self.films.films.get(row)).cloned() {
                    self.film_row = row;
                    self.play_film(&film);
                }
            }
            (State::Films(films), Action::ViewFilm) if films.can_view && films.find_plugins => {
                let row = films.selected;
                if let Some(film) = row.and_then(|row| self.films.films.get(row)).cloned() {
                    self.find_missing_film_plugins(row, &film);
                }
            }
            (State::Films(films), Action::FindMissingPlugins) if films.find_plugins => {
                let row = films.selected;
                if let Some(film) = row.and_then(|row| self.films.films.get(row)).cloned() {
                    self.find_missing_film_plugins(row, &film);
                }
            }
            (State::Films(films), Action::ReplayLastFilm) if films.last_film => {
                if let Some(film) = self.films.last.clone() {
                    self.play_film(&film);
                }
            }
            (State::Films(_), Action::Cancel) => self.state = State::MainMenu,
            (state, action) => {
                tracing::debug!(?action, screen = state.name(), "session: ignored");
            }
        }
    }

    pub(super) fn saved_games_act(&mut self, action: Action) {
        let Some(saves) = self.saved_games_mut() else {
            return;
        };
        let question = saves.delete_save.is_some();
        let (selected, can_open, delete) = (saves.selected, saves.can_open, saves.delete);
        match action {
            Action::ConfirmDeleteSave if question => self.delete_save(),
            Action::Cancel if question => {
                if let Some(saves) = self.saved_games_mut() {
                    saves.delete_save = None;
                }
            }
            _ if question => tracing::debug!("session: Delete's question is open"),
            Action::DeleteSave if delete => self.ask_delete_save(),
            Action::ChooseSave(row) => self.choose_save(Some(row)),
            Action::OpenSave if selected.is_none() => self.leave_saved_games(),
            Action::OpenSave if can_open => {
                if let Some(save) = selected.and_then(|row| self.saves.saves.get(row)).cloned() {
                    if matches!(self.state, State::Playing(_)) {
                        self.requests.push(Request::DropGame);
                    }
                    if self.m3.is_some() {
                        self.m3_continue_saved_game(&save);
                    } else if self.tfl.is_some() {
                        self.tfl_continue_saved_game(&save);
                    } else {
                        self.continue_saved_game(&save);
                    }
                }
            }
            Action::Cancel => self.leave_saved_games(),
            action => tracing::debug!(?action, "session: Saved Games is open"),
        }
    }

    pub fn game_event(&mut self, event: GameEvent) {
        if let GameEvent::PluginFetch(fetch_event) = event {
            self.handle_plugin_fetch_event(fetch_event);
            self.save_progress_if_changed();
            return;
        }
        if self.m3.is_some() {
            if matches!(event, GameEvent::Net(_)) || self.m3_networked(None) {
                self.myth2_game_event(event);
                self.m3_after_network();
                return;
            }
            self.m3_event(event);
            self.save_progress_if_changed();
            return;
        }
        if self.tfl.is_some() {
            if matches!(event, GameEvent::Net(_)) || self.tfl_networked(None) {
                self.myth2_game_event(event);
                self.tfl_after_network();
                return;
            }
            self.tfl_event(event);
            self.save_progress_if_changed();
            return;
        }
        self.myth2_game_event(event);
    }

    fn myth2_game_event(&mut self, event: GameEvent) {
        let Some(event) = self.net_game_event(event) else {
            self.save_progress_if_changed();
            return;
        };
        match (&self.state, event) {
            (_, GameEvent::FilmsListed(folder)) => self.films_listed(folder),
            (_, GameEvent::IntroFound(found)) => self.main_menu.intro = found,
            (State::Cutscene(..), GameEvent::CutsceneOver) => self.cutscene_over(),
            (_, GameEvent::SavesListed(folder)) => self.saves_listed(folder),
            (_, GameEvent::FilmSaved(saved)) => self.film_saved(saved),
            (State::Films(_), GameEvent::FilmRenamed(file_name)) => self.renamed(Some(file_name)),
            (_, GameEvent::GameSaved(saved)) => self.game_saved(saved),
            (State::Playing(Some(OpenOverlay::SaveGame(_))), GameEvent::Snapshot(snapshot)) => {
                self.snapshot_taken(snapshot);
            }
            (
                State::Loading(_),
                GameEvent::LoadingProgress {
                    name,
                    fraction,
                    visible,
                },
            ) => {
                if let State::Loading(loading) = &mut self.state {
                    if let Some(name) = name {
                        loading.name = name;
                    }
                    loading.fraction = fraction.clamp(0, 256);
                    loading.visible = visible;
                }
            }
            (State::Loading(_) | State::Restoring(_), GameEvent::Loaded) => self.begin_play(),
            (State::Loading(_) | State::Restoring(_), GameEvent::Restoring { ticks })
                if self.game.restore =>
            {
                self.restoring(ticks);
            }
            (State::Loading(_) | State::Restoring(_), GameEvent::LoadFailed(error)) => {
                tracing::error!(%error, "session: the level didn't load");
                self.autosave_next = false;
                self.game.film = None;
                self.game.restore = false;
                self.state = State::MainMenu;
            }
            (State::Playing(_), GameEvent::MissionAdvanced(advances)) => {
                self.mission_advances = advances;
            }
            (State::Playing(_), GameEvent::MapOver { report, veterans }) => {
                self.map_over(report, veterans);
            }
            (state, event) => {
                tracing::debug!(?event, screen = state.name(), "session: ignored");
            }
        }
        self.save_progress_if_changed();
    }

    pub fn take_requests(&mut self) -> Vec<Request> {
        std::mem::take(&mut self.requests)
    }

    fn films_listed(&mut self, folder: FilmFolder) {
        self.main_menu.films = folder.any;
        self.films = folder;
        if let State::Films(films) = &self.state {
            let prompt = films.save_film.clone();
            let saved = self
                .film_saved
                .take()
                .and_then(|name| self.films.films.iter().position(|f| f.file_name == name));
            let deleted = self.film_deleted.take().map(|row| row.saturating_sub(1));
            let row = saved
                .or(deleted)
                .or_else(|| self.film_row.take())
                .filter(|&row| row < self.films.films.len())
                .or_else(|| (!self.films.films.is_empty()).then_some(0));
            self.choose_film(row);
            if let State::Films(films) = &mut self.state {
                films.save_film = prompt;
            }
        }
        if std::mem::take(&mut self.save_film_wanted) {
            self.open_save_film();
        }
        if let Some(resume_path) = self.pending_film_resume.take()
            && matches!(self.state, State::Films(_))
            && let Some((row, film)) = self
                .films
                .films
                .iter()
                .enumerate()
                .find(|(_, f)| f.path == resume_path)
                .map(|(r, f)| (r, f.clone()))
        {
            if !film.game.plugins_missing {
                self.film_row = Some(row);
                self.play_film(&film);
            } else {
                self.plugin_fetch = Some(crate::plugin_fetch::PluginFetchModal::Notice {
                    message: crate::text::Text(
                        b"Plugins were reloaded, but this recording still has missing plugins."
                            .to_vec(),
                    ),
                });
            }
        }
    }

    fn want_save_film(&mut self) {
        self.save_film_wanted = true;
        self.requests.push(Request::ListFilms);
    }

    fn open_save_film(&mut self) {
        if !self.films.last_exists {
            tracing::info!("session: no last recording to save");
            return;
        }
        let prompt = SaveFilm {
            names: self.films.names.clone(),
            name: self.films.untitled.clone(),
            last_name: self.films.last_name.clone(),
        };
        match &mut self.state {
            State::Postgame(after) => after.screen.save_film = Some(prompt),
            State::Films(films) => films.save_film = Some(prompt),
            state => tracing::debug!(screen = state.name(), "session: no Save Film here"),
        }
    }

    fn save_film_as(&mut self, name: crate::text::Text) {
        let no_ext = self.tfl.is_some() || self.m3.is_some();
        let prompt = match &mut self.state {
            State::Postgame(after) => &mut after.screen.save_film,
            State::Films(films) => &mut films.save_film,
            _ => return,
        };
        let Some(open) = prompt else {
            return;
        };
        let ok = if no_ext {
            !name.0.eq_ignore_ascii_case(films::tfl::LAST_RECORDING_FILE)
                && !name.0.eq_ignore_ascii_case(&open.last_name.0)
                && saves::save_name_ok(&name.0)
        } else {
            films::film_name_ok(&name.0, &open.last_name.0)
        };
        if !ok {
            tracing::debug!(name = %name.to_plain_utf8(), "session: not a film's name");
            return;
        }
        *prompt = None;
        self.requests.push(Request::SaveFilm { name });
    }

    fn chosen_film(&self) -> Option<(usize, &FilmFile)> {
        let State::Films(films) = &self.state else {
            return None;
        };
        let row = films.selected?;
        Some((row, self.films.films.get(row)?))
    }

    fn ask_delete_film(&mut self) {
        let Some((_, film)) = self.chosen_film() else {
            return;
        };
        let name = self
            .renamed_tags
            .iter()
            .find(|(file, _)| *file == film.file_name)
            .map_or_else(
                || films::found_tag_name(&film.file_name),
                |(_, n)| n.clone(),
            );
        if let State::Films(films) = &mut self.state {
            films.delete_film = Some(DeleteFilm { name });
        }
    }

    fn delete_film(&mut self) {
        let Some((row, film)) = self.chosen_film() else {
            return;
        };
        let file_name = film.file_name.clone();
        if let State::Films(films) = &mut self.state {
            films.delete_film = None;
        }
        self.renamed_tags.retain(|(file, _)| *file != file_name);
        self.film_deleted = Some(row);
        self.requests.push(Request::DeleteFilm { file_name });
        self.requests.push(Request::ListFilms);
    }

    fn open_rename_film(&mut self) {
        let Some((_, film)) = self.chosen_film() else {
            return;
        };
        let initial = if self.tfl.is_some() || self.m3.is_some() {
            film.file_name.clone()
        } else {
            films::display_name(&film.file_name)
        };
        let prompt = RenameFilm {
            names: self.films.names.clone(),
            name: crate::text::Text(initial),
            exists: false,
        };
        if let State::Films(films) = &mut self.state {
            films.rename_film = Some(prompt);
        }
    }

    fn rename_film_as(&mut self, name: &crate::text::Text) {
        let no_ext = self.tfl.is_some() || self.m3.is_some();
        let ok = if no_ext {
            !name.0.eq_ignore_ascii_case(films::tfl::LAST_RECORDING_FILE)
                && saves::save_name_ok(&name.0)
        } else {
            films::rename_name_ok(&name.0)
        };
        if !ok {
            tracing::debug!(name = %name.to_plain_utf8(), "session: not a film's name");
            return;
        }
        let Some((_, film)) = self.chosen_film() else {
            return;
        };
        let file_name = film.file_name.clone();
        let exists = name.0 != file_name
            && self
                .films
                .file_names
                .iter()
                .any(|f| f.eq_ignore_ascii_case(&name.0));
        let State::Films(films) = &mut self.state else {
            return;
        };
        if exists {
            if let Some(prompt) = &mut films.rename_film {
                prompt.exists = true;
            }
            return;
        }
        films.rename_film = None;
        if name.0 == file_name {
            self.renamed(None);
            return;
        }
        self.rename_tag_name = if no_ext {
            mandrake_rec::writer::save_names(&name.0)
                .map(|(tag_name, _, _)| crate::text::Text(tag_name))
        } else {
            mandrake_rec::writer::film_names(&name.0)
                .map(|(tag_name, _, _)| crate::text::Text(tag_name))
        };
        self.requests.push(Request::RenameFilm {
            file_name,
            name: name.clone(),
        });
    }

    fn renamed(&mut self, file_name: Option<Vec<u8>>) {
        let old = self.chosen_film().map(|(_, f)| f.file_name.clone());
        let tag_name = self.rename_tag_name.take();
        if let (Some(new), Some(tag_name)) = (&file_name, tag_name)
            && Some(new) != old.as_ref()
        {
            self.renamed_tags
                .retain(|(file, _)| Some(file) != old.as_ref());
            self.renamed_tags.push((new.clone(), tag_name));
        }
        self.film_saved = file_name.or(old);
        self.requests.push(Request::ListFilms);
    }

    fn film_saved(&mut self, saved: Option<Vec<u8>>) {
        let Some(file_name) = saved else {
            return;
        };
        match &mut self.state {
            State::Postgame(after) => after.screen.exits.save_film = false,
            State::Films(_) => {
                self.film_saved = Some(file_name);
                self.requests.push(Request::ListFilms);
            }
            _ => {}
        }
    }

    fn choose_film(&mut self, row: Option<usize>) {
        let State::Films(films) = &mut self.state else {
            return;
        };
        let row = row.filter(|&row| row < self.films.films.len());
        let chosen = row.map(|row| &self.films.films[row]);
        *films = Films {
            names: self.films.films.iter().map(|f| f.name.clone()).collect(),
            selected: row,
            details: chosen.map(|f| FilmDetails {
                name: films::short_name(&f.name),
                game: f.game.clone(),
            }),
            can_view: chosen.is_some_and(|f| f.game.map_name.is_some() || f.game.plugins_missing),
            find_plugins: chosen
                .is_some_and(|f| f.game.map_name.is_none() || !f.game.plugins_present),
            last_film: self.films.last.is_some(),
            save_last: self.films.last.is_some(),
            delete: chosen.is_some(),
            rename: chosen.is_some_and(|f| f.file_name != self.films.last_name.0),
            save_film: None,
            delete_film: None,
            rename_film: None,
        };
    }

    fn play_film(&mut self, film: &FilmFile) {
        let plugins: Vec<String> = film.game.plugins.iter().map(|p| p.name.clone()).collect();
        let plugin_checksum = self.plugin_checksum_for_mesh(
            film.game.mesh,
            film.game.plugins.iter().rev().map(|p| p.checksum),
            &plugins,
        );
        self.game = GameSetup {
            mesh: Some(film.game.mesh),
            plugin_checksum,
            difficulty: film.game.difficulty,
            plugins,
            film: Some(film.path.clone()),
            restore: false,
            start: LevelStart::ChangeMap,
            net: None,
        };
        self.load_level();
    }

    fn saves_listed(&mut self, folder: SaveFolder) {
        self.main_menu.saved_games = folder.any;
        self.saves = folder;
        if let Some(subgroup) = self.last_saved_deleted.take() {
            match self.saves.saves.iter().find(|s| s.subgroup == subgroup) {
                Some(save) => self.last_saved = Some(save.clone()),
                None => self.last_saved_gone = true,
            }
        }
        if let State::Playing(Some(OpenOverlay::SaveGame(prompt))) = &mut self.state {
            prompt.names = self.saves.saves.iter().map(|s| s.name.clone()).collect();
            prompt.save_details = self.saves.saves.iter().map(save_details_of).collect();
        }
        if self.saved_games_mut().is_some() {
            let row = (!self.saves.saves.is_empty()).then_some(0);
            self.choose_save(row);
        }
    }

    fn saved_games_mut(&mut self) -> Option<&mut SavedGames> {
        match &mut self.state {
            State::SavedGames(saves) | State::Playing(Some(OpenOverlay::SavedGames(saves))) => {
                Some(saves)
            }
            State::Net(net_flow::NetState::GameOptions(o)) => o.picker.as_deref_mut(),
            _ => None,
        }
    }

    fn leave_saved_games(&mut self) {
        if let State::Playing(overlay) = &mut self.state {
            *overlay = None;
            self.requests.push(Request::SetPaused(false));
        } else if self.m3.is_some() {
            self.m3_main_menu();
        } else {
            self.state = State::MainMenu;
        }
    }

    fn choose_save(&mut self, row: Option<usize>) {
        if self.saved_games_mut().is_none() {
            return;
        }
        let row = row.filter(|&row| row < self.saves.saves.len());
        let chosen = row.map(|row| &self.saves.saves[row]);
        let shown = SavedGames {
            names: self.saves.saves.iter().map(|s| s.name.clone()).collect(),
            selected: row,
            snapshot: chosen.and_then(|s| s.snapshot.clone()),
            date: chosen.map(|s| s.date.clone()).unwrap_or_default(),
            details: chosen.map(save_details_of),
            can_open: chosen.is_some_and(|s| s.game.plugins_present && s.game.map_name.is_some()),
            delete: true,
            delete_save: None,
        };
        if let Some(saves) = self.saved_games_mut() {
            *saves = shown;
        }
    }

    fn ask_delete_save(&mut self) {
        let selected = self.saved_games_mut().and_then(|saves| saves.selected);
        let Some(save) = selected.and_then(|row| self.saves.saves.get(row)) else {
            return;
        };
        let question = DeleteSave {
            name: films::found_tag_name(&save.name.0),
        };
        if let Some(saves) = self.saved_games_mut() {
            saves.delete_save = Some(question);
        }
    }

    fn delete_save(&mut self) {
        let Some(saves) = self.saved_games_mut() else {
            return;
        };
        saves.delete_save = None;
        let selected = saves.selected;
        let Some(save) = selected.and_then(|row| self.saves.saves.get(row)) else {
            return;
        };
        if self
            .last_saved
            .as_ref()
            .is_some_and(|l| l.path == save.path)
        {
            self.last_saved_deleted = Some(save.subgroup);
        }
        self.requests.push(Request::DeleteSave {
            file_name: save.name.0.clone(),
        });
        self.requests.push(Request::ListSaves);
    }

    fn set_last_saved(&mut self, save: Option<SaveFile>) {
        self.last_saved = save;
        self.last_saved_deleted = None;
        self.last_saved_gone = false;
    }

    fn revert_to_missing_save_in_game(&mut self) {
        let new_game = self.new_game_dialog(false, false);
        self.state = State::Playing(Some(OpenOverlay::NewGame(new_game)));
    }

    fn continue_saved_game(&mut self, save: &SaveFile) {
        let plugins: Vec<String> = save.game.plugins.iter().map(|p| p.name.clone()).collect();
        let plugin_checksum = self.plugin_checksum_for_mesh(
            save.game.mesh,
            save.game.plugins.iter().rev().map(|p| p.checksum),
            &plugins,
        );
        self.game = GameSetup {
            mesh: Some(save.game.mesh),
            plugin_checksum,
            difficulty: save.game.difficulty,
            plugins,
            film: Some(save.path.clone()),
            restore: true,
            start: LevelStart::ChangeMap,
            net: None,
        };
        if self.progress.difficulty != save.game.difficulty {
            self.progress.difficulty = save.game.difficulty;
            self.progress_changed = true;
        }
        self.veterans.clone_from(&save.veterans);
        self.veterans_backup.clone_from(&save.veterans);
        self.reset_rankings = false;
        self.restoring = (save.name.clone(), save.end_tick);
        self.set_last_saved(Some(save.clone()));
        self.load_level();
    }

    fn revert_to_last_saved_game(&mut self) {
        if self.last_saved_gone {
            let mut new_game = self.new_game_dialog(false, false);
            new_game.no_menu = true;
            self.state = State::NewGame(new_game);
            return;
        }
        match self.last_saved.clone() {
            Some(save) => self.continue_saved_game(&save),
            None => tracing::debug!("session: no saved game to revert to"),
        }
    }

    fn current_save_details(&self) -> Option<SaveDetails> {
        let m3 = self.m3.as_ref()?;
        let (level, difficulty) = m3.level?;
        let header = crate::m3::level_header(&m3.archive, level)?;
        Some(SaveDetails {
            level: crate::text::Text(crate::m3::level_name(&m3.archive, level, &header)),
            level_date: crate::text::Text(crate::m3::level_subtitle(&m3.archive, &header)),
            save_date: crate::text::Text::default(),
            difficulty: Some(difficulty),
        })
    }

    fn open_save_game(&mut self) {
        let name = match &self.last_saved {
            Some(save) if !save.name.0.starts_with(saves::AUTOSAVE_PREFIX) => save.name.clone(),
            _ => self.saves.new_name.clone(),
        };
        let details = self.current_save_details();
        let prompt = SaveGame {
            names: self.saves.saves.iter().map(|s| s.name.clone()).collect(),
            name,
            snapshot: None,
            details,
            save_details: self.saves.saves.iter().map(save_details_of).collect(),
            replace: None,
        };
        self.state = State::Playing(Some(OpenOverlay::SaveGame(prompt)));
        self.requests.push(Request::TakeSnapshot);
        self.requests.push(Request::ListSaves);
    }

    fn snapshot_taken(&mut self, snapshot: mandrake_rec::saved_game::Snapshot) {
        if let State::Playing(Some(OpenOverlay::SaveGame(prompt))) = &mut self.state {
            prompt.snapshot = Some(snapshot);
        }
    }

    fn save_game_as(&mut self, name: crate::text::Text) {
        if !saves::save_name_ok(&name.0) {
            tracing::debug!(name = %name.to_plain_utf8(), "session: not a save's name");
            return;
        }
        let file_name = mandrake_rec::writer::save_names(&name.0).map(|(_, file, _)| file);
        let taken = self
            .saves
            .saves
            .iter()
            .any(|s| Some(&s.name.0) == file_name.as_ref());
        match (&mut self.state, file_name) {
            (State::Playing(Some(OpenOverlay::SaveGame(prompt))), Some(file)) if taken => {
                prompt.replace = Some(crate::text::Text(file));
            }
            _ => self.save_game(name),
        }
    }

    fn save_game(&mut self, name: crate::text::Text) {
        self.state = State::Playing(None);
        self.requests.push(Request::SaveGame { name });
        self.requests.push(Request::SetPaused(false));
    }

    fn game_saved(&mut self, saved: Option<SaveFile>) {
        let Some(save) = saved else {
            return;
        };
        self.main_menu.saved_games = true;
        self.saves.any = true;
        self.set_last_saved(Some(save));
    }

    fn restoring(&mut self, ticks: u32) {
        let (name, end_tick) = &self.restoring;
        let steps = i64::from(end_tick / RESTORE_TICKS_PER_STEP + 1);
        let done = i64::from(ticks.div_ceil(RESTORE_TICKS_PER_STEP)).min(steps);
        let restoring = Restoring {
            name: name.clone(),
            fraction: ((done << 8) / steps) as i16,
            network: false,
        };
        self.state = State::Restoring(restoring);
    }

    pub fn front_end_has_input(&self) -> bool {
        !matches!(self.state, State::Playing(None))
            || self.net.as_ref().is_some_and(|n| n.restoring().is_some())
            || self.plugin_fetch.is_some()
    }

    fn open_new_game(&mut self, all_levels: bool, include_secret: bool) {
        let new_game = self.new_game_dialog(all_levels, include_secret);
        self.state = State::NewGame(new_game);
    }

    fn new_game_dialog(&self, all_levels: bool, include_secret: bool) -> NewGame {
        let campaign = self
            .progress
            .last_campaign
            .and_then(|checksum| {
                self.catalog
                    .campaigns
                    .iter()
                    .position(|c| c.checksum == checksum)
            })
            .unwrap_or(0);
        let mut new_game = NewGame {
            campaigns: self
                .catalog
                .campaigns
                .iter()
                .map(|c| c.name.clone())
                .collect(),
            campaign,
            difficulties: self.catalog.difficulties.clone(),
            difficulty: self.progress.difficulty,
            ..NewGame::default()
        };
        self.fill_level_list(
            &mut new_game,
            self.progress.last_level,
            all_levels,
            include_secret,
        );
        new_game
    }

    fn new_game_mut(&mut self) -> Option<&mut NewGame> {
        match &mut self.state {
            State::NewGame(new_game) | State::Playing(Some(OpenOverlay::NewGame(new_game))) => {
                Some(new_game)
            }
            _ => None,
        }
    }

    fn new_game_ref(&self) -> Option<&NewGame> {
        match &self.state {
            State::NewGame(new_game) | State::Playing(Some(OpenOverlay::NewGame(new_game))) => {
                Some(new_game)
            }
            _ => None,
        }
    }

    fn fill_level_list(
        &self,
        new_game: &mut NewGame,
        current: Option<FourCC>,
        all_levels: bool,
        include_secret: bool,
    ) {
        let list = self
            .catalog
            .campaigns
            .get(new_game.campaign)
            .map(|campaign| {
                rules::level_list(
                    &campaign.entries,
                    &self.progress.visited,
                    current,
                    all_levels,
                    include_secret,
                )
            })
            .unwrap_or_default();
        new_game.levels = list.levels;
        self.set_chosen_level(new_game, list.selected);
    }

    fn set_chosen_level(&self, new_game: &mut NewGame, mesh: Option<FourCC>) {
        let campaign = self.catalog.campaigns.get(new_game.campaign);
        let level = mesh.and_then(|mesh| {
            campaign
                .and_then(|c| self.catalog.level_of_campaign(mesh, c.checksum))
                .or_else(|| self.catalog.level(mesh))
        });
        let entry = mesh.and_then(|mesh| campaign?.entries.iter().find(|e| e.mesh == mesh));
        new_game.level = mesh;
        new_game.can_start = mesh.is_some();
        new_game.description = level.map(|l| l.description.clone()).unwrap_or_default();
        new_game.preview = level.and_then(|l| l.preview);
        new_game.splash = level.and_then(|l| l.splash);
        new_game.art_plugins = campaign.map(|c| c.plugins.clone()).unwrap_or_default();
        new_game.forced_gameplay = entry.and_then(|e| {
            if e.flags & rules::ENTRY_FORCES_ANTI_CLUMP != 0 {
                Some(ForcedGameplay::AntiClump)
            } else if e.flags & rules::ENTRY_FORCES_TFL != 0 {
                Some(ForcedGameplay::Tfl)
            } else {
                None
            }
        });
        new_game.tfl_conflict = campaign
            .filter(|c| c.checksum != -1)
            .map(|c| c.name.clone());
    }

    fn choose_campaign(&mut self, index: usize, all_levels: bool, include_secret: bool) {
        if index >= self.catalog.campaigns.len() {
            tracing::debug!(index, "session: no such campaign");
            return;
        }
        let Some(mut new_game) = self.new_game_mut().map(std::mem::take) else {
            unreachable!("only called on New Game");
        };
        new_game.campaign = index;
        let current = new_game.level.or(self.progress.last_level);
        self.fill_level_list(&mut new_game, current, all_levels, include_secret);
        if let Some(shown) = self.new_game_mut() {
            *shown = new_game;
        }
    }

    fn choose_level(&mut self, mesh: FourCC) {
        let Some(mut new_game) = self.new_game_mut().map(std::mem::take) else {
            unreachable!("only called on New Game");
        };
        if new_game
            .levels
            .iter()
            .any(|l| l.mesh == mesh && l.selectable)
        {
            self.set_chosen_level(&mut new_game, Some(mesh));
        } else {
            tracing::debug!(mesh = %mesh.as_str(), "session: this level can't be chosen");
        }
        if let Some(shown) = self.new_game_mut() {
            *shown = new_game;
        }
    }

    fn remember_new_game_choices(&mut self) {
        if let Some(new_game) = self.new_game_ref().cloned() {
            self.remember_choices_of(&new_game);
        }
    }

    fn remember_choices_of(&mut self, new_game: &NewGame) {
        let Some(mesh) = new_game.level else {
            return;
        };
        let campaign = self.catalog.campaigns.get(new_game.campaign);
        let (last_level, last_campaign, difficulty) = (
            Some(mesh),
            campaign.map(|c| c.checksum),
            new_game.difficulty,
        );
        if self.progress.last_level != last_level
            || self.progress.last_campaign != last_campaign
            || self.progress.difficulty != difficulty
        {
            self.progress.last_level = last_level;
            self.progress.last_campaign = last_campaign;
            self.progress.difficulty = difficulty;
            self.progress_changed = true;
        }
    }

    fn start_new_game(&mut self) {
        let Some(new_game) = self.new_game_ref() else {
            return;
        };
        let Some(mesh) = new_game.level else {
            tracing::debug!("session: no level to start");
            return;
        };
        let campaign = self.catalog.campaigns.get(new_game.campaign);
        self.game = GameSetup {
            mesh: Some(mesh),
            plugin_checksum: campaign.map_or(-1, |c| c.checksum),
            difficulty: new_game.difficulty,
            plugins: campaign.map(|c| c.plugins.clone()).unwrap_or_default(),
            film: None,
            restore: false,
            start: LevelStart::NewGame,
            net: None,
        };
        self.remember_new_game_choices();
        self.set_last_saved(None);
        self.veterans.clear();
        self.reset_rankings = true;
        self.enter_level();
    }

    fn start_tutorial(&mut self) {
        self.game.mesh = Some(rules::TUTORIAL);
        self.game.plugin_checksum = -1;
        self.game.plugins.clear();
        self.game.film = None;
        self.game.restore = false;
        self.game.start = LevelStart::ChangeMap;
        self.veterans.clear();
        self.reset_rankings = true;
        self.enter_level();
    }

    fn change_level(&mut self, mesh: Option<FourCC>) {
        let Some(mesh) = mesh else {
            self.state = State::MainMenu;
            return;
        };
        self.game.mesh = Some(mesh);
        self.game.start = LevelStart::ChangeMap;
        self.enter_level();
    }

    fn enter_level(&mut self) {
        self.veterans_backup.clone_from(&self.veterans);
        let level = self.current_level();
        let visit = level.map(|l| (l.mesh, l.plugin_checksum));
        let briefing = level.filter(|l| rules::has_briefing(l)).map(|l| Briefing {
            art: l.pre_art,
            art_plugins: self.game.plugins.clone(),
            title: l.title.clone(),
            text: l.briefing_text.clone().unwrap_or_default(),
            captions: l.captions.clone(),
            narration: l.narration,
        });
        if let Some((mesh, checksum)) = visit {
            self.progress_changed |= self.progress.mark_visited(mesh, checksum);
        }
        let film = self
            .current_level()
            .and_then(|l| rules::level_film(l, rules::PREGAME_FILM))
            .map(str::to_owned);
        match (briefing, film) {
            (Some(briefing), Some(film)) if self.film_before_briefing() => {
                self.play_cutscene(film, AfterFilm::Show(Box::new(State::Briefing(briefing))));
            }
            (Some(briefing), _) => self.state = State::Briefing(briefing),
            (None, Some(film)) => self.play_cutscene(film, AfterFilm::Load),
            (None, None) => self.load_level(),
        }
    }

    fn film_before_briefing(&self) -> bool {
        self.current_level()
            .is_some_and(|l| l.flags & rules::MESH_FILM_BEFORE_BRIEFING != 0)
    }

    fn briefing_done(&mut self) {
        let film = self
            .current_level()
            .filter(|_| !self.film_before_briefing())
            .and_then(|l| rules::level_film(l, rules::PREGAME_FILM))
            .map(str::to_owned);
        match film {
            Some(film) => self.play_cutscene(film, AfterFilm::Load),
            None => self.load_level(),
        }
    }

    fn play_cutscene(&mut self, name: String, after: AfterFilm) {
        self.requests
            .push(Request::PlayCutscene { name: name.clone() });
        self.state = State::Cutscene(
            Cutscene {
                name,
                movie: None,
                m3: None,
            },
            after,
        );
    }

    fn cutscene_over(&mut self) {
        let State::Cutscene(_, after) = std::mem::replace(&mut self.state, State::MainMenu) else {
            return;
        };
        match after {
            AfterFilm::MainMenu | AfterFilm::Tfl(_) | AfterFilm::M3(_) => {}
            AfterFilm::Load => self.load_level(),
            AfterFilm::Show(state) => {
                self.state = *state;
                self.net_epilogue_opened();
            }
        }
    }

    fn restart_level(&mut self) {
        self.veterans.clone_from(&self.veterans_backup);
        self.game.start = LevelStart::Restart;
        self.load_level();
    }

    fn solo_game_start(&self) -> Option<GameStart> {
        let mesh = self.game.mesh?;
        Some(GameStart {
            start: self.game.start,
            mesh,
            difficulty: self.game.difficulty,
            plugins: self.game.plugins.clone(),
            veterans: self.veterans.clone(),
            reset_rankings: self.reset_rankings,
            film: self.game.film.clone(),
            restore: self.game.restore,
            net: self.game.net.clone(),
        })
    }

    fn load_level(&mut self) {
        if let Some(start) = self.net_load.take() {
            self.requests.push(Request::LoadGame(start));
            self.state = State::Loading(Loading::default());
            return;
        }
        let Some(start) = self.solo_game_start() else {
            tracing::error!("session: no level to load");
            self.state = State::MainMenu;
            return;
        };
        self.reset_rankings = false;
        self.requests.push(Request::LoadGame(start));
        self.state = State::Loading(Loading::default());
    }

    fn begin_play(&mut self) {
        self.mission_advances = 0;
        self.requests.push(Request::BeginPlay);
        self.state = State::Playing(None);
        if std::mem::take(&mut self.autosave_next) && !self.game.restore {
            self.requests.push(Request::Autosave);
        }
        if std::mem::take(&mut self.game.restore) {
            self.game.film = None;
            return;
        }
        if self.progress.show_hints && self.game.film.is_none() {
            self.open_hints();
        }
    }

    fn open_hints(&mut self) {
        let hints = self
            .current_level()
            .filter(|l| !l.no_hints_dialog)
            .map(|l| self.hints_for(l));
        if let Some(hints) = hints {
            self.requests.push(Request::SetPaused(true));
            self.state = State::Playing(Some(OpenOverlay::Hints(hints)));
        }
    }

    fn hints_for(&self, level: &Level) -> Hints {
        let general = self.catalog.general_hints.clone();
        let last = level.objectives.0.split(|b| *b == b'\r').count() as i64 - 1;
        Hints {
            objectives: level.objectives.clone(),
            first_open_objective: i64::from(self.mission_advances).min(last).max(0) as i32,
            tab_names: self.catalog.hint_tabs.clone(),
            first_general: self.progress.first_hint(general.len() as i32),
            general,
            level: level.hints.clone(),
            show_at_start: self.progress.show_hints,
        }
    }

    fn map_over(&mut self, report: PostgameReport, veterans: Vec<MonsterInitializer>) {
        if self.game.film.take().is_some() {
            self.requests.push(Request::DropGame);
            self.state = State::FilmReport(report);
            return;
        }
        self.veterans = veterans;
        self.requests.push(Request::DropGame);
        let rule = rules::postgame(
            self.current_level(),
            report.end_code,
            self.last_saved.is_some(),
        );
        match rule {
            PostgameRule::ToMenu => self.state = State::MainMenu,
            PostgameRule::RestartFresh => {
                self.game.start = LevelStart::ChangeMap;
                self.veterans.clear();
                self.reset_rankings = true;
                self.enter_level();
            }
            PostgameRule::Dialog(choice) | PostgameRule::Undrawn(choice) => {
                self.open_postgame(report, choice, None)
            }
        }
    }

    fn open_postgame(
        &mut self,
        report: PostgameReport,
        choice: PostgameChoice,
        network: Option<net_flow::NetEpilogue>,
    ) {
        if let Some(mesh) = choice.mark_visited {
            let checksum = self
                .level_in_game(mesh)
                .or_else(|| self.current_level())
                .map_or(-1, |l| l.plugin_checksum);
            self.progress_changed |= self.progress.mark_visited(mesh, checksum);
        }
        let after = AfterMap {
            screen: Postgame {
                report,
                art: Some(choice.art),
                art_plugins: self.game.plugins.clone(),
                art_sequence: choice.art_sequence,
                ambient: Some(choice.ambient),
                exits: choice.exits,
                ..Postgame::default()
            },
            next_mesh: choice.next_mesh,
            skip_mesh: choice.skip_mesh,
            network,
        };
        let next = if choice.campaign_end {
            State::CampaignEnd(self.catalog.campaign_end.clone(), after)
        } else {
            State::Postgame(after)
        };
        let index = if choice.won {
            rules::WIN_FILM
        } else {
            rules::LOSS_FILM
        };
        let film = self
            .current_level()
            .and_then(|l| rules::level_film(l, index))
            .map(str::to_owned);
        match film {
            Some(film) => self.play_cutscene(film, AfterFilm::Show(Box::new(next))),
            None => self.state = next,
        }
    }

    fn plugin_checksum_for_mesh(
        &self,
        mesh: FourCC,
        checksums: impl IntoIterator<Item = i32>,
        names: &[String],
    ) -> i32 {
        for checksum in checksums {
            if checksum != -1 && self.catalog.level_of_campaign(mesh, checksum).is_some() {
                return checksum;
            }
        }
        for name in names.iter().rev() {
            if let Some(c) = self.catalog.campaigns.iter().find(|c| {
                c.checksum != -1
                    && (c.plugins.iter().any(|p| p.eq_ignore_ascii_case(name))
                        || c.name
                            .0
                            .eq_ignore_ascii_case(&mandrake_rec::mac_roman::encode(name)))
            }) && self.catalog.level_of_campaign(mesh, c.checksum).is_some()
            {
                return c.checksum;
            }
        }
        -1
    }

    fn level_in_game(&self, mesh: FourCC) -> Option<&Level> {
        self.catalog
            .level_of_campaign(mesh, self.game.plugin_checksum)
            .or_else(|| self.catalog.level(mesh))
    }

    fn current_level(&self) -> Option<&Level> {
        self.level_in_game(self.game.mesh?)
    }

    fn save_progress_if_changed(&mut self) {
        if std::mem::take(&mut self.progress_changed) {
            self.requests
                .push(Request::SaveProgress(self.progress.clone()));
        }
    }

    fn find_missing_film_plugins(&mut self, row: Option<usize>, film: &FilmFile) {
        if let Some(notice) = &film.game.plugin_notice {
            self.plugin_fetch = Some(crate::plugin_fetch::PluginFetchModal::Notice {
                message: notice.clone(),
            });
            return;
        }
        let installed = self.effective_installed_plugins();
        let mut missing = crate::plugin_fetch::missing_film_plugins(&film.game.plugins, &installed);
        if missing.is_empty() && film.game.plugins_missing {
            for p in &film.game.plugins {
                let encoded = mandrake_rec::mac_roman::encode(&p.name);
                if !crate::net::is_built_in_plugin_name(p.checksum as u32, &encoded)
                    && !mandrake_m3_in_m2::is_m3_virtual_url(&p.url)
                {
                    missing.push(crate::plugin_fetch::MissingPluginSpec::from_film_plugin(p));
                }
            }
        }
        if missing.is_empty() {
            self.plugin_fetch = Some(crate::plugin_fetch::PluginFetchModal::Notice {
                message: crate::text::Text(
                    b"No downloadable Myth II plugins were listed for this recording.".to_vec(),
                ),
            });
            return;
        }
        self.begin_plugin_resolve(
            crate::plugin_fetch::PluginFetchSource::Film {
                row,
                path: film.path.clone(),
            },
            missing,
            true,
        );
    }

    pub(super) fn begin_plugin_resolve(
        &mut self,
        source: crate::plugin_fetch::PluginFetchSource,
        plugins: Vec<crate::plugin_fetch::MissingPluginSpec>,
        explicit: bool,
    ) {
        if plugins.is_empty() {
            return;
        }
        if !self.plugin_auto_fetch {
            if explicit {
                self.plugin_fetch = Some(crate::plugin_fetch::PluginFetchModal::Notice {
                    message: crate::text::Text(
                        b"Automatic plugin lookup is disabled ([plugins] auto_fetch = false).\rEnable auto_fetch in mandrake.toml or pass --plugin-auto-fetch on.".to_vec(),
                    ),
                });
            }
            return;
        }
        if explicit {
            let message = crate::plugin_fetch::format_resolving_message(&plugins);
            self.plugin_fetch = Some(crate::plugin_fetch::PluginFetchModal::Resolving {
                source: source.clone(),
                message,
            });
        }
        self.requests.push(Request::ResolveMissingPlugins {
            source,
            explicit,
            plugins,
        });
    }

    fn plugin_fetch_act(&mut self, action: Action) {
        use crate::plugin_fetch::{PluginFetchModal, format_downloading_message};
        let Some(modal) = self.plugin_fetch.take() else {
            return;
        };
        match (modal, action) {
            (PluginFetchModal::Confirm { source, items, .. }, Action::ConfirmPluginFetch) => {
                let first_name = items
                    .first()
                    .map(|i| i.plugin_name.clone())
                    .unwrap_or_default();
                let total_bytes: u64 = items
                    .iter()
                    .fold(0u64, |acc, i| acc.saturating_add(i.size_bytes));
                let message = format_downloading_message(&first_name, 0, total_bytes);
                self.plugin_fetch = Some(PluginFetchModal::Downloading {
                    source: source.clone(),
                    plugin_name: crate::text::Text(mandrake_rec::mac_roman::encode(&first_name)),
                    done_bytes: 0,
                    total_bytes,
                    message,
                });
                self.requests
                    .push(Request::StartPluginFetch { source, items });
            }
            (
                PluginFetchModal::Confirm { .. } | PluginFetchModal::Resolving { .. },
                Action::CancelPluginFetch | Action::Cancel,
            ) => {}
            (PluginFetchModal::Downloading { .. }, Action::CancelPluginFetch | Action::Cancel) => {
                self.requests.push(Request::CancelPluginFetch);
            }
            (
                PluginFetchModal::Notice { .. },
                Action::DismissPluginFetchNotice | Action::Ok | Action::Cancel,
            ) => {}
            (modal, action) => {
                tracing::debug!(?action, "session: plugin fetch modal is open");
                self.plugin_fetch = Some(modal);
            }
        }
    }

    fn handle_plugin_fetch_event(&mut self, event: crate::plugin_fetch::PluginFetchEvent) {
        use crate::plugin_fetch::{
            PluginFetchEvent, PluginFetchModal, PluginFetchSource, format_confirm_message,
            format_downloading_message, format_error_message, format_unavailable_message,
        };
        match event {
            PluginFetchEvent::Resolved {
                source,
                explicit,
                items,
                unavailable,
                error,
            } => {
                if !items.is_empty() {
                    let message = format_confirm_message(&items, &unavailable);
                    self.plugin_fetch = Some(PluginFetchModal::Confirm {
                        source,
                        items,
                        unavailable,
                        message,
                    });
                } else if explicit {
                    self.plugin_fetch = Some(PluginFetchModal::Notice {
                        message: format_unavailable_message(&unavailable, error.as_deref()),
                    });
                } else if matches!(self.plugin_fetch, Some(PluginFetchModal::Resolving { .. })) {
                    self.plugin_fetch = None;
                }
            }
            PluginFetchEvent::Progress {
                plugin_name,
                done_bytes,
                total_bytes,
            } => {
                if let Some(PluginFetchModal::Downloading {
                    source,
                    plugin_name: _,
                    done_bytes: _,
                    total_bytes: _,
                    message: _,
                }) = self.plugin_fetch.take()
                {
                    let message = format_downloading_message(&plugin_name, done_bytes, total_bytes);
                    self.plugin_fetch = Some(PluginFetchModal::Downloading {
                        source,
                        plugin_name: crate::text::Text(mandrake_rec::mac_roman::encode(
                            &plugin_name,
                        )),
                        done_bytes,
                        total_bytes,
                        message,
                    });
                }
            }
            PluginFetchEvent::Done {
                source,
                installed_plugins: _,
                error,
            } => {
                if let Some(err) = error {
                    self.plugin_fetch = Some(PluginFetchModal::Notice {
                        message: format_error_message(&err),
                    });
                    return;
                }
                self.plugin_fetch = None;
                match source {
                    PluginFetchSource::Film { row, path } => {
                        if let Some((found_row, film)) = self
                            .films
                            .films
                            .iter()
                            .enumerate()
                            .find(|(_, f)| f.path == path)
                            .or_else(|| row.and_then(|r| self.films.films.get(r).map(|f| (r, f))))
                            .map(|(r, f)| (r, f.clone()))
                        {
                            if !film.game.plugins_missing {
                                self.film_row = Some(found_row);
                                self.play_film(&film);
                            } else {
                                self.pending_film_resume = Some(path);
                                self.requests.push(Request::ListFilms);
                            }
                        } else {
                            self.pending_film_resume = Some(path);
                            self.requests.push(Request::ListFilms);
                        }
                    }
                    PluginFetchSource::NetLobby => {
                        self.finish_net_lobby_fetch();
                    }
                    PluginFetchSource::MetaserverRoom { game_id } => {
                        let bridge = if let Some(ms) = &mut self.metaserver {
                            ms.join_game_after_plugin_fetch(self.game_kind, game_id)
                        } else {
                            crate::metaserver::SessionBridge::None
                        };
                        self.apply_metaserver_bridge(bridge);
                    }
                }
            }
        }
    }
}

impl State {
    fn name(&self) -> &'static str {
        match self {
            State::MainMenu => "main menu",
            State::NewGame(_) => "new game",
            State::Briefing(_) => "briefing",
            State::Loading(_) => "loading",
            State::Playing(_) => "playing",
            State::CampaignEnd(..) => "campaign end",
            State::Postgame(_) => "postgame",
            State::Films(_) => "films",
            State::FilmReport(_) => "film report",
            State::SavedGames(_) => "saved games",
            State::Restoring(_) => "restoring",
            State::Cutscene(..) => "cutscene",
            State::Net(state) => net_flow::name(state),
            State::Quit => "quit",
        }
    }
}
