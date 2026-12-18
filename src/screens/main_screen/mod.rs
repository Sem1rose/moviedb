use std::{
    cell::RefCell,
    fs,
    path::{Path, PathBuf},
    rc::Rc,
};

use chrono::{DateTime, Datelike, NaiveDate, Utc};
use itertools::Itertools;
use log::error;
use nucleo_matcher::{Config as MatcherConfig, Matcher, pattern::Atom};
use ratatui::{
    Frame,
    layout::{Offset, Position, Rect, Size},
    macros::{horizontal, vertical},
    style::{Style, Stylize, palette::tailwind},
    symbols::border,
    text::Text,
    widgets::{Block, Borders, Clear, Fill, Padding},
};
use ratatui_textarea::TextArea;
use strum::IntoEnumIterator;
use throbber_widgets_tui::{Throbber, ThrobberState};

use crate::{
    config::Config,
    event_handler::{self, EventHandler},
    helpers::{self, SuperOrd},
    image_backend::RatatuiImage,
    load_file, pop_criterion,
    screens::Screen,
    sources::{punch_play, simkl, tmdb, trakt},
    tokens::{PunchPlayTokens, SimklTokens, TMDBTokens, TraktTokens},
    types::{
        Collection, Entry, FilterCriterion, FxIndexMap, List, ListID, ListItem, Movie, Person,
        RatingSource, Sort,
    },
    widgets::{self, ContextMenu, Orientation, ScrolledList},
};

mod description;
mod header;
mod list;

pub use description::*;
pub use list::*;

const CONTEXT_MENU_MODEL: [&str; 7] = [
    "Add play",
    "Edit",
    "Open",
    "Manage plays",
    "Change artworks",
    "Refetch details",
    "Delete",
];
#[derive(Default)]
pub struct MainScreen {
    tab:                     usize,
    item:                    usize,
    pub sort:                Sort,
    pub drawing_images:      bool,
    pub sort_ascending:      bool,
    pub filter_criteria:     Vec<FilterCriterion>,
    pub search_input:        TextArea<'static>,
    pub selected_movie_rect: Option<Rect>,
    tick:                    u64,
    throbber_state:          ThrobberState,

    pub selected_list: ListID,
    pub lists:         FxIndexMap<ListID, List>,

    pub movies:          Rc<RefCell<FxIndexMap<u64, Movie>>>,
    pub watched:         Rc<RefCell<FxIndexMap<u64, Entry>>>,
    pub persons:         Rc<RefCell<FxIndexMap<u64, Person>>>,
    pub collections:     Rc<RefCell<FxIndexMap<u64, Collection>>>,
    pub filtered_movies: Vec<Movie>,

    movies_list:        ScrolledList,
    movies_description: MoviesDescription,
    sort_popup:         ContextMenu,
    context_menu_pos:   Option<Position>,
    context_menu_model: Vec<usize>,
    context_menu:       ContextMenu,

    home_dir: PathBuf,
}

const PROCESSOR_INDICATOR_SIZE: Size = Size {
    width:  32,
    height: 4,
};
impl MainScreen {
    pub fn get_state(&self) -> (Option<usize>, Option<usize>) {
        (Some(self.tab), Some(self.item))
    }

    pub fn new(home_dir: &Path, _config: Rc<RefCell<Config>>) -> Self {
        Self {
            lists: FxIndexMap::from_iter(
                load_file!("lists", home_dir)
                    .unwrap_or(vec![])
                    .into_iter()
                    .map(|x: List| (x.id, x)),
            ),

            movies_list: ScrolledList::new(Orientation::Vertical, MOVIE_WIDGET_HEIGHT as u16),
            sort_popup: ContextMenu::new(vec![], 6, None, false).with_submenu(
                <usize>::from(Sort::Rating(Default::default())),
                RatingSource::iter()
                    .map(|x| x.as_ref().to_string())
                    .enumerate()
                    .collect_vec(),
                6,
                None,
            ),
            context_menu: ContextMenu::new(vec![], 5, None, false),

            home_dir: home_dir.to_path_buf(),

            ..Default::default()
        }
    }

    pub fn initialize(
        &mut self,
        movies: Rc<RefCell<FxIndexMap<u64, Movie>>>,
        watched: Rc<RefCell<FxIndexMap<u64, Entry>>>,
        persons: Rc<RefCell<FxIndexMap<u64, Person>>>,
        collections: Rc<RefCell<FxIndexMap<u64, Collection>>>,
    ) -> bool {
        self.movies = movies;
        self.watched = watched;
        self.persons = persons;
        self.collections = collections;

        if self.lists.is_empty() || !self.lists.keys().any(|x| *x == ListID::Watchlist) {
            self.lists.insert_before(
                0,
                ListID::Watchlist,
                List {
                    id: ListID::Watchlist,
                    name: "Watchlist".into(),
                    items: Default::default(),
                    readonly: false,

                    ..Default::default()
                },
            );
            self.save_lists();
        }

        let fetch_movies = {
            let movies_borrowed = self.movies.borrow();
            self.get_list_ids()
                .iter()
                .any(|x| !movies_borrowed.contains_key(x))
        };
        if fetch_movies {
            true
        } else {
            self.filter_sort_movies(false);

            false
        }
    }

    pub fn save_lists(&self) {
        let path = &self.home_dir.join("lists.json");
        match serde_json::to_string(
            &self
                .lists
                .values()
                .filter(|x| !x.temp.unwrap_or_default())
                .collect_vec(),
        ) {
            Err(error) => {
                error!("Error while trying to serialize {}: {error}", "lists")
            }
            Ok(serialized) => {
                _ = fs::rename(path, self.home_dir.join("lists").with_extension("json.bak"));
                if let Err(error) = fs::write(path, serialized) {
                    error!("Error while trying to save {}: {error}", "lists")
                }
            }
        }
    }

    pub fn add_list(&mut self, list: List) {
        match self.lists.entry(list.id) {
            indexmap::map::Entry::Occupied(mut occupied_entry) => {
                occupied_entry.get_mut().name = list.name;
                occupied_entry.get_mut().items = list.items;
                occupied_entry.get_mut().readonly = list.readonly;
            }
            indexmap::map::Entry::Vacant(vacant_entry) => {
                vacant_entry.insert_entry(list);
            }
        }

        self.save_lists();
    }

    pub fn update_list(
        &mut self,
        id: ListID,
        items: Vec<ListItem>,
        deleted_items: Option<Vec<u64>>,
        overwrite: bool,
    ) {
        self.lists.entry(id).and_modify(|x| {
            if overwrite {
                x.items = items.into_iter().map(|x| (x.id, x)).collect();
            } else {
                x.items.extend(
                    items
                        .into_iter()
                        .filter_map(|y| {
                            if !x.items.contains_key(&y.id) {
                                Some((y.id, y))
                            } else {
                                None
                            }
                        })
                        .collect_vec(),
                );
                if let Some(deleted_items) = deleted_items {
                    x.items.retain(|x, _| !deleted_items.contains(x));
                }
            }
        });

        self.save_lists();
    }

    pub fn open_list_by_id(&mut self, id: ListID, event_handler: &mut EventHandler) -> bool {
        if self.selected_list == id {
            return false;
        }

        if matches!(id, ListID::Watched | ListID::All) || self.lists.contains_key(&id) {
            self.selected_list = id;

            if !self.lists.get(&id).and_then(|x| x.temp).unwrap_or_default() {
                self.lists.retain(|_, v| !v.temp.unwrap_or_default());
            }

            let available_sort_options = self.get_available_sort_options();
            self.sort = *available_sort_options.first().unwrap();

            let fetch_movies = {
                let movies_borrowed = self.movies.borrow();
                self.get_list_ids()
                    .iter()
                    .any(|x| !movies_borrowed.contains_key(x))
            };
            if fetch_movies {
                event_handler.bind_immediate(|app| app.drawer.open_fetch_movies_popup());

                false
            } else {
                self.filter_sort_movies(false);

                true
            }
        } else {
            false
        }
    }

    pub fn open_new_temp_list(&mut self, id: ListID, event_handler: &mut EventHandler) {
        match id {
            ListID::Collection(collection_id) => {
                let collection = self
                    .collections
                    .borrow()
                    .get(&collection_id)
                    .unwrap()
                    .clone();
                self.lists.insert(
                    id,
                    List {
                        id,
                        temp: Some(true),
                        name: collection.name.clone(),
                        items: FxIndexMap::from_iter(collection.parts.iter().map(|&x| {
                            (
                                x,
                                ListItem {
                                    id:       x,
                                    added_at: Default::default(),
                                },
                            )
                        })),
                        readonly: true,
                    },
                );

                self.open_list_and_select_movie(
                    id,
                    self.current_movie().map(|x| x.id).unwrap_or_default(),
                    event_handler,
                );
            }
            _ => (),
        }
    }

    pub fn try_open_temp_list(&mut self, id: ListID, event_handler: &mut EventHandler) {
        if !self.open_list_and_select_movie(
            id,
            self.current_movie().map(|x| x.id).unwrap_or_default(),
            event_handler,
        ) {
            self.open_new_temp_list(id, event_handler)
        }
    }

    pub fn open_list_and_select_movie(
        &mut self,
        list_id: ListID,
        movie_id: u64,
        event_handler: &mut EventHandler,
    ) -> bool {
        if self.open_list_by_id(list_id, event_handler) {
            let pos = self.filtered_movies.iter().position(|x| x.id == movie_id);
            if let Some(index) = pos {
                self.movies_list
                    .goto_index(index, true, self.filtered_movies.len());
            }

            true
        } else {
            false
        }
    }

    pub fn open_list(
        &mut self,
        index: usize,
        and_select_movie: Option<u64>,
        event_handler: &mut EventHandler,
    ) -> bool {
        if index > self.lists.len() + 1 {
            return false;
        }

        if let Some(movie_id) = and_select_movie {
            self.open_list_and_select_movie(
                if index == 0 {
                    ListID::All
                } else if index == 1 {
                    ListID::Watched
                } else {
                    self.lists[index - 2].id
                },
                movie_id,
                event_handler,
            )
        } else {
            self.open_list_by_id(
                if index == 0 {
                    ListID::All
                } else if index == 1 {
                    ListID::Watched
                } else {
                    self.lists[index - 2].id
                },
                event_handler,
            )
        }
    }

    pub fn get_list_ids(&self) -> Vec<u64> {
        if matches!(&self.selected_list, ListID::Watched) {
            self.watched.borrow().keys().copied().collect()
        } else if matches!(&self.selected_list, ListID::All) {
            self.movies.borrow().keys().copied().collect()
        } else {
            self.lists
                .get(&self.selected_list)
                .map(|x| x.items.keys().copied().collect_vec())
                .unwrap()
        }
    }

    fn get_list_movies(&self) -> Vec<Movie> {
        let movies_borrowed = self.movies.borrow();
        self.get_list_ids()
            .iter()
            .map(|id| movies_borrowed[id].clone())
            .collect()
    }

    fn list_editable(&self) -> bool {
        matches!(self.selected_list, ListID::Watched | ListID::Watchlist)
            || !(matches!(self.selected_list, ListID::Collection(_) | ListID::All)
                || self.lists[&self.selected_list].readonly)
    }

    fn refetch_current_list(
        &mut self,
        watched: &FxIndexMap<u64, Entry>,
        tmdb_tokens: &TMDBTokens,
        trakt_tokens: &TraktTokens,
        simkl_tokens: &SimklTokens,
        punch_play_tokens: &PunchPlayTokens,
    ) {
        match self.selected_list {
            ListID::Watchlist => {
                let items = [
                    simkl::movie::get_user_watchlist(
                        simkl_tokens.access_token(),
                        simkl_tokens.client_id(),
                        simkl_tokens.app_name(),
                        simkl_tokens.app_version(),
                    )
                    .unwrap_or_default()
                    .movies
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|x| {
                        x.show_or_movie
                            .ids
                            .tmdb
                            .and_then(|x| x.parse().ok())
                            .map(|id| ListItem {
                                id,
                                added_at: x.added_to_watchlist_at,
                            })
                    })
                    .collect_vec(),
                    punch_play::movie::get_user_watchlist(punch_play_tokens.access_token())
                        .unwrap_or_default()
                        .into_iter()
                        .filter_map(|x| {
                            if x.item_type == "movie" {
                                Some(ListItem {
                                    id:       x.tmdb_id,
                                    added_at: x.added_at.unwrap_or(DateTime::<Utc>::MIN_UTC),
                                })
                            } else {
                                None
                            }
                        })
                        .collect_vec(),
                    tmdb::movie::get_user_watchlist(
                        tmdb_tokens.access_token(),
                        tmdb_tokens.account_id(),
                    )
                    .unwrap_or_default()
                    .into_iter()
                    .map(|x| ListItem {
                        id:       x.id,
                        added_at: DateTime::<Utc>::MIN_UTC,
                    })
                    .collect_vec(),
                ]
                .into_iter()
                .flatten();

                self.update_list(
                    ListID::Watchlist,
                    items
                        .sorted_by_key(|x| x.id)
                        .dedup_by(|a, b| a.id == b.id)
                        .filter(|x| !watched.contains_key(&x.id))
                        .collect_vec(),
                    None,
                    false,
                );
            }
            ListID::TMDB(id) => {
                if let Ok(list_details) =
                    tmdb::list::get_list_details(tmdb_tokens.access_token(), id)
                {
                    self.add_list(List::from_tmdb(list_details, false));
                }
            }
            ListID::Trakt(id) => {
                if let Ok(list_details) = trakt::list::get_list_details(
                    trakt_tokens.client_id(),
                    trakt_tokens.access_token(),
                    id,
                ) {
                    self.add_list(List::from_trakt(list_details, false));
                }
            }
            ListID::PunchPlay(id) => {
                if let Ok(list_details) =
                    punch_play::list::get_list_details(punch_play_tokens.access_token(), id)
                {
                    self.add_list(List::from_punch_play(list_details, false));
                }
            }
            ListID::Collection(id) => {
                if let Ok(collection_details) =
                    tmdb::collection::get_collection_details(tmdb_tokens.access_token(), id)
                {
                    self.add_list(List::from_collection(collection_details));
                }
            }
            ListID::All => (),
            ListID::Watched => (),
            ListID::Local(_) => (),
        }
    }

    pub fn current_movie(&self) -> Option<&Movie> {
        self.filtered_movies.get(self.movies_list.selected_index)
    }

    pub fn goto_index(&mut self, index: isize) {
        let index = if index.is_negative() {
            (self.filtered_movies.len() as isize + index) as usize
        } else {
            (index as usize).min(self.filtered_movies.len() - 1)
        };

        self.movies_list
            .goto_index(index, false, self.filtered_movies.len());
    }

    fn find_and_goto_movie(&mut self) {
        let search_text = &self.search_input.lines()[0];
        if search_text.is_empty() {
            return;
        }

        let mut conf = MatcherConfig::DEFAULT;
        conf.prefer_prefix = true;
        let mut matcher = Matcher::new(conf);
        let pattern = Atom::parse(
            search_text,
            nucleo_matcher::pattern::CaseMatching::Ignore,
            nucleo_matcher::pattern::Normalization::Smart,
        );
        let mut scores = vec![];
        for movie in &self.filtered_movies {
            if let Some(score) = pattern.score(
                nucleo_matcher::Utf32Str::Ascii(
                    movie
                        .title
                        .clone() // + " " + &movie.release_date.year().to_string())
                        .to_string()
                        .as_bytes(),
                ),
                &mut matcher,
            ) {
                scores.push((score, movie));
            }
        }

        scores.sort_by_key(|x| x.0);
        scores.reverse();

        if let Some(&(_, movie)) = scores.first() {
            let index = self
                .filtered_movies
                .iter()
                .position(|x| x == movie)
                .unwrap();

            self.movies_list
                .goto_index(index, true, self.filtered_movies.len());
        }
    }

    fn filter_movies(&mut self) {
        let mut movies = self.get_list_movies();
        for criterion in &self.filter_criteria {
            match criterion {
                FilterCriterion::Title(name, _) if !name.is_empty() => {
                    if name.is_empty() {
                        continue;
                    }
                    let mut conf: MatcherConfig = MatcherConfig::DEFAULT;
                    conf.prefer_prefix = true;
                    let mut matcher = Matcher::new(conf);
                    let pattern = Atom::parse(
                        name,
                        nucleo_matcher::pattern::CaseMatching::Ignore,
                        nucleo_matcher::pattern::Normalization::Smart,
                    );
                    let mut scores = vec![];
                    for movie in &movies {
                        if let Some(score) = pattern.score(
                            nucleo_matcher::Utf32Str::Ascii(
                                movie
                                    .title
                                    .clone()
                                    // + " "
                                    // + &movie.release_date.year().to_string())
                                    .to_string()
                                    .as_bytes(),
                            ),
                            &mut matcher,
                        ) {
                            scores.push((score, movie));
                        }
                    }

                    if let Sort::Relevance = self.sort {
                        scores.sort_by_key(|x| x.0);
                        if !self.sort_ascending {
                            scores.reverse();
                        }
                    }
                    movies = scores.iter().map(|&(_, movie)| movie.clone()).collect();
                }
                FilterCriterion::Title(_, _) => (),
                FilterCriterion::Actors(actors, contains_all, inverted) => {
                    movies.retain(|x| if *contains_all {
                        actors.iter().all(|y| x.credits.cast.iter().map(|x| x.id).contains(y))
                        } else {
                            actors.iter().any(|y| x.credits.cast.iter().map(|x| x.id).contains(y))
                            } ^ *inverted);
                }
                FilterCriterion::Director(director, inverted) => {
                    movies.retain(|x| {
                        x.credits
                            .crew
                            .iter()
                            .filter_map(|x| (x.job_or_character == "Director").then_some(x.id))
                            .contains(director)
                            ^ *inverted
                    });
                }
                FilterCriterion::Genres(genres, contains_all, inverted) => {
                    movies.retain(|x| if *contains_all {genres.iter().all(|y| x.genres.contains(y))} else {genres.iter().any(|y| x.genres.contains(y))} ^ *inverted);
                }
                FilterCriterion::Released(lower_bound, upper_bound, inverted) => {
                    movies.retain(|x| {
                        x.release_date
                            .map(|release_date| {
                                (release_date.year() as u64).is_between(lower_bound, upper_bound)
                                    ^ *inverted
                            })
                            .unwrap_or_default()
                    });
                }
                FilterCriterion::FirstWatched(lower_bound, upper_bound, inverted) => {
                    let watched_borrowed = self.watched.borrow();
                    movies.retain(|x| {
                        watched_borrowed
                            .get(&x.id)
                            .map(|y| {
                                (y.get_first_play().year() as u64)
                                    .is_between(lower_bound, upper_bound)
                                    ^ *inverted
                            })
                            .unwrap_or_default()
                    });
                }
                FilterCriterion::LastWatched(lower_bound, upper_bound, inverted) => {
                    let watched_borrowed = self.watched.borrow();
                    movies.retain(|x| {
                        watched_borrowed
                            .get(&x.id)
                            .map(|y| {
                                (y.get_latest_play().year() as u64)
                                    .is_between(lower_bound, upper_bound)
                                    ^ *inverted
                            })
                            .unwrap_or_default()
                    });
                }
                FilterCriterion::Rating(rating, ordering, inverted) => {
                    movies.retain(|x| {
                        (x.get_first_external_rating().partial_cmp(rating).unwrap() == *ordering)
                            ^ *inverted
                    });
                }
                FilterCriterion::UserRating(rating, ordering, inverted) => {
                    let watched_borrowed = self.watched.borrow();
                    movies.retain(|x| {
                        watched_borrowed
                            .get(&x.id)
                            .map(|y| {
                                (y.get_user_rating().partial_cmp(rating).unwrap() == *ordering)
                                    ^ *inverted
                            })
                            .unwrap_or_default()
                    });
                }
                FilterCriterion::Language(language, inverted) => {
                    movies.retain(|x| (*language == x.language) ^ *inverted);
                }
                FilterCriterion::Country(country, inverted) => {
                    movies.retain(|x| (x.origin_country == *country) ^ *inverted);
                }
                FilterCriterion::Certification(certifications, inverted) => {
                    movies.retain(|x| certifications.contains(&x.certification) ^ *inverted);
                }
            }
        }

        self.filtered_movies = movies;
    }

    fn get_available_sort_options(&self) -> Vec<Sort> {
        Sort::iter()
            .filter(|x| match x {
                Sort::MostRecent => match self.selected_list {
                    ListID::Collection(_) | ListID::All => false,
                    ListID::Local(_) | ListID::TMDB(_) | ListID::PunchPlay(_) =>
                        !self.lists[&self.selected_list].readonly,
                    _ => true,
                },
                Sort::ListOrder => !matches!(
                    self.selected_list,
                    ListID::All | ListID::Watched | ListID::Watchlist | ListID::Collection(_)
                ),
                Sort::ReleaseDate => true,
                Sort::Rating(_) => true,
                Sort::Name => true,
                Sort::FirstWatched =>
                    if matches!(self.selected_list, ListID::Watchlist) {
                        false
                    } else {
                        let watched_borrowed = self.watched.borrow();
                        self.get_list_ids()
                            .iter()
                            .any(|x| watched_borrowed.contains_key(x))
                    },
                Sort::UserRating =>
                    if matches!(self.selected_list, ListID::Watchlist) {
                        false
                    } else {
                        let watched_borrowed = self.watched.borrow();
                        self.get_list_ids()
                            .iter()
                            .any(|x| watched_borrowed.contains_key(x))
                    },
                Sort::Relevance => !self.search_input.is_empty(),
            })
            .collect_vec()
    }

    fn sort_movies(&mut self) {
        match self.sort {
            Sort::UserRating => {
                self.filtered_movies.sort_by(|x, y| {
                    self.watched
                        .borrow()
                        .get(&x.id)
                        .map(|x| x.get_user_rating())
                        .unwrap_or(if self.sort_ascending {
                            f64::INFINITY
                        } else {
                            f64::NEG_INFINITY
                        })
                        .total_cmp(
                            &self
                                .watched
                                .borrow()
                                .get(&y.id)
                                .map(|y| y.get_user_rating())
                                .unwrap_or(if self.sort_ascending {
                                    f64::INFINITY
                                } else {
                                    f64::NEG_INFINITY
                                }),
                        )
                });
                if !self.sort_ascending {
                    self.filtered_movies.reverse();
                }
            }
            Sort::Rating(rating_source) => {
                self.filtered_movies
                    .sort_by(|a, b| a.cmp_rating(b, rating_source));
                if !self.sort_ascending {
                    self.filtered_movies.reverse();
                }
            }
            Sort::Name => {
                self.filtered_movies.sort_by_key(|x| x.title.clone());
                if self.sort_ascending {
                    self.filtered_movies.reverse();
                }
            }
            Sort::ReleaseDate => {
                self.filtered_movies.sort_by_key(|x| {
                    x.release_date.unwrap_or(if self.sort_ascending {
                        NaiveDate::MAX
                    } else {
                        NaiveDate::MIN
                    })
                });
                if !self.sort_ascending {
                    self.filtered_movies.reverse();
                }
            }
            Sort::FirstWatched => {
                self.filtered_movies.sort_by_key(|x| {
                    self.watched
                        .borrow()
                        .get(&x.id)
                        .map(|x| x.get_first_play())
                        .unwrap_or_default()
                });
                if !self.sort_ascending {
                    self.filtered_movies.reverse();
                }
            }
            Sort::MostRecent => {
                if let Some(list) = self.lists.get(&self.selected_list) {
                    self.filtered_movies.sort_by_key(|x| {
                        list.items
                            .get(&x.id)
                            .map(|x| x.added_at)
                            .unwrap_or_default()
                    });
                } else {
                    self.filtered_movies.sort_by_key(|x| {
                        self.watched
                            .borrow()
                            .get(&x.id)
                            .map(|x| x.get_latest_play())
                            .unwrap_or_default()
                    });
                }
                if !self.sort_ascending {
                    self.filtered_movies.reverse();
                }
            }
            Sort::ListOrder =>
                if self.sort_ascending {
                    self.filtered_movies.reverse();
                },
            Sort::Relevance => (),
        }
    }

    pub fn filter_sort_movies(&mut self, keep_selected: bool) {
        let selected_movie_id = self.current_movie().map(|x| x.id).unwrap_or(u64::MAX);

        self.filter_movies();

        match self.sort {
            Sort::Relevance => {}
            _ => {
                self.sort_movies();
            }
        }

        if keep_selected {
            let pos = self
                .filtered_movies
                .iter()
                .position(|x| x.id == selected_movie_id);
            if let Some(index) = pos {
                self.movies_list
                    .goto_index(index, true, self.filtered_movies.len());
            } else {
                self.movies_list.reset();
            }
        } else {
            self.movies_list.reset();
        }
    }

    pub fn render_context_menu(
        &mut self,
        frame: &mut Frame,
        image_renderer: &mut RatatuiImage,
        event_handler: &mut EventHandler,
    ) {
        if let Some(pos) = self.context_menu_pos {
            self.context_menu_model = CONTEXT_MENU_MODEL
                .iter()
                .enumerate()
                .filter(|&(_, &x)| match x {
                    "Add play" | "Manage plays" => {
                        matches!(self.current_movie(), Some(movie) if movie.released)
                    }
                    "Edit" =>
                        matches!(self.current_movie(), Some(movie) if movie.released)
                            && self
                                .watched
                                .borrow()
                                .contains_key(&self.current_movie().unwrap().id),
                    "Delete" => self.list_editable(),
                    _ => true,
                })
                .map(|(i, _)| i)
                .collect_vec();
            if self
                .context_menu_model
                .iter()
                .ne(self.context_menu.model.keys())
            {
                self.context_menu.change_model(
                    self.context_menu_model
                        .iter()
                        .map(|&x| (x, CONTEXT_MENU_MODEL[x].to_string()))
                        .collect(),
                    None,
                );
            }

            if !self.context_menu_model.is_empty() {
                let width = self.context_menu.width;
                let height = self
                    .context_menu
                    .model
                    .len()
                    .min(self.context_menu.num_visible_items) as u16;

                let x = if pos.x + width > frame.area().width {
                    frame.area().width - width
                } else {
                    pos.x
                };
                let y = if pos.y + height > frame.area().height - 4 {
                    frame.area().height - 4 - height
                } else {
                    pos.y
                };
                let popup_area = Rect {
                    x,
                    y,
                    width,
                    height: height + 2,
                };

                event_handler.clear();
                event_handler.bind_mouse_button_down(
                    ratatui::crossterm::event::MouseButton::Left,
                    frame.area(),
                    |app, _| {
                        if let Some(Screen::MainScreen(main_screen)) =
                            app.drawer.current_screen.as_mut()
                        {
                            main_screen.context_menu_pos = None;
                        }
                    },
                );
                event_handler.bind_mouse_button_down(
                    ratatui::crossterm::event::MouseButton::Right,
                    frame.area(),
                    |app, _| {
                        if let Some(Screen::MainScreen(main_screen)) =
                            app.drawer.current_screen.as_mut()
                        {
                            main_screen.context_menu_pos = None;
                        }
                    },
                );

                event_handler.bind_esc((None, None), "Cancel".into(), |app, _| {
                    if let Some(Screen::MainScreen(main_screen)) =
                        app.drawer.current_screen.as_mut()
                    {
                        main_screen.context_menu_pos = None;
                    }
                });

                event_handler.bind_key((None, None), 'q', "Cancel".into(), |app, _| {
                    if let Some(Screen::MainScreen(main_screen)) =
                        app.drawer.current_screen.as_mut()
                    {
                        main_screen.context_menu_pos = None;
                    }
                });

                event_handler.bind_vertical(
                    (None, None),
                    "Navigate".into(),
                    Some(popup_area),
                    move |app, data| {
                        if let Some(Screen::MainScreen(main_screen)) =
                            app.drawer.current_screen.as_mut()
                        {
                            if let event_handler::Data::Direction(dir, _) = data {
                                main_screen.context_menu.scroll(dir);
                            }
                        }
                    },
                );

                for &i in &self.context_menu_model {
                    if CONTEXT_MENU_MODEL[i] == "Add play" {
                        event_handler.bind_key((None, None), 'A', "Add play".into(), |app, _| {
                            app.drawer.open_add_play_popup();

                            if let Some(Screen::MainScreen(main_screen)) =
                                app.drawer.current_screen.as_mut()
                            {
                                main_screen.context_menu_pos = None;
                            }
                        });
                    } else if CONTEXT_MENU_MODEL[i] == "Edit" {
                        event_handler.bind_key((None, None), 'e', "Edit movie".into(), |app, _| {
                            app.drawer.open_edit_movie_popup(&app.watched.borrow());

                            if let Some(Screen::MainScreen(main_screen)) =
                                app.drawer.current_screen.as_mut()
                            {
                                main_screen.context_menu_pos = None;
                            }
                        });
                    } else if CONTEXT_MENU_MODEL[i] == "Open" {
                        event_handler.bind_key((None, None), 'o', "Open".into(), |app, _| {
                            app.drawer.open_open_popup();

                            if let Some(Screen::MainScreen(main_screen)) =
                                app.drawer.current_screen.as_mut()
                            {
                                main_screen.context_menu_pos = None;
                            }
                        });
                    } else if CONTEXT_MENU_MODEL[i] == "Manage plays" {
                        event_handler.bind_key(
                            (None, None),
                            'E',
                            "Manage plays".into(),
                            |app, _| {
                                app.drawer.open_add_play_popup();

                                if let Some(Screen::MainScreen(main_screen)) =
                                    app.drawer.current_screen.as_mut()
                                {
                                    main_screen.context_menu_pos = None;
                                }
                            },
                        );
                    } else if CONTEXT_MENU_MODEL[i] == "Refetch details" {
                        event_handler.bind_key(
                            (None, None),
                            'R',
                            "Refetch details".into(),
                            |app, _| {
                                app.drawer.open_refetch_details_popup(
                                    app.tmdb_tokens.clone(),
                                    app.trakt_tokens.clone(),
                                    app.simkl_tokens.clone(),
                                    app.punch_play_tokens.clone(),
                                    app.omdb_tokens.clone(),
                                );

                                if let Some(Screen::MainScreen(main_screen)) =
                                    app.drawer.current_screen.as_mut()
                                {
                                    main_screen.context_menu_pos = None;
                                }
                            },
                        );
                    } else if CONTEXT_MENU_MODEL[i] == "Change artworks" {
                        event_handler.bind_key(
                            (None, None),
                            'm',
                            "Change artworks".into(),
                            |app, _| {
                                app.drawer.open_change_artwork_popup(&app.tmdb_tokens);

                                if let Some(Screen::MainScreen(main_screen)) =
                                    app.drawer.current_screen.as_mut()
                                {
                                    main_screen.context_menu_pos = None;
                                }
                            },
                        );
                    } else if CONTEXT_MENU_MODEL[i] == "Delete" {
                        event_handler.bind_key(
                            (None, None),
                            'd',
                            "Delete movie".into(),
                            |app, _| {
                                app.drawer.open_delete_movie_popup(&app.movies.borrow());

                                if let Some(Screen::MainScreen(main_screen)) =
                                    app.drawer.current_screen.as_mut()
                                {
                                    main_screen.context_menu_pos = None;
                                }
                            },
                        );
                    }
                }

                event_handler.bind_enter((None, None), "Choose".into(), |app, _| {
                    if let Some(Screen::MainScreen(main_screen)) =
                        app.drawer.current_screen.as_mut()
                    {
                        main_screen.context_menu_pos = None;
                        let i = main_screen.context_menu_model
                            [*main_screen.context_menu.choose().first().unwrap()];
                        if CONTEXT_MENU_MODEL[i] == "Add play" {
                            app.drawer.open_add_play_popup();
                        } else if CONTEXT_MENU_MODEL[i] == "Edit" {
                            app.drawer.open_edit_movie_popup(&app.watched.borrow());
                        } else if CONTEXT_MENU_MODEL[i] == "Open" {
                            app.drawer.open_open_popup();
                        } else if CONTEXT_MENU_MODEL[i] == "Manage plays" {
                            app.drawer.open_manage_plays_popup(&app.watched.borrow());
                        } else if CONTEXT_MENU_MODEL[i] == "Refetch details" {
                            app.drawer.open_refetch_details_popup(
                                app.tmdb_tokens.clone(),
                                app.trakt_tokens.clone(),
                                app.simkl_tokens.clone(),
                                app.punch_play_tokens.clone(),
                                app.omdb_tokens.clone(),
                            );
                        } else if CONTEXT_MENU_MODEL[i] == "Change artworks" {
                            app.drawer.open_change_artwork_popup(&app.tmdb_tokens);
                        } else if CONTEXT_MENU_MODEL[i] == "Delete" {
                            app.drawer.open_delete_movie_popup(&app.movies.borrow());
                        }
                    }
                });

                let (mut mouse_area, len) = self
                    .context_menu
                    .render(popup_area.as_position(), frame, event_handler)
                    .into_iter()
                    .nth(0)
                    .unwrap()
                    .1;
                image_renderer.add_overlay(popup_area);

                if self.context_menu.model.len() > self.context_menu.num_visible_items {
                    let scrollbar_area = helpers::add_padding(
                        popup_area,
                        Padding::new(popup_area.width - 1, 0, 1, 1),
                    );
                    event_handler.bind_mouse_button_down(
                        ratatui::crossterm::event::MouseButton::Left,
                        helpers::add_padding(
                            scrollbar_area,
                            Padding::bottom(scrollbar_area.height - 1),
                        ),
                        move |app, _| {
                            if let Some(Screen::MainScreen(main_screen)) =
                                app.drawer.current_screen.as_mut()
                            {
                                if main_screen.context_menu.scroll_pos > 0 {
                                    main_screen.context_menu.scroll_pos -= 1;
                                }
                            }
                        },
                    );
                    event_handler.bind_mouse_button_down(
                        ratatui::crossterm::event::MouseButton::Left,
                        helpers::add_padding(
                            scrollbar_area,
                            Padding::top(scrollbar_area.height - 1),
                        ),
                        move |app, _| {
                            if let Some(Screen::MainScreen(main_screen)) =
                                app.drawer.current_screen.as_mut()
                            {
                                main_screen.context_menu.scroll_pos =
                                    (main_screen.context_menu.scroll_pos + 1).min(
                                        main_screen.context_menu.model.len()
                                            - main_screen.context_menu.num_visible_items,
                                    );
                            }
                        },
                    );
                }

                for i in 0..len {
                    let option_index = self.context_menu_model[i + self.context_menu.scroll_pos];
                    event_handler.bind_mouse_button_down(
                        ratatui::crossterm::event::MouseButton::Left,
                        mouse_area,
                        move |app, _| {
                            if CONTEXT_MENU_MODEL[option_index] == "Add play" {
                                app.drawer.open_add_play_popup();
                            } else if CONTEXT_MENU_MODEL[option_index] == "Edit" {
                                app.drawer.open_edit_movie_popup(&app.watched.borrow());
                            } else if CONTEXT_MENU_MODEL[option_index] == "Open" {
                                app.drawer.open_open_popup();
                            } else if CONTEXT_MENU_MODEL[option_index] == "Manage plays" {
                                app.drawer.open_manage_plays_popup(&app.watched.borrow());
                            } else if CONTEXT_MENU_MODEL[option_index] == "Refetch details" {
                                app.drawer.open_refetch_details_popup(
                                    app.tmdb_tokens.clone(),
                                    app.trakt_tokens.clone(),
                                    app.simkl_tokens.clone(),
                                    app.punch_play_tokens.clone(),
                                    app.omdb_tokens.clone(),
                                );
                            } else if CONTEXT_MENU_MODEL[option_index] == "Change artworks" {
                                app.drawer.open_change_artwork_popup(&app.tmdb_tokens);
                            } else if CONTEXT_MENU_MODEL[option_index] == "Delete" {
                                app.drawer.open_delete_movie_popup(&app.movies.borrow());
                            }

                            if let Some(Screen::MainScreen(main_screen)) =
                                app.drawer.current_screen.as_mut()
                            {
                                main_screen.context_menu_pos = None;
                            }
                        },
                    );
                    mouse_area = mouse_area.offset(Offset { x: 0, y: 1 });
                }
            }
        }
    }

    fn render_processors_indicators(
        &mut self,
        list_area: Rect,
        mut operations: impl Iterator<Item = [String; 2]>,
        frame: &mut Frame,
        event_handler: &mut EventHandler,
    ) {
        let mut next = operations.next();
        if next.is_none() {
            return;
        }

        let area = helpers::add_padding(
            list_area,
            Padding::new(list_area.width - PROCESSOR_INDICATOR_SIZE.width, 1, 0, 0),
        );
        for area in (0..(area.height / PROCESSOR_INDICATOR_SIZE.height)).map(|i| Rect {
            x:      area.x,
            y:      area.y + area.height - (i + 1) * PROCESSOR_INDICATOR_SIZE.height,
            width:  area.width,
            height: PROCESSOR_INDICATOR_SIZE.height,
        }) {
            event_handler.bind_mouse_button_down(
                ratatui::crossterm::event::MouseButton::Left,
                area,
                |_, _| {},
            );

            let block = Block::bordered()
                .borders(Borders::TOP | Borders::BOTTOM)
                .border_set(border::PROPORTIONAL_WIDE)
                .fg(tailwind::SKY.c950);
            let inner_area = block.inner(area);
            frame.render_widget(block, area);
            frame.render_widget(Clear, inner_area);
            frame.render_widget(Fill::new(" ").bg(tailwind::SKY.c950), inner_area);

            let area = helpers::add_padding(inner_area, Padding::horizontal(1));
            let [throbber_area, _, text_area] = horizontal![==2, ==1, >=1].areas(area);
            frame.render_stateful_widget(
                Throbber::default()
                    .throbber_set(widgets::SNAKE_2X2_TOP)
                    .style(
                        Style::new()
                            .fg(tailwind::CYAN.c600)
                            .bg(tailwind::SLATE.c900)
                            .bold(),
                    ),
                throbber_area,
                &mut self.throbber_state,
            );
            frame.render_stateful_widget(
                Throbber::default()
                    .throbber_set(widgets::SNAKE_2X2_BOTTOM)
                    .style(
                        Style::new()
                            .fg(tailwind::CYAN.c600)
                            .bg(tailwind::SLATE.c900)
                            .bold(),
                    ),
                helpers::add_padding(throbber_area, Padding::top(1)),
                &mut self.throbber_state,
            );
            frame.render_widget(
                Fill::new("▌")
                    .bg(tailwind::SLATE.c900)
                    .fg(tailwind::SKY.c950),
                helpers::add_padding(
                    throbber_area.offset(Offset { x: -1, y: 0 }),
                    Padding::right(1),
                ),
            );
            frame.render_widget(
                Fill::new("▌")
                    .fg(tailwind::SLATE.c900)
                    .bg(tailwind::SKY.c950),
                helpers::add_padding(
                    throbber_area.offset(Offset { x: 2, y: 0 }),
                    Padding::right(1),
                ),
            );

            let lines = next.unwrap();
            if lines[1].is_empty() {
                frame.render_widget(
                    Text::from_iter(helpers::wrap_and_ellipsize(
                        &lines[0],
                        text_area.width as usize,
                        text_area.height as usize,
                    ))
                    .fg(tailwind::BLUE.c300)
                    .bold(),
                    text_area,
                );
            } else {
                let title = helpers::ellipsize_string(&lines[0], text_area.width as usize);
                let desc = helpers::ellipsize_string(&lines[1], text_area.width as usize);
                frame.render_widget(title.fg(tailwind::BLUE.c300).bold(), text_area);
                frame.render_widget(
                    desc.fg(tailwind::GRAY.c300).not_bold(),
                    helpers::add_padding(text_area, Padding::top(1)),
                );
            }

            next = operations.next();
            if next.is_none() {
                return;
            }
        }
    }

    pub fn render(
        &mut self,
        operations: impl Iterator<Item = [String; 2]>,
        frame: &mut Frame,
        image_renderer: &mut RatatuiImage,
        event_handler: &mut EventHandler,
    ) {
        self.tick += 1;
        if self.tick & 3 == 0 {
            self.throbber_state.calc_next();
        }

        if !self.search_input.is_empty() {
            event_handler.bind_esc((Some(0), None), "Clear search".into(), |app, _| {
                if let Some(Screen::MainScreen(main_screen)) = app.drawer.current_screen.as_mut() {
                    if let Sort::Relevance = main_screen.sort {
                        main_screen.sort =
                            *main_screen.get_available_sort_options().first().unwrap();
                    }

                    main_screen.search_input = TextArea::from([""]);
                    let FilterCriterion::Title(_, filter) = pop_criterion!(
                        main_screen.filter_criteria,
                        FilterCriterion::Title(_, _),
                        FilterCriterion::Title(String::new(), false)
                    ) else {
                        unreachable!()
                    };
                    if filter {
                        main_screen.filter_sort_movies(true);
                    }
                }
            });
        }

        if !self.filtered_movies.is_empty() {
            for tab in 0..=1 {
                event_handler.bind_key(
                    (Some(tab), None),
                    'r',
                    "Refetch details".into(),
                    |app, _| {
                        app.drawer.open_refetch_details_popup(
                            app.tmdb_tokens.clone(),
                            app.trakt_tokens.clone(),
                            app.simkl_tokens.clone(),
                            app.punch_play_tokens.clone(),
                            app.omdb_tokens.clone(),
                        );
                    },
                );
                event_handler.bind_key(
                    (Some(tab), None),
                    'm',
                    "Change artworks".into(),
                    |app, _| {
                        app.drawer.open_change_artwork_popup(&app.tmdb_tokens);
                    },
                );

                if matches!(self.current_movie(), Some(movie) if movie.released) {
                    event_handler.bind_key((Some(tab), None), 'A', "Add play".into(), |app, _| {
                        app.drawer.open_add_play_popup();
                    });
                    event_handler.bind_key(
                        (Some(tab), None),
                        'E',
                        "Manage plays".into(),
                        |app, _| {
                            app.drawer.open_manage_plays_popup(&app.watched.borrow());
                        },
                    );

                    if self
                        .watched
                        .borrow()
                        .contains_key(&self.current_movie().unwrap().id)
                    {
                        event_handler.bind_key(
                            (Some(tab), None),
                            'e',
                            "Edit movie".into(),
                            |app, _| {
                                app.drawer.open_edit_movie_popup(&app.watched.borrow());
                            },
                        );
                    }
                }

                if self.list_editable() {
                    event_handler.bind_key(
                        (Some(tab), None),
                        'd',
                        "Delete movie".into(),
                        |app, _| {
                            app.drawer.open_delete_movie_popup(&app.movies.borrow());
                        },
                    );
                }
            }
        }

        for i in 0..=(9.min(self.lists.len() + 2)) {
            event_handler.bind_key((Some(0), None), i, "".into(), move |app, _| {
                if let Some(Screen::MainScreen(main_screen)) = app.drawer.current_screen.as_mut() {
                    main_screen.open_list(
                        i,
                        main_screen.current_movie().map(|x| x.id),
                        &mut app.event_handler,
                    );
                }
            });
        }

        if !matches!(
            self.selected_list,
            ListID::Local(_) | ListID::Watched | ListID::All
        ) {
            event_handler.bind_key((Some(0), None), 'R', "Update list".into(), |app, _| {
                if let Some(Screen::MainScreen(main_screen)) = app.drawer.current_screen.as_mut() {
                    match main_screen.selected_list {
                        _ => {
                            main_screen.refetch_current_list(
                                &app.watched.borrow_mut(),
                                &app.tmdb_tokens,
                                &app.trakt_tokens,
                                &app.simkl_tokens,
                                &app.punch_play_tokens,
                            );
                        }
                    }

                    app.drawer.open_fetch_movies_popup();
                }
            });
        }

        if self.list_editable() {
            let take_rating = self.selected_list == ListID::Watched;
            event_handler.bind_key((Some(0), None), 'a', "Add movie".into(), move |app, _| {
                app.drawer.open_add_movie_popup(
                    app.tmdb_tokens.clone(),
                    app.trakt_tokens.clone(),
                    app.simkl_tokens.clone(),
                    app.punch_play_tokens.clone(),
                    app.omdb_tokens.clone(),
                    take_rating,
                );
            });
        }
        event_handler.bind_key((Some(0), None), 'o', "Open".into(), |app, _| {
            app.drawer.open_open_popup();
        });
        event_handler.bind_key((Some(0), None), 'F', "Advanced Filter".into(), |app, _| {
            app.drawer.open_advanced_filter_popup();
        });
        event_handler.bind_key((Some(0), None), 'l', "Manage lists".into(), |app, _| {
            app.drawer.open_manage_lists_popup();
        });
        event_handler.bind_key((Some(0), None), ',', "Sort by".into(), |app, _| {
            if let Some(Screen::MainScreen(main_screen)) = app.drawer.current_screen.as_mut() {
                main_screen.tab = 2;
                main_screen.item = 1;
                // main_screen.sort_popup.reset_state();
            }
        });
        event_handler.bind_key((Some(0), None), '/', "Find".into(), |app, _| {
            if let Some(Screen::MainScreen(main_screen)) = app.drawer.current_screen.as_mut() {
                main_screen.tab = 2;
                main_screen.item = 0;

                _ = pop_criterion!(main_screen.filter_criteria, FilterCriterion::Title(_, _));
                main_screen
                    .filter_criteria
                    .push(FilterCriterion::Title("".into(), false));

                if !main_screen.search_input.is_empty() {
                    main_screen.search_input = TextArea::from([""]);
                    main_screen.filter_sort_movies(true);
                }
            }
        });
        event_handler.bind_key((Some(0), None), 'f', "Filter".into(), |app, _| {
            if let Some(Screen::MainScreen(main_screen)) = app.drawer.current_screen.as_mut() {
                main_screen.tab = 2;
                main_screen.item = 0;

                if let Sort::Relevance = main_screen.sort {
                    main_screen.sort = *main_screen.get_available_sort_options().first().unwrap();
                }
                _ = pop_criterion!(main_screen.filter_criteria, FilterCriterion::Title(_, _));
                main_screen
                    .filter_criteria
                    .push(FilterCriterion::Title("".into(), true));

                if !main_screen.search_input.is_empty() {
                    main_screen.search_input = TextArea::from([""]);
                    main_screen.filter_sort_movies(true);
                }
            }
        });

        let frame_area = frame.area();

        // let num_movies = ((frame_area.height - 5) as f32 / 9.0).floor() as usize;
        // let footer_height = (((frame_area.height - 5) % 9) % num_movies as u16) + 2;
        let [header_area, vert, _] = vertical![==3, >=1, ==2].areas(frame_area);

        let [description_area, list_area] = horizontal![==vert.width * 3 / 8 - 1, >=0].areas(vert);

        self.drawing_images = false;
        self.render_movies_list(frame, image_renderer, event_handler, list_area);
        self.render_movie_description(frame, image_renderer, event_handler, description_area);
        self.render_header(frame, header_area, event_handler);

        self.render_processors_indicators(
            helpers::add_padding(list_area, Padding::right(1)),
            operations,
            frame,
            event_handler,
        );
        self.render_context_menu(frame, image_renderer, event_handler);
    }
}
