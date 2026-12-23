//! Query one borrowed R table. No input survives the call.
mod rows;
use crate::window::{Filter, Window};
use icu_collator::{Collator, options::CollatorOptions};
use icu_locale_core::Locale;
use memchr::memmem::Finder;
use rayon::prelude::*;
use std::collections::HashMap;
use std::io::Write;
use std::iter;

const MISSING: u32 = u32::MAX;
const BINS: f64 = 40.0;
const LISTED: usize = 100;

#[derive(Clone, Copy, PartialEq)]
pub enum Layout {
    Number,
    Date,
    Time,
    Text,
    Factor,
}

#[derive(Default)]
pub struct Facet {
    pub missing: usize,
    pub distinct: usize,
    pub values: Vec<Choice>,
    pub bins: Vec<Bin>,
}

// The position refers to an original R string or factor level, never to Rust storage.
#[repr(C)]
pub struct Choice {
    pub position: u32,
    pub count: u32,
}

// Holds the smallest and largest value found in the bin, so a click selects exactly its rows.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Bin {
    count: usize,
    min: f64,
    max: f64,
}

#[derive(Clone, Copy)]
pub enum Numbers<'a> {
    Real(&'a [f64]),
    Integer(&'a [i32]),
}

impl Numbers<'_> {
    fn len(self) -> usize {
        match self {
            Self::Real(x) => x.len(),
            Self::Integer(x) => x.len(),
        }
    }

    fn at(self, i: usize) -> f64 {
        match self {
            Self::Real(x) => x[i],
            Self::Integer(x) if x[i] == i32::MIN => f64::from_bits(f64::NAN.to_bits() | 1954),
            Self::Integer(x) => f64::from(x[i]),
        }
    }
}

pub enum Codes<'a> {
    Factor(&'a [i32], Option<u32>),
    Dictionary { rows: Vec<u32>, positions: Vec<u32> },
}

impl Codes<'_> {
    fn len(&self) -> usize {
        match self {
            Self::Factor(x, _) => x.len(),
            Self::Dictionary { rows, .. } => rows.len(),
        }
    }

    fn at(&self, row: usize) -> u32 {
        match self {
            Self::Factor(x, _) if x[row] == i32::MIN => MISSING,
            Self::Factor(x, _) => x[row] as u32 - 1,
            Self::Dictionary { rows, .. } => rows[row],
        }
    }

    // An explicit NA level has a real sort rank, but displays as missing.
    fn displayed(&self) -> impl Iterator<Item = u32> {
        let missing = match self {
            Self::Factor(_, Some(level)) => *level,
            _ => MISSING,
        };
        self.iter()
            .map(move |code| if code == missing { MISSING } else { code })
    }

    fn iter(&self) -> impl Iterator<Item = u32> + Clone {
        (0..self.len()).map(|i| self.at(i))
    }
}

pub enum Data<'a> {
    Number {
        values: Numbers<'a>,
        clock: Option<&'a [f64]>,
    },
    Text {
        codes: Codes<'a>,
        labels: Vec<&'a str>,
    },
}

pub struct Column<'a> {
    name: Option<&'a str>,
    layout: Layout,
    pub(super) data: Data<'a>,
}

pub struct View<'a> {
    pub rows: usize,
    pub columns: HashMap<u32, Column<'a>>,
}

impl<'a> View<'a> {
    pub fn query(
        &self,
        window: &Window,
        locale: &str,
        out: &mut [i32],
    ) -> Result<(usize, Option<Facet>), String> {
        let find = &window.find;
        let mut facet = None;
        let filtered = !find.search.is_empty() || !find.filters.is_empty();
        let keep = if filtered || find.facet.is_some() {
            Some(self.filter_rows(window, &mut facet)?)
        } else {
            None
        };
        let keep = keep.as_deref();
        let count = if let Some(col) = find.sort {
            self.column(col)?.order(find.down, locale, keep, out)?
        } else {
            rows::write_order(0..self.rows, keep, out)
        };
        Ok((count, facet))
    }

    fn filter_rows(&self, window: &Window, facet: &mut Option<Facet>) -> Result<Vec<bool>, String> {
        let find = &window.find;
        let mut keep = vec![find.search.is_empty(); self.rows];
        if !find.search.is_empty() {
            let text = find.search.to_lowercase();
            for column in self.columns.values() {
                column.search(&text, &mut keep);
            }
        }
        let (own, others): (Vec<&Filter>, Vec<&Filter>) = find
            .filters
            .iter()
            .partition(|filter| Some(filter.col) == find.facet);
        for filter in others {
            self.column(filter.col)?.filter(filter, &mut keep)?;
        }
        if let Some(col) = find.facet {
            // The panel counts the rows that pass every other filter.
            *facet = Some(
                self.column(col)?
                    .facet(&keep, own.first().copied(), window.full),
            );
            for filter in own {
                self.column(col)?.filter(filter, &mut keep)?;
            }
        }
        Ok(keep)
    }

    fn column(&self, col: u32) -> Result<&Column<'a>, String> {
        self.columns
            .get(&col)
            .ok_or_else(|| format!("Column {} no longer exists.", col + 1))
    }
}

impl<'a> Column<'a> {
    pub fn new(name: Option<&'a str>, layout: Layout, data: Data<'a>) -> Self {
        Self { name, layout, data }
    }

    fn order(
        &self,
        down: bool,
        locale: &str,
        keep: Option<&[bool]>,
        out: &mut [i32],
    ) -> Result<usize, String> {
        match &self.data {
            Data::Number { values, .. } => Ok(rows::numeric_order(
                values.len(),
                |i| values.at(i),
                down,
                keep,
                out,
            )),
            Data::Text { codes, labels } => {
                let ranks = (self.layout != Layout::Factor)
                    .then(|| ranks(labels, locale))
                    .transpose()?;
                let rank = |code: u32| {
                    if code == MISSING {
                        return labels.len();
                    }
                    let value = ranks.as_ref().map_or(code, |r| r[code as usize]) as usize;
                    if down {
                        labels.len() - 1 - value
                    } else {
                        value
                    }
                };
                // Prefix sums put each selected row directly into its final R slot.
                let mut next = vec![0usize; labels.len() + 2];
                let selected = codes
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| keep.is_none_or(|k| k[*i]));
                for (_, code) in selected.clone() {
                    next[rank(code) + 1] += 1;
                }
                for i in 1..next.len() {
                    next[i] += next[i - 1];
                }
                for (i, code) in selected {
                    let place = &mut next[rank(code)];
                    out[*place] = i as i32 + 1;
                    *place += 1;
                }
                Ok(next[labels.len() + 1])
            }
        }
    }

    fn containing(&self, text: &str) -> Vec<bool> {
        let finder = Finder::new(text);
        match &self.data {
            Data::Number { values, clock } => {
                let values = clock.map(Numbers::Real).unwrap_or(*values);
                // Reuse a worker-local formatting buffer, never a second column.
                (0..values.len())
                    .into_par_iter()
                    .map_init(Vec::new, |buffer, row| {
                        buffer.clear();
                        show(values.at(row), self.layout, buffer);
                        finder.find(buffer).is_some()
                    })
                    .collect()
            }
            Data::Text { labels, .. } => labels
                .par_iter()
                .map_init(Vec::new, |buffer, label| {
                    let bytes = label.as_bytes();
                    if bytes.is_ascii() {
                        if !bytes.iter().any(u8::is_ascii_uppercase) {
                            return finder.find(bytes).is_some();
                        }
                        buffer.clear();
                        buffer.extend(bytes.iter().map(u8::to_ascii_lowercase));
                        finder.find(buffer).is_some()
                    } else {
                        finder.find(label.to_lowercase().as_bytes()).is_some()
                    }
                })
                .collect(),
        }
    }

    fn search(&self, text: &str, keep: &mut [bool]) {
        // Numeric display contains only digits, signs, separators, exponents, NaN and Inf.
        if matches!(self.data, Data::Number { .. })
            && text
                .bytes()
                .any(|b| !b.is_ascii_digit() && !b"+-.: einfa".contains(&b))
        {
            return;
        }
        let hits = self.containing(text);
        match &self.data {
            Data::Number { .. } => {
                for (keep, hit) in iter::zip(keep, hits) {
                    *keep |= hit;
                }
            }
            Data::Text { codes, .. } => {
                for (keep, code) in iter::zip(keep, codes.displayed()) {
                    *keep |= code != MISSING && hits[code as usize];
                }
            }
        }
    }

    fn filter(&self, filter: &Filter, keep: &mut [bool]) -> Result<(), String> {
        let range = filter.min.is_some() || filter.max.is_some();
        let choice = !filter.text.is_empty() || !filter.values.is_empty();
        let foreign = match self.data {
            Data::Number { .. } => choice,
            Data::Text { .. } => range,
        };
        if foreign || self.name != Some(filter.name.as_str()) {
            return Err(format!(
                "Column {} changed. Clear its filter to continue.",
                filter.name
            ));
        }
        let missing = filter.missing.unwrap_or(!range && !choice);
        let present = filter.missing != Some(true);
        let hits = (!filter.text.is_empty()).then(|| self.containing(&filter.text.to_lowercase()));
        match &self.data {
            Data::Number { values, clock } => {
                let values = clock.map(Numbers::Real).unwrap_or(*values);
                let min = filter.min.unwrap_or(f64::NEG_INFINITY);
                let max = filter.max.unwrap_or(f64::INFINITY);
                rows::filter(
                    (0..values.len()).map(|i| values.at(i)),
                    keep,
                    min,
                    max,
                    present,
                    missing,
                );
            }
            Data::Text { codes, labels } => {
                let mut hits = hits.unwrap_or_else(|| vec![true; labels.len()]);
                if !present {
                    hits.fill(false);
                } else if !filter.values.is_empty() {
                    hits.par_iter_mut().zip(labels).for_each(|(hit, &span)| {
                        *hit &= filter.values.contains(span);
                    });
                }
                for (keep, code) in iter::zip(keep, codes.displayed()) {
                    *keep &= hits.get(code as usize).copied().unwrap_or(missing);
                }
            }
        }
        Ok(())
    }

    fn facet(&self, keep: &[bool], filter: Option<&Filter>, full: bool) -> Facet {
        let mut facet = Facet::default();
        let hits = filter
            .filter(|filter| !full && !filter.text.is_empty())
            .map(|filter| self.containing(&filter.text.to_lowercase()));
        match &self.data {
            Data::Number { values, clock } => {
                let values = clock.map(Numbers::Real).unwrap_or(*values);
                let kept = || {
                    keep.iter()
                        .enumerate()
                        .filter(|(_, ok)| **ok)
                        .map(|(i, _)| values.at(i))
                };
                facet.missing = kept().filter(|value| value.is_nan()).count();
                facet.bins = bins(|| kept().filter(|v| v.is_finite()));
            }
            Data::Text { codes, labels } => {
                let mut counts = vec![0; labels.len()];
                for (code, _) in iter::zip(codes.displayed(), keep).filter(|(_, keep)| **keep) {
                    match counts.get_mut(code as usize) {
                        Some(count) => *count += 1,
                        None => facet.missing += 1,
                    }
                }
                facet.distinct = counts.iter().filter(|&&count| count > 0).count();
                let picked = filter.map(|filter| &filter.values);
                let picked = picked.filter(|values| !values.is_empty());
                let listable = |i: usize| counts[i] > 0 && hits.as_ref().is_none_or(|hits| hits[i]);
                let mut listed: Vec<(bool, u32, usize)> = (0..labels.len())
                    .into_par_iter()
                    .map(|i| {
                        let hidden =
                            matches!(codes, Codes::Factor(_, Some(level)) if *level as usize == i);
                        let picked = !hidden && picked.is_some_and(|v| v.contains(labels[i]));
                        (picked, counts[i], i)
                    })
                    .filter(|&(picked, _, i)| picked || listable(i))
                    .collect();
                // Picked values first, then the most frequent.
                let first = |a: &(bool, u32, usize), b: &(bool, u32, usize)| {
                    let text = |i: usize| labels[i].as_bytes();
                    (b.0, b.1)
                        .cmp(&(a.0, a.1))
                        .then_with(|| text(a.2).cmp(text(b.2)))
                };
                if !full && listed.len() > LISTED {
                    listed.select_nth_unstable_by(LISTED, first);
                    listed.truncate(LISTED);
                }
                listed.sort_unstable_by(first);
                facet.values = listed
                    .into_iter()
                    .map(|(_, count, i)| Choice {
                        position: match codes {
                            Codes::Factor(..) => i as u32,
                            Codes::Dictionary { positions, .. } => positions[i],
                        },
                        count,
                    })
                    .collect();
            }
        }
        facet
    }
}

// Many texts written in parallel. Each part holds its texts after one another.
struct Texts {
    size: usize,
    parts: Vec<(Vec<u8>, Vec<usize>)>,
}

impl Texts {
    fn new(length: usize, write: impl Fn(usize, &mut Vec<u8>) + Sync) -> Self {
        let size = length.div_ceil(8 * rayon::current_num_threads()).max(1024);
        let parts = (0..length.div_ceil(size))
            .into_par_iter()
            .map(|part| {
                let mut text = Vec::new();
                let ends = (part * size..length.min((part + 1) * size))
                    .map(|i| {
                        write(i, &mut text);
                        text.push(0);
                        text.len()
                    })
                    .collect();
                (text, ends)
            })
            .collect();
        Self { size, parts }
    }

    fn get(&self, i: usize) -> &[u8] {
        let (text, ends) = &self.parts[i / self.size];
        let i = i % self.size;
        &text[if i == 0 { 0 } else { ends[i - 1] }..ends[i]]
    }
}

// R marks NA with this number inside a NaN.
pub(super) fn is_na(value: f64) -> bool {
    value.is_nan() && value.to_bits() as u32 == 1954
}

// Writes a value as session.R shows it, but in lowercase. NA stays empty.
fn show(value: f64, layout: Layout, text: &mut Vec<u8>) {
    if value.is_nan() {
        if !is_na(value) {
            text.extend(b"nan");
        }
    } else if value.is_infinite() {
        text.extend(if value > 0.0 { "inf" } else { "-inf" }.as_bytes());
    } else if layout == Layout::Number {
        digits(value, text);
    } else {
        let day = if layout == Layout::Date { 1.0 } else { 86400.0 };
        let (year, month, date) = civil((value / day).floor() as i64);
        let _ = write!(text, "{year:04}-{month:02}-{date:02}");
        if layout == Layout::Time {
            let time = value.rem_euclid(day) as u32;
            let (hour, minute, second) = (time / 3600, time / 60 % 60, time % 60);
            let _ = write!(text, " {hour:02}:{minute:02}:{second:02}");
        }
    }
}

// The %.15g of C: 15 significant digits without trailing zeros.
fn digits(value: f64, text: &mut Vec<u8>) {
    let mut buffer = [0; 32];
    let mut rest = &mut buffer[..];
    let _ = write!(rest, "{:.14e}", value.abs());
    let length = 32 - rest.len();
    let split = buffer.iter().position(|&b| b == b'e').unwrap_or(length);
    let exponent = std::str::from_utf8(&buffer[split + 1..length]).unwrap_or_default();
    let exponent: i32 = exponent.parse().unwrap_or(0);
    buffer[1] = buffer[0]; // The first digit replaces the point after it.
    let last = buffer[1..split].iter().rposition(|&b| b != b'0');
    let digits = &buffer[1..last.unwrap_or(0) + 2];
    if value.is_sign_negative() {
        text.push(b'-');
    }
    if !(-4..15).contains(&exponent) {
        text.push(digits[0]);
        if digits.len() > 1 {
            text.push(b'.');
            text.extend(&digits[1..]);
        }
        let sign = if exponent < 0 { '-' } else { '+' };
        let _ = write!(text, "e{sign}{:02}", exponent.abs());
    } else if exponent < 0 {
        text.extend(b"0.");
        text.extend(iter::repeat_n(b'0', (-exponent - 1) as usize));
        text.extend(digits);
    } else {
        let whole = exponent as usize + 1;
        text.extend(&digits[..whole.min(digits.len())]);
        if digits.len() > whole {
            text.push(b'.');
            text.extend(&digits[whole..]);
        } else {
            text.extend(iter::repeat_n(b'0', whole - digits.len()));
        }
    }
}

// Year, month and date of a day counted from 1970-01-01 in the Gregorian calendar.
// The year starts in March here, so a leap day is its last day.
fn civil(day: i64) -> (i64, i64, i64) {
    let day = day + 719_468;
    let era = day.div_euclid(146_097);
    let day = day.rem_euclid(146_097);
    let year = (day - day / 1460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let month = (5 * day + 2) / 153;
    let date = day - (153 * month + 2) / 5 + 1;
    let january = i64::from(month >= 10);
    (year + era * 400 + january, month + 3 - 12 * january, date)
}

// Equal widths. Whole numbers get whole widths, so no bin covers more of them than another.
fn bins<I: Iterator<Item = f64>>(values: impl Fn() -> I) -> Vec<Bin> {
    let (min, max, whole) = values().fold(
        (f64::INFINITY, f64::NEG_INFINITY, true),
        |(min, max, whole), v| (min.min(v), max.max(v), whole && v.fract() == 0.0),
    );
    if min > max {
        return Vec::new();
    }
    let width = if whole {
        ((max - min + 1.0) / BINS).ceil()
    } else {
        (max - min) / BINS
    };
    let empty = Bin {
        count: 0,
        min: f64::INFINITY,
        max: f64::NEG_INFINITY,
    };
    let mut bins = vec![empty; BINS as usize];
    for value in values() {
        let bin = &mut bins[(((value - min) / width) as usize).min(BINS as usize - 1)];
        bin.count += 1;
        bin.min = bin.min.min(value);
        bin.max = bin.max.max(value);
    }
    let last = bins.iter().rposition(|bin| bin.count > 0);
    bins.truncate(last.map_or(0, |last| last + 1));
    // Empty spans have no endpoints. JSON would serialize the infinities as null.
    for bin in bins.iter_mut().filter(|bin| bin.count == 0) {
        bin.min = 0.0;
        bin.max = 0.0;
    }
    bins
}

// The position of each text in the order of R's language. Texts that order alike share it.
fn ranks(labels: &[&str], locale: &str) -> Result<Vec<u32>, String> {
    let text = |i: usize| labels[i].as_bytes();
    let keys = if locale.is_empty() {
        None
    } else {
        // Danish puts capitals first by default. R does not.
        let locale: Locale = format!("{locale}-u-kf-false")
            .parse()
            .unwrap_or(Locale::UNKNOWN);
        let collator = Collator::try_new((&locale).into(), CollatorOptions::default())
            .map_err(|error| error.to_string())?;
        Some(Texts::new(labels.len(), |i, key| {
            let Ok(()) = collator.write_sort_key_utf8_to(text(i), key);
        }))
    };
    let key = |i: u32| match &keys {
        Some(keys) => keys.get(i as usize),
        None => text(i as usize),
    };
    // Keeping the start of each key beside its text avoids most of the memory reads.
    let mut order: Vec<(u128, u32)> = (0..labels.len() as u32)
        .into_par_iter()
        .map(|i| {
            let mut start = [0; 16];
            for (to, from) in iter::zip(&mut start, key(i)) {
                *to = *from;
            }
            (u128::from_be_bytes(start), i)
        })
        .collect();
    order.par_sort_unstable_by(|a, b| a.0.cmp(&b.0).then_with(|| key(a.1).cmp(key(b.1))));
    let mut ranks = vec![0; order.len()];
    let groups = order.chunk_by(|a, b| a.0 == b.0 && key(a.1) == key(b.1));
    for (rank, group) in groups.enumerate() {
        for &(_, text) in group {
            ranks[text as usize] = rank as u32;
        }
    }
    Ok(ranks)
}
