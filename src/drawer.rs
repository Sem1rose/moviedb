use std::{
    cell::RefCell,
    collections::VecDeque,
    path::{Path, PathBuf},
    rc::Rc,
};

use itertools::Itertools;
use ratatui::{
    Frame,
    layout::{Offset, Rect, Size},
    macros::{constraint, line, span},
    style::{Stylize, palette::tailwind},
    text::Text,
    widgets::{Clear, Fill},
};

use crate::{
    config::Config,
    event_handler::{self, EventHandler},
    helpers,
    image_backend::RatatuiImage,
    popups::*,
    processors::Processor,
    screens::{Screen, main_screen::MainScreen},
    tokens::{OMDBTokens, PunchPlayTokens, SimklTokens, TMDBTokens, TraktTokens, simkl_tokens},
    types::{Entry, FxIndexMap, Movie},
};

#[derive(Default)]
pub struct Drawer {
    show_term_size_warning: bool,
    pub state:              (Option<usize>, Option<usize>),

    pub active_popup:   Option<Popup>,
    pub current_screen: Option<Screen>,
    pub popup_queue:    VecDeque<Popup>,
    pub screen_queue:   Vec<Screen>,
    pub image_renderer: RatatuiImage,

    active_processor_operation: bool,

    home_dir:  PathBuf,
    cache_dir: PathBuf,
}

#[macro_export]
macro_rules! new_popup {
    ($popup_enum:ident, $T:expr) => {
        Popup::$popup_enum(Box::new($T))
    };
    ($popup_enum:ident) => {
        Popup::$popup_enum(Box::default())
    };
}

const MINTERMSIZE: [u64; 2] = [100, 30];
impl Drawer {
    pub fn new(home_dir: &Path, cache_dir: &Path, config: Rc<RefCell<Config>>) -> Self {
        let popup_queue = if config.borrow().options.oob_done {
            let mut popups = Vec::with_capacity(6);
            if config.borrow_mut().options.tmdb_enabled {
                popups.push(new_popup!(TMDBInit, TMDBInitPopup::new(home_dir, false)));
            }
            if config.borrow_mut().options.trakt_enabled {
                popups.push(new_popup!(TraktInit, TraktInitPopup::new(home_dir, false)));
            }
            if config.borrow_mut().options.simkl_enabled {
                popups.push(new_popup!(SimklInit, SimklInitPopup::new(home_dir, false)));
            }
            if config.borrow_mut().options.punch_play_enabled {
                popups.push(new_popup!(
                    PunchPlayInit,
                    PunchPlayInitPopup::new(home_dir, false)
                ));
            }
            if config.borrow_mut().options.omdb_enabled {
                popups.push(new_popup!(OMDBInit, OMDBInitPopup::new(home_dir, false)));
            }

            popups
        } else {
            vec![new_popup!(OutOfBox)]
        }
        .into();

        Drawer {
            image_renderer: RatatuiImage::new(cache_dir),

            home_dir: home_dir.to_path_buf(),
            cache_dir: cache_dir.to_path_buf(),

            screen_queue: vec![Screen::MainScreen(MainScreen::new(
                home_dir,
                config.clone(),
            ))],
            popup_queue,

            ..Default::default()
        }
    }

    pub fn render_app(
        &mut self,
        frame: &mut Frame,
        event_handler: &mut EventHandler,
        processors: Vec<&Processor>,
    ) {
        self.state = (None, None);

        self.check_term_size(frame);
        self.image_renderer.update();

        self.draw_current_screen(&processors, frame, event_handler);

        self.try_pop_queues(event_handler);
        self.check_popups(event_handler);
        if !self.show_term_size_warning {
            if let Some(processor) = processors.iter().find(|x| x.needs_render()) {
                self.state = processor.get_state();
                processor.render(frame, &mut self.image_renderer, event_handler);
            } else if self.active_popup.is_some() {
                self.draw_popup(frame, event_handler);
            }

            self.draw_footer(frame, event_handler);
        }

        self.image_renderer.render(frame);
    }

    fn check_term_size(&mut self, frame: &Frame) {
        self.show_term_size_warning = (frame.area().width as u64) < MINTERMSIZE[0]
            || (frame.area().height as u64) < MINTERMSIZE[1];
    }

    fn draw_term_size_warning(&mut self, frame: &mut Frame) {
        let frame_area = frame.area();
        frame.render_widget(Fill::new(" ").bg(tailwind::SLATE.c950), frame.area());
        let lines = vec![
            line![
                span!("Terminal is too small: "),
                frame_area.width.to_string().red(),
                span!("x"),
                frame_area.height.to_string().red(),
            ],
            line!(),
            line![
                span!("Minimum size is: "),
                MINTERMSIZE[0].to_string().green(),
                span!("x"),
                MINTERMSIZE[1].to_string().green(),
            ],
        ];
        let area = frame_area.centered(constraint!(>= 0), constraint!(== lines.len() as u16));
        let text = Text::from_iter(lines).centered();

        frame.render_widget(text, area);
    }

    fn draw_current_screen(
        &mut self,
        processors: &[&Processor],
        frame: &mut Frame,
        event_handler: &mut EventHandler,
    ) {
        if self.show_term_size_warning {
            self.state = (None, None);
            self.draw_term_size_warning(frame);
        } else if let Some(current_screen) = self.current_screen.as_mut() {
            match current_screen {
                Screen::MainScreen(main_screen) => {
                    self.state = main_screen.get_state();
                    let active_operations = processors
                        .iter()
                        .filter_map(|x| x.active_operation())
                        .collect_vec();
                    self.active_processor_operation = !active_operations.is_empty();
                    main_screen.render(
                        active_operations.into_iter(),
                        frame,
                        &mut self.image_renderer,
                        event_handler,
                    );
                }
            }
        } else {
            frame.render_widget(Fill::new(" ").bg(tailwind::SLATE.c900), frame.area());
        }
    }

    fn try_pop_queues(&mut self, event_handler: &mut EventHandler) {
        if self.active_popup.is_none() {
            if !self.popup_queue.is_empty() {
                self.active_popup = self.popup_queue.pop_front();

                if matches!(self.active_popup, Some(Popup::AdvancedFilter(_))) {
                    event_handler.bind_immediate(|app| {
                        if let Some(Popup::AdvancedFilter(advanced_filter_popup)) =
                            app.drawer.active_popup.as_mut()
                        {
                            advanced_filter_popup.initialize(
                                &app.movies.borrow().values().collect_vec(),
                                &app.persons.borrow(),
                            );
                        }
                    });
                } else if matches!(self.active_popup, Some(Popup::FetchMovies(_))) {
                    event_handler.bind_immediate(|app| {
                        let lists = if let Some(Screen::MainScreen(main_screen)) =
                            app.drawer.current_screen.as_mut()
                        {
                            main_screen.lists.values().collect_vec()
                        } else {
                            vec![]
                        };

                        if let Some(Popup::FetchMovies(fetch_movies_popup)) =
                            app.drawer.active_popup.as_mut()
                        {
                            fetch_movies_popup.initialize(
                                app.tmdb_tokens.clone(),
                                app.trakt_tokens.clone(),
                                app.punch_play_tokens.clone(),
                                app.omdb_tokens.clone(),
                                app.movies.clone(),
                                &app.watched.borrow(),
                                app.persons.clone(),
                                app.collections.clone(),
                                &lists,
                            );
                        }
                    });
                }
            } else if !self.screen_queue.is_empty() {
                self.current_screen = self.screen_queue.pop();

                if matches!(self.current_screen, Some(Screen::MainScreen(_))) {
                    event_handler.bind_immediate(|app| {
                        app.initialize_processors();
                        if let Some(Screen::MainScreen(main_screen)) =
                            app.drawer.current_screen.as_mut()
                        {
                            if main_screen.initialize(
                                app.movies.clone(),
                                app.watched.clone(),
                                app.persons.clone(),
                                app.collections.clone(),
                            ) {
                                app.drawer.open_fetch_movies_popup();
                            }
                        }
                    });
                }
            }
        }
    }

    fn check_popups(&mut self, event_handler: &mut EventHandler) {
        if let Some(popup) = self.active_popup.as_mut() {
            self.state = popup.get_state();
            popup.update();

            match popup {
                // Popup::AppInit(app_init_popup) =>
                //     if app_init_popup.done {
                //         let movies = mem::take(&mut app_init_popup.movies);
                //         let watched = mem::take(&mut app_init_popup.watched);
                //         let persons = mem::take(&mut app_init_popup.persons);
                //         let collections = mem::take(&mut app_init_popup.collections);
                //         event_handler.bind_immediate(move |app, _| {
                //             app.initialize_data(movies, watched, persons, collections);
                //         });
                //     },
                Popup::Open(_) => (),
                Popup::ManagePlays(_) => (),
                Popup::ManageLists(_) => (),
                Popup::DeleteMovie(_) => (),
                Popup::AddMovie(add_movie_popup) => {
                    if let AddMoviePopupPhase::Done = add_movie_popup.phase {
                        let refetch_details = add_movie_popup.refetch_details;
                        event_handler.bind_immediate(move |app| {
                            if refetch_details {
                                app.update_movie_details();
                            } else {
                                app.add_movie();
                            }
                        });
                    }
                }
                Popup::TMDBInit(tmdb_init_popup) => {
                    if let TMDBInitPopupPhase::Done = tmdb_init_popup.phase {
                        let mut user_tokens = tmdb_init_popup.user_tokens.take();
                        event_handler.bind_immediate(move |app| {
                            if let Some(user_tokens) = user_tokens.take() {
                                app.set_tmdb_user_tokens(user_tokens);
                            }
                        });
                        self.close_popup();
                    }
                }
                Popup::TraktInit(trakt_init_popup) => {
                    if let TraktInitPopupPhase::Done = trakt_init_popup.phase {
                        let mut user_tokens = trakt_init_popup.user_tokens.take();
                        event_handler.bind_immediate(move |app| {
                            if let Some(user_tokens) = user_tokens.take() {
                                app.set_trakt_user_tokens(user_tokens);
                            }
                        });
                        self.close_popup();
                    }
                }
                Popup::SimklInit(simkl_init_popup) => {
                    if let SimklInitPopupPhase::Done = simkl_init_popup.phase {
                        let mut user_tokens = simkl_init_popup.user_tokens.take();
                        event_handler.bind_immediate(move |app| {
                            if let Some(user_tokens) = user_tokens.take() {
                                app.set_simkl_user_tokens(user_tokens);
                            }
                        });
                        self.close_popup();
                    }
                }
                Popup::PunchPlayInit(punch_play_init_popup) =>
                    if let PunchPlayInitPopupPhase::Done = punch_play_init_popup.phase {
                        let mut user_tokens = punch_play_init_popup.user_tokens.take();
                        event_handler.bind_immediate(move |app| {
                            if let Some(user_tokens) = user_tokens.take() {
                                app.set_punch_play_user_tokens(user_tokens);
                            }
                        });
                        self.close_popup();
                    },
                Popup::OMDBInit(omdb_init_popup) =>
                    if omdb_init_popup.done {
                        let mut user_tokens = omdb_init_popup.user_tokens.take();
                        event_handler.bind_immediate(move |app| {
                            if let Some(user_tokens) = user_tokens.take() {
                                app.set_omdb_user_tokens(user_tokens);
                            }
                        });
                        self.close_popup();
                    },
                Popup::OutOfBox(_) => (),
                Popup::AdvancedFilter(_) => (),
                Popup::FetchMovies(fetch_movies_popup) =>
                    if fetch_movies_popup.done {
                        event_handler.bind_immediate(|app| {
                            app.save_data(true, false, true, true);
                            if let Some(Screen::MainScreen(main_screen)) =
                                app.drawer.current_screen.as_mut()
                            {
                                main_screen.filter_sort_movies(false);
                            }
                            app.drawer.close_popup();
                        });
                    },
                Popup::ChangeArtworks(_) => (),
            }
        }
    }

    fn draw_popup(&mut self, frame: &mut Frame, event_handler: &mut EventHandler) {
        if let Some(active_popup) = self.active_popup.as_mut() {
            active_popup.render(frame, event_handler, &mut self.image_renderer);
        }
    }

    fn draw_footer(&mut self, frame: &mut Frame, event_handler: &mut EventHandler) {
        let area = frame.area();
        let area = area
            .resize(Size::new(area.width, 2))
            .offset(Offset::new(0, area.height as i32 - 2));

        frame.render_widget(Clear, area);
        frame.render_widget(Fill::new(" ").bg(tailwind::EMERALD.c950), area);

        // ↔⇆⬌⬍⮀⬅⬆⬇←↕→↓↹•↵⏎
        let bind_to_string = |bind: event_handler::Bind| {
            match bind {
                event_handler::Bind::Horizontal => {
                    span!(" ←→ ")
                }
                event_handler::Bind::Vertical => span!(" ↕ "),
                event_handler::Bind::Enter => span!(" ↵ "),
                event_handler::Bind::Esc => span!(" Esc "),
                event_handler::Bind::Tab => span!(" ↹ "),
                event_handler::Bind::Key(x) => {
                    span!(format!(" {} ", if x == " " { "␣" } else { &x }))
                }
                _ => "_".into(),
            }
            .bold()
            .fg(tailwind::AMBER.c600)
        };

        let num_items_per_row = area.width.div_ceil(20);
        let binds = event_handler.get_key_binds_descriptions(self, 20);

        let len_item = area.width.div_ceil(num_items_per_row);
        let verts = (0..area.height)
            .map(|i| Rect::new(area.x, area.y + i, area.width, 1))
            .collect_vec();
        let mut areas = verts.iter().flat_map(|&area| {
            (0..num_items_per_row)
                .map(|i| {
                    Rect::new(
                        area.x + i * len_item,
                        area.y,
                        len_item.min(area.width - i * len_item - 1),
                        area.height,
                    )
                })
                .collect_vec()
        });

        binds.into_iter().for_each(|(bind, description)| {
            let area = areas.next().unwrap();
            let bind = bind_to_string(bind);
            let desc = helpers::ellipsize_string(&description, area.width as usize - bind.width());
            frame.render_widget(line![bind, span!(desc).fg(tailwind::SLATE.c500)], area);
        });
    }

    pub fn stash_current_popup(&mut self) {
        if let Some(popup) = self.active_popup.take() {
            self.popup_queue.push_front(popup);
        }
    }

    // pub fn open_tmdb_init_popup(&mut self) {
    //     self.popup_queue.push_front(new_popup!(
    //         TMDBInit,
    //         TMDBInitPopup::new(&self.home_dir, true)
    //     ));
    // }

    pub fn open_punch_play_init_popup(&mut self) {
        self.popup_queue.push_front(new_popup!(
            PunchPlayInit,
            PunchPlayInitPopup::new(&self.home_dir, true)
        ));
    }

    // pub fn open_simkl_init_popup(&mut self) {
    //     self.popup_queue.push_front(new_popup!(
    //         SimklInit,
    //         SimklInitPopup::new(&self.home_dir, true,)
    //     ));
    // }

    pub fn open_trakt_init_popup(&mut self) {
        self.popup_queue.push_front(new_popup!(
            TraktInit,
            TraktInitPopup::new(&self.home_dir, true)
        ));
    }

    // pub fn open_omdb_init_popup(&mut self) {
    //     self.popup_queue.push_front(new_popup!(
    //         OMDBInit,
    //         OMDBInitPopup::new(&self.home_dir, true)
    //     ));
    // }

    pub fn open_fetch_movies_popup(&mut self) {
        self.popup_queue.push_back(new_popup!(FetchMovies));
    }

    pub fn open_change_artwork_popup(&mut self, tmdb_tokens: &TMDBTokens) {
        if let Some(Screen::MainScreen(main_screen)) = self.current_screen.as_ref() {
            self.popup_queue.push_back(new_popup!(
                ChangeArtworks,
                ChangeArtworksPopup::new(
                    main_screen.current_movie().unwrap(),
                    tmdb_tokens.access_token()
                )
            ));
        }
    }

    pub fn open_add_movie_popup(
        &mut self,
        tmdb_tokens: TMDBTokens,
        trakt_tokens: TraktTokens,
        simkl_tokens: SimklTokens,
        punch_play_tokens: PunchPlayTokens,
        omdb_tokens: OMDBTokens,
        take_rating: bool,
    ) {
        self.popup_queue.push_back(new_popup!(
            AddMovie,
            AddMoviePopup::new(
                tmdb_tokens,
                trakt_tokens,
                simkl_tokens,
                punch_play_tokens,
                omdb_tokens,
                take_rating,
                &self.cache_dir,
            )
        ));
    }

    pub fn open_refetch_details_popup(
        &mut self,
        tmdb_tokens: TMDBTokens,
        trakt_tokens: TraktTokens,
        simkl_tokens: SimklTokens,
        punch_play_tokens: PunchPlayTokens,
        omdb_tokens: OMDBTokens,
    ) {
        if let Some(Screen::MainScreen(main_screen)) = self.current_screen.as_mut() {
            self.popup_queue.push_back(new_popup!(
                AddMovie,
                AddMoviePopup::new_refetch_details(
                    main_screen.current_movie().unwrap().id,
                    tmdb_tokens,
                    trakt_tokens,
                    simkl_tokens,
                    punch_play_tokens,
                    omdb_tokens,
                    &self.cache_dir,
                )
            ));
        }
    }

    pub fn open_manage_plays_popup(&mut self, watched: &FxIndexMap<u64, Entry>) {
        if let Some(Screen::MainScreen(main_screen)) = self.current_screen.as_mut() {
            let entry = watched.get(&main_screen.current_movie().unwrap().id);
            self.popup_queue.push_back(new_popup!(
                ManagePlays,
                ManagePlaysPopup::new(entry.cloned())
            ));
        }
    }

    pub fn open_add_play_popup(&mut self) {
        self.popup_queue
            .push_back(new_popup!(ManagePlays, ManagePlaysPopup::new_add_play()));
    }

    pub fn open_edit_movie_popup(&mut self, watched: &FxIndexMap<u64, Entry>) {
        if let Some(Screen::MainScreen(main_screen)) = self.current_screen.as_mut() {
            let entry = &watched[&main_screen.current_movie().unwrap().id];
            self.popup_queue.push_back(new_popup!(
                ManagePlays,
                ManagePlaysPopup::new_edit_rating(entry)
            ));
        }
    }

    pub fn open_open_popup(&mut self) {
        if let Some(Screen::MainScreen(main_screen)) = self.current_screen.as_mut() {
            self.popup_queue.push_back(new_popup!(
                Open,
                OpenPopup::new(
                    main_screen.current_movie().unwrap().clone(),
                    main_screen.selected_movie_rect.unwrap(),
                )
            ));
        }
    }

    pub fn open_delete_movie_popup(&mut self, movies: &FxIndexMap<u64, Movie>) {
        if let Some(Screen::MainScreen(main_screen)) = self.current_screen.as_mut() {
            if let Some(name) = movies
                .get(&main_screen.current_movie().unwrap().id)
                .map(|x| &x.title)
            {
                self.popup_queue
                    .push_back(new_popup!(DeleteMovie, DeleteMoviePopup::new(name)));
            }
        }
    }

    pub fn open_advanced_filter_popup(&mut self) {
        if let Some(Screen::MainScreen(main_screen)) = self.current_screen.as_mut() {
            self.popup_queue.push_back(new_popup!(
                AdvancedFilter,
                AdvancedFilterPopup::new(&main_screen.filter_criteria)
            ));
        }
    }

    pub fn open_manage_lists_popup(&mut self) {
        self.popup_queue.push_back(new_popup!(ManageLists));
    }

    pub fn close_popup(&mut self) {
        self.active_popup = None;
    }

    pub fn should_refresh_immediate(&mut self) -> bool {
        false
    }

    pub fn should_refresh_delayed(&mut self) -> bool {
        (if let Some(active_popup) = self.active_popup.as_ref() {
            active_popup.update_next_frame()
        } else {
            false
        }) | !self.image_renderer.images_drawn
            | self.active_processor_operation
    }
}
