use std::{fmt::Display, str::FromStr};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer};

pub use super::movie::smo::*;
// fn parse_string<'de, D: Deserializer<'de>, T: Default + FromStr>(d: D) -> Result<T, D::Error>
// where
//     <T as FromStr>::Err: std::fmt::Display,
// {
//     Deserialize::deserialize(d).and_then(|value: Option<&str>| {
//         value.map_or(Ok(Default::default()), |value| {
//             value.parse().map_err(serde::de::Error::custom)
//         })
//     })
// }
fn parse_nullable_string<'de, D: Deserializer<'de>, T: FromStr>(d: D) -> Result<Option<T>, D::Error>
where
    <T as FromStr>::Err: std::fmt::Display,
{
    match <Option<&str>>::deserialize(d) {
        Ok(value) => value.map_or(Ok(None), |value| {
            value
                .parse::<T>()
                .map_err(serde::de::Error::custom)
                .map(Option::Some)
        }),
        Err(error) => Err(error),
    }
}

macro_rules! headers {
    ($client_id:expr, $app_name:expr, $app_version:expr $(, access_token: $access_token:expr)? $(, ($extra_header_name:expr, $extra_header_value:expr))*) => {
        {
            let mut headers = HeaderMap::new();
            headers.insert("simkl-api-key", $client_id.parse().unwrap());
            headers.insert(
                USER_AGENT,
                format!("{}/{}", $app_name, $app_version).parse().unwrap(),
            );
            $(
                headers.insert(AUTHORIZATION, format!("Bearer {}", $access_token).parse().unwrap());
            )?
            $(
                headers.insert($extra_header_name, $extra_header_value.parse().unwrap());
            )*

            headers
        }
    };
}

macro_rules! query {
    ($app_name:expr, $app_version:expr $(, $extra_query:expr)*) => {
        [("app-name", $app_name), ("app-version", $app_version) $(, $extra_query)*]
    };
}

#[derive(Deserialize, Debug)]
pub struct ResponseError {
    pub error:   String,
    pub code:    u64,
    pub message: Option<String>,
}
impl std::error::Error for ResponseError {}
impl Display for ResponseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "error {} {}: {}",
            self.code,
            self.error,
            self.message.as_ref().unwrap_or(&"no message".into()),
        )
    }
}

#[derive(Deserialize, Debug)]
pub struct Rating {
    pub rating: f64,
    pub votes:  usize,
}

#[derive(Deserialize, Debug)]
pub struct Ratings {
    pub imdb: Option<Rating>,
    // pub simkl: Rating,
}

#[derive(Deserialize, Debug)]
pub struct IDs {
    #[serde(alias = "simkl_id")]
    pub simkl:      u64,
    // pub slug: String,
    #[serde(default)]
    pub imdb:       Option<String>,
    #[serde(default)]
    pub letterboxd: Option<String>,
    #[serde(default)]
    pub tmdb:       Option<String>,
    #[serde(default)]
    pub traktslug:  Option<String>,
}

#[derive(Deserialize, Debug)]
pub struct Item {
    pub ids:       IDs,
    pub poster:    Option<String>,
    pub title:     String,
    pub year:      Option<u32>,
    pub ratings:   Option<Ratings>,
    #[serde(alias = "type", alias = "endpoint_type")]
    pub item_type: Option<String>,
}

#[derive(Deserialize, Debug)]
pub struct WatchlistBucketItem {
    pub added_to_watchlist_at: DateTime<Utc>,
    pub last_watched_at:       Option<DateTime<Utc>>,
    pub user_rating:           Option<usize>,
    pub status:                String,
    #[serde(alias = "show")]
    pub show_or_movie:         Item,
}

#[derive(Deserialize, Debug, Default)]
pub struct WatchlistBucket {
    pub movies: Option<Vec<WatchlistBucketItem>>,
    pub shows:  Option<Vec<WatchlistBucketItem>>,
}
