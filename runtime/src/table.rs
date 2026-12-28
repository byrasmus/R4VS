//! Query one borrowed R table. No input survives the call.
#[path = "table_rows.rs"]
mod rows;
use crate::collation;
use crate::window::{Filter, Window};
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
    /// Every row counted here, also those no bar or listed value shows.
    pub rows: usize,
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
    Logical(&'a [i32]),
    Dictionary { rows: Vec<u32>, positions: Vec<u32> },
}

impl Codes<'_> {
    fn len(&self) -> usize {
        match self {
            Self::Factor(x, _) | Self::Logical(x) => x.len(),
            Self::Dictionary { rows, .. } => rows.len(),
        }
    }

    fn at(&self, row: usize) -> u32 {
        match self {
            Self::Factor(x, _) | Self::Logical(x) if x[row] == i32::MIN => MISSING,
            Self::Logical(x) => x[row] as u32,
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
    ) -> Result<(usize, Vec<Facet>), String> {
        let find = &window.find;
        let mut facets = Vec::new();
        let filtered = !find.search.is_empty() || !find.filters.is_empty();
        let keep = if filtered || find.facet.is_some() || !find.summaries.is_empty() {
            Some(self.filter_rows(window, &mut facets)?)
        } else {
            None
        };
        let keep = keep.as_deref();
        if let Some(keep) = keep.filter(|_| !find.summaries.is_empty()) {
            let headers: Result<Vec<_>, String> = find
                .summaries
                .par_iter()
                .map(|&col| Ok(self.column(col)?.facet(keep, None, window.full)))
                .collect();
            facets.extend(headers?);
            return Ok((keep.iter().filter(|&&keep| keep).count(), facets));
        }
        let count = if let Some(col) = find.sort {
            self.column(col)?.order(find.down, locale, keep, out)?
        } else {
            rows::write_order(0..self.rows, keep, out)
        };
        Ok((count, facets))
    }

    fn filter_rows(&self, window: &Window, facets: &mut Vec<Facet>) -> Result<Vec<bool>, String> {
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
            facets.push(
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
        if filter.exclude {
            let mut matching = vec![true; keep.len()];
            self.matches(filter, &mut matching);
            for (keep, hit) in iter::zip(keep, matching) {
                *keep &= !hit;
            }
        } else {
            self.matches(filter, keep);
        }
        Ok(())
    }

    fn matches(&self, filter: &Filter, keep: &mut [bool]) {
        let range = filter.min.is_some() || filter.max.is_some();
        let choice = !filter.text.is_empty() || !filter.values.is_empty();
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
    }

    fn facet(&self, keep: &[bool], filter: Option<&Filter>, full: bool) -> Facet {
        let mut facet = Facet {
            rows: keep.iter().filter(|&&keep| keep).count(),
            ..Facet::default()
        };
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
                            Codes::Factor(..) | Codes::Logical(_) => i as u32,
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
pub(crate) struct Texts {
    size: usize,
    parts: Vec<(Vec<u8>, Vec<usize>)>,
}

impl Texts {
    pub fn new(length: usize, write: impl Fn(usize, &mut Vec<u8>) + Sync) -> Self {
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

    pub fn get(&self, i: usize) -> &[u8] {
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
    } else if layout == Layout::Date {
        let day = value.floor();
        // Clamp to ±10^9 Gregorian years so civil() never overflows i64.
        if (-365_242_500_000.0..=365_242_500_000.0).contains(&day) {
            let (year, month, date) = civil(day as i64);
            let _ = write!(text, "{year:04}-{month:02}-{date:02}");
        }
    } else {
        let secs = value.floor();
        // ±10^9 Gregorian years in seconds (exact in f64); integer div/rem avoids 24:00:00.
        if (-3.155_695_2e16..=3.155_695_2e16).contains(&secs) {
            let secs = secs as i64;
            let (year, month, date) = civil(secs.div_euclid(86_400));
            let time = secs.rem_euclid(86_400) as u32;
            let (hour, minute, second) = (time / 3600, time / 60 % 60, time % 60);
            let _ = write!(
                text,
                "{year:04}-{month:02}-{date:02} {hour:02}:{minute:02}:{second:02}"
            );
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
    let diff = max - min;
    if diff == 0.0 {
        let count = values().count();
        return vec![Bin { count, min, max }];
    }
    // Avoid dividing tiny finite spans by BINS beforehand (which can underflow to 0.0 on
    // subnormal ranges); scale offset/diff directly instead.
    let width = if diff.is_finite() {
        whole.then(|| ((diff + 1.0) / BINS).ceil())
    } else {
        Some(max / BINS - min / BINS)
    };
    let empty = Bin {
        count: 0,
        min: f64::INFINITY,
        max: f64::NEG_INFINITY,
    };
    let mut bins = vec![empty; BINS as usize];
    for value in values() {
        let offset = value - min;
        let ratio = match width {
            None => (offset / diff) * BINS,
            Some(width) if offset.is_finite() => offset / width,
            Some(width) => value / width - min / width,
        };
        let bin = &mut bins[(ratio.max(0.0) as usize).min(BINS as usize - 1)];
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
    let keys = (!locale.is_empty())
        .then(|| collation::keys(labels, locale))
        .transpose()?;
    let key = |i: u32| match &keys {
        Some(keys) => keys.get(i as usize),
        None => text(i as usize),
    };
    // Keeping the start of each key beside its text avoids most of the memory reads. Windows keys
    // take two bytes per letter, and 24 fit in the same space as 16 would.
    let mut order: Vec<([u64; 3], u32)> = (0..labels.len() as u32)
        .into_par_iter()
        .map(|i| {
            let mut start = [[0; 8]; 3];
            for (to, from) in iter::zip(start.as_flattened_mut(), key(i)) {
                *to = *from;
            }
            (start.map(u64::from_be_bytes), i)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::window::Find;
    use std::collections::BTreeSet;

    fn r_na() -> f64 {
        f64::from_bits(f64::NAN.to_bits() | 1954)
    }

    fn formatted(value: f64, layout: Layout) -> String {
        let mut buf = Vec::new();
        show(value, layout, &mut buf);
        String::from_utf8(buf).unwrap()
    }

    // C prints numbers for R. C libraries disagree on a number exactly between two of 15 digits, so
    // the test leaves those out. Rust rounds them to even, like glibc and unlike Windows.
    #[test]
    fn values_are_written_as_r_writes_them() {
        let mut seed = 1_u64;
        let mut random = || {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (seed >> 11) as f64 / (1_u64 << 53) as f64 - 0.5
        };
        let mut numbers = vec![
            0.0,
            -0.0,
            1e15,
            1e14,
            1e-4,
            1e-5,
            0.1 + 0.2,
            1e300,
            5e-324,
            1e22,
        ];
        numbers.extend((0..20_000).map(|i| random() * 10_f64.powi(i % 60 - 30)));
        numbers.retain(|v| {
            let exact = format!("{v:.60e}");
            let digits = exact.split_once('.').unwrap().1.split_once('e').unwrap().0;
            !(digits[14..].starts_with('5') && digits[15..].bytes().all(|b| b == b'0'))
        });
        // About four thousand years on each side of 1970, and seconds within a few thousand years.
        let days: Vec<_> = (0..20_000).map(|_| (random() * 2.9e6).floor()).collect();
        let times: Vec<_> = (0..20_000).map(|_| (random() * 1e11).floor()).collect();
        let layouts = [Layout::Number, Layout::Date, Layout::Time];
        let ours: Vec<_> = [&numbers, &days, &times]
            .into_iter()
            .zip(layouts)
            .flat_map(|(values, layout)| values.iter().map(move |&v| formatted(v, layout)))
            .collect();
        let input: String = [numbers, days, times]
            .concat()
            .iter()
            .map(|v| {
                format!(
                    "{v:e}
"
                )
            })
            .collect();
        // One line without double quotes, since Rscript on Windows splits anything else.
        let script = "x <- as.numeric(readLines(file('stdin'))); n <- length(x) - 40000L; d <- x[n + 1:20000]; s <- x[n + 20001:40000];             year <- function(p) sprintf('%04d', p$year + 1900L);             date <- function(p) sprintf('%s-%02d-%02d', year(p), p$mon + 1L, p$mday);             p <- as.POSIXlt(.Date(d)); q <- as.POSIXlt(.POSIXct(s, 'UTC'));             writeLines(c(formatC(x[1:n], digits = 15L, width = 1L, format = 'g'), date(p),             sprintf('%s %02d:%02d:%02d', date(q), q$hour, q$min, as.integer(q$sec))))";
        let rscript = std::env::var_os("R_HOME").map_or_else(
            || "Rscript".into(),
            |home| std::path::PathBuf::from(home).join("bin").join("Rscript"),
        );
        let mut r = std::process::Command::new(rscript)
            .args(["--vanilla", "-e", script])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        r.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        let output = r.wait_with_output().unwrap();
        assert!(output.status.success());
        let text = String::from_utf8(output.stdout).unwrap();
        let theirs: Vec<_> = text.lines().collect();
        assert_eq!(theirs.len(), ours.len());
        for (ours, theirs) in ours.iter().zip(theirs) {
            assert_eq!(ours, theirs);
        }
    }

    fn empty_window() -> Window {
        Window {
            row: 0,
            col: 0,
            full: false,
            export: None,
            copy: None,
            find: Find {
                sort: None,
                down: false,
                search: String::new(),
                filters: Vec::new(),
                facet: None,
                summaries: Vec::new(),
            },
        }
    }

    #[test]
    fn r_na_distinguishes_payload_1954_from_ordinary_nan() {
        assert!(is_na(r_na()));
        assert!(!is_na(f64::NAN));
        assert!(!is_na(f64::INFINITY));
        assert!(!is_na(0.0));
        assert_eq!(formatted(r_na(), Layout::Number), "");
        assert_eq!(formatted(f64::NAN, Layout::Number), "nan");
        assert_eq!(formatted(f64::INFINITY, Layout::Number), "inf");
        assert_eq!(formatted(f64::NEG_INFINITY, Layout::Number), "-inf");
    }

    #[test]
    fn digits_matches_c_percent_15g_formatting() {
        for (value, expected) in [
            (0.0, "0"),
            (-0.0, "-0"),
            (42.0, "42"),
            (-1.5, "-1.5"),
            (0.0001, "0.0001"),
            (0.0000999, "9.99e-05"),
            (1e14, "100000000000000"),
            (1e15, "1e+15"),
            (0.1 + 0.2, "0.3"),
        ] {
            assert_eq!(formatted(value, Layout::Number), expected, "{value}");
        }
    }

    #[test]
    fn civil_and_time_formatting_handle_leap_years_negatives_and_subsecond_boundaries() {
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(civil(-1), (1969, 12, 31));
        assert_eq!(civil(11016), (2000, 2, 29));
        assert_eq!(civil(19782), (2024, 2, 29));
        assert_eq!(formatted(0.0, Layout::Date), "1970-01-01");
        assert_eq!(formatted(0.0, Layout::Time), "1970-01-01 00:00:00");
        // Negative sub-second timestamp must format as 23:59:59, never 24:00:00.
        assert_eq!(formatted(-1e-13, Layout::Time), "1969-12-31 23:59:59");
        assert_eq!(
            formatted(-86_400.0 - 1e-10, Layout::Time),
            "1969-12-30 23:59:59"
        );
        // Out-of-range finite timestamps must not panic on calendar conversion.
        assert_eq!(formatted(1e30, Layout::Date), "");
        assert_eq!(formatted(-1e30, Layout::Time), "");
    }

    #[test]
    fn bins_handle_empty_constant_whole_and_extreme_ranges() {
        assert!(bins(std::iter::empty).is_empty());
        let constant = bins(|| [1.5, 1.5, 1.5].into_iter());
        assert_eq!(constant.len(), 1);
        assert_eq!(
            (constant[0].count, constant[0].min, constant[0].max),
            (3, 1.5, 1.5)
        );

        let whole = bins(|| (1..=40).map(f64::from));
        assert_eq!(whole.len(), 40);
        assert!(whole.iter().all(|b| b.count == 1));

        // max - min overflows f64::MAX; extremes must still fall into first and last bins,
        // and empty middle bins keep finite 0.0 endpoints.
        let extreme = bins(|| [-1e308, 1e308].into_iter());
        assert_eq!(extreme.len(), 40);
        assert_eq!((extreme[0].count, extreme[0].min), (1, -1e308));
        assert_eq!((extreme[39].count, extreme[39].max), (1, 1e308));
        assert!(
            extreme[1..39]
                .iter()
                .all(|b| b.count == 0 && b.min == 0.0 && b.max == 0.0)
        );

        // Subnormal positive spans must not underflow width to 0.0.
        let tiny =
            bins(|| [0.0, f64::from_bits(1), f64::from_bits(2), f64::from_bits(3)].into_iter());
        assert_eq!(tiny.len(), 40);
        for idx in [0, 13, 26, 39] {
            assert_eq!(tiny[idx].count, 1, "bin {idx}");
        }
    }

    #[test]
    fn ranks_follow_the_language_of_the_session() {
        // Windows reads the language from the C runtime, as R sets it there.
        #[cfg(windows)]
        {
            unsafe extern "C" {
                fn setlocale(
                    category: i32,
                    name: *const std::ffi::c_char,
                ) -> *const std::ffi::c_char;
            }
            // SAFETY: A valid name, and no other test reads or sets the language.
            assert!(!unsafe { setlocale(1, c"Danish_Denmark.utf8".as_ptr()) }.is_null());
        }
        let labels = ["Åse", "åse", "aase", "Øl", "øl", "Zebra", "zebra"];
        // Outside Windows no language is set here, and the C runtime then compares bytes.
        for how in ["da-DK"]
            .into_iter()
            .chain(cfg!(windows).then_some("strcoll"))
        {
            let plain = ranks(&labels, how).unwrap();
            // Danish puts ø and å after z.
            assert!(
                plain[5].max(plain[6]) < plain[3].min(plain[4]),
                "zebra < øl"
            );
            assert!(plain[3].max(plain[4]) < plain[0].min(plain[1]), "øl < åse");
            // Windows puts small letters first, and ICU capitals in Danish.
            for (small, capital) in [(1, 0), (4, 3), (6, 5)] {
                assert_eq!(plain[small] < plain[capital], how == "strcoll");
            }
            // A key longer than the first guess, and texts that differ only at the end.
            let long = "å".repeat(5000);
            let (a, b) = (format!("{long}a"), format!("{long}b"));
            assert_eq!(ranks(&[&b, "", &a, &b], how).unwrap(), [2, 0, 1, 2]);
        }
        // strxfrm, which R's order comes from without ICU outside Windows, agrees on Windows too.
        let long = "å".repeat(5000);
        let texts = ["", "abe", "Zebra", "øl", "Åse", &long];
        let keys = collation::transformed(&texts).unwrap();
        #[cfg(windows)]
        assert!((1..texts.len()).all(|i| keys.get(i - 1) <= keys.get(i)));
        #[cfg(unix)]
        for (i, pair) in texts.windows(2).enumerate() {
            assert_eq!(keys.get(i).cmp(keys.get(i + 1)), pair[0].cmp(pair[1]));
        }
        // Byte order when locale is empty.
        let ascii = ranks(&["b", "A", "a"], "").unwrap();
        assert_eq!(ascii, [2, 0, 1]);
    }

    #[test]
    fn view_query_filters_sorts_searches_and_facets_across_column_types() {
        let nums = [2.0, -0.0, r_na(), f64::NAN, -1.0, f64::INFINITY];
        let words = ["Øl", "abe", "Åse", "øl", "Abe", ""];
        let factor_codes = [1, 2, i32::MIN, 3, 1, 2]; // level 2 (index 1) is explicit NA
        let mut columns = HashMap::new();
        columns.insert(
            0,
            Column::new(
                Some("num"),
                Layout::Number,
                Data::Number {
                    values: Numbers::Real(&nums),
                    clock: None,
                },
            ),
        );
        columns.insert(
            1,
            Column::new(
                Some("word"),
                Layout::Text,
                Data::Text {
                    labels: words.to_vec(),
                    codes: Codes::Dictionary {
                        rows: (0..6).collect(),
                        positions: (0..6).collect(),
                    },
                },
            ),
        );
        columns.insert(
            2,
            Column::new(
                Some("fac"),
                Layout::Factor,
                Data::Text {
                    labels: vec!["low", "", "high"],
                    codes: Codes::Factor(&factor_codes, Some(1)),
                },
            ),
        );
        let view = View { rows: 6, columns };
        let mut out = [0; 6];

        // Numeric descending puts NA/NaN at the end and preserves tie order.
        let mut w = empty_window();
        w.find.sort = Some(0);
        w.find.down = true;
        let (count, facets) = view.query(&w, "", &mut out).unwrap();
        assert_eq!(count, 6);
        assert!(facets.is_empty());
        assert_eq!(out, [6, 1, 2, 5, 3, 4]);

        // Range filter + facet on another column: facet includes rows passing other filters.
        let mut w = empty_window();
        w.find.filters = vec![
            Filter {
                col: 0,
                name: "num".into(),
                min: Some(-1.0),
                max: Some(2.0),
                text: String::new(),
                values: BTreeSet::new(),
                missing: None,
                exclude: false,
            },
            Filter {
                col: 2,
                name: "fac".into(),
                min: None,
                max: None,
                text: String::new(),
                values: BTreeSet::from(["low".into()]),
                missing: None,
                exclude: false,
            },
        ];
        w.find.facet = Some(2);
        let (count, facets) = view.query(&w, "", &mut out).unwrap();
        assert_eq!(&out[..count], [1, 5]);
        let facet = &facets[0];
        // Rows passing num in [-1, 2] are indices 0 (low), 1 (explicit NA), 4 (low) -> 2 low + 1 missing.
        assert_eq!((facet.distinct, facet.missing), (1, 1));
        assert_eq!(facet.values.len(), 1);
        assert_eq!((facet.values[0].position, facet.values[0].count), (0, 2));

        // Excluding the same choice keeps exactly the other rows, missing ones included.
        w.find.facet = None;
        w.find.filters[1].exclude = true;
        let (count, _) = view.query(&w, "", &mut out).unwrap();
        assert_eq!(&out[..count], [2]);

        // Headers count the rows every filter keeps, in the order they were asked for.
        w.find.filters[1].exclude = false;
        w.find.summaries = vec![2, 0];
        let (count, facets) = view.query(&w, "", &mut out).unwrap();
        assert_eq!((count, facets.len()), (2, 2));
        assert_eq!((facets[0].distinct, facets[0].missing), (1, 0));
        assert_eq!(facets[1].bins.iter().map(|bin| bin.count).sum::<usize>(), 2);

        // Search across columns matches case-insensitively on Unicode, and numeric search
        // matches NaN while skipping R NA (payload 1954).
        let mut w = empty_window();
        w.find.search = "ØL".into();
        let (count, _) = view.query(&w, "", &mut out).unwrap();
        assert_eq!(&out[..count], [1, 4]);
        let mut w = empty_window();
        w.find.search = "na".into();
        let (count, _) = view.query(&w, "", &mut out).unwrap();
        assert_eq!(&out[..count], [4]);

        // Column name mismatch refuses the stale filter cleanly.
        let mut w = empty_window();
        w.find.filters = vec![Filter {
            col: 0,
            name: "renamed".into(),
            min: Some(0.0),
            max: None,
            text: String::new(),
            values: BTreeSet::new(),
            missing: None,
            exclude: false,
        }];
        let Err(err) = view.query(&w, "", &mut out) else {
            panic!("expected stale filter error");
        };
        assert!(err.contains("changed"));
    }
}
