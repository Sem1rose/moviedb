use std::{
    sync::mpsc::{Receiver, Sender, channel},
    thread,
};

use anyhow::anyhow;
use ratatui::{
    layout::{HorizontalAlignment, Margin},
    macros::vertical,
    text::Text,
    widgets::Padding,
};
use reqwest::blocking::Response;
use rustc_hash::FxHashSet;
use strum::IntoEnumIterator;
use toml::Value;

use crate::{
    event_handler::EventHandler,
    helpers,
    image_backend::RatatuiImage,
    processors::{Processor, ProcessorDiscriminants, ProcessorTrait},
    sources::{punch_play, simkl, tmdb, trakt},
    tokens::{PunchPlayTokens, SimklTokens, TraktTokens, tmdb_tokens::TMDBTokens},
    types::{SyncItem, SyncSource, TinyIDs},
    widgets::{self, Action, ActionType},
};

type SyncContext = (SyncItem, SyncSource);

#[derive(Default)]
pub struct HistorySyncerProcessor {
    item:        usize,
    initialized: bool,
    processing:  FxHashSet<SyncContext>,
    pub idle:    bool,

    tmdb_status:       Option<bool>,
    trakt_status:      Option<bool>,
    simkl_status:      Option<bool>,
    punch_play_status: Option<bool>,

    errors:           Vec<(SyncContext, String)>,
    tx_sync_request:  Option<Sender<SyncContext>>,
    rx_sync_response: Option<Receiver<(SyncContext, Option<anyhow::Result<Response>>)>>,
}

impl HistorySyncerProcessor {
    fn start_thread(
        mut self,
        tmdb_tokens: TMDBTokens,
        trakt_tokens: TraktTokens,
        simkl_tokens: SimklTokens,
        punch_play_tokens: PunchPlayTokens,
    ) -> Self {
        let (tx_sync_request, rx_sync_request) = channel::<SyncContext>();
        let (tx_sync_response, rx_sync_response) =
            channel::<(SyncContext, Option<anyhow::Result<Response>>)>();

        self.tmdb_status = tmdb_tokens.status;
        self.trakt_status = trakt_tokens.status;
        self.simkl_status = simkl_tokens.status;
        self.punch_play_status = punch_play_tokens.status;

        thread::spawn(move || {
            let mut punch_play_watchlist_id = None;

            for (item, source) in rx_sync_request.iter() {
                match source {
                    SyncSource::TMDB =>
                        if tmdb_tokens.status.unwrap_or_default() {
                            let tx_sync_response = tx_sync_response.clone();
                            let tmdb_tokens = tmdb_tokens.clone();

                            match item {
                                SyncItem::AddToWatched {
                                    movie_ids, rating, ..
                                } => {
                                    thread::spawn(move || {
                                        {
                                            tx_sync_response.send((
                                                (item, source),
                                                Some(tmdb::movie::add_or_edit_rating(
                                                    tmdb_tokens.access_token(),
                                                    movie_ids.tmdb,
                                                    rating.trunc() as usize,
                                                )),
                                            ))
                                        }
                                        .map_err(Box::new)
                                    });
                                }
                                SyncItem::AddToList {
                                    list, movie_ids, ..
                                } => match list {
                                    crate::types::ListID::Watchlist => {
                                        thread::spawn(move || {
                                            {
                                                tx_sync_response.send((
                                                    (item, source),
                                                    Some(tmdb::movie::add_or_remove_watchlist(
                                                        tmdb_tokens.access_token(),
                                                        tmdb_tokens.account_id(),
                                                        movie_ids.tmdb,
                                                        true,
                                                    )),
                                                ))
                                            }
                                            .map_err(Box::new)
                                        });
                                    }
                                    crate::types::ListID::TMDB(list_id) => {
                                        thread::spawn(move || {
                                            {
                                                tx_sync_response.send((
                                                    (item, source),
                                                    Some(tmdb::list::add_item_to_list(
                                                        tmdb_tokens.access_token(),
                                                        list_id,
                                                        movie_ids.tmdb,
                                                    )),
                                                ))
                                            }
                                            .map_err(Box::new)
                                        });
                                    }
                                    _ => _ = tx_sync_response.send(((item, source), None)),
                                },
                                SyncItem::AddPlay {
                                    movie_ids, rating, ..
                                } => {
                                    thread::spawn(move || {
                                        tx_sync_response
                                            .send((
                                                (item, source),
                                                Some(tmdb::movie::add_or_edit_rating(
                                                    tmdb_tokens.access_token(),
                                                    movie_ids.tmdb,
                                                    rating.floor() as usize,
                                                )),
                                            ))
                                            .map_err(Box::new)
                                    });
                                }
                                SyncItem::EditPlay {
                                    movie_ids, rating, ..
                                } => {
                                    thread::spawn(move || {
                                        tx_sync_response
                                            .send((
                                                (item, source),
                                                Some(tmdb::movie::add_or_edit_rating(
                                                    tmdb_tokens.access_token(),
                                                    movie_ids.tmdb,
                                                    rating.floor() as usize,
                                                )),
                                            ))
                                            .map_err(Box::new)
                                    });
                                }
                                SyncItem::RemovePlay {
                                    movie_ids,
                                    date: _,
                                    prev_play_if_latest,
                                } => {
                                    thread::spawn(move || {
                                        tx_sync_response
                                            .send((
                                                (item, source),
                                                if let Some((_, prev_play_rating)) =
                                                    prev_play_if_latest
                                                {
                                                    Some(tmdb::movie::add_or_edit_rating(
                                                        tmdb_tokens.access_token(),
                                                        movie_ids.tmdb,
                                                        prev_play_rating.floor() as usize,
                                                    ))
                                                } else {
                                                    None
                                                },
                                            ))
                                            .map_err(Box::new)
                                    });
                                }
                                SyncItem::RemoveFromWatched { movie_ids } => {
                                    thread::spawn(move || {
                                        tx_sync_response
                                            .send((
                                                (item, source),
                                                Some(tmdb::movie::delete_rating(
                                                    tmdb_tokens.access_token(),
                                                    movie_ids.tmdb,
                                                )),
                                            ))
                                            .map_err(Box::new)
                                    });
                                }
                                SyncItem::RemoveFromList { list, movie_ids } => match list {
                                    crate::types::ListID::Watchlist => {
                                        thread::spawn(move || {
                                            tx_sync_response
                                                .send((
                                                    (item, source),
                                                    Some(tmdb::movie::add_or_remove_watchlist(
                                                        tmdb_tokens.access_token(),
                                                        tmdb_tokens.account_id(),
                                                        movie_ids.tmdb,
                                                        false,
                                                    )),
                                                ))
                                                .map_err(Box::new)
                                        });
                                    }
                                    crate::types::ListID::TMDB(list_id) => {
                                        thread::spawn(move || {
                                            tx_sync_response
                                                .send((
                                                    (item, source),
                                                    Some(tmdb::list::remove_item_from_list(
                                                        tmdb_tokens.access_token(),
                                                        list_id,
                                                        movie_ids.tmdb,
                                                    )),
                                                ))
                                                .map_err(Box::new)
                                        });
                                    }
                                    _ => _ = tx_sync_response.send(((item, source), None)),
                                },
                            }
                        },
                    SyncSource::Trakt =>
                        if trakt_tokens.status.unwrap_or_default() {
                            let tx_sync_response = tx_sync_response.clone();
                            let trakt_tokens = trakt_tokens.clone();

                            match item {
                                SyncItem::AddToWatched {
                                    movie_ids,
                                    date,
                                    rating,
                                } => {
                                    thread::spawn(move || {
                                        tx_sync_response
                                            .send((
                                                (item, source),
                                                Some(trakt::movie::log_watches(
                                                    trakt_tokens.client_id(),
                                                    trakt_tokens.access_token(),
                                                    vec![(
                                                        movie_ids.tmdb,
                                                        Some(rating.trunc() as usize),
                                                        date,
                                                    )],
                                                )),
                                            ))
                                            .map_err(Box::new)
                                    });
                                }
                                SyncItem::AddToList {
                                    list, movie_ids, ..
                                } => match list {
                                    crate::types::ListID::Watchlist => {
                                        thread::spawn(move || {
                                            tx_sync_response
                                                .send((
                                                    (item, source),
                                                    Some(trakt::movie::add_movies_to_watchlist(
                                                        trakt_tokens.client_id(),
                                                        trakt_tokens.access_token(),
                                                        vec![movie_ids.tmdb],
                                                    )),
                                                ))
                                                .map_err(Box::new)
                                        });
                                    }
                                    crate::types::ListID::Trakt(list_id) => {
                                        thread::spawn(move || {
                                            tx_sync_response
                                                .send((
                                                    (item, source),
                                                    Some(trakt::list::add_movies_to_list(
                                                        trakt_tokens.client_id(),
                                                        trakt_tokens.access_token(),
                                                        list_id,
                                                        vec![movie_ids.tmdb],
                                                    )),
                                                ))
                                                .map_err(Box::new)
                                        });
                                    }
                                    _ => _ = tx_sync_response.send(((item, source), None)),
                                },
                                SyncItem::AddPlay {
                                    movie_ids,
                                    date,
                                    rating,
                                } => {
                                    thread::spawn(move || {
                                        tx_sync_response
                                            .send((
                                                (item, source),
                                                Some(trakt::movie::log_watches(
                                                    trakt_tokens.client_id(),
                                                    trakt_tokens.access_token(),
                                                    vec![(
                                                        movie_ids.tmdb,
                                                        Some(rating.floor() as usize),
                                                        date,
                                                    )],
                                                )),
                                            ))
                                            .map_err(Box::new)
                                    });
                                }
                                SyncItem::EditPlay {
                                    movie_ids,
                                    from,
                                    to,
                                    rating,
                                } => {
                                    thread::spawn(move || {
                                        tx_sync_response
                                            .send((
                                                (item, source),
                                                Some((|| {
                                                    trakt::movie::modify_watch_date(
                                                        trakt_tokens.client_id(),
                                                        trakt_tokens.access_token(),
                                                        movie_ids.tmdb,
                                                        from,
                                                        to,
                                                    )?;

                                                    trakt::movie::modify_rating(
                                                        trakt_tokens.client_id(),
                                                        trakt_tokens.access_token(),
                                                        movie_ids.tmdb,
                                                        rating.floor() as usize,
                                                        to,
                                                    )
                                                })(
                                                )),
                                            ))
                                            .map_err(Box::new)
                                    });
                                }
                                SyncItem::RemovePlay {
                                    movie_ids, date, ..
                                } => {
                                    thread::spawn(move || {
                                        tx_sync_response
                                            .send((
                                                (item, source),
                                                trakt::movie::delete_movie_watch(
                                                    trakt_tokens.client_id(),
                                                    trakt_tokens.access_token(),
                                                    movie_ids.tmdb,
                                                    date,
                                                )
                                                .transpose(),
                                            ))
                                            .map_err(Box::new)
                                    });
                                }
                                SyncItem::RemoveFromWatched { movie_ids } => {
                                    thread::spawn(move || {
                                        tx_sync_response
                                            .send((
                                                (item, source),
                                                Some(trakt::movie::remove_movies_from_watched(
                                                    trakt_tokens.client_id(),
                                                    trakt_tokens.access_token(),
                                                    vec![movie_ids.tmdb],
                                                )),
                                            ))
                                            .map_err(Box::new)
                                    });
                                }
                                SyncItem::RemoveFromList { list, movie_ids } =>
                                    match list {
                                        crate::types::ListID::Watchlist => {
                                            thread::spawn(move || {
                                                tx_sync_response.send((
                                                (item,
                                                source),
                                                Some(trakt::movie::remove_movies_from_watchlist(
                                                    trakt_tokens.client_id(),
                                                    trakt_tokens.access_token(),
                                                    vec![movie_ids.tmdb],
                                                )),
                                            ))
                                            .map_err(Box::new)
                                            });
                                        }
                                        crate::types::ListID::Trakt(list_id) => {
                                            thread::spawn(move || {
                                                tx_sync_response
                                                    .send((
                                                        (item, source),
                                                        Some(trakt::list::remove_movies_from_list(
                                                            trakt_tokens.client_id(),
                                                            trakt_tokens.access_token(),
                                                            list_id,
                                                            vec![movie_ids.tmdb],
                                                        )),
                                                    ))
                                                    .map_err(Box::new)
                                            });
                                        }
                                        _ => _ = tx_sync_response.send(((item, source), None)),
                                    },
                            }
                        },
                    SyncSource::Simkl =>
                        if simkl_tokens.status.unwrap_or_default() {
                            let tx_sync_response = tx_sync_response.clone();
                            let simkl_tokens = simkl_tokens.clone();

                            match item {
                                SyncItem::AddToWatched {
                                    movie_ids,
                                    date,
                                    rating,
                                } => {
                                    thread::spawn(move || {
                                        tx_sync_response
                                            .send((
                                                (item, source),
                                                Some(simkl::movie::log_watched(
                                                    simkl_tokens.access_token(),
                                                    simkl_tokens.client_id(),
                                                    simkl_tokens.app_name(),
                                                    simkl_tokens.app_version(),
                                                    &[(
                                                        movie_ids.tmdb,
                                                        rating.trunc() as usize,
                                                        date,
                                                    )],
                                                )),
                                            ))
                                            .map_err(Box::new)
                                    });
                                }
                                SyncItem::AddToList {
                                    list,
                                    date,
                                    movie_ids,
                                } => match list {
                                    crate::types::ListID::Watchlist => {
                                        thread::spawn(move || {
                                            tx_sync_response
                                                .send((
                                                    (item, source),
                                                    Some(simkl::movie::add_movies_to_watchlist(
                                                        simkl_tokens.access_token(),
                                                        simkl_tokens.client_id(),
                                                        simkl_tokens.app_name(),
                                                        simkl_tokens.app_version(),
                                                        &[(movie_ids.tmdb, date)],
                                                    )),
                                                ))
                                                .map_err(Box::new)
                                        });
                                    }
                                    _ => _ = tx_sync_response.send(((item, source), None)),
                                },
                                SyncItem::AddPlay {
                                    movie_ids,
                                    date,
                                    rating,
                                } => {
                                    thread::spawn(move || {
                                        tx_sync_response
                                            .send((
                                                (item, source),
                                                Some(simkl::movie::edit_watched(
                                                    simkl_tokens.access_token(),
                                                    simkl_tokens.client_id(),
                                                    simkl_tokens.app_name(),
                                                    simkl_tokens.app_version(),
                                                    &[(
                                                        movie_ids.tmdb,
                                                        rating.trunc() as usize,
                                                        date,
                                                    )],
                                                )),
                                            ))
                                            .map_err(Box::new)
                                    });
                                }
                                SyncItem::EditPlay {
                                    movie_ids,
                                    from: _from,
                                    to,
                                    rating,
                                } => {
                                    thread::spawn(move || {
                                        tx_sync_response
                                            .send((
                                                (item, source),
                                                Some(simkl::movie::edit_watched(
                                                    simkl_tokens.access_token(),
                                                    simkl_tokens.client_id(),
                                                    simkl_tokens.app_name(),
                                                    simkl_tokens.app_version(),
                                                    &[(
                                                        movie_ids.tmdb,
                                                        rating.trunc() as usize,
                                                        to,
                                                    )],
                                                )),
                                            ))
                                            .map_err(Box::new)
                                    });
                                }
                                SyncItem::RemovePlay {
                                    movie_ids,
                                    date: _,
                                    prev_play_if_latest,
                                } => {
                                    thread::spawn(move || {
                                        tx_sync_response
                                            .send((
                                                (item, source),
                                                if let Some((prev_play_date, prev_play_rating)) =
                                                    prev_play_if_latest
                                                {
                                                    Some(simkl::movie::edit_watched(
                                                        simkl_tokens.access_token(),
                                                        simkl_tokens.client_id(),
                                                        simkl_tokens.app_name(),
                                                        simkl_tokens.app_version(),
                                                        &[(
                                                            movie_ids.tmdb,
                                                            prev_play_rating.trunc() as usize,
                                                            prev_play_date,
                                                        )],
                                                    ))
                                                } else {
                                                    None
                                                },
                                            ))
                                            .map_err(Box::new)
                                    });
                                }
                                SyncItem::RemoveFromWatched { movie_ids } => {
                                    thread::spawn(move || {
                                        tx_sync_response.send((
                                            (item,
                                            source),
                                            Some(simkl::movie::remove_movies_history_or_from_watchlist(
                                                simkl_tokens.access_token(),
                                                simkl_tokens.client_id(),
                                                simkl_tokens.app_name(),
                                                simkl_tokens.app_version(),
                                                &[movie_ids.tmdb],
                                            )),
                                        ))
                                        .map_err(Box::new)
                                    });
                                }
                                SyncItem::RemoveFromList { list, movie_ids } => match list {
                                    crate::types::ListID::Watchlist => {
                                        thread::spawn(move || {
                                            tx_sync_response.send((
                                                (item,
                                                source),
                                                Some(simkl::movie::remove_movies_history_or_from_watchlist(
                                                    simkl_tokens.access_token(),
                                                    simkl_tokens.client_id(),
                                                    simkl_tokens.app_name(),
                                                    simkl_tokens.app_version(),
                                                    &[movie_ids.tmdb]
                                                ))
                                            ))
                                            .map_err(Box::new)
                                        });
                                    }
                                    _ => _ = tx_sync_response.send(((item, source), None)),
                                },
                            }
                        },
                    SyncSource::PunchPlay => {
                        // if punch_play_tokens.status.is_some() {
                        if punch_play_tokens.status.unwrap_or_default() {
                            let tx_sync_response = tx_sync_response.clone();
                            let punch_play_tokens = punch_play_tokens.clone();

                            match item {
                                SyncItem::AddToWatched {
                                    movie_ids,
                                    date,
                                    rating,
                                } => {
                                    thread::spawn(move || {
                                        tx_sync_response
                                            .send((
                                                (item, source),
                                                Some((|| {
                                                    let response = punch_play::movie::log_watch(
                                                        punch_play_tokens.access_token(),
                                                        movie_ids.tmdb,
                                                        Some(date),
                                                    )?;
                                                    if !response.status().is_success()
                                                        && response.status() != 409
                                                    {
                                                        return Ok(response);
                                                    }

                                                    // let response =
                                                    punch_play::movie::add_or_edit_rating(
                                                        punch_play_tokens.access_token(),
                                                        movie_ids.tmdb,
                                                        Some(rating.trunc() as usize),
                                                        Some(date),
                                                    )
                                                    // )?;
                                                    // if !response
                                                    //         .status()
                                                    //         .is_success()
                                                    // {
                                                    //     return Ok(response);
                                                    // }

                                                    // if punch_play_watchlist_id.is_none() {
                                                    //     if let Ok(Some(watchlist_id)) =
                                                    //         punch_play::list::get_user_lists(
                                                    //             punch_play_tokens.access_token(),
                                                    //         )
                                                    //         .map(|y| {
                                                    //             y.into_iter()
                                                    //                 .find(|x| x.is_watchlist)
                                                    //                 .map(|x| x.id)
                                                    //         })
                                                    //     {
                                                    //         punch_play_watchlist_id =
                                                    //             Some(watchlist_id);
                                                    //     }
                                                    // }
                                                    // if let Some(&watchlist_id) =
                                                    //     punch_play_watchlist_id.as_ref()
                                                    // {
                                                    //     _ = punch_play::list::remove_id_from_list(
                                                    //         punch_play_tokens.access_token(),
                                                    //         watchlist_id,
                                                    //         movie_id,
                                                    //     );
                                                    // }

                                                    // response
                                                })(
                                                )),
                                            ))
                                            .map_err(Box::new)
                                    });
                                }
                                SyncItem::AddToList {
                                    list, movie_ids, ..
                                } => match list {
                                    crate::types::ListID::Watchlist => {
                                        thread::spawn(move || {
                                            tx_sync_response.send((
                                                (item,
                                                source),
                                                Some((|| {
                                                    if punch_play_watchlist_id.is_none() {
                                                        punch_play_watchlist_id = punch_play::list::get_user_lists(
                                                                punch_play_tokens.access_token(),
                                                            )?
                                                            .into_iter()
                                                            .find_map(|x| if x.is_watchlist {Some(x.id)} else {None});
                                                    }

                                                    if let Some(&watchlist_id) =
                                                        punch_play_watchlist_id.as_ref()
                                                    {
                                                        punch_play::list::add_item_to_list(
                                                            punch_play_tokens.access_token(),
                                                            watchlist_id,
                                                            "movie",
                                                            movie_ids.tmdb
                                                        )
                                                    } else {
                                                        Err(anyhow!("Punchplay: unable to find the watchlist's list_id"))
                                                    }
                                                })()),
                                            ))
                                            .map_err(Box::new)
                                        });
                                    }
                                    crate::types::ListID::PunchPlay(list_id) => {
                                        thread::spawn(move || {
                                            tx_sync_response
                                                .send((
                                                    (item, source),
                                                    Some(punch_play::list::add_item_to_list(
                                                        punch_play_tokens.access_token(),
                                                        list_id,
                                                        "movie",
                                                        movie_ids.tmdb,
                                                    )),
                                                ))
                                                .map_err(Box::new)
                                        });
                                    }
                                    _ => _ = tx_sync_response.send(((item, source), None)),
                                },
                                SyncItem::AddPlay {
                                    movie_ids,
                                    date,
                                    rating,
                                } => {
                                    thread::spawn(move || {
                                        tx_sync_response
                                            .send((
                                                (item, source),
                                                Some((|| {
                                                    let response = punch_play::movie::log_watch(
                                                        punch_play_tokens.access_token(),
                                                        movie_ids.tmdb,
                                                        Some(date),
                                                    )?;
                                                    if !response.status().is_success() {
                                                        Ok(response)
                                                    } else {
                                                        punch_play::movie::add_or_edit_rating(
                                                            punch_play_tokens.access_token(),
                                                            movie_ids.tmdb,
                                                            Some(rating.floor() as usize),
                                                            Some(date),
                                                        )
                                                    }
                                                })(
                                                )),
                                            ))
                                            .map_err(Box::new)
                                    });
                                }
                                SyncItem::EditPlay {
                                    movie_ids,
                                    from: _,
                                    to,
                                    rating,
                                } => {
                                    thread::spawn(move || {
                                        tx_sync_response
                                            .send((
                                                (item, source),
                                                Some(punch_play::movie::add_or_edit_rating(
                                                    punch_play_tokens.access_token(),
                                                    movie_ids.tmdb,
                                                    Some(rating.floor() as usize),
                                                    Some(to),
                                                )),
                                            ))
                                            .map_err(Box::new)
                                    });
                                }
                                SyncItem::RemovePlay {
                                    movie_ids, date, ..
                                } => {
                                    _ = tx_sync_response.send(((item, source), None));
                                }
                                SyncItem::RemoveFromWatched { movie_ids } => {
                                    thread::spawn(move || {
                                        tx_sync_response
                                            .send((
                                                (item, source),
                                                Some((|| {
                                                    let response =
                                                        punch_play::movie::add_or_edit_rating(
                                                            punch_play_tokens.access_token(),
                                                            movie_ids.tmdb,
                                                            None,
                                                            None,
                                                        )?;
                                                    if !response.status().is_success() {
                                                        Ok(response)
                                                    } else {
                                                        punch_play::movie::clear_history(
                                                            punch_play_tokens.access_token(),
                                                            movie_ids.tmdb,
                                                        )
                                                    }
                                                })(
                                                )),
                                            ))
                                            .map_err(Box::new)
                                    });
                                }
                                SyncItem::RemoveFromList { list, movie_ids } => match list {
                                    crate::types::ListID::Watchlist => {
                                        thread::spawn(move || {
                                            tx_sync_response.send((
                                                (item,
                                                source),
                                                Some((|| {
                                                    if punch_play_watchlist_id.is_none() {
                                                        punch_play_watchlist_id = punch_play::list::get_user_lists(
                                                                punch_play_tokens.access_token(),
                                                            )?
                                                            .into_iter()
                                                            .find_map(|x| if x.is_watchlist {Some(x.id)} else {None});
                                                    }

                                                    if let Some(&watchlist_id) =
                                                        punch_play_watchlist_id.as_ref()
                                                    {
                                                        punch_play::list::remove_item_from_list(
                                                            punch_play_tokens.access_token(),
                                                            watchlist_id,
                                                            movie_ids.tmdb,
                                                        )
                                                    } else {
                                                        Err(anyhow!("Punchplay: unable to find the watchlist's list_id"))
                                                    }
                                                })()),
                                            ))
                                            .map_err(Box::new)
                                        });
                                    }
                                    crate::types::ListID::PunchPlay(list_id) => {
                                        thread::spawn(move || {
                                            tx_sync_response
                                                .send((
                                                    (item, source),
                                                    Some(punch_play::list::remove_item_from_list(
                                                        punch_play_tokens.access_token(),
                                                        list_id,
                                                        movie_ids.tmdb,
                                                    )),
                                                ))
                                                .map_err(Box::new)
                                        });
                                    }
                                    _ => _ = tx_sync_response.send(((item, source), None)),
                                },
                            }
                        }
                    }
                }
            }
        });

        self.tx_sync_request = Some(tx_sync_request);
        self.rx_sync_response = Some(rx_sync_response);

        self
    }

    pub fn initialize(
        &mut self,
        tmdb_tokens: TMDBTokens,
        trakt_tokens: TraktTokens,
        simkl_tokens: SimklTokens,
        punch_play_tokens: PunchPlayTokens,
    ) {
        if self.initialized {
            return;
        }

        *self = Self {
            initialized: true,
            idle: true,

            ..Default::default()
        }
        .start_thread(tmdb_tokens, trakt_tokens, simkl_tokens, punch_play_tokens);
    }

    fn retry_sync(&mut self, sync_item: SyncItem, sync_source: SyncSource) {
        if let Some(tx_sync_request) = self.tx_sync_request.as_ref() {
            _ = tx_sync_request.send((sync_item, sync_source));
        }
    }

    pub fn add_sync_item(&mut self, sync_item: SyncItem) {
        if let Some(tx_sync_request) = self.tx_sync_request.as_ref() {
            for source in SyncSource::iter() {
                if !match source {
                    SyncSource::TMDB => self.tmdb_status,
                    SyncSource::Trakt => self.trakt_status,
                    SyncSource::Simkl => self.simkl_status,
                    SyncSource::PunchPlay => self.punch_play_status,
                }
                .unwrap_or_default()
                {
                    continue;
                }
                if !self.processing.contains(&(sync_item, source))
                    && tx_sync_request.send((sync_item, source)).is_ok()
                {
                    self.processing.insert((sync_item, source));
                    self.idle = false;
                }
            }
        }
    }
}

impl ProcessorTrait for HistorySyncerProcessor {
    fn needs_render(&self) -> bool {
        !self.errors.is_empty()
    }

    fn get_state(&self) -> (Option<usize>, Option<usize>) {
        (None, Some(self.item))
    }

    fn active_operation(&self) -> Option<[String; 2]> {
        self.processing.iter().next().map(|(i, s)| {
            [
                s.as_ref().to_string(),
                match i {
                    SyncItem::AddToWatched {
                        movie_ids: TinyIDs { tmdb, .. },
                        ..
                    } => {
                        format!("Adding {tmdb} to watched")
                    }
                    SyncItem::AddToList {
                        list:
                            crate::types::ListID::PunchPlay(list_id)
                            | crate::types::ListID::TMDB(list_id),
                        movie_ids: TinyIDs { tmdb, .. },
                        ..
                    } => format!("Adding {tmdb} to list {list_id}"),
                    SyncItem::AddToList {
                        list: crate::types::ListID::Watchlist,
                        movie_ids: TinyIDs { tmdb, .. },
                        ..
                    } => format!("Adding {tmdb} to watchlist"),
                    SyncItem::AddPlay {
                        movie_ids: TinyIDs { tmdb, .. },
                        ..
                    } => {
                        format!("Adding a new play for {tmdb}")
                    }
                    SyncItem::EditPlay {
                        movie_ids: TinyIDs { tmdb, .. },
                        ..
                    } => format!("Editing {tmdb}"),
                    SyncItem::RemoveFromWatched {
                        movie_ids: TinyIDs { tmdb, .. },
                    } => {
                        format!("Removing {tmdb} from watched")
                    }
                    SyncItem::RemoveFromList {
                        list:
                            crate::types::ListID::PunchPlay(list_id)
                            | crate::types::ListID::TMDB(list_id),
                        movie_ids: TinyIDs { tmdb, .. },
                    } => format!("Removing {tmdb} from list {list_id}"),
                    SyncItem::RemoveFromList {
                        list: crate::types::ListID::Watchlist,
                        movie_ids: TinyIDs { tmdb, .. },
                    } => format!("Removing {tmdb} from watchlist"),
                    _ => String::default(),
                },
            ]
        })
    }

    fn update(&mut self, _event_handler: &mut EventHandler) {
        if !self.initialized || self.idle {
            return;
        }

        for ((item, source), result) in self.rx_sync_response.as_ref().unwrap().try_iter() {
            if let Some(result) = result {
                match result {
                    Ok(response) =>
                        if !response.status().is_success() {
                            self.errors.push((
                                (item, source),
                                format!(
                                    "{} {}",
                                    response.status(),
                                    response
                                        .json::<Value>()
                                        .map(|x| x.to_string())
                                        .unwrap_or_default()
                                ),
                            ));
                        } else {
                            self.processing.remove(&(item, source));
                        },
                    Err(error) => self.errors.push(((item, source), format!("{:?}", error))),
                }
            } else {
                self.processing.remove(&(item, source));
            }
        }

        if self.errors.is_empty() {
            self.item = 0;
        }

        if self.processing.is_empty() {
            self.idle = true;
        }
    }

    fn render(
        &self,
        frame: &mut ratatui::Frame,
        image_renderer: &mut RatatuiImage,
        event_handler: &mut EventHandler,
    ) {
        if let Some(((item, source), error)) = self.errors.first() {
            event_handler.clear();
            event_handler.bind_tab((None, None), "Navigate".into(), |app, _| {
                if let Some(Processor::HistorySyncer(history_syncer_processor)) =
                    app.get_processor_mut(ProcessorDiscriminants::HistorySyncer)
                {
                    history_syncer_processor.item = (history_syncer_processor.item == 0) as usize;
                }
            });
            event_handler.bind_horizontal((None, None), "Navigate".into(), None, |app, data| {
                if let Some(Processor::HistorySyncer(history_syncer_processor)) =
                    app.get_processor_mut(ProcessorDiscriminants::HistorySyncer)
                {
                    if let crate::event_handler::Data::Direction(dir, _) = data {
                        history_syncer_processor.item = dir as usize;
                    }
                }
            });

            event_handler.bind_enter((None, Some(0)), "Retry".into(), |app, _| {
                if let Some(Processor::HistorySyncer(history_syncer_processor)) =
                    app.get_processor_mut(ProcessorDiscriminants::HistorySyncer)
                {
                    let ((item, source), _) = history_syncer_processor.errors.remove(0);
                    history_syncer_processor.retry_sync(item, source);
                }
            });
            event_handler.bind_enter((None, Some(1)), "Skip".into(), |app, _| {
                if let Some(Processor::HistorySyncer(history_syncer_processor)) =
                    app.get_processor_mut(ProcessorDiscriminants::HistorySyncer)
                {
                    let ((item, source), _) = history_syncer_processor.errors.remove(0);
                    history_syncer_processor.processing.remove(&(item, source));
                }
            });

            let popup_area = widgets::window(
                frame,
                helpers::centered_area(11, 44, frame.area()),
                " History syncer error ",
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
                    &format!(
                        "{} error while syncing {}: {}",
                        source.as_ref(),
                        item.movie_id(),
                        error
                    ),
                    message_area.width as usize,
                ))
                .centered(),
                message_area,
            );

            let actions_mouse_areas = widgets::actions(
                [
                    Action::new(" Retry ", ActionType::Default, self.item == 0, true),
                    Action::new(" Skip ", ActionType::Critical, self.item == 1, true),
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
                        if let Some(Processor::HistorySyncer(history_syncer_processor)) =
                            app.get_processor_mut(ProcessorDiscriminants::HistorySyncer)
                        {
                            let ((item, source), _) = history_syncer_processor.errors.remove(0);

                            if i == 0 {
                                history_syncer_processor.retry_sync(item, source);
                            } else {
                                history_syncer_processor.processing.remove(&(item, source));
                            }
                        }
                    },
                );
            }
        }
    }
}
