use std::{
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver},
    thread,
};

use chrono::{DateTime, Datelike, Local, NaiveDate, Utc};
use itertools::Itertools;
use log::error;
use ratatui::{
    Frame,
    buffer::{Buffer, Cell},
    crossterm::event::KeyCode,
    layout::{HorizontalAlignment, Margin, Offset, Position, Size},
    macros::{constraint, horizontal, line, span, vertical},
    style::{
        Modifier, Style, Stylize,
        palette::{material, tailwind},
    },
    text::Text,
    widgets::{Padding, Widget},
};
use ratatui_image::sliced::SignedPosition;
use ratatui_textarea::{TextArea, WrapMode};
use throbber_widgets_tui::{Throbber, ThrobberState};

use crate::{
    app::App,
    event_handler::{self, EventHandler},
    helpers,
    image_backend::{ImageID, RatatuiImage},
    popups::{Popup, PopupTrait},
    sources::{
        omdb::MovieDetails as OMDBMovieDetails,
        punch_play::smo::MovieDetails as PunchPlayMovieDetails,
        simkl::smo::MovieDetails as SimklMovieDetails,
        tmdb::{
            self,
            smo::{MovieDetails as TMDBMovieDetails, SearchResult as TMDBSearchResult},
        },
        trakt::smo::MovieDetails as TraktMovieDetails,
    },
    tokens::{OMDBTokens, PunchPlayTokens, SimklTokens, TMDBTokens, TraktTokens},
    types::MovieDetailsResponse,
    widgets::{self, Action, ActionType, Orientation, ScrolledList},
};

#[derive(Default)]
pub enum Phase {
    ConfirmRefetchDetails(u64),
    #[default]
    SelectMovie,
    GetRating,
    GettingDetails,
    Error(String),
    Done,
}

#[allow(clippy::upper_case_acronyms)]
enum SearchResults {
    TMDB(anyhow::Result<Vec<TMDBSearchResult>>),
    // Trakt(anyhow::Result<Vec<TraktMovieDetails>>),
    // PunchPlay(anyhow::Result<Vec<PunchPlayItemDetails>>),
}
struct SearchResultMovie {
    title:        String,
    released:     bool,
    release_date: Option<NaiveDate>,
    rating:       f64,
    id:           u64,
    poster:       Option<String>,
}
impl From<TMDBSearchResult> for SearchResultMovie {
    fn from(value: TMDBSearchResult) -> Self {
        Self {
            title:        value.title,
            released:     value
                .release_date
                .as_ref()
                .map(|&release_date| chrono::Utc::now().date_naive() > release_date)
                .unwrap_or_default(),
            release_date: value.release_date,
            rating:       value.vote_average.unwrap_or(0.0),
            id:           value.id,
            poster:       value.poster_path,
        }
    }
}
// impl From<TraktMovieDetails> for SearchResultMovie {
//     fn from(value: TraktMovieDetails) -> Self {
//         Self {
//             title: value.title,
//             released: value
//                 .released
//                 .as_ref()
//                 .map(|&release_date| chrono::Utc::now().date_naive() > release_date)
//                 .unwrap_or_default(),
//             release_date: value.released,
//             rating: value.rating.unwrap_or(0.0),
//             id: value.ids.tmdb,
//             poster: None,
//         }
//     }
// }
// impl From<PunchPlayItemDetails> for SearchResultMovie {
//     fn from(value: PunchPlayItemDetails) -> Self {
//         Self {
//             title: value.name,
//             released: value
//                 .release_date
//                 .as_ref()
//                 .map(|&release_date| chrono::Utc::now().date_naive() > release_date)
//                 .unwrap_or_default(),
//             release_date: value.release_date,
//             rating: value.community_rating,
//             id: value.tmdb_id,
//             poster: value.poster_path,
//         }
//     }
// }

#[derive(Default)]
pub struct AddMoviePopup {
    pub tick:         u64,
    pub phase:        Phase,
    throbber_visible: bool,
    item:             usize,
    scrollview:       ScrolledList,

    input0:         TextArea<'static>,
    input1:         TextArea<'static>,
    throbber_state: ThrobberState,

    last_input_tick:  Option<u64>,
    search_results:   Option<Vec<SearchResultMovie>>,
    rx_search_result: Option<Receiver<SearchResults>>,

    take_rating:                         bool,
    pub refetch_details:                 bool,
    pub user_rating:                     f64,
    pub date:                            DateTime<Utc>,
    pub tmdb_movie_details_result:       Option<TMDBMovieDetails>,
    pub trakt_movie_details_result:      Option<TraktMovieDetails>,
    pub simkl_movie_details_result:      Option<SimklMovieDetails>,
    pub punch_play_movie_details_result: Option<PunchPlayMovieDetails>,
    pub omdb_movie_details_result:       Option<OMDBMovieDetails>,
    rx_details_response:                 Option<Receiver<anyhow::Result<MovieDetailsResponse>>>,

    tmdb_tokens:       TMDBTokens,
    trakt_tokens:      TraktTokens,
    simkl_tokens:      SimklTokens,
    punch_play_tokens: PunchPlayTokens,
    omdb_tokens:       OMDBTokens,

    _cache_dir: PathBuf,
}

impl AddMoviePopup {
    pub fn new(
        tmdb_tokens: TMDBTokens,
        trakt_tokens: TraktTokens,
        simkl_tokens: SimklTokens,
        punch_play_tokens: PunchPlayTokens,
        omdb_tokens: OMDBTokens,
        take_rating: bool,
        cache_dir: &Path,
    ) -> Self {
        Self {
            tmdb_tokens,
            trakt_tokens,
            simkl_tokens,
            punch_play_tokens,
            omdb_tokens,
            take_rating,
            scrollview: ScrolledList::new(Orientation::Vertical, 8),

            _cache_dir: cache_dir.to_path_buf(),

            ..Default::default()
        }
    }

    pub fn new_refetch_details(
        tmdb_id: u64,
        tmdb_tokens: TMDBTokens,
        trakt_tokens: TraktTokens,
        simkl_tokens: SimklTokens,
        punch_play_tokens: PunchPlayTokens,
        omdb_tokens: OMDBTokens,
        cache_dir: &Path,
    ) -> Self {
        Self {
            tmdb_tokens,
            trakt_tokens,
            simkl_tokens,
            punch_play_tokens,
            omdb_tokens,
            _cache_dir: cache_dir.to_path_buf(),
            refetch_details: true,
            phase: Phase::ConfirmRefetchDetails(tmdb_id),

            ..Default::default()
        }
    }

    pub fn request_search(&mut self) {
        let (tx_search_results, rx_search_results) = mpsc::channel();

        let search_string = self.input0.lines()[0].trim().to_string();
        // let trakt_status = self.trakt_tokens.status;
        // let punch_play_status = self.punch_play_tokens.status;
        // let trakt_client_id = self.trakt_tokens.client_id_owned();
        let tmdb_status = self.tmdb_tokens.status;
        let tmdb_access_token = self.tmdb_tokens.access_token_owned();

        thread::spawn(move || {
            if tmdb_status.is_some() {
                _ = tx_search_results.send(SearchResults::TMDB(tmdb::movie::find_movie(
                    &tmdb_access_token,
                    &search_string,
                )));
                // } else if trakt_status.is_some() {
                //     _ = tx_search_results.send(SearchResults::Trakt(trakt::movie::find_movie(
                //         &trakt_client_id,
                //         &search_string,
                //     )));
                // } else if punch_play_status.is_some() {
                //     _ = tx_search_results.send(SearchResults::PunchPlay(
                //         punch_play::movie::find_movie(&search_string),
                //     ));
            }
        });

        self.rx_search_result = Some(rx_search_results);
    }

    pub fn request_details(&mut self, tmdb_id: u64) {
        let (tx_details_request, rx_details_response): (
            mpsc::Sender<anyhow::Result<MovieDetailsResponse>>,
            Receiver<anyhow::Result<MovieDetailsResponse>>,
        ) = mpsc::channel();

        let tmdb_tokens = self.tmdb_tokens.clone();
        let trakt_tokens = self.trakt_tokens.clone();
        let simkl_tokens = self.simkl_tokens.clone();
        let punch_play_tokens = self.punch_play_tokens.clone();
        let omdb_tokens = self.omdb_tokens.clone();

        thread::spawn(move || {
            _ = tx_details_request.send(App::fetch_movie_details(
                tmdb_tokens,
                trakt_tokens,
                simkl_tokens,
                punch_play_tokens,
                omdb_tokens,
                tmdb_id,
            ));
        });

        self.rx_details_response = Some(rx_details_response);
    }

    pub fn advance_phase(&mut self) {
        self.phase = match self.phase {
            Phase::SelectMovie => {
                self.item = 1;
                self.input0 = TextArea::from([""]);
                self.input1 = TextArea::from([""]);
                if self.take_rating {
                    Phase::GetRating
                } else {
                    self.date = chrono::Local::now().to_utc();
                    self.request_details(
                        self.search_results.as_ref().unwrap()[self.scrollview.selected_index].id,
                    );

                    Phase::GettingDetails
                }
            }
            Phase::GetRating => {
                self.user_rating = format!("{:.1}", self.input0.lines()[0].parse::<f64>().unwrap())
                    .parse()
                    .unwrap();
                let input = self.input1.lines()[0].to_lowercase();
                self.date = if ["now", ""].contains(&input.trim()) {
                    chrono::Local::now()
                } else if input.trim() == "unknown" {
                    Default::default()
                } else {
                    self.input1.lines()[0].parse().unwrap()
                }
                .to_utc();

                self.request_details(
                    self.search_results.as_ref().unwrap()[self.scrollview.selected_index].id,
                );

                Phase::GettingDetails
            }
            Phase::GettingDetails => Phase::Done,
            Phase::ConfirmRefetchDetails(tmdb_id) => {
                self.request_details(tmdb_id);

                Phase::GettingDetails
            }
            _ => Phase::SelectMovie,
        };
    }

    pub fn validate_input_rating(&mut self) -> bool {
        if self.input0.is_empty() {
            return false;
        }

        if let Ok(x) = self.input0.lines()[0].parse() {
            return (0.0..=10.0).contains(&x);
        }
        false
    }

    pub fn validate_input_date(&mut self) -> bool {
        ["now", "unknown", ""].contains(&self.input1.lines()[0].trim().to_lowercase().as_str())
            || self.input1.lines()[0].parse::<DateTime<Local>>().is_ok()
    }
}

impl PopupTrait for AddMoviePopup {
    fn get_state(&self) -> (Option<usize>, Option<usize>) {
        (None, Some(self.item))
    }

    fn update_next_frame(&self) -> bool {
        self.throbber_visible || self.last_input_tick.is_some()
    }

    fn update(&mut self) {
        self.tick += 1;
        if self.tick & 7 == 0 {
            self.throbber_state.calc_next();
        }

        match self.phase {
            Phase::SelectMovie => {
                if let Some(last_tick) = self.last_input_tick {
                    if self.tick - last_tick > 20 {
                        self.last_input_tick = None;

                        self.scrollview.reset();
                        self.search_results = None;
                        if self.input0.lines()[0].trim().is_empty() {
                            _ = self.rx_search_result.take();
                        } else {
                            self.request_search();
                        }
                    }
                }

                if let Some(rx_search_results) = self.rx_search_result.as_ref() {
                    if let Ok(search_result) = rx_search_results.try_recv() {
                        self.search_results = match search_result {
                            SearchResults::TMDB(tmdb_results) => match tmdb_results {
                                Ok(results) =>
                                    Some(results.into_iter().map(|x| x.into()).collect_vec()),
                                Err(error) => {
                                    error!("TMDB error while searching: {error:#?}");
                                    None
                                }
                            },
                            // SearchResults::Trakt(trakt_results) => match trakt_results {
                            //     Ok(results) => Some(
                            //         results
                            //             .into_iter()
                            //             .inspect(|x| info!("{x:#?}"))
                            //             .map(|x| x.into())
                            //             .collect_vec(),
                            //     ),
                            //     Err(error) => {
                            //         error!("Trakt error while searching: {error:#?}");
                            //         None
                            //     }
                            // },
                            // SearchResults::PunchPlay(punch_play_results) => {
                            //     match punch_play_results {
                            //         Ok(results) => {
                            //             Some(results.into_iter().map(|x| x.into()).collect_vec())
                            //         }
                            //         Err(error) => {
                            //             error!("PunchPlay error while searching: {error:#?}");
                            //             None
                            //         }
                            //     }
                            // }
                        };
                        _ = self.rx_search_result.take();
                    }
                }
            }
            Phase::GettingDetails => match self.rx_details_response.as_ref().unwrap().try_recv() {
                Ok(details_response) =>
                    if let Ok(details_response) = details_response {
                        self.tmdb_movie_details_result = details_response.tmdb;
                        self.trakt_movie_details_result = details_response.trakt;
                        self.simkl_movie_details_result = details_response.simkl;
                        self.punch_play_movie_details_result = details_response.punch_play;
                        self.omdb_movie_details_result = details_response.omdb;

                        self.advance_phase();

                        self.rx_details_response = None;
                    } else if let Err(error) = details_response {
                        self.item = 0;
                        self.rx_details_response = None;
                        self.phase = Phase::Error(error.to_string());
                    },
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.item = 0;
                    self.rx_details_response = None;
                    self.phase = Phase::Error("Error while fetching movie details".into());
                }
                _ => (),
            },
            _ => (),
        }
    }

    fn render(
        &mut self,
        frame: &mut Frame,
        event_handler: &mut EventHandler,
        image_renderer: &mut RatatuiImage,
    ) {
        event_handler.clear();
        event_handler.bind_mouse_button_down(
            ratatui::crossterm::event::MouseButton::Left,
            frame.area(),
            |app, _| {
                app.drawer.close_popup();
            },
        );
        event_handler.bind_esc((None, None), "Close".into(), |app, _| {
            app.drawer.close_popup();
        });
        event_handler.bind_key((None, None), 'q', "Close".into(), |app, _| {
            app.drawer.close_popup();
        });

        let num_results = self.search_results.as_ref().map(|x| x.len());
        self.throbber_visible = false;
        match &self.phase {
            Phase::SelectMovie => {
                let num_results = num_results.unwrap_or_default();
                event_handler.bind_input_field((None, None), "".into(), |app, data| {
                    if let Some(Popup::AddMovie(add_movie_popup)) = app.drawer.active_popup.as_mut()
                    {
                        if let event_handler::Data::Key(key_event) = data {
                            let old_query = add_movie_popup.input0.lines()[0].clone();
                            add_movie_popup.input0.input(key_event);
                            let input_empty = add_movie_popup.input0.lines()[0].trim().is_empty();

                            if add_movie_popup.input0.lines()[0].trim() != old_query.trim()
                                && !input_empty
                            {
                                add_movie_popup.search_results = None;
                                _ = add_movie_popup.rx_search_result.take();
                                add_movie_popup.last_input_tick = Some(add_movie_popup.tick);
                            } else if input_empty {
                                add_movie_popup.search_results = None;
                                _ = add_movie_popup.rx_search_result.take();
                            }
                        }
                    }
                });

                let popup_area = widgets::window(
                    frame,
                    helpers::centered_area(34, 66, frame.area()),
                    " Add movie ",
                    false,
                );
                image_renderer.add_overlay(popup_area.outer(Margin::new(1, 1)));
                event_handler.bind_mouse_button_down(
                    ratatui::crossterm::event::MouseButton::Left,
                    popup_area.outer(Margin::new(1, 1)),
                    |_, _| {},
                );
                let [search_input_area, horiz] = vertical![==3, >=1].areas(popup_area);
                let [results_list_area, scrollbar_area] = horizontal![>=1, ==1].areas(horiz);
                if num_results > 0 {
                    event_handler.bind_enter((None, None), "Select".into(), |app, _| {
                        if let Some(Popup::AddMovie(add_movie_popup)) =
                            app.drawer.active_popup.as_mut()
                        {
                            add_movie_popup.advance_phase();
                        }
                    });

                    if num_results > 1 {
                        event_handler.bind_vertical(
                            (None, None),
                            "Scroll".into(),
                            Some(horiz),
                            move |app, data| {
                                if let Some(Popup::AddMovie(add_movie_popup)) =
                                    app.drawer.active_popup.as_mut()
                                {
                                    if let event_handler::Data::Direction(direction, _) = data {
                                        add_movie_popup.scrollview.scroll(direction, num_results);
                                    }
                                }
                            },
                        );
                    }
                }

                widgets::input_field(
                    true,
                    true,
                    true,
                    &mut self.input0,
                    WrapMode::None,
                    frame,
                    search_input_area,
                    " Name ",
                    "Search",
                    Some(Padding::new(1, 2, 0, 0)),
                );

                if self.rx_search_result.is_some() {
                    self.throbber_visible = true;
                    frame.render_stateful_widget(
                        Throbber::default()
                            .throbber_set(throbber_widgets_tui::BRAILLE_EIGHT_DOUBLE)
                            .throbber_style(Style::new().bold().fg(tailwind::CYAN.c600).bold()),
                        search_input_area
                            .offset(Offset::new(search_input_area.width as i32 - 3, 1))
                            .resize(Size::new(1, 1)),
                        &mut self.throbber_state,
                    );
                }

                let mut cell = Cell::new(" ");
                cell.set_style(Style::new().bg(tailwind::BLUE.c950));
                let mut scrollbar_buffer = Buffer::filled(scrollbar_area, cell.clone());
                let mut list_buffer = Buffer::filled(results_list_area, cell);
                self.scrollview.render(
                    num_results,
                    Some(&mut scrollbar_buffer),
                    true,
                    &mut list_buffer,
                    event_handler,
                    |buffer,
                     num_hidden_rows,
                     buffer_negative_offset,
                     align_bottom,
                     index,
                     selected,
                     event_handler| {
                        let buffer_area = *buffer.area();
                        let (visible_area, input_area) = helpers::deconstruct_scrollview_area(
                            buffer_area,
                            Orientation::Vertical,
                            align_bottom,
                            num_hidden_rows,
                            buffer_negative_offset,
                        );
                        let alternate = index & 1 == 1;

                        let result = &self.search_results.as_ref().unwrap()[index];
                        let no_date = result.release_date.is_none();

                        event_handler.bind_mouse_button_down(
                            ratatui::crossterm::event::MouseButton::Left,
                            input_area,
                            move |app, _| {
                                if let Some(Popup::AddMovie(add_movie_popup)) =
                                    app.drawer.active_popup.as_mut()
                                {
                                    if selected {
                                        add_movie_popup.advance_phase();
                                    } else {
                                        add_movie_popup.scrollview.goto_index(
                                            index,
                                            false,
                                            num_results,
                                        );
                                    }
                                }
                            },
                        );

                        for position in buffer_area.positions() {
                            buffer[position].set_symbol(" ").set_style(Style::new().bg(
                                if selected {
                                    tailwind::TEAL.c700
                                } else if !alternate {
                                    tailwind::SLATE.c900
                                } else {
                                    tailwind::SLATE.c700
                                },
                            ));
                        }

                        for x in 0..buffer_area.width {
                            buffer[(buffer_area.x + x, buffer_area.y)]
                                .set_symbol("▔")
                                .set_style(Style::new().fg(if selected {
                                    tailwind::EMERALD.c700
                                } else {
                                    tailwind::SLATE.c600
                                }));
                            buffer[(buffer_area.x + x, buffer_area.bottom() - 1)]
                                .set_symbol("▁")
                                .set_style(Style::new().fg(if selected {
                                    tailwind::EMERALD.c700
                                } else {
                                    tailwind::SLATE.c600
                                }));
                        }

                        let [poster_area, _, description_area] = horizontal![==8, ==1, >=0]
                            .areas(helpers::add_padding(buffer_area, Padding::proportional(1)));
                        line![
                            helpers::ellipsize_string(
                                &result.title,
                                description_area.width as usize
                                    - if no_date { 0 } else { 5 }
                                    - if result.released { 0 } else { 15 },
                            )
                            .fg(if selected {
                                material::CYAN.c100
                            } else {
                                material::ORANGE.c400
                            })
                            .add_modifier(if selected {
                                Modifier::BOLD
                            } else {
                                Modifier::empty()
                            }),
                            if let Some(release_date) = result.release_date {
                                format!(" {}", release_date.year())
                                    .fg(if selected {
                                        material::CYAN.c100
                                    } else {
                                        material::ORANGE.c400
                                    })
                                    .add_modifier(if selected {
                                        Modifier::BOLD
                                    } else {
                                        Modifier::empty()
                                    })
                                    .italic()
                            } else {
                                "".into()
                            },
                            if !result.released { span!(" - ") } else { "".into() },
                            if !result.released {
                                "Not released".italic().fg(tailwind::RED.c300)
                            } else {
                                "".into()
                            }
                        ]
                        .render(description_area.offset(Offset::new(0, 2)), buffer);

                        if result.released {
                            line![format!("{:.1}", result.rating)]
                                .fg(if selected {
                                    material::CYAN.c100
                                } else {
                                    material::ORANGE.c400
                                })
                                .add_modifier(if selected {
                                    Modifier::BOLD
                                } else {
                                    Modifier::empty()
                                })
                                .left_aligned()
                                .render(description_area.offset(Offset::new(0, 4)), buffer);
                        }

                        if let Some(poster) = result.poster.clone() {
                            let mut cell = Cell::new(" ");
                            cell.set_style(Style::new().bg(if selected {
                                tailwind::TEAL.c600
                            } else if !alternate {
                                tailwind::GRAY.c600
                            } else {
                                tailwind::SLATE.c700
                            }));
                            let mut image_buffer = Buffer::filled(
                                poster_area.intersection(visible_area).offset(Offset {
                                    x: 0,
                                    y: buffer_negative_offset,
                                }),
                                cell,
                            );
                            image_renderer.draw_image(
                                ImageID::Custom(poster, false),
                                true,
                                if num_hidden_rows > 0 {
                                    Some(SignedPosition {
                                        x: 0,
                                        y: if align_bottom {
                                            -(num_hidden_rows as i16 - 1)
                                        } else {
                                            0
                                        },
                                    })
                                } else {
                                    None
                                },
                                &mut image_buffer,
                            );
                            image_buffer.area = image_buffer.area.offset(Offset {
                                x: 0,
                                y: -buffer_negative_offset,
                            });
                            buffer.merge(&image_buffer);
                        } else {
                            for position in poster_area.positions() {
                                buffer[position]
                                    .set_symbol(" ")
                                    .set_style(Style::new().bg(tailwind::GRAY.c950));
                            }
                        }
                    },
                );
                frame.buffer_mut().merge(&scrollbar_buffer);
                frame.buffer_mut().merge(&list_buffer);

                event_handler.bind_mouse_button_down(
                    ratatui::crossterm::event::MouseButton::Left,
                    scrollbar_area.resize(Size::new(1, 1)),
                    move |app, _| {
                        if let Some(Popup::AddMovie(add_movie_popup)) =
                            app.drawer.active_popup.as_mut()
                        {
                            if add_movie_popup.scrollview.alignment_opposite
                                && add_movie_popup.scrollview.partially_visible
                            {
                                add_movie_popup.scrollview.alignment_opposite = false;
                            } else if add_movie_popup.scrollview.scroll_pos > 0 {
                                add_movie_popup.scrollview.scroll_pos -= 1;
                            }
                        }
                    },
                );
                event_handler.bind_mouse_button_down(
                    ratatui::crossterm::event::MouseButton::Left,
                    scrollbar_area
                        .resize(Size::new(1, 1))
                        .offset(Offset::new(0, scrollbar_area.height as i32 - 1)),
                    move |app, _| {
                        if let Some(Popup::AddMovie(add_movie_popup)) =
                            app.drawer.active_popup.as_mut()
                        {
                            if !add_movie_popup.scrollview.alignment_opposite
                                && add_movie_popup.scrollview.partially_visible
                            {
                                add_movie_popup.scrollview.alignment_opposite = true;
                            } else if add_movie_popup.scrollview.scroll_pos
                                < num_results
                                    .saturating_sub(add_movie_popup.scrollview.num_visible_items)
                            {
                                add_movie_popup.scrollview.scroll_pos += 1;
                            }
                        }
                    },
                );
            }
            Phase::GetRating => {
                let rating_valid = self.validate_input_rating();
                let date_valid = self.validate_input_date();

                event_handler.bind_tab((None, None), "".into(), |app, data| {
                    if let Some(Popup::AddMovie(add_movie_popup)) = app.drawer.active_popup.as_mut()
                    {
                        match data {
                            crate::event_handler::Data::Direction(true, _) => {
                                add_movie_popup.item += 1;
                                if add_movie_popup.item > 3 {
                                    add_movie_popup.item = 0;
                                }
                            }
                            crate::event_handler::Data::Direction(false, _) => {
                                add_movie_popup.item =
                                    add_movie_popup.item.checked_sub(1).unwrap_or(3);
                            }
                            _ => {}
                        }
                    }
                });

                event_handler.bind_esc((None, Some(0)), "Close".into(), |app, _| {
                    app.drawer.close_popup();
                });
                event_handler.bind_esc((None, None), "Back".into(), |app, _| {
                    if let Some(Popup::AddMovie(add_movie_popup)) = app.drawer.active_popup.as_mut()
                    {
                        add_movie_popup.item = 0;
                    }
                });
                event_handler.bind_esc((None, Some(4)), "Close".into(), |app, _| {
                    app.drawer.close_popup();
                });

                event_handler.bind_horizontal((None, Some(3)), "".into(), None, |app, data| {
                    if let Some(Popup::AddMovie(add_movie_popup)) = app.drawer.active_popup.as_mut()
                    {
                        if let crate::event_handler::Data::Direction(true, _) = data {
                            add_movie_popup.item = 4;
                        }
                    }
                });
                event_handler.bind_horizontal((None, Some(4)), "".into(), None, |app, data| {
                    if let Some(Popup::AddMovie(add_movie_popup)) = app.drawer.active_popup.as_mut()
                    {
                        if let crate::event_handler::Data::Direction(false, _) = data {
                            add_movie_popup.item = 3;
                        }
                    }
                });

                event_handler.bind_vertical((None, Some(1)), "".into(), None, |app, data| {
                    if let Some(Popup::AddMovie(add_movie_popup)) = app.drawer.active_popup.as_mut()
                    {
                        if let crate::event_handler::Data::Direction(true, _) = data {
                            add_movie_popup.item = 2;
                        }
                    }
                });
                event_handler.bind_vertical((None, Some(2)), "".into(), None, |app, data| {
                    if let Some(Popup::AddMovie(add_movie_popup)) = app.drawer.active_popup.as_mut()
                    {
                        if let crate::event_handler::Data::Direction(false, _) = data {
                            add_movie_popup.item = 1;
                        }
                    }
                });

                event_handler.bind_enter((None, Some(0)), "Back".into(), |app, _| {
                    if let Some(Popup::AddMovie(add_movie_popup)) = app.drawer.active_popup.as_mut()
                    {
                        add_movie_popup.item = 0;
                        add_movie_popup.input0 = TextArea::from([""]);
                        add_movie_popup.phase = Phase::SelectMovie;
                    }
                });
                if rating_valid {
                    event_handler.bind_enter((None, Some(1)), "".into(), |app, _| {
                        if let Some(Popup::AddMovie(add_movie_popup)) =
                            app.drawer.active_popup.as_mut()
                        {
                            add_movie_popup.item = 2;
                        }
                    });
                    if date_valid {
                        event_handler.bind_enter((None, Some(2)), "Confirm".into(), |app, _| {
                            if let Some(Popup::AddMovie(add_movie_popup)) =
                                app.drawer.active_popup.as_mut()
                            {
                                add_movie_popup.advance_phase();
                                add_movie_popup.throbber_visible = true;
                            }
                        });
                        event_handler.bind_enter((None, Some(3)), "Confirm".into(), |app, _| {
                            if let Some(Popup::AddMovie(add_movie_popup)) =
                                app.drawer.active_popup.as_mut()
                            {
                                add_movie_popup.advance_phase();
                                add_movie_popup.throbber_visible = true;
                            }
                        });
                    }
                }
                event_handler.bind_enter((None, Some(4)), "Cancel".into(), |app, _| {
                    app.drawer.close_popup();
                });

                event_handler.bind_input_field((None, Some(1)), "".into(), |app, data| {
                    if let Some(Popup::AddMovie(add_movie_popup)) = app.drawer.active_popup.as_mut()
                    {
                        if let event_handler::Data::Key(key_event) = data {
                            let parsed = add_movie_popup.input0.lines()[0]
                                .parse::<f64>()
                                .unwrap_or(0.0);
                            if let KeyCode::Char(x) = &key_event.code {
                                if add_movie_popup.input0.lines()[0].len() >= 3 || parsed >= 10.0 {
                                    return;
                                }

                                if !x.is_ascii_digit() && *x != '.' {
                                    return;
                                }
                            }

                            add_movie_popup.input0.input(key_event);
                        }
                    }
                });
                event_handler.bind_input_field((None, Some(2)), "".into(), |app, data| {
                    if let Some(Popup::AddMovie(add_movie_popup)) = app.drawer.active_popup.as_mut()
                    {
                        if let event_handler::Data::Key(key_event) = data {
                            add_movie_popup.input1.input(key_event);
                        }
                    }
                });

                let popup_area = widgets::window(
                    frame,
                    helpers::centered_area(12, 44, frame.area()),
                    " Add movie ",
                    true,
                );
                image_renderer.add_overlay(popup_area.outer(Margin::new(1, 1)));
                event_handler.bind_mouse_button_down(
                    ratatui::crossterm::event::MouseButton::Left,
                    popup_area.outer(Margin::new(1, 1)),
                    |_, _| {},
                );
                for i in 0..popup_area.width {
                    for j in 0..popup_area.height {
                        frame
                            .buffer_mut()
                            .cell_mut(Position::new(popup_area.x + i, popup_area.y + j))
                            .unwrap()
                            .set_diff_option(ratatui::buffer::CellDiffOption::AlwaysUpdate);
                    }
                }
                let [_, rating_input_area, date_input_area, _] = vertical![==1, ==3, ==3, >=1]
                    .areas(helpers::add_padding(popup_area, Padding::proportional(1)));

                let mouse_area = widgets::action(
                    Action::new(" Back ", ActionType::Normal, self.item == 0, true),
                    HorizontalAlignment::Left,
                    false,
                    popup_area,
                    frame,
                );
                event_handler.bind_mouse_button_down(
                    ratatui::crossterm::event::MouseButton::Left,
                    mouse_area,
                    |app, _| {
                        if let Some(Popup::AddMovie(add_movie_popup)) =
                            app.drawer.active_popup.as_mut()
                        {
                            add_movie_popup.item = 0;
                            add_movie_popup.phase = Phase::SelectMovie;
                            add_movie_popup.input0 = TextArea::from([""]);
                        }
                    },
                );

                let actions_mouse_areas = widgets::actions(
                    [
                        Action::new(
                            " Confirm ",
                            ActionType::Default,
                            self.item == 3,
                            rating_valid && date_valid,
                        ),
                        Action::new(" Cancel ", ActionType::Critical, self.item == 4, true),
                    ],
                    HorizontalAlignment::Right,
                    true,
                    1,
                    helpers::add_padding(popup_area, Padding::right(1)),
                    frame.buffer_mut(),
                );
                for (i, mouse_area) in actions_mouse_areas.into_iter().enumerate() {
                    event_handler.bind_mouse_button_down(
                        ratatui::crossterm::event::MouseButton::Left,
                        mouse_area,
                        move |app, _| {
                            if let Some(Popup::AddMovie(add_movie_popup)) =
                                app.drawer.active_popup.as_mut()
                            {
                                if i == 0 {
                                    if rating_valid && date_valid {
                                        add_movie_popup.advance_phase();
                                        add_movie_popup.throbber_visible = true;
                                    }
                                } else {
                                    app.drawer.close_popup();
                                }
                            }
                        },
                    );
                }

                widgets::input_field(
                    true,
                    self.item == 1,
                    rating_valid,
                    &mut self.input0,
                    WrapMode::None,
                    frame,
                    rating_input_area,
                    " Rating ",
                    "Enter a rating",
                    None,
                );
                event_handler.bind_mouse_button_down(
                    ratatui::crossterm::event::MouseButton::Left,
                    rating_input_area,
                    |app, _| {
                        if let Some(Popup::AddMovie(add_movie_popup)) =
                            app.drawer.active_popup.as_mut()
                        {
                            add_movie_popup.item = 1;
                        }
                    },
                );

                widgets::input_field(
                    true,
                    self.item == 2,
                    date_valid,
                    &mut self.input1,
                    WrapMode::None,
                    frame,
                    date_input_area,
                    " Watched At ",
                    "Now",
                    None,
                );
                event_handler.bind_mouse_button_down(
                    ratatui::crossterm::event::MouseButton::Left,
                    date_input_area,
                    |app, _| {
                        if let Some(Popup::AddMovie(add_movie_popup)) =
                            app.drawer.active_popup.as_mut()
                        {
                            add_movie_popup.item = 2;
                        }
                    },
                );
            }
            Phase::GettingDetails | Phase::Done => {
                self.throbber_visible = true;

                let popup_area = widgets::window(
                    frame,
                    helpers::centered_area(10, 50, frame.area()),
                    if self.refetch_details {
                        " Refetch details "
                    } else {
                        " Add movie "
                    },
                    false,
                );
                image_renderer.add_overlay(popup_area.outer(Margin::new(1, 1)));
                event_handler.bind_mouse_button_down(
                    ratatui::crossterm::event::MouseButton::Left,
                    popup_area.outer(Margin::new(1, 1)),
                    |_, _| {},
                );
                let [message_area, throbber_area, _] = vertical![>=1, ==1, >=1]
                    .areas(helpers::add_padding(popup_area, Padding::proportional(1)));
                frame.render_widget(line!("Getting details").centered(), message_area);

                frame.render_stateful_widget(
                    Throbber::default()
                        .throbber_set(throbber_widgets_tui::BRAILLE_SIX_DOUBLE)
                        .throbber_style(Style::new().bold().fg(tailwind::VIOLET.c400)),
                    throbber_area.centered(constraint!(==1), constraint!(==1)),
                    &mut self.throbber_state,
                );
            }
            Phase::ConfirmRefetchDetails(_) => {
                event_handler.bind_tab((None, None), "Navigate".into(), |app, _| {
                    if let Some(Popup::AddMovie(add_movie_popup)) = app.drawer.active_popup.as_mut()
                    {
                        add_movie_popup.item = (add_movie_popup.item == 0) as usize;
                    }
                });

                event_handler.bind_esc((None, None), "Cancel".into(), |app, _| {
                    app.drawer.close_popup();
                });

                event_handler.bind_enter((None, Some(0)), "Confirm".into(), |app, _| {
                    if let Some(Popup::AddMovie(add_movie_popup)) = app.drawer.active_popup.as_mut()
                    {
                        add_movie_popup.advance_phase();
                    }
                });
                event_handler.bind_enter((None, Some(1)), "Cancel".into(), |app, _| {
                    app.drawer.close_popup();
                });

                event_handler.bind_horizontal(
                    (None, None),
                    "Navigate".into(),
                    None,
                    |app, data| {
                        if let Some(Popup::AddMovie(add_movie_popup)) =
                            app.drawer.active_popup.as_mut()
                        {
                            if let crate::event_handler::Data::Direction(dir, _) = data {
                                add_movie_popup.item = dir as usize;
                            }
                        }
                    },
                );

                let popup_area = widgets::window(
                    frame,
                    helpers::centered_area(8, 40, frame.area()),
                    " Refetch details ",
                    true,
                );
                image_renderer.add_overlay(popup_area.outer(Margin::new(1, 1)));
                event_handler.bind_mouse_button_down(
                    ratatui::crossterm::event::MouseButton::Left,
                    popup_area.outer(Margin::new(1, 1)),
                    |_, _| {},
                );
                let [message_area] = vertical![>=3]
                    .areas(helpers::add_padding(popup_area, Padding::proportional(1)));
                frame.render_widget(
                    Text::from_iter(helpers::wrap_text(
                        "Refetch movie details?",
                        message_area.width as usize,
                    )),
                    message_area,
                );

                let actions_mouse_areas = widgets::actions(
                    [
                        Action::new(" Confirm ", ActionType::Normal, self.item == 0, true),
                        Action::new(" Cancel ", ActionType::Critical, self.item == 1, true),
                    ],
                    HorizontalAlignment::Right,
                    true,
                    1,
                    helpers::add_padding(popup_area, Padding::right(1)),
                    frame.buffer_mut(),
                );
                for (i, mouse_area) in actions_mouse_areas.into_iter().enumerate() {
                    event_handler.bind_mouse_button_down(
                        ratatui::crossterm::event::MouseButton::Left,
                        mouse_area,
                        move |app, _| {
                            if i == 0 {
                                if let Some(Popup::AddMovie(add_movie_popup)) =
                                    app.drawer.active_popup.as_mut()
                                {
                                    add_movie_popup.advance_phase();
                                }
                            } else {
                                app.drawer.close_popup();
                            }
                        },
                    );
                }
            }
            Phase::Error(error) => {
                let popup_area = widgets::window(
                    frame,
                    helpers::centered_area(11, 44, frame.area()),
                    " Error ",
                    true,
                );
                image_renderer.add_overlay(popup_area.outer(Margin::new(1, 1)));
                event_handler.bind_mouse_button_down(
                    ratatui::crossterm::event::MouseButton::Left,
                    popup_area.outer(Margin::new(1, 1)),
                    |_, _| {},
                );
                let [message_area, _] = vertical![>=1, ==1]
                    .areas(helpers::add_padding(popup_area, Padding::proportional(1)));
                frame.render_widget(
                    Text::from_iter(helpers::wrap_text(
                        &format!("{error:#?}"),
                        message_area.width as usize,
                    ))
                    .centered(),
                    message_area,
                );

                if self.refetch_details {
                    let mouse_area = widgets::action(
                        Action::new(" Cancel ", ActionType::Normal, self.item == 0, true),
                        HorizontalAlignment::Center,
                        true,
                        helpers::add_padding(popup_area, Padding::right(1)),
                        frame,
                    );
                    event_handler.bind_mouse_button_down(
                        ratatui::crossterm::event::MouseButton::Left,
                        mouse_area,
                        |app, _| {
                            app.drawer.close_popup();
                        },
                    );
                    event_handler.bind_enter((None, None), "Cancel".into(), |app, _| {
                        app.drawer.close_popup();
                    });
                } else {
                    event_handler.bind_tab((None, None), "Navigate".into(), |app, _| {
                        if let Some(Popup::AddMovie(add_movie_popup)) =
                            app.drawer.active_popup.as_mut()
                        {
                            add_movie_popup.item = (add_movie_popup.item == 0) as usize;
                        }
                    });
                    event_handler.bind_horizontal(
                        (None, None),
                        "Navigate".into(),
                        None,
                        |app, data| {
                            if let Some(Popup::AddMovie(add_movie_popup)) =
                                app.drawer.active_popup.as_mut()
                            {
                                if let crate::event_handler::Data::Direction(dir, _) = data {
                                    add_movie_popup.item = dir as usize;
                                }
                            }
                        },
                    );

                    event_handler.bind_enter((None, Some(0)), "Back".into(), |app, _| {
                        if let Some(Popup::AddMovie(add_movie_popup)) =
                            app.drawer.active_popup.as_mut()
                        {
                            add_movie_popup.item = 0;
                            add_movie_popup.phase = Phase::SelectMovie;
                            add_movie_popup.input0 = TextArea::from([""]);
                        }
                    });
                    event_handler.bind_enter((None, Some(1)), "Cancel".into(), |app, _| {
                        app.drawer.close_popup();
                    });

                    let actions_mouse_areas = widgets::actions(
                        [
                            Action::new(" Back ", ActionType::Default, self.item == 0, true),
                            Action::new(" Cancel ", ActionType::Critical, self.item == 1, true),
                        ],
                        HorizontalAlignment::Center,
                        true,
                        1,
                        helpers::add_padding(popup_area, Padding::right(1)),
                        frame.buffer_mut(),
                    );
                    for (i, mouse_area) in actions_mouse_areas.into_iter().enumerate() {
                        event_handler.bind_mouse_button_down(
                            ratatui::crossterm::event::MouseButton::Left,
                            mouse_area,
                            move |app, _| {
                                if i == 0 {
                                    if let Some(Popup::AddMovie(add_movie_popup)) =
                                        app.drawer.active_popup.as_mut()
                                    {
                                        add_movie_popup.item = 0;
                                        add_movie_popup.phase = Phase::SelectMovie;
                                        add_movie_popup.input0 = TextArea::from([""]);
                                    }
                                } else {
                                    app.drawer.close_popup();
                                }
                            },
                        );
                    }
                }
            }
        }
    }
}
