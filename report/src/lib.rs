//! Where the front matter and the chunks of a Markdown report start and end, for Source and the
//! preview alike.

include!(concat!(env!("OUT_DIR"), "/chunk.rs"));

/// The engine of a line that opens a chunk, judged by knitr's own pattern.
#[inline]
pub fn engine(line: &str) -> Option<&str> {
    let mut state = 1;
    for byte in line.bytes() {
        state = NEXT[state][usize::from(byte)].into();
        if state == 0 {
            return None;
        }
    }
    let (_, header) = line.split_once('{').filter(|_| CHUNK[state])?;
    header.split([' ', ',', '}']).next()
}

/// The end of the front matter, or 0 without one. This is the rule of rmarkdown and knitr, which
/// share it only with their own functions. The public `xfun::yaml_body()` does not know `...` and
/// takes nothing for a front matter, so a test compares all else with it. Quarto does not accept
/// `...` as the end.
pub fn front_matter(text: &str) -> usize {
    let blank = |line: &str| line.trim_ascii().is_empty();
    let is = |line: &str, mark| line.strip_prefix(mark).is_some_and(blank);
    let mut lines = text.split_inclusive('\n').scan(0, |end, line| {
        *end += line.len();
        Some((*end, line))
    });
    let Some((start, _)) = lines
        .find(|(_, line)| !blank(line))
        .filter(|(_, line)| is(line, "---"))
    else {
        return 0;
    };
    lines
        .find(|(_, line)| is(line, "---") || is(line, "..."))
        // Nothing between the marks is no front matter.
        .filter(|(end, line)| end - line.len() > start)
        .map_or(0, |(end, _)| end)
}

/// Whether a line outside the chunks can hold R code that knitr runs. knitr's own pattern looks
/// behind a match, which the table of the build cannot. This also finds some code that knitr
/// leaves alone, and a test proves that it misses none.
pub fn inline_r(line: &str) -> bool {
    line.contains("`r ") || line.contains("`r#")
}

/// What a line of a report is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Part<'a> {
    /// Opens a chunk with this engine, and ends the one before it if that is still open.
    Open(&'a str),
    Code,
    Close,
    /// Part of a code block that knitr does not run, fences included.
    Block,
    Text,
}

/// Reads the lines of a report in order. knitr has no public function for this, so a test
/// compares the chunks with what `knitr::purl()` takes from the same report.
#[derive(Default)]
pub struct Reader<'a> {
    chunk: Option<&'a str>,
    block: Option<&'a str>,
    cut: bool,
}

impl<'a> Reader<'a> {
    #[inline]
    pub fn read(&mut self, line: &'a str) -> Part<'a> {
        if let Some(fence) = self.chunk {
            // Only the same quote marks, indentation and number of backticks count. knitr stops
            // at a report where such a line never comes.
            let Some(rest) = line.strip_prefix(fence) else {
                return Part::Code;
            };
            if rest.trim_ascii().is_empty() {
                self.chunk = None;
                return Part::Close;
            }
            let next = engine(line).filter(|_| rest.starts_with('{'));
            self.cut |= next.is_some();
            return next.map_or(Part::Code, Part::Open);
        }
        // knitr runs a chunk inside another code block too.
        if let Some(engine) = engine(line) {
            let ticks = line.find('`').unwrap_or_default();
            let end = line[ticks..].trim_start_matches('`');
            self.chunk = Some(&line[..line.len() - end.len()]);
            return Part::Open(engine);
        }
        let text = line.trim_start_matches([' ', '\t']).trim_ascii_end();
        if let Some(fence) = self.block {
            if text
                .strip_prefix(fence)
                .is_some_and(|rest| rest.bytes().all(|c| c == fence.as_bytes()[0]))
            {
                self.block = None;
            }
            return Part::Block;
        }
        // CommonMark 4.5. Backticks after the fence make it code within a line.
        let mark = if text.starts_with("```") { '`' } else { '~' };
        let info = text.trim_start_matches(mark);
        if text.len() - info.len() < 3 || mark == '`' && info.contains('`') {
            return Part::Text;
        }
        self.block = Some(&text[..text.len() - info.len()]);
        Part::Block
    }

    /// Whether a chunk or a code block is open.
    pub fn open(&self) -> bool {
        self.chunk.is_some() || self.block.is_some()
    }

    /// Whether a chunk so far was ended by the next one instead of a fence.
    pub fn cut(&self) -> bool {
        self.cut
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Gives R the texts and returns one answer for each.
    fn ask(texts: &[String], f: &str) -> Vec<String> {
        use std::{io::Write, path::PathBuf, process::*};
        // One line without double quotes, since Rscript on Windows splits anything else.
        let script = format!(
            "d <- strsplit(paste(readLines(file('stdin'), encoding = 'UTF-8'), collapse = '\\n'), '\\x1e', fixed = TRUE)[[1]]; \
             f <- {f}; cat(vapply(d, function(d) paste(f(strsplit(d, '\\n', fixed = TRUE)[[1]]), collapse = '\\n'), ''), sep = '\\x1e')"
        );
        let r = std::env::var_os("R_HOME").map_or_else(
            || "Rscript".into(),
            |home| PathBuf::from(home).join("bin").join("Rscript"),
        );
        let mut r = Command::new(r)
            .args(["--no-init-file", "-e", &script])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let input = texts.join("\x1e");
        r.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        let output = r.wait_with_output().unwrap();
        let log = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{log}");
        let answers = String::from_utf8(output.stdout).unwrap();
        let answers = answers.replace("\r\n", "\n");
        let answers: Vec<_> = answers.split('\x1e').map(str::to_owned).collect();
        assert_eq!(answers.len(), texts.len(), "{log}");
        answers
    }

    // Every report of a few lines from this list, in an order that looks random but never changes.
    fn reports(lines: &[&str], count: usize) -> Vec<String> {
        let mut seed = 1u32;
        let mut next = |n: usize| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 16) as usize % n
        };
        (0..count)
            .map(|_| {
                (0..3 + next(12))
                    .map(|i| match lines[next(lines.len())] {
                        "x" => format!("x{i}\n"),
                        line => format!("{line}\n"),
                    })
                    .collect()
            })
            .collect()
    }

    #[test]
    fn chunks_are_what_knitr_takes_from_a_report() {
        let lines = [
            "```{r}",
            "```{r}",
            "```{r, echo=FALSE}  ",
            "> ```{r}",
            "  ```{r}",
            "````{r}",
            "~~~{r}",
            "```{.r}",
            "```{r",
            "```",
            "```",
            "```",
            "```  ",
            "````",
            "> ```",
            "  ```",
            "~~~",
            "```r",
            "x",
            "x",
            "x",
            "> x",
            "# Æ",
            "",
        ];
        // knitr accepts any end for a chunk on the first line.
        let texts: Vec<_> = reports(&lines, 1500)
            .into_iter()
            .map(|report| format!("start\n{report}"))
            .collect();
        let answers = ask(
            &texts,
            "function(x) tryCatch(knitr::purl(text = x, documentation = 0, quiet = TRUE), error = function(e) 'stopped')",
        );
        let plain = |line: &str| line.trim_matches([' ', '>', '\n']).to_owned();
        let mut stopped = 0;
        for (text, answer) in std::iter::zip(&texts, &answers) {
            let mut reader = Reader::default();
            let code: Vec<_> = text
                .split_inclusive('\n')
                .filter(|line| reader.read(line) == Part::Code)
                .map(plain)
                .filter(|line| !line.is_empty())
                .collect();
            if answer == "stopped" {
                stopped += 1;
                // It also stops at a wrong fence in a closed chunk if a likely header follows.
                let fence = code.iter().any(|line| line.starts_with("```"));
                assert!(reader.open() || reader.cut() || fence, "{text}");
            } else {
                let expected: Vec<_> = answer
                    .lines()
                    .map(plain)
                    .filter(|line| !line.is_empty())
                    .collect();
                assert_eq!(code, expected, "{text}");
            }
        }
        assert!((100..1400).contains(&stopped), "{stopped}");
    }

    #[test]
    fn front_matter_ends_where_the_public_function_of_xfun_says() {
        let lines = [
            "---", "---", "---  ", "", " ", "n: 1", "n: 1", " ---", "--- x", "----", "x",
        ];
        let texts = reports(&lines, 1500);
        let answers = ask(
            &texts,
            "function(x) max(0, xfun::yaml_body(x, parse = FALSE)$lines)",
        );
        let mut found = 0;
        for (text, answer) in std::iter::zip(&texts, &answers) {
            let end: usize = answer.parse().unwrap();
            let expected: usize = text.split_inclusive('\n').take(end).map(str::len).sum();
            let marks = text[..expected].trim().split('\n').count();
            if marks == 2 {
                continue;
            }
            assert_eq!(front_matter(text), expected, "{text}");
            found += usize::from(end > 0);
        }
        assert!(found > 200, "{found}");
    }

    #[test]
    fn front_matter_holds_the_parameters_that_knitr_reads() {
        let cases = [
            ("---\nparams:\n  n: 1\n...\nx\n", 1),
            ("\n \n---  \nparams:\n  n: 1\n...  \n", 1),
            ("---\nparams:\n  n: 1\n---\n", 1),
            ("---\n---\nparams:\n  n: 1\n---\n", 0),
            ("---\n...\nparams:\n  n: 1\n---\n", 0),
            (" ---\nparams:\n  n: 1\n---\n", 0),
            ("---\nparams:\n  n: 1\n ...\n", 0),
            ("...\nparams:\n  n: 1\n...\n", 0),
            ("x\n---\nparams:\n  n: 1\n---\n", 0),
        ];
        let texts: Vec<_> = cases.iter().map(|case| case.0.to_owned()).collect();
        for ((text, expected), answer) in std::iter::zip(
            cases,
            ask(&texts, "function(x) length(knitr::knit_params(x))"),
        ) {
            assert_eq!(answer, expected.to_string(), "{text}");
            let front = &text[..front_matter(text)];
            assert_eq!(front.contains("params:"), expected == 1, "{text}");
            assert_eq!(front.is_empty(), expected == 0, "{text}");
        }
    }

    #[test]
    fn no_inline_code_of_knitr_is_missed() {
        let lines = [
            "x",
            "Tal `r 1`.",
            "`r 1`",
            "x ``r 1+1`` y",
            "``r 2``",
            "`r#1`",
            "`{r} 1`",
            "`r",
            "`r ",
            "1` y",
            "```r",
            "```",
            "`x` r 1",
            "æ`r 1` og `r 2`",
            "`R 1`",
            "x",
            "x",
            "x",
            "x",
            "x",
            "x",
            "x",
            "x",
            "x",
            "x",
            "x",
            "x",
            "x",
            "x",
            "x",
        ];
        let texts = reports(&lines, 1000);
        let answers = ask(
            &texts,
            "function(x) as.integer(grepl(knitr::all_patterns$md$inline.code, paste(x, collapse = '\\n'), perl = TRUE))",
        );
        let mut seen = [0, 0];
        for (text, answer) in std::iter::zip(&texts, &answers) {
            let runs = answer == "1";
            seen[usize::from(runs)] += 1;
            assert!(!runs || text.lines().any(inline_r), "{text}");
        }
        assert!(seen.iter().all(|count| *count > 50), "{seen:?}");
        assert!(
            !["`{r} 1`", "`x` r 1", "```{r}", "`R 1`"]
                .into_iter()
                .any(inline_r)
        );
    }

    #[test]
    fn the_engine_is_the_first_word_of_the_header() {
        for (line, expected) in [
            ("```{r}\n", Some("r")),
            ("```{r, echo=FALSE}\r\n", Some("r")),
            ("> ````{python æ, x='}'}", Some("python")),
            ("~~~{r}", None),
            ("```{.r}", None),
            ("```r", None),
            ("tekst ```{r}", None),
            ("", None),
        ] {
            assert_eq!(engine(line), expected, "{line}");
        }
    }
}
