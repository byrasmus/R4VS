//! Colors for report chunks in other languages than R. They only tell comments, text, numbers
//! and keywords apart. Nothing here decides what a document means.

use super::escape;
use std::ops::Range;

struct Language {
    names: &'static [&'static str],
    comment: &'static str,
    block: Option<(&'static str, &'static str)>,
    // Quotes that end with their line, and quotes that continue over lines.
    quotes: &'static str,
    long: &'static [&'static str],
    escapes: bool,
    any_case: bool,
    words: &'static str,
}

const C: Option<(&str, &str)> = Some(("/*", "*/"));

const LANGUAGES: [Language; 7] = [
    Language {
        names: &["python", "python3", "pyodide", "pyodide-python"],
        comment: "#",
        block: None,
        quotes: "\"'",
        long: &["\"\"\"", "'''"],
        escapes: true,
        any_case: false,
        words: "and as assert async await break class continue def del elif else except False \
                finally for from global if import in is lambda None nonlocal not or pass raise \
                return True try while with yield",
    },
    Language {
        names: &["bash", "sh", "zsh"],
        comment: "#",
        block: None,
        quotes: "",
        long: &["\"", "'"],
        escapes: true,
        any_case: false,
        words: "case do done elif else esac export fi for function if in local return then until \
                while",
    },
    Language {
        names: &["sql"],
        comment: "--",
        block: C,
        quotes: "",
        long: &["'", "\"", "`"],
        escapes: false,
        any_case: true,
        words: "add all alter and as asc begin between by case cast commit constraint create cross \
                default delete desc distinct drop else end except exists false foreign from full \
                group having if in index inner insert intersect into is join key left like limit \
                not null offset on or order outer over partition primary references right rollback \
                select set table then true union unique update using values view when where with",
    },
    Language {
        names: &["julia"],
        comment: "#",
        block: Some(("#=", "=#")),
        quotes: "",
        long: &["\"\"\"", "\""],
        escapes: true,
        any_case: false,
        words: "abstract baremodule begin break catch const continue do else elseif end export \
                false finally for function global if import in let local macro module mutable \
                nothing quote return struct true try type using where while",
    },
    Language {
        names: &["stan"],
        comment: "//",
        block: C,
        quotes: "\"",
        long: &[],
        escapes: false,
        any_case: false,
        words: "array break cholesky_factor_corr cholesky_factor_cov complex continue corr_matrix \
                cov_matrix data else for functions generated if in int lower matrix model \
                multiplier offset ordered parameters positive_ordered quantities real return \
                row_vector simplex target transformed tuple unit_vector upper vector void while",
    },
    Language {
        names: &["rcpp", "cpp", "c++", "c"],
        comment: "//",
        block: C,
        quotes: "\"'",
        long: &[],
        escapes: true,
        any_case: false,
        words: "auto bool break case catch char class const constexpr continue default delete do \
                double else enum extern false float for if inline int long namespace new nullptr \
                operator private protected public return short signed sizeof static struct switch \
                template this throw true try typedef typename union unsigned using virtual void \
                while",
    },
    Language {
        names: &["js", "javascript", "ojs", "ts", "typescript"],
        comment: "//",
        block: C,
        quotes: "\"'",
        long: &["`"],
        escapes: true,
        any_case: false,
        words: "async await break case catch class const continue default delete do else export \
                extends false finally for from function if import in instanceof let new null of \
                return static super switch this throw true try typeof undefined var viewof while \
                yield",
    },
];

/// The length of the option lines a chunk's code begins with. knitr reads #| in every language.
pub fn options(text: &str) -> usize {
    let marked = |line: &&str| option(line).is_some();
    text.split_inclusive('\n')
        .take_while(marked)
        .map(str::len)
        .sum()
}

// Where an option line's text begins.
fn option(line: &str) -> Option<usize> {
    let start = line.trim_start();
    let mark = ["#|", "//|", "--|"]
        .iter()
        .find(|m| start.starts_with(**m))?;
    Some(line.len() - start.len() + mark.len())
}

/// Paints whole option lines.
pub fn paint_options(text: &str, html: &mut String) {
    for line in text.split_inclusive('\n') {
        let at = option(line).unwrap_or_default();
        super::source::span("fence", &line[..at], html);
        super::source::paint_yaml(&line[at..], html);
    }
}

/// Paints the visible rows of a chunk's code. The text starts at the first line of code, since
/// a comment or a string can begin above what is shown.
pub fn paint(name: &str, text: &str, visible: Range<usize>, html: &mut String) {
    let mut at = options(text);
    let mut plain = visible.start;
    if plain < at {
        let end = at.min(visible.end);
        paint_options(&text[plain..end], html);
        plain = end;
    }
    let known = LANGUAGES
        .iter()
        .find(|l| l.names.iter().any(|known| known.eq_ignore_ascii_case(name)));
    let Some(language) = known else {
        return html.push_str(&escape(&text[plain..visible.end]));
    };
    let starts = language.starts();
    while at < visible.end {
        let Some((style, end)) = language.token(text, &mut at, visible.start, &starts) else {
            break;
        };
        let (from, to) = (at.max(visible.start), end.min(visible.end));
        if from < to && !style.is_empty() {
            html.push_str(&escape(&text[plain..from]));
            super::source::span(style, &text[from..to], html);
            plain = to;
        }
        at = end;
    }
    html.push_str(&escape(&text[plain..visible.end]));
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

impl Language {
    // Every character that can begin text or a comment.
    fn starts(&self) -> [bool; 256] {
        let mut starts = [false; 256];
        let block = self.block.map_or("", |block| block.0);
        let own = match self.names[0] {
            "bash" => "\\",
            "julia" => "'",
            _ => "",
        };
        let marks = [self.comment, block, self.quotes, own].into_iter();
        for byte in marks.chain(self.long.iter().copied()).flat_map(str::bytes) {
            starts[usize::from(byte)] = true;
        }
        starts
    }

    // The next token from a byte on, and where it ends. Above what is shown only text and
    // comments matter, since they can reach into it.
    fn token(
        &self,
        text: &str,
        at: &mut usize,
        shown: usize,
        starts: &[bool; 256],
    ) -> Option<(&'static str, usize)> {
        loop {
            if *at < shown {
                let above = &text.as_bytes()[*at..shown];
                let next = above.iter().position(|byte| starts[usize::from(*byte)]);
                *at += next.unwrap_or(above.len());
            }
            let rest = &text[*at..];
            let first = rest.chars().next()?;
            let to = |n: Option<usize>| *at + n.unwrap_or(rest.len());
            if let Some((open, close)) = self.block
                && let Some(body) = rest.strip_prefix(open)
            {
                let end = body.find(close).map(|n| open.len() + n + close.len());
                return Some(("c", to(end)));
            }
            let before = text[..*at].chars().next_back();
            let shell = self.names[0] == "bash";
            if shell && first == '\\' {
                *at += 1 + rest[1..].chars().next().map_or(0, char::len_utf8);
                continue;
            }
            // In a shell, $#, ${x#y} and a#b hold no comment.
            let glued = shell && before.is_some_and(|c| !c.is_whitespace() && !";&|(".contains(c));
            if !glued && rest.starts_with(self.comment) {
                return Some(("c", to(rest.find('\n'))));
            }
            // A character in Julia. After a name or a bracket the quote transposes.
            if self.names[0] == "julia"
                && first == '\''
                && !before.is_some_and(|c| is_word(c) || ")]}'.".contains(c))
            {
                let skip = 1 + usize::from(rest[1..].starts_with('\\'));
                let inner = rest[skip..].chars().next().map_or(0, char::len_utf8);
                if rest[skip + inner..].starts_with('\'') {
                    return Some(("s", *at + skip + inner + 1));
                }
            }
            if let Some(quote) = self.long.iter().find(|quote| rest.starts_with(**quote)) {
                return Some(("s", *at + self.quoted(rest, quote, true)));
            }
            if self.quotes.contains(first) {
                let quote = &rest[..first.len_utf8()];
                return Some(("s", *at + self.quoted(rest, quote, false)));
            }
            if is_word(first) {
                let number = first.is_ascii_digit();
                let end = to(rest.find(|c| !is_word(c) && !(number && c == '.')));
                if number {
                    return Some(("n", end));
                }
                let word = &text[*at..end];
                let same = |known: &str| match self.any_case {
                    true => known.eq_ignore_ascii_case(word),
                    false => known == word,
                };
                let style = match self.words.split_ascii_whitespace().any(same) {
                    true => "k",
                    false if text[end..].starts_with('(') => "f",
                    false => "",
                };
                return Some((style, end));
            }
            *at += first.len_utf8();
        }
    }

    fn quoted(&self, rest: &str, quote: &str, long: bool) -> usize {
        // A shell takes everything between ' and ' as it stands.
        let escapes = self.escapes && !(quote == "'" && self.names[0] == "bash");
        let mut at = quote.len();
        while let Some(c) = rest[at..].chars().next() {
            if rest[at..].starts_with(quote) {
                return at + quote.len();
            }
            if c == '\n' && !long {
                return at;
            }
            at += c.len_utf8();
            if c == '\\' && escapes {
                at += rest[at..].chars().next().map_or(0, char::len_utf8);
            }
        }
        at
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn painted(name: &str, text: &str) -> String {
        let mut html = String::new();
        paint(name, text, 0..text.len(), &mut html);
        html.replace("<span class=", "<").replace("</span>", "</>")
    }

    #[test]
    fn each_language_keeps_its_own_comments_text_and_words() {
        for (name, text, expected) in [
            (
                "python",
                "def f(x): # æ\n  return 'a\\'b' + 1.5",
                "<k>def</> <f>f</>(x): <c># æ</>\n  <k>return</> <s>&#39;a\\&#39;b&#39;</> + <n>1.5</>",
            ),
            ("Python", "'open\nx", "<s>&#39;open</>\nx"),
            ("bash", "echo $# 'a\nb'", "echo $# <s>&#39;a\nb&#39;</>"),
            (
                "SQL",
                "Select 'a\\' -- x\n/* 1\n2 */ y",
                "<k>Select</> <s>&#39;a\\&#39;</> <c>-- x</>\n<c>/* 1\n2 */</> y",
            ),
            (
                "julia",
                "a' #= x\n=# b\"",
                "a&#39; <c>#= x\n=#</> b<s>&quot;</>",
            ),
            ("bash", "a=${f##*/} b#c; #d", "a=${f##*/} b#c; <c>#d</>"),
            (
                "bash",
                "tr '\\' '/' don\\'t \"x\"",
                "tr <s>&#39;\\&#39;</> <s>&#39;/&#39;</> don\\&#39;t <s>&quot;x&quot;</>",
            ),
            (
                "julia",
                "'\"' '\\'' '#' b'*c'",
                "<s>&#39;&quot;&#39;</> <s>&#39;\\&#39;&#39;</> <s>&#39;#&#39;</> b&#39;*c&#39;",
            ),
            (
                "sql",
                "#| cap: Bob's\nselect 1",
                "<fence>#|</><mark> cap</>: Bob&#39;s\n<k>select</> <n>1</>",
            ),
            (
                "python",
                "#| cap:\nx #| a: b\n#| c: d",
                "<fence>#|</><mark> cap</>:\nx <c>#| a: b</>\n<c>#| c: d</>",
            ),
            ("stan", "real x; // <", "<k>real</> x; <c>// &lt;</>"),
            (
                "Rcpp",
                "int x = '\"';",
                "<k>int</> x = <s>&#39;&quot;&#39;</>;",
            ),
            (
                "ojs",
                "//| echo: false\n`a\n${b}`",
                "<fence>//|</><mark> echo</>: false\n<s>`a\n${b}`</>",
            ),
            ("mermaid", "if # <", "if # &lt;"),
        ] {
            assert_eq!(painted(name, text), expected, "{name}");
        }
    }

    // The style of every written character.
    fn styles(html: &str) -> Vec<(char, String)> {
        let mut styles = Vec::new();
        for (i, part) in html.split('<').enumerate() {
            let (tag, shown) = if i == 0 {
                ("", part)
            } else {
                part.split_once('>').unwrap()
            };
            let style = tag.trim_start_matches("span class=").replace("/span", "");
            styles.extend(shown.chars().map(|c| (c, style.clone())));
        }
        styles
    }

    #[test]
    fn a_view_that_starts_anywhere_has_the_colors_of_the_whole() {
        let texts = [
            "#| a: 1\n'''x\n# \"\n''' # '\ny = \"æ\\\n\"\n",
            "echo 'a\\' \\' $# \\\n# it's\necho \"\n#\" ${x#'}\n}'\n",
            "a' '\"' /* '\n*/ -- \"\n// '\n`\n` #= \n'#' =# \"\n",
        ];
        for language in &LANGUAGES {
            let name = language.names[0];
            for text in texts {
                let mut whole = String::new();
                paint(name, text, 0..text.len(), &mut whole);
                let whole = styles(&whole);
                for (start, _) in text.match_indices('\n') {
                    let mut html = String::new();
                    paint(name, text, start + 1..text.len(), &mut html);
                    assert!(whole.ends_with(&styles(&html)), "{name} {start} {text}");
                }
            }
        }
    }

    #[test]
    fn a_scrolled_view_knows_what_began_above_it() {
        let text = "\"\"\"\ndef æ\n\"\"\"\ndef x";
        let at = text.find("def").unwrap();
        let mut html = String::new();
        paint("python", text, at..text.len(), &mut html);
        assert_eq!(
            html,
            "<span class=s>def æ\n&quot;&quot;&quot;</span>\n<span class=k>def</span> x"
        );
    }
}
