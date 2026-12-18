use std::{cmp::Ordering, hash::Hash, io::stdout};

use chrono::{DateTime, NaiveDate, TimeDelta, Utc};
use indexmap::IndexMap;
use itertools::Itertools;
use ratatui::{
    Terminal,
    backend::CrosstermBackend,
    crossterm::{
        self, ExecutableCommand,
        event::{
            DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
        },
        execute,
        terminal::{EnterAlternateScreen, LeaveAlternateScreen},
    },
};
use rustc_hash::FxBuildHasher;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use strum::{
    AsRefStr, EnumCount, EnumDiscriminants, EnumIter, FromRepr, IntoEnumIterator, IntoStaticStr,
};

use crate::sources::{
    omdb::MovieDetails as OMDBMovieDetails,
    punch_play::{
        self,
        smo::{HistoryItem as PunchPlayHistoryItem, MovieDetails as PunchPlayMovieDetails},
    },
    simkl::movie::smo::MovieDetails as SimklMovieDetails,
    tmdb::{
        self,
        smo::{MovieDetails as TMDBMovieDetails, Person as TMDBPerson},
    },
    trakt::{self, smo::MovieDetails as TraktMovieDetails},
};

pub type Term = Terminal<TermBackend>;
type TermBackend = CrosstermBackend<std::io::Stdout>;
pub type FxIndexMap<K, V> = IndexMap<K, V, FxBuildHasher>;
pub type BoxedFn<T, R> = Box<dyn Fn(&T) -> R>;
pub type BoxedMutFn<T, R> = Box<dyn Fn(&mut T) -> R>;

pub fn initialize_terminal() -> anyhow::Result<Term> {
    set_panic_hook();

    crossterm::terminal::enable_raw_mode()?;

    let mut backend = TermBackend::new(stdout());
    backend.execute(crossterm::cursor::Hide)?;
    backend.execute(EnterAlternateScreen)?;
    backend.execute(EnableBracketedPaste)?;
    backend.execute(EnableMouseCapture)?;

    Ok(Terminal::new(backend)?)
}

pub fn try_restore_terminal() -> anyhow::Result<()> {
    execute!(stdout(), DisableMouseCapture)?;
    execute!(stdout(), DisableBracketedPaste)?;
    execute!(stdout(), LeaveAlternateScreen)?;
    execute!(stdout(), crossterm::cursor::Show)?;
    crossterm::terminal::disable_raw_mode()?;

    Ok(())
}

fn set_panic_hook() {
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Err(err) = try_restore_terminal() {
            eprintln!("Failed to restore terminal: {err}");
        }

        hook(info);
    }));
}

pub struct MovieDetailsResponse {
    pub tmdb: Option<TMDBMovieDetails>,
    pub trakt: Option<TraktMovieDetails>,
    pub simkl: Option<SimklMovieDetails>,
    pub punch_play: Option<PunchPlayMovieDetails>,
    pub omdb: Option<OMDBMovieDetails>,
}

#[allow(clippy::upper_case_acronyms)]
#[derive(Serialize, Deserialize, PartialEq, Clone, Copy, Hash, Eq, Default, Debug)]
pub enum ListID {
    All,
    #[default]
    Watched,
    Watchlist,
    TMDB(u64),
    Trakt(u64),
    Local(u64),
    PunchPlay(u64),
    Collection(u64),
}

fn indexmap_deserializer<'de, D>(d: D) -> Result<FxIndexMap<u64, ListItem>, D::Error>
where
    D: Deserializer<'de>,
{
    Deserialize::deserialize(d)
        .map(|value: Vec<ListItem>| value.into_iter().map(|x| (x.id, x)).collect())
}
fn indexmap_serializer<S, K, V: Serialize>(
    values: &IndexMap<K, V, FxBuildHasher>,
    s: S,
) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    values.values().collect_vec().serialize(s)
}
#[derive(Serialize, Deserialize, Clone, Copy, Debug)]
pub struct ListItem {
    pub id: u64,
    pub added_at: DateTime<Utc>,
}
#[derive(Serialize, Deserialize, Default, Debug, Clone)]
pub struct List {
    pub id: ListID,
    pub temp: Option<bool>,
    pub name: String,
    #[serde(
        deserialize_with = "indexmap_deserializer",
        serialize_with = "indexmap_serializer"
    )]
    pub items: FxIndexMap<u64, ListItem>,
    pub readonly: bool,
}
impl List {
    pub fn from_tmdb(value: tmdb::list::smo::ListDetails, readonly: bool) -> Self {
        Self {
            id: ListID::TMDB(value.id),
            name: value.name,
            items: value
                .items
                .iter()
                .filter_map(|x| {
                    (x.media_type.as_ref().unwrap() == "movie").then_some((
                        x.id,
                        ListItem {
                            id: x.id,
                            added_at: DateTime::<Utc>::MIN_UTC,
                        },
                    ))
                })
                .collect(),
            readonly,

            ..Default::default()
        }
    }

    pub fn from_trakt(value: trakt::list::smo::ListDetails, readonly: bool) -> Self {
        Self {
            id: ListID::Trakt(value.ids.trakt),
            name: value.name,
            items: value
                .items
                .iter()
                .filter_map(|x| {
                    x.movie.ids.tmdb.map(|tmdb_id| {
                        (
                            tmdb_id,
                            ListItem {
                                id: tmdb_id,
                                added_at: x.added_at,
                            },
                        )
                    })
                })
                .collect(),
            readonly,

            ..Default::default()
        }
    }

    pub fn from_punch_play(value: punch_play::list::smo::ListDetails, readonly: bool) -> Self {
        Self {
            id: ListID::PunchPlay(value.id),
            name: value.name,
            items: value
                .items
                .iter()
                .filter_map(|x| {
                    (x.item_type == "movie").then_some((
                        x.tmdb_id,
                        ListItem {
                            id: x.tmdb_id,
                            added_at: x.added_at.unwrap_or(DateTime::<Utc>::MIN_UTC),
                        },
                    ))
                })
                .collect(),
            readonly,

            ..Default::default()
        }
    }

    pub fn from_collection(value: tmdb::collection::smo::CollectionDetails) -> Self {
        Self {
            id: ListID::PunchPlay(value.id),
            name: value.name,
            items: value
                .parts
                .iter()
                .map(|x| {
                    (
                        x.id,
                        ListItem {
                            id: x.id,
                            added_at: x
                                .release_date
                                .unwrap_or(NaiveDate::MIN)
                                .and_time(Default::default())
                                .and_utc(),
                        },
                    )
                })
                .collect(),
            readonly: true,

            ..Default::default()
        }
    }
}

#[derive(
    Default,
    Clone,
    Debug,
    Copy,
    FromRepr,
    PartialEq,
    Eq,
    EnumCount,
    AsRefStr,
    EnumIter,
    EnumDiscriminants,
)]
#[strum_discriminants(vis(), repr(usize))]
#[strum(serialize_all = "title_case")]
pub enum Sort {
    #[default]
    MostRecent,
    ListOrder,
    ReleaseDate,
    UserRating,
    Rating(RatingSource),
    FirstWatched,
    Name,
    Relevance,
}
impl From<Sort> for usize {
    fn from(value: Sort) -> Self {
        SortDiscriminants::from(value) as usize
    }
}

#[allow(clippy::upper_case_acronyms)]
#[repr(usize)]
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, EnumIter, AsRefStr, FromRepr)]
pub enum RatingSource {
    #[default]
    IMDB,
    Letterboxd,
    Trakt,
    TMDB,
    Popcorn,
    Tomatoes,
}

#[derive(Serialize, Clone, Copy, Deserialize, Debug, Default)]
pub struct ExternalRatings {
    pub imdb: (f64, u64),
    pub letterboxd: (f64, u64),
    pub trakt: (u64, u64),
    pub tmdb: (f64, u64),
    pub popcorn: (u64, u64),
    pub tomatoes: (u64, u64),
}

#[derive(Clone, EnumDiscriminants, Debug)]
#[strum_discriminants(repr(usize))]
#[strum_discriminants(derive(EnumIter, IntoStaticStr, EnumCount))]
pub enum FilterCriterion {
    Title(String, bool /*filter*/),
    Director(u64, bool /*inverted*/),
    Actors(Vec<u64>, bool /*contains all*/, bool /*inverted*/),
    Genres(
        Vec<String>,
        bool, /*contains all*/
        bool, /*inverted*/
    ),
    Released(
        u64,  /*lower bound*/
        u64,  /*upper bound*/
        bool, /*inverted*/
    ),
    FirstWatched(
        u64,  /*lower bound*/
        u64,  /*upper bound*/
        bool, /*inverted*/
    ),
    LastWatched(
        u64,  /*lower bound*/
        u64,  /*upper bound*/
        bool, /*inverted*/
    ),
    UserRating(f64, Ordering, bool /*inverted*/),
    Rating(f64, Ordering, bool /*inverted*/),
    Language(String, bool /*inverted*/),
    Country(String, bool /*inverted*/),
    Certification(Vec<String>, bool /*inverted*/),
}

#[macro_export]
macro_rules! pop_criterion(
    ($criteria:expr, $p:pat, $d:expr) => (
        {
            let position = $criteria.iter().position(|x| matches!(x, $p));
            if let Some(index) = position {
                $criteria.swap_remove(index)
            } else {
                $d
            }
        }
    );
    ($criteria:expr, $p:pat) => (
        {
            let position = $criteria.iter().position(|x| matches!(x, $p));
            if let Some(index) = position {
                Some($criteria.swap_remove(index))
            } else {
                None
            }
        }
    );
);

#[derive(Serialize, Clone, Deserialize, Debug)]
pub struct HistoryEntry {
    #[serde(alias = "watched_at")]
    pub date: DateTime<Utc>,
    pub rating: f64,
    pub note: Option<String>,
}
#[derive(Serialize, Clone, Deserialize, Debug, Default)]
pub struct Entry {
    pub movie_id: u64,
    pub history: Vec<HistoryEntry>,
}
impl From<PunchPlayHistoryItem> for Entry {
    fn from(value: PunchPlayHistoryItem) -> Self {
        Entry {
            movie_id: value.tmdb_id,
            history: vec![HistoryEntry {
                date: value.watched_at,
                rating: value.rating.unwrap() as f64,
                note: None,
            }],
        }
    }
}
impl std::ops::Add for Entry {
    type Output = Entry;

    fn add(mut self, rhs: Self) -> Self::Output {
        for history_entry in rhs.history {
            self.history.push(history_entry);
        }
        self.history
            .sort_by(|a, b| a.date.partial_cmp(&b.date).unwrap());

        self.dedup_history();

        self
    }
}
impl Entry {
    pub fn get_user_rating(&self) -> f64 {
        self.history.last().map(|x| x.rating).unwrap_or(0.0)
    }

    pub fn get_latest_play(&self) -> DateTime<Utc> {
        self.history.last().map(|x| x.date).unwrap_or_default()
    }

    pub fn get_first_play(&self) -> DateTime<Utc> {
        self.history.first().map(|x| x.date).unwrap_or_default()
    }

    pub fn add_play(&mut self, date: DateTime<Utc>, rating: f64, note: Option<String>) {
        self.history.push(HistoryEntry { date, rating, note });
        self.history
            .sort_by(|a, b| a.date.partial_cmp(&b.date).unwrap());
    }

    pub fn dedup_history(&mut self) {
        if self.history.len() > 1 {
            let mut new_history = vec![];
            let mut i = 0;
            loop {
                if i >= self.history.len() - 1 {
                    if i == self.history.len() - 1 {
                        new_history.push(self.history.remove(i));
                    }

                    break;
                }

                let a = &self.history[i];
                let b = &self.history[i + 1];
                if b.date - a.date <= TimeDelta::days(1) {
                    new_history.push(HistoryEntry {
                        date: a.date,
                        rating: a.rating.max(b.rating),
                        note: None,
                    });
                    i += 1;
                } else {
                    new_history.push(HistoryEntry {
                        date: a.date,
                        rating: a.rating,
                        note: None,
                    });
                }

                i += 1;
            }

            // if new_history[0].date == DateTime::<Local>::default() {
            //     let x = if new_history.len() > 2 {if new_history.last().unwrap().date >= NaiveDate::from_ymd_opt(2025, 12, 1).unwrap().and_time(Default::default()).and_local_timezone(Local).latest().unwrap() {new_history.len() - 2} else {new_history.len() - 1}} else {1} - 1;
            //     let a = new_history.remove(0);
            //     let b = new_history.remove(x);

            //     new_history.insert(x, HistoryEntry { date: b.date, rating: a.rating.max(b.rating), note: None });
            // }

            self.history = new_history;
        }
    }

    // pub fn replace_history(&mut self, new_history: Vec<HistoryEntry>) {
    //     self.history = new_history;
    // }
}

#[derive(Serialize, Clone, Deserialize, Debug)]
pub struct Role {
    pub id: u64,
    pub job_or_character: String,
}
#[derive(Serialize, Clone, Deserialize, Debug)]
pub struct Person {
    pub id: u64,
    pub gender: usize,
    pub name: String,
}
impl From<&TMDBPerson> for Person {
    fn from(value: &TMDBPerson) -> Self {
        Self {
            id: value.id,
            gender: value.gender,
            name: value.name.clone(),
        }
    }
}
#[derive(Serialize, Clone, Deserialize, Debug)]
pub struct Collection {
    pub id: u64,
    pub name: String,
    pub parts: Vec<u64>,
}
#[derive(Serialize, Clone, Deserialize, Debug, Default)]
pub struct Credits {
    pub cast: Vec<Role>,
    pub crew: Vec<Role>,
}
#[derive(Serialize, Clone, Deserialize, Debug, Default, PartialEq, Eq)]
pub struct IDs {
    pub imdb: Option<String>,
    pub simkl: Option<u64>,
    pub trakt: Option<u64>,
    pub slug: Option<String>,
}
#[derive(Serialize, Clone, Copy, Deserialize, Debug, Default, PartialEq, Eq)]
pub struct TinyIDs {
    pub tmdb: u64,
    pub simkl: Option<u64>,
    pub trakt: Option<u64>,
}
impl From<&Movie> for TinyIDs {
    fn from(value: &Movie) -> Self {
        TinyIDs {
            tmdb: value.id,
            simkl: value.external_ids.simkl,
            trakt: value.external_ids.trakt,
        }
    }
}

#[derive(Serialize, Clone, Deserialize, Debug, Default)]
pub struct Movie {
    pub id: u64,
    pub external_ids: IDs,
    pub title: String,
    pub original_title: String,
    pub release_date: Option<NaiveDate>,
    pub language: String,
    pub external_ratings: ExternalRatings,
    pub genres: Vec<String>,
    pub tmdb_collection: Option<u64>,
    pub overview: String,
    pub runtime: u64,
    pub released: bool,
    pub tagline: String,
    pub certification: String,
    pub origin_country: String,
    pub credits: Credits,
    pub recommendations: Vec<u64>,

    pub override_poster: Option<String>,
    pub override_backdrop: Option<String>,
}
impl From<TMDBMovieDetails> for Movie {
    fn from(tmdb_details: TMDBMovieDetails) -> Self {
        // info!("{tmdb_details:#?}");

        let released = tmdb_details.status == "Released";
        let external_ratings = if released {
            ExternalRatings {
                tmdb: (tmdb_details.vote_average, tmdb_details.vote_count),

                ..Default::default()
            }
        } else {
            Default::default()
        };
        Self {
            id: tmdb_details.id,
            external_ids: Default::default(),
            title: tmdb_details.title.clone(),
            original_title: tmdb_details.original_title.clone(),
            external_ratings,
            release_date: tmdb_details.release_date,
            language: tmdb_details.original_language.clone(),
            genres: tmdb_details
                .genres
                .iter()
                .map(|x| x.name.to_string())
                .collect(),
            overview: tmdb_details.overview.clone(),
            tmdb_collection: tmdb_details.belongs_to_collection.clone().map(|x| x.id),
            runtime: tmdb_details.runtime,
            released: tmdb_details.status == "Released",
            tagline: tmdb_details.tagline.clone(),
            certification: tmdb_details
                .certificate
                .clone()
                .unwrap_or(if tmdb_details.adult { "N" } else { "NR" }.into()),
            origin_country: tmdb_details
                .origin_country
                .clone()
                .map(|x| x.first().unwrap_or(&"Unknown".into()).clone())
                .unwrap_or("Unknown".into()),
            credits: Credits {
                cast: tmdb_details
                    .credits
                    .as_ref()
                    .map(|credits| {
                        credits
                            .cast
                            .iter()
                            .take(14)
                            .map(|x| Role {
                                id: x.id,
                                job_or_character: x.character.clone().unwrap_or("Unknown".into()),
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
                crew: tmdb_details
                    .credits
                    .as_ref()
                    .map(|credits| {
                        credits
                            .crew
                            .iter()
                            .filter(|x| {
                                x.job.is_some()
                                    && ["Director", "Original Music Composer"]
                                        .contains(&x.job.as_ref().unwrap().as_str())
                            })
                            .map(|x| Role {
                                id: x.id,
                                job_or_character: x.job.clone().unwrap(),
                            })
                            .sorted_by_key(|x| {
                                ["Director", "Original Music Composer"]
                                    .iter()
                                    .position(|y| y == &x.job_or_character.as_str())
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
            },
            recommendations: tmdb_details.recommendations.clone().unwrap_or_default(),

            override_backdrop: None,
            override_poster: None,
        }
    }
}

impl Movie {
    pub fn add_trakt_details(&mut self, trakt_details: TraktMovieDetails) {
        // info!("{trakt_details:#?}");
        self.external_ids.trakt = Some(trakt_details.ids.trakt);
        self.external_ids.slug = Some(trakt_details.ids.slug);
        if self.external_ids.imdb.is_none() && trakt_details.ids.imdb.is_some() {
            self.external_ids.imdb = trakt_details.ids.imdb;
        }
        self.external_ratings.trakt = (
            trakt_details.rating.unwrap_or(0.0) as u64,
            trakt_details.votes.unwrap_or(0),
        );

        if self.certification.is_empty() {
            if let Some(x) = trakt_details.certification {
                self.certification = x;
            }
        }
    }

    pub fn add_simkl_details(&mut self, simkl_details: SimklMovieDetails) {
        // info!("{simkl_details:#?}");
        self.external_ids.simkl = Some(simkl_details.ids.simkl);
        if self.external_ids.imdb.is_none() && simkl_details.ids.imdb.is_some() {
            self.external_ids.imdb = simkl_details.ids.imdb;
        }
    }

    pub fn add_punch_play_details(&mut self, punch_play_details: PunchPlayMovieDetails) {
        // info!("{punch_play_details:#?}");

        if self.released {
            if let Some(external_ratings) = punch_play_details.external_ratings {
                for external_rating in external_ratings.ratings {
                    if let Some(source) = external_rating.source.as_ref() {
                        if source == "imdb" {
                            self.external_ratings.imdb = (
                                external_rating.value.unwrap_or(0.0),
                                external_rating.votes.unwrap_or(0),
                            );
                        } else if source == "letterboxd" {
                            self.external_ratings.letterboxd = (
                                external_rating.value.unwrap_or(0.0),
                                external_rating.votes.unwrap_or(0),
                            );
                        } else if source == "trakt" {
                            self.external_ratings.trakt = (
                                external_rating.value.unwrap_or(0.0) as u64,
                                external_rating.votes.unwrap_or(0),
                            );
                        } else if source == "popcorn" {
                            self.external_ratings.popcorn = (
                                external_rating.value.unwrap_or(0.0) as u64,
                                external_rating.votes.unwrap_or(0),
                            );
                        } else if source == "tomatoes" {
                            self.external_ratings.tomatoes = (
                                external_rating.value.unwrap_or(0.0) as u64,
                                external_rating.votes.unwrap_or(0),
                            );
                        }
                    }
                }
            }
        }

        if self.certification.is_empty() {
            if let Some(x) = punch_play_details.title.age_rating {
                self.certification = x;
            }
        }
        if self.recommendations.is_empty() {
            if let Some(x) = punch_play_details.title.recommendations {
                self.recommendations = x.into_iter().map(|x| x.tmdb_id).collect();
            }
        }
    }

    pub fn add_omdb_details(&mut self, omdb_details: OMDBMovieDetails) {
        // info!("{omdb_details:#?}");

        let rating = omdb_details.imdb_rating.parse::<f64>();
        let votes = omdb_details.imdb_votes.replace(',', "").parse::<u64>();
        if let (Ok(rating), Ok(votes)) = (rating, votes) {
            if votes > self.external_ratings.imdb.1 {
                self.external_ratings.imdb = (rating, votes);
            }
        }
    }

    pub fn get_external_rating(&self, source: RatingSource) -> Option<f64> {
        match source {
            RatingSource::IMDB => {
                (self.external_ratings.imdb.1 > 0).then_some(self.external_ratings.imdb.0)
            }
            RatingSource::Letterboxd => (self.external_ratings.letterboxd.1 > 0)
                .then_some(self.external_ratings.letterboxd.0),
            RatingSource::Trakt => {
                (self.external_ratings.trakt.1 > 0).then_some(self.external_ratings.trakt.0 as f64)
            }
            RatingSource::TMDB => {
                (self.external_ratings.tmdb.1 > 0).then_some(self.external_ratings.tmdb.0)
            }
            RatingSource::Popcorn => (self.external_ratings.popcorn.1 > 0)
                .then_some(self.external_ratings.popcorn.0 as f64),
            RatingSource::Tomatoes => (self.external_ratings.tomatoes.1 > 0)
                .then_some(self.external_ratings.tomatoes.0 as f64),
        }
    }

    pub fn get_first_external_rating(&self) -> f64 {
        for source in RatingSource::iter() {
            let Some(rating) = self.get_external_rating(source) else {
                continue;
            };

            return rating;
        }

        f64::NAN
    }

    pub fn cmp_rating(&self, other: &Self, rating: RatingSource) -> Ordering {
        macro_rules! cmp_rating {
            ($field:ident) => {
                if self.external_ratings.$field.0 != other.external_ratings.$field.0 {
                    return self
                        .external_ratings
                        .$field
                        .0
                        .partial_cmp(&other.external_ratings.$field.0)
                        .unwrap_or(Ordering::Equal);
                } else {
                    return self
                        .external_ratings
                        .$field
                        .1
                        .partial_cmp(&other.external_ratings.$field.1)
                        .unwrap_or(Ordering::Equal);
                }
            };
        }

        match rating {
            RatingSource::IMDB => cmp_rating!(imdb),
            RatingSource::Letterboxd => cmp_rating!(letterboxd),
            RatingSource::Trakt => cmp_rating!(trakt),
            RatingSource::TMDB => cmp_rating!(tmdb),
            RatingSource::Popcorn => cmp_rating!(popcorn),
            RatingSource::Tomatoes => cmp_rating!(tomatoes),
        }
    }
}

impl std::cmp::PartialEq<Movie> for Movie {
    fn eq(&self, other: &Movie) -> bool {
        self.id == other.id
    }
}

#[allow(clippy::upper_case_acronyms)]
#[derive(Debug, Clone, Copy, EnumIter, AsRefStr, PartialEq, Eq, Hash)]
pub enum SyncSource {
    TMDB,
    Trakt,
    Simkl,
    PunchPlay,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SyncItem {
    AddToWatched {
        movie_ids: TinyIDs,
        date: DateTime<Utc>,
        rating: f64,
    },
    AddToList {
        movie_ids: TinyIDs,
        date: DateTime<Utc>,
        list: ListID,
    },
    AddPlay {
        movie_ids: TinyIDs,
        date: DateTime<Utc>,
        rating: f64,
    },
    EditPlay {
        movie_ids: TinyIDs,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        rating: f64,
    },
    RemovePlay {
        movie_ids: TinyIDs,
        date: DateTime<Utc>,
        prev_play_if_latest: Option<(DateTime<Utc>, f64)>,
    },
    RemoveFromWatched {
        movie_ids: TinyIDs,
    },
    RemoveFromList {
        movie_ids: TinyIDs,
        list: ListID,
    },
}

impl Eq for SyncItem {}
impl Hash for SyncItem {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        match self {
            SyncItem::AddToWatched {
                movie_ids, date, ..
            } => (movie_ids.tmdb, date).hash(state),
            SyncItem::AddToList {
                list,
                date,
                movie_ids,
            } => (movie_ids.tmdb, list, date).hash(state),
            SyncItem::AddPlay {
                movie_ids, date, ..
            } => (movie_ids.tmdb, date).hash(state),
            SyncItem::EditPlay {
                movie_ids,
                from,
                to,
                ..
            } => (movie_ids.tmdb, from, to).hash(state),
            SyncItem::RemovePlay {
                movie_ids, date, ..
            } => (movie_ids.tmdb, date).hash(state),
            SyncItem::RemoveFromWatched { movie_ids } => movie_ids.tmdb.hash(state),
            SyncItem::RemoveFromList { list, movie_ids } => (movie_ids.tmdb, list).hash(state),
        }
    }
}

impl SyncItem {
    pub fn movie_id(&self) -> u64 {
        match self {
            SyncItem::AddToWatched { movie_ids, .. } => movie_ids.tmdb,
            SyncItem::AddToList { movie_ids, .. } => movie_ids.tmdb,
            SyncItem::AddPlay { movie_ids, .. } => movie_ids.tmdb,
            SyncItem::EditPlay { movie_ids, .. } => movie_ids.tmdb,
            SyncItem::RemovePlay { movie_ids, .. } => movie_ids.tmdb,
            SyncItem::RemoveFromWatched { movie_ids } => movie_ids.tmdb,
            SyncItem::RemoveFromList { list: _, movie_ids } => movie_ids.tmdb,
        }
    }
}
