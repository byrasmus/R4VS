#![forbid(unsafe_code)]
#![cfg(any(test, target_arch = "wasm32"))]

#[cfg(target_arch = "wasm32")]
mod help;
#[cfg(target_arch = "wasm32")]
mod ui;

use std::fmt::Write;
use std::ops::Range;

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('\'', "&#39;")
}

// The length of the string or quoted name at the start of text. Raw strings are r"(...)".
fn quoted(text: &str) -> Option<usize> {
    let body = text.strip_prefix(['r', 'R']).unwrap_or(text);
    let quote = body.chars().next().filter(|c| "\"'`".contains(*c))?;
    let inner = &body[1..];
    if body.len() < text.len() {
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

// Lightweight visual tokens only. R owns parsing and evaluation.
fn highlight(mut text: &str) -> String {
    let mut html = String::with_capacity(text.len());
    while let Some(first) = text.chars().next() {
        let mut end = first.len_utf8();
        let style = match first {
            '#' => {
                end = text.find('\n').unwrap_or(text.len());
                "c"
            }
            _ if let Some(length) = quoted(text) => {
                end = length;
                "s"
            }
            ch if ch.is_alphanumeric() || ch == '.' || ch == '_' => {
                end = text
                    .find(|c: char| !c.is_alphanumeric() && !matches!(c, '.' | '_'))
                    .unwrap_or(text.len());
                match &text[..end] {
                    "if" | "else" | "for" | "while" | "function" | "return" | "TRUE" | "FALSE"
                    | "NULL" | "NA" => "k",
                    _ if ch.is_ascii_digit() => "n",
                    _ if text[end..].trim_start().starts_with('(') => "f",
                    _ => "",
                }
            }
            '<' | '>' | '-' | '=' | '~' | '|' | '+' | '%' | '$' => "k",
            _ => "",
        };
        let token = &text[..end];
        if !style.is_empty() {
            write!(html, "<span class=\"{style}\">{}</span>", escape(token)).unwrap();
        } else if first == '&' {
            html.push_str("&amp;")
        } else {
            html.push_str(token)
        }
        text = &text[end..];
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
        (len + 1).min(HISTORY_LIMIT)
    } else {
        cursor.saturating_sub(usize::from(len == HISTORY_LIMIT))
    }
}

const HISTORY_LIMIT: usize = 100;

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
    let mut at = 0;
    while let Some(first) = text[at..].chars().next() {
        let rest = &text[at..];
        let row = lines.len() - 1;
        let mut length = first.len_utf8();
        match first {
            '\n' => {
                blank = true;
                lines.push(Line {
                    start: at + 1,
                    depth: open.len(),
                    joined: unfinished || matches!(open.last(), Some(('(' | '[', ..))),
                    closes: None,
                });
            }
            '#' => length = rest.find('\n').unwrap_or(rest.len()),
            c if c.is_whitespace() => {}
            _ => {
                let starts = std::mem::replace(&mut blank, false);
                let keyword = std::mem::take(&mut header);
                unfinished = false;
                match first {
                    _ if let Some(end) = quoted(rest) => {
                        length = end;
                        for (i, _) in rest[..end].match_indices('\n') {
                            lines.push(Line {
                                start: at + i + 1,
                                depth: open.len(),
                                joined: true,
                                closes: None,
                            });
                        }
                    }
                    '(' | '[' | '{' => open.push((first, row, keyword)),
                    ')' | ']' | '}' => {
                        if let Some((_, opened, condition)) = open.pop() {
                            unfinished = condition;
                            lines[row].closes = starts.then_some(opened);
                        }
                    }
                    '%' => {
                        let line = rest[1..].split('\n').next().unwrap_or_default();
                        length = line.find('%').map_or(1, |i| i + 2);
                        unfinished = true;
                    }
                    c if c.is_alphanumeric() || matches!(c, '.' | '_') => {
                        length = rest
                            .find(|c: char| !c.is_alphanumeric() && !matches!(c, '.' | '_'))
                            .unwrap_or(rest.len());
                        let word = &rest[..length];
                        header = matches!(word, "if" | "for" | "while" | "function");
                        unfinished = header || matches!(word, "else" | "repeat");
                        lines[row].joined |= starts && word == "else";
                    }
                    '\\' => (header, unfinished) = (true, true),
                    c => unfinished = !matches!(c, ';' | ','),
                }
            }
        }
        at += length;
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

fn execution(text: &str, start: u32, end: u32, advance: bool) -> (&str, Option<u32>) {
    let cursor = byte_at_utf16(text, start);
    if start != end {
        return (&text[cursor..byte_at_utf16(text, end)], None);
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
        &text[first..last],
        (advance && last < text.len()).then(|| text[..next].encode_utf16().count() as u32),
    )
}

fn view_call(name: &str) -> String {
    let syntactic = name.starts_with(|c: char| c.is_alphabetic() || c == '.')
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '.' | '_'));
    if syntactic {
        format!("View({name})")
    } else {
        let name = name.replace('\\', "\\\\").replace('`', "\\`");
        format!("View(`{name}`)")
    }
}

// Picks the start of the next loaded window, or None while the loaded one still covers
// the visible range and a margin. All values count rows or columns.
fn next_window(
    visible: Range<usize>,
    margin: usize,
    loaded: Range<usize>,
    size: usize,
    total: usize,
) -> Option<usize> {
    let end = visible.end.min(total);
    let first = visible.start.saturating_sub(margin);
    let last = (end + margin).min(total);
    if loaded.start <= first && last <= loaded.end {
        return None;
    }
    let spare = size.saturating_sub(end.saturating_sub(visible.start));
    let start = visible
        .start
        .saturating_sub(spare / 2)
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

// Rd2HTML links to ../../package/help/topic, ../help/topic or its own 00Index.html.
// The topic is still URL encoded.
fn help_link<'a>(package: &'a str, href: &'a str) -> Option<(&'a str, &'a str)> {
    if href == "00Index.html" {
        return Some((package, ""));
    }
    if let Some(topic) = href.strip_prefix("../help/") {
        return Some((package, topic));
    }
    href.strip_prefix("../../")?.split_once("/help/")
}

fn change<'a>(old: &str, new: &'a str) -> (usize, usize, &'a str) {
    let equal = |(a, b): &(char, char)| a == b;
    let prefix: usize = old
        .chars()
        .zip(new.chars())
        .take_while(equal)
        .map(|(c, _)| c.len_utf8())
        .sum();
    let suffix: usize = old[prefix..]
        .chars()
        .rev()
        .zip(new[prefix..].chars().rev())
        .take_while(equal)
        .map(|(c, _)| c.len_utf8())
        .sum();
    (
        old[..prefix].encode_utf16().count(),
        old[..old.len() - suffix].encode_utf16().count(),
        &new[prefix..new.len() - suffix],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn new_commands_keep_the_recalled_position_until_prompt_submission() {
        assert_eq!(history_cursor(2, 3, false), 2);
        assert_eq!(history_cursor(2, HISTORY_LIMIT, false), 1);
        assert_eq!(history_cursor(0, HISTORY_LIMIT, false), 0);
        assert_eq!(history_cursor(3, 3, false), 4);
        assert_eq!(history_cursor(2, 3, true), 4);
    }
    #[test]
    fn matches_observed_rstudio_cursor_and_utf16_selection() {
        let text = include_str!("../../fixtures/muscle.R").replace("\r\n", "\n");
        let (first, next) = execution(&text, 0, 0, true);
        assert_eq!(first, "x <- 1:4");
        assert_eq!(next, Some(10));
        let (second, next) = execution(&text, 10, 10, true);
        assert!(second.ends_with("mean(x)"));
        let plot = next.unwrap();
        assert_eq!(execution(&text, plot, plot, false), ("plot(x)", None));
        assert_eq!(execution("🐧 ø <- 1", 3, 4, true), ("ø", None));
    }
    #[test]
    fn run_takes_the_whole_statement_at_the_cursor() {
        let run = |text: &str, at: &str| {
            let at = text.find(at).unwrap() as u32;
            execution(text, at, at, true).0.to_owned()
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
    fn table_windows_follow_scrolling_and_stop_at_the_edges() {
        assert_eq!(next_window(0..20, 10, 0..100, 100, 1000), None);
        assert_eq!(next_window(75..95, 10, 0..100, 100, 1000), Some(35));
        assert_eq!(next_window(980..1000, 10, 35..135, 100, 1000), Some(900));
        assert_eq!(next_window(985..1005, 10, 900..1000, 100, 1000), None);
        assert_eq!(next_window(0..20, 10, 0..4, 100, 4), None);
        assert_eq!(next_window(0..20, 10, 0..0, 100, 0), None);
        assert_eq!(next_window(0..150, 10, 0..100, 100, 1000), None);
    }
    #[test]
    fn viewed_names_cannot_escape_the_call() {
        assert_eq!(view_call("målinger.2026"), "View(målinger.2026)");
        assert_eq!(view_call("my df"), "View(`my df`)");
        assert_eq!(view_call("a`); q(); (`\\"), "View(`a\\`); q(); (\\`\\\\`)");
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
            Some(("base", "%5B.data.frame"))
        );
        assert_eq!(
            help_link("base", "../help/strptime"),
            Some(("base", "strptime"))
        );
        assert_eq!(help_link("stats", "00Index.html"), Some(("stats", "")));
        assert_eq!(help_link("stats", "../doc/Sweave.pdf"), None);
        assert_eq!(help_link("stats", "javascript:alert(1)"), None);
    }
    #[test]
    fn edits_use_document_offsets() {
        assert_eq!(change("🐧\r\nø <- 1", "🐧\r\nå <- 1"), (4, 5, "å"));
    }
}
