use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
#[derive(Deserialize, Serialize)]
pub struct Window {
    pub row: u32,
    pub col: u32,
    #[serde(default)]
    pub full: bool,
    #[serde(flatten)]
    pub find: Find,
}

#[derive(Deserialize, Serialize)]
pub struct Find {
    pub sort: Option<u32>,
    pub down: bool,
    pub search: String,
    pub filters: Vec<Filter>,
    // The column whose values the open filter panel lists.
    pub facet: Option<u32>,
}

#[derive(Deserialize, Serialize)]
pub struct Filter {
    pub col: u32,
    pub name: String,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub text: String,
    pub values: BTreeSet<String>,
    // Some(true) keeps only missing values and Some(false) removes them.
    pub missing: Option<bool>,
}
