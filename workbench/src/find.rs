//! Find and replace helpers for Source. Actual matching runs in the browser's Unicode
//! `RegExp` engine so plain and regular-expression searches share one case-folding and
//! word-boundary implementation (Unicode Simple Case Folding, matching RStudio and VS Code).
use std::ops::Range;

#[derive(Default, Clone, PartialEq, Eq)]
pub struct Query {
    pub needle: String,
    pub case: bool,
    pub word: bool,
    pub regex: bool,
}

/// Patterns and scan options for the browser's `RegExp` engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Compiled {
    pub pattern: String,
    /// Legacy non-Unicode fallback when a user regex uses escapes `/u` rejects (such as `\-`).
    pub fallback: Option<String>,
    pub ignore_case: bool,
    /// Stay within each line unless a regex explicitly names `\n`.
    pub per_line: bool,
}

fn in_word(c: Option<char>) -> bool {
    c.is_some_and(|c| c.is_alphanumeric() || c == '_')
}

impl Query {
    /// Builds the `RegExp` pattern for this query, or `None` when the search text is empty.
    pub fn compile(&self) -> Option<Compiled> {
        if self.needle.is_empty() {
            return None;
        }
        let ignore_case = !self.case;
        if !self.regex {
            let escaped = literal(&self.needle);
            // Like RStudio, a sign at the edge of a literal needle needs no word boundary.
            let left = if self.word && in_word(self.needle.chars().next()) {
                r"(?<![\p{L}\p{N}_])"
            } else {
                ""
            };
            let right = if self.word && in_word(self.needle.chars().next_back()) {
                r"(?![\p{L}\p{N}_])"
            } else {
                ""
            };
            return Some(Compiled {
                pattern: format!("{left}{escaped}{right}"),
                fallback: None,
                ignore_case,
                per_line: false,
            });
        }
        let needle = &self.needle;
        let pattern = if self.word {
            // \b does not know æ, ø and å.
            format!(r"(?<![\p{{L}}\p{{N}}_])(?:{needle})(?![\p{{L}}\p{{N}}_])")
        } else {
            needle.clone()
        };
        let fallback = Some(if self.word {
            format!(r"\b(?:{needle})\b")
        } else {
            needle.clone()
        });
        Some(Compiled {
            pattern,
            fallback,
            ignore_case,
            per_line: !crosses_lines(needle),
        })
    }
}

/// Converts sorted, non-overlapping, non-empty UTF-16 `(start, end)` pairs into UTF-8 byte ranges
/// into `text`. Returns `None` if `units` has odd length or violates ordering or char boundaries.
pub fn utf16_ranges(text: &str, units: &[u32], ascii: bool) -> Option<Vec<Range<usize>>> {
    debug_assert!(!ascii || text.is_ascii());
    let (pairs, remainder) = units.as_chunks::<2>();
    if !remainder.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(pairs.len());
    if ascii {
        let mut prev = 0usize;
        for &[start, end] in pairs {
            let (start, end) = (start as usize, end as usize);
            if start < prev || start >= end || end > text.len() {
                return None;
            }
            prev = end;
            out.push(start..end);
        }
        return Some(out);
    }
    let mut chars = text.char_indices();
    let mut utf16 = 0;
    let mut next_byte = |target: u32| -> Option<usize> {
        while utf16 < target {
            utf16 += chars.next()?.1.len_utf16() as u32;
        }
        (utf16 == target).then_some(chars.offset())
    };
    for &[start, end] in pairs {
        let start = next_byte(start)?;
        let end = next_byte(end)?;
        if start >= end {
            return None;
        }
        out.push(start..end);
    }
    Some(out)
}

/// The match to go to from a selection, past the end of the text if need be.
pub fn step(matches: &[Range<usize>], selection: Range<usize>, back: bool) -> Option<usize> {
    let last = matches.len().checked_sub(1)?;
    Some(if back {
        matches
            .partition_point(|m| m.end <= selection.start)
            .checked_sub(1)
            .unwrap_or(last)
    } else {
        let next = matches.partition_point(|m| m.start < selection.end);
        if next > last { 0 } else { next }
    })
}

/// The part of the text from the first match to the last, and what replaces it.
pub fn replace_all<'a>(
    text: &str,
    matches: &[Range<usize>],
    with: impl Fn(usize) -> &'a str,
) -> Option<(Range<usize>, String)> {
    let span = matches.first()?.start..matches.last()?.end;
    let mut new = String::with_capacity(span.len());
    let mut from = span.start;
    for (i, found) in matches.iter().enumerate() {
        new.push_str(&text[from..found.start]);
        new.push_str(with(i));
        from = found.end;
    }
    Some((span, new))
}

/// Computes the UTF-16 caret offset after `replace_all` so the caret never lands on a stale
/// offset or inside a surrogate pair when replacements change text length.
pub fn caret_after_replace<'a>(
    text: &str,
    matches: &[Range<usize>],
    with: impl Fn(usize) -> &'a str,
    caret_byte: usize,
    caret_utf16: u32,
) -> u32 {
    let mut offset = caret_utf16 as isize;
    for (i, found) in matches.iter().enumerate() {
        if found.start >= caret_byte {
            break;
        }
        let added = with(i).encode_utf16().count() as isize;
        if found.end <= caret_byte {
            let removed = text[found.start..found.end].encode_utf16().count() as isize;
            offset += added - removed;
        } else {
            let before = text[found.start..caret_byte].encode_utf16().count() as isize;
            offset += added - before;
            break;
        }
    }
    offset.max(0) as u32
}

/// Whether a pattern names a line break. In \\n the backslash itself is escaped.
fn crosses_lines(pattern: &str) -> bool {
    let mut signs = pattern.chars();
    while let Some(sign) = signs.next() {
        if sign == '\\' && signs.next() == Some('n') {
            return true;
        }
    }
    false
}

/// The regular expression that finds just this text.
pub fn literal(text: &str) -> String {
    let mut pattern = String::new();
    for sign in text.chars() {
        if r"^$\.*+?()[]{}|".contains(sign) {
            pattern.push('\\');
        }
        pattern.push(sign);
    }
    pattern
}

/// Fills in what a regular expression found. $1 or \1 is a group, $& the whole match, and
/// \n and \t a line break and a tab. A group that does not exist stays as it is written.
pub fn expand(with: &str, groups: &[String]) -> String {
    let mut new = String::new();
    let mut rest = with;
    while let Some(at) = rest.find(['$', '\\']) {
        new.push_str(&rest[..at]);
        let (sign, tail) = (&rest[at..at + 1], &rest[at + 1..]);
        let digits = tail.bytes().take(2).take_while(u8::is_ascii_digit).count();
        let group = (1..=digits).rev().find_map(|n| {
            let group = tail[..n].parse::<usize>().ok().filter(|g| *g > 0)?;
            Some((groups.get(group)?.as_str(), n))
        });
        let (piece, used) = match (sign, tail.chars().next()) {
            (_, Some('0'..='9')) => group.unwrap_or((sign, 0)),
            ("$", Some('&')) => (groups.first().map_or("", |all| all), 1),
            ("$", Some('$')) => ("$", 1),
            ("\\", Some('\\')) => ("\\", 1),
            ("\\", Some('n')) => ("\n", 1),
            ("\\", Some('t')) => ("\t", 1),
            _ => (sign, 0),
        };
        new.push_str(piece);
        rest = &tail[used..];
    }
    new + rest
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compile_builds_escaped_literal_and_rstudio_word_boundaries() {
        assert_eq!(Query::default().compile(), None);
        let plain = Query {
            needle: "f(x)".into(),
            case: false,
            word: true,
            regex: false,
        }
        .compile()
        .unwrap();
        assert_eq!(plain.pattern, r"(?<![\p{L}\p{N}_])f\(x\)");
        assert_eq!(plain.fallback, None);
        assert!(plain.ignore_case);
        assert!(!plain.per_line);

        let sign = Query {
            needle: "<-".into(),
            case: false,
            word: true,
            regex: false,
        }
        .compile()
        .unwrap();
        assert_eq!(sign.pattern, "<-");

        let word = Query {
            needle: "K".into(),
            case: false,
            word: true,
            regex: false,
        }
        .compile()
        .unwrap();
        assert_eq!(word.pattern, r"(?<![\p{L}\p{N}_])K(?![\p{L}\p{N}_])");

        let re = Query {
            needle: "a+b".into(),
            case: true,
            word: true,
            regex: true,
        }
        .compile()
        .unwrap();
        assert_eq!(re.pattern, r"(?<![\p{L}\p{N}_])(?:a+b)(?![\p{L}\p{N}_])");
        assert_eq!(re.fallback.as_deref(), Some(r"\b(?:a+b)\b"));
        assert!(!re.ignore_case);
        assert!(re.per_line);

        let multiline = Query {
            needle: r"a\nb".into(),
            regex: true,
            ..Default::default()
        }
        .compile()
        .unwrap();
        assert!(!multiline.per_line);
    }

    #[test]
    fn utf16_ranges_convert_ascii_danish_emoji_and_reject_bad_offsets() {
        let text = "🌊 Blå K";
        // 🌊 = 2 UTF-16 units (4 bytes), ' ' = 1, Blå = 3 units (4 bytes), ' ' = 1, K = 1 unit (3 bytes)
        let ranges = utf16_ranges(text, &[3, 6, 7, 8], false).unwrap();
        assert_eq!(ranges, [5..9, 10..13]);
        assert_eq!(&text[ranges[0].clone()], "Blå");
        assert_eq!(&text[ranges[1].clone()], "K");
        // Mid-surrogate offset 1 inside 🌊 must be rejected rather than panicking.
        assert_eq!(utf16_ranges(text, &[1, 2], false), None);
        assert_eq!(utf16_ranges(text, &[0], false), None);
        assert_eq!(
            utf16_ranges("abcd", &[0, 1, 2, 4], true).as_deref(),
            Some(&[0..1, 2..4][..])
        );
        assert_eq!(utf16_ranges("abcd", &[2, 4, 0, 1], true), None);
        assert_eq!(utf16_ranges("abcd", &[0, 3, 2, 4], true), None);
        assert_eq!(utf16_ranges("abcd", &[1, 1], true), None);
        assert_eq!(utf16_ranges("abc", &[2, 4], true), None);
        assert_eq!(utf16_ranges(text, &[3, 3], false), None);
        assert_eq!(utf16_ranges(text, &[0, 2, 1, 3], false), None);
        assert_eq!(
            utf16_ranges(text, &[0, 2, 2, 8], false).unwrap(),
            [0..4, 4..13]
        );
    }

    #[test]
    fn steps_go_round_and_all_replacements_adjust_caret() {
        let text = "ab ab ab";
        let all = vec![0..2, 3..5, 6..8];
        assert_eq!(step(&all, 0..0, false), Some(0));
        assert_eq!(step(&all, 0..2, false), Some(1));
        assert_eq!(step(&all, 6..8, false), Some(0));
        assert_eq!(step(&all, 0..2, true), Some(2));
        assert_eq!(step(&all, 6..8, true), Some(1));
        assert_eq!(step(&[], 0..0, false), None);
        assert_eq!(
            replace_all("æ ab, AB.", &[3..5, 7..9], |_| "øre"),
            Some((3..9, "øre, øre".into()))
        );
        assert_eq!(replace_all(text, &[], |_| "x"), None);

        // Caret after matches that shrink and grow (including emoji surrogate pair).
        let src = "🌊 aaaa bbbb end";
        // "aaaa" at 5..9 (u16 3..7), "bbbb" at 10..14 (u16 8..12), "end" starts at byte 15 (u16 13)
        assert_eq!(
            caret_after_replace(src, &[5..9, 10..14], |_| "x", 15, 13),
            7
        );
        // Caret inside the first match moves to the end of its replacement.
        assert_eq!(caret_after_replace(src, &[5..9, 10..14], |_| "🌊", 7, 5), 5);
    }

    #[test]
    fn patterns_name_line_breaks_and_quote_text() {
        let named = [r"a\n", r"\\n", r"\\\n", r"[^x]", "n"].map(crosses_lines);
        assert_eq!(named, [true, false, true, false, false]);
        assert_eq!(literal("f(x) - æ.b"), r"f\(x\) - æ\.b");
    }

    #[test]
    fn replacements_fill_in_groups_and_keep_other_signs() {
        let groups = ["æ=1", "æ", "1"].map(String::from);
        for (with, new) in [
            ("$2 <- $1", "1 <- æ"),
            (r"\2\1", "1æ"),
            ("[$&]", "[æ=1]"),
            ("$$1 df$x $", "$1 df$x $"),
            ("$10 $3 $0", "æ0 $3 $0"),
            (r"a\tb\n\\ \d", "a\tb\n\\ \\d"),
        ] {
            assert_eq!(expand(with, &groups), new, "{with}");
        }
    }
}
