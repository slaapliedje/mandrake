use std::path::{Path, PathBuf};

use mandrake_common::FourCC;
use mandrake_tag::tfl::menus::{TFL_FIRST_LEVEL, TFL_TRAINING_LEVEL};
use tracing::info;

use super::solo_flow::SoloFlow;
use super::{AfterFilm, AfterMap, OpenOverlay, Session, State};
use crate::action::{Action, GameEvent, GameStart, LevelStart, Request};
use crate::catalog::Catalog;
use crate::progress::Progress;
use crate::report::{EpiloguePage, PostgameReport};
use crate::rules::{self, PostgameChoice, PostgameRule};
use crate::saves::SaveFile;
use crate::screen::{
    Briefing, Cutscene, Difficulty, LevelEntry, Loading, MenuTrack, NewGame, Postgame,
};
use crate::text::Text;
use crate::tfl::{
    AfterMovie, LevelCarry, NO_PLUGIN, TFL_MAX_VISITED, TflGame, TflMovie, TflPrologue,
    epilogue_level, solo_levels_with_first,
};

const TFL_MENU_MUSIC: [MenuTrack; 1] = [MenuTrack {
    tag: mandrake_tag::tfl::menus::TFL_MAIN_MENU_MUSIC,
    weight: 1,
}];

struct TflFlow;

impl SoloFlow for TflFlow {
    const LOG_NAME: &'static str = "TFL menus";
    // The TFL client shell pauses and unpauses from the dialog and screen state directly.
    const EMITS_PAUSE_REQUESTS: bool = false;
    const DROP_GAME_ON_QUIT: bool = false;
    const USES_LOADING_STATE: bool = true;

    fn main_menu(s: &mut Session) {
        s.tfl_main_menu();
    }

    fn new_game(
        s: &mut Session,
        all_levels: bool,
        include_secret: bool,
        last: Option<FourCC>,
    ) -> NewGame {
        tfl_new_game(s.tfl_mut(), all_levels, include_secret, last)
    }

    fn start_chosen_level(s: &mut Session, level: FourCC, difficulty: i16) {
        s.tfl_start_chosen_level(level, difficulty);
    }

    fn start_level(s: &mut Session, level: FourCC, difficulty: i16) {
        s.tfl_start_level(level, difficulty);
    }

    fn restart_level(s: &mut Session, level: FourCC, difficulty: i16) {
        s.tfl_load_level(level, difficulty);
    }

    fn load_film(s: &mut Session, path: PathBuf) {
        s.tfl_load_film(path);
    }

    fn continue_saved_game(s: &mut Session, save: &SaveFile) {
        s.tfl_continue_saved_game(save);
    }

    fn open_saved_games_list(s: &mut Session) {
        s.requests.push(Request::ListSaves);
    }

    fn list_films(s: &mut Session) {
        s.tfl_list_films();
    }

    fn current_level(s: &Session) -> Option<(FourCC, i16)> {
        s.tfl_level()
    }

    fn can_save(s: &Session) -> bool {
        s.tfl_can_save()
    }

    fn is_our_film(s: &Session, path: &Path) -> bool {
        s.tfl().is_some_and(|tfl| tfl.is_our_film(path))
    }

    fn take_epilogue(s: &mut Session) -> Option<(FourCC, i16, PostgameChoice)> {
        let tfl = s.tfl_mut();
        let (level, difficulty) = tfl.level?;
        let choice = tfl.epilogue.take()?;
        Some((level, difficulty, choice))
    }

    fn on_postgame_exit(
        s: &mut Session,
        level: FourCC,
        difficulty: i16,
        choice: PostgameChoice,
        action: Action,
    ) {
        s.tfl_after_epilogue(level, difficulty, choice, action);
    }
}

impl Session {
    pub fn tfl_set_menu_music(&mut self, on: bool) {
        self.catalog.menu_music = if on {
            TFL_MENU_MUSIC.to_vec()
        } else {
            Vec::new()
        };
        if matches!(self.state, State::MainMenu) {
            self.main_menu.music = self.catalog.menu_music.clone();
        }
    }

    pub fn new_tfl(
        mut game: TflGame,
        progress: Option<Progress>,
        data: crate::net::DataChecksums,
    ) -> Self {
        let progress = match progress {
            Some(progress) => {
                info!(
                    "TFL progress: {} levels played, from our file",
                    progress.visited.len()
                );
                game.prefs.visited = progress.visited.iter().map(|v| v.mesh).collect();
                game.prefs.difficulty = progress.difficulty;
                progress
            }
            None => game.imported_progress(),
        };
        let (net_mapset, net_max_teams) =
            crate::tfl::net_mapset_with_teams(&game.archive, b"Myth: The Fallen Lords");
        let catalog = Catalog {
            net_mapsets: vec![net_mapset],
            net_max_teams,
            difficulties: game
                .difficulties()
                .into_iter()
                .map(|name| Difficulty {
                    name: Text(name),
                    description: Text::default(),
                })
                .collect(),
            menu_music: TFL_MENU_MUSIC.to_vec(),
            ..Catalog::default()
        };
        let mut s = Self::new(catalog, progress);
        s.set_tfl(data);
        s.set_tfl_external_plugins(game.external_plugins.clone());
        s.tfl = Some(Box::new(game));
        s.tfl_main_menu();
        s
    }

    pub fn tfl(&self) -> Option<&TflGame> {
        self.tfl.as_deref()
    }

    fn tfl_mut(&mut self) -> &mut TflGame {
        self.tfl.as_mut().expect("TFL's menus")
    }

    pub fn tfl_level(&self) -> Option<(FourCC, i16)> {
        self.tfl()?.level
    }

    pub fn progress(&self) -> &Progress {
        &self.progress
    }

    pub fn tfl_carry(&self) -> Option<&dyn LevelCarry> {
        self.tfl()?.carry.as_deref()
    }

    pub fn tfl_carry_serial(&self) -> u32 {
        self.tfl().map_or(0, |t| t.carry_serial)
    }

    pub fn tfl_map_over(&mut self, carry: Box<dyn LevelCarry>) {
        let (veterans, permanent) = carry.counts();
        info!(
            "TFL game over: {veterans} veterans and {permanent} permanent rankings for the next level"
        );
        self.tfl_mut().set_carry(Some(carry));
    }

    pub fn tfl_restored(&mut self, carry: Box<dyn LevelCarry>) {
        self.tfl_mut().set_carry(Some(carry));
    }

    pub fn tfl_back_to_menu(&mut self) {
        self.solo_back_to_menu::<TflFlow>();
    }

    pub fn tfl_back_to_films(&mut self) {
        self.solo_back_to_films::<TflFlow>();
    }

    pub fn tfl_film_over(&mut self, report: Option<PostgameReport>) {
        self.solo_film_over::<TflFlow>(report);
    }

    pub fn tfl_list_films(&mut self) {
        let folder = self.tfl_mut().film_folder();
        self.tfl_event(GameEvent::FilmsListed(folder));
    }

    pub fn tfl_walk_to_level(&mut self, level: &str, difficulty: i16) -> Result<(), String> {
        self.walk_to_solo_level(
            level,
            difficulty,
            TFL_TRAINING_LEVEL,
            "TFL",
            Self::tfl_main_menu,
        )
    }

    pub fn tfl_level_over(
        &mut self,
        level: FourCC,
        difficulty: i16,
        end_reason: i16,
        epilogue: Option<EpiloguePage>,
    ) {
        let header = epilogue_level(&self.tfl_mut().archive, level);
        let can_revert = self.last_saved.is_some();
        let rule = rules::postgame_with(
            &rules::TFL_EPILOGUE,
            header.as_ref(),
            end_reason,
            can_revert,
        );
        info!("TFL game over: {level}, end code {end_reason}: {rule:?}");
        self.game.film = None;
        match rule {
            PostgameRule::ToMenu => self.tfl_main_menu(),
            PostgameRule::RestartFresh => self.tfl_start_level(level, difficulty),
            PostgameRule::Undrawn(choice) => {
                let default = if choice.won {
                    Action::NextLevel
                } else {
                    Action::LastSavedGame
                };
                self.tfl_after_epilogue(level, difficulty, choice, default);
            }
            PostgameRule::Dialog(choice) => {
                let page = Postgame {
                    report: PostgameReport {
                        end_code: end_reason,
                        epilogue,
                        ..PostgameReport::default()
                    },
                    art: Some(choice.art),
                    art_sequence: choice.art_sequence,
                    ambient: Some(choice.ambient),
                    exits: choice.exits.clone(),
                    ..Postgame::default()
                };
                let tfl = self.tfl_mut();
                tfl.level = Some((level, difficulty));
                tfl.epilogue = Some(choice.clone());
                self.state = State::Postgame(AfterMap {
                    screen: page,
                    next_mesh: choice.next_mesh,
                    skip_mesh: choice.skip_mesh,
                    network: None,
                });
            }
        }
        self.save_progress_if_changed();
    }

    pub(super) fn tfl_networked(&self, action: Option<&Action>) -> bool {
        self.net.is_some()
            || matches!(self.state, State::Net(_))
            || (matches!(self.state, State::MainMenu)
                && matches!(
                    action,
                    Some(Action::Multiplayer | Action::JoinByAddress { .. })
                ))
    }

    pub(super) fn tfl_after_network(&mut self) {
        if self.net.is_none() && matches!(self.state, State::MainMenu) {
            self.solo_back_to_menu::<TflFlow>();
        }
    }

    pub(super) fn tfl_act(&mut self, action: Action) {
        info!("TFL menus: {action:?}");
        match (&mut self.state, action) {
            (State::MainMenu, Action::Tutorial) => {
                self.set_last_saved(None);
                let tfl = self.tfl_mut();
                tfl.set_carry(None);
                let difficulty = tfl.prefs.difficulty;
                self.tfl_start_level(TFL_TRAINING_LEVEL, difficulty);
            }
            (State::MainMenu, Action::ReplayIntro) if self.main_menu.intro => {
                let movie = TflMovie {
                    id: mandrake_tag::tfl::menus::TFL_INTRO_MOVIE,
                    skippable: true,
                };
                self.tfl_movie(movie, AfterMovie::MainMenu);
            }
            (State::MainMenu, Action::OpenFilms) => self.solo_open_films::<TflFlow>(),
            (
                State::NewGame(new_game) | State::Playing(Some(OpenOverlay::NewGame(new_game))),
                Action::ChooseLevel(mesh),
            ) => {
                if new_game.levels.iter().any(|l| l.mesh == mesh) {
                    new_game.level = Some(mesh);
                }
            }
            (State::Briefing(_), Action::BriefingDone) => {
                if let Some((level, difficulty)) = self.tfl_mut().level {
                    self.tfl_enter_level(level, difficulty);
                }
            }
            (state, Action::ReloadPlugins)
                if !matches!(
                    state,
                    State::Loading(_) | State::Playing(_) | State::Restoring(_) | State::Quit
                ) =>
            {
                self.requests.push(Request::ReloadPlugins);
            }
            (_, action) => self.solo_act_common::<TflFlow>(action),
        }
    }

    pub(super) fn tfl_event(&mut self, event: GameEvent) {
        match (&self.state, event) {
            (State::Cutscene(_, AfterFilm::Tfl(then)), GameEvent::CutsceneOver) => {
                match then.clone() {
                    AfterMovie::MainMenu => self.tfl_main_menu(),
                    AfterMovie::Level { level, difficulty } => {
                        self.tfl_load_level(level, difficulty);
                    }
                    AfterMovie::Epilogue {
                        level,
                        difficulty,
                        choice,
                        action,
                    } => self.solo_leave_epilogue::<TflFlow>(level, difficulty, &choice, action),
                }
            }
            (_, event) => self.solo_event_common::<TflFlow>(event),
        }
    }

    fn tfl_main_menu(&mut self) {
        self.autosave_next = false;
        let tfl = self.tfl_mut();
        let (films, intro) = (tfl.has_films(), tfl.has_intro());
        self.main_menu = crate::MainMenu {
            new_game: true,
            tutorial: true,
            films,
            intro,
            saved_games: self.saves.any,
            multiplayer: self.networking.is_some(),
            preferences: false,
            music: self.catalog.menu_music.clone(),
        };
        self.state = State::MainMenu;
    }

    fn tfl_mark_visited(&mut self, level: FourCC) {
        if self.mark_level_visited(level, NO_PLUGIN, TFL_MAX_VISITED, "TFL progress") {
            self.tfl_mut().prefs.visited.push(level);
        }
    }

    fn tfl_start_level(&mut self, level: FourCC, difficulty: i16) {
        self.tfl_mark_visited(level);
        let tfl = self.tfl_mut();
        tfl.level = Some((level, difficulty));
        match TflPrologue::of_level(&tfl.archive, level) {
            Some(prologue) => {
                self.state = State::Briefing(Briefing {
                    art: Some(prologue.pictures),
                    art_plugins: Vec::new(),
                    title: Text(prologue.title),
                    text: Text(prologue.text),
                    captions: prologue.caption.into_iter().map(Text).collect(),
                    narration: prologue.music,
                });
            }
            None => self.tfl_enter_level(level, difficulty),
        }
    }

    fn tfl_enter_level(&mut self, level: FourCC, difficulty: i16) {
        match self.tfl_mut().level_movie(level, rules::PREGAME_FILM) {
            Some(movie) => self.tfl_movie(movie, AfterMovie::Level { level, difficulty }),
            None => self.tfl_load_level(level, difficulty),
        }
    }

    fn tfl_movie(&mut self, movie: TflMovie, then: AfterMovie) {
        let cutscene = Cutscene {
            name: format!("moov {}", movie.id),
            movie: Some(movie),
            m3: None,
        };
        self.state = State::Cutscene(cutscene, AfterFilm::Tfl(then));
    }

    fn tfl_load_level(&mut self, level: FourCC, difficulty: i16) {
        self.tfl_mut().level = Some((level, difficulty));
        self.game.mesh = Some(level);
        self.game.difficulty = difficulty;
        self.game.film = None;
        self.game.restore = false;
        self.requests.push(Request::LoadGame(GameStart {
            start: LevelStart::default(),
            mesh: level,
            difficulty,
            plugins: Vec::new(),
            veterans: Vec::new(),
            reset_rankings: false,
            film: None,
            restore: false,
            net: None,
        }));
        self.state = State::Loading(Loading::default());
    }

    fn tfl_start_chosen_level(&mut self, level: FourCC, difficulty: i16) {
        let tfl = self.tfl_mut();
        tfl.prefs.difficulty = difficulty;
        tfl.set_carry(None);
        if self.progress.difficulty != difficulty || self.progress.last_level != Some(level) {
            self.progress.difficulty = difficulty;
            self.progress.last_level = Some(level);
            self.progress_changed = true;
        }
        self.tfl_start_level(level, difficulty);
    }

    fn tfl_can_save(&self) -> bool {
        self.game.film.is_none()
            && self
                .tfl()
                .and_then(|t| t.level)
                .is_some_and(|(level, _)| level != TFL_TRAINING_LEVEL)
    }

    pub(super) fn tfl_continue_saved_game(&mut self, save: &SaveFile) {
        let level_diff = self.begin_restore_saved_game(
            save,
            LevelStart::default(),
            State::Loading(Loading::default()),
            "TFL",
        );
        self.tfl_mut().level = Some(level_diff);
    }

    fn tfl_load_film(&mut self, path: PathBuf) {
        self.game.film = Some(path.clone());
        self.requests.push(Request::LoadGame(GameStart {
            start: LevelStart::default(),
            mesh: FourCC([0; 4]),
            difficulty: self.game.difficulty,
            plugins: Vec::new(),
            veterans: Vec::new(),
            reset_rankings: false,
            film: Some(path),
            restore: false,
            net: None,
        }));
        self.state = State::Loading(Loading::default());
    }

    fn tfl_after_epilogue(
        &mut self,
        level: FourCC,
        difficulty: i16,
        choice: PostgameChoice,
        action: Action,
    ) {
        let index = if choice.won {
            rules::WIN_FILM
        } else {
            rules::LOSS_FILM
        };
        match self.tfl_mut().level_movie(level, index) {
            Some(movie) => self.tfl_movie(
                movie,
                AfterMovie::Epilogue {
                    level,
                    difficulty,
                    choice,
                    action,
                },
            ),
            None => self.solo_leave_epilogue::<TflFlow>(level, difficulty, &choice, action),
        }
    }
}

fn tfl_new_game(
    tfl: &TflGame,
    all_levels: bool,
    include_secret: bool,
    last: Option<FourCC>,
) -> NewGame {
    let plugin_first = tfl.active_plugin_first_solo();
    let levels: Vec<LevelEntry> = solo_levels_with_first(
        &tfl.archive,
        &tfl.prefs,
        plugin_first,
        all_levels,
        include_secret,
    )
    .into_iter()
    .map(|l| LevelEntry {
        mesh: l.id,
        name: Text(l.name),
        selectable: true,
        listed: true,
        order: 0,
    })
    .collect();
    let listed = |mesh: FourCC| levels.iter().any(|l| l.mesh == mesh).then_some(mesh);
    let level = last
        .and_then(listed)
        .or_else(|| plugin_first.and_then(listed))
        .or_else(|| listed(TFL_FIRST_LEVEL))
        .or_else(|| levels.first().map(|l| l.mesh));
    NewGame {
        levels,
        level,
        difficulties: tfl
            .difficulties()
            .into_iter()
            .map(|name| Difficulty {
                name: Text(name),
                description: Text::default(),
            })
            .collect(),
        difficulty: tfl.prefs.difficulty,
        can_start: true,
        ..NewGame::default()
    }
}
