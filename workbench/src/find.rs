//! Find and replace in Source. Matches are byte ranges into the text itself, which is
//! never copied or lowercased, so an offset cannot drift where a letter changes length.
use std::ops::Range;

#[derive(Default, Clone, PartialEq, Eq)]
pub struct Query {
    pub needle: String,
    pub case: bool,
    pub word: bool,
}

fn lower(c: char) -> char {
    let mut all = c.to_lowercase();
    match (all.next(), all.next()) {
        (Some(one), None) => one,
        // İ becomes two characters, and then only itself is the same letter.
        _ => c,
    }
}

fn upper(c: char) -> char {
    let mut all = c.to_uppercase();
    match (all.next(), all.next()) {
        (Some(one), None) => one,
        _ => c,
    }
}

fn in_word(c: Option<char>) -> bool {
    c.is_some_and(|c| c.is_alphanumeric() || c == '_')
}

impl Query {
    /// Every match in order. None overlaps the one before it.
    pub fn matches(&self, text: &str) -> Vec<Range<usize>> {
        let mut found = Vec::new();
        let Some(first) = self.needle.chars().next() else {
            return found;
        };
        // Bytes that can start a match. The rest of the text is only passed over.
        let forms = if self.case {
            [first; 3]
        } else {
            [first, lower(first), upper(first)]
        };
        let [a, b, c] = forms.map(|c| {
            let mut bytes = [0; 4];
            c.encode_utf8(&mut bytes);
            bytes[0]
        });
        let bytes = text.as_bytes();
        let mut from = 0;
        while let Some(at) = bytes[from..]
            .iter()
            .position(|&x| x == a || x == b || x == c)
        {
            let at = from + at;
            from = match self.ends(text, at) {
                Some(end) => {
                    found.push(at..end);
                    end
                }
                None => at + 1,
            };
        }
        found
    }

    // Where a match that starts here ends.
    fn ends(&self, text: &str, at: usize) -> Option<usize> {
        let rest = &text[at..];
        let end = at
            + if self.case {
                rest.starts_with(&self.needle)
                    .then_some(self.needle.len())?
            } else {
                let mut shown = rest.char_indices();
                for wanted in self.needle.chars() {
                    let (_, c) = shown.next()?;
                    if c != wanted && lower(c) != lower(wanted) {
                        return None;
                    }
                }
                shown.next().map_or(rest.len(), |(i, _)| i)
            };
        // Like RStudio, a sign at the edge of the needle needs no word boundary.
        let cut =
            |inside: Option<char>, outside: Option<char>| !in_word(inside) || !in_word(outside);
        let whole = !self.word
            || cut(self.needle.chars().next(), text[..at].chars().next_back())
                && cut(self.needle.chars().next_back(), text[end..].chars().next());
        whole.then_some(end)
    }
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

/// Whether a pattern names a line break. In \\n the backslash itself is escaped.
pub fn crosses_lines(pattern: &str) -> bool {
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

    fn found<'a>(text: &'a str, needle: &str, case: bool, word: bool) -> Vec<(usize, &'a str)> {
        let query = Query {
            needle: needle.into(),
            case,
            word,
        };
        let ranges = query.matches(text).into_iter();
        ranges.map(|r| (r.start, &text[r])).collect()
    }

    #[test]
    fn matches_point_into_the_original_text() {
        assert_eq!(
            found("🌊 Blå BLÅ blå", "blå", false, false),
            [(5, "Blå"), (10, "BLÅ"), (15, "blå")]
        );
        assert_eq!(found("🌊 Blå BLÅ blå", "blå", true, false), [(15, "blå")]);
        // Letters whose other case is longer or missing.
        assert_eq!(found("İİ ı i I", "i", false, false), [(8, "i"), (10, "I")]);
        assert_eq!(found("Straße STRASSE", "ß", false, false), [(4, "ß")]);
        assert_eq!(
            found("ØRE øre", "Øre", false, false),
            [(0, "ØRE"), (5, "øre")]
        );
        assert_eq!(found("aaaa", "aa", false, false), [(0, "aa"), (2, "aa")]);
        assert_eq!(found("x\ny", "\n", false, false), [(1, "\n")]);
        assert_eq!(found("abc", "", false, false), []);
        assert_eq!(found("ab", "abc", false, false), []);
        assert_eq!(found("æøå", "ø", false, false), [(2, "ø")]);
    }

    #[test]
    fn whole_words_end_at_signs_and_a_sign_needs_no_boundary() {
        assert_eq!(
            found("x xy x_1 (x) æx", "x", false, true),
            [(0, "x"), (10, "x")]
        );
        assert_eq!(found("a <- b", "<-", false, true), [(2, "<-")]);
        assert_eq!(found("a<-b", "<-", false, true), [(1, "<-")]);
    }

    #[test]
    fn steps_go_round_and_all_replacements_are_one_edit() {
        let text = "ab ab ab";
        let all = Query {
            needle: "ab".into(),
            ..Default::default()
        }
        .matches(text);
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
