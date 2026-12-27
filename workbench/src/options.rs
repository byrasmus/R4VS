//! The options of one chunk, read from and written to its header and its leading #| lines.
//! A change replaces only the option itself, so spacing, order and unknown options survive.

use std::ops::Range;

struct Item {
    key: Range<usize>,
    value: Range<usize>,
    // What to remove with it: a comma beside it, or the whole #| line.
    whole: Range<usize>,
    line: bool,
}

/// What a chunk adds to the report. RStudio's five choices.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Output {
    Default,
    Only,
    Both,
    Hidden,
    Skipped,
}

impl Output {
    pub const ALL: [(&str, Output); 5] = [
        ("default", Output::Default),
        ("only", Output::Only),
        ("both", Output::Both),
        ("hidden", Output::Hidden),
        ("skipped", Output::Skipped),
    ];
}

fn trimmed(text: &str, range: Range<usize>) -> Range<usize> {
    let part = &text[range.clone()];
    let start = range.start + part.len() - part.trim_start().len();
    start..(range.start + part.trim_end().len()).max(start)
}

/// The language of a Markdown chunk, as written.
pub fn language(text: &str) -> &str {
    let line = text.lines().next().unwrap_or_default();
    let info = line.split_once('{').map_or("", |(_, info)| info);
    info.split([',', ' ', '}', '\t']).next().unwrap_or_default()
}

/// Only offer hash-prefixed options for engines recognized by xfun or knitr.
pub fn takes_lines(text: &str) -> bool {
    let lang = language(text);
    r4vs_report::HASH_ENGINES
        .iter()
        .any(|known| lang.eq_ignore_ascii_case(known))
}

// The options in the first line: after the language of ```{r a, b=1} or between << and >>=.
fn header(text: &str) -> Range<usize> {
    let line = text.lines().next().unwrap_or_default();
    if let Some(at) = line
        .trim_start()
        .strip_prefix("<<")
        .map(|r| line.len() - r.len())
    {
        return at..line.rfind(">>=").unwrap_or(line.len()).max(at);
    }
    let at = line.find('{').map_or(line.len(), |at| at + 1);
    let at = at + language(text).len();
    let (mut quote, mut escaped, mut depth) = (None, false, 0usize);
    for (i, c) in line[at..].char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match (quote, c) {
            (Some(_), '\\') => escaped = true,
            (Some(open), c) if open == c => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'' | '`') => quote = Some(c),
            (None, '{') => depth += 1,
            (None, '}') if depth > 0 => depth -= 1,
            (None, '}') => return at..at + i,
            _ => {}
        }
    }
    at..line.len()
}

// Commas separate options, except inside quotes and brackets as in fig.dim=c(5, 3).
fn parts(text: &str, range: Range<usize>) -> Vec<Range<usize>> {
    let (mut quote, mut escaped, mut depth) = (None, false, 0usize);
    let mut from = range.start;
    let mut parts = Vec::new();
    for (i, c) in text[range.clone()].char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match (quote, c) {
            (Some(_), '\\') => escaped = true,
            (Some(open), c) if open == c => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'' | '`') => quote = Some(c),
            (None, '(' | '[' | '{') => depth += 1,
            (None, ')' | ']' | '}') => depth = depth.saturating_sub(1),
            (None, ',') if depth == 0 => {
                parts.push(from..range.start + i);
                from = range.start + i + 1;
            }
            _ => {}
        }
    }
    parts.push(from..range.end);
    parts
}

fn items(text: &str) -> Vec<Item> {
    let parts = parts(text, header(text));
    let named: Vec<_> = parts
        .iter()
        .map(|part| trimmed(text, part.clone()))
        .collect();
    let mut items = Vec::new();
    for (i, part) in named
        .iter()
        .enumerate()
        .filter(|(_, part)| !part.is_empty())
    {
        let whole = match named.get(i + 1) {
            _ if i > 0 => parts[i].start - 1..part.end,
            Some(next) => part.start..next.start,
            None => parts[i].start..part.end,
        };
        // Both {r setup} and {r, setup} name the chunk. Only the first can.
        let (key, value) = match text[part.clone()].find('=') {
            Some(at) => (part.start..part.start + at, part.start + at + 1..part.end),
            None if items.is_empty() => (part.start..part.start, part.clone()),
            None => continue,
        };
        items.push(Item {
            key: trimmed(text, key),
            value: trimmed(text, value),
            whole,
            line: false,
        });
    }
    let mut at = 0;
    let mut margin = None;
    for (i, line) in text.split_inclusive('\n').enumerate() {
        let start = at;
        at += line.len();
        if i == 0 {
            continue;
        }
        let Some(option) = line.trim_start().strip_prefix("#|") else {
            break;
        };
        let content_end = at - usize::from(line.ends_with('\n'));
        let content_end = content_end - usize::from(text[start..content_end].ends_with('\r'));
        let from = at - option.len();
        // A line further in continues the value above it, such as a caption over several lines.
        let indent = option.len() - option.trim_start().len();
        if indent > *margin.get_or_insert(indent) {
            if let Some(last) = items.last_mut().filter(|item| item.line) {
                last.whole.end = at;
                last.value.end = content_end;
            }
            continue;
        }
        if let Some(colon) = option.find(':') {
            let after = (from + colon + 1).min(content_end);
            items.push(Item {
                key: trimmed(text, from..from + colon),
                value: trimmed(text, after..content_end),
                whole: start..at,
                line: true,
            });
        }
    }
    items
}

// knitr reads fig-width in a #| line as fig.width.
fn same(written: &str, name: &str) -> bool {
    let dots = |c| if c == '-' { '.' } else { c };
    written.chars().map(dots).eq(name.chars().map(dots))
}

fn find(text: &str, name: &str) -> Option<Item> {
    // A #| line wins over the header, and the last one of two wins.
    items(text).into_iter().rfind(|item| {
        let key = &text[item.key.clone()];
        same(key, name) || key.is_empty() && name == "label"
    })
}

/// The value of an option without quotes. The text starts at the chunk's header.
pub fn get<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let value = text[find(text, name)?.value].trim();
    let bare = ['"', '\'']
        .iter()
        .find_map(|q| value.strip_prefix(*q)?.strip_suffix(*q));
    Some(bare.unwrap_or(value))
}

/// Whether an option is on or off, or None for R code that only R can judge.
pub fn flag(text: &str, name: &str) -> Option<bool> {
    let item = find(text, name)?;
    match (text[item.value].trim(), item.line) {
        (word, true) => r4vs_report::flag(word),
        ("TRUE" | "T", false) => Some(true),
        ("FALSE" | "F", false) => Some(false),
        _ => None,
    }
}

/// Writes a plain word or number, or removes the option. A new one becomes a #| line in a
/// Quarto document and joins the header elsewhere, as in RStudio.
pub fn set(text: &mut String, name: &str, value: Option<&str>, lines: bool) {
    let Some(value) = value else {
        while let Some(item) = find(text, name) {
            text.replace_range(item.whole, "");
        }
        return;
    };
    let yaml = |value: &str| match value {
        "TRUE" => "true".to_owned(),
        "FALSE" => "false".to_owned(),
        _ => value.to_owned(),
    };
    if let Some(item) = find(text, name) {
        let value = if item.line {
            let sep = if text[..item.value.start].ends_with(':') {
                " "
            } else {
                ""
            };
            format!("{sep}{}", yaml(value))
        } else {
            value.to_owned()
        };
        text.replace_range(item.value, &value);
    } else if lines {
        let at = head(text);
        if !text[..at].ends_with('\n') {
            text.insert(at, '\n');
        }
        let at = head(text);
        // YAML needs the same indentation as the options already there.
        let first = text
            .lines()
            .nth(1)
            .and_then(|l| l.trim_start().strip_prefix("#|"));
        let indent = first.map_or(" ", |l| &l[..l.len() - l.trim_start().len()]);
        let line = format!("#|{indent}{}: {}\n", name.replace('.', "-"), yaml(value));
        text.insert_str(at, &line);
    } else {
        let head = header(text);
        let head = trimmed(text, head.start..head.end);
        let options = &text[head.clone()];
        if name == "label" {
            let from = header(text).start;
            let options = options.trim_start_matches(',').trim_start();
            let comma = if options.is_empty() { "" } else { ", " };
            let named = format!(" {value}{comma}{options}");
            text.replace_range(from..head.end, &named);
            return;
        }
        let before = match options.chars().last() {
            None if text[..head.start].ends_with(' ') => "",
            None | Some(',') => " ",
            Some(_) => ", ",
        };
        text.insert_str(head.end, &format!("{before}{name}={value}"));
    }
}

/// The length of the header and the #| lines after it.
pub fn head(text: &str) -> usize {
    let rows = text.split_inclusive('\n');
    let head = rows.enumerate();
    head.take_while(|(i, line)| *i == 0 || line.trim_start().starts_with("#|"))
        .map(|(_, line)| line.len())
        .sum()
}

pub fn output(text: &str) -> Output {
    let off = |name| flag(text, name) == Some(false);
    match (off("include"), off("eval"), flag(text, "echo")) {
        (true, true, _) => Output::Skipped,
        (true, false, _) => Output::Hidden,
        (_, _, Some(false)) => Output::Only,
        (_, _, Some(true)) => Output::Both,
        _ => Output::Default,
    }
}

pub fn set_output(text: &mut String, output: Output, lines: bool) {
    // An eval=FALSE that RStudio's choices do not show stays, or the next Knit would run the code.
    let runs = output == Output::Hidden || self::output(text) == Output::Skipped;
    for name in ["echo", "include"]
        .into_iter()
        .chain(runs.then_some("eval"))
    {
        set(text, name, None, lines);
    }
    let options: &[_] = match output {
        Output::Default => &[],
        Output::Only => &[("echo", "FALSE")],
        Output::Both => &[("echo", "TRUE")],
        Output::Hidden => &[("include", "FALSE")],
        Output::Skipped => &[("eval", "FALSE"), ("include", "FALSE")],
    };
    for (name, value) in options {
        set(text, name, Some(value), lines);
    }
}

/// Whether knitr, Quarto and the header all read the name back unchanged.
pub fn is_label(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || "-_.:/".contains(c))
}

#[cfg(test)]
mod tests {
    use super::*;

    const BODY: &str = "\nx <- 1\n#| echo: false\n```\n";

    fn changed(head: &str, change: impl Fn(&mut String)) -> String {
        let mut text = format!("{head}{BODY}");
        change(&mut text);
        let end = text.find("x <- 1").unwrap() - 1;
        assert_eq!(&text[end..], BODY, "the code is untouched");
        text[..end].to_owned()
    }

    #[test]
    fn an_option_changes_without_touching_the_rest() {
        for (head, name, value, expected) in [
            ("```{r}", "echo", Some("FALSE"), "```{r echo=FALSE}"),
            ("```{r }", "echo", Some("FALSE"), "```{r echo=FALSE}"),
            ("```{r a}", "echo", Some("FALSE"), "```{r a, echo=FALSE}"),
            ("```{r, a}", "echo", Some("FALSE"), "```{r, a, echo=FALSE}"),
            ("  ```{r a , x = 1 }", "x", Some("2"), "  ```{r a , x = 2 }"),
            ("```{r a, x=1, y=2}", "x", None, "```{r a, y=2}"),
            ("```{r x=1, y=2}", "x", None, "```{r y=2}"),
            ("```{r x=1}", "x", None, "```{r}"),
            ("```{r, x=1}", "x", None, "```{r}"),
            ("```{r x=1, a, x=2}", "x", None, "```{r a}"),
            (
                "```{r fig.dim=c(5, 3), fig.cap=\"a, x=1 } æ\"}",
                "x",
                Some("1"),
                "```{r fig.dim=c(5, 3), fig.cap=\"a, x=1 } æ\", x=1}",
            ),
            ("```{r}", "label", Some("æ"), "```{r æ}"),
            (
                "```{r, echo=FALSE}",
                "label",
                Some("b"),
                "```{r b, echo=FALSE}",
            ),
            (
                "```{r a, echo=FALSE}",
                "label",
                Some("b"),
                "```{r b, echo=FALSE}",
            ),
            ("```{r a, echo=FALSE}", "label", None, "```{r echo=FALSE}"),
            ("```{r label='a'}", "label", Some("b"), "```{r label=b}"),
            ("```{webr-r}", "label", Some("b"), "```{webr-r b}"),
            (
                "```{r a}\n#| echo: true\n#| x: 1",
                "echo",
                Some("FALSE"),
                "```{r a}\n#| echo: false\n#| x: 1",
            ),
            (
                "```{r a}\n#| echo: true\n#| x: 1",
                "echo",
                None,
                "```{r a}\n#| x: 1",
            ),
            (
                "```{r a}\n#| fig-width: 4",
                "fig.width",
                Some("5"),
                "```{r a}\n#| fig-width: 5",
            ),
        ] {
            let text = changed(head, |text| set(text, name, value, false));
            assert_eq!(text, expected, "{head} {name}");
        }
        for (head, name, value, expected) in [
            ("```{r}", "fig.width", "4", "```{r}\n#| fig-width: 4"),
            (
                "```{r}\n#| label: a",
                "echo",
                "FALSE",
                "```{r}\n#| label: a\n#| echo: false",
            ),
            (
                "```{r a, echo=TRUE}",
                "echo",
                "FALSE",
                "```{r a, echo=FALSE}",
            ),
            ("```{r a}", "label", "b", "```{r b}"),
            (
                "```{r}\n#|  label: a",
                "echo",
                "FALSE",
                "```{r}\n#|  label: a\n#|  echo: false",
            ),
            // Values over several lines keep their lines, and those are not options.
            (
                "```{r}\n#| fig-cap:\n#|   - A\n#|   - echo: B",
                "echo",
                "FALSE",
                "```{r}\n#| fig-cap:\n#|   - A\n#|   - echo: B\n#| echo: false",
            ),
            (
                "```{r}\n#| fig-cap: |\n#|   warning: æ",
                "warning",
                "TRUE",
                "```{r}\n#| fig-cap: |\n#|   warning: æ\n#| warning: true",
            ),
        ] {
            let text = changed(head, |text| set(text, name, Some(value), true));
            assert_eq!(text, expected, "{head} {name}");
        }
    }

    #[test]
    fn output_reads_back_what_it_writes() {
        for head in [
            "```{r}",
            "```{r a, eval=FALSE, x=1}",
            "```{r}\n#| echo: true\n#| x: 1",
        ] {
            for lines in [false, true] {
                for (_, choice) in Output::ALL {
                    let text = changed(head, |text| set_output(text, choice, lines));
                    assert_eq!(output(&text), choice, "{text}");
                    assert_eq!(head.contains('x'), get(&text, "x") == Some("1"), "{text}");
                }
            }
        }
        let mut open = "```{r}".to_owned();
        set(&mut open, "echo", Some("FALSE"), true);
        assert_eq!(open, "```{r}\n#| echo: false\n");
        let kept = changed("```{r, eval=FALSE}", |text| {
            set_output(text, Output::Only, false)
        });
        assert_eq!(kept, "```{r, eval=FALSE, echo=FALSE}");
        assert!(takes_lines("```{python b}\n") && !takes_lines("```{ojs}\n"));
        assert!(is_label("fig-æ_1.2") && !is_label("a b") && !is_label("a,b"));
        // RStudio also shows eval=FALSE alone as the default.
        assert_eq!(output("```{r eval=FALSE}\n"), Output::Default);
        assert_eq!(get("```{r 'a b'}\n#| label: \"c\"\n", "label"), Some("c"));
        assert_eq!(flag("```{r echo=params$x}\n", "echo"), None);
        // The header is R code and a #| line is YAML.
        assert_eq!(flag("```{r echo=F}\n", "echo"), Some(false));
        assert_eq!(flag("```{r echo=no}\n", "echo"), None);
        assert_eq!(flag("```{r}\n#| echo: Off\n", "echo"), Some(false));
        assert_eq!(flag("```{r}\n#| echo: 'no'\n", "echo"), None);
        assert_eq!(flag("```{r}\n#| echo: F\n", "echo"), None);
        assert_eq!(head("```{r}\n#| a: 1\nx\n#| b: 2\n"), 15);
        // A trailing brace outside the header or inside quotes does not corrupt option parsing.
        assert_eq!(get("```{r a, echo=FALSE} # }", "echo"), Some("FALSE"));
        assert_eq!(
            changed("```{r a, echo=FALSE} # }", |text| set(
                text,
                "echo",
                Some("TRUE"),
                false
            )),
            "```{r a, echo=TRUE} # }"
        );
        // Removing or replacing a multiline #| YAML option keeps the chunk body intact.
        assert_eq!(
            changed(
                "```{r}\n#| fig-cap: |\n#|   Line 1\n#|   Line 2\n#| echo: false",
                |text| set(text, "fig.cap", None, true)
            ),
            "```{r}\n#| echo: false"
        );
        assert_eq!(
            changed("```{r}\n#| warning:\n#|   false", |text| set(
                text,
                "warning",
                Some("TRUE"),
                true
            )),
            "```{r}\n#| warning: true"
        );
        assert_eq!(
            changed("```{r}\n#| warning:", |text| set(
                text,
                "warning",
                Some("TRUE"),
                true
            )),
            "```{r}\n#| warning: true"
        );
    }

    #[test]
    fn takes_lines_matches_knitr_partition_chunk() {
        let kept = r4vs_report::HASH_ENGINES;
        let script = "langs <- readLines(file('stdin'), warn = FALSE); \
                      ok <- vapply(langs, function(l) identical(knitr::partition_chunk(l, c('#| eval: false', 'x'))$options$eval, FALSE), NA); \
                      stopifnot(all(ok))";
        crate::tests::ask_r(script, &kept.join("\n"));
        for lang in kept {
            assert!(takes_lines(&format!("```{{{lang}}}\n")), "{lang}");
        }
        for lang in ["R", "Python", "bash", "sh", "powershell", "stan"] {
            assert!(takes_lines(&format!("```{{{lang}}}\n")), "{lang}");
        }
        for other in ["sql", "ojs", "js", "c", "css", "unknown-engine"] {
            assert!(!takes_lines(&format!("```{{{other}}}\n")), "{other}");
        }
    }
}
