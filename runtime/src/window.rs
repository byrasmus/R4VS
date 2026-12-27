use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ExportFormat {
    Csv,
    Xlsx,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Export {
    pub path: String,
    pub format: ExportFormat,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CopyTarget {
    pub row: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub col: Option<u32>,
}

#[derive(Deserialize, Serialize)]
pub struct Window {
    pub row: u32,
    pub col: u32,
    #[serde(default)]
    pub full: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub export: Option<Export>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy: Option<CopyTarget>,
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
    // The columns whose headers show the rows every filter keeps. Asks for no order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub summaries: Vec<u32>,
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
    // Keeps the rows the rest of this filter would remove.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub exclude: bool,
}
