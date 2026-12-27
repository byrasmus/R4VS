#![forbid(unsafe_code)]
#![cfg(any(test, target_arch = "wasm32"))]

mod commands;
mod find;
#[cfg(target_arch = "wasm32")]
mod help;
mod languages;
mod options;
mod shortcuts;
mod source;
#[cfg(target_arch = "wasm32")]
mod ui;
mod visual;

use std::collections::HashSet;
use std::fmt::Write;
use std::ops::Range;

fn escape(text: &str) -> String {
    let mut html = String::with_capacity(text.len());
    escape_into(&mut html, text);
    html
}

// Append unchanged runs directly. A long line with no markup needs only its final buffer.
fn escape_into(html: &mut String, text: &str) {
    let mut start = 0;
    for (i, byte) in text.bytes().enumerate() {
        let entity = match byte {
            b'&' => "&amp;",
            b'<' => "&lt;",
            b'>' => "&gt;",
            b'"' => "&quot;",
            b'\'' => "&#39;",
            _ => continue,
        };
        html.push_str(&text[start..i]);
        html.push_str(entity);
        start = i + 1;
    }
    html.push_str(&text[start..]);
}

// The length of the string or quoted name at the start of text. Raw strings are r"(...)".
fn quoted(text: &str) -> Option<usize> {
    let body = text.strip_prefix(['r', 'R']).unwrap_or(text);
    let raw = body.len() < text.len();
    let quote = body
        .chars()
        .next()
        .filter(|c| if raw { "\"'" } else { "\"'`" }.contains(*c))?;
    let inner = &body[1..];
    if raw {
        let dashes = &inner[..inner.len() - inner.trim_start_matches('-').len()];
        let close = match inner[dashes.len()..].chars().next()? {
            '(' => ')',
            '[' => ']',
            '{' => '}',
            _ => return None,
        };
        let end = format!("{close}{dashes}{quote}");
        return Some(inner.find(&end).map_or(text.len(), |i| 2 + i + end.len()));
    }
    let mut escaped = false;
    for (i, c) in inner.char_indices() {
        if !escaped && c == quote {
            return Some(i + 2);
        }
        escaped = !escaped && c == '\\';
    }
    Some(text.len())
}

#[derive(Clone, Copy, PartialEq)]
enum Lexeme {
    Newline,
    Space,
    Comment,
    Text,
    // Includes `quoted` names.
    Name,
    Number,
    Open(char),
    Close,
    Comma,
    Semicolon,
    Operator,
    Other,
}

/// Reserved words and operators as R itself lists and parses them, see reference.R. The longest
/// operators come first.
mod lexicon {
    include!(concat!(env!("OUT_DIR"), "/lexicon.rs"));
}

// The one R lexer for highlighting, statement lines and operator insertion. Lightweight
// tokens only: R still parses and evaluates the code.
fn lex(text: &str) -> impl Iterator<Item = (Range<usize>, Lexeme)> + '_ {
    let mut at = 0;
    std::iter::from_fn(move || {
        let rest = &text[at..];
        let first = rest.chars().next()?;
        let (length, kind) = match first {
            '\n' => (1, Lexeme::Newline),
            '#' => (rest.find('\n').unwrap_or(rest.len()), Lexeme::Comment),
            c if c.is_whitespace() => {
                let end = rest.find(|c: char| c == '\n' || !c.is_whitespace());
                (end.unwrap_or(rest.len()), Lexeme::Space)
            }
            _ if let Some(end) = quoted(rest) => {
                let kind = if first == '`' {
                    Lexeme::Name
                } else {
                    Lexeme::Text
                };
                (end, kind)
            }
            c if c.is_alphanumeric() || matches!(c, '.' | '_') => {
                let word = |text: &str| {
                    text.find(|c: char| !c.is_alphanumeric() && !matches!(c, '.' | '_'))
                        .unwrap_or(text.len())
                };
                let mut end = word(rest);
                let number = c.is_ascii_digit()
                    || c == '.' && rest[1..].starts_with(|c: char| c.is_ascii_digit());
                // The sign in 1e-5 and 0x1p-3 belongs to the number, but not in 0x1e-5.
                let exponent = if rest.starts_with("0x") || rest.starts_with("0X") {
                    ['p', 'P']
                } else {
                    ['e', 'E']
                };
                if number
                    && rest[..end].ends_with(exponent)
                    && let Some(power) = rest[end..].strip_prefix(['+', '-'])
                    && power.starts_with(|c: char| c.is_ascii_digit())
                {
                    end += 1 + word(power);
                }
                (end, if number { Lexeme::Number } else { Lexeme::Name })
            }
            '(' | '[' | '{' => (1, Lexeme::Open(first)),
            ')' | ']' | '}' => (1, Lexeme::Close),
            ',' => (1, Lexeme::Comma),
            ';' => (1, Lexeme::Semicolon),
            '%' => {
                let line = rest[1..].split('\n').next().unwrap_or_default();
                (line.find('%').map_or(1, |i| i + 2), Lexeme::Operator)
            }
            _ => match lexicon::OPERATORS.iter().find(|op| rest.starts_with(**op)) {
                Some(op) => (op.len(), Lexeme::Operator),
                None => (first.len_utf8(), Lexeme::Other),
            },
        };
        at += length;
        Some((at - length..at, kind))
    })
}

fn highlight(text: &str) -> String {
    paint_tokens(text, 0..text.len(), None)
}

fn paint_tokens(
    text: &str,
    visible: Range<usize>,
    source: Option<(&source::Source, usize)>,
) -> String {
    let mut html = String::with_capacity(visible.len());
    let mut spelling = source::Spelling::default();
    for (range, kind) in lex(text) {
        if range.start >= visible.end {
            break;
        }
        let suspect = source.is_some_and(|(source, base)| {
            spelling.check(
                source,
                kind,
                base + range.start..base + range.end,
                range.end > visible.start,
            )
        });
        if range.end <= visible.start {
            continue;
        }
        let token = &text[range.start.max(visible.start)..range.end.min(visible.end)];
        let style = match kind {
            Lexeme::Comment => "c",
            Lexeme::Text => "s",
            Lexeme::Name if text[range.start..].starts_with('`') => "s",
            Lexeme::Name => match token {
                t if source::reserved(t) => "k",
                _ if text[range.end..].trim_start().starts_with('(') => "f",
                _ => "",
            },
            Lexeme::Number => "n",
            Lexeme::Operator
                if token.starts_with(['<', '>', '-', '=', '~', '|', '+', '%', '$']) =>
            {
                "k"
            }
            _ => "",
        };
        if let Some((source, base)) = source
            && let wave = source.issue(base + range.start).is_some()
            && (kind == Lexeme::Name || wave)
        {
            let style = if wave {
                "wave"
            } else if suspect {
                "suspect"
            } else {
                style
            };
            write!(
                html,
                "<span class='{style}' data-byte='{}'>{}</span>",
                base + range.start,
                escape(token)
            )
            .unwrap();
        } else if !style.is_empty() {
            write!(html, "<span class=\"{style}\">{}</span>", escape(token)).unwrap();
        } else if token.contains(['&', '<', '>', '\'']) {
            html.push_str(&escape(token))
        } else {
            html.push_str(token)
        }
    }
    html
}

fn byte_at_utf16(s: &str, position: u32) -> usize {
    let mut offset = 0;
    for (byte, ch) in s.char_indices() {
        if offset >= position {
            return byte;
        }
        offset += ch.len_utf16() as u32;
    }
    s.len()
}

// The position after the last command represents the user's draft.
fn history_cursor(cursor: usize, len: usize, submitted_prompt: bool) -> usize {
    if submitted_prompt || cursor == len {
        len + 1
    } else {
        cursor
    }
}

#[derive(Default)]
struct Line {
    start: usize,
    depth: usize,
    // It continues the line above, as inside parentheses or after an operator.
    joined: bool,
    // It starts with the closing bracket of this earlier line.
    closes: Option<usize>,
}

// Finds only where lines belong together. R still parses the code. A last line marks the end.
fn lines(text: &str) -> Vec<Line> {
    let mut lines = vec![Line::default()];
    // Each open bracket, its line and whether it holds the condition of an if or the like.
    let mut open: Vec<(char, usize, bool)> = Vec::new();
    let mut unfinished = false;
    let mut header = false;
    let mut blank = true;
    for (range, kind) in lex(text) {
        let row = lines.len() - 1;
        let token = &text[range.clone()];
        match kind {
            Lexeme::Newline => {
                blank = true;
                lines.push(Line {
                    start: range.end,
                    depth: open.len(),
                    joined: unfinished || matches!(open.last(), Some(('(' | '[', ..))),
                    closes: None,
                });
            }
            Lexeme::Space | Lexeme::Comment => {}
            _ => {
                let starts = std::mem::replace(&mut blank, false);
                let keyword = std::mem::take(&mut header);
                unfinished = false;
                match kind {
                    Lexeme::Text | Lexeme::Name if token.contains('\n') => {
                        for (i, _) in token.match_indices('\n') {
                            lines.push(Line {
                                start: range.start + i + 1,
                                depth: open.len(),
                                joined: true,
                                closes: None,
                            });
                        }
                    }
                    Lexeme::Open(bracket) => open.push((bracket, row, keyword)),
                    Lexeme::Close => {
                        if let Some((_, opened, condition)) = open.pop() {
                            unfinished = condition;
                            lines[row].closes = starts.then_some(opened);
                        }
                    }
                    Lexeme::Name => {
                        header = matches!(token, "if" | "for" | "while" | "function");
                        unfinished = header || matches!(token, "else" | "repeat");
                        lines[row].joined |= starts && token == "else";
                    }
                    Lexeme::Operator | Lexeme::Other => {
                        header = token == "\\";
                        unfinished = true;
                    }
                    _ => {}
                }
            }
        }
    }
    lines.push(Line {
        start: text.len() + 1,
        depth: open.len(),
        ..Line::default()
    });
    lines
}

// The whole statement around a line, as RStudio runs it. Inside a function body that is
// the inner statement. A bracket that never closes leaves only the line itself.
fn statement(text: &str, position: usize) -> Range<usize> {
    let lines = lines(text);
    let row = lines.partition_point(|line| line.start <= position) - 1;
    let mut first = row;
    while let Some(above) = lines[first]
        .closes
        .or_else(|| lines[first].joined.then(|| first.saturating_sub(1)))
        && above < first
    {
        first = above;
    }
    let next = lines[row + 1..]
        .iter()
        .find(|next| next.depth <= lines[first].depth && !next.joined);
    match next {
        Some(next) => lines[first].start..next.start - 1,
        None => lines[row].start..lines[row + 1].start - 1,
    }
}

fn execution(text: &str, start: u32, end: u32, advance: bool) -> (Range<usize>, Option<u32>) {
    let cursor = byte_at_utf16(text, start);
    if start != end {
        return (cursor..byte_at_utf16(text, end), None);
    }
    let blank = |line: &str| line.trim().is_empty() || line.trim_start().starts_with('#');
    let above = text[..cursor].rfind('\n').map_or(0, |i| i + 1);
    let mut code = above;
    for line in text[above..].split('\n').take_while(|line| blank(line)) {
        code = (code + line.len() + 1).min(text.len());
    }
    let found = statement(text, code);
    let (first, last) = (found.start.min(above), found.end);
    let mut next = last;
    while let Some(rest) = text[next..].strip_prefix('\n') {
        next += 1;
        let line = rest.split('\n').next().unwrap_or_default();
        if !line.trim().is_empty() || !line.is_empty() && line.len() == rest.len() {
            break;
        }
        next += line.len();
    }
    (
        first..last,
        (advance && last < text.len()).then(|| text[..next].encode_utf16().count() as u32),
    )
}

/// An opaque computed CSS colour, `rgb(30, 30, 30)`, as 0xRRGGBB.
fn css_rgb(text: &str) -> Option<u32> {
    let inner = text
        .trim()
        .strip_prefix("rgb(")
        .or_else(|| text.trim().strip_prefix("rgba("))?
        .strip_suffix(')')?;
    let mut parts = inner.split([',', ' ', '/']).filter(|p| !p.is_empty());
    let mut rgb = 0;
    for _ in 0..3 {
        rgb = rgb << 8 | u32::from(parts.next()?.parse::<u8>().ok()?);
    }
    match parts.next() {
        None => Some(rgb),
        Some(alpha) if alpha.parse::<f64>().ok()? >= 1.0 => Some(rgb),
        Some(_) => None,
    }
}

/// The export dialog's size unit. Pixels are what the file gets.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Unit {
    Px,
    In,
    Cm,
}

impl Unit {
    pub(crate) fn parse(value: &str) -> Self {
        match value {
            "in" => Unit::In,
            "cm" => Unit::Cm,
            _ => Unit::Px,
        }
    }
    pub(crate) fn per_unit(self, dpi: u32) -> f64 {
        match self {
            Unit::Px => 1.0,
            Unit::In => f64::from(dpi),
            Unit::Cm => f64::from(dpi) / 2.54,
        }
    }
    pub(crate) fn name(self) -> &'static str {
        match self {
            Unit::Px => "px",
            Unit::In => "in",
            Unit::Cm => "cm",
        }
    }
}

// A size field in the chosen unit. Whole pixels, or up to two decimals.
pub(crate) fn show(pixels: u32, unit: Unit, dpi: u32) -> String {
    if unit == Unit::Px {
        return pixels.to_string();
    }
    let text = format!("{:.2}", f64::from(pixels) / unit.per_unit(dpi));
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

pub(crate) const MAX_PIXELS: f64 = 100_000.0;

// A typed size in pixels. Danish keyboards type a decimal comma.
pub(crate) fn pixels(text: &str, unit: Unit, dpi: u32) -> Option<u32> {
    let value = text.trim().replace(',', ".").parse::<f64>().ok()?;
    let pixels = (value * unit.per_unit(dpi)).round();
    (value.is_finite() && (1.0..=MAX_PIXELS).contains(&pixels)).then_some(pixels as u32)
}

pub(crate) fn other_side(value: u32, ratio: f64, width: bool) -> u32 {
    let size = if width {
        f64::from(value) / ratio
    } else {
        f64::from(value) * ratio
    };
    size.round().clamp(1.0, MAX_PIXELS) as u32
}

fn extension(format: &str) -> &str {
    match format {
        "jpeg" => "jpg",
        "tiff" => "tif",
        other => other,
    }
}

// Keep the typed name and give it the extension of the chosen format.
pub(crate) fn rename(name: &str, format: &str) -> String {
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    let stem = if stem.trim().is_empty() {
        "Rplot"
    } else {
        stem
    };
    format!("{stem}.{}", extension(format))
}

/// R's `~` shorthand, as RStudio shows the working directory.
fn short_path(wd: &str, home: Option<&str>) -> String {
    let home = home.unwrap_or_default().trim_end_matches('/');
    // A Windows drive letter comes in either case: VS Code starts R in `c:/…` and R reports `C:/…` as home.
    let drive = home.as_bytes().get(1) == Some(&b':');
    let same = |head: &[u8]| {
        head == home.as_bytes()
            || drive
                && head[0].eq_ignore_ascii_case(&home.as_bytes()[0])
                && head[1..] == home.as_bytes()[1..]
    };
    let rest = wd
        .as_bytes()
        .get(..home.len())
        .filter(|head| !home.is_empty() && same(head))
        .and_then(|_| wd.get(home.len()..));
    match rest {
        Some("") => "~".to_owned(),
        Some(rest) if rest.starts_with('/') => format!("~{rest}"),
        _ => wd.to_owned(),
    }
}

/// The type and length part of RStudio's one-line value: `int [1:100]`, `chr`, `num(0)`, `List of 5`.
/// `length` is `None` where the row already names it, as in a data frame's `str()` rows.
fn r_type(kind: &str, length: Option<u64>) -> String {
    // str() writes a whole sentence for a factor. These are the names pillar gives it.
    let short = match kind {
        "factor" => "fct",
        "ordered" => "ord",
        other => lexicon::short_type(other),
    };
    match length {
        Some(n) if kind == "list" => format!("List of {n}"),
        Some(n) if kind == "environment" => format!("env [{n}]"),
        Some(0) => format!("{short}(0)"),
        Some(n) if n > 1 => format!("{short} [1:{n}]"),
        _ => short.to_owned(),
    }
}

fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if b < MB {
        format!("{:.1} KB", b / KB)
    } else if b < GB {
        format!("{:.1} MB", b / MB)
    } else {
        format!("{:.1} GB", b / GB)
    }
}

// Keep native scroll coordinates below browser layout limits and within the
// exact integer range of single-precision CSS pixels, even at 200% zoom.
const TRACK_PIXELS: usize = 8_000_000;

#[derive(Default)]
struct ScrollTrack {
    // Whole rows or columns preceding the native scroll area.
    origin: usize,
    previous: usize,
}

impl ScrollTrack {
    // A scroll event may combine multiple wheel ticks or page movements.
    // Keep at least a screen of native motion even in a collapsed pane.
    fn native_step(viewport: usize) -> usize {
        (3 * viewport).max(1024)
    }

    fn extent(total: usize, unit: usize) -> usize {
        total.min(TRACK_PIXELS / unit) * unit
    }

    // Keep room for native wheel and page movement on either side of the
    // target. The logical pixel distance can exceed Wasm's 32-bit usize.
    fn seek(&mut self, item: usize, viewport: usize, unit: usize, total: usize) -> usize {
        let last = total.saturating_sub(viewport.div_ceil(unit));
        let item = item.min(last);
        let extra = total.saturating_sub(TRACK_PIXELS / unit);
        if item == last {
            self.origin = extra;
            self.previous = Self::extent(total, unit).saturating_sub(viewport);
            return self.previous;
        }
        let travel = last - extra;
        let guard = (2 * Self::native_step(viewport))
            .div_ceil(unit)
            .min(travel / 2);
        let offset = (item as u64 * travel as u64 / last.max(1) as u64) as usize;
        let offset = offset.clamp(guard, travel - guard);
        self.origin = item.saturating_sub(offset).min(extra);
        self.previous = (item - self.origin) * unit;
        self.previous
    }

    fn follow(&mut self, pos: usize, viewport: usize, unit: usize, total: usize) -> usize {
        let end = Self::extent(total, unit).saturating_sub(viewport);
        // CSSOM rounds the client size and truncates fractional offsets at zoom.
        let pos = if pos > 0 && end.saturating_sub(pos) <= 2 {
            end
        } else {
            pos
        };
        let extra = total.saturating_sub(TRACK_PIXELS / unit);
        if extra == 0 || pos == 0 || pos == end {
            self.origin = (pos as u64 * extra as u64 / end.max(1) as u64) as usize;
        } else {
            self.origin = self.origin.min(extra);
            // A thumb jump traverses the remaining logical range in that direction.
            let step = Self::native_step(viewport);
            if pos.abs_diff(self.previous) > step {
                if pos > self.previous {
                    self.origin += ((extra - self.origin) as u64 * (pos - self.previous) as u64
                        / (end - self.previous) as u64) as usize;
                } else {
                    self.origin = (self.origin as u64 * pos as u64 / self.previous as u64) as usize;
                }
            }
            if (pos < step && self.origin > 0) || (end - pos < step && self.origin < extra) {
                let top = self.seek(self.origin + pos / unit, viewport, unit, total);
                self.previous = (top + pos % unit).min(end);
                return self.previous;
            }
        }
        self.previous = pos;
        pos
    }
}

// Picks the start of the next loaded window, or None while the loaded one still covers
// the visible range and a margin. All values count rows or columns.
fn next_window(
    visible: Range<usize>,
    loaded: Range<usize>,
    size: usize,
    total: usize,
) -> Option<usize> {
    let end = visible.end.min(total);
    // Start the read with a third of the spare window still ahead.
    let spare = size.saturating_sub(end.saturating_sub(visible.start));
    let margin = spare / 3;
    let first = visible.start.saturating_sub(margin);
    let last = (end + margin).min(total);
    if loaded.start <= first && last <= loaded.end {
        return None;
    }
    // Allow two steps back without immediately reloading the previous window.
    let trail = (margin + 2).min(spare / 2);
    let before = if first < loaded.start {
        spare - trail
    } else {
        trail
    };
    let start = visible
        .start
        .saturating_sub(before)
        .min(total.saturating_sub(size));
    // A viewport larger than one window cannot be covered. Never load the same window twice.
    (loaded.is_empty() || start != loaded.start).then_some(start)
}

fn topic_at(text: &str, position: u32) -> &str {
    let cursor = byte_at_utf16(text, position);
    let outside = |c: char| !c.is_alphanumeric() && !matches!(c, '.' | '_' | ':');
    let start = text[..cursor]
        .char_indices()
        .rfind(|(_, c)| outside(*c))
        .map_or(0, |(i, c)| i + c.len_utf8());
    let end = text[cursor..]
        .find(outside)
        .map_or(text.len(), |i| cursor + i);
    text[start..end].trim_matches(':')
}

fn split_topic(text: &str) -> (Option<&str>, &str) {
    match text.split_once("::") {
        Some((package, topic)) => (Some(package), topic.trim_start_matches(':')),
        None => (None, text),
    }
}

#[derive(Debug, PartialEq, Eq)]
enum HelpLink<'a> {
    Topic(&'a str, &'a str),
    Vignette(&'a str, &'a str),
}

// Rd2HTML links to ../../package/help/topic, ../help/topic or its own 00Index.html.
// R4VS package indexes and search results also link to ../vignette/item and ../../package/vignette/item.
// The topic or vignette item is still URL encoded.
fn help_link<'a>(package: &'a str, href: &'a str) -> Option<HelpLink<'a>> {
    if href == "00Index.html" {
        return Some(HelpLink::Topic(package, ""));
    }
    if let Some(topic) = href.strip_prefix("../help/") {
        return Some(HelpLink::Topic(
            package,
            if topic == "00Index.html" { "" } else { topic },
        ));
    }
    if let Some(item) = href.strip_prefix("../vignette/") {
        return Some(HelpLink::Vignette(package, item));
    }
    if let Some((pkg, topic)) = href.strip_prefix("../../")?.split_once("/help/") {
        return Some(HelpLink::Topic(
            pkg,
            if topic == "00Index.html" { "" } else { topic },
        ));
    }
    let (pkg, item) = href.strip_prefix("../../")?.split_once("/vignette/")?;
    Some(HelpLink::Vignette(pkg, item))
}

// Insert Assignment and Insert Pipe pad the operator with one space on each side. Like
// RStudio they add none before it after whitespace on the same line, or at the start of
// the line without a selection.
fn operator_insertion(before: &str, selected: bool, operator: &str) -> String {
    let line = &before[before.rfind('\n').map_or(0, |i| i + 1)..];
    if line.chars().next_back().is_some_and(char::is_whitespace) || !selected && line.is_empty() {
        format!("{operator} ")
    } else {
        format!(" {operator} ")
    }
}

// RStudio inserts + instead of a pipe while the statement before the cursor continues a
// ggplot2 call at the same nesting level. A pipe, an enclosing bracket, a comma, a semicolon
// or a line break without a binary operator on either side ends the search. ggplot() starts a
// plot. R names the layers of the loaded packages and the operators that join them to a plot.
fn in_ggplot_chain(code: &str, layers: &HashSet<String>) -> bool {
    let mut row = 0;
    let mut found = Vec::new();
    for (range, kind) in lex(code) {
        let token = &code[range];
        match kind {
            Lexeme::Newline => row += 1,
            Lexeme::Space | Lexeme::Comment => {}
            _ => {
                found.push((row, kind, token));
                row += token.matches('\n').count();
            }
        }
    }
    let operator = |i: Option<usize>, accept: &dyn Fn(&str) -> bool| {
        i.and_then(|i| found.get(i))
            .is_some_and(|&(_, kind, token)| kind == Lexeme::Operator && accept(token))
    };
    let joins = |token: &str| layers.contains(token);
    let binary = |i: usize| found[i].1 == Lexeme::Operator && !lexicon::unary(found[i].2);
    // The index of the bracket that closes the one opened at `open`.
    let closing = |open: usize| {
        let mut depth = 0usize;
        (open..found.len()).find(|&j| {
            match found[j].1 {
                Lexeme::Open(_) => depth += 1,
                Lexeme::Close => depth = depth.saturating_sub(1),
                _ => {}
            }
            depth == 0
        })
    };
    let Some(mut i) = found.len().checked_sub(1) else {
        return false;
    };
    loop {
        match found[i] {
            (_, Lexeme::Close, _) => {
                let mut depth = 0usize;
                loop {
                    match found[i].1 {
                        Lexeme::Close => depth += 1,
                        Lexeme::Open(_) => depth -= 1,
                        _ => {}
                    }
                    if depth == 0 {
                        break;
                    }
                    let Some(previous) = i.checked_sub(1) else {
                        return false;
                    };
                    i = previous;
                }
            }
            (_, Lexeme::Open(_) | Lexeme::Comma | Lexeme::Semicolon, _) => return false,
            (_, Lexeme::Operator, token)
                if token == "|>" || token.starts_with('%') && !joins(token) =>
            {
                return false;
            }
            (_, Lexeme::Name, name)
                if found
                    .get(i + 1)
                    .is_some_and(|next| next.1 == Lexeme::Open('('))
                    && (name == "ggplot" || layers.contains(name)) =>
            {
                let namespaced = operator(i.checked_sub(1), &|token| matches!(token, "::" | ":::"));
                let before = i.checked_sub(if namespaced { 3 } else { 1 });
                let after = closing(i + 1).map(|close| close + 1);
                if name == "ggplot" || operator(before, &joins) || operator(after, &joins) {
                    return true;
                }
            }
            _ => {}
        }
        let (row, leading) = (found[i].0, binary(i));
        let Some(previous) = i.checked_sub(1) else {
            return false;
        };
        i = previous;
        if found[i].0 != row && !leading && !binary(i) {
            return false;
        }
    }
}

fn pipe_operator(prefix: &str, native: bool, layers: &HashSet<String>) -> &'static str {
    if in_ggplot_chain(prefix, layers) {
        "+"
    } else if native {
        "|>"
    } else {
        "%>%"
    }
}

// The leading whitespace that the lines share, compared character by character. A line
// that has ended counts as a space, like RStudio's common prefix with phantom whitespace.
fn shared_indent(lines: &[&str]) -> String {
    let mut columns: Vec<_> = lines.iter().map(|line| line.chars()).collect();
    let mut indent = String::new();
    loop {
        let column: Vec<Option<char>> = columns.iter_mut().map(Iterator::next).collect();
        if column.iter().all(Option::is_none) {
            return indent;
        }
        let c = column[0].unwrap_or(' ');
        if !c.is_whitespace() || column.iter().any(|other| other.unwrap_or(' ') != c) {
            return indent;
        }
        indent.push(c);
    }
}

// Comment or uncomment the selected lines like RStudio's Comment/Uncomment Lines in an R
// file. A selection ending at the start of a later line leaves that line alone. Lines are
// uncommented only when every line from the first to the last written one starts with #,
// so a blank line inside a block comments it again. Commenting puts `# ` after the
// whitespace the written lines share, on blank lines too. A roxygen line switches the
// marker to `#'`. Uncommenting removes the marker and one whitespace character after it,
// re-indents to the shared whitespace and trims the end. Returns the replaced block, its
// new text and the new selection as byte offsets: the whole block, or on a single line the
// same columns shifted by the change.
fn toggle_comment(text: &str, start: usize, end: usize) -> (Range<usize>, String, Range<usize>) {
    let first = text[..start].rfind('\n').map_or(0, |i| i + 1);
    let single = !text[start..end].contains('\n');
    let skip_last = !single && text[..end].ends_with('\n');
    let stop = if skip_last { end - 1 } else { end };
    let last = text[stop..].find('\n').map_or(text.len(), |i| stop + i);
    let lines: Vec<&str> = text[first..last].split('\n').collect();
    let blank = |line: &&str| line.trim().is_empty();
    let written: Vec<&str> = lines.iter().copied().filter(|line| !blank(line)).collect();
    let indent = shared_indent(if written.is_empty() { &lines } else { &written });
    let from = lines.iter().position(|line| !blank(line)).unwrap_or(0);
    let to = lines
        .iter()
        .rposition(|line| !blank(line))
        .map_or(lines.len(), |i| i + 1);
    let counted = &lines[from..to];
    let comment = counted.iter().any(|line| !line.trim().starts_with('#'));
    let roxygen = counted
        .iter()
        .any(|line| line.trim().starts_with('@') || line.trim().starts_with("#'"));
    let marker = if roxygen { "#'" } else { "#" };
    let mut replaced = String::with_capacity(last - first + lines.len() * (indent.len() + 3));
    for line in &lines {
        if comment {
            let rest = line
                .char_indices()
                .nth(indent.chars().count())
                .map_or("", |(i, _)| &line[i..]);
            write!(replaced, "{indent}{marker} {rest}").unwrap();
        } else if let Some(at) = line.find(marker).filter(|_| !blank(line)) {
            let rest = &line[at + marker.len()..];
            let rest = rest.strip_prefix([' ', '\t', '\r', '\x0c']).unwrap_or(rest);
            replaced.push_str(format!("{indent}{rest}").trim_end());
        } else if !blank(line) {
            // RStudio joins such a line, as `# x` under a roxygen marker, to the next one.
            // Keeping it on its own line loses nothing.
            replaced.push_str(line);
        }
        replaced.push('\n');
    }
    replaced.pop();
    let selection = if single {
        let line = first..first + replaced.len();
        let shift = |position: usize| {
            let mut moved = (position + replaced.len())
                .saturating_sub(last - first)
                .clamp(line.start, line.end);
            while !replaced.is_char_boundary(moved - first) {
                moved -= 1;
            }
            moved
        };
        shift(start)..shift(end)
    } else {
        first..first + replaced.len() + usize::from(skip_last)
    };
    (first..last, replaced, selection)
}

// Where the caret was before each jump, like RStudio's source history. Offsets move with edits.
#[derive(Default)]
struct Trail {
    back: Vec<usize>,
    forward: Vec<usize>,
}

impl Trail {
    fn leave(&mut self, from: usize) {
        self.forward.clear();
        if self.back.last() != Some(&from) {
            self.back.push(from);
        }
    }

    // Goes one step from here and remembers here in the other direction.
    fn step(&mut self, back: bool, here: usize) -> Option<usize> {
        let (from, to) = match back {
            true => (&mut self.back, &mut self.forward),
            false => (&mut self.forward, &mut self.back),
        };
        while let Some(at) = from.pop() {
            if at != here {
                to.push(here);
                return Some(at);
            }
        }
        None
    }

    fn edited(&mut self, edit: source::Edit, follow: impl Fn(usize) -> Option<usize>) {
        for at in self.back.iter_mut().chain(&mut self.forward) {
            if *at >= edit.to {
                *at = *at + edit.end - edit.to;
            } else if *at > edit.from {
                *at = follow(*at).unwrap_or(edit.from);
            }
        }
    }
}

/// VS Code's editor.lineNumbers.
#[derive(Default, Clone, Copy, PartialEq, Debug)]
enum Numbers {
    #[default]
    On,
    Relative,
    Interval,
}

impl Numbers {
    fn named(name: &str) -> Self {
        match name {
            "relative" => Self::Relative,
            "interval" => Self::Interval,
            _ => Self::On,
        }
    }

    /// What stands beside a row. Folded rows do not count as distance.
    fn label(self, row: usize, caret: usize, rows: usize, gaps: &Gaps) -> String {
        let shown = |row: usize| row - gaps.skipped(row);
        match self {
            Self::Relative if row != caret => shown(row).abs_diff(shown(caret)).to_string(),
            Self::Interval if row != caret && !(row + 1).is_multiple_of(10) && row + 1 != rows => {
                String::new()
            }
            _ => (row + 1).to_string(),
        }
    }
}

/// Where Source rows are drawn. Chunk results make space below a row, folds hide rows and
/// word wrap gives a row more than one line.
#[derive(Default, Clone, PartialEq, Debug)]
struct Gaps {
    /// The visible row above each space and its height in pixels.
    spaces: Vec<(usize, i32)>,
    /// Separate runs of hidden rows in order.
    hidden: Vec<std::ops::Range<usize>>,
    tall: std::rc::Rc<Tall>,
}

fn latin(c: char) -> bool {
    matches!(c, 'À'..='Ö' | 'Ø'..='ö' | 'ø'..='ÿ')
}

/// Whether Chromium may break a line between two characters inside a word. The one before
/// them decides only for a hyphen, as in 2020-12 and -5.
fn breaks(earlier: char, before: char, after: char) -> bool {
    match (before, after) {
        ('-', '0'..='9') => earlier.is_ascii_alphanumeric(),
        ('-', c) if latin(c) => earlier != ' ',
        ('-', c) => !"!$),./:;?]}".contains(c),
        ('?', c) => !"!\"'),./:;?]}".contains(c),
        ('!' | '|' | '}' | '/', c) if latin(c) => true,
        (_, '(' | '<' | '[' | '{') => "!|}\"#%&)*+,.:;=>\\]~".contains(before),
        _ => false,
    }
}

/// The lines a text takes when it wraps at a number of equally wide columns, like the browser
/// breaks it. None when the text holds a character whose width or breaks this does not know,
/// such as a tab or an emoji.
fn wrapped_lines(text: &str, columns: usize) -> Option<i32> {
    let (mut lines, mut column, mut part) = (1, 0, 0);
    let mut place = |part: usize, column: &mut usize| {
        if part > 0 && *column + part > columns {
            lines += usize::from(*column > 0) + (part - 1) / columns;
            *column = (part - 1) % columns + 1;
        } else {
            *column += part;
        }
    };
    let (mut earlier, mut before) = (' ', ' ');
    for c in text.chars() {
        if c == ' ' {
            place(part, &mut column);
            part = 0;
            // Spaces hang at the end of a line and never start the next one.
            column += 1;
        } else {
            let dash = c == '–' && before == ' ';
            if !c.is_ascii_graphic() && !latin(c) && !dash || before == '–' {
                return None;
            }
            if before != ' ' && breaks(earlier, before, c) {
                place(part, &mut column);
                // A long part can leave its hyphen first on a line, where it may hold on to the next.
                if before == '-' && part > columns && column == 1 {
                    return None;
                }
                part = 0;
            }
            part += 1;
        }
        (earlier, before) = (before, c);
    }
    place(part, &mut column);
    lines.try_into().ok()
}

/// The wrapped rows in order, each with the extra lines down to and including it.
#[derive(Default, PartialEq, Eq, Debug)]
struct Tall(Vec<(usize, i32)>);

impl Tall {
    /// The extra lines above a row.
    fn above(&self, row: usize) -> i32 {
        let next = self.0.partition_point(|(tall, _)| *tall < row);
        next.checked_sub(1).map_or(0, |i| self.0[i].1)
    }

    /// Replaces the extra lines of the rows in `old`, which became `new` rows.
    fn replace(&self, old: std::ops::Range<usize>, new: usize, measured: &[(usize, i32)]) -> Self {
        let mut tall = self.0[..self.0.partition_point(|(row, _)| *row < old.start)].to_vec();
        let mut lines = tall.last().map_or(0, |(_, lines)| *lines);
        for (row, extra) in measured {
            lines += extra;
            tall.push((*row, lines));
        }
        let moved = lines - self.above(old.end);
        let rest = &self.0[self.0.partition_point(|(row, _)| *row < old.end)..];
        tall.extend(
            rest.iter()
                .map(|(row, lines)| (row - old.len() + new, lines + moved)),
        );
        Self(tall)
    }
}

impl Gaps {
    /// Whether every row is drawn where the field has it.
    fn is_empty(&self) -> bool {
        self.spaces.is_empty() && self.hidden.is_empty()
    }

    /// The space above a row.
    fn before(&self, row: usize) -> i32 {
        let above = self.spaces.iter().take_while(|(above, _)| *above < row);
        above.map(|(_, height)| height).sum()
    }

    /// The hidden rows above a row.
    fn skipped(&self, row: usize) -> usize {
        let above = self.hidden.iter().take_while(|run| run.start < row);
        above.map(|run| run.end.min(row) - run.start).sum()
    }

    /// The hidden run holding a row.
    fn hides(&self, row: usize) -> Option<&std::ops::Range<usize>> {
        self.hidden.iter().find(|run| run.contains(&row))
    }

    /// The lines above a row in the field, which knows nothing of folds.
    fn field_lines(&self, row: usize) -> i32 {
        row as i32 + self.tall.above(row)
    }

    /// The visible lines above a row.
    fn lines(&self, row: usize) -> i32 {
        let above = self.hidden.iter().take_while(|run| run.start < row);
        let hidden =
            above.map(|run| self.field_lines(run.end.min(row)) - self.field_lines(run.start));
        self.field_lines(row) - hidden.sum::<i32>()
    }

    /// The lines a row takes when it is visible.
    fn height(&self, row: usize) -> i32 {
        self.field_lines(row + 1) - self.field_lines(row)
    }

    fn top(&self, row: usize, line: i32) -> i32 {
        self.lines(row) * line + self.before(row)
    }

    /// The visible row at a height. A point in a space belongs to the nearer row.
    fn row_at(&self, y: i32, line: i32) -> usize {
        let y = y.max(0);
        let hidden: usize = self.hidden.iter().map(|run| run.len()).sum();
        // No row at the end can start higher than this.
        let (mut row, mut end) = (0, (y / line) as usize + hidden + 1);
        while end - row > 1 {
            let middle = row + (end - row) / 2;
            if self.top(middle, line) <= y {
                row = middle;
            } else {
                end = middle;
            }
        }
        let bottom = self.top(row, line) + self.height(row) * line;
        if y < bottom + (self.top(row + 1, line) - bottom) / 2 || y < bottom {
            return row;
        }
        self.hides(row + 1).map_or(row + 1, |run| run.end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Keep expressions on one line for Rscript -e on Windows. Send source as UTF-8 over stdin.
    pub(crate) fn ask_r(script: &str, text: &str) -> String {
        let rscript = std::env::var_os("R_HOME").map_or_else(
            || "Rscript".into(),
            |home| std::path::PathBuf::from(home).join("bin").join("Rscript"),
        );

        use std::io::Write;
        let mut r = std::process::Command::new(&rscript)
            .args(["--vanilla", "-e", script])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        r.stdin.take().unwrap().write_all(text.as_bytes()).unwrap();
        let output = r.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout)
            .unwrap()
            .replace("\r\n", "\n")
    }

    #[test]
    fn the_trail_goes_both_ways_and_follows_edits() {
        let mut trail = Trail::default();
        trail.leave(5);
        trail.leave(40);
        assert_eq!(trail.step(true, 90), Some(40));
        assert_eq!(trail.step(true, 40), Some(5));
        assert_eq!(trail.step(true, 5), None);
        // Three characters replace 10..20. A place inside them moves to their start.
        let edit = source::Edit {
            from: 10,
            to: 20,
            end: 13,
        };
        trail.edited(edit, |_| None);
        assert_eq!(trail.step(false, 5), Some(33));
        trail.leave(33);
        assert_eq!(trail.step(false, 60), None);
    }

    #[test]
    fn line_numbers_count_from_the_caret_or_show_every_tenth() {
        let gaps = Gaps {
            hidden: Vec::from([2..5; 1]),
            ..Default::default()
        };
        let label = |numbers: Numbers, row| numbers.label(row, 6, 13, &gaps);
        assert_eq!(
            [0, 1, 5, 6, 7].map(|r| label(Numbers::Relative, r)),
            ["3", "2", "1", "7", "1"]
        );
        assert_eq!(
            [0, 6, 9, 12].map(|r| label(Numbers::Interval, r)),
            ["", "7", "10", "13"]
        );
        assert_eq!(label(Numbers::named("on"), 3), "4");
    }

    #[test]
    fn plain_text_wraps_like_the_browser() {
        let lines = |text| wrapped_lines(text, 10);
        assert_eq!(lines(""), Some(1));
        assert_eq!(lines("ærø: x, (y)"), Some(2));
        assert_eq!(lines("tibogstave   nu"), Some(2));
        // A long word starts on its own line and fills the lines after it.
        assert_eq!(lines("og enogtyvebogstaverlang"), Some(4));
        assert_eq!(lines("tyvebogstaverialt.kk"), Some(2));
        // A hyphen ends a part, but a sign before a number stays with it.
        assert_eq!(
            [lines("enogtyve-to"), lines("12345678 -5")],
            [Some(2), Some(2)]
        );
        assert_eq!(
            [lines("abc 2020-12"), lines("mean(x)[1:2]")],
            [Some(2), Some(2)]
        );
        assert_eq!(lines("ti tegn – ja"), Some(2));
        assert_eq!(lines("-ærøognogle"), Some(2));
        for text in ["\tx", "🌊", "1–2", "漢", "tibogstave-x"] {
            assert_eq!(lines(text), None, "{text}");
        }
    }

    #[test]
    fn wrapped_rows_keep_rows_and_heights_consistent() {
        // Row 1 has 3 lines, row 4 has 2 and row 6, which is folded, has 5.
        let tall = Tall(vec![(1, 2), (4, 3), (6, 7)]);
        let gaps = Gaps {
            spaces: vec![(4, 100)],
            hidden: Vec::from([6..8; 1]),
            tall: tall.into(),
        };
        let visible = [0, 1, 2, 3, 4, 5, 8, 9];
        assert_eq!(
            visible.map(|row| gaps.top(row, 20)),
            [0, 20, 80, 100, 120, 260, 280, 300]
        );
        assert_eq!([1, 2, 4].map(|row| gaps.height(row)), [3, 1, 2]);
        assert_eq!((gaps.field_lines(8), gaps.lines(8)), (15, 9));
        for row in visible {
            let top = gaps.top(row, 20);
            let bottom = top + gaps.height(row) * 20 - 1;
            assert_eq!([top, bottom].map(|y| gaps.row_at(y, 20)), [row, row]);
        }
        assert_eq!([170, 230].map(|y| gaps.row_at(y, 20)), [4, 5]);
        // Rows 1 and 2 become one wrapped row, then two rows without any.
        let one = gaps.tall.replace(1..3, 1, &[(1, 4)]);
        assert_eq!(one, Tall(vec![(1, 4), (3, 5), (5, 9)]));
        assert_eq!(one.replace(1..2, 2, &[]), Tall(vec![(4, 1), (6, 5)]));
    }

    #[test]
    fn gaps_keep_rows_and_heights_consistent() {
        let gaps = Gaps {
            spaces: vec![(2, 100), (4, 30)],
            ..Default::default()
        };
        assert_eq!(
            [0, 2, 3, 4, 5].map(|row| gaps.before(row)),
            [0, 0, 100, 100, 130]
        );
        for row in 0..9 {
            let top = row as i32 * 20 + gaps.before(row);
            assert_eq!(
                (gaps.row_at(top, 20), gaps.row_at(top + 19, 20)),
                (row, row)
            );
        }
        assert_eq!((gaps.row_at(60, 20), gaps.row_at(110, 20)), (2, 3));
        assert_eq!(
            (gaps.row_at(-5, 20), Gaps::default().row_at(45, 20)),
            (0, 2)
        );
        let folded = Gaps {
            spaces: vec![(2, 100), (9, 30)],
            hidden: vec![1..2, 5..8],
            ..Default::default()
        };
        let visible = [0, 2, 3, 4, 8, 9, 10, 11];
        assert_eq!(
            visible.map(|row| folded.top(row, 20)),
            [0, 20, 140, 160, 180, 200, 250, 270]
        );
        for row in visible {
            let top = folded.top(row, 20);
            assert_eq!([top, top + 19].map(|y| folded.row_at(y, 20)), [row, row]);
        }
        assert_eq!(
            (folded.is_empty(), Gaps::default().is_empty()),
            (false, true)
        );
        assert_eq!((folded.hides(6), folded.hides(8)), (Some(&(5..8)), None));
        // Hidden rows lie where the next visible one does.
        assert_eq!(folded.top(6, 20), folded.top(8, 20));
    }
    #[test]
    fn sizes_convert_between_units_at_the_resolution() {
        for unit in ["px", "in", "cm"] {
            assert_eq!(Unit::parse(unit).name(), unit);
        }
        assert_eq!(show(1200, Unit::In, 150), "8");
        assert_eq!(show(800, Unit::In, 150), "5.33");
        assert_eq!(show(2480, Unit::Cm, 300), "21");
        assert_eq!(pixels("5,33", Unit::In, 150), Some(800));
        assert_eq!(pixels("21", Unit::Cm, 300), Some(2480));
        assert_eq!(pixels("0", Unit::Px, 96), None);
        assert_eq!(pixels("1e9", Unit::Px, 96), None);
        assert_eq!(other_side(1200, 1.5, true), 800);
        assert_eq!(other_side(800, 1.5, false), 1200);
    }

    #[test]
    fn a_new_format_keeps_the_typed_name() {
        assert_eq!(rename("residuals.png", "pdf"), "residuals.pdf");
        assert_eq!(rename("figur.1", "jpeg"), "figur.jpg");
        assert_eq!(rename("", "tiff"), "Rplot.tif");
        assert_eq!(rename(".png", "svg"), "Rplot.svg");
    }
    #[test]
    fn plot_theme_reads_only_opaque_computed_colours() {
        assert_eq!(css_rgb("rgb(30, 30, 30)"), Some(0x1e1e1e));
        assert_eq!(css_rgb("rgba(255, 0, 16, 1)"), Some(0xff0010));
        assert_eq!(css_rgb("rgba(0, 0, 0, 0)"), None);
        assert_eq!(css_rgb("color(srgb 0.1 0.1 0.1)"), None);
    }
    #[test]
    fn working_directory_uses_r_home_shorthand() {
        let home = Some("C:/Users/Ana/Documents");
        assert_eq!(short_path("C:/Users/Ana/Documents", home), "~");
        assert_eq!(
            short_path("C:/Users/Ana/Documents/motor trends", home),
            "~/motor trends"
        );
        assert_eq!(
            short_path("C:/Users/Ana/Documents2", home),
            "C:/Users/Ana/Documents2"
        );
        assert_eq!(short_path("c:/Users/Ana/Documents/x", home), "~/x");
        assert_eq!(
            short_path("d:/Users/Ana/Documents", home),
            "d:/Users/Ana/Documents"
        );
        assert_eq!(short_path("/home/Ana", Some("/home/ana")), "/home/Ana");
        assert_eq!(short_path("/home/ana", Some("/home/ana/")), "~");
        assert_eq!(short_path("/home/ana/æøå", Some("/home/ana/")), "~/æøå");
        assert_eq!(short_path("/srv", None), "/srv");
        assert_eq!(short_path("/", Some("/")), "/");
    }
    #[test]
    fn values_use_rstudio_type_abbreviations() {
        assert_eq!(r_type("integer", Some(100)), "int [1:100]");
        assert_eq!(r_type("character", Some(1)), "chr");
        assert_eq!(r_type("double", Some(0)), "num(0)");
        assert_eq!(r_type("factor", None), "fct");
        assert_eq!(r_type("Date", None), "Date");
        assert_eq!(r_type("list", Some(5)), "List of 5");
        assert_eq!(r_type("list", Some(0)), "List of 0");
        assert_eq!(r_type("list", None), "list");
        assert_eq!(r_type("environment", Some(3)), "env [3]");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(7208), "7.0 KB");
        assert_eq!(format_bytes(20_001_040), "19.1 MB");
        assert_eq!(format_bytes(2_147_483_648), "2.0 GB");
    }
    #[test]
    fn new_commands_keep_the_recalled_position_until_prompt_submission() {
        assert_eq!(history_cursor(2, 3, false), 2);
        assert_eq!(history_cursor(2, 150, false), 2);
        assert_eq!(history_cursor(150, 150, false), 151);
        assert_eq!(history_cursor(3, 3, false), 4);
        assert_eq!(history_cursor(2, 3, true), 4);
        assert_eq!(history_cursor(2, 150, true), 151);
    }
    #[test]
    fn matches_observed_rstudio_cursor_and_utf16_selection() {
        let text = include_str!("../../fixtures/muscle.R").replace("\r\n", "\n");
        let (first, next) = execution(&text, 0, 0, true);
        assert_eq!(&text[first], "x <- 1:4");
        assert_eq!(next, Some(10));
        let (second, next) = execution(&text, 10, 10, true);
        assert!(text[second].ends_with("mean(x)"));
        let plot = next.unwrap();
        let (range, next) = execution(&text, plot, plot, false);
        assert_eq!((&text[range], next), ("plot(x)", None));
        let unicode = "🐧 ø <- 1";
        let (range, next) = execution(unicode, 3, 4, true);
        assert_eq!((&unicode[range], next), ("ø", None));
    }
    #[test]
    fn run_takes_the_whole_statement_at_the_cursor() {
        let run = |text: &str, at: &str| {
            let at = text.find(at).unwrap() as u32;
            text[execution(text, at, at, true).0].to_owned()
        };
        let call = "df <- data.frame(\n  x = 1:3, # )\n\n  y = \"(\"\n)";
        let text = format!("a\n{call}\nb");
        for at in ["df", "x =", "y =", ")\nb"] {
            assert_eq!(run(&text, at), call);
        }
        assert_eq!(run(&text, "b"), "b");
        let pipe = "df |>\n  # keep\n  filter(x > 1) %>%\n  nrow()";
        assert_eq!(run(&format!("{pipe}\nz"), "nrow"), pipe);
        let function = "f <- function(x)\n{\n  y <- x +\n    1\n  if (y) {\n    g(y)\n  } else {\n    h()\n  }\n}";
        assert_eq!(run(function, "f <-"), function);
        assert_eq!(run(function, "}\n}"), run(function, "if (y)"));
        assert!(run(function, "if (y)").ends_with("h()\n  }"));
        assert_eq!(run(function, "1"), "  y <- x +\n    1");
        assert_eq!(run(function, "g(y)"), "    g(y)");
        let raw = "s <- r\"-(a\n\")-\"\nt";
        assert_eq!(run(raw, "\")"), &raw[..raw.len() - 2]);
        assert_eq!(run("f(\nx\ny", "f"), "f(");
    }
    #[test]
    fn source_text_cannot_inject_markup() {
        let html = highlight("x <- '<svg>' # </span><script>&");
        assert!(html.contains("&lt;svg&gt;"));
        assert!(!html.contains("<script>"));
    }
    #[test]
    fn scroll_tracks_preserve_native_steps_and_reach_the_last_item() {
        let total = i32::MAX as usize;
        for unit in [22, 88] {
            let mut track = ScrollTrack::default();
            assert_eq!(track.follow(44, 24, unit, total), 44);
            assert_eq!(track.follow(944, 24, unit, total), 944);
            assert_eq!(track.origin, 0);
            let height = 317;
            let end = ScrollTrack::extent(total, unit) - height;
            for pos in (0..30_000).step_by(44) {
                assert_eq!(track.follow(pos, height, unit, total), pos);
                assert_eq!(track.origin, 0);
            }
            let middle = track.follow(end / 2, height, unit, total);
            let first = track.origin + middle / unit;
            assert!((total / 3..2 * (total / 3)).contains(&first));
            let next = track.follow(middle + unit, height, unit, total);
            assert_eq!(track.origin + next / unit, first + 1);
            let top = track.seek(1_234_567, height, unit, total);
            let offset = track.follow(top, height, unit, total);
            assert_eq!(track.origin + offset / unit, 1_234_567);
            let bottom = track.follow(end - 1, height, unit, total);
            assert_eq!(track.origin + (bottom + height) / unit, total);
            assert_eq!(track.follow(0, height, unit, total), 0);
            assert_eq!(track.origin, 0);
        }
    }

    #[test]
    fn table_windows_follow_scrolling_and_stop_at_the_edges() {
        assert_eq!(next_window(0..20, 0..100, 100, 1000), None);
        assert_eq!(next_window(55..75, 0..100, 100, 1000), Some(27));
        assert_eq!(next_window(53..73, 27..127, 100, 1000), None);
        assert_eq!(next_window(52..72, 27..127, 100, 1000), Some(0));
        assert_eq!(next_window(980..1000, 35..135, 100, 1000), Some(900));
        assert_eq!(next_window(985..1005, 900..1000, 100, 1000), None);
        assert_eq!(next_window(0..20, 0..4, 100, 4), None);
        assert_eq!(next_window(0..20, 0..0, 100, 0), None);
        assert_eq!(next_window(0..150, 0..100, 100, 1000), None);
    }
    #[test]
    fn html_is_escaped_and_quoted_names_end_at_their_backtick() {
        assert_eq!(escape(r#"a"b'c<d>&"#), "a&quot;b&#39;c&lt;d&gt;&amp;");
        assert!(quoted("r`(not raw)`").is_none());
        assert!(quoted("r\"(raw)\"").is_some());
        let multiline = "`a\nb`";
        assert_eq!(
            paint_tokens(multiline, 3..multiline.len(), None),
            "<span class=\"s\">b`</span>"
        );
    }
    #[test]
    fn help_finds_the_topic_under_the_cursor() {
        let text = "🐧 y <- stats::lm(data.frame(x))";
        assert_eq!(topic_at(text, 15), "stats::lm");
        assert_eq!(split_topic("stats::lm"), (Some("stats"), "lm"));
        assert_eq!(topic_at(text, 20), "data.frame");
        assert_eq!(topic_at(text, 6), "");
        assert_eq!(split_topic("lm"), (None, "lm"));
    }
    #[test]
    fn help_links_stay_inside_r_documentation() {
        assert_eq!(
            help_link("stats", "../../base/help/%5B.data.frame"),
            Some(HelpLink::Topic("base", "%5B.data.frame"))
        );
        assert_eq!(
            help_link("base", "../help/strptime"),
            Some(HelpLink::Topic("base", "strptime"))
        );
        assert_eq!(
            help_link("stats", "00Index.html"),
            Some(HelpLink::Topic("stats", ""))
        );
        assert_eq!(
            help_link("stats", "../../grid/help/00Index.html"),
            Some(HelpLink::Topic("grid", ""))
        );
        assert_eq!(
            help_link("grid", "../vignette/grid"),
            Some(HelpLink::Vignette("grid", "grid"))
        );
        assert_eq!(
            help_link("stats", "../../jsonlite/vignette/json-apis"),
            Some(HelpLink::Vignette("jsonlite", "json-apis"))
        );
        assert_eq!(help_link("stats", "../doc/Sweave.pdf"), None);
        assert_eq!(help_link("stats", "javascript:alert(1)"), None);
    }
    #[test]
    fn operators_get_rstudio_spacing() {
        assert_eq!(operator_insertion("x", false, "<-"), " <- ");
        assert_eq!(operator_insertion("x ", false, "<-"), "<- ");
        assert_eq!(operator_insertion("a\n", false, "|>"), "|> ");
        assert_eq!(operator_insertion("", false, "<-"), "<- ");
        assert_eq!(operator_insertion("", true, "<-"), " <- ");
        assert_eq!(operator_insertion("a\n", true, "<-"), " <- ");
        assert_eq!(operator_insertion("y\t", true, "%>%"), "%>% ");
        assert_eq!(operator_insertion("ø", false, "<-"), " <- ");
    }
    #[test]
    fn pipes_become_plus_inside_a_ggplot_chain_only() {
        let layers = [
            "ggplot",
            "geom_point",
            "labs",
            "theme_bw",
            "theme_minimal",
            "theme_set",
            "+",
            "&",
            "%+%",
        ]
        .map(String::from)
        .into();
        let pipe = |text: &str| pipe_operator(text, true, &layers);
        assert_eq!(pipe("ggplot(df, aes(x, y))"), "+");
        assert_eq!(
            pipe("ggplot(df) +\n  geom_point() +\n  # note\n  labs(x = \"(\")"),
            "+"
        );
        assert_eq!(pipe("p <- ggplot2::ggplot(df)"), "+");
        assert_eq!(pipe("df |> ggplot(aes(x))"), "+");
        assert_eq!(pipe("ggplot(df) |> print()"), "|>");
        assert_eq!(pipe("ggplot(df, aes(x"), "|>");
        assert_eq!(pipe("ggplot(df);\nx"), "|>");
        assert_eq!(pipe("ggplot(df)\nx"), "|>");
        assert_eq!(pipe("theme_set(theme_bw())"), "|>");
        assert_eq!(pipe("ggplot(df) %>% print()"), "|>");
        assert_eq!(pipe("ggplot(df) %+% other"), "+");
        assert_eq!(pipe("y %>% labs()"), "|>");
        assert_eq!(pipe("ggplot(df)\n\\(x) x"), "|>");
        // Other names than ggplot need a + or & joining them to a plot.
        assert_eq!(pipe("theme_minimal()"), "|>");
        assert_eq!(pipe("x <- scale_data(df)"), "|>");
        assert_eq!(pipe("p + theme_minimal()"), "+");
        assert_eq!(pipe("p & ggplot2::theme_bw()"), "+");
        assert_eq!(pipe("geom_point() + p"), "+");
        assert_eq!(pipe("a + scale_data(df)"), "|>");
        // Before R has loaded ggplot2, only ggplot() itself is known.
        assert_eq!(
            pipe_operator("ggplot(df) + geom_x()", true, &HashSet::new()),
            "+"
        );
        assert_eq!(
            pipe_operator("p + geom_point()", true, &HashSet::new()),
            "|>"
        );
        assert_eq!(pipe("geom_point"), "|>");
        assert_eq!(pipe("f(ggplot(df))"), "|>");
        assert_eq!(pipe("list(p = ggplot(df), data = x"), "|>");
        assert_eq!(pipe("list(\n  ggplot(df),\n  x)"), "|>");
        assert_eq!(pipe("x <- \"ggplot(\n\"; y"), "|>");
        assert_eq!(pipe(""), "|>");
        assert_eq!(pipe_operator("mtcars", false, &layers), "%>%");
        assert_eq!(pipe("ø <- ggplot(df)"), "+");
    }
    #[test]
    fn code_splits_into_the_tokens_of_r() {
        const CODE: &str = r####"1e-5; 1E+5L; .5e-3; 1.e-2; 1e-5i; 0x1p-3; 0x1.8P+2; 0x1e-5; 0xFFL; 100000L; 2i; a1e-5; 1-2; x-1
r"(a"b)"; R"---(x)--)---"; r'[#]'; "a\"b#"; '%'; `a b` <- 1; "to
linjer"; "🐧 æ"
æ.1 <- function(x, ...) if (!x) -..1^2 else ~y; målinger$antal@x; a::b; a:::b; ?hjælp
a%in%b; a %||% b; a%%b; a%/%b; 5->x; 6->>y; a<-b; a< -b; a<=b; a!=b; a==b&&c||d|e&f; x[[1]][2]; x[y[1]]
b |> f(y = _); (\(x) x + 1)(2); { TRUE; NULL }; repeat break # slut
a := b; for (i in 1:3) next; while (FALSE) NA_character_
"####;
        // One line without double quotes, since Rscript on Windows splits anything else.
        let script = "d <- utils::getParseData(parse(text = readLines(file('stdin'), encoding = 'UTF-8'), keep.source = TRUE)); \
            d <- d[d$terminal & d$token != 'COMMENT', ]; d <- d[order(d$line1, d$col1), ]; \
            cat(enc2utf8(paste0(d$token, '\\x1e', utils::getParseText(d, d$id))), sep = '\\x1f')";
        let mut texts = vec![CODE.to_owned()];
        for file in ["session", "knit", "preview", "parameters", "reference"] {
            let path = format!("{}/../runtime/src/{file}.R", env!("CARGO_MANIFEST_DIR"));
            texts.push(std::fs::read_to_string(path).unwrap().replace("\r\n", "\n"));
        }
        for text in texts {
            let tokens = ask_r(script, &text);
            // R calls TRUE and NA numbers too, which are words here.
            let tokens = tokens.split('\x1f').flat_map(|token| {
                let (kind, token) = token.split_once('\x1e').unwrap();
                let number = kind == "NUM_CONST" && !token.starts_with(char::is_alphabetic);
                // Source opens [[ as two brackets, like R closes them.
                let twice = token == "[[";
                let first = if twice { "[" } else { token };
                [
                    Some((first, number, kind == "STR_CONST")),
                    twice.then_some(("[", false, false)),
                ]
            });
            let ours = lex(&text)
                .filter(|(_, kind)| {
                    !matches!(kind, Lexeme::Space | Lexeme::Newline | Lexeme::Comment)
                })
                .map(|(range, kind)| (&text[range], kind == Lexeme::Number, kind == Lexeme::Text));
            for (r, ours) in std::iter::zip(
                tokens.flatten().map(Some).chain([None]),
                ours.map(Some).chain([None]),
            ) {
                assert_eq!(ours, r);
            }
        }
    }

    #[test]
    fn comment_lines_toggle_like_rstudio() {
        let toggle = |text: &str, start: usize, end: usize| {
            let (block, replaced, selection) = toggle_comment(text, start, end);
            let mut result = text.to_owned();
            result.replace_range(block, &replaced);
            (result, selection)
        };
        // The caret line only, and the caret moves with the text.
        assert_eq!(
            toggle("a\nx <- 1\nb", 2, 2),
            ("a\n# x <- 1\nb".into(), 4..4)
        );
        assert_eq!(
            toggle("a\n# x <- 1\nb", 4, 4),
            ("a\nx <- 1\nb".into(), 2..2)
        );
        // Shared whitespace, a blank line commented too, a selection ending at a line start
        // left alone, and the whole block selected afterwards.
        let text = "if (a) {\n    f()\n\n  g()\n}\nz";
        let (commented, selection) = toggle(text, 9, 24);
        assert_eq!(commented, "if (a) {\n  #   f()\n  # \n  # g()\n}\nz");
        assert_eq!(selection, 9..32);
        assert_eq!(toggle(&commented, 9, 32), (text.into(), 9..24));
        // A blank or uncommented line inside a block comments every line again.
        assert_eq!(toggle("# a\n\n# b", 0, 8).0, "# # a\n# \n# # b");
        assert_eq!(toggle("# a\nb", 0, 5).0, "# # a\n# b");
        // Roxygen lines keep their #' marker both ways.
        assert_eq!(toggle("#' @param x\n#' value", 0, 20).0, "@param x\nvalue");
        assert_eq!(toggle("@param x", 0, 0).0, "#' @param x");
        assert_eq!(toggle("#' a\n# b", 0, 8).0, "a\n# b");
        // Exact indents, tabs and Unicode spaces are kept, not rounded. Uncommenting removes
        // one space and re-indents to the shared whitespace.
        assert_eq!(toggle("   ø", 0, 0).0, "   # ø");
        assert_eq!(toggle("\tx\n  y", 0, 6).0, "# \tx\n#   y");
        assert_eq!(toggle("\u{3000}x", 0, 0).0, "\u{3000}# x");
        assert_eq!(toggle("#  x", 0, 0).0, " x");
        assert_eq!(toggle("  # a\n    # b", 0, 12).0, "  a\n  b");
        assert_eq!(toggle("# x   ", 6, 6), ("x".into(), 1..1));
        // A caret inside the removed marker stays at the line start.
        assert_eq!(toggle("a\n# x", 3, 3), ("a\nx".into(), 2..2));
        assert_eq!(toggle("", 0, 0), ("# ".into(), 2..2));
    }
    #[test]
    fn edits_use_document_offsets() {
        let mut source = source::Source::default();
        source.update("🐧\r\nø <- 1abc".into());
        let edit = source.update("🐧\r\nå <- 1abc".into()).unwrap();
        assert_eq!((edit.from, edit.to, source.inserted(edit)), (4, 5, "å"));
        let edit = source.update("🐧\r\nå <- 1".into()).unwrap();
        assert_eq!((edit.from, edit.to, source.inserted(edit)), (10, 13, ""));
    }
}
