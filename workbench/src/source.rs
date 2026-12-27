pub mod reference;
use super::{Lexeme, byte_at_utf16, languages, lex, lexicon, options, paint_tokens, split_topic};
use r4vs_report::{Part, Reader};
use std::fmt::Write;
use std::ops::Range;
use std::sync::LazyLock;

#[derive(Clone, Debug, PartialEq)]
pub struct Issue {
    pub byte: usize,
    pub offset: usize,
    bytes: usize,
    problem: Problem,
}

#[derive(Clone, Debug, PartialEq)]
enum Problem {
    Delimiter(Option<char>),
    Syntax(&'static str),
}

pub type Diagnostic = (usize, String, Option<String>, usize);

impl Issue {
    pub fn message(&self) -> String {
        match self.problem {
            Problem::Delimiter(Some(c)) => {
                format!("Expected '{c}' to close the innermost delimiter.")
            }
            Problem::Delimiter(None) => "Unexpected closing delimiter.".into(),
            Problem::Syntax(reason) => reason.into(),
        }
    }

    pub fn diagnostic(&self, text: &str) -> Diagnostic {
        let replacement = match self.problem {
            Problem::Delimiter(expected) => {
                Some(expected.map_or_else(String::new, |c| c.to_string()))
            }
            Problem::Syntax(_) => None,
        };
        let width = text[self.byte..self.byte + self.bytes]
            .encode_utf16()
            .count();
        (self.offset, self.message(), replacement, width)
    }
}

// Check only impossible neighbours. A newline may separate statements and
// an empty argument, a unary operator or a still open call can be legal R.
#[derive(Default)]
struct Syntax {
    value: bool,
    needs_operand: bool,
}

impl Syntax {
    fn check(&mut self, kind: Lexeme, token: &str, enclosing: Option<char>) -> Option<Problem> {
        if matches!(kind, Lexeme::Space | Lexeme::Comment) {
            return None;
        }
        let value = match kind {
            Lexeme::Text | Lexeme::Number => true,
            Lexeme::Name => !lexicon::keyword(token),
            _ => false,
        };
        let reason = if self.value && value && !token.contains('\n') {
            Some("Missing separator. Check for a comma or operator before this value.")
        } else if kind == Lexeme::Comma && !matches!(enclosing, Some(')' | ']')) {
            Some("Unexpected comma outside a call or subscript.")
        } else if self.needs_operand
            && (matches!(kind, Lexeme::Close | Lexeme::Comma | Lexeme::Semicolon)
                || kind == Lexeme::Operator
                    && (lexicon::infix(token) || token.len() > 1 && token.starts_with('%')))
        {
            Some("Expected an expression after the preceding operator.")
        } else {
            None
        };
        self.value = value;
        // A lone % is an operator still being written.
        self.needs_operand = kind == Lexeme::Operator && token != "%" && !lexicon::optional(token);
        reason.map(Problem::Syntax)
    }
}

#[derive(Default, Debug, PartialEq)]
struct Line {
    byte: usize,
    offset: usize,
    restart: bool,
}

/// How a document is written. The host names it from the file.
#[derive(Default, Debug, Clone, Copy, PartialEq)]
#[cfg_attr(
    target_arch = "wasm32",
    derive(serde::Deserialize),
    serde(rename_all = "lowercase")
)]
pub enum Kind {
    #[default]
    Script,
    Markdown,
    Sweave,
    Latex,
}

// Pre-LaTeX instant outline heuristic: standard LaTeX2e sectioning commands (article.cls,
// book.cls, report.cls) from outermost to innermost as levels 1 to 7. Misses class/user-defined
// commands, multiline titles, and verbatim blocks until LaTeX compiles and overrides them via
// Source::set_latex_sections(). Compared against real pdflatex in tests.
const SECTIONS: [&str; 7] = [
    "part",
    "chapter",
    "section",
    "subsection",
    "subsubsection",
    "paragraph",
    "subparagraph",
];

// RStudio's section comments end with four or more of these signs, like # Data ----.
// Convention defined by RStudio (User Guide "Code Sections"; no language owner defines it).
fn is_rule(sign: char) -> bool {
    matches!(
        sign,
        '#' | '-' | '=' | '─' | '━' | '֊' | '־' | '᐀' | '᠆' | '‐'..='―'
    ) || matches!(
        sign,
        '⸗' | '⸚' | '⸺' | '⸻' | '⹀' | '〜' | '〰' | '゠' | '︱' | '︲' | '﹘' | '﹣' | '－'
    )
}

// The level and title of a section comment. Level 0 lies in no other section. RStudio gives it
// to more than six # and to a rule without a title.
fn section_comment(comment: &str) -> Option<(usize, &str)> {
    let comment = comment.trim_end();
    let body = comment.trim_end_matches(is_rule);
    let marks = comment.bytes().take_while(|b| *b == b'#').count();
    let rule = comment[body.len()..].chars().count();
    // One # opens the comment, and #' starts documentation.
    if rule < if body.is_empty() { 5 } else { 4 } || comment.starts_with("#'") {
        return None;
    }
    let title = body.trim_start_matches(|c| is_rule(c) || c.is_whitespace());
    if title.is_empty() {
        return Some((0, "(Untitled)"));
    }
    Some((if marks > 6 { 0 } else { marks }, title.trim_end()))
}

impl Kind {
    // The level of a Markdown Setext underline (=== or ---) per Pandoc / CommonMark 4.3.
    fn setext_level(line: &str) -> Option<usize> {
        let rest = line
            .strip_prefix("   ")
            .or_else(|| line.strip_prefix("  "))
            .or_else(|| line.strip_prefix(' '))
            .unwrap_or(line)
            .trim_end_matches([' ', '\t', '\r', '\n']);
        if rest.is_empty() {
            return None;
        }
        if rest.bytes().all(|b| b == b'=') {
            Some(1)
        } else if rest.bytes().all(|b| b == b'-') {
            Some(2)
        } else {
            None
        }
    }

    // The level and title of a line that starts a section in a report.
    fn heading(self, line: &str) -> Option<(usize, &str)> {
        if self == Kind::Markdown {
            let title = line.trim_start_matches('#');
            let level = line.len() - title.len();
            if !matches!(level, 1..=6) || !title.starts_with([' ', '\t']) {
                return None;
            }
            let title = title.trim();
            let title = match title.rfind('{') {
                Some(i) if title.ends_with('}') => &title[..i],
                _ => title,
            };
            return Some((level, title.trim_end_matches('#').trim()));
        }
        let rest = line.trim_start().strip_prefix('\\')?;
        let name = rest.find(|c: char| !c.is_ascii_alphabetic())?;
        let level = SECTIONS.iter().position(|s| *s == &rest[..name])? + 1;
        let mut rest = rest[name..].trim_start_matches('*').trim_start();
        // The short title for the table of contents.
        if rest.starts_with('[') {
            rest = rest[rest.find(']')? + 1..].trim_start();
        }
        let title = rest.strip_prefix('{')?;
        let mut depth = 1;
        let end = title.find(|c| {
            depth += match c {
                '{' => 1,
                '}' => -1,
                _ => 0,
            };
            depth == 0
        });
        Some((level, title[..end.unwrap_or(title.len())].trim()))
    }

    // The first line of a new chunk and the line that ends it.
    fn fences(self, language: &str) -> Option<(String, &'static str)> {
        match self {
            Kind::Markdown => Some((format!("```{{{language}}}"), "```")),
            Kind::Sweave => Some(("<<>>=".into(), "@")),
            Kind::Script | Kind::Latex => None,
        }
    }
}

// The options of a Sweave chunk header, from knitr's pattern ^\s*<<(.*)>>=.*$.
fn sweave_header(line: &str) -> Option<&str> {
    let rest = line.trim_start().strip_prefix("<<")?;
    Some(&rest[..rest.rfind(">>=")?])
}

// The end of a Sweave chunk: a line that starts with @, as R's Sweave reads it, or knitr's
// pattern ^\s*@\s*(%+.*|)$. The earlier of the two ends it.
fn sweave_end(line: &str) -> bool {
    if line.starts_with('@') {
        return true;
    }
    let rest = line.trim_start().strip_prefix('@').map(str::trim);
    rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('%'))
}

/// A pair of braces. RStudio names those of functions and tests and folds them at the caret.
#[derive(Debug, PartialEq)]
struct Braces {
    start: usize,
    end: usize,
    // How far before them the name begins.
    name: Option<usize>,
}

// Where the name of a function begins, or else the function itself. Alone on its line that is
// the line, like in RStudio.
fn name_start(text: &str, before: Range<usize>, at: usize) -> usize {
    // The token before the function, not a comment that looks like one. A scan never restarts
    // after an assignment sign, so the name cannot lie before the restart.
    let sign = is_assignment(&text[before.clone()]);
    let name = sign.then(|| assigned(&text[..before.end])).flatten();
    let start = name.map_or(at, |name| name.as_ptr() as usize - text.as_ptr() as usize);
    let line = text[..start].rfind('\n').map_or(0, |i| i + 1);
    if text[line..start].trim().is_empty() {
        line
    } else {
        start
    }
}

fn is_assignment(token: &str) -> bool {
    matches!(token, "<-" | "<<-" | "=")
}

// The name before the last assignment or argument sign, with its quotes.
fn assigned(before: &str) -> Option<&str> {
    let before = before.trim_end();
    let signs = ["<<-", "<-", "="];
    let name = signs.iter().find_map(|sign| before.strip_suffix(sign))?;
    // It stands on the line of the sign. The function can follow on the next.
    let name = name.trim_end_matches([' ', '\t']);
    let quote = name.chars().last().filter(|c| "\"'`".contains(*c));
    let start = match quote {
        Some(quote) => name[..name.len() - 1].rfind(quote)?,
        None => {
            let ends = |c: char| !(c.is_alphanumeric() || "._$@".contains(c));
            let sign = name.char_indices().rfind(|(_, c)| ends(*c));
            sign.map_or(0, |(i, c)| i + c.len_utf8())
        }
    };
    Some(&name[start..]).filter(|name| !name.is_empty())
}

/// A section, function or test in a script. The index is that of its heading or braces.
struct Scope {
    start: usize,
    end: usize,
    section: bool,
    index: usize,
}

/// A line in the outline.
#[derive(Debug, PartialEq)]
pub struct Entry {
    pub row: usize,
    pub level: usize,
    pub title: String,
    pub section: bool,
}

#[derive(Default)]
pub struct Source {
    pub text: String,
    pub kind: Kind,
    chunks: Vec<Range<usize>>,
    // Whole chunks in every language, fences included.
    blocks: Vec<Range<usize>>,
    // The line start of each heading, or in a script the start of each section comment and how
    // many braces are open there and how far back the innermost is. Then the end of the front matter.
    headings: Vec<usize>,
    // Authoritative sections reported by LaTeX for the current unmodified revision, as
    // (0-based row, normalized level >= 1, title). Cleared on any edit.
    latex_sections: Option<Vec<(usize, usize, String)>>,
    nesting: Vec<(usize, usize)>,
    // The braces in a script, in the order they open.
    braces: Vec<Braces>,
    front: usize,
    lines: Vec<Line>,
    // Where the last edit's lines began before it, and the row of the first, if it kept their number.
    kept: (usize, Vec<usize>),
    pub issues: Vec<Issue>,
    functions: Vec<(usize, Function)>,
    pub live: Vec<Function>,
    pub libraries: Vec<reference::Library>,
    pub attached: Vec<String>,
}

// UTF-16 replacement in the acknowledged document and its end in the draft.
#[derive(Debug, PartialEq, Clone, Copy)]
pub struct Edit {
    pub from: usize,
    pub to: usize,
    pub end: usize,
}

impl Edit {
    // Merge edits made while the host is acknowledging an earlier edit.
    // Only the two unchanged ends still correspond to the older document.
    pub fn then(self, next: Edit) -> Edit {
        Edit {
            from: self.from.min(next.from),
            to: self.to + next.to.saturating_sub(self.end),
            end: next.end + self.end.saturating_sub(next.to),
        }
    }
}

fn closer(open: char) -> char {
    match open {
        '(' => ')',
        '[' => ']',
        _ => '}',
    }
}

/// A planned single-range Source edit, shared by keyboard shortcuts and Copilot.
#[derive(Debug, PartialEq, Eq)]
pub struct TextPlan {
    pub from: usize,
    pub to: usize,
    pub replacement: String,
    /// Selection inside `replacement` (byte offsets relative to `replacement`), if any.
    pub select: Option<Range<usize>>,
    pub summary: String,
}

/// Code or chunks to execute for Execute Current Section.
#[derive(Debug, PartialEq, Eq)]
pub enum SectionRun {
    Script {
        range: Range<usize>,
        first_line: usize,
        last_line: usize,
    },
    Chunks {
        bodies: Vec<usize>,
        first_line: usize,
        last_line: usize,
    },
}

/// Resolved target for Go to Definition.
#[derive(Debug, PartialEq, Eq)]
pub enum DefinitionTarget {
    Local {
        name: String,
        row: usize,
        column: u32,
    },
    External {
        name: String,
        origin: String,
        topic: Option<String>,
    },
}

/// Scope kind for Rename in Scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenameKind {
    Function,
    Local,
}

/// Target slice and context for R `styler` formatting / reindenting.
#[derive(Debug, PartialEq, Eq)]
pub struct FormatTarget {
    pub from: usize,
    pub to: usize,
    pub code: String,
    pub base_indent: String,
    pub first_line: Option<usize>,
    pub last_line: Option<usize>,
    pub summary: String,
}

/// Resolved rename plan for Rename in Scope.
#[derive(Debug, PartialEq, Eq)]
pub struct RenamePlan {
    pub name: String,
    pub kind: RenameKind,
    pub def_row: Option<usize>,
    pub sites: Vec<Range<usize>>,
}

/// Built-in RStudio R code snippet (reference: Posit RStudio `src/cpp/session/resources/snippets/r.snippets`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Snippet {
    pub trigger: &'static str,
    pub description: &'static str,
    pub body: &'static str,
    /// Byte range inside `body` to select as the first placeholder after insertion.
    pub select: Option<(usize, usize)>,
}

/// Built-in Posit RStudio R snippets (`r.snippets` convention — no R runtime API defines snippets).
pub const SNIPPETS: &[Snippet] = &[
    Snippet {
        trigger: "fun",
        description: "Function definition",
        body: "name <- function(variables) {\n  \n}",
        select: Some((0, 4)),
    },
    Snippet {
        trigger: "lib",
        description: "Load package with library()",
        body: "library(package)",
        select: Some((8, 15)),
    },
    Snippet {
        trigger: "req",
        description: "Load package with require()",
        body: "require(package)",
        select: Some((8, 15)),
    },
    Snippet {
        trigger: "if",
        description: "if block",
        body: "if (condition) {\n  \n}",
        select: Some((4, 13)),
    },
    Snippet {
        trigger: "el",
        description: "else block",
        body: "else {\n  \n}",
        select: Some((9, 9)),
    },
    Snippet {
        trigger: "ei",
        description: "else if block",
        body: "else if (condition) {\n  \n}",
        select: Some((9, 18)),
    },
    Snippet {
        trigger: "for",
        description: "for loop",
        body: "for (variable in vector) {\n  \n}",
        select: Some((5, 13)),
    },
    Snippet {
        trigger: "while",
        description: "while loop",
        body: "while (condition) {\n  \n}",
        select: Some((7, 16)),
    },
    Snippet {
        trigger: "switch",
        description: "switch expression",
        body: "switch(object,\n  case = action\n)",
        select: Some((7, 13)),
    },
    Snippet {
        trigger: "apply",
        description: "apply() call",
        body: "apply(array, margin, function)",
        select: Some((6, 11)),
    },
    Snippet {
        trigger: "lapply",
        description: "lapply() call",
        body: "lapply(list, function)",
        select: Some((7, 11)),
    },
    Snippet {
        trigger: "sapply",
        description: "sapply() call",
        body: "sapply(list, function)",
        select: Some((7, 11)),
    },
    Snippet {
        trigger: "mat",
        description: "matrix() call",
        body: "matrix(data, nrow = rows, ncol = cols)",
        select: Some((7, 11)),
    },
    Snippet {
        trigger: "ts",
        description: "Timestamp comment",
        body: "# ---- ",
        select: Some((7, 7)),
    },
    Snippet {
        trigger: "shinyapp",
        description: "Minimal Shiny app",
        body: "library(shiny)\n\nui <- fluidPage(\n  \n)\n\nserver <- function(input, output, session) {\n  \n}\n\nshinyApp(ui, server)",
        select: Some((35, 35)),
    },
    Snippet {
        trigger: "s4",
        description: "S4 class definition",
        body: "setClass(\"ClassName\",\n  slots = c(\n    slot = \"character\"\n  )\n)",
        select: Some((10, 19)),
    },
];

const SECTION_WIDTH: usize = 75;

fn parse_comment_line(line: &str) -> Option<(&str, &str, &str)> {
    let trimmed = line.trim_start();
    let indent = &line[..line.len() - trimmed.len()];
    if !trimmed.starts_with('#') || trimmed.starts_with("#|") || section_comment(trimmed).is_some()
    {
        return None;
    }
    let marker = if trimmed.starts_with("#'") {
        "#'"
    } else {
        let hashes = trimmed.bytes().take_while(|b| *b == b'#').count();
        &trimmed[..hashes]
    };
    let rest = &trimmed[marker.len()..];
    let body = rest.strip_prefix(' ').unwrap_or(rest).trim_end();
    Some((indent, marker, body))
}

fn wrap_paragraph(prefix: &str, words: &[&str], width: usize, out: &mut Vec<String>) {
    let prefix_cols = prefix.chars().count();
    let mut line = String::from(prefix);
    let mut cols = prefix_cols;
    for (index, word) in words.iter().enumerate() {
        let word_cols = word.chars().count();
        if index > 0 && cols + 1 + word_cols > width {
            out.push(line);
            line = String::from(prefix);
            cols = prefix_cols;
        } else if index > 0 {
            line.push(' ');
            cols += 1;
        }
        line.push_str(word);
        cols += word_cols;
    }
    out.push(line);
}

/// Find the exclusive token index where a `function(...)` / `\(...)` expression ends
/// (starting at `fn_idx` in whitespace/comment-filtered `tokens` over `slice`).
fn function_span_end(slice: &str, tokens: &[(Range<usize>, Lexeme)], fn_idx: usize) -> usize {
    let mut j = fn_idx + 1;
    if tokens.get(j).is_some_and(|(_, k)| *k == Lexeme::Open('(')) {
        let mut depth = 0usize;
        while j < tokens.len() {
            match tokens[j].1 {
                Lexeme::Open(_) => depth += 1,
                Lexeme::Close => {
                    depth -= 1;
                    if depth == 0 {
                        j += 1;
                        break;
                    }
                }
                _ => {}
            }
            j += 1;
        }
    }
    if tokens.get(j).is_some_and(|(_, k)| *k == Lexeme::Open('{')) {
        let mut depth = 0usize;
        while j < tokens.len() {
            match tokens[j].1 {
                Lexeme::Open(_) => depth += 1,
                Lexeme::Close => {
                    depth -= 1;
                    if depth == 0 {
                        j += 1;
                        break;
                    }
                }
                _ => {}
            }
            j += 1;
        }
        return j;
    }
    // Braceless function body (e.g. `\(x) x + 10`): advance to end of statement.
    let mut depth = 0usize;
    let body_start = j;
    while j < tokens.len() {
        if j > body_start && depth == 0 {
            let gap = &slice[tokens[j - 1].0.end..tokens[j].0.start];
            let prev_tok = &slice[tokens[j - 1].0.clone()];
            let prev_op = tokens[j - 1].1 == Lexeme::Operator && !lexicon::unary(prev_tok);
            let curr_op = tokens[j].1 == Lexeme::Operator;
            if (gap.contains('\n') && !prev_op && !curr_op)
                || matches!(
                    tokens[j].1,
                    Lexeme::Semicolon | Lexeme::Comma | Lexeme::Close
                )
            {
                break;
            }
        }
        match tokens[j].1 {
            Lexeme::Open(_) => depth += 1,
            Lexeme::Close => {
                if depth == 0 {
                    break;
                }
                depth -= 1;
            }
            _ => {}
        }
        j += 1;
    }
    j
}

// Recursive free-variable scanner over whitespace/comment-filtered R tokens.
// Handles `<-`, `<<-`, `->`, `->>`, `=` (inside `{}` or top level, never call args),
// `::`/`:::` package qualifiers, `$`/`@` members, `for (i in ...)`, parameter defaults,
// and arbitrarily nested `function(...)` / `\(...)` definitions.
fn scan_free_vars(
    slice: &str,
    tokens: &[(Range<usize>, Lexeme)],
    range: Range<usize>,
    bound: &mut std::collections::HashSet<String>,
    params: &mut Vec<String>,
    seen_params: &mut std::collections::HashSet<String>,
) {
    let mut delims: Vec<char> = Vec::new();
    let mut i = range.start;
    while i < range.end {
        let (ref r, kind) = tokens[i];
        let token = &slice[r.clone()];
        let prev = if i > range.start {
            &slice[tokens[i - 1].0.clone()]
        } else {
            ""
        };
        let next = if i + 1 < range.end {
            &slice[tokens[i + 1].0.clone()]
        } else {
            ""
        };
        if matches!(kind, Lexeme::Name | Lexeme::Operator)
            && matches!(token, "function" | "\\")
            && let Some(args) = parameters(&slice[r.end..])
        {
            let end_idx = function_span_end(slice, tokens, i).min(range.end);
            let mut inner_bound = bound.clone();
            for arg in args {
                let p = formal(&arg);
                if !p.is_empty() {
                    inner_bound.insert(p.to_owned());
                }
            }
            // Locate parameter list `(...)` so default value expressions are scanned too.
            let mut j = i + 1;
            if j < end_idx && tokens[j].1 == Lexeme::Open('(') {
                let mut depth = 0usize;
                let mut param_end = j;
                while param_end < end_idx {
                    match tokens[param_end].1 {
                        Lexeme::Open(_) => depth += 1,
                        Lexeme::Close => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                    param_end += 1;
                }
                // Scan each default value after `=` at depth 1 inside `function(...)`.
                let mut k = j + 1;
                let mut d = 0usize;
                while k < param_end {
                    match tokens[k].1 {
                        Lexeme::Open(_) => d += 1,
                        Lexeme::Close => d = d.saturating_sub(1),
                        Lexeme::Operator if d == 0 && &slice[tokens[k].0.clone()] == "=" => {
                            let val_start = k + 1;
                            let mut val_end = val_start;
                            let mut vd = 0usize;
                            while val_end < param_end {
                                match tokens[val_end].1 {
                                    Lexeme::Open(_) => vd += 1,
                                    Lexeme::Close => vd = vd.saturating_sub(1),
                                    Lexeme::Comma if vd == 0 => break,
                                    _ => {}
                                }
                                val_end += 1;
                            }
                            scan_free_vars(
                                slice,
                                tokens,
                                val_start..val_end,
                                &mut inner_bound,
                                params,
                                seen_params,
                            );
                            k = val_end;
                            continue;
                        }
                        _ => {}
                    }
                    k += 1;
                }
                j = (param_end + 1).min(end_idx);
            }
            scan_free_vars(
                slice,
                tokens,
                j..end_idx,
                &mut inner_bound,
                params,
                seen_params,
            );
            i = end_idx;
            continue;
        }
        match kind {
            Lexeme::Open(c) => delims.push(c),
            Lexeme::Close => {
                delims.pop();
            }
            Lexeme::Name
                if !token.starts_with('`')
                    && !reserved(token)
                    && !matches!(prev, "::" | ":::" | "$" | "@")
                    && !matches!(next, "::" | ":::") =>
            {
                let in_call = delims.last() == Some(&'(');
                let is_call = next == "(";
                let is_named_arg = in_call && matches!(prev, "(" | ",") && next == "=";
                let is_right_assign_rhs = prev == "->";
                let is_assign_lhs = next == "<-" || (next == "=" && !in_call);
                let is_for_var = prev == "("
                    && i >= range.start + 2
                    && &slice[tokens[i - 2].0.clone()] == "for"
                    && next == "in";
                if is_assign_lhs || is_right_assign_rhs || is_for_var {
                    bound.insert(token.to_owned());
                } else if !is_call
                    && !is_named_arg
                    && !bound.contains(token)
                    && seen_params.insert(token.to_owned())
                {
                    params.push(token.to_owned());
                }
            }
            _ => {}
        }
        i += 1;
    }
}

impl Source {
    // Find the innermost enclosing `function(...)` or `\(...)` span (braced or braceless) holding `byte`.
    fn enclosing_function_scope(&self, byte: usize) -> Option<(Range<usize>, Vec<String>)> {
        let tokens: Vec<(Range<usize>, Lexeme)> = lex(&self.text)
            .filter(|(_, k)| !matches!(k, Lexeme::Space | Lexeme::Newline | Lexeme::Comment))
            .collect();
        let mut best: Option<(Range<usize>, Vec<String>)> = None;
        for (i, (r, kind)) in tokens.iter().enumerate() {
            if !matches!(kind, Lexeme::Name | Lexeme::Operator)
                || !matches!(&self.text[r.clone()], "function" | "\\")
            {
                continue;
            }
            let end_idx = function_span_end(&self.text, &tokens, i);
            let end_byte = if end_idx > i {
                tokens[end_idx - 1].0.end
            } else {
                r.end
            };
            if r.start <= byte && byte <= end_byte {
                let params = parameters(&self.text[r.end..])
                    .unwrap_or_default()
                    .into_iter()
                    .map(|a| formal(&a).to_owned())
                    .collect();
                let span = r.start..end_byte;
                if best
                    .as_ref()
                    .is_none_or(|(prev, _)| span.len() <= prev.len())
                {
                    best = Some((span, params));
                }
            }
        }
        best
    }

    // Extract the unquoted identifier (and optional namespace qualifier) at `byte`.
    fn symbol_at(&self, byte: usize) -> Option<(Range<usize>, &str, bool)> {
        if self.lines.is_empty() || byte > self.text.len() || !self.text.is_char_boundary(byte) {
            return None;
        }
        let start = self.restart(self.row(byte.min(self.text.len().saturating_sub(1))));
        let mut previous = "";
        for (r, kind) in lex(&self.text[start..]) {
            let r = start + r.start..start + r.end;
            if r.start > byte {
                break;
            }
            if matches!(kind, Lexeme::Space | Lexeme::Newline) {
                continue;
            }
            if r.start <= byte && byte <= r.end {
                if kind == Lexeme::Name && !self.text[r.clone()].starts_with('`') {
                    let member = matches!(previous, "::" | ":::" | "$" | "@");
                    return Some((r.clone(), qualified(&self.text, r), member));
                }
                if r.start < byte && byte < r.end {
                    return None;
                }
            }
            if kind != Lexeme::Comment {
                previous = &self.text[r];
            }
        }
        None
    }

    // Find the column of a function's assigned name on its declaration line.
    fn function_name_column(&self, pos: usize, name: &str) -> (usize, u32) {
        let row = self.row(pos);
        let line_start = self.lines[row].byte;
        let col_byte = self.text[line_start..pos]
            .rfind(name)
            .unwrap_or(pos - line_start);
        let col = self.text[line_start..line_start + col_byte]
            .encode_utf16()
            .count() as u32;
        (row, col)
    }

    // Find the local top-level function definition for `name` (nearest at or above `byte`, else first in file).
    fn local_function_def(&self, name: &str, byte: usize) -> Option<(usize, usize, u32)> {
        let pos = self
            .functions
            .iter()
            .rev()
            .find(|(pos, f)| *pos <= byte && f.name == name)
            .or_else(|| self.functions.iter().find(|(_, f)| f.name == name))
            .map(|(pos, _)| *pos)?;
        let (row, col) = self.function_name_column(pos, name);
        Some((pos, row, col))
    }

    /// Insert an RStudio section comment (`# Title ----`, matching `section_comment`).
    pub fn plan_insert_section(
        &self,
        from: usize,
        to: usize,
        title: Option<&str>,
    ) -> Result<TextPlan, &'static str> {
        let selection = self
            .text
            .get(from..to)
            .filter(|text| !text.contains('\n'))
            .ok_or("Select a title on a single line to insert a section.")?
            .trim();
        if self.literate() && self.code(from, to).is_none() {
            return Err("Place the cursor inside R code to insert a section.");
        }
        let custom = title
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.replace(['\r', '\n'], " "));
        let interactive = custom.is_none() && selection.is_empty();
        let label = custom
            .as_deref()
            .unwrap_or(if interactive { "Section" } else { selection });
        let row = self.row(from);
        let line = self.line(row);
        let line_start = self.lines.get(row).map_or(0, |l| l.byte);
        let line_end = line_start + line.len();
        let indent = &line[..line.len() - line.trim_start().len()];
        let used = indent.chars().count() + 2 + label.chars().count() + 1;
        let dashes = "-".repeat(SECTION_WIDTH.saturating_sub(used).max(4));
        let header = format!("{indent}# {label} {dashes}");
        let label_start = indent.len() + 2;
        let label_range = label_start..label_start + label.len();
        let empty_or_selected_line = self.text[line_start..from].trim().is_empty()
            && self.text[to..line_end].trim().is_empty();
        if empty_or_selected_line {
            let select = interactive.then_some(label_range);
            return Ok(TextPlan {
                from: line_start,
                to: line_end,
                replacement: header,
                select,
                summary: format!("Insert section '{label}' on line {}", row + 1),
            });
        }
        let before = if from == line_start { "" } else { "\n" };
        let after = if to == line_end || self.text[to..].starts_with('\n') {
            ""
        } else {
            "\n"
        };
        let replacement = format!("{before}{header}{after}");
        let select = interactive.then(|| {
            let offset = before.len() + label_range.start;
            offset..offset + label.len()
        });
        Ok(TextPlan {
            from,
            to,
            replacement,
            select,
            summary: format!("Insert section '{label}' at line {}", row + 1),
        })
    }

    /// Insert a roxygen2 documentation skeleton above the function at or enclosing `byte`.
    /// Follows RStudio Desktop's Insert Roxygen Skeleton / roxygen2 7.3 (`@returns`) convention.
    pub fn plan_roxygen_skeleton(&self, byte: usize) -> Result<TextPlan, &'static str> {
        if self.code(byte, byte).is_none() {
            return Err("Place the cursor on or inside an R function.");
        }
        let row = self.row(byte);
        let target = self
            .functions
            .iter()
            .filter_map(|(pos, func)| {
                let decl_row = self.row(*pos);
                let decl_start = self.lines[decl_row].byte;
                let line_end = decl_start + self.line(decl_row).len();
                let body_end = self
                    .braces
                    .iter()
                    .find(|pair| {
                        pair.start > *pos && pair.name.is_some_and(|n| pair.start - n <= *pos)
                    })
                    .map_or(line_end, |pair| pair.end);
                let on_decl = decl_row == row;
                let inside = decl_start <= byte && byte <= body_end;
                let just_above = decl_row == row + 1 && self.line(row).trim().is_empty();
                (on_decl || inside || just_above).then_some((decl_row, decl_start, func))
            })
            .next_back();
        let Some((decl_row, decl_start, func)) = target else {
            return Err("Place the cursor on or inside an R function definition.");
        };
        if decl_row > 0 && self.line(decl_row - 1).trim_start().starts_with("#'") {
            return Err("Roxygen comments already exist above this function.");
        }
        let decl_line = self.line(decl_row);
        let indent = &decl_line[..decl_line.len() - decl_line.trim_start().len()];
        let mut skeleton = String::new();
        let title_start = indent.len() + 3;
        writeln!(skeleton, "{indent}#' Title").unwrap();
        writeln!(skeleton, "{indent}#'").unwrap();
        let params: Vec<&str> = func
            .args
            .iter()
            .map(|arg| formal(arg))
            .filter(|name| !name.is_empty())
            .collect();
        if !params.is_empty() {
            for param in &params {
                writeln!(skeleton, "{indent}#' @param {param}").unwrap();
            }
            writeln!(skeleton, "{indent}#'").unwrap();
        }
        writeln!(skeleton, "{indent}#' @returns").unwrap();
        writeln!(skeleton, "{indent}#' @export").unwrap();
        writeln!(skeleton, "{indent}#'").unwrap();
        writeln!(skeleton, "{indent}#' @examples").unwrap();
        Ok(TextPlan {
            from: decl_start,
            to: decl_start,
            replacement: skeleton,
            select: Some(title_start..title_start + "Title".len()),
            summary: format!(
                "Insert roxygen2 skeleton for '{}' ({} {}) above line {}",
                func.name,
                params.len(),
                if params.len() == 1 { "param" } else { "params" },
                decl_row + 1
            ),
        })
    }

    /// Reflow contiguous `#` or `#'` comment lines around the caret or selection.
    pub fn plan_reflow_comment(
        &self,
        start: usize,
        end: usize,
        width: usize,
    ) -> Result<Option<TextPlan>, &'static str> {
        if self.lines.is_empty() {
            return Err("No comment at the cursor.");
        }
        let width = width.clamp(20, 200);
        let (first_row, last_row, indent, marker) = if start == end {
            let row = self.row(start);
            let Some((indent, marker, _)) = parse_comment_line(self.line(row)) else {
                return Err("Place the cursor on a comment line to reflow.");
            };
            let matches = |r: usize| {
                parse_comment_line(self.line(r)).is_some_and(|(i, m, _)| i == indent && m == marker)
            };
            let mut first = row;
            while first > 0 && matches(first - 1) {
                first -= 1;
            }
            let mut last = row;
            while last + 1 < self.lines.len() && matches(last + 1) {
                last += 1;
            }
            (first, last, indent, marker)
        } else {
            let stop = if end > start && self.text[..end].ends_with('\n') {
                end - 1
            } else {
                end
            };
            let first = self.row(start);
            let last = self.row(stop);
            let mut spec: Option<(&str, &str)> = None;
            for r in first..=last {
                let Some((i, m, _)) = parse_comment_line(self.line(r)) else {
                    return Err("Select only comment lines to reflow.");
                };
                match spec {
                    None => spec = Some((i, m)),
                    Some((si, sm)) if si == i && sm == m => {}
                    _ => {
                        return Err(
                            "Selected comment lines must share the same indentation and marker.",
                        );
                    }
                }
            }
            let Some((indent, marker)) = spec else {
                return Err("Select comment lines to reflow.");
            };
            (first, last, indent, marker)
        };
        let block_start = self.lines[first_row].byte;
        let block_end = self.lines[last_row].byte + self.line(last_row).len();
        let roxygen = marker == "#'";
        let prefix = format!("{indent}{marker} ");
        let blank_line = format!("{indent}{marker}");
        let mut out = Vec::new();
        let mut para: Vec<&str> = Vec::new();
        let flush = |para: &mut Vec<&str>, out: &mut Vec<String>| {
            if !para.is_empty() {
                wrap_paragraph(&prefix, para, width, out);
                para.clear();
            }
        };
        for r in first_row..=last_row {
            let (_, _, body) = parse_comment_line(self.line(r)).unwrap();
            if body.is_empty() {
                flush(&mut para, &mut out);
                out.push(blank_line.clone());
            } else {
                if roxygen && body.starts_with('@') {
                    flush(&mut para, &mut out);
                }
                para.extend(body.split_whitespace());
            }
        }
        flush(&mut para, &mut out);
        let replacement = out.join("\n");
        if replacement == self.text[block_start..block_end] {
            return Ok(None);
        }
        Ok(Some(TextPlan {
            from: block_start,
            to: block_end,
            replacement,
            select: None,
            summary: format!(
                "Reflow comment lines {}-{} to {} columns",
                first_row + 1,
                last_row + 1,
                width
            ),
        }))
    }

    /// Resolve the current code section (or literate report section's R chunks) around `byte`.
    pub fn plan_execute_section(&self, byte: usize) -> Result<SectionRun, &'static str> {
        if self.text.trim().is_empty() {
            return Err("No R code to run.");
        }
        if !self.literate() {
            let section_idx = (0..self.headings.len())
                .rev()
                .find(|&i| self.lines[self.row(self.headings[i])].byte <= byte);
            let (start, end) = match section_idx {
                Some(i) => (
                    self.lines[self.row(self.headings[i])].byte,
                    self.section_end(i),
                ),
                None if !self.headings.is_empty() => {
                    (0, self.lines[self.row(self.headings[0])].byte)
                }
                None => (0, self.text.len()),
            };
            let trimmed_end = self.text[start..end].trim_end_matches('\n').len() + start;
            if self.text[start..trimmed_end].trim().is_empty() {
                return Err("No R code in the current section.");
            }
            let first_line = self.row(start) + 1;
            let last_line = self.row(trimmed_end.saturating_sub(1).max(start)) + 1;
            return Ok(SectionRun::Script {
                range: start..trimmed_end,
                first_line,
                last_line,
            });
        }
        let heading_idx = (0..self.headings.len())
            .rev()
            .find(|&i| self.headings[i] <= byte);
        let (start, end) = match heading_idx {
            Some(i) => {
                let last_row = self.heading_end(i);
                let end = self
                    .row_bytes(0..last_row + 1)
                    .map_or(self.text.len(), |r| r.end);
                (self.headings[i], end)
            }
            None if !self.headings.is_empty() => (0, self.headings[0]),
            None => (0, self.text.len()),
        };
        let bodies: Vec<usize> = self.evaluated(start..end).collect();
        if bodies.is_empty() {
            return Err("No runnable R chunks in the current section.");
        }
        let first_line = self.row(start) + 1;
        let last_line = self.row(end.saturating_sub(1).max(start)) + 1;
        Ok(SectionRun::Chunks {
            bodies,
            first_line,
            last_line,
        })
    }

    /// Execute from the start of the document through the current line (or current report chunk).
    pub fn plan_execute_to_line(&self, byte: usize) -> Result<SectionRun, &'static str> {
        if self.text.trim().is_empty() {
            return Err("No R code to run.");
        }
        if !self.literate() {
            let row = self.row(byte.min(self.text.len().saturating_sub(1)));
            let line_end = self.lines[row].byte + self.line(row).len();
            let trimmed_end = self.text[..line_end].trim_end_matches('\n').len();
            if self.text[..trimmed_end].trim().is_empty() {
                return Err("No R code up to the current line.");
            }
            let last_line = self.row(trimmed_end.saturating_sub(1)) + 1;
            return Ok(SectionRun::Script {
                range: 0..trimmed_end,
                first_line: 1,
                last_line,
            });
        }
        let row = self.row(byte.min(self.text.len().saturating_sub(1)));
        let line_end = self.lines[row].byte + self.line(row).len();
        let limit = self
            .block(byte)
            .map_or(line_end, |block| block.end.max(line_end));
        let bodies: Vec<usize> = self.evaluated(0..limit).collect();
        if bodies.is_empty() {
            return Err("No runnable R chunks up to the current line.");
        }
        Ok(SectionRun::Chunks {
            bodies,
            first_line: 1,
            last_line: self.row(limit.saturating_sub(1)) + 1,
        })
    }

    /// Execute from the current line through the end of the document (or remaining report chunks).
    pub fn plan_execute_from_line(&self, byte: usize) -> Result<SectionRun, &'static str> {
        if self.text.trim().is_empty() {
            return Err("No R code to run.");
        }
        let clamped = byte.min(self.text.len());
        if !self.literate() {
            let row = self.row(clamped);
            let start = self.lines[row].byte;
            let trimmed_end = start + self.text[start..].trim_end_matches('\n').len();
            if self.text[start..trimmed_end].trim().is_empty() {
                return Err("No R code from the current line to the end.");
            }
            return Ok(SectionRun::Script {
                range: start..trimmed_end,
                first_line: row + 1,
                last_line: self.row(trimmed_end.saturating_sub(1).max(start)) + 1,
            });
        }
        let row = self.row(clamped);
        let line_start = self.lines[row].byte;
        let start = self
            .block(clamped)
            .map_or(line_start, |block| block.start.min(line_start));
        let bodies: Vec<usize> = self.evaluated(start..self.text.len()).collect();
        if bodies.is_empty() {
            return Err("No runnable R chunks from the current line to the end.");
        }
        Ok(SectionRun::Chunks {
            bodies,
            first_line: self.row(start) + 1,
            last_line: self.rows(),
        })
    }

    /// Execute the top-level R function definition at or enclosing `byte`.
    pub fn plan_execute_function(&self, byte: usize) -> Result<SectionRun, &'static str> {
        let Some(code_range) = self.code(byte, byte) else {
            return Err("Place the cursor on or inside an R function definition.");
        };
        let row = self.row(byte);
        let tokens: Vec<(Range<usize>, Lexeme)> = lex(&self.text[code_range.clone()])
            .filter(|(_, k)| !matches!(k, Lexeme::Space | Lexeme::Newline | Lexeme::Comment))
            .collect();
        let target = self
            .functions
            .iter()
            .filter_map(|(pos, _)| {
                if !code_range.contains(pos) {
                    return None;
                }
                let decl_row = self.row(*pos);
                let decl_start = self.lines[decl_row].byte;
                let rel_pos = *pos - code_range.start;
                let fn_idx = tokens.iter().position(|(r, _)| r.start == rel_pos)?;
                let end_idx = function_span_end(&self.text[code_range.clone()], &tokens, fn_idx);
                let body_end = if end_idx > fn_idx {
                    code_range.start + tokens[end_idx - 1].0.end
                } else {
                    decl_start + self.line(decl_row).len()
                };
                ((decl_row == row) || (decl_start <= byte && byte <= body_end))
                    .then_some((decl_row, decl_start..body_end))
            })
            .next_back();
        let Some((decl_row, range)) = target else {
            return Err("Place the cursor on or inside an R function definition.");
        };
        let last_line = self.row(range.end.saturating_sub(1).max(range.start)) + 1;
        Ok(SectionRun::Script {
            range,
            first_line: decl_row + 1,
            last_line,
        })
    }

    // Verify `from..to` is a non-empty R selection with balanced delimiters.
    pub(crate) fn checked_selection(
        &self,
        from: usize,
        to: usize,
    ) -> Result<Range<usize>, &'static str> {
        if from >= to {
            return Err("Select an R expression first.");
        }
        let Some(code_range) = self.code(from, to) else {
            return Err("Select code inside a single R script or R chunk.");
        };
        let selected = &self.text[from..to];
        let mut stack = Vec::new();
        let mut has_code = false;
        for (r, kind) in lex(selected) {
            match kind {
                Lexeme::Space | Lexeme::Newline | Lexeme::Comment => {}
                Lexeme::Open(c) => {
                    has_code = true;
                    stack.push(closer(c));
                }
                Lexeme::Close => {
                    has_code = true;
                    let expected = stack.pop();
                    if !expected.is_some_and(|c| selected[r].starts_with(c)) {
                        return Err("Selection has unbalanced brackets.");
                    }
                }
                _ => has_code = true,
            }
        }
        if !has_code {
            return Err("Select an R expression first.");
        }
        if !stack.is_empty() {
            return Err("Selection has unbalanced brackets.");
        }
        Ok(code_range)
    }

    /// Infer free variable parameters for Extract Function, matching R's
    /// `codetools::findGlobals(..., merge = FALSE)$variables` convention.
    ///
    /// Heuristic: runs offline in Wasm so Extract Function stays instant even when R is busy or
    /// stopped. Can miss dynamic/NSE variable uses (such as `assign()`, `get()`, `eval()`,
    /// formulas, or non-standard evaluation in `dplyr`/`ggplot2`). Tested directly against live
    /// R's `codetools::findGlobals(..., merge = FALSE)$variables`.
    pub fn infer_extract_params(
        &self,
        from: usize,
        to: usize,
    ) -> Result<Vec<String>, &'static str> {
        self.checked_selection(from, to)?;
        let slice = &self.text[from..to];
        let tokens: Vec<(Range<usize>, Lexeme)> = lex(slice)
            .filter(|(_, k)| !matches!(k, Lexeme::Space | Lexeme::Newline | Lexeme::Comment))
            .collect();
        let mut bound = std::collections::HashSet::<String>::new();
        let mut params = Vec::<String>::new();
        let mut seen_params = std::collections::HashSet::<String>::new();
        scan_free_vars(
            slice,
            &tokens,
            0..tokens.len(),
            &mut bound,
            &mut params,
            &mut seen_params,
        );
        Ok(params)
    }

    /// Extract the selected R expression into a local variable placed immediately above its statement.
    pub fn plan_extract_variable(
        &self,
        from: usize,
        to: usize,
        name: &str,
    ) -> Result<TextPlan, &'static str> {
        let code_range = self.checked_selection(from, to)?;
        let name = name.trim();
        if !identifier(name) || name.chars().any(|c| c.is_numeric() && !c.is_ascii_digit()) {
            return Err("Enter a valid R variable name.");
        }
        let raw = &self.text[from..to];
        let lead = raw.len() - raw.trim_start().len();
        let trail = raw.len() - raw.trim_end().len();
        let expr_from = from + lead;
        let expr_to = to - trail;
        let expr = &self.text[expr_from..expr_to];
        // Refuse self-shadowing when the chosen variable name is referenced inside the selection.
        for (r, kind) in lex(expr) {
            if kind == Lexeme::Name && &expr[r] == name {
                return Err("Variable name is already referenced in the selected expression.");
            }
        }
        let stmt = super::statement(&self.text[code_range.clone()], expr_from - code_range.start);
        let stmt_start = code_range.start + stmt.start;
        let stmt_row = self.row(stmt_start);
        let stmt_line_start = self.lines[stmt_row].byte;
        let stmt_line = self.line(stmt_row);
        let indent = &stmt_line[..stmt_line.len() - stmt_line.trim_start().len()];
        let replacement = format!(
            "{indent}{name} <- {expr}\n{}{name}",
            &self.text[stmt_line_start..expr_from]
        );
        Ok(TextPlan {
            from: stmt_line_start,
            to: expr_to,
            replacement,
            select: None,
            summary: format!(
                "Extract local variable '{name}' above line {}",
                stmt_row + 1
            ),
        })
    }

    /// Extract the selected R code into a new function with inferred free-variable parameters.
    pub fn plan_extract_function(
        &self,
        from: usize,
        to: usize,
        name: &str,
    ) -> Result<TextPlan, &'static str> {
        let code_range = self.checked_selection(from, to)?;
        let name = name.trim();
        if !identifier(name) || name.chars().any(|c| c.is_numeric() && !c.is_ascii_digit()) {
            return Err("Enter a valid R function name.");
        }
        if self.functions.iter().any(|(_, f)| f.name == name) {
            return Err("A function with that name is already defined in this script.");
        }
        let params = self.infer_extract_params(from, to)?;
        let param_list = params.join(", ");
        let stmt = super::statement(&self.text[code_range.clone()], from - code_range.start);
        let stmt_start = code_range.start + stmt.start;
        let stmt_row = self.row(stmt_start);
        let stmt_line_start = self.lines[stmt_row].byte;
        let stmt_line = self.line(stmt_row);
        let indent = &stmt_line[..stmt_line.len() - stmt_line.trim_start().len()];
        let trim_to = from + self.text[from..to].trim_end_matches('\n').len();
        let selected_raw = self.text[from..trim_to].trim_start_matches('\n');
        let raw_lines: Vec<&str> = selected_raw.split('\n').collect();
        let written: Vec<&str> = raw_lines
            .iter()
            .copied()
            .filter(|l| !l.trim().is_empty())
            .collect();
        let common = super::shared_indent(if written.is_empty() {
            &raw_lines
        } else {
            &written
        });
        let common_chars = common.chars().count();
        let mut body = String::new();
        for (idx, line) in raw_lines.iter().enumerate() {
            if idx > 0 {
                body.push('\n');
            }
            if !line.trim().is_empty() {
                let stripped = line
                    .char_indices()
                    .nth(common_chars)
                    .map_or("", |(i, _)| &line[i..]);
                write!(body, "{indent}  {stripped}").unwrap();
            }
        }
        let def = format!("{indent}{name} <- function({param_list}) {{\n{body}\n{indent}}}");
        let call = format!("{name}({param_list})");
        let end_row = self.row(trim_to.saturating_sub(1).max(from));
        let end_line_end = self.lines[end_row].byte + self.line(end_row).len();
        let whole_lines = self.text[stmt_line_start..from].trim().is_empty()
            && self.text[trim_to..end_line_end].trim().is_empty();
        let (rep_to, replacement) = if whole_lines {
            (end_line_end, format!("{def}\n{indent}{call}"))
        } else {
            (
                trim_to,
                format!("{def}\n{}{call}", &self.text[stmt_line_start..from]),
            )
        };
        Ok(TextPlan {
            from: stmt_line_start,
            to: rep_to,
            replacement,
            select: None,
            summary: format!(
                "Extract function '{name}({param_list})' at line {}",
                stmt_row + 1
            ),
        })
    }

    /// Resolve the exact byte range and code payload to send to R's `styler::style_text`.
    pub fn plan_format_target(
        &self,
        from: usize,
        to: usize,
        reindent: bool,
    ) -> Result<FormatTarget, &'static str> {
        if self.text.trim().is_empty() {
            return Err("No R code to format.");
        }
        let Some(code_range) = self.code(from, to) else {
            return Err("Place the cursor inside R code to format.");
        };
        if self.literate()
            && self
                .current_chunk(self.offset(from) as u32, self.offset(to) as u32)
                .is_none()
        {
            return Err("Place the cursor inside a closed, non-empty R chunk to format.");
        }
        let code_start_row = self.row(code_range.start);
        if reindent {
            let stop = if to > from && self.text[..to].ends_with('\n') {
                to - 1
            } else {
                to
            };
            let first_row = self.row(from);
            let last_row = self.row(stop);
            let rep_from = self.lines[first_row].byte;
            let rep_to = self.lines[last_row].byte + self.line(last_row).len();
            return Ok(FormatTarget {
                from: rep_from,
                to: rep_to,
                code: self.text[code_range].to_owned(),
                base_indent: String::new(),
                first_line: Some(first_row - code_start_row + 1),
                last_line: Some(last_row - code_start_row + 1),
                summary: format!(
                    "Reindent line{} {}{}",
                    if first_row == last_row { "" } else { "s" },
                    first_row + 1,
                    if first_row == last_row {
                        String::new()
                    } else {
                        format!("-{}", last_row + 1)
                    }
                ),
            });
        }
        if from < to {
            let stop = if self.text[..to].ends_with('\n') {
                to - 1
            } else {
                to
            };
            let first_row = self.row(from);
            let last_row = self.row(stop);
            let rep_from = self.lines[first_row].byte;
            let rep_to = self.lines[last_row].byte + self.line(last_row).len();
            let slice = &self.text[rep_from..rep_to];
            let raw_lines: Vec<&str> = slice.split('\n').collect();
            let written: Vec<&str> = raw_lines
                .iter()
                .copied()
                .filter(|l| !l.trim().is_empty())
                .collect();
            let base_indent = super::shared_indent(if written.is_empty() {
                &raw_lines
            } else {
                &written
            });
            return Ok(FormatTarget {
                from: rep_from,
                to: rep_to,
                code: slice.to_owned(),
                base_indent,
                first_line: None,
                last_line: None,
                summary: format!("Reformat lines {}-{}", first_row + 1, last_row + 1),
            });
        }
        Ok(FormatTarget {
            from: code_range.start,
            to: code_range.end,
            code: self.text[code_range].to_owned(),
            base_indent: String::new(),
            first_line: None,
            last_line: None,
            summary: if self.literate() {
                "Reformat current R chunk".into()
            } else {
                "Reformat R script".into()
            },
        })
    }

    /// Return the unqualified symbol name under `byte` when it is a valid R identifier.
    pub fn symbol_name_at(&self, byte: usize) -> Option<String> {
        self.code(byte, byte)?;
        let (range, qualified, member) = self.symbol_at(byte)?;
        if member && !qualified.contains("::") {
            return None;
        }
        let (_, name) = split_topic(qualified);
        let name = if name.is_empty() {
            &self.text[range]
        } else {
            name
        };
        if name.is_empty() || reserved(name) {
            return None;
        }
        Some(name.to_owned())
    }

    fn selected_line_span(&self, from: usize, to: usize) -> (usize, usize) {
        if self.lines.is_empty() {
            return (0, 0);
        }
        let first_row = self.row(from);
        let stop = if to > from && self.text[..to].ends_with('\n') {
            to - 1
        } else {
            to
        };
        let last_row = self.row(stop).max(first_row);
        (first_row, last_row)
    }

    /// Move the selected lines up (`down = false`) or down (`down = true`) by one line.
    pub fn plan_move_lines(&self, from: usize, to: usize, down: bool) -> Option<TextPlan> {
        if self.lines.is_empty() {
            return None;
        }
        let (first_row, last_row) = self.selected_line_span(from, to);
        let total = self.rows();
        if (!down && first_row == 0) || (down && last_row + 1 >= total) {
            return None;
        }
        let block_start = self.lines[first_row].byte;
        let block_end = self.lines[last_row].byte + self.line(last_row).len();
        let rel_from = from.saturating_sub(block_start);
        let rel_to = to.saturating_sub(block_start);
        if !down {
            let prev_row = first_row - 1;
            let prev_start = self.lines[prev_row].byte;
            let prev_line = self.line(prev_row);
            let block = &self.text[block_start..block_end];
            let replacement = format!("{block}\n{prev_line}");
            let sel_end = rel_to.min(block.len());
            Some(TextPlan {
                from: prev_start,
                to: block_end,
                replacement,
                select: Some(rel_from.min(sel_end)..sel_end),
                summary: format!("Move lines {}-{} up", first_row + 1, last_row + 1),
            })
        } else {
            let next_row = last_row + 1;
            let next_end = self.lines[next_row].byte + self.line(next_row).len();
            let next_line = self.line(next_row);
            let block = &self.text[block_start..block_end];
            let replacement = format!("{next_line}\n{block}");
            let shift = next_line.len() + 1;
            let sel_from = shift + rel_from.min(block.len());
            let sel_to = shift + rel_to.min(block.len());
            Some(TextPlan {
                from: block_start,
                to: next_end,
                replacement,
                select: Some(sel_from..sel_to),
                summary: format!("Move lines {}-{} down", first_row + 1, last_row + 1),
            })
        }
    }

    /// Duplicate the selected lines immediately below.
    pub fn plan_copy_lines_down(&self, from: usize, to: usize) -> TextPlan {
        if self.lines.is_empty() {
            return TextPlan {
                from: 0,
                to: 0,
                replacement: String::new(),
                select: Some(0..0),
                summary: "Copy lines down".into(),
            };
        }
        let (first_row, last_row) = self.selected_line_span(from, to);
        let block_start = self.lines[first_row].byte;
        let block_end = self.lines[last_row].byte + self.line(last_row).len();
        let block = &self.text[block_start..block_end];
        let rel_from = from.saturating_sub(block_start).min(block.len());
        let rel_to = to.saturating_sub(block_start).min(block.len());
        let replacement = format!("\n{block}");
        TextPlan {
            from: block_end,
            to: block_end,
            replacement,
            select: Some((1 + rel_from)..(1 + rel_to)),
            summary: format!("Copy lines {}-{} down", first_row + 1, last_row + 1),
        }
    }

    /// Remove the selected line(s) completely, without leaving a stray blank line.
    pub fn plan_remove_lines(&self, from: usize, to: usize) -> TextPlan {
        if self.lines.is_empty() {
            return TextPlan {
                from: 0,
                to: 0,
                replacement: String::new(),
                select: Some(0..0),
                summary: "Remove lines".into(),
            };
        }
        let (first_row, last_row) = self.selected_line_span(from, to);
        let start = self.lines[first_row].byte;
        let end = self.lines[last_row].byte + self.line(last_row).len();
        let (rep_from, rep_to) = if end < self.text.len() && self.text.as_bytes()[end] == b'\n' {
            (start, end + 1)
        } else if start > 0 && self.text.as_bytes()[start - 1] == b'\n' {
            (start - 1, end)
        } else {
            (start, end)
        };
        TextPlan {
            from: rep_from,
            to: rep_to,
            replacement: String::new(),
            select: Some(0..0),
            summary: format!("Remove lines {}-{}", first_row + 1, last_row + 1),
        }
    }

    /// Join the selected lines (or current line with the next line) into a single line.
    pub fn plan_join_lines(&self, from: usize, to: usize) -> Option<TextPlan> {
        if self.lines.is_empty() {
            return None;
        }
        let (first_row, mut last_row) = self.selected_line_span(from, to);
        if first_row == last_row {
            if last_row + 1 >= self.rows() {
                return None;
            }
            last_row += 1;
        }
        let rep_from = self.lines[first_row].byte;
        let rep_to = self.lines[last_row].byte + self.line(last_row).len();
        let mut joined = self.line(first_row).trim_end().to_owned();
        let mut caret = joined.len();
        for row in (first_row + 1)..=last_row {
            let next = self.line(row).trim();
            if next.is_empty() {
                continue;
            }
            if !joined.is_empty()
                && !joined.ends_with(['(', '[', '{'])
                && !next.starts_with([')', ']', '}', ','])
            {
                joined.push(' ');
            }
            caret = joined.len();
            joined.push_str(next);
        }
        Some(TextPlan {
            from: rep_from,
            to: rep_to,
            replacement: joined,
            select: Some(caret..caret),
            summary: format!("Join lines {}-{}", first_row + 1, last_row + 1),
        })
    }

    /// Find the byte offset of the bracket matching the delimiter at or immediately before `byte`.
    pub fn matching_bracket(&self, byte: usize) -> Option<usize> {
        let code_range = self.code(byte, byte)?;
        let slice = &self.text[code_range.clone()];
        let rel = byte.checked_sub(code_range.start)?;
        let mut previous = None;
        let mut stack: Vec<(usize, char)> = Vec::new();
        for (r, kind) in lex(slice) {
            match kind {
                Lexeme::Open(c) => stack.push((r.start, closer(c))),
                Lexeme::Close => {
                    let close_char = slice[r.clone()].chars().next()?;
                    if let Some((open, expected)) = stack.pop()
                        && expected == close_char
                    {
                        // Prefer the delimiter at the caret over the one just before it.
                        if open == rel {
                            return Some(code_range.start + r.end);
                        }
                        if r.start == rel {
                            return Some(code_range.start + open);
                        }
                        if open + 1 == rel {
                            previous = Some(code_range.start + r.end);
                        } else if r.end == rel {
                            previous = Some(code_range.start + open);
                        }
                    }
                }
                _ => {}
            }
        }
        previous
    }

    /// Expand the current selection `from..to` to the next enclosing syntactic R unit.
    pub fn expand_selection(&self, from: usize, to: usize) -> Option<Range<usize>> {
        if self.lines.is_empty() {
            return None;
        }
        let strictly_larger =
            |r: &Range<usize>| r.start <= from && r.end >= to && (r.start < from || r.end > to);
        let mut candidates: Vec<Range<usize>> = Vec::new();
        if let Some(code_range) = self.code(from, to) {
            let slice = &self.text[code_range.clone()];
            let mut stack: Vec<(usize, char, Option<usize>)> = Vec::new();
            let mut prev_name_start: Option<usize> = None;
            for (r, kind) in lex(slice) {
                let abs = (code_range.start + r.start)..(code_range.start + r.end);
                match kind {
                    Lexeme::Name | Lexeme::Number | Lexeme::Text => {
                        if abs.start <= from && to <= abs.end {
                            candidates.push(abs.clone());
                        }
                        if kind == Lexeme::Text {
                            let tok = &slice[r];
                            let closed_plain = tok.len() >= 2
                                && ((tok.starts_with('"') && tok.ends_with('"'))
                                    || (tok.starts_with('\'') && tok.ends_with('\'')));
                            if closed_plain {
                                let inner = (abs.start + 1)..(abs.end - 1);
                                if self.text.is_char_boundary(inner.start)
                                    && self.text.is_char_boundary(inner.end)
                                    && inner.start <= from
                                    && to <= inner.end
                                {
                                    candidates.push(inner);
                                }
                            }
                        }
                        prev_name_start = if kind == Lexeme::Name {
                            Some(abs.start)
                        } else {
                            None
                        };
                    }
                    Lexeme::Open(c) => {
                        stack.push((abs.start, closer(c), prev_name_start));
                        prev_name_start = None;
                    }
                    Lexeme::Close => {
                        prev_name_start = None;
                        if let Some((open, expected, callee)) = stack.pop()
                            && slice[r].starts_with(expected)
                        {
                            let inner = (open + 1)..abs.start;
                            let outer = open..abs.end;
                            if inner.start <= from && to <= inner.end {
                                candidates.push(inner);
                            }
                            if outer.start <= from && to <= outer.end {
                                candidates.push(outer.clone());
                                if let Some(call_start) = callee
                                    && call_start < open
                                {
                                    candidates.push(call_start..abs.end);
                                }
                            }
                        }
                    }
                    Lexeme::Space | Lexeme::Newline | Lexeme::Comment => {}
                    _ => prev_name_start = None,
                }
            }
            let stmt = super::statement(slice, from.saturating_sub(code_range.start));
            let abs_stmt = (code_range.start + stmt.start)..(code_range.start + stmt.end);
            if abs_stmt.start <= from && to <= abs_stmt.end {
                candidates.push(abs_stmt);
            }
            candidates.push(code_range);
        }
        // Current line (without newline) and whole document as fallbacks.
        let row = self.row(from);
        let line_start = self.lines[row].byte;
        let line_end = line_start + self.line(row).len();
        if line_start <= from && to <= line_end {
            candidates.push(line_start..line_end);
        }
        candidates.push(0..self.text.len());
        candidates
            .into_iter()
            .filter(strictly_larger)
            .min_by_key(|r| r.end - r.start)
    }

    /// Expand a built-in Posit RStudio snippet at `byte` (either matching the word before `byte`
    /// when `trigger` is `None`, or inserting the explicitly named `trigger`).
    pub fn plan_snippet(
        &self,
        byte: usize,
        trigger: Option<&str>,
    ) -> Result<TextPlan, &'static str> {
        if self.code(byte, byte).is_none() {
            return Err("Place the cursor inside R code to expand a snippet.");
        }
        let row = self.row(byte);
        let line_start = self.lines[row].byte;
        let before = &self.text[line_start..byte];
        let indent = &before[..before.len() - before.trim_start().len()];
        let (word_start, word) = {
            let word_len = before
                .bytes()
                .rev()
                .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
                .count();
            let start = byte - word_len;
            let prefix = &self.text[line_start..start];
            let valid_boundary = !prefix.ends_with(['.', '$', '@', ':']);
            if valid_boundary {
                (start, &self.text[start..byte])
            } else {
                (byte, "")
            }
        };
        let wanted = trigger.map(str::trim).unwrap_or(word);
        let Some(snippet) = SNIPPETS.iter().find(|s| s.trigger == wanted) else {
            return Err("No matching RStudio snippet found.");
        };
        let replace_from = if trigger.is_none() || word == snippet.trigger {
            word_start
        } else {
            byte
        };
        // Indent every continuation line to match the current line's leading whitespace.
        let mut replacement = String::with_capacity(snippet.body.len() + indent.len() * 4);
        let mut sel_from = snippet.select.map(|(a, _)| a);
        let mut sel_to = snippet.select.map(|(_, b)| b);
        let mut raw_pos = 0usize;
        for (idx, part) in snippet.body.split('\n').enumerate() {
            if idx > 0 {
                replacement.push('\n');
                raw_pos += 1;
                if let Some(a) = sel_from.as_mut()
                    && *a >= raw_pos
                {
                    *a += indent.len();
                }
                if let Some(b) = sel_to.as_mut()
                    && *b >= raw_pos
                {
                    *b += indent.len();
                }
                replacement.push_str(indent);
            }
            replacement.push_str(part);
            raw_pos += part.len();
        }
        let select = sel_from.zip(sel_to).map(|(a, b)| a..b);
        Ok(TextPlan {
            from: replace_from,
            to: byte,
            replacement,
            select,
            summary: format!(
                "Insert '{}' snippet ({})",
                snippet.trigger, snippet.description
            ),
        })
    }

    /// Resolve the definition of the function or symbol under `byte`.
    pub fn plan_go_to_definition(&self, byte: usize) -> Result<DefinitionTarget, String> {
        if self.code(byte, byte).is_none() {
            return Err("Place the cursor on a symbol inside R code.".into());
        }
        let Some((range, qualified_name, member)) = self.symbol_at(byte) else {
            return Err("Place the cursor on a function or symbol name.".into());
        };
        let token = &self.text[range];
        if member && !qualified_name.contains("::") {
            return Err(format!(
                "'{token}' is a member access, not a top-level symbol."
            ));
        }
        let (package, name) = split_topic(qualified_name);
        if name.is_empty() || reserved(name) {
            return Err("Place the cursor on a function or symbol name.".into());
        }
        if package.is_none()
            && let Some((_, row, column)) = self.local_function_def(name, byte)
        {
            return Ok(DefinitionTarget::Local {
                name: name.to_owned(),
                row,
                column,
            });
        }
        if let Some(func) = self.lookup(qualified_name, byte) {
            let topic = (!matches!(func.origin.as_str(), "Source" | "Environment"))
                .then(|| format!("{}::{}", func.origin, func.name));
            return Ok(DefinitionTarget::External {
                name: func.name.clone(),
                origin: func.origin.clone(),
                topic,
            });
        }
        Err(format!("No local definition found for '{qualified_name}'."))
    }

    /// Plan a rename of the function or local variable at `byte` within its lexical scope.
    pub fn plan_rename_in_scope(
        &self,
        byte: usize,
        replacement: Option<&str>,
    ) -> Result<RenamePlan, &'static str> {
        if self.literate() {
            return Err("Rename in scope is available in R scripts.");
        }
        let Some((range, _, member)) = self.symbol_at(byte) else {
            return Err("Place the cursor on a symbol name to rename.");
        };
        if member {
            return Err("Cannot rename a package export or member access.");
        }
        let name = &self.text[range.clone()];
        if reserved(name) || !identifier(name) {
            return Err("Cannot rename a reserved keyword.");
        }
        if let Some(new) = replacement {
            if !identifier(new) || new.chars().any(|c| c.is_numeric() && !c.is_ascii_digit()) {
                return Err("Enter a valid R name.");
            }
            if new == name {
                return Err("Enter a different name.");
            }
        }
        // Find the innermost enclosing function (braced or braceless) whose parameters/body hold `byte`.
        let enclosing = self.enclosing_function_scope(byte);
        let shadowed_in_enclosing = enclosing
            .as_ref()
            .is_some_and(|(_, params)| params.iter().any(|p| p == name));
        if shadowed_in_enclosing
            && replacement.is_some()
            && let Some((scope, _)) = &enclosing
            && let Some((_, function)) = self.functions.iter().find(|(at, _)| *at == scope.start)
        {
            // Offline heuristic. R's match.call can resolve partial arguments only
            // with a known callee. Refuse named direct calls rather than silently
            // changing their binding. Aliases and dynamic calls remain unresolved.
            for (r, kind) in lex(&self.text) {
                if kind == Lexeme::Name
                    && self.text[r.clone()].trim_matches('`') == function.name
                    && let Some(args) = parameters(&self.text[r.end..])
                    && args.iter().any(|arg| formal(arg) != arg)
                {
                    return Err("Review named calls to this function before renaming a parameter.");
                }
            }
        }
        // Top-level local function (not shadowed by an enclosing parameter): probe direct_calls first
        // so a local variable of the same name inside another function falls through cleanly to Local.
        if !shadowed_in_enclosing
            && let Some((_, def_row, _)) = self.local_function_def(name, byte)
            && self
                .direct_calls(def_row, name, None)
                .is_ok_and(|probe| probe.iter().any(|r| r.start <= byte && byte <= r.end))
        {
            let sites = self.direct_calls(def_row, name, replacement)?;
            return Ok(RenamePlan {
                name: name.to_owned(),
                kind: RenameKind::Function,
                def_row: Some(def_row),
                sites,
            });
        }
        // Extract Function's offline heuristic can miss dynamic bindings. A detected
        // capture cannot be safely renamed within just the inner function.
        if !shadowed_in_enclosing
            && let Some((span, _)) = &enclosing
            && self
                .infer_extract_params(span.start, span.end)?
                .iter()
                .any(|free| free == name)
        {
            return Err("Select the definition in the enclosing scope to rename this variable.");
        }
        let scope_range = enclosing
            .map(|(span, _)| span)
            .unwrap_or(0..self.text.len());
        if replacement.is_some() && !self.issues.is_empty() {
            return Err("Resolve syntax errors before renaming.");
        }
        let slice = &self.text[scope_range.clone()];
        let tokens: Vec<(Range<usize>, Lexeme)> = lex(slice)
            .filter(|(_, k)| !matches!(k, Lexeme::Space | Lexeme::Newline | Lexeme::Comment))
            .collect();
        // Offline heuristic: even a shadowing formal cannot hide an enclosing write.
        // Without R's evaluation environment we cannot resolve indexed or replacement
        // targets safely. This can also refuse unrelated writes in the same scope.
        if tokens.iter().any(|(r, kind)| {
            *kind == Lexeme::Operator && lexicon::enclosing_assignment(&slice[r.clone()])
        }) {
            return Err("Review the assignment to the enclosing scope before renaming.");
        }
        let mut sites = Vec::new();
        let mut uncertain = false;
        // Track open parentheses: true if this `(` is a `function(...)` / `\(...)` parameter list.
        let mut parens: Vec<bool> = Vec::new();
        let mut i = 0usize;
        while i < tokens.len() {
            let (ref r, kind) = tokens[i];
            let token = &slice[r.clone()];
            let prev = i.checked_sub(1).map_or("", |p| &slice[tokens[p].0.clone()]);
            // Skip nested function scopes that re-declare `name` as a formal parameter.
            if i > 0
                && matches!(kind, Lexeme::Name | Lexeme::Operator)
                && matches!(token, "function" | "\\")
                && let Some(args) = parameters(&slice[r.end..])
                && args.iter().any(|a| formal(a) == name)
            {
                i = function_span_end(slice, &tokens, i);
                continue;
            }
            match kind {
                Lexeme::Open('(') => {
                    parens.push(matches!(prev, "function" | "\\"));
                }
                Lexeme::Close => {
                    if token == ")" {
                        parens.pop();
                    }
                }
                Lexeme::Name if !matches!(prev, "::" | ":::" | "$" | "@") => {
                    let next = tokens.get(i + 1).map_or("", |n| &slice[n.0.clone()]);
                    let in_call_arg_lhs =
                        parens.last() == Some(&false) && matches!(prev, "(" | ",") && next == "=";
                    if !in_call_arg_lhs {
                        if replacement == Some(token.trim_matches('`')) {
                            return Err("That name is already used in this scope.");
                        }
                        if token.trim_matches('`') == name {
                            if token == name {
                                sites.push(scope_range.start + r.start..scope_range.start + r.end);
                            } else {
                                uncertain = true;
                            }
                        }
                    }
                }
                _ => {}
            }
            i += 1;
        }
        if !sites.iter().any(|r| r.start <= byte && byte <= r.end) {
            return Err("Cannot rename a named call argument label.");
        }
        if replacement.is_some() && uncertain {
            return Err("Resolve backtick-quoted uses of this name before renaming.");
        }
        Ok(RenamePlan {
            name: name.to_owned(),
            kind: RenameKind::Local,
            def_row: None,
            sites,
        })
    }

    /// Build the single minimal range replacement for a rename plan's sorted byte ranges.
    pub fn apply_rename(
        &self,
        sites: &[Range<usize>],
        new_name: &str,
    ) -> Option<(usize, usize, String)> {
        let from = sites.first()?.start;
        let mut cursor = from;
        let mut text = String::new();
        for site in sites {
            if site.start < cursor || site.end > self.text.len() {
                return None;
            }
            text.push_str(&self.text[cursor..site.start]);
            text.push_str(new_name);
            cursor = site.end;
        }
        Some((from, cursor, text))
    }

    pub fn issue(&self, byte: usize) -> Option<&Issue> {
        let i = self
            .issues
            .partition_point(|e| e.byte <= byte)
            .checked_sub(1)?;
        let issue = &self.issues[i];
        (byte - issue.byte < issue.bytes).then_some(issue)
    }

    pub fn byte(&self, offset: u32) -> usize {
        let i = self.lines.partition_point(|l| l.offset <= offset as usize);
        let Some(line) = self.lines.get(i.saturating_sub(1)) else {
            return 0;
        };
        line.byte + byte_at_utf16(&self.text[line.byte..], offset - line.offset as u32)
    }

    pub fn row(&self, byte: usize) -> usize {
        self.lines
            .partition_point(|l| l.byte <= byte)
            .saturating_sub(1)
    }

    pub fn line_offset(&self, row: usize) -> Option<u32> {
        self.lines.get(row)?.offset.try_into().ok()
    }

    // On demand only. Match direct syntactic calls, never a package export,
    // member, arbitrary expression or string. Ambiguous bindings block edits.
    pub fn direct_calls(
        &self,
        row: usize,
        name: &str,
        replacement: Option<&str>,
    ) -> Result<Vec<Range<usize>>, &'static str> {
        let line = self.lines.get(row).ok_or("Definition changed.")?;
        let start = self.text.len() - self.text[line.byte..].trim_start().len();
        let mut sites = Vec::new();
        let mut previous = "";
        let mut uncertain = false;
        let mut calls = Vec::new();
        let mut replacement_target = false;
        if self.literate() {
            return Err("Find calls in an R script.");
        }
        if let Some(new) = replacement
            && (!identifier(new) || new.chars().any(|c| c.is_numeric() && !c.is_ascii_digit()))
        {
            return Err("Enter a valid R name.");
        }
        for (r, kind) in lex(&self.text) {
            let token = &self.text[r.clone()];
            if matches!(kind, Lexeme::Space | Lexeme::Comment | Lexeme::Newline) {
                continue;
            }
            // f(x) <- value dispatches to the distinct replacement function f<-.
            if matches!(token, "->" | "->>")
                || replacement_target && matches!(token, "<-" | "<<-" | "=" | "[" | "$" | "@")
            {
                uncertain = true;
            }
            replacement_target = false;
            match kind {
                Lexeme::Open(_) => calls.push(previous == name),
                Lexeme::Close => {
                    replacement_target = calls.pop().unwrap_or_default();
                    if replacement_target && let Some(parent) = calls.last_mut() {
                        *parent = true;
                    }
                }
                _ => {}
            }
            if kind == Lexeme::Name && !matches!(previous, "::" | ":::" | "$" | "@") {
                if replacement == Some(token.trim_matches('`')) {
                    return Err("That name is already in this script.");
                }
                if token.trim_matches('`') == name {
                    if token == name
                        && (r.start == start
                            || r.start > start
                                && self.text[r.end..]
                                    .trim_start_matches([' ', '\t'])
                                    .starts_with('('))
                    {
                        sites.push(r);
                    } else {
                        uncertain = true;
                    }
                }
            }
            previous = token;
        }
        if sites.first().is_none_or(|r| r.start != start) {
            return Err("Definition changed.");
        }
        if replacement.is_some() && (uncertain || !self.issues.is_empty()) {
            return Err("Resolve syntax errors or other uses of this name before renaming.");
        }
        Ok(sites)
    }

    /// The offset at a column of a row, no further than its end and never inside a character.
    pub fn place(&self, row: usize, column: u32) -> u32 {
        let start = self.line_offset(row).unwrap_or_default();
        let length = self.line(row).encode_utf16().count() as u32;
        self.offset(self.byte(start + column.min(length))) as u32
    }

    pub fn offset(&self, byte: usize) -> usize {
        let Some(line) = self.lines.get(self.row(byte)) else {
            return 0;
        };
        line.offset + self.text[line.byte..byte].encode_utf16().count()
    }

    pub fn inserted(&self, edit: Edit) -> &str {
        &self.text[self.byte(edit.from as u32)..self.byte(edit.end as u32)]
    }

    // A native insertion or deletion leaves a collapsed caret just after
    // the replacement. The remaining suffix is unchanged, even for graphemes.
    pub fn input(&mut self, caret: u32, length: u32, insert: &str) -> Option<Edit> {
        self.kept = Default::default();
        if self.lines.is_empty() || insert.contains('\r') {
            return None;
        }
        let old_len = self.text.len();
        let end = caret as usize;
        let from = end.checked_sub(insert.encode_utf16().count())?;
        let to = self
            .offset(old_len)
            .checked_sub(length.checked_sub(caret)? as usize)?;
        if to < from || (insert.is_empty() && to == from) {
            return None;
        }
        let start = self.byte(from as u32);
        let stop = self.byte(to as u32);
        if self.offset(start) != from || self.offset(stop) != to {
            return None;
        }
        // Most report edits only move the following chunks. Rescan when a
        // line break or a changed fence could alter the language boundary.
        let prose = self.literate()
            && !insert.contains('\n')
            && self.row(start) == self.row(stop)
            && self.code(start, start).is_none()
            && !self.boundary(start)
            && !(start == old_len && self.blocks.last().is_some_and(|r| r.end == start));
        self.text.replace_range(start..stop, insert);
        if prose && !self.boundary(start) {
            let bytes = self.text.len() as isize - old_len as isize;
            let delta = end as isize - to as isize;
            let resume = self.row(start) + 1;
            self.shift_suffix(stop, resume, bytes, delta);
            let next = self.chunks.partition_point(|r| r.start < stop);
            for r in &mut self.chunks[next..] {
                r.start = r.start.saturating_add_signed(bytes);
                r.end = r.end.saturating_add_signed(bytes);
            }
            // A chunk in another language can also hold the edit.
            let next = self.blocks.partition_point(|r| r.end <= start);
            for r in &mut self.blocks[next..] {
                if r.start >= stop {
                    r.start = r.start.saturating_add_signed(bytes);
                }
                r.end = r.end.saturating_add_signed(bytes);
            }
            let next = self.headings.partition_point(|at| *at < stop);
            for at in &mut self.headings[next..] {
                *at = at.saturating_add_signed(bytes);
            }
            if self.front > start {
                self.front = self.front.saturating_add_signed(bytes);
            }
        } else {
            self.rescan(old_len, start, old_len - stop);
        }
        Some(Edit { from, to, end })
    }

    fn restart(&self, mut row: usize) -> usize {
        while row > 0 && !self.lines[row].restart {
            row -= 1;
        }
        self.lines[row].byte
    }

    // At a lexer restart no delimiter or string spans the newline. A plot
    // chain can still cross it via an operator on either side or a comment.
    pub fn pipe_prefix(&self, cursor: usize) -> &str {
        let mut end = cursor;
        let mut leading = true;
        while end > 0 {
            let start = self.restart(self.row(end - 1));
            let mut tokens = lex(&self.text[start..end])
                .map(|(_, kind)| kind)
                .filter(|kind| !matches!(kind, Lexeme::Space | Lexeme::Newline | Lexeme::Comment));
            if let Some(first) = tokens.next() {
                if !leading && tokens.last().unwrap_or(first) != Lexeme::Operator {
                    break;
                }
                leading = first == Lexeme::Operator;
            }
            end = start;
        }
        &self.text[end..cursor]
    }

    pub fn update(&mut self, text: String) -> Option<Edit> {
        if self.lines.is_empty() {
            self.lines.push(Line {
                restart: true,
                ..Line::default()
            });
        }
        let old = &self.text;
        let (prefix, suffix) = unchanged(old, &text);
        if prefix == old.len() && prefix == text.len() {
            return None;
        }
        self.latex_sections = None;
        let old_len = old.len();
        let stop = old_len - suffix;
        let from = self.offset(prefix);
        let to = self.offset(stop);
        // Chunks often open alike, so cutting or pasting one can match a few lines too far down.
        // Report the equal change at the fence, where the chunk and its results begin.
        let slide = self
            .block(prefix)
            .map(|block| block.start)
            .filter(|&start| {
                let shared = &old.as_bytes()[start..prefix];
                let change = if stop == prefix {
                    &text.as_bytes()[..text.len() - suffix]
                } else {
                    &old.as_bytes()[..stop]
                };
                (stop == prefix || text.len() - suffix == prefix)
                    && change.len() >= prefix + shared.len()
                    && change.ends_with(shared)
            })
            .map_or(0, |start| from - self.offset(start));
        let first = self.row(prefix);
        let starts = self.lines[first..=self.row(stop)].iter().map(|l| l.offset);
        let starts: Vec<_> = starts.collect();
        self.text = text;
        self.rescan(old_len, prefix, suffix);
        let rows = self.row(self.text.len() - suffix) + 1 - first;
        self.kept = if rows == starts.len() {
            (first, starts)
        } else {
            Default::default()
        };
        Some(Edit {
            from: from - slide,
            to: to - slide,
            end: self.offset(self.text.len() - suffix) - slide,
        })
    }

    /// Where the line that held this offset begins after the last edit. One edit can replace
    /// a word in many lines, or undo that, and what belongs to a line stays with it.
    pub fn follow(&self, at: usize) -> Option<usize> {
        let (first, starts) = &self.kept;
        let index = starts
            .partition_point(|start| *start <= at)
            .checked_sub(1)?;
        Some(self.lines.get(first + index)?.offset)
    }

    pub fn literate(&self) -> bool {
        self.kind != Kind::Script
    }

    pub fn code(&self, start: usize, end: usize) -> Option<Range<usize>> {
        if !self.literate() {
            return Some(0..self.text.len());
        }
        self.chunks
            .get(self.chunks.partition_point(|r| r.end <= start))
            .filter(|r| r.contains(&start) && end <= r.end)
            .cloned()
    }

    pub fn current_chunk(&self, start: u32, end: u32) -> Option<Range<usize>> {
        if !self.literate() {
            return None;
        }
        self.code(self.byte(start), self.byte(end))
            .filter(|body| self.runnable(body))
    }

    // An open fence supports editing, but must never turn the rest of the
    // document into an implicit execution or approval target.
    fn runnable(&self, body: &Range<usize>) -> bool {
        self.closed(body) && !self.text[body.clone()].trim().is_empty()
    }

    fn closed(&self, body: &Range<usize>) -> bool {
        let next = self.text[body.end..].split('\n').next().unwrap_or_default();
        let cut = self.kind == Kind::Markdown && r4vs_report::engine(next).is_some();
        body.end < self.text.len() && !cut
    }

    fn chunks_from(&self, bytes: Range<usize>) -> impl Iterator<Item = &Range<usize>> {
        self.chunks
            .iter()
            .skip_while(move |body| body.start < bytes.start)
            .take_while(move |body| body.start < bytes.end)
    }

    /// Whether an R chunk here has no end. The ones after it can need what it would have made.
    pub fn unclosed(&self, bytes: Range<usize>) -> bool {
        self.chunks_from(bytes).any(|body| !self.closed(body))
    }

    // The fence row and body offset of each chunk that can run and starts in view, and
    // whether chunks above it can run first. RStudio leaves that out of the setup chunk.
    pub fn chunk_heads(&self, rows: Range<usize>) -> impl Iterator<Item = (usize, usize, bool)> {
        let first = self.lines.get(rows.start).map_or(0, |line| line.byte);
        self.chunks[self.chunks.partition_point(|r| r.start <= first)..]
            .iter()
            .map(|body| (self.row(body.start) - 1, body))
            .take_while(move |(row, _)| *row < rows.end)
            .filter(|(_, body)| self.runnable(body))
            .map(|(row, body)| {
                let above = !self.option(body, "label", |v| v == "setup")
                    && self.evaluated(0..body.start).next().is_some();
                (row, self.offset(body.start), above)
            })
    }

    // The body offsets a run of several chunks executes. Like RStudio it leaves out eval=FALSE.
    pub fn evaluated(&self, bytes: Range<usize>) -> impl Iterator<Item = usize> {
        self.chunks_from(bytes)
            .filter(|body| self.runnable(body))
            .filter(|body| options::flag(self.with_header(body), "eval") != Some(false))
            .map(|body| self.offset(body.start))
    }

    /// Where the chunk with this body starts and ends, with its fences, in offsets.
    pub fn whole(&self, body: usize) -> Option<Range<usize>> {
        let block = self.block(self.byte(body as u32))?;
        Some(self.offset(block.start)..self.offset(block.end))
    }

    /// The body of the chunk whose first line starts here, if it can run.
    pub fn fenced(&self, fence: usize) -> Option<usize> {
        self.fenced_body(self.byte(fence as u32))
            .map(|(offset, _)| offset)
    }

    pub fn fenced_body(&self, start: usize) -> Option<(usize, Range<usize>)> {
        self.block(start).filter(|block| block.start == start)?;
        let body = self.lines.get(self.row(start) + 1)?;
        self.current_chunk(body.offset as u32, body.offset as u32)
            .map(|range| (body.offset, range))
    }

    /// The chunk whose first line is this row, and where it starts.
    pub fn chunk_at(&self, row: usize) -> Option<(usize, &str)> {
        let start = self.lines.get(row)?.byte;
        let block = self
            .block(start)
            .filter(|block| self.row(block.start) == row)?;
        Some((start, &self.text[start..block.end]))
    }

    /// Whether another chunk than the one that starts here has the name. knitr refuses two.
    pub fn has_label(&self, name: &str, start: usize) -> bool {
        !name.is_empty()
            && self.blocks.iter().any(|block| {
                let head = self.lines[self.row(block.start)].byte;
                head != start && options::get(&self.text[head..block.end], "label") == Some(name)
            })
    }

    /// The smallest replacement that turns the text at a byte into the new one: UTF-16 offsets
    /// here and bytes of the new text. None when the document has other text there now.
    pub fn replaced(
        &self,
        start: usize,
        old: &str,
        new: &str,
    ) -> Option<(Range<u32>, Range<usize>)> {
        if !self.text.get(start..)?.starts_with(old) {
            return None;
        }
        let same = |(a, b): &(char, char)| a == b;
        let mut before: usize = old
            .chars()
            .zip(new.chars())
            .take_while(same)
            .map(|(c, _)| c.len_utf8())
            .sum();
        let after: usize = old[before..]
            .chars()
            .rev()
            .zip(new[before..].chars().rev())
            .take_while(same)
            .map(|(c, _)| c.len_utf8())
            .sum();
        // The editing command needs text to insert, so a removal repeats the character before it.
        if new.len() - after == before {
            before -= old[..before].chars().next_back()?.len_utf8();
        }
        let at = |byte| u32::try_from(self.offset(start + byte)).ok();
        Some((
            at(before)?..at(old.len() - after)?,
            before..new.len() - after,
        ))
    }

    // Reads one option of an R chunk from its header or its leading #| lines.
    fn option(&self, body: &Range<usize>, name: &str, test: impl Fn(&str) -> bool) -> bool {
        options::get(self.with_header(body), name).is_some_and(test)
    }

    fn with_header(&self, body: &Range<usize>) -> &str {
        &self.text[self.lines[self.row(body.start) - 1].byte..body.end]
    }

    // The rows RStudio's section arrows stop at, headings and chunks in order.
    pub fn section(&self, row: usize, down: bool) -> Option<usize> {
        let stops = self
            .headings
            .iter()
            .chain(self.blocks.iter().map(|b| &b.start));
        let rows = stops.map(|at| self.row(*at));
        if down {
            rows.filter(|r| *r > row).min()
        } else {
            rows.filter(|r| *r < row).max()
        }
    }

    /// The row and column of a byte, both from zero.
    pub fn position(&self, byte: usize) -> (usize, usize) {
        let row = self.row(byte);
        let start = self.lines.get(row).map_or(0, |line| line.byte);
        (row, self.text[start..byte].chars().count())
    }

    fn chunk_title(&self, index: usize) -> (usize, String) {
        let block = &self.blocks[index];
        let row = self.row(block.start);
        let label = options::get(&self.text[self.lines[row].byte..block.end], "label");
        let label = label.filter(|l| !l.is_empty()).map(|l| format!(": {l}"));
        (
            row,
            format!("Chunk {}{}", index + 1, label.unwrap_or_default()),
        )
    }

    // The innermost section, function or test in a script around a byte. The filter gets the
    // start of the heading or brace.
    fn scope_around(&self, byte: usize, keep: impl Fn(usize) -> bool) -> Option<Scope> {
        let section = (0..self.headings.len()).rev().find_map(|index| {
            let start = self.headings[index];
            if self.lines[self.row(start)].byte > byte {
                return None;
            }
            let end = self.section_end(index);
            let inside = byte < end || byte == end && !self.text[end..].starts_with('#');
            (inside && keep(start)).then_some(Scope {
                start,
                end,
                section: true,
                index,
            })
        });
        let function = self
            .braces
            .iter()
            .enumerate()
            .rev()
            .find_map(|(index, pair)| {
                let (start, end) = (pair.start - pair.name?, pair.end);
                let inside = start <= byte && byte <= end;
                (inside && keep(pair.start)).then_some(Scope {
                    start,
                    end,
                    section: false,
                    index,
                })
            });
        let inner = |scope: &Option<Scope>| scope.as_ref().map(|scope| scope.start);
        if inner(&section) > inner(&function) {
            section
        } else {
            function
        }
    }

    // The title of a scope, with its arguments for the list of the status line. The outline
    // leaves out functions without a name.
    fn scope_title(&self, scope: &Scope, full: bool) -> Option<String> {
        if scope.section {
            let (_, title) = section_comment(self.comment(scope.start))?;
            return Some(title.to_owned());
        }
        let head = &self.text[scope.start..self.braces[scope.index].start];
        let code = |kind| !matches!(kind, Lexeme::Space | Lexeme::Newline | Lexeme::Comment);
        let mut tokens = lex(head).filter(|(_, kind)| code(*kind));
        // The end of the code before the function, without comments.
        let mut before = 0;
        let (range, _) = tokens.find(|(r, kind)| {
            let found = matches!(kind, Lexeme::Name | Lexeme::Operator)
                && ["function", "\\", "test_that"].contains(&&head[r.clone()]);
            if !found {
                before = r.end;
            }
            found
        })?;
        if &head[range.clone()] == "test_that" {
            let (text, _) = tokens.find(|(_, kind)| *kind == Lexeme::Text)?;
            let text = &head[text];
            return Some(match full {
                true => format!("test_that({text})"),
                false => text.trim_matches(['"', '\'']).to_owned(),
            });
        }
        let name = assigned(&head[..before]);
        if !full {
            return name.map(str::to_owned);
        }
        let args = parameters(&head[range.end..]).unwrap_or_default();
        let args: Vec<_> = args.iter().map(|arg| formal(arg)).collect();
        let args = args.join(", ");
        Some(format!("{}({args})", name.unwrap_or("<function>")))
    }

    // The sections, functions and tests of a script, each one level below the one around it.
    fn scopes(&self, full: bool) -> Vec<Entry> {
        if self.literate() {
            return Vec::new();
        }
        let sections = self
            .headings
            .iter()
            .enumerate()
            .map(|(index, start)| Scope {
                start: *start,
                end: self.section_end(index),
                section: true,
                index,
            });
        let functions = self.braces.iter().enumerate().filter_map(|(index, pair)| {
            Some(Scope {
                start: pair.start - pair.name?,
                end: pair.end,
                section: false,
                index,
            })
        });
        let mut scopes: Vec<_> = sections.chain(functions).collect();
        scopes.sort_unstable_by_key(|scope| scope.start);
        let mut around: Vec<usize> = Vec::new();
        let entry = |scope: Scope| {
            while around.pop_if(|end| *end <= scope.start).is_some() {}
            let title = self.scope_title(&scope, full)?;
            around.push(scope.end);
            Some(Entry {
                row: self.row(scope.start),
                level: around.len().min(7),
                title,
                section: scope.section,
            })
        };
        scopes.into_iter().filter_map(entry).collect()
    }

    /// The lines of the outline.
    pub fn contents(&self) -> Vec<Entry> {
        let heading = |(row, level, title): (usize, usize, &str)| Entry {
            row,
            level,
            title: title.to_owned(),
            section: true,
        };
        let mut contents = self.scopes(false);
        contents.extend(self.outline().map(heading));
        contents
    }

    /// Replaces the instant LaTeX heuristic with the sections LaTeX itself reported for the
    /// current revision. Cleared automatically on any subsequent document edit.
    pub fn set_latex_sections(&mut self, mut sections: Vec<(usize, usize, String)>) {
        sections.retain(|(row, _, _)| *row < self.lines.len());
        sections.sort_by_key(|(row, _, _)| *row);
        let top = sections
            .iter()
            .map(|(_, level, _)| *level)
            .min()
            .unwrap_or(1);
        for (_, level, _) in &mut sections {
            *level = (*level).saturating_sub(top) + 1;
        }
        self.latex_sections = Some(sections);
    }

    // The level and title of the heading starting at byte `at` (ATX, Setext, or LaTeX heuristic).
    fn heading_at(&self, at: usize) -> Option<(usize, &str)> {
        let rest = &self.text[at..];
        let mut lines = rest.lines();
        let line = lines.next()?;
        if let Some(found) = self.kind.heading(line) {
            return Some(found);
        }
        if self.kind == Kind::Markdown
            && let Some(level) = Kind::setext_level(lines.next()?)
        {
            let title = line.trim();
            if !title.is_empty() {
                let title = match title.rfind('{') {
                    Some(i) if title.ends_with('}') => &title[..i],
                    _ => title,
                };
                return Some((level, title.trim()));
            }
        }
        None
    }

    /// Whether the document has a section, chunk, function or test to go to.
    pub fn has_sections(&self) -> bool {
        self.latex_sections
            .as_ref()
            .map_or(!self.headings.is_empty(), |sections| !sections.is_empty())
            || !self.blocks.is_empty()
            || self.braces.iter().any(|pair| pair.name.is_some())
    }

    /// The first and last row of the chunk, section, function or test that holds this byte.
    pub fn part_at(&self, byte: usize) -> Option<(usize, usize)> {
        if !self.literate() {
            let scope = self.scope_around(byte, |_| true)?;
            let row = self.row(scope.start);
            // A section folds to the line above the brace that ends it, where the caret can be.
            let last = match scope.section {
                true => self.fold(row).unwrap_or(row).max(self.row(byte)),
                false => self.row(scope.end),
            };
            return Some((row, last));
        }
        Some(match self.report_part(byte)? {
            Ok(chunk) => {
                let block = &self.blocks[chunk];
                (self.row(block.start), self.row(block.end - 1))
            }
            Err(heading) => {
                if let Some(sections) = &self.latex_sections {
                    let (row, own, _) = &sections[heading];
                    let next = sections[heading + 1..]
                        .iter()
                        .find(|(_, level, _)| level <= own);
                    let end = next.map_or(self.lines.len(), |(r, _, _)| *r) - 1;
                    (*row, end)
                } else {
                    (self.row(self.headings[heading]), self.heading_end(heading))
                }
            }
        })
    }

    // The chunk that holds this byte, or else the heading above it.
    fn report_part(&self, byte: usize) -> Option<Result<usize, usize>> {
        let index = self.blocks.partition_point(|r| r.end <= byte);
        if self.blocks.get(index).is_some_and(|r| r.start <= byte) {
            return Some(Ok(index));
        }
        if let Some(sections) = &self.latex_sections {
            let row = self.row(byte);
            let above = sections.partition_point(|(r, _, _)| *r <= row);
            return above.checked_sub(1).map(Err);
        }
        let above = self.headings.partition_point(|at| *at <= byte);
        above.checked_sub(1).map(Err)
    }

    // The last row before the next heading on the same level or above.
    fn heading_end(&self, i: usize) -> usize {
        let level = |at: usize| Some(self.heading_at(at)?.0);
        let own = level(self.headings[i]);
        let mut below = self.headings[i + 1..].iter();
        let next = below.find(|&&next| level(next) <= own);
        next.map_or(self.lines.len(), |next| self.row(*next)) - 1
    }

    /// The chunk, section or function that holds this byte, as its row and title.
    pub fn section_at(&self, byte: usize) -> Option<(usize, String)> {
        if !self.literate() {
            let scope = self.scope_around(byte, |_| true)?;
            return Some((self.row(scope.start), self.scope_title(&scope, true)?));
        }
        let heading = match self.report_part(byte)? {
            Ok(chunk) => return Some(self.chunk_title(chunk)),
            Err(heading) => heading,
        };
        if let Some(sections) = &self.latex_sections {
            let (row, _, title) = &sections[heading];
            return Some((*row, title.clone()));
        }
        let at = self.headings[heading];
        let (_, title) = self.heading_at(at)?;
        Some((self.row(at), title.to_owned()))
    }

    /// Every section, chunk and function in order. A chunk lies one level below its section.
    pub fn sections(&self) -> impl Iterator<Item = (usize, usize, String)> {
        let scopes = self.scopes(true).into_iter();
        let scopes = scopes.map(|entry| (entry.row, entry.level, entry.title));
        let mut sections = self.outline().peekable();
        let mut chunks = (0..self.blocks.len())
            .map(|i| self.chunk_title(i))
            .peekable();
        let mut depth = 1;
        std::iter::from_fn(move || {
            let chunk = chunks.peek().map(|(row, _)| *row);
            let first = |(row, _, _): &(usize, usize, &str)| chunk.is_none_or(|c| *row < c);
            if let Some((row, level, title)) = sections.next_if(first) {
                depth = level + 1;
                return Some((row, level, title.to_owned()));
            }
            chunks.next().map(|(row, title)| (row, depth, title))
        })
        .chain(scopes)
    }

    // The row, level and title of each heading.
    pub fn outline(&self) -> std::vec::IntoIter<(usize, usize, &str)> {
        if let Some(sections) = &self.latex_sections {
            return sections
                .iter()
                .map(|(row, level, title)| (*row, *level, title.as_str()))
                .collect::<Vec<_>>()
                .into_iter();
        }
        // An article starts with \section, a book with \chapter. Neither leaves a gap above.
        let top = match self.kind {
            Kind::Markdown => 1,
            _ => self
                .headings
                .iter()
                .filter_map(|at| Some(self.heading_at(*at)?.0))
                .min()
                .unwrap_or(1),
        };
        self.headings
            .iter()
            .filter_map(|at| {
                let (level, title) = self.heading_at(*at)?;
                Some((self.row(*at), level + 1 - top, title))
            })
            .collect::<Vec<_>>()
            .into_iter()
    }

    // The last row RStudio hides when the front matter, chunk or section starting here is folded.
    pub fn fold(&self, row: usize) -> Option<usize> {
        let at = self.lines.get(row)?.byte;
        if !self.literate() {
            return self.fold_code(row).filter(|last| *last > row);
        }
        let last = if self.front_start() == Some(at) {
            self.row(self.front - 1)
        } else if let Some(block) = self.block(at).filter(|block| block.start == at) {
            self.row(block.end - 1)
        } else {
            let i = self.headings.binary_search(&at).ok()?;
            // RStudio folds only the chunks of a LaTeX document.
            if self.kind != Kind::Markdown {
                return None;
            }
            self.heading_end(i)
        };
        (last > row).then_some(last)
    }

    // RStudio folds a section comment to the next one on its level or above, but never out of the
    // braces around it. Another line folds from the outermost brace it leaves open.
    fn fold_code(&self, row: usize) -> Option<usize> {
        let line = self.row_bytes(row..row + 1)?;
        let Some(i) = self.section_on(&line) else {
            let from = self.braces.partition_point(|pair| pair.start < line.start);
            let on_line = self.braces[from..]
                .iter()
                .take_while(|p| p.start < line.end);
            let pair = on_line.into_iter().find(|pair| pair.end >= line.end)?;
            return Some(self.row(pair.end));
        };
        let end = self.section_end(i);
        Some(if end == self.text.len() {
            self.lines.len() - 1
        } else {
            self.row(end) - 1
        })
    }

    // Where the section ends: the line of the next, the brace around it or the end of the text.
    fn section_end(&self, i: usize) -> usize {
        let (at, (nesting, distance)) = (self.headings[i], self.nesting[i]);
        // A brace that is never closed holds the rest of the text.
        let around = self
            .braces
            .binary_search_by_key(&(at - distance), |pair| pair.start);
        let end = around.map_or(self.text.len(), |pair| self.braces[pair].end);
        let level = |at: usize| section_comment(self.comment(at)).map_or(0, |(level, _)| level);
        let own = level(at);
        let next = (i + 1..self.headings.len())
            .take_while(|next| self.headings[*next] < end)
            .find(|next| {
                let other = level(self.headings[*next]);
                self.nesting[*next].0 == nesting && (own == 0 || other == 0 || other <= own)
            });
        next.map_or(end, |next| self.lines[self.row(self.headings[next])].byte)
    }

    fn comment(&self, at: usize) -> &str {
        self.text[at..].lines().next().unwrap_or_default()
    }

    fn section_on(&self, line: &Range<usize>) -> Option<usize> {
        let i = self.headings.partition_point(|at| *at < line.start);
        self.headings.get(i).filter(|at| **at < line.end).map(|_| i)
    }

    /// The line that ends a folded part and is drawn after its first. A section has none.
    pub fn fold_end(&self, row: usize) -> &str {
        let section = match self.row_bytes(row..row + 1) {
            Some(line) if !self.literate() => self.section_on(&line).is_some(),
            _ => self
                .lines
                .get(row)
                .is_some_and(|line| self.headings.binary_search(&line.byte).is_ok()),
        };
        match self.fold(row) {
            Some(last) if !section => self.line(last).trim_start(),
            _ => "",
        }
    }

    /// The first row of what RStudio folds at the caret, the innermost part of a report or the
    /// innermost section, function or test in a script.
    pub fn fold_around(&self, byte: usize) -> Option<usize> {
        let row = self.row(byte);
        if !self.literate() {
            let scope = self.scope_around(byte, |start| self.fold(self.row(start)).is_some())?;
            return Some(self.row(match scope.section {
                true => scope.start,
                false => self.braces[scope.index].start,
            }));
        }
        let at = self.lines.get(row)?.byte;
        let start = if at < self.front {
            self.front_start().filter(|start| *start <= at)?
        } else if let Some(block) = self.block(at) {
            block.start
        } else {
            *self.headings[..self.headings.partition_point(|h| *h <= at)].last()?
        };
        let start = self.row(start);
        self.fold(start).map(|_| start)
    }

    // The rows in view that start a part to fold.
    pub fn folds(&self, rows: Range<usize>) -> impl Iterator<Item = usize> {
        let from = self
            .lines
            .get(rows.start)
            .map_or(self.text.len(), |l| l.byte);
        let to = self.lines.get(rows.end).map_or(self.text.len(), |l| l.byte);
        let starts = self
            .front_start()
            .filter(|start| (from..to).contains(start));
        let blocks = &self.blocks[self.blocks.partition_point(|b| b.start < from)
            ..self.blocks.partition_point(|b| b.start < to)];
        let headings = &self.headings[self.headings.partition_point(|h| *h < from)
            ..self.headings.partition_point(|h| *h < to)];
        let braces = &self.braces[self.braces.partition_point(|b| b.start < from)
            ..self.braces.partition_point(|b| b.start < to)];
        let mut rows: Vec<_> = starts
            .into_iter()
            .chain(blocks.iter().map(|b| b.start))
            .chain(braces.iter().map(|b| b.start))
            .chain(headings.iter().copied())
            .map(|at| self.row(at))
            .collect();
        rows.sort_unstable();
        rows.dedup();
        rows.into_iter().filter(|row| self.fold(*row).is_some())
    }

    // Fold All closes the parts that lie in no other part.
    pub fn outer_folds(&self) -> Vec<usize> {
        let mut starts: Vec<_> = self.folds(0..self.lines.len()).collect();
        let mut end = 0;
        starts.retain(|&row| {
            let outer = row >= end;
            if outer {
                end = self.fold(row).unwrap_or(row) + 1;
            }
            outer
        });
        starts
    }

    pub fn rows(&self) -> usize {
        self.lines.len()
    }

    pub fn line(&self, row: usize) -> &str {
        let bytes = self.row_bytes(row..row + 1).unwrap_or_default();
        self.text[bytes].trim_end_matches('\n')
    }

    // What Insert Chunk types over a selection and where the caret lands in it.
    pub fn new_chunk(&self, from: usize, to: usize, language: &str) -> Option<(String, usize)> {
        let (open, close) = self.kind.fences(language)?;
        let start = self.lines.get(self.row(from))?.byte;
        let before = if from == start { "" } else { "\n" };
        // Inside an R chunk it splits the chunk, like RStudio.
        if let Some(body) = self.chunks.iter().find(|r| r.start <= from && to <= r.end) {
            // The new fences must match those of the chunk, with their indentation.
            let header = self.line(self.row(body.start - 1));
            let fence = match self.kind {
                Kind::Markdown => header.split('{').next().unwrap_or_default().trim_end(),
                _ => "",
            };
            let close = if fence.is_empty() { close } else { fence };
            let open = format!("{fence}{}", open.trim_start_matches('`'));
            let head = format!("{before}{close}\n\n{open}\n");
            let caret = head.len();
            let mut text = head + &self.text[from..to];
            // The rest of the chunk is still R.
            if self.kind == Kind::Markdown
                && language != "r"
                && !self.text[to..body.end].trim().is_empty()
            {
                let line = if text.ends_with('\n') && from < to {
                    ""
                } else {
                    "\n"
                };
                text.push_str(&format!("{line}{fence}\n\n{fence}{{r}}\n"));
            }
            return Some((text, caret));
        }
        if from < self.front
            || self
                .blocks
                .iter()
                .any(|r| r.start < to.max(from + 1) && from < r.end)
        {
            return None;
        }
        let after = if self.text[to..].is_empty() || self.text[to..].starts_with('\n') {
            ""
        } else {
            "\n"
        };
        let code = self.text[from..to].trim_end_matches('\n');
        let caret = before.len() + open.len() + 1;
        Some((format!("{before}{open}\n{code}\n{close}{after}"), caret))
    }

    pub fn row_bytes(&self, rows: Range<usize>) -> Option<Range<usize>> {
        let end = self.lines.get(rows.end).map_or(self.text.len(), |l| l.byte);
        Some(self.lines.get(rows.start)?.byte..end)
    }

    /// Where the chunks that begin in this part of the text begin.
    pub fn chunk_starts(&self, part: Range<usize>) -> impl Iterator<Item = usize> {
        let from = self.blocks.partition_point(|b| b.start < part.start);
        let blocks = self.blocks[from..].iter().map(|b| b.start);
        blocks.take_while(move |start| *start < part.end)
    }

    // A chunk's text. The line break after its closing fence is missing at the end of a file.
    pub fn chunk(&self, block: Range<usize>) -> &str {
        self.text[block].trim_end_matches('\n')
    }

    // The chunk holding this byte, from its opening to its closing fence.
    pub fn block(&self, byte: usize) -> Option<Range<usize>> {
        self.blocks
            .get(self.blocks.partition_point(|r| r.end <= byte))
            .filter(|r| r.start <= byte)
            .cloned()
    }

    // The rows from opening to closing fence of each chunk in view, in any language.
    pub fn chunk_blocks(&self, rows: Range<usize>) -> impl Iterator<Item = Range<usize>> {
        let first = self.lines.get(rows.start).map_or(0, |line| line.byte);
        self.blocks[self.blocks.partition_point(|r| r.end <= first)..]
            .iter()
            .map(|block| self.row(block.start)..self.row(block.end - 1) + 1)
            .take_while(move |block| block.start < rows.end)
    }

    // Where the front matter starts, below any blank lines.
    fn front_start(&self) -> Option<usize> {
        (self.front > 0).then(|| self.text.len() - self.text.trim_start().len())
    }

    // A line that opens or closes a chunk, a section or the front matter, or stands above it.
    fn boundary(&self, at: usize) -> bool {
        let start = self.lines[self.row(at)].byte;
        let rest = &self.text[start..];
        let line = rest.split('\n').next().unwrap_or_default();
        if self.kind == Kind::Markdown && self.text[..start + line.len()].trim().is_empty() {
            return true;
        }
        // A fence can stand in a quote.
        let line = line.trim_start_matches([' ', '\t', '>']);
        let marks: &[&str] = match self.kind {
            Kind::Markdown | Kind::Script => &["```", "~~~", "#", "---", "...", "="],
            Kind::Sweave => &["<<", "@"],
            Kind::Latex => &[],
        };
        marks.iter().any(|mark| line.starts_with(mark)) || self.kind.heading(line).is_some()
    }

    fn index_chunks(&mut self) {
        self.chunks.clear();
        self.blocks.clear();
        self.headings.clear();
        self.front = 0;
        if self.kind != Kind::Markdown {
            return self.index_tex();
        }
        self.front = r4vs_report::front_matter(&self.text);
        let mut reader = Reader::default();
        // The header of the open chunk and the start of its code, if it can run as R from here.
        let mut open: Option<(usize, Option<usize>)> = None;
        let mut at = self.front;
        // Pandoc treats a single-line paragraph followed by `===` or `---` as a Setext heading,
        // but not a multiline paragraph or a thematic break followed by `---`.
        enum Prev {
            None,
            Candidate(usize),
            Multi,
        }
        let mut prev_text = Prev::None;
        for line in self.text[at..].split_inclusive('\n') {
            let next = at + line.len();
            let part = reader.read(line);
            // A new header also ends the chunk before it.
            if matches!(part, Part::Open(_) | Part::Close)
                && let Some((head, code)) = open.take()
            {
                self.chunks.extend(code.map(|code| code..at));
                self.blocks
                    .push(head..if part == Part::Close { next } else { at });
            }
            if let Part::Open(engine) = part {
                // The marks of a quote are not R.
                let r = engine.eq_ignore_ascii_case("r") && line.trim_start().starts_with('`');
                open = Some((at, r.then_some(next)));
                prev_text = Prev::None;
            } else if part == Part::Text {
                if self.kind.heading(line).is_some() {
                    self.headings.push(at);
                    prev_text = Prev::None;
                } else if Kind::setext_level(line).is_some() {
                    if let Prev::Candidate(prev) = prev_text {
                        self.headings.push(prev);
                    }
                    prev_text = Prev::None;
                } else if !line.trim().is_empty() {
                    prev_text = match prev_text {
                        Prev::None => Prev::Candidate(at),
                        Prev::Candidate(_) | Prev::Multi => Prev::Multi,
                    };
                } else {
                    prev_text = Prev::None;
                }
            } else {
                prev_text = Prev::None;
            }
            at = next;
        }
        if let Some((head, code)) = open {
            self.chunks.extend(code.map(|code| code..at));
            self.blocks.push(head..at);
        }
    }

    fn index_tex(&mut self) {
        // The header of the open chunk and the start of its code.
        let mut open: Option<(usize, usize)> = None;
        let mut at = 0;
        for line in self.text.split_inclusive('\n') {
            let next = at + line.len();
            let sweave = self.kind == Kind::Sweave;
            let header = sweave && sweave_header(line).is_some();
            if let Some((head, body)) = open {
                // A new header also ends the chunk before it.
                let end = sweave_end(line);
                if end || header {
                    self.chunks.push(body..at);
                    self.blocks.push(head..if end { next } else { at });
                    open = None;
                }
            } else if self.kind.heading(line).is_some() {
                self.headings.push(at);
            }
            if header {
                open = Some((at, next));
            }
            at = next;
        }
        if let Some((head, body)) = open {
            self.chunks.push(body..at);
            self.blocks.push(head..at);
        }
    }

    // Only resume at a newline outside all strings and delimiters. A quote edit
    // can change the meaning of every subsequent line, even with identical text.
    fn rescan(&mut self, old_len: usize, prefix: usize, suffix: usize) {
        if self.literate() {
            self.index_chunks();
        }
        let text = &self.text;
        let start = if self.literate() {
            0
        } else {
            self.restart(self.row(prefix))
        };
        let first = self.row(start);
        let mut lines = Vec::new();
        let mut errors = Vec::new();
        let mut functions = Vec::new();
        let mut stack = Vec::new();
        // Where the brackets in the stack are, for a script, with the start of the name and
        // whether it is a test.
        let mut opened: Vec<(usize, Option<usize>, bool)> = Vec::new();
        let mut braces: Vec<Braces> = Vec::new();
        // The last token, and where the function or test begins whose braces can come now.
        let mut last = 0..0;
        let mut before_last = 0..0;
        let mut named = None;
        let (mut headings, mut nesting) = (Vec::new(), Vec::new());
        let mut syntax = Syntax::default();
        let mut offset = self.lines[first].offset;
        let mut resume = self.lines.len();
        let mut end = old_len;
        let mut delta = 0;
        let mut line_start = start;
        let mut declaration = false;
        // A fence edit can change the language of every following line. Keep
        // prose as a single gap between independent R lexer runs.
        let mut previous = 0;
        let tail = text.len()..text.len();
        let report = self.chunks.iter().chain([&tail]).flat_map(|chunk| {
            let gap = previous..chunk.start;
            previous = chunk.end;
            std::iter::once((gap, Lexeme::Space)).chain(
                lex(&text[chunk.clone()])
                    .map(move |(r, k)| (r.start + chunk.start..r.end + chunk.start, k)),
            )
        });
        let tokens = (!self.literate())
            .then(|| lex(&text[start..]))
            .into_iter()
            .flatten()
            .chain(self.literate().then_some(report).into_iter().flatten());
        for (r, kind) in tokens {
            let at = start + r.start;
            let token = &text[at..start + r.end];
            let prose = kind == Lexeme::Space && token.contains('\n');
            if prose {
                syntax = Syntax::default();
                stack.clear();
                opened.clear();
                declaration = false;
            }
            if !matches!(kind, Lexeme::Space | Lexeme::Newline) {
                declaration = false;
            }
            let mut problem = syntax.check(kind, token, stack.last().copied());
            let mut closed = None;
            match kind {
                Lexeme::Open(c) => {
                    stack.push(closer(c));
                    let before = &text[last.clone()];
                    // A function names the braces after its arguments, a test those among them.
                    let name = match before {
                        _ if c == '{' => named.or_else(|| {
                            let (_, name, test) = *opened.last()?;
                            name.filter(|_| test)
                        }),
                        "function" | "\\" | "test_that" if c == '(' => {
                            Some(name_start(text, before_last.clone(), last.start))
                        }
                        _ => None,
                    };
                    opened.push((at, name, before == "test_that"));
                }
                Lexeme::Close => {
                    let expected = stack.pop();
                    let open = opened.pop();
                    if !expected.is_some_and(|c| token.starts_with(c)) {
                        problem = Some(Problem::Delimiter(expected));
                    } else if let Some((open, name, test)) = open
                        && !self.literate()
                    {
                        if token == "}" {
                            braces.push(Braces {
                                start: open,
                                end: at,
                                name: name.map(|name| open - name),
                            });
                        } else if !test {
                            closed = name;
                        }
                    }
                }
                Lexeme::Comment if !self.literate() && section_comment(token).is_some() => {
                    headings.push(at);
                    let open = |i: usize| (stack[i] == '}').then(|| at - opened[i].0);
                    let distance = (0..stack.len()).rev().find_map(open).unwrap_or_default();
                    nesting.push((stack.iter().filter(|c| **c == '}').count(), distance));
                }
                Lexeme::Name | Lexeme::Operator
                    if stack.is_empty() && matches!(token, "function" | "\\") =>
                {
                    declaration = true;
                    if let Some(f) = definition(&text[line_start..at], &text[start + r.end..]) {
                        functions.push((at, f));
                    }
                }
                _ => {}
            }
            if !matches!(kind, Lexeme::Space | Lexeme::Newline | Lexeme::Comment) {
                before_last = std::mem::replace(&mut last, at..start + r.end);
                named = closed;
            }
            if let Some(problem) = problem {
                errors.push(Issue {
                    byte: at,
                    offset,
                    bytes: token.len(),
                    problem,
                });
            }
            if token.contains('\n') {
                // A function can come on a later line than its name and before its braces.
                let assigns = is_assignment(&text[last.clone()]);
                let whole = stack.is_empty() && !declaration && !assigns && named.is_none();
                let restart = prose || kind == Lexeme::Newline && whole;
                if restart {
                    (before_last, last) = (0..0, 0..0);
                }
                for (i, c) in token.char_indices() {
                    offset += c.len_utf16();
                    if c == '\n' {
                        line_start = at + i + 1;
                        lines.push(Line {
                            byte: line_start,
                            offset,
                            restart,
                        });
                    }
                }
                if !self.literate() && restart && line_start >= text.len() - suffix {
                    let before = old_len - (text.len() - line_start);
                    if let Ok(index) = self.lines.binary_search_by_key(&before, |l| l.byte)
                        && self.lines[index].restart
                    {
                        resume = index + 1;
                        end = before;
                        delta = offset as isize - self.lines[index].offset as isize;
                        break;
                    }
                }
            } else {
                offset += token.encode_utf16().count();
            }
        }
        let bytes = text.len() as isize - old_len as isize;
        let from = self.issues.partition_point(|e| e.byte < start);
        let to = self.issues.partition_point(|e| e.byte < end);
        let funcs = self.functions.partition_point(|(at, _)| *at < start)
            ..self.functions.partition_point(|(at, _)| *at < end);
        let pairs = self.braces.partition_point(|pair| pair.start < start)
            ..self.braces.partition_point(|pair| pair.start < end);
        let heads = self.headings.partition_point(|at| *at < start)
            ..self.headings.partition_point(|at| *at < end);
        self.shift_suffix(end, resume, bytes, delta);
        self.lines.splice(first + 1..resume, lines);
        self.issues.splice(from..to, errors);
        self.functions.splice(funcs, functions);
        if !self.literate() {
            braces.sort_unstable_by_key(|pair| pair.start);
            self.braces.splice(pairs, braces);
            self.nesting.splice(heads.clone(), nesting);
            self.headings.splice(heads, headings);
        }
    }

    fn shift_suffix(&mut self, end: usize, resume: usize, bytes: isize, delta: isize) {
        if bytes == 0 && delta == 0 {
            return;
        }
        for l in &mut self.lines[resume..] {
            l.byte = l.byte.saturating_add_signed(bytes);
            l.offset = l.offset.saturating_add_signed(delta);
        }
        let first = self.issues.partition_point(|e| e.byte < end);
        for e in &mut self.issues[first..] {
            e.byte = e.byte.saturating_add_signed(bytes);
            e.offset = e.offset.saturating_add_signed(delta);
        }
        let first = self.functions.partition_point(|(at, _)| *at < end);
        for (at, _) in &mut self.functions[first..] {
            *at = at.saturating_add_signed(bytes);
        }
        if self.literate() {
            return;
        }
        let first = self.braces.partition_point(|pair| pair.start < end);
        for pair in &mut self.braces[first..] {
            pair.start = pair.start.saturating_add_signed(bytes);
            pair.end = pair.end.saturating_add_signed(bytes);
        }
        let first = self.headings.partition_point(|at| *at < end);
        for at in &mut self.headings[first..] {
            *at = at.saturating_add_signed(bytes);
        }
    }

    pub fn paint(&self, rows: Range<usize>) -> String {
        if rows.start >= self.lines.len() {
            return Default::default();
        }
        let start = self.restart(rows.start);
        let end = self.lines.get(rows.end).map_or(self.text.len(), |l| l.byte);
        if self.literate() {
            let mut cursor = self.lines[rows.start].byte;
            let mut html = String::new();
            for chunk in &self.chunks {
                if chunk.end <= cursor {
                    continue;
                }
                if chunk.start >= end {
                    break;
                }
                if cursor < chunk.start {
                    self.paint_prose(cursor..chunk.start, &mut html);
                }
                let b = chunk.end.min(end);
                let mut code = chunk.start;
                if self.kind == Kind::Markdown {
                    code += languages::options(&self.text[chunk.clone()]);
                }
                let options = cursor.max(chunk.start)..code.min(b);
                if !options.is_empty() {
                    cursor = options.end;
                    languages::paint_options(&self.text[options], &mut html);
                }
                if code >= b {
                    cursor = cursor.max(b);
                    continue;
                }
                let a = code.max(start);
                html.push_str(&paint_tokens(
                    &self.text[a..b],
                    cursor.saturating_sub(a)..b - a,
                    Some((self, a)),
                ));
                cursor = b;
            }
            self.paint_prose(cursor..end, &mut html);
            html
        } else {
            paint_tokens(
                &self.text[start..end],
                self.lines[rows.start].byte - start..end - start,
                Some((self, start)),
            )
        }
    }

    // Whole lines outside the R chunks. Fences recede so the code between them stands out.
    fn paint_prose(&self, range: Range<usize>, html: &mut String) {
        let mut at = range.start;
        while at < range.end {
            if self.kind == Kind::Markdown
                && let Some((language, code)) = self.foreign(at)
            {
                let end = code.end.min(range.end);
                let visible = at - code.start..end - code.start;
                languages::paint(language, &self.text[code], visible, html);
                at = end;
                continue;
            }
            let rest = &self.text[at..range.end];
            let line = rest.split_inclusive('\n').next().unwrap();
            let start = line.trim_start();
            let block = self.blocks.partition_point(|r| r.end <= at);
            if self.kind != Kind::Markdown {
                if self.blocks.get(block).is_some_and(|r| r.start <= at) {
                    span("fence", line, html);
                } else {
                    paint_tex(line, html);
                }
            } else if ["```", "~~~", ":::"]
                .iter()
                .any(|mark| line.trim_start_matches([' ', '\t', '>']).starts_with(mark))
            {
                span("fence", line, html);
            } else if at < self.front {
                paint_yaml(line, html);
            } else if self.headings.binary_search(&at).is_ok() {
                span("mark", line, html);
            } else if start.starts_with('>') {
                span("s", line, html);
            } else if start.starts_with("<!--") {
                span("c", line, html);
            } else {
                paint_markdown(line, html);
            }
            at += line.len();
        }
    }

    // The language and code of the chunk around a byte, without its fences.
    fn foreign(&self, byte: usize) -> Option<(&str, Range<usize>)> {
        let block = self.block(byte)?;
        let text = &self.text[block.clone()];
        let start = block.start + text.find('\n')? + 1;
        let last = text.trim_end_matches('\n').rfind('\n')? + 1;
        let closed = text[last..]
            .trim_start_matches([' ', '\t', '>'])
            .starts_with('`');
        let end = if closed {
            block.start + last
        } else {
            block.end
        };
        (start..end)
            .contains(&byte)
            .then(|| (options::language(text), start..end))
    }
}

pub fn span(style: &str, text: &str, html: &mut String) {
    for part in ["<span class=", style, ">", &super::escape(text), "</span>"] {
        html.push_str(part);
    }
}

pub fn paint_yaml(line: &str, html: &mut String) {
    let start = line.trim_start();
    if start.starts_with('#') {
        return span("c", line, html);
    }
    if matches!(start.trim_end(), "---" | "...") {
        return span("fence", line, html);
    }
    let value = match line.split_once(':') {
        Some((key, value))
            if (value.is_empty() || value.starts_with([' ', '\n', '\r']))
                && !key.contains(['"', '\'', '#']) =>
        {
            span("mark", key, html);
            html.push(':');
            value
        }
        _ => line,
    };
    if value.trim_start().starts_with(['"', '\'']) {
        span("s", value, html);
    } else {
        html.push_str(&super::escape(value));
    }
}

// Commands, braces and comments, as RStudio colors LaTeX.
fn paint_tex(line: &str, html: &mut String) {
    let mut plain = 0;
    let mut at = if line.len() > 8192 { line.len() } else { 0 };
    while let Some(i) = line[at..].find(['\\', '{', '}', '%']) {
        let start = at + i;
        let (style, end) = match line.as_bytes()[start] {
            b'%' => ("c", line.len()),
            b'\\' => {
                let rest = &line[start + 1..];
                let name = rest
                    .find(|c: char| !c.is_ascii_alphabetic())
                    .unwrap_or(rest.len());
                // An escaped sign such as \% is one character.
                let sign = rest.chars().next().map_or(0, char::len_utf8);
                ("mark", start + 1 + name.max(sign))
            }
            _ => ("fence", start + 1),
        };
        html.push_str(&super::escape(&line[plain..start]));
        span(style, &line[start..end], html);
        (plain, at) = (end, end);
    }
    html.push_str(&super::escape(&line[plain..]));
}

// Colors only. The text must keep the width of the textarea above it.
fn paint_markdown(line: &str, html: &mut String) {
    let mut plain = 0;
    // Searching for closing marks repeats, so data pasted on one huge line stays plain.
    let mut at = if line.len() > 8192 { line.len() } else { 0 };
    while at < line.len() {
        let rest = &line[at..];
        let close = |open: &str, end: &str| {
            let inner = rest.strip_prefix(open)?;
            let n = inner.find(end).filter(|n| *n > 0)?;
            (!inner.starts_with(' ') || open == "`").then_some(open.len() + n + end.len())
        };
        let word = line[..at].ends_with(char::is_alphanumeric);
        let link = || {
            let label = rest.strip_prefix('[')?.find("](")? + 1;
            let url = rest[label + 2..].find(')')? + label + 2;
            Some((label, url))
        };
        let found = close("`", "`")
            .map(|n| ("fence", n))
            .or_else(|| Some(("mark", close("**", "**").or_else(|| close("__", "__"))?)))
            .or_else(|| (!word).then_some(("soft", close("*", "*").or_else(|| close("_", "_"))?)));
        if let Some((style, n)) = found {
            html.push_str(&super::escape(&line[plain..at]));
            span(style, &rest[..n], html);
            at += n;
            plain = at;
        } else if let Some((label, url)) = link() {
            html.push_str(&super::escape(&line[plain..at + 1]));
            span("mark", &rest[1..label], html);
            html.push_str("](");
            span("url", &rest[label + 2..url], html);
            at += url;
            plain = at;
        } else {
            let mut chars = rest.chars();
            // A backslash keeps the next character as text.
            let first = chars.next().unwrap();
            at += first.len_utf8();
            if first == '\\' {
                at += chars.next().map_or(0, char::len_utf8);
            }
        }
    }
    html.push_str(&super::escape(&line[plain..]));
}

/// The byte lengths on either side of one replacement, without splitting characters.
pub(super) fn unchanged(old: &str, new: &str) -> (usize, usize) {
    let prefix = old.floor_char_boundary(common(old.as_bytes(), new.as_bytes(), false));
    let same = common(&old.as_bytes()[prefix..], &new.as_bytes()[prefix..], true);
    (prefix, old.len() - old.ceil_char_boundary(old.len() - same))
}

// Compare unchanged text a machine block at a time, including on large pastes.
fn common(a: &[u8], b: &[u8], reverse: bool) -> usize {
    let n = a.len().min(b.len());
    let mut i = 0;
    let chunk = |len: usize, i: usize, k: usize| {
        if reverse {
            len - i - k..len - i
        } else {
            i..i + k
        }
    };
    while i + 64 <= n && a[chunk(a.len(), i, 64)] == b[chunk(b.len(), i, 64)] {
        i += 64;
    }
    while i < n && a[chunk(a.len(), i, 1)] == b[chunk(b.len(), i, 1)] {
        i += 1;
    }
    i
}

#[derive(Default, Debug, PartialEq)]
pub struct Function {
    pub extra: Vec<String>,
    pub docs: Vec<(
        std::borrow::Cow<'static, str>,
        std::borrow::Cow<'static, str>,
    )>,
    pub version: Option<String>,
    pub needs_page: bool,
    pub failed: bool,
    pub name: String,
    pub origin: String,
    pub summary: String,
    pub args: Vec<String>,
    pub example: String,
}

fn definition(before: &str, after: &str) -> Option<Function> {
    let before = before.trim_end();
    let name = before
        .strip_suffix("<-")
        .or_else(|| before.strip_suffix('='))?
        .trim();
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_alphanumeric() || "._".contains(c))
    {
        return None;
    }
    Some(Function {
        name: name.into(),
        origin: "Source".into(),
        summary: "Function in this script".into(),
        args: parameters(after)?,
        ..Function::default()
    })
}

fn parameters(after: &str) -> Option<Vec<String>> {
    let body = after.trim_start().strip_prefix('(')?;
    let mut args = Vec::new();
    // The argument, without the comments around it.
    let mut arg = 0..0;
    let mut depth = 0;
    for (r, k) in lex(body) {
        match k {
            Lexeme::Open(_) => depth += 1,
            Lexeme::Close | Lexeme::Comma if depth == 0 => {
                if !arg.is_empty() {
                    args.push(body[arg].to_owned());
                }
                if k == Lexeme::Close {
                    return Some(args);
                }
                arg = 0..0;
                continue;
            }
            Lexeme::Close => depth -= 1,
            Lexeme::Comment | Lexeme::Space | Lexeme::Newline => continue,
            _ => {}
        }
        arg = if arg.is_empty() { r } else { arg.start..r.end };
    }
    None
}

static REFERENCE: LazyLock<Vec<Function>> = LazyLock::new(reference::functions);

fn formal(arg: &str) -> &str {
    arg.split('=').next().unwrap_or_default().trim()
}

impl Function {
    fn unmatched(&self, arg: &str) -> bool {
        !(self.version.is_some() && self.args.is_empty())
            && !self.parameters().any(|n| n == arg)
            && self
                .args
                .iter()
                .map(|s| formal(s))
                .take_while(|s| *s != "...")
                .filter(|s| s.starts_with(arg))
                .count()
                != 1
    }

    fn parameters(&self) -> impl Iterator<Item = &str> {
        self.args
            .iter()
            .map(|arg| formal(arg))
            .chain(self.extra.iter().map(String::as_str))
            .filter(|s| identifier(s))
    }

    fn detail(&self, arg: &str) -> String {
        self.docs
            .iter()
            .find(|(name, _)| *name == arg)
            .map_or_else(|| self.summary.clone(), |(_, text)| text.to_string())
    }
}

#[derive(Default, Debug)]
pub struct Card {
    pub definition: Option<(usize, String)>,
    pub fix_offset: Option<usize>,
    pub environment: bool,
    pub reference: Option<String>,
    pub request: Option<(String, String)>,
    pub retry: Option<String>,
    pub title: String,
    pub detail: String,
    pub signature: Vec<String>,
    pub active: String,
    pub example: String,
    pub topic: Option<String>,
    pub choices: Vec<(String, String)>,
    pub replace: Range<usize>,
    pub warning: bool,
}

impl Card {
    fn describe(&mut self, f: &Function, arg: &str) {
        self.retry = f.failed.then(|| f.origin.clone());
        self.environment = f.origin == "Environment";
        self.title = if f.version.is_none() && matches!(f.origin.as_str(), "Source" | "Environment")
        {
            format!("{} · {}", f.name, f.origin)
        } else {
            let topic = format!("{}::{}", f.origin, f.name);
            self.reference = Some(f.version.as_ref().map_or_else(
                || format!("R {}", reference::version()),
                |v| format!("{} {v}", f.origin),
            ));
            self.request = f.needs_page.then(|| (f.origin.clone(), f.name.clone()));
            self.topic = Some(topic.clone());
            topic
        };
        self.active = arg.into();
        self.signature = f.args.clone();
        self.detail = f.detail(arg);
        self.example = f.example.clone();
    }

    pub fn evidence(&self) -> String {
        let mut lines = vec![self.title.clone()];
        if let Some((line, _)) = self.definition {
            lines.push(format!("Local definition on line {}", line + 1));
        }
        if let Some(version) = &self.reference {
            lines.push(format!("{version} reference"));
        }
        if !self.signature.is_empty() {
            lines.push(format!("({})", self.signature.join(", ")));
        }
        if !self.active.is_empty() {
            lines.push(format!("Argument: {}", self.active));
        }
        lines.push(self.detail.clone());
        if self.warning {
            lines.extend(
                self.choices
                    .iter()
                    .map(|(_, description)| description.clone()),
            );
        }
        if !self.example.is_empty() {
            lines.push(self.example.clone());
        }
        lines.join("\n")
    }

    pub fn is_active(&self, arg: &str) -> bool {
        formal(arg) == self.active
    }
}

#[derive(Default)]
struct Call<'a> {
    name: &'a str,
    end: usize,
    used: Vec<&'a str>,
    position: usize,
    named: Option<Range<usize>>,
    start: usize,
}

// One substitution, insertion, deletion or adjacent transposition.
fn nearby(a: &str, b: &str) -> bool {
    if a.len() < 3 || !a.is_ascii() || !b.is_ascii() || a.len().abs_diff(b.len()) > 1 {
        return false;
    }
    let i = common(a.as_bytes(), b.as_bytes(), false);
    let (a, b) = (&a.as_bytes()[i..], &b.as_bytes()[i..]);
    match a.len().cmp(&b.len()) {
        std::cmp::Ordering::Less => a == &b[1..],
        std::cmp::Ordering::Greater => &a[1..] == b,
        _ => {
            !a.is_empty()
                && (a[1..] == b[1..]
                    || a.len() > 1 && a[0] == b[1] && a[1] == b[0] && a[2..] == b[2..])
        }
    }
}

impl Source {
    fn candidates<'a, 'b>(
        &'a self,
        at: usize,
        prefix: &'b str,
        package: Option<&'b str>,
    ) -> impl Iterator<Item = &'a Function> + 'b
    where
        'a: 'b,
    {
        let first = REFERENCE.partition_point(|f| f.name.as_str() < prefix);
        let matches = REFERENCE[first..].partition_point(|f| f.name.starts_with(prefix));
        self.functions
            .iter()
            .rev()
            .filter(move |(pos, _)| *pos < at)
            .map(|(_, f)| f)
            .chain(&self.live)
            .filter(move |f| package.is_none() && f.name.starts_with(prefix))
            .chain(
                self.libraries
                    .iter()
                    .filter(move |lib| package.map_or(lib.attached, |p| lib.name == p))
                    .flat_map(move |lib| lib.matching(prefix)),
            )
            .chain(&REFERENCE[first..first + matches])
            .filter(move |f| package.is_none_or(|p| f.origin == p))
    }

    fn lookup(&self, name: &str, at: usize) -> Option<&Function> {
        let (package, name) = split_topic(name);
        self.candidates(at, name, package).find(|f| f.name == name)
    }

    fn fix(&self, issue: &Issue) -> Card {
        let mut card = Card {
            title: "Syntax error".into(),
            detail: issue.message(),
            warning: true,
            ..Card::default()
        };
        let Problem::Delimiter(expected) = issue.problem else {
            return card;
        };
        let found = &self.text[issue.byte..issue.byte + 1];
        let (title, insert) = match expected {
            Some(c) => (format!("Replace {found} with {c}"), c.to_string()),
            None => (format!("Remove {found}"), String::new()),
        };
        card.choices.push((insert, title));
        card.replace = issue.byte..issue.byte + 1;
        card.fix_offset = Some(issue.offset);
        card
    }

    fn describe(&self, card: &mut Card, f: &Function, arg: &str, at: usize) {
        card.describe(f, arg);
        if f.origin != "Source" || f.version.is_some() {
            return;
        }
        let Some((pos, _)) = self
            .functions
            .iter()
            .rev()
            .find(|(pos, item)| *pos < at && item.name == f.name)
        else {
            return;
        };
        let row = self.row(*pos);
        card.definition = Some((row, f.name.clone()));
        // Read the adjacent block from the current draft. An edit above the
        // declaration can reuse the function index without re-lexing its line.
        let mut first = row;
        while first > 0
            && self.text[self.lines[first - 1].byte..self.lines[first].byte]
                .trim_start()
                .starts_with("#'")
        {
            first -= 1;
        }
        let mut parameter = false;
        for line in self.text[self.lines[first].byte..self.lines[row].byte].lines() {
            let body = line.trim_start().trim_start_matches("#'").trim();
            if let Some(param) = body.strip_prefix("@param ") {
                if let Some((names, description)) = param.trim().split_once(char::is_whitespace)
                    && names.split(',').any(|name| name == arg)
                {
                    card.detail = description.trim().into();
                    parameter = true;
                } else {
                    parameter = false;
                }
            } else if body.starts_with('@') {
                parameter = false;
            } else if !body.is_empty() {
                if parameter {
                    card.detail.push(' ');
                    card.detail.push_str(body);
                } else if card.detail == f.summary {
                    card.detail = body.into();
                }
            }
        }
    }

    #[cfg(test)]
    fn inspect(&self, byte: usize, hover: bool) -> Option<Card> {
        self.inspect_with(byte, hover, |_, _| {})
    }

    pub fn inspect_with(
        &self,
        byte: usize,
        hover: bool,
        values: impl FnOnce(&str, &mut Card),
    ) -> Option<Card> {
        self.code(byte, byte)?;
        if self.lines.is_empty() || !self.text.is_char_boundary(byte) {
            return None;
        }
        if let Some(issue) = self
            .issue(byte)
            .or_else(|| byte.checked_sub(1).and_then(|b| self.issue(b)))
        {
            return Some(self.fix(issue));
        }
        let start = self.restart(self.row(byte));
        let text = &self.text;
        let mut calls = Vec::<Call>::new();
        let mut last_name = None;
        let mut word = None;
        for (r, kind) in lex(&text[start..]) {
            let r = start + r.start..start + r.end;
            if r.start > byte || r.start == byte && !hover {
                break;
            }
            if matches!(kind, Lexeme::Space | Lexeme::Newline) {
                continue;
            }
            if kind == Lexeme::Comment && byte <= r.end {
                return None;
            }
            if kind == Lexeme::Name && byte <= r.end && !text[r.clone()].starts_with('\x60') {
                word = Some(r.clone());
            }
            if r.end > byte {
                break;
            }
            match kind {
                Lexeme::Open(c) => {
                    let name = if c == '(' {
                        last_name.clone().map_or("", |name| qualified(text, name))
                    } else {
                        ""
                    };
                    calls.push(Call {
                        name,
                        end: r.start,
                        start: r.end,
                        ..Call::default()
                    });
                }
                Lexeme::Close => {
                    calls.pop();
                }
                Lexeme::Comma => {
                    if let Some(call) = calls.last_mut() {
                        if let Some(name) = call.named.take() {
                            call.used.push(&text[name]);
                        } else {
                            call.position += 1;
                        }
                        call.start = r.end;
                    }
                }
                Lexeme::Operator if &text[r.clone()] == "=" => {
                    if let Some(call) = calls.last_mut()
                        && let Some(name) = last_name.clone()
                        && name.start >= call.start
                        && text[call.start..name.start].trim().is_empty()
                    {
                        call.named = Some(name);
                    }
                }
                _ => {}
            }
            last_name = (kind == Lexeme::Name).then_some(r);
        }
        let word = word.unwrap_or(byte..byte);
        let prefix = &text[word.start..byte];
        let token = &text[word.clone()];
        let after = text[word.end..].trim_start();
        let (package, _) = split_topic(qualified(text, word.clone()));
        if package.is_none()
            && let Some(call) = calls.last()
            && let (Some(pkg), _) = split_topic(call.name)
            && let Some(hint) = self.package_hint(pkg)
        {
            return Some(hint);
        }
        let mut card = Card {
            replace: word.clone(),
            ..Card::default()
        };
        if !token.is_empty() && after.starts_with('(') {
            let name = qualified(text, word.clone());
            if let Some(f) = self.lookup(name, byte) {
                self.describe(&mut card, f, "", byte);
                return Some(card);
            }
            if hover || byte == word.end {
                return self.unknown(name, word);
            }
        }
        if package.is_none()
            && let Some(call) = calls.last()
            && let Some(f) = self.lookup(call.name, byte)
        {
            if f.needs_page || f.failed {
                card.describe(f, "");
                return Some(card);
            }
            let named = call.named.clone().or_else(|| {
                (after.starts_with('=')
                    && !after.starts_with("==")
                    && !token.is_empty()
                    && word.start >= call.start
                    && text[call.start..word.start].trim().is_empty())
                .then_some(word.clone())
            });
            let remaining = || f.parameters().filter(|name| !call.used.contains(name));
            let mut active = f
                .args
                .iter()
                .map(|a| formal(a))
                .filter(|n| !call.used.contains(n))
                .take_while(|n| *n != "...")
                .nth(call.position)
                .unwrap_or(if f.args.iter().any(|a| a == "...") {
                    "..."
                } else {
                    ""
                });
            if let Some(range) = named {
                let arg = &text[range.clone()];
                if range == word && !f.parameters().any(|name| name == arg) && !hover {
                    for candidate in remaining().filter(|n| n.starts_with(arg)) {
                        card.choices.push((candidate.into(), f.detail(candidate)));
                    }
                    if let Some(candidate) = remaining().find(|n| n.starts_with(arg)) {
                        self.describe(&mut card, f, candidate, byte);
                        return Some(card);
                    }
                }
                active = arg;
                if call.used.contains(&arg) && f.parameters().any(|n| n == arg) {
                    card.title = format!("Repeated argument ‘{arg}’");
                    card.detail = format!("{} already received this argument.", f.name);
                    card.warning = true;
                    card.replace = range;
                    card.environment = f.origin == "Environment";
                    return Some(card);
                }
                if f.unmatched(arg) {
                    for candidate in remaining().filter(|n| nearby(arg, n)) {
                        card.choices
                            .push((candidate.into(), format!("Did you mean {candidate}?")));
                    }
                    if !card.choices.is_empty() || !f.args.iter().any(|a| a == "...") {
                        card.title = format!("Check argument ‘{arg}’");
                        card.environment = f.origin == "Environment";
                        card.detail =
                            format!("No matching parameter in the reference for {}.", f.name);
                        card.warning = true;
                        card.replace = range;
                        return Some(card);
                    }
                }
            } else if word.start >= call.start && text[call.start..word.start].trim().is_empty() {
                for name in remaining().filter(|n| n.starts_with(prefix)) {
                    card.choices.push((format!("{name} = "), f.detail(name)));
                }
                if !prefix.is_empty()
                    && let Some(name) = remaining().find(|n| n.starts_with(prefix))
                {
                    active = name;
                }
            }
            self.describe(&mut card, f, active, byte);
            if prefix.is_empty() || !card.choices.is_empty() || hover || after.starts_with('=') {
                return Some(card);
            }
        } else if prefix.is_empty()
            && let Some(call) = calls.last()
            && !call.name.is_empty()
            && call.end + 1 == byte
        {
            let end = text[..call.end].trim_end().len();
            return self.unknown(call.name, end - call.name.len()..end);
        }
        if (package.is_some() || !prefix.is_empty())
            && !text[..word.start].trim_end().ends_with(['$', '@'])
        {
            if let Some(pkg) = package
                && let Some(hint) = self.package_hint(pkg)
            {
                return Some(hint);
            }
            let mut seen = std::collections::HashSet::new();
            if package.is_none()
                && !prefix.is_empty()
                && !after.starts_with('(')
                && !text[..word.start].trim_end().ends_with("::")
                && !self
                    .functions
                    .iter()
                    .any(|(pos, f)| *pos < byte && f.name.starts_with(prefix))
            {
                values(prefix, &mut card);
            }
            for f in self
                .candidates(byte, prefix, package)
                .filter(|f| seen.insert(&f.name))
            {
                let insert = if after.starts_with('(') {
                    f.name.clone()
                } else {
                    format!("{}(", f.name)
                };
                if card.choices.is_empty() {
                    card = Card {
                        replace: word.clone(),
                        ..Card::default()
                    };
                    self.describe(&mut card, f, "", byte);
                }
                let label = if f.summary.is_empty() {
                    f.origin.clone()
                } else {
                    format!("{} · {}", f.origin, f.summary)
                };
                card.choices.push((insert, label));
            }
            if package.is_none() && card.title.is_empty() {
                return self.next_library();
            }
        }
        if card.choices.len() > 1 {
            card.request = None;
        }
        (!card.title.is_empty()).then_some(card)
    }

    fn unknown(&self, name: &str, range: Range<usize>) -> Option<Card> {
        let (package, word) = split_topic(name);
        if let Some(pkg) = package
            && let Some(hint) = self.package_hint(pkg)
        {
            return Some(hint);
        }
        if reserved(word) || name.is_empty() {
            return None;
        }
        if package.is_none()
            && let Some(hint) = self.next_library()
        {
            return Some(hint);
        }
        let mut card = Card {
            title: format!("‘{name}’ is not indexed"),
            detail: "It may be provided by a package or created at runtime.".into(),
            replace: range.end - word.len()..range.end,
            ..Card::default()
        };
        for f in self
            .candidates(range.start, "", package)
            .filter(|f| nearby(word, &f.name))
        {
            card.environment |= f.origin == "Environment";
            card.choices
                .push((f.name.clone(), format!("Did you mean {}?", f.name)));
        }
        card.warning = !card.choices.is_empty();
        Some(card)
    }
}

/// Whether R reads a typed or documented name without backticks. Pre-R heuristic for when R is
/// busy (for existing objects R sends the answer itself): rejects Unicode `No` signs such as ²/½/①
/// like R, but can still miss non-ASCII decimal digits (e.g. U+0660) that R accepts in `make.names`.
pub fn identifier(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_alphabetic()
        || first == '.' && !chars.as_str().starts_with(|c: char| c.is_ascii_digit()))
        && chars.all(|c| c.is_alphabetic() || c.is_ascii_digit() || matches!(c, '.' | '_'))
        && !reserved(name)
}

// Keep call context in the paint pass so a long call is not re-parsed at each '='.
#[derive(Default)]
pub(super) struct Spelling<'a> {
    next: Option<&'a Function>,
    calls: Vec<(
        Option<&'a Function>,
        std::collections::HashSet<&'a str>,
        bool,
    )>,
}

impl<'a> Spelling<'a> {
    pub fn check(
        &mut self,
        source: &'a Source,
        kind: Lexeme,
        range: Range<usize>,
        visible: bool,
    ) -> bool {
        if matches!(kind, Lexeme::Space | Lexeme::Newline | Lexeme::Comment) {
            return false;
        }
        let next = self.next.take();
        let mut suspect = false;
        if kind == Lexeme::Name {
            let after = source.text[range.end..].trim_start();
            if after.starts_with('(') {
                let name = qualified(&source.text, range.clone());
                self.next = source.lookup(name, range.start);
                suspect = visible
                    && self.next.is_none()
                    && source
                        .unknown(name, range.clone())
                        .is_some_and(|c| c.warning);
            } else if after.starts_with('=')
                && !after.starts_with("==")
                && let Some((Some(f), used, true)) = self.calls.last_mut()
            {
                let arg = &source.text[range];
                let first = used.insert(arg);
                suspect = visible
                    && if f.unmatched(arg) {
                        !f.args.iter().any(|a| a == "...") || f.parameters().any(|n| nearby(arg, n))
                    } else {
                        !first && arg != "..."
                    };
            }
        }
        if let Some((_, _, at_start)) = self.calls.last_mut() {
            *at_start = kind == Lexeme::Comma;
        }
        match kind {
            Lexeme::Open(_) => self.calls.push((next, Default::default(), true)),
            Lexeme::Close => {
                self.calls.pop();
            }
            _ => {}
        }
        suspect
    }
}

pub(crate) fn reserved(name: &str) -> bool {
    // The dots are no fixed words but a pattern, `...` and `..1` onwards.
    lexicon::reserved(name)
        || name == "..."
        || name
            .strip_prefix("..")
            .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
}

fn qualified(text: &str, name: Range<usize>) -> &str {
    let before = &text[..name.start];
    let trimmed = before.trim_end();
    if trimmed.ends_with(['$', '@']) || (trimmed.len() != before.len() && trimmed.ends_with("::")) {
        return "";
    }
    if let Some(ns) = before.strip_suffix("::") {
        let start = ns
            .trim_end_matches(':')
            .rfind(|c: char| !c.is_alphanumeric() && c != '.')
            .map_or(0, |i| i + ns[i..].chars().next().unwrap().len_utf8());
        return &text[start..name.end];
    }
    &text[name]
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_part_at_the_caret_always_holds_the_caret() {
        let script = "x\n# A ----\nf <- function(a) {\n  # Inde ----\n  a\n}\n\ntest_that('b', {\n  1\n})\n# B ----";
        let report = "---\na: 1\n---\næ\n# A\n\n```{r}\n1\n```\n## B\nx\n# C\n";
        let tex = "a\n\\section{A}\ntekst\n\\subsection{B}\nmere\n\\section{C}\nx\n";
        let rnw = "a\n\\section{A}\ntekst\n<<b>>=\n1\n@\n\\subsection{B}\nmere\n";
        for (kind, text, row, part) in [
            (Kind::Script, script, 5, (3, 5)),
            (Kind::Markdown, report, 5, (4, 10)),
            (Kind::Latex, tex, 2, (1, 4)),
            (Kind::Sweave, rnw, 2, (1, 8)),
        ] {
            let mut s = Source {
                kind,
                ..Default::default()
            };
            s.update(text.into());
            assert_eq!(s.part_at(s.lines[row].byte), Some(part), "{text}");
            for (byte, _) in text.char_indices().chain([(text.len(), ' ')]) {
                let row = s.row(byte);
                if let Some((first, last)) = s.part_at(byte) {
                    assert!(
                        first <= row && row <= last,
                        "{row} in {first}-{last}: {text}"
                    );
                    assert!(last < s.lines.len());
                }
            }
        }
    }

    #[test]
    fn sections_and_chunks_are_listed_in_order_and_found_from_the_caret() {
        let mut s = Source {
            kind: Kind::Markdown,
            ..Default::default()
        };
        let text = "æ\n\n```{r}\n1\n```\n# En\n\n```{python b}\n2\n```\n## To\nx";
        s.update(text.into());
        let list: Vec<_> = s.sections().collect();
        let list: Vec<_> = list.iter().map(|(r, l, t)| (*r, *l, t.as_str())).collect();
        assert_eq!(
            list,
            [
                (2, 1, "Chunk 1"),
                (5, 1, "En"),
                (7, 2, "Chunk 2: b"),
                (10, 2, "To")
            ]
        );
        let at = |needle: &str| s.section_at(text.find(needle).unwrap()).map(|(_, t)| t);
        assert_eq!(at("æ"), None);
        assert_eq!(at("1\n").as_deref(), Some("Chunk 1"));
        assert_eq!(at("2\n").as_deref(), Some("Chunk 2: b"));
        assert_eq!(at("x").as_deref(), Some("To"));
        assert_eq!(s.position(2), (0, 1));
    }

    #[test]
    fn options_replace_only_what_changed_in_the_same_chunk() {
        let mut s = Source {
            kind: Kind::Markdown,
            ..Source::default()
        };
        s.update("æ🧪\n```{r a, echo=TRUE}\n1\n```\n\n```{python b}\n2\n```\n".into());
        let (start, chunk) = s.chunk_at(1).unwrap();
        assert!(chunk.starts_with("```{r a, echo=TRUE}\n1\n"));
        assert_eq!(s.chunk_at(2), None);
        assert!(s.chunk_at(5).unwrap().1.starts_with("```{python b}"));
        assert!(s.has_label("b", start) && !s.has_label("a", start) && !s.has_label("", start));
        let old = "```{r a, echo=TRUE}\n";
        let apply = |new: &str| {
            let (range, insert) = s.replaced(start, old, new).unwrap();
            let units: Vec<u16> = s.text.encode_utf16().collect();
            let mut text = String::from_utf16(&units[..range.start as usize]).unwrap();
            text += &new[insert.clone()];
            text += &String::from_utf16(&units[range.end as usize..]).unwrap();
            assert_eq!(text, s.text.replacen(old, new, 1));
            (range, new[insert].to_owned())
        };
        assert_eq!(apply("```{r a, echo=FALSE}\n"), (18..21, "FALS".into()));
        // The editing command inserts something also when the change only removes text.
        assert!(!apply("```{r a}\n").1.is_empty());
        apply("```{r æ, echo=TRUE}\n#| x: 1\n");
        assert_eq!(s.replaced(start, "```{r b}\n", "x"), None);
    }

    #[test]
    fn local_calls_use_current_docs_and_refuse_ambiguous_edits() {
        let mut s = Source::default();
        s.update("#' Cost\n#' @param x Original\n#'   amount\n  pris <- function(x) x\n# pris(1)\n'pris(2)'\nother::pris(3)\na $ pris(4)\npris(x = ".into());
        let card = s.inspect(s.text.len(), false).unwrap();
        assert!(card.evidence().contains("Local definition on line 4"));
        assert_eq!(card.detail, "Original amount");
        s.update(s.text.replace("Original", "Nyt"));
        assert_eq!(s.inspect(s.text.len(), false).unwrap().detail, "Nyt amount");
        assert_eq!(s.line_offset(1), Some(8));
        s.update(format!("{}1)", s.text));
        let sites = s.direct_calls(3, "pris", Some("beløb")).unwrap();
        assert_eq!(
            sites.iter().map(|r| s.row(r.start)).collect::<Vec<_>>(),
            [3, 8]
        );
        for invalid in ["x", "if", "a;rm()", "NA_real_", "x²"] {
            assert!(s.direct_calls(3, "pris", Some(invalid)).is_err());
        }
        s.update(format!("{}\ng <- function(pris) pris(2)", s.text));
        assert!(s.direct_calls(3, "pris", Some("beløb")).is_err());
        for lhs in ["pris(sum(1,2))", "names(pris(x))", "attr(pris(x), 'k')"] {
            s.update(format!("pris <- function(x) x\n{lhs} <- 2"));
            assert!(s.direct_calls(0, "pris", Some("beløb")).is_err());
        }
        s.update("pris <- function(x) x\n2 -> names(pris(x))".into());
        assert!(s.direct_calls(0, "pris", Some("beløb")).is_err());
        for prefix in ["pkg:: ", "x $ "] {
            s.update(format!("pris <- function(x) x\n{prefix}pris("));
            assert!(
                s.inspect(s.text.len(), false)
                    .is_none_or(|card| card.definition.is_none())
            );
        }
    }

    #[test]
    fn pipe_prefix_stops_before_unrelated_statements_and_preserves_plot_continuations() {
        let mut source = Source::default();
        let prior = "x <- 'ø🧪'\n".repeat(1000);
        for chain in [
            "ggplot(df) +\n# comment\ngeom_point()",
            "ggplot(\n df\n)\n  + labs(x = 'a\nb')",
            "ggplot(df)\n\n# comment\n",
            "x <- 'ggplot(\n)'",
            "list(\n ggplot(df),\n x)",
        ] {
            source.update(format!("{prior}{chain} |> next_call()"));
            let cursor =
                source.byte((prior.encode_utf16().count() + chain.encode_utf16().count()) as u32);
            assert_eq!(source.pipe_prefix(cursor), chain);
        }
    }

    #[test]
    fn report_prose_and_other_languages_stay_out_of_r() {
        let mut s = Source {
            kind: Kind::Markdown,
            ..Default::default()
        };
        s.update("Dansk ø )\n```{r test}\nx <- 2)\n```\n```{python}\nwrong(]\n```".into());
        assert_eq!(s.issues.len(), 1);
        assert!(s.code(1, 2).is_none());
        assert!(s.inspect(6, false).is_none());
        let at = s.text.find("x <-").unwrap();
        assert_eq!(&s.text[s.code(at, at).unwrap()], "x <- 2)\n");
        assert!(s.code(at, s.text.len()).is_none());
        assert!(s.paint(0..7).contains("Dansk ø )"));
        let len = s.text.encode_utf16().count() as u32;
        s.input(2, len + 2, "🌊").unwrap();
        assert_eq!(&s.text[s.code(at + 4, at + 4).unwrap()], "x <- 2)\n");
        assert_eq!(s.offset(s.issues[0].byte), s.issues[0].offset);
        s.input(0, len, "").unwrap();
        assert_eq!(s.text.find("x <-"), Some(at));
        s.update(s.text.replace("{r test}", "{python}"));
        assert!(s.issues.is_empty());
    }

    #[test]
    fn only_a_closed_nonempty_r_body_is_an_implicit_chunk_target() {
        let mut s = Source {
            kind: Kind::Markdown,
            ..Default::default()
        };
        for (fence, close, valid) in [
            ("```{R, echo=FALSE}", "```", true),
            ("  ```{r}", "  ```  ", true),
            // knitr runs none of these, or stops at them.
            ("~~~{r}", "~~~", false),
            ("```{r}", "````", false),
            ("  ```{r}", "```", false),
            ("```{r}", "```{r}", false),
            ("```{r", "```", false),
            ("```{python}", "```", false),
            ("```{r}", "", false),
            ("````{r}", "```", false),
        ] {
            s.update(format!("🌊\n{fence}\nx <- 'ø'\n{close}\n"));
            let at = s.offset(s.text.find("x <-").unwrap()) as u32;
            let body = s.current_chunk(at, at).map(|r| &s.text[r]);
            assert_eq!(body, valid.then_some("x <- 'ø'\n"));
            assert!(s.current_chunk(at, at + 10).is_none());
            assert!(s.current_chunk(0, 0).is_none());
            let start = s.offset(s.text.find("x <-").unwrap());
            let heads: Vec<_> = s.chunk_heads(0..9).collect();
            assert_eq!(
                heads,
                if valid {
                    vec![(1, start, false)]
                } else {
                    vec![]
                }
            );
            assert_eq!(s.chunk_heads(1..2).count(), usize::from(valid));
            assert_eq!(s.chunk_heads(0..1).count(), 0);
            assert_eq!(s.chunk_heads(2..9).count(), 0);
        }
        // Every language is a chunk to look at. A plain fence is not, an open one is.
        let mut s = Source {
            kind: Kind::Markdown,
            ..Source::default()
        };
        s.update("a\n```{python}\n1\n```\n```\nplain\n```\n```{r}\n2\n".into());
        let blocks = |rows| s.chunk_blocks(rows).collect::<Vec<_>>();
        assert_eq!(blocks(0..20), [1..4, 7..9]);
        assert_eq!(blocks(3..7), vec![1..4; 1]);
        assert_eq!(blocks(4..7), []);
        assert!(
            s.paint(0..2)
                .contains("<span class=fence>```{python}\n</span>")
        );
        // knitr runs a chunk in a quote and in another code block. The quote marks are not R, so
        // the first has no code to run from here.
        s.update(
            "\n---\na: 1\n...\n> ```{r}\n> 1\n> ```\n````\n# no\n```{r}\n2\n```\n# no\n````\n# A\n"
                .into(),
        );
        assert_eq!(s.chunk_blocks(0..20).collect::<Vec<_>>(), [4..7, 9..12]);
        assert_eq!(
            s.chunk_heads(0..20).map(|head| head.0).collect::<Vec<_>>(),
            [9]
        );
        assert_eq!(s.headings.len(), 1);
        assert_eq!(s.folds(0..20).collect::<Vec<_>>(), [1, 4, 9, 14]);
        assert_eq!((s.fold(0), s.fold(1), s.fold(4)), (None, Some(3), Some(6)));
        // Chunks after a broken fence can need the chunk that lost its end.
        s.update("```{r}\nx <- 1\n``\n\n```{r}\nx + 1\n```\n".into());
        let second = s.chunks[1].start;
        assert_eq!(s.evaluated(0..s.text.len()).count(), 1);
        assert!(s.unclosed(0..s.text.len()) && s.unclosed(0..second));
        assert!(!s.unclosed(second..s.text.len()));
        s.update("no chunks".into());
        assert_eq!(s.chunk_blocks(0..20).count(), 0);
    }

    #[test]
    fn sweave_has_the_same_chunks_as_knitr() {
        let source = |kind, text: &str| {
            let mut s = Source {
                kind,
                ..Source::default()
            };
            s.update(text.into());
            s
        };
        let text = "\\section[Kort]{Æ {\\bf b}}\n% \\section{no}\nTal \\Sexpr{6*7}\n  <<setup, echo=FALSE>>= x\nx <- 1\n@ % slut\n\
            <<label=b, eval=FALSE>>=\n2)\n<<>>=\n @foo\n<<b>>\n@ prose\n\\subsection*{To}\n<<c>>=\n4\n";
        let mut s = source(Kind::Sweave, text);
        let codes = |s: &Source| -> Vec<_> {
            s.chunks
                .iter()
                .map(|r| s.text[r.clone()].to_owned())
                .collect()
        };
        assert_eq!(codes(&s), ["x <- 1\n", "2)\n", " @foo\n<<b>>\n", "4\n"]);
        assert_eq!(
            s.outline().collect::<Vec<_>>(),
            [(0, 1, "Æ {\\bf b}"), (12, 2, "To")]
        );
        let heads: Vec<_> = s
            .chunk_heads(0..99)
            .map(|(row, _, above)| (row, above))
            .collect();
        assert_eq!(heads, [(3, false), (6, true), (8, true)]);
        assert_eq!(s.evaluated(0..s.text.len()).count(), 2);
        // Rows RStudio folds: chunks, not sections.
        assert_eq!(
            s.folds(0..99)
                .map(|row| (row, s.fold(row).unwrap()))
                .collect::<Vec<_>>(),
            [(3, 5), (6, 7), (8, 11), (13, 14)]
        );
        let html = s.paint(0..99);
        for part in [
            "<span class=mark>\\section</span>[Kort]",
            "<span class=c>% \\section{no}\n</span>",
            "<span class=fence>@ % slut\n</span>",
        ] {
            assert!(html.contains(part), "{part} in {html}");
        }
        // Every kind of edit leaves the same limits as a fresh scan.
        for (find, delete, insert) in [
            ("Tal", 0, "Flere "),
            ("@ % slut", 1, ""),
            (" % slut", 0, "@"),
            ("<<>>=", 1, ""),
            ("<>>=", 0, "<"),
            ("subsection*", 3, ""),
            ("\\section*{To", 1, ""),
        ] {
            let byte = s.text.find(find).unwrap();
            let (from, total) = (s.offset(byte), s.text.encode_utf16().count());
            let after = total + insert.len() - delete;
            s.input((from + insert.len()) as u32, after as u32, insert)
                .unwrap();
            let fresh = source(Kind::Sweave, &s.text);
            assert_eq!(
                (&s.chunks, &s.blocks, &s.headings, &s.lines),
                (&fresh.chunks, &fresh.blocks, &fresh.headings, &fresh.lines),
                "{find}"
            );
        }
        // Insert Chunk in text and inside a chunk.
        let s = source(Kind::Sweave, "a\n<<>>=\n1\n2\n@\n");
        assert_eq!(s.new_chunk(0, 0, "r"), Some(("<<>>=\n\n@\n".into(), 6)));
        let two = s.text.find('2').unwrap();
        assert_eq!(s.new_chunk(two, two, "r"), Some(("@\n\n<<>>=\n".into(), 9)));
        // LaTeX has sections and nothing to run.
        let s = source(Kind::Latex, "\\section{Æ}\n<<a>>=\n1\n@\n10\\% {x} % <<\n");
        assert_eq!(
            (s.chunks.len(), s.outline().count(), s.folds(0..9).count()),
            (0, 1, 0)
        );
        assert_eq!(s.issues.len(), 0);
        assert_eq!(s.new_chunk(0, 0, "r"), None);
        assert!(
            s.paint(4..5)
                .starts_with("10<span class=mark>\\%</span> <span class=fence>{")
        );
    }

    #[test]
    fn a_report_exposes_its_sections_chunks_and_colors() {
        let mut s = Source {
            kind: Kind::Markdown,
            ..Source::default()
        };
        let text = "---\ntitle: \"Æ\"\n# no\n---\n# En {#a}\nTekst\n```{r setup}\nx <- 1\n```\n\
            ```{r, eval=FALSE}\n2\n```\n## To ##\n```{python}\n# no\n```\n```{r}\n#| eval: false\n3\n```\n\
            ```{r}\n4\n```\n";
        s.update(text.into());
        let outline =
            |s: &Source| -> Vec<_> { s.outline().map(|(r, l, t)| (r, l, t.to_owned())).collect() };
        assert_eq!(outline(&s), [(4, 1, "En".into()), (12, 2, "To".into())]);
        let heads: Vec<_> = s
            .chunk_heads(0..99)
            .map(|(row, _, above)| (row, above))
            .collect();
        assert_eq!(heads, [(6, false), (9, true), (16, true), (20, true)]);
        // Only the chunks that evaluate take part in a longer run.
        let at = |code: &str| s.offset(s.text.find(code).unwrap());
        assert_eq!(
            s.evaluated(0..s.text.len()).collect::<Vec<_>>(),
            [at("x <- 1"), at("4\n")]
        );
        assert_eq!(
            (s.section(4, true), s.section(6, false)),
            (Some(6), Some(4))
        );
        assert_eq!((s.section(0, false), s.section(20, true)), (None, None));
        // A quoted comma is text, and the label may follow a comma.
        let mut quoted = Source {
            kind: Kind::Markdown,
            ..Source::default()
        };
        quoted.update(
            "```{r, fig.cap=\"A, eval=FALSE\"}\n1\n```\n```{r, setup}\n2\n```\n```\n# no\n```\n"
                .into(),
        );
        let heads: Vec<_> = quoted.chunk_heads(0..99).map(|head| head.2).collect();
        assert_eq!(heads, [false, false]);
        assert_eq!(quoted.evaluated(0..quoted.text.len()).count(), 2);
        assert!(!quoted.paint(0..10).contains("class=mark"));
        // Typing in prose and in another language moves everything below it.
        for (find, insert) in [("Tekst", "længere "), ("no\n```", "🧪")] {
            let byte = s.text.rfind(find).unwrap();
            let (from, length) = (s.offset(byte), insert.encode_utf16().count());
            let total = s.text.encode_utf16().count() + length;
            s.input((from + length) as u32, total as u32, insert)
                .unwrap();
            let mut fresh = Source {
                kind: Kind::Markdown,
                ..Source::default()
            };
            fresh.update(s.text.clone());
            assert_eq!((&s.blocks, &s.chunks), (&fresh.blocks, &fresh.chunks));
            assert_eq!((&s.headings, s.front), (&fresh.headings, fresh.front));
        }
        // Colored text must stay the same text.
        s.update("---\na: 'b'\n---\n**fed** *k* `c<d` [l](u) 2*3*4 \\*x* **\n> q\n".into());
        let html = s.paint(0..9);
        for part in [
            "<span class=mark>a</span>:<span class=s>",
            "<span class=mark>**fed**</span>",
            "<span class=soft>*k*</span>",
            "<span class=fence>`c&lt;d`</span>",
            "[<span class=mark>l</span>](<span class=url>u</span>)",
            " 2*3*4 ",
        ] {
            assert!(html.contains(part), "{part} in {html}");
        }
        let text = s.text.clone();
        s.update(
            "```{r}\n#| echo: false\n1 #| b: 2\n```\n```{python}\n#| a: 1\ndef x\n```\n# To\n"
                .into(),
        );
        let colors = s.paint(0..9);
        for part in [
            "<span class=fence>#|</span><span class=mark> echo</span>: false\n<span",
            "<span class=\"c\">#| b: 2</span>",
            "</span><span class=fence>#|</span><span class=mark> a</span>: 1\n<span class=k>def</span> x\n",
            "<span class=fence>```\n</span><span class=mark># To\n</span>",
        ] {
            assert!(colors.contains(part), "{part} in {colors}");
        }
        let (html, text) = (html + &colors, text + &s.text);
        let mut plain = String::new();
        let mut tag = false;
        for c in html.chars() {
            match c {
                '<' => tag = true,
                '>' if tag => tag = false,
                _ if !tag => plain.push(c),
                _ => {}
            }
        }
        assert_eq!(plain, super::super::escape(&text));
    }

    #[test]
    fn insert_chunk_wraps_splits_and_refuses_other_languages() {
        let mut s = Source {
            kind: Kind::Markdown,
            ..Source::default()
        };
        s.update("ab\n\n```{r}\n1\n2\n```\n```{python}\n3\n```\n".into());
        let two = s.text.find("2\n").unwrap();
        for (from, to, text, caret) in [
            (3, 3, "```{r}\n\n```", 7),
            (1, 2, "\n```{r}\nb\n```", 8),
            (1, 1, "\n```{r}\n\n```\n", 8),
            (two, two, "```\n\n```{r}\n", 12),
            (two, two + 1, "```\n\n```{r}\n2", 12),
        ] {
            assert_eq!(s.new_chunk(from, to, "r"), Some((text.into(), caret)));
        }
        // Another language gets its own chunk, and the R code after it stays R.
        for (from, to, text) in [
            (two, two, "```\n\n```{python}\n\n```\n\n```{r}\n"),
            (two - 2, two, "```\n\n```{python}\n1\n```\n\n```{r}\n"),
            (two + 2, two + 2, "```\n\n```{python}\n"),
        ] {
            assert_eq!(s.new_chunk(from, to, "python"), Some((text.into(), 17)));
        }
        let three = s.text.find("3\n").unwrap();
        assert_eq!(s.new_chunk(three, three, "r"), None);
        // The header can be the last line, without a line break after it.
        for text in ["Tekst om x\n```{r}", "```{r}"] {
            s.update(text.into());
            let split = Some(("\n```\n\n```{r}\n".into(), 13));
            assert_eq!(s.new_chunk(text.len(), text.len(), "r"), split);
        }
        // The new fences are like those of the chunk, so knitr and Source see all of them.
        for fence in ["  ```", "````"] {
            for (language, count) in [("r", 2), ("python", 3)] {
                s.update(format!("a\n{fence}{{r}}\n1\n2\n{fence}\n"));
                let two = s.text.find("2\n").unwrap();
                let (text, _) = s.new_chunk(two, two, language).unwrap();
                s.update(format!("{}{text}{}", &s.text[..two], &s.text[two..]));
                assert_eq!(s.blocks.len(), count, "{}", s.text);
                assert_eq!(s.evaluated(0..s.text.len()).count(), 2, "{}", s.text);
            }
        }
    }

    #[test]
    fn syntax_marks_only_the_bad_token_and_keeps_legal_r_gaps() {
        let mut s = Source::default();
        for code in [
            "f(x = )",
            "f(,x)",
            "df[,1]",
            "1 + -2",
            "1e-3",
            "for (x in xs) x",
            "if (x) a else b",
            "repeat break",
            "x %abc% y",
            "x <- a +",
            "# a b\n'c d'",
            "x \n y",
            "f(a = -1, b = !x)",
            "y ~ -x",
            "x |> f() -> y",
            "x %in% -1",
            "x := ~y",
        ] {
            s.update(code.into());
            assert!(s.issues.is_empty(), "{code}");
        }
        for (code, bad) in [
            ("sum(1 2)", "2"),
            ("x <- 1 + * 2", "*"),
            ("a | & b", "&"),
            ("a | %in% b", "%in%"),
            ("x <- -> y", "->"),
            ("a + <- 1", "<-"),
            ("x <- (a+)", ")"),
            ("x, y", ","),
            ("f(a +, b)", ","),
            ("f('🌊' æø)", "æø"),
        ] {
            s.update(code.into());
            let [issue] = &s.issues[..] else {
                panic!("{code}")
            };
            let (start, _, replacement, width) = issue.diagnostic(code);
            assert_eq!(
                start,
                code[..code.find(bad).unwrap()].encode_utf16().count()
            );
            assert_eq!(width, bad.encode_utf16().count());
            assert!(replacement.is_none());
            assert!(s.inspect(issue.byte, true).unwrap().fix_offset.is_none());
            assert!(s.paint(0..2).contains("class='wave'"));
        }
    }

    #[test]
    fn edits_keep_the_draft_allocation_and_merge_across_unacknowledged_ranges() {
        let mut s = Source::default();
        let original = "æ\nf(🐧)\nx";
        let mut text = String::with_capacity(80);
        text.push_str(original);
        let ptr = text.as_ptr();
        s.update(text);
        let mut merged = None::<Edit>;
        for (caret, insert, expected) in [
            (7, "]", "æ\nf(🐧]\nx"),
            (2, "å", "æå\nf(🐧]\nx"),
            (5, "", "æå\nf(]\nx"),
            (8, "💡", "æå\nf(]💡\nx"),
            (3, "\n", "æå\nf(]💡\nx"),
        ] {
            let edit = s
                .input(caret, expected.encode_utf16().count() as u32, insert)
                .unwrap();
            assert_eq!(s.text, expected);
            assert_eq!(s.text.as_ptr(), ptr);
            let combined = merged.map_or(edit, |prior| prior.then(edit));
            let mut applied = original.to_owned();
            applied.replace_range(
                byte_at_utf16(original, combined.from as u32)
                    ..byte_at_utf16(original, combined.to as u32),
                s.inserted(combined),
            );
            assert_eq!(applied, expected);
            merged = Some(combined);
            let mut fresh = Source::default();
            fresh.update(expected.into());
            assert_eq!(s.lines, fresh.lines);
            assert_eq!(s.issues, fresh.issues);
        }
    }

    #[test]
    fn installed_usage_is_qualified_and_respects_the_search_path() {
        let mut s = Source::default();
        let read = |s: &mut Source, text: &str| {
            s.update(text.into());
            s.inspect(text.len(), false)
        };
        assert_eq!(read(&mut s, "pkg::").unwrap().request.unwrap().0, "pkg");
        assert_eq!(read(&mut s, "sum(pkg::").unwrap().request.unwrap().0, "pkg");
        s.install_page(
            "pkg".into(),
            "",
            Ok(reference::Page {
                version: "1.2".into(),
                exports: Some(vec!["customFunc".into(), "bad)".into()]),
                ..Default::default()
            }),
        );
        assert!(read(&mut s, "customFu").is_none());
        assert_eq!(
            read(&mut s, "pkg::cus").unwrap().choices[0].0,
            "customFunc("
        );
        assert_eq!(
            read(&mut s, "pkg::customFunc(wi")
                .unwrap()
                .request
                .unwrap()
                .1,
            "customFunc"
        );
        s.install_page(
            "pkg".into(),
            "customFunc",
            Ok(reference::Page {
                version: "1.2".into(),
                usage: Some("other(x)\ncustomFunc(\n width = c(1,2), ...)".into()),
                docs: Some(vec![("width".into(), "Width in cm".into())]),
                ..Default::default()
            }),
        );
        let hint = read(&mut s, "pkg::customFunc(wi").unwrap();
        assert_eq!(hint.detail, "Width in cm");
        assert!(hint.evidence().contains("pkg 1.2"));
        assert_eq!(hint.choices[0].0, "width = ");
        s.libraries[0].attached = true;
        assert_eq!(read(&mut s, "customFunc(").unwrap().detail, "Width in cm");
    }

    #[test]
    fn results_bind_to_the_whole_chunk_and_its_rows() {
        let mut s = Source {
            kind: Kind::Markdown,
            ..Source::default()
        };
        s.update("æ\n```{r}\nx\n```\nslut\n```{r}\ny".into());
        let chunk = s.block(s.text.find("{r}").unwrap()).unwrap();
        assert_eq!(s.text[chunk.clone()].trim_end(), "```{r}\nx\n```");
        assert_eq!(s.block(chunk.start), Some(chunk.clone()));
        assert_eq!(s.block(0), None);
        assert_eq!(s.block(s.text.find("slut").unwrap()), None);
        assert_eq!(&s.text[s.row_bytes(0..1).unwrap()], "æ\n");
        assert_eq!(s.row_bytes(4..99).unwrap().end, s.text.len());
        assert_eq!(s.row_bytes(99..100), None);
    }

    // The rows were read from RStudio's own fold ranges for this report.
    #[test]
    fn a_column_never_lands_inside_a_character_or_past_the_line() {
        let mut source = Source::default();
        source.update("a🌊b\n\nabcdef".into());
        let places: Vec<_> = (0..6).map(|column| source.place(0, column)).collect();
        assert_eq!(places, [0, 1, 3, 3, 4, 4]);
        assert_eq!((source.place(1, 9), source.place(2, 3)), (5, 9));
    }

    #[test]
    fn a_line_is_followed_through_an_edit_that_keeps_the_lines() {
        let mut s = Source::default();
        s.update("🌊 a\nb\na\nc\na\n".into());
        s.update("🌊 lang\nb\nlang\nc\nlang\n".into());
        assert_eq!(
            [0, 5, 7, 9].map(|at| s.follow(at)),
            [0, 8, 10, 15].map(Some)
        );
        s.update("🌊 a\nb\na\nc\na\n".into());
        assert_eq!([8, 10, 15].map(|at| s.follow(at)), [5, 7, 9].map(Some));
        s.update("🌊 a\nc\na\n".into());
        assert_eq!(s.follow(7), None);
        s.update("🌊 b\nc\nb\n".into());
        s.input(4, 9, "x").unwrap();
        assert_eq!(s.follow(5), None);
    }

    #[test]
    fn a_script_folds_sections_and_braces_like_rstudio() {
        let mut s = Source::default();
        s.update(
            "x <- 1\n# Data ----\nf <- function(a) {\n  # Inde ====\n  if (a) {\n    1\n  } else {\n    2\n  }\n  # To ----\n  3\n}\n\
             ## Under ----\ny <- c({1}, '{')\n#' Dok ----\n#### ----\nz\n# Sidste ---- \ntryCatch({\n  1\n}, error = 2)\n\
             g <- function() { list(a = {\n  1\n}) }\nx <- 2 # Efter kode ----\n####### Syv ----\n##### \n## Ny ####\na\n# Tre ---\n\
             # Lang ──── \nb\n"
                .into(),
        );
        let folds: Vec<_> = s
            .folds(0..99)
            .map(|row| (row, s.fold(row).unwrap()))
            .collect();
        assert_eq!(
            folds,
            [
                (1, 14),
                (2, 11),
                (3, 8),
                (4, 6),
                (6, 8),
                (9, 10),
                (12, 14),
                (15, 16),
                (17, 23),
                (18, 20),
                (21, 23),
                (27, 29),
                (30, 32)
            ]
        );
        assert_eq!(s.outer_folds(), [1, 15, 17, 27, 30]);
        let around = |s: &Source, row: usize, column: usize| {
            s.fold_around(s.lines[row].byte + column.min(s.line(row).len()))
        };
        assert_eq!(
            [0, 1, 5, 7, 8, 10, 11, 14, 20, 22].map(|row| around(&s, row, 0)),
            [
                None,
                Some(1),
                Some(3),
                Some(3),
                Some(3),
                Some(9),
                Some(9),
                Some(12),
                Some(17),
                Some(21)
            ]
        );
        assert_eq!(
            [1, 4, 18].map(|row| s.fold_end(row)),
            ["", "} else {", "}, error = 2)"]
        );
        let outline: Vec<_> = s.contents().into_iter().filter(|e| e.section).collect();
        let outline: Vec<_> = outline.iter().map(|e| (e.row, e.title.as_str())).collect();
        assert_eq!(
            outline,
            [
                (1, "Data"),
                (3, "Inde"),
                (9, "To"),
                (12, "Under"),
                (15, "(Untitled)"),
                (17, "Sidste"),
                (24, "Efter kode"),
                (25, "Syv"),
                (26, "(Untitled)"),
                (27, "Ny"),
                (30, "Lang")
            ]
        );

        // Functions and tests are folded at the caret, but not other braces.
        s.update(
            "lapply(1:3, function(i) {\n  i\n})\nh = function(a,\n              b) {\n  if (a) {\n    b\n  }\n}\n\
             k <- \\(x) {\n  x\n}\nfor (i in 1:3) {\n  p <- function() {\n    # Efter kode ----\n    i\n  }\n  i\n}\n\
             obj$met <- function(x)\n{\n  x\n}\nR6(public = list(run = function() {\n  1\n}, stop = function() 2))\n\
             local({\n  test_that(\"a b\", {\n    1\n  })\n})\nm <- function(x) x + {\n  1\n}\n\
             setMethod(\"a\", \"b\", function(x) {\n  x\n})\n"
                .into(),
        );
        let rows: Vec<_> = (0..36)
            .map(|row| around(&s, row, 2).unwrap_or(99))
            .collect();
        assert_eq!(
            rows,
            [
                99, 0, 99, 4, 4, 4, 4, 4, 99, 9, 9, 99, 99, 13, 14, 14, 14, 99, 99, 20, 20, 20, 99,
                99, 23, 99, 99, 27, 27, 27, 99, 99, 99, 99, 99, 34
            ]
        );

        // The outline names functions with braces, and the status line shows their arguments.
        s.update(
            "# Data ----\nx <- 1\nif (x) {\n  2\n}\n## Under ----\nf <- function(a, b = 2) {\n  # Inde ----\n  a\n}\n\
             # Efter kode ----\nobj$met <- function(x, ...) {\n  indre <- function(y) {\n    y\n  }\n}\n\
             lapply(1:3, function(i) {\n  i\n})\ntest_that(\"a b\", {\n  1\n})\nk <- \\(z) z\nkort <- function(q) q\n\
             R6(public = list(run = function() {\n  1\n}))\n"
                .into(),
        );
        let outline: Vec<_> = s
            .contents()
            .into_iter()
            .map(|e| (e.row, e.level, e.title))
            .collect();
        let outline: Vec<_> = outline
            .iter()
            .map(|(r, l, t)| (*r, *l, t.as_str()))
            .collect();
        assert_eq!(
            outline,
            [
                (0, 1, "Data"),
                (5, 2, "Under"),
                (6, 3, "f"),
                (7, 4, "Inde"),
                (10, 1, "Efter kode"),
                (11, 2, "obj$met"),
                (12, 3, "indre"),
                (19, 2, "a b"),
                (24, 2, "run")
            ]
        );
        assert!(s.has_sections());
        let titles: Vec<_> = s.sections().map(|(_, _, title)| title).collect();
        assert_eq!(
            titles,
            [
                "Data",
                "Under",
                "f(a, b)",
                "Inde",
                "Efter kode",
                "obj$met(x, ...)",
                "indre(y)",
                "<function>(i)",
                "test_that(\"a b\")",
                "run()"
            ]
        );
        let part = |row: usize| s.part_at(s.lines[row].byte + 2);
        assert_eq!(
            [3, 6, 8, 13, 22, 25].map(part),
            [(0, 9), (6, 9), (7, 8), (12, 14), (10, 27), (24, 26)].map(Some)
        );
        let mut names = Source::default();
        names.update(
            "f <- function(a, # first = one\n              b = 2, # second\n              c) {\n  a\n}\n\
             g <-\n  function(x) {\n    x\n  }\ntest_that (\"a\", {\n  1\n})\n\"h\" <- function(x) {\n  x\n}\n\
             `i j` <- function(x) {\n  x\n}\n"
                .into(),
        );
        let list: Vec<_> = names
            .sections()
            .map(|(row, _, title)| (row, title))
            .collect();
        let list: Vec<_> = list
            .iter()
            .map(|(row, title)| (*row, title.as_str()))
            .collect();
        assert_eq!(
            list,
            [
                (0, "f(a, b, c)"),
                (5, "g(x)"),
                (9, "test_that(\"a\")"),
                (12, "\"h\"(x)"),
                (15, "`i j`(x)")
            ]
        );
        names
            .update("# f <-\nfunction(x) {\n  x\n}\ng <- # note\n  function(x) {\n  x\n}\n".into());
        let list: Vec<_> = names.sections().map(|(_, _, title)| title).collect();
        assert_eq!(list, ["<function>(x)", "g(x)"]);
        let at = |row: usize| s.section_at(s.lines[row].byte + 2).unwrap().1;
        assert_eq!(
            [3, 6, 8, 13, 22, 25].map(at),
            ["Data", "f(a, b)", "Inde", "indre(y)", "Efter kode", "run()"]
        );
    }

    #[test]
    fn folds_cover_the_rows_rstudio_hides() {
        let mut s = Source {
            kind: Kind::Markdown,
            ..Source::default()
        };
        s.update(
            "---\ntitle: \"R\"\n---\n\n# Et afsnit\n\nTekst med æ.\n\n```{r a}\nx <- 1\nf <- function(a) {\n  \
             a + 1\n}\n```\n\n## Under\n\nMere tekst.\n\n```{r b, echo=FALSE}\nplot(1)\n```\n\n# To\n\nSlut.\n"
                .into(),
        );
        let mut rows: Vec<_> = s
            .folds(0..99)
            .map(|row| (row, s.fold(row).unwrap()))
            .collect();
        rows.sort();
        assert_eq!(
            rows,
            [(0, 2), (4, 22), (8, 13), (15, 22), (19, 21), (23, 26)]
        );
        assert_eq!((s.rows(), s.outer_folds()), (27, vec![0, 4, 23]));
        assert_eq!(
            [1, 3, 6, 9, 13, 14, 17].map(|row| s.fold_around(s.lines[row].byte)),
            [Some(0), None, Some(4), Some(8), Some(8), Some(4), Some(15)]
        );
        assert_eq!(s.folds(9..19).collect::<Vec<_>>(), [15]);
        let (a, b) = (s.lines[8].byte, s.lines[19].byte);
        assert_eq!(s.chunk_starts(a..b + 1).collect::<Vec<_>>(), [a, b]);
        assert_eq!(s.chunk_starts(a + 1..b).count(), 0);
        // The same chunk with and without a line below it.
        let whole = s.chunk(s.block(a).unwrap());
        assert!(whole.starts_with("```{r a}") && whole.ends_with("```"));
        assert_eq!((s.line(8), s.line(26)), ("```{r a}", ""));
    }

    #[test]
    fn a_cut_or_pasted_chunk_is_one_change_at_its_fence() {
        let mut s = Source {
            kind: Kind::Markdown,
            ..Source::default()
        };
        let (a, b) = ("```{r}\næ(1)\n```\n\n", "```{r}\n2\n```\n");
        let len = a.encode_utf16().count();
        s.update(format!("ø\n{a}{b}"));
        let cut = s.update(format!("ø\n{b}")).unwrap();
        assert_eq!((cut.from, cut.to, cut.end), (2, 2 + len, 2));
        let paste = s.update(format!("ø\n{a}{b}")).unwrap();
        assert_eq!((paste.from, paste.to, paste.end), (2, 2, 2 + len));
        assert_eq!(s.inserted(paste), a);
        // A copy pasted below its chunk is the new one.
        s.update(format!("{a}Tekst\n"));
        let copy = s.update(format!("{a}{a}Tekst\n")).unwrap();
        assert_eq!((copy.from, copy.to, copy.end), (len, len, 2 * len));
        s.update(format!("ø\n{a}{b}"));
        // A change inside a chunk stays there.
        let edit = s.update(format!("ø\n{a}{}", b.replace('2', "22"))).unwrap();
        assert_eq!((edit.from, edit.to), (2 + len + 8, 2 + len + 8));
    }

    #[test]
    fn reuses_only_unchanged_top_level_suffixes() {
        let mut s = Source::default();
        for first in [
            "",
            "værdi <- r\"-(\n",
            "# λ\n",
            "a <- (\n",
            "a <- )\n",
            "g <- function(x) x\n",
            "g <- function\n(x=1) x\n",
            "g <- function\n(y=2) y\n",
            "g <- function(x)\n# λ\n{\n  x\n}\n",
            "g <- function(x)\n\n{\n  # Del ----\n  y\n}\n# Næste ----\n",
            "test_that\n('a', {\n 1 })\n",
            "# f <-\nfunction(x) {\n x\n}\n",
            "\nfunction(x) {\n x\n}\n",
            "g <- # f =\nfunction(x) {\n x\n}\n",
            "g # <-\nfunction(x) {\n x\n}\n",
            "g <-\n  function(x) {\n  x\n}\n",
            "h <-\n  function(x) {\n  x\n}\n",
            "test_that('a', {\n 1 })\n# Efter ----\n",
            "x\n\n",
            "🐳",
            "",
        ] {
            let code = format!("{first}# )\n f(']')\n x <- 2\n g(1]\n");
            s.update(code.clone());
            let mut fresh = Source::default();
            fresh.update(code);
            assert_eq!(s.lines, fresh.lines);
            assert_eq!(s.issues, fresh.issues);
            assert_eq!(s.functions, fresh.functions);
            assert_eq!((&s.braces, &s.headings), (&fresh.braces, &fresh.headings));
            assert_eq!(s.nesting, fresh.nesting);
            assert_eq!(s.contents(), fresh.contents());
            for issue in &s.issues {
                assert_eq!(s.byte(issue.offset as u32), issue.byte);
                assert_eq!(s.offset(issue.byte), issue.offset);
                assert!(
                    s.inspect(issue.byte, true)
                        .unwrap()
                        .evidence()
                        .contains(&issue.message())
                );
            }
        }
        assert_eq!(s.issues.len(), 1);
        assert!(s.paint(0..10).contains("class='wave'"));
    }

    #[test]
    fn a_waiting_chunk_is_found_by_its_first_line_and_only_while_it_can_run() {
        let mut s = Source {
            kind: Kind::Markdown,
            ..Default::default()
        };
        s.update("Æ🧪\n```{r}\nx\n```\n```{r}\n```\n```{python}\ny\n```\n```{r}\nz".into());
        let at = |s: &Source, text: &str| s.offset(s.text.find(text).unwrap());
        let (fence, body) = (at(&s, "```{r}\nx"), at(&s, "x\n"));
        assert_eq!(s.whole(body), Some(fence..at(&s, "```{r}\n```")));
        assert_eq!(s.fenced(fence), Some(body));
        // Not a first line, an empty chunk, another language and an open fence.
        for start in ["x\n", "```{r}\n```", "```{python}", "```{r}\nz"] {
            assert_eq!(s.fenced(at(&s, start)), None, "{start}");
        }
    }

    #[test]
    fn suggestions_follow_the_innermost_call_and_exact_names_after_dots() {
        let mut s = Source::default();
        let mut at_end = |code: &str| {
            s.update(code.to_owned());
            assert!(s.issues.is_empty());
            s.inspect(code.len(), false).unwrap()
        };
        let local = at_end("f <- function(x, width = c(1,2), ...) x\nf(sum(1,2), wi");
        assert_eq!(local.choices[0].0, "width = ");
        assert!(local.is_active("width = c(1,2)"));
        assert!(local.topic.is_none());
        let data = at_end("utils::data('iris', pac");
        assert_eq!(data.choices[0].0, "package = ");
        assert!(data.detail.contains("package"));
        assert!(data.example.starts_with("data("));
        assert_eq!(data.topic.as_deref(), Some("utils::data"));
        assert_eq!(at_end("data('iris', pakcage = ").choices[0].0, "package");
        assert_eq!(at_end("maen(").choices[0].0, "mean");
        assert!(
            at_end("f <- function(x) { mea")
                .choices
                .iter()
                .any(|(s, _)| s == "mean(")
        );
        assert!(
            at_end("external(mea")
                .choices
                .iter()
                .any(|(s, _)| s == "mean(")
        );
        assert!(at_end("sd(x, na.rm = FALSE, na.rm = ").warning);
        assert!(!identifier("x); run()"));
        assert!(!identifier("bad\nname"));
        assert_eq!(at_end("mean(c(1, 2), na.").choices[0].0, "na.rm = ");
        assert!(!at_end("sd(x, na.r = ").warning);
        assert!(!at_end("data.frame(dynamic = ").warning);
        assert!(at_end("mystery(").choices.is_empty());
        assert_eq!(at_end("data('x,y', package = 'p', ").active, "...");
        assert!(identifier("switch"));
        assert!(identifier("return"));
        assert!(!identifier("NA_integer_"));
        assert!(!identifier("..."));
        assert!(!identifier("..1"));
        let mut ret = Source::default();
        ret.update("returns <- function(x) x\nreturn(1)".into());
        let card = ret.inspect(32, false).unwrap();
        assert!(!card.warning);
        assert_eq!(card.title, "base::return");
        assert!(!ret.paint(0..ret.text.len()).contains("suspect"));
        // Dot-prefixed standard functions come from R's make.names(), not an ASCII-letter regex.
        assert_eq!(at_end(".libPaths(").title, "base::.libPaths");
        assert!(!identifier("x²"));
        assert!(!identifier("a½"));
        assert!(!identifier("a①"));
        assert_eq!(Source::default().offset(0), 0);
    }

    #[test]
    fn identifier_matches_r_make_names() {
        let cases = [
            "a",
            "æøå",
            "α1",
            "中_文",
            ".a",
            ".libPaths",
            ".1",
            "_a",
            "a_1",
            "a.b",
            "x²",
            "a½",
            "a①",
            "aⅠ",
            "if",
            "return",
            "NA_integer_",
            "...",
            "..1",
            "a-b",
            "a b",
        ];
        // A valid unquoted R variable name passes make.names() and can be both assigned and read
        // in R without being rejected as a reserved token (reading ... or ..1 throws in R).
        let script = "x <- readLines(file('stdin'), encoding = 'UTF-8', warn = FALSE); \
                      ok <- vapply(x, function(n) make.names(n) == n && \
                      tryCatch({ e <- new.env(parent = baseenv()); eval(parse(text = paste0(n, ' <- 1; ', n)), e); TRUE }, \
                      error = function(err) FALSE), NA); \
                      cat(ifelse(ok, '1', '0'), sep = '\\n')";
        let answers: Vec<_> = crate::tests::ask_r(script, &cases.join("\n"))
            .lines()
            .map(|l| l.trim() == "1")
            .collect();
        assert_eq!(answers.len(), cases.len());
        for (name, r_ok) in cases.into_iter().zip(answers) {
            assert_eq!(
                identifier(name),
                r_ok,
                "mismatch with R make.names/assign for {name:?}"
            );
        }
    }

    #[test]
    fn latex_sections_override_heuristic_and_clear_on_edit() {
        let mut s = Source {
            kind: Kind::Latex,
            ..Source::default()
        };
        let doc = concat!(
            "\\documentclass{article}\n",
            "\\newcommand{\\mysec}[1]{\\section{#1}}\n",
            "\\begin{document}\n",
            "\\mysec{Custom}\n",
            "\\begin{verbatim}\n",
            "\\section{Fake}\n",
            "\\end{verbatim}\n",
            "\\end{document}\n",
        );
        s.update(doc.into());
        // Before LaTeX runs, the instant heuristic sees \section{Fake} and misses \mysec.
        assert_eq!(s.outline().collect::<Vec<_>>(), vec![(5, 1, "Fake")]);
        // Once LaTeX reports its true sections, the outline reflects LaTeX directly.
        s.set_latex_sections(vec![(3, 3, "Custom".into())]);
        assert_eq!(s.outline().collect::<Vec<_>>(), vec![(3, 1, "Custom")]);
        assert_eq!(
            s.section_at(doc.find("\\mysec{Custom}").unwrap()),
            Some((3, "Custom".into()))
        );
        // Confirmed 0-section report from LaTeX clears stale fake heuristic sections too.
        s.set_latex_sections(vec![]);
        assert!(!s.has_sections());
        assert_eq!(s.outline().count(), 0);
        // Any subsequent edit clears the compiled sections so the outline never stays stale.
        s.update(format!("{doc}% edit\n"));
        assert!(s.has_sections());
        assert_eq!(s.outline().collect::<Vec<_>>(), vec![(5, 1, "Fake")]);
    }

    #[test]
    fn markdown_headings_match_pandoc() {
        use std::{io::Write, path::PathBuf, process::*};
        let doc = concat!(
            "# Top {#top}\n\n",
            "## C#\n\n",
            "### Closing hashes ###\n\n",
            "   ## Indented not heading in Pandoc\n\n",
            "    # Code block\n\n",
            "Setext One\n",
            "==========\n\n",
            "Body under Setext One.\n\n",
            "Setext Two {#s2}\n",
            "----------\n\n",
            "Body under Setext Two.\n\n",
            "Para line 1\n",
            "Para line 2\n",
            "---\n\n",
            "---\n",
            "---\n\n",
            "Regular paragraph.\n\n",
            "---\n\n",
            "```{r}\n",
            "# R comment in chunk\n",
            "```\n\n",
            "```markdown\n",
            "# Heading in fenced block\n",
            "```\n",
        );
        let mut s = Source {
            kind: Kind::Markdown,
            ..Source::default()
        };
        s.update(doc.into());
        let ours: Vec<(usize, String)> = s
            .outline()
            .map(|(_, level, title)| (level, title.to_owned()))
            .collect();
        assert_eq!(
            ours,
            vec![
                (1, "Top".into()),
                (2, "C".into()),
                (3, "Closing hashes".into()),
                (1, "Setext One".into()),
                (2, "Setext Two".into()),
            ]
        );
        // Folded Setext headings have no closing-line preview (same as ATX headings).
        let setext_row = s.outline().find(|(_, _, t)| *t == "Setext One").unwrap().0;
        assert!(s.fold(setext_row).is_some());
        assert_eq!(s.fold_end(setext_row), "");
        // Resolve QUARTO_PANDOC / RSTUDIO_PANDOC before bare `pandoc`, matching runtime/src/preview.rs.
        let pandoc = ["QUARTO_PANDOC", "RSTUDIO_PANDOC"]
            .into_iter()
            .filter_map(std::env::var_os)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .map(|p| {
                p.join(if cfg!(windows) {
                    "pandoc.exe"
                } else {
                    "pandoc"
                })
            })
            .find(|p| p.is_file())
            .unwrap_or_else(|| PathBuf::from("pandoc"));
        let Ok(mut child) = Command::new(pandoc)
            .args(["--from=markdown", "--to=json"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        else {
            return;
        };
        child
            .stdin
            .take()
            .unwrap()
            .write_all(doc.as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let json = String::from_utf8(output.stdout).unwrap();
        // Extract (level, plain title) from each Pandoc Header block:
        // {"t":"Header","c":[<level>,[<id>,...],[inlines...]]}
        let mut pandoc_headers = Vec::new();
        for (i, _) in json.match_indices("\"t\":\"Header\",\"c\":[") {
            let rest = &json[i + "\"t\":\"Header\",\"c\":[".len()..];
            let level: usize = rest.split(',').next().unwrap().parse().unwrap();
            let inlines_start = rest.find("]],[").unwrap() + 3;
            let mut depth = 0usize;
            let mut in_str = false;
            let mut esc = false;
            let mut end = inlines_start;
            for (j, b) in rest[inlines_start..].bytes().enumerate() {
                if esc {
                    esc = false;
                    continue;
                }
                match b {
                    b'\\' if in_str => esc = true,
                    b'"' => in_str = !in_str,
                    b'[' if !in_str => depth += 1,
                    b']' if !in_str => {
                        depth -= 1;
                        if depth == 0 {
                            end = inlines_start + j + 1;
                            break;
                        }
                    }
                    _ => {}
                }
            }
            let inlines = &rest[inlines_start..end];
            let mut title = String::new();
            let mut pos = 0;
            while pos < inlines.len() {
                if inlines[pos..].starts_with("\"t\":\"Space\"") {
                    title.push(' ');
                    pos += "\"t\":\"Space\"".len();
                } else if inlines[pos..].starts_with("\"t\":\"Str\",\"c\":\"") {
                    let s_start = pos + "\"t\":\"Str\",\"c\":\"".len();
                    let s_end = inlines[s_start..].find('"').unwrap();
                    title.push_str(&inlines[s_start..s_start + s_end]);
                    pos = s_start + s_end + 1;
                } else {
                    pos += 1;
                }
            }
            pandoc_headers.push((level, title));
        }
        assert_eq!(ours, pandoc_headers, "mismatch vs Pandoc AST: {json}");
    }

    #[test]
    fn insert_section_roxygen_and_reflow_preserve_r_and_unicode() {
        let mut s = Source::default();
        s.update("  \nx <- 1\n".into());
        assert!(s.plan_insert_section(0, 3, None).is_err());
        assert!(s.plan_insert_section(1, 5, Some("Title")).is_err());
        let plan = s.plan_insert_section(2, 2, Some("Rensning æøå")).unwrap();
        assert_eq!(plan.from, 0);
        assert_eq!(plan.to, 2);
        assert!(plan.replacement.starts_with("  # Rensning æøå ----"));
        assert_eq!(plan.replacement.chars().count(), SECTION_WIDTH);
        assert_eq!(
            section_comment(plan.replacement.trim_start()),
            Some((1, "Rensning æøå"))
        );
        assert!(plan.select.is_none());

        // Interactive default selects "Section" for immediate overwrite.
        let interactive = s.plan_insert_section(0, 0, None).unwrap();
        let sel = interactive.select.clone().unwrap();
        assert_eq!(&interactive.replacement[sel], "Section");

        // Roxygen skeleton extracts defaults and `...`, preserves indentation, refuses duplicates.
        s.update(
            "  beregn <- function(vægt, højde = 1.8, ...) {\n    vægt / højde^2\n  }\n".into(),
        );
        let inside = s.text.find("vægt /").unwrap();
        let rox = s.plan_roxygen_skeleton(inside).unwrap();
        assert_eq!(rox.from, 0);
        assert_eq!(rox.to, 0);
        assert!(rox.replacement.contains("  #' @param vægt\n"));
        assert!(rox.replacement.contains("  #' @param højde\n"));
        assert!(rox.replacement.contains("  #' @param ...\n"));
        assert!(rox.replacement.contains("  #' @returns\n"));
        let sel = rox.select.unwrap();
        assert_eq!(&rox.replacement[sel], "Title");
        s.update(format!("{}{}", rox.replacement, s.text));
        assert!(
            s.plan_roxygen_skeleton(s.text.find("beregn").unwrap())
                .is_err()
        );

        // One-line shorthand lambda `\(x)` without braces also gets a roxygen skeleton.
        s.update("sq <- \\(x) x * x\n".into());
        let short = s.plan_roxygen_skeleton(2).unwrap();
        assert!(short.replacement.contains("#' @param x\n"));

        // Reflow wraps comment paragraphs, keeps @tags separate, and never touches sections or #|.
        s.update(concat!(
            "# Data ----\n",
            "#' En meget lang dansk beskrivelse med æøå som skal ombrydes pænt ved fyrre tegn.\n",
            "#' @param vægt En lang parameterbeskrivelse der ikke må flettes med linjen over.\n",
            "#'\n",
            "#' Et nyt afsnit.\n",
            "#| echo: false\n",
        ).into());
        assert!(s.plan_reflow_comment(2, 2, 40).is_err());
        assert!(
            s.plan_reflow_comment(s.text.find("#|").unwrap(), s.text.find("#|").unwrap(), 40)
                .is_err()
        );
        let at_rox = s.text.find("En meget").unwrap();
        let reflowed = s.plan_reflow_comment(at_rox, at_rox, 40).unwrap().unwrap();
        assert!(
            reflowed
                .replacement
                .lines()
                .all(|l| l.chars().count() <= 40)
        );
        assert!(reflowed.replacement.contains("\n#' @param vægt"));
        assert!(reflowed.replacement.contains("\n#'\n#' Et nyt afsnit."));
        // Idempotent when run a second time.
        let mut after = s.text.clone();
        after.replace_range(reflowed.from..reflowed.to, &reflowed.replacement);
        s.update(after);
        assert_eq!(
            s.plan_reflow_comment(
                s.text.find("En meget").unwrap(),
                s.text.find("En meget").unwrap(),
                40
            )
            .unwrap(),
            None
        );
    }

    #[test]
    fn execute_section_go_to_definition_and_rename_in_scope_respect_r_scoping() {
        let mut s = Source::default();
        s.update(
            concat!(
                "# Setup ----\n",
                "a <- 1\n",
                "# Analysis ----\n",
                "res <- helper(a)\n",
                "helper <- function(x = 1) {\n",
                "  g <- function(x) x + 10\n",
                "  data.frame(x = x, y = g(x))\n",
                "}\n",
            )
            .into(),
        );
        // Execute Current Section runs only the active section.
        let at_res = s.text.find("res <-").unwrap();
        let SectionRun::Script {
            range,
            first_line,
            last_line,
        } = s.plan_execute_section(at_res).unwrap()
        else {
            panic!("expected script section");
        };
        assert_eq!(first_line, 3);
        assert_eq!(last_line, 8);
        assert!(s.text[range.clone()].starts_with("# Analysis ----"));
        assert!(!s.text[range].contains("a <- 1"));

        // Go to Definition jumps forward to helper defined later in the file.
        let call = s.text.find("helper(a)").unwrap() + 2;
        assert_eq!(
            s.plan_go_to_definition(call).unwrap(),
            DefinitionTarget::Local {
                name: "helper".into(),
                row: 4,
                column: 0
            }
        );
        // External built-in reports origin + help topic.
        let df = s.text.find("data.frame").unwrap() + 2;
        assert_eq!(
            s.plan_go_to_definition(df).unwrap(),
            DefinitionTarget::External {
                name: "data.frame".into(),
                origin: "base".into(),
                topic: Some("base::data.frame".into()),
            }
        );

        // Rename in Scope on local parameter `x` skips shadowed inner `function(x)` and named arg LHS `x =`.
        let param_x = s.text.find("x = 1").unwrap();
        let plan = s.plan_rename_in_scope(param_x, Some("val")).unwrap();
        assert_eq!(plan.kind, RenameKind::Local);
        assert_eq!(plan.sites.len(), 3); // formal `x`, value `x` in `x = x`, and `g(x)`
        let (from, to, replaced) = s.apply_rename(&plan.sites, "val").unwrap();
        let mut renamed = s.text.clone();
        renamed.replace_range(from..to, &replaced);
        assert!(renamed.contains("helper <- function(val = 1)"));
        assert!(renamed.contains("g <- function(x) x + 10"));
        assert!(renamed.contains("data.frame(x = val, y = g(val))"));
        // Colliding name is rejected.
        assert!(s.plan_rename_in_scope(param_x, Some("g")).is_err());

        // Named call argument LHS (`x =` in `data.frame(x = x, ...)`) is refused.
        let arg_lhs = s.text.find("data.frame(x = x").unwrap() + "data.frame(".len();
        assert_eq!(
            s.plan_rename_in_scope(arg_lhs, Some("val")),
            Err("Cannot rename a named call argument label.")
        );

        // Nested braceless function `g <- function(x) x + 10`: renaming its own `x` touches only `g`.
        let inner_x = s.text.find("function(x) x + 10").unwrap() + "function(".len();
        let inner_plan = s.plan_rename_in_scope(inner_x, Some("z")).unwrap();
        assert_eq!(inner_plan.sites.len(), 2);
        let (ifrom, ito, irep) = s.apply_rename(&inner_plan.sites, "z").unwrap();
        let mut inner_renamed = s.text.clone();
        inner_renamed.replace_range(ifrom..ito, &irep);
        assert!(inner_renamed.contains("helper <- function(x = 1)"));
        assert!(inner_renamed.contains("g <- function(z) z + 10"));

        for arg in ["value", "val", "`value`"] {
            s.update(format!("f <- function(value) value\nf({arg} = 42)\n"));
            let param = s.text.find("value").unwrap();
            assert!(s.plan_rename_in_scope(param, Some("result")).is_err());
        }

        // Top-level braceless functions (`\(x)` and `function(x)`) scope their parameter cleanly.
        s.update("x <- 99\nsq <- \\(x) x * x\n".into());
        let lam_x = s.text.find("\\(x)").unwrap() + 2;
        let lam_plan = s.plan_rename_in_scope(lam_x, Some("v")).unwrap();
        assert_eq!(lam_plan.sites.len(), 3);
        let (lfrom, lto, lrep) = s.apply_rename(&lam_plan.sites, "v").unwrap();
        let mut lam_renamed = s.text.clone();
        lam_renamed.replace_range(lfrom..lto, &lrep);
        assert_eq!(lam_renamed, "x <- 99\nsq <- \\(v) v * v\n");

        for body in [
            "function() x + 1",
            "function() { x <<- x + 1 }",
            "function() { x + 1 ->> x }",
            "function(x) { x <<- 1 }",
        ] {
            s.update(format!("x <- 1; f <- {body}"));
            let captured = s.text.rfind('x').unwrap();
            assert!(
                s.plan_rename_in_scope(captured, Some("z")).is_err(),
                "{body}"
            );
        }

        for assignment in ["x <<- 1", "1 ->> x", "x[1] <<- 1", "1 ->> x[1]"] {
            s.update(format!(
                "x <- 0\nf <- function(x) {{ {assignment} }}\nf(42)\nx"
            ));
            assert!(
                s.plan_rename_in_scope(0, Some("z")).is_err(),
                "{assignment}"
            );
        }

        // Local variable shadowing a top-level function name renames only the local variable.
        s.update("f <- function() 1\ng <- function() {\n  f <- 10\n  f + 1\n}\n".into());
        let local_f = s.text.find("f <- 10").unwrap();
        let shadow_plan = s.plan_rename_in_scope(local_f, Some("f2")).unwrap();
        assert_eq!(shadow_plan.kind, RenameKind::Local);
        assert_eq!(shadow_plan.sites.len(), 2);
        let (sfrom, sto, srep) = s.apply_rename(&shadow_plan.sites, "f2").unwrap();
        let mut shadow_renamed = s.text.clone();
        shadow_renamed.replace_range(sfrom..sto, &srep);
        assert!(shadow_renamed.starts_with("f <- function() 1\n"));
        assert!(shadow_renamed.contains("f2 <- 10\n  f2 + 1"));

        // Rename in Scope on function definition/call reuses direct_calls.
        s.update("f <- function(x) x + 1\ny <- f(2)\n".into());
        let call_f = s.text.find("f(2)").unwrap();
        let fn_plan = s.plan_rename_in_scope(call_f, Some("calc")).unwrap();
        assert_eq!(fn_plan.kind, RenameKind::Function);
        assert_eq!(fn_plan.sites.len(), 2);

        // Literate report Execute Current Section queues only runnable R chunks in that heading.
        let mut rmd = Source {
            kind: Kind::Markdown,
            ..Default::default()
        };
        rmd.update(
            concat!(
                "# First\n",
                "```{r}\n",
                "a <- 1\n",
                "```\n",
                "# Second\n",
                "```{r}\n",
                "b <- 2\n",
                "```\n",
                "```{r eval=FALSE}\n",
                "c <- 3\n",
                "```\n",
            )
            .into(),
        );
        let at_second = rmd.text.find("b <- 2").unwrap();
        let SectionRun::Chunks { bodies, .. } = rmd.plan_execute_section(at_second).unwrap() else {
            panic!("expected report section chunks");
        };
        assert_eq!(bodies.len(), 1);
        assert_eq!(bodies[0], rmd.offset(at_second));
    }

    #[test]
    fn extract_variable_extract_function_execution_ranges_and_format_targets() {
        let mut s = Source::default();
        s.update(
            concat!(
                "a <- 1\n",
                "beregn <- function(vægt, højde) {\n",
                "  bmi <- vægt / højde^2 + 1\n",
                "  round(bmi, 2)\n",
                "}\n",
                "out <- beregn(75, 1.8)\n",
            )
            .into(),
        );

        // Execute To Current Line runs lines 1..=3.
        let at_bmi = s.text.find("bmi <-").unwrap();
        let SectionRun::Script {
            range: to_r,
            first_line,
            last_line,
        } = s.plan_execute_to_line(at_bmi).unwrap()
        else {
            panic!("expected script run");
        };
        assert_eq!((first_line, last_line), (1, 3));
        assert!(s.text[to_r.clone()].starts_with("a <- 1"));
        assert!(!s.text[to_r].contains("round(bmi"));

        // Execute From Current Line runs lines 3..=6.
        let SectionRun::Script {
            range: from_r,
            first_line,
            last_line,
        } = s.plan_execute_from_line(at_bmi).unwrap()
        else {
            panic!("expected script run");
        };
        assert_eq!((first_line, last_line), (3, 6));
        assert!(s.text[from_r.clone()].starts_with("  bmi <-"));
        assert!(s.text[from_r].contains("out <- beregn"));

        // Execute Current Function runs only lines 2..=5.
        let SectionRun::Script {
            range: fn_r,
            first_line,
            last_line,
        } = s.plan_execute_function(at_bmi).unwrap()
        else {
            panic!("expected function run");
        };
        assert_eq!((first_line, last_line), (2, 5));
        assert!(s.text[fn_r.clone()].starts_with("beregn <- function"));
        assert!(s.text[fn_r].ends_with('}'));

        // Extract Local Variable inserts above statement with matching indentation.
        let expr_from = s.text.find("vægt / højde^2").unwrap();
        let expr_to = expr_from + "vægt / højde^2".len();
        let var_plan = s
            .plan_extract_variable(expr_from, expr_to, "kvotient")
            .unwrap();
        let mut after_var = s.text.clone();
        after_var.replace_range(var_plan.from..var_plan.to, &var_plan.replacement);
        assert!(after_var.contains("  kvotient <- vægt / højde^2\n  bmi <- kvotient + 1"));
        // Self-shadowing variable name is refused.
        assert!(s.plan_extract_variable(expr_from, expr_to, "vægt").is_err());

        // Extract Function infers free variables (skipping locally assigned `bmi`, call `round`, named args).
        let block_from = s.text.find("  bmi <-").unwrap();
        let block_to = s.text.find("  round(bmi, 2)").unwrap() + "  round(bmi, 2)".len();
        assert_eq!(
            s.infer_extract_params(block_from, block_to).unwrap(),
            vec!["vægt".to_owned(), "højde".to_owned()]
        );
        let fn_plan = s
            .plan_extract_function(block_from, block_to, "bmi_indeks")
            .unwrap();
        let mut after_fn = s.text.clone();
        after_fn.replace_range(fn_plan.from..fn_plan.to, &fn_plan.replacement);
        assert!(after_fn.contains("  bmi_indeks <- function(vægt, højde) {\n    bmi <- vægt / højde^2 + 1\n    round(bmi, 2)\n  }\n  bmi_indeks(vægt, højde)"));
        // Colliding function name is refused.
        assert!(
            s.plan_extract_function(block_from, block_to, "beregn")
                .is_err()
        );

        // Format target for reindent passes whole script with 1-based line slice; selection reformat preserves base_indent.
        let reind = s.plan_format_target(block_from, block_to, true).unwrap();
        assert_eq!(reind.code, s.text);
        assert_eq!((reind.first_line, reind.last_line), (Some(3), Some(4)));
        let refmt = s.plan_format_target(block_from, block_to, false).unwrap();
        assert_eq!(refmt.base_indent, "  ");
        assert!(refmt.first_line.is_none());

        // B1 regression: selection ending with trailing newline (Shift+Down / triple-click) never panics.
        s.update("x <- 1\ny <- x + 2\nz <- 3\n".into());
        let line2_from = s.text.find("y <-").unwrap();
        let line2_to = s.text.find("z <-").unwrap(); // includes trailing '\n'
        let nl_plan = s
            .plan_extract_function(line2_from, line2_to, "step2")
            .unwrap();
        let mut after_nl = s.text.clone();
        after_nl.replace_range(nl_plan.from..nl_plan.to, &nl_plan.replacement);
        assert_eq!(
            after_nl,
            "x <- 1\nstep2 <- function(x) {\n  y <- x + 2\n}\nstep2(x)\nz <- 3\n"
        );

        // N1 regression: selecting an expression with leading spaces preserves indentation on the replacement line.
        s.update("  1 + 2\n".into());
        let ind_var = s.plan_extract_variable(0, 7, "val").unwrap();
        let mut after_ind = s.text.clone();
        after_ind.replace_range(ind_var.from..ind_var.to, &ind_var.replacement);
        assert_eq!(after_ind, "  val <- 1 + 2\n  val\n");

        // N2 regression: caret on trailing empty line refuses Execute From Current Line instead of running previous line.
        assert!(s.plan_execute_from_line(s.text.len()).is_err());
    }

    #[test]
    fn infer_extract_params_matches_codetools_find_globals_in_r() {
        let cases = [
            "stats::median(x) + stats::pi",
            "x + 1 -> res; res * 2",
            "local({ a = 1; a + b })",
            "g <- function(a = dflt) a + k",
            "g <- function(a) { function(b) a + b + z }",
            "tmp <- vægt / højde^2; for (i in seq_len(n)) tmp <- tmp + i; round(tmp, digits = 2)",
            "df$col + obj@slot + mean(v, na.rm = TRUE)",
            "function() x + 1",
            "function() { x <<- x + 1 }",
            "function() { x + 1 ->> x }",
        ];
        let script = "for (code in readLines(file('stdin'), encoding = 'UTF-8', warn = FALSE)) { \
            fn <- eval(parse(text = paste0('function() {', code, '}'))); \
            vars <- codetools::findGlobals(fn, merge = FALSE)$variables; \
            cat(enc2utf8(paste(vars, collapse = '\\t')), '\\n', sep = '') }";
        let answers = crate::tests::ask_r(script, &cases.join("\n"));
        assert_eq!(answers.lines().count(), cases.len());
        for (code, answer) in cases.into_iter().zip(answers.lines()) {
            let mut s = Source::default();
            s.update(code.into());
            let mut ours = s.infer_extract_params(0, code.len()).unwrap();
            ours.sort();
            let mut expected = answer.split_whitespace().collect::<Vec<_>>();
            expected.sort();
            assert_eq!(
                ours, expected,
                "Mismatch vs codetools::findGlobals for: {code}"
            );
        }
    }

    #[test]
    fn line_operations_brackets_selection_and_snippets() {
        let mut s = Source::default();
        s.update("alpha <- 1\nbeta <- 2\ngamma <- 3".into());
        // Move line 2 up
        let up = s.plan_move_lines(11, 11, false).unwrap();
        let mut text = s.text.clone();
        text.replace_range(up.from..up.to, &up.replacement);
        assert_eq!(text, "beta <- 2\nalpha <- 1\ngamma <- 3");
        // Move line 1 up is a clean no-op
        assert!(s.plan_move_lines(0, 0, false).is_none());
        // Move lines 1-2 down
        let dn = s.plan_move_lines(0, 15, true).unwrap();
        let mut text = s.text.clone();
        text.replace_range(dn.from..dn.to, &dn.replacement);
        assert_eq!(text, "gamma <- 3\nalpha <- 1\nbeta <- 2");
        // Copy line 2 down
        let cp = s.plan_copy_lines_down(11, 15);
        let mut text = s.text.clone();
        text.replace_range(cp.from..cp.to, &cp.replacement);
        assert_eq!(text, "alpha <- 1\nbeta <- 2\nbeta <- 2\ngamma <- 3");
        // Remove last line leaves no stray trailing newline
        let rm = s.plan_remove_lines(21, 21);
        let mut text = s.text.clone();
        text.replace_range(rm.from..rm.to, &rm.replacement);
        assert_eq!(text, "alpha <- 1\nbeta <- 2");
        // Join lines
        let jn = s.plan_join_lines(0, 0).unwrap();
        let mut text = s.text.clone();
        text.replace_range(jn.from..jn.to, &jn.replacement);
        assert_eq!(text, "alpha <- 1 beta <- 2\ngamma <- 3");

        // Matching brackets ignore strings and comments
        s.update("f(\"(\", # )\n  c(1, 2))".into());
        assert_eq!(s.matching_bracket(1), Some(s.text.len()));
        assert_eq!(s.matching_bracket(s.text.len()), Some(1));

        s.update("f(x)(y)".into());
        assert_eq!(s.matching_bracket(4), Some(7));
        s.update("f(x)(".into());
        assert_eq!(s.matching_bracket(4), Some(1));

        // Expand selection progresses token -> args -> call -> line/doc
        s.update("res <- sum(mean(x, na.rm = TRUE))".into());
        let x_pos = s.text.find("mean").unwrap() + 5;
        let r1 = s.expand_selection(x_pos, x_pos).unwrap();
        assert_eq!(&s.text[r1.clone()], "x");
        let r2 = s.expand_selection(r1.start, r1.end).unwrap();
        assert_eq!(&s.text[r2.clone()], "x, na.rm = TRUE");
        let r3 = s.expand_selection(r2.start, r2.end).unwrap();
        assert_eq!(&s.text[r3.clone()], "(x, na.rm = TRUE)");
        let r4 = s.expand_selection(r3.start, r3.end).unwrap();
        assert_eq!(&s.text[r4.clone()], "mean(x, na.rm = TRUE)");

        // RStudio snippet expansion preserves indentation and selects placeholder
        s.update("  fun".into());
        let sn = s.plan_snippet(5, None).unwrap();
        assert_eq!(sn.from, 2);
        assert_eq!(sn.to, 5);
        assert_eq!(sn.replacement, "name <- function(variables) {\n    \n  }");
        assert_eq!(sn.select, Some(0..4));
        // Explicit trigger insertion
        s.update("  ".into());
        let lib = s.plan_snippet(2, Some("lib")).unwrap();
        assert_eq!(lib.replacement, "library(package)");
        assert_eq!(lib.select, Some(8..15));

        // Symbol lookup for cross-file navigation / Find Usages
        s.update("stats::median(vægt) + df$col + if (TRUE) 1".into());
        assert_eq!(s.symbol_name_at(8), Some("median".into()));
        assert_eq!(s.symbol_name_at(15), Some("vægt".into()));
        assert_eq!(s.symbol_name_at(26), None);
        assert_eq!(s.symbol_name_at(32), None);

        // B1 regression: unclosed string ending in multi-byte UTF-8 and raw string r"(...)" never panic.
        s.update("\"abcæ".into());
        let unclosed = s.expand_selection(2, 2).unwrap();
        assert!(s.text.is_char_boundary(unclosed.start) && s.text.is_char_boundary(unclosed.end));
        assert_eq!(&s.text[unclosed], "\"abcæ");
        s.update("r\"(æøå)\"".into());
        let raw_sel = s.expand_selection(4, 4).unwrap();
        assert!(s.text.is_char_boundary(raw_sel.start) && s.text.is_char_boundary(raw_sel.end));
        assert_eq!(&s.text[raw_sel], "r\"(æøå)\"");
        // N6 regression: empty default Source never panics on line/selection operations.
        let empty = Source::default();
        assert!(empty.plan_move_lines(0, 0, true).is_none());
        assert!(empty.plan_join_lines(0, 0).is_none());
        assert!(empty.expand_selection(0, 0).is_none());
    }
}
