use chrono::NaiveDate;
use serde::Deserialize;

use super::super::smo::{IDs, Item, Ratings};

#[derive(Deserialize, Debug)]
pub struct MovieDetails {
    pub budget:                Option<u32>,
    pub certification:         Option<String>,
    pub country:               Option<String>,
    pub director:              Option<String>,
    pub fanart:                Option<String>,
    pub poster:                Option<String>,
    pub genres:                Option<Vec<String>>,
    pub ids:                   IDs,
    pub language:              Option<String>,
    pub overview:              Option<String>,
    pub ratings:               Option<Ratings>,
    pub runtime:               Option<u32>,
    pub released:              Option<NaiveDate>,
    pub revenue:               Option<u32>,
    pub title:                 String,
    pub year:                  Option<u32>,
    pub users_recommendations: Option<Vec<Item>>,
}
