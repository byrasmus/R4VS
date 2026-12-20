pub mod reference;
use super::{Lexeme, byte_at_utf16, lex, paint_tokens, split_topic};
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
            Lexeme::Name => !matches!(
                token,
                "if" | "else" | "for" | "in" | "while" | "repeat" | "function"
            ),
            _ => false,
        };
        let reason = if self.value && value && !token.contains('\n') {
            Some("Missing separator. Check for a comma or operator before this value.")
        } else if kind == Lexeme::Comma && !matches!(enclosing, Some(')' | ']')) {
            Some("Unexpected comma outside a call or subscript.")
        } else if self.needs_operand
            && (matches!(kind, Lexeme::Close | Lexeme::Comma | Lexeme::Semicolon)
                || kind == Lexeme::Operator
                    && matches!(
                        token,
                        "*" | "**"
                            | "/"
                            | "^"
                            | "|>"
                            | "=="
                            | "!="
                            | "&&"
                            | "||"
                            | ">"
                            | "<"
                            | ">="
                            | "<="
                            | ":"
                            | "::"
                            | ":::"
                            | "$"
                            | "@"
                    ))
        {
            Some("Expected an expression after the preceding operator.")
        } else {
            None
        };
        self.value = value;
        self.needs_operand = kind == Lexeme::Operator && !matches!(token, "=" | "?" | "%");
        reason.map(Problem::Syntax)
    }
}

#[derive(Default, Debug, PartialEq)]
struct Line {
    byte: usize,
    offset: usize,
    restart: bool,
}

#[derive(Default)]
pub struct Source {
    pub text: String,
    pub literate: bool,
    chunks: Vec<Range<usize>>,
    lines: Vec<Line>,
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

impl Source {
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
        if self.literate {
            return Err("Find calls in an R script.");
        }
        if let Some(new) = replacement
            && (!identifier(new)
                || new.chars().any(|c| c.is_numeric() && !c.is_ascii_digit())
                || matches!(
                    new,
                    "..." | "NA_integer_" | "NA_real_" | "NA_complex_" | "NA_character_"
                ))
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

    pub fn offset(&self, byte: usize) -> usize {
        let line = &self.lines[self.row(byte)];
        line.offset + self.text[line.byte..byte].encode_utf16().count()
    }

    pub fn inserted(&self, edit: Edit) -> &str {
        &self.text[self.byte(edit.from as u32)..self.byte(edit.end as u32)]
    }

    // A native insertion or deletion leaves a collapsed caret just after
    // the replacement. The remaining suffix is unchanged, even for graphemes.
    pub fn input(&mut self, caret: u32, length: u32, insert: &str) -> Option<Edit> {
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
        let prose = self.literate
            && !insert.contains('\n')
            && self.row(start) == self.row(stop)
            && self.code(start, start).is_none()
            && !self.fence_line(start)
            && !(start == old_len && self.chunks.last().is_some_and(|r| r.end == start));
        self.text.replace_range(start..stop, insert);
        if prose && !self.fence_line(start) {
            let bytes = self.text.len() as isize - old_len as isize;
            let delta = end as isize - to as isize;
            let resume = self.row(start) + 1;
            self.shift_suffix(stop, resume, bytes, delta);
            let next = self.chunks.partition_point(|r| r.start < stop);
            for r in &mut self.chunks[next..] {
                r.start = r.start.saturating_add_signed(bytes);
                r.end = r.end.saturating_add_signed(bytes);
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
        let prefix = old.floor_char_boundary(common(old.as_bytes(), text.as_bytes(), false));
        if prefix == old.len() && prefix == text.len() {
            return None;
        }
        let same = common(&old.as_bytes()[prefix..], &text.as_bytes()[prefix..], true);
        let stop = old.ceil_char_boundary(old.len() - same);
        let old_len = old.len();
        let suffix = old_len - stop;
        let from = self.offset(prefix);
        let to = self.offset(stop);
        self.text = text;
        self.rescan(old_len, prefix, suffix);
        Some(Edit {
            from,
            to,
            end: self.offset(self.text.len() - suffix),
        })
    }

    pub fn code(&self, start: usize, end: usize) -> Option<Range<usize>> {
        if !self.literate {
            return Some(0..self.text.len());
        }
        self.chunks
            .get(self.chunks.partition_point(|r| r.end <= start))
            .filter(|r| r.contains(&start) && end <= r.end)
            .cloned()
    }

    fn fence_line(&self, at: usize) -> bool {
        let rest = &self.text[self.lines[self.row(at)].byte..];
        let line = rest.split('\n').next().unwrap_or_default().trim_start();
        line.starts_with("```") || line.starts_with("~~~")
    }

    fn index_chunks(&mut self) {
        self.chunks.clear();
        let mut fence = None;
        let mut at = 0;
        for line in self.text.split_inclusive('\n') {
            let trimmed = line.trim();
            if let Some((marker, start, r)) = fence {
                if trimmed == marker {
                    if r {
                        self.chunks.push(start..at);
                    }
                    fence = None;
                }
            } else if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
                let info = trimmed.trim_start_matches(trimmed.chars().next().unwrap());
                let lang = info
                    .trim_start()
                    .strip_prefix('{')
                    .and_then(|s| s.split([',', ' ', '}', '\t']).next());
                fence = Some((
                    &trimmed[..trimmed.len() - info.len()],
                    at + line.len(),
                    lang.is_some_and(|s| s.eq_ignore_ascii_case("r")),
                ));
            }
            at += line.len();
        }
        if let Some((_, start, true)) = fence {
            self.chunks.push(start..at);
        }
    }

    // Only resume at a newline outside all strings and delimiters. A quote edit
    // can change the meaning of every subsequent line, even with identical text.
    fn rescan(&mut self, old_len: usize, prefix: usize, suffix: usize) {
        if self.literate {
            self.index_chunks();
        }
        let text = &self.text;
        let start = if self.literate {
            0
        } else {
            self.restart(self.row(prefix))
        };
        let first = self.row(start);
        let mut lines = Vec::new();
        let mut errors = Vec::new();
        let mut functions = Vec::new();
        let mut stack = Vec::new();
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
        let tokens = (!self.literate)
            .then(|| lex(&text[start..]))
            .into_iter()
            .flatten()
            .chain(self.literate.then_some(report).into_iter().flatten());
        for (r, kind) in tokens {
            let at = start + r.start;
            let token = &text[at..start + r.end];
            let prose = kind == Lexeme::Space && token.contains('\n');
            if prose {
                syntax = Syntax::default();
                stack.clear();
                declaration = false;
            }
            if !matches!(kind, Lexeme::Space | Lexeme::Newline) {
                declaration = false;
            }
            let mut problem = syntax.check(kind, token, stack.last().copied());
            match kind {
                Lexeme::Open(c) => stack.push(closer(c)),
                Lexeme::Close => {
                    let expected = stack.pop();
                    if !expected.is_some_and(|c| token.starts_with(c)) {
                        problem = Some(Problem::Delimiter(expected));
                    }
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
            if let Some(problem) = problem {
                errors.push(Issue {
                    byte: at,
                    offset,
                    bytes: token.len(),
                    problem,
                });
            }
            if token.contains('\n') {
                let restart = prose || kind == Lexeme::Newline && stack.is_empty() && !declaration;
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
                if !self.literate && restart && line_start >= text.len() - suffix {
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
        self.shift_suffix(end, resume, bytes, delta);
        self.lines.splice(first + 1..resume, lines);
        self.issues.splice(from..to, errors);
        self.functions.splice(funcs, functions);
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
    }

    pub fn paint(&self, rows: Range<usize>) -> (String, String) {
        if rows.start >= self.lines.len() {
            return Default::default();
        }
        let start = self.restart(rows.start);
        let end = self.lines.get(rows.end).map_or(self.text.len(), |l| l.byte);
        let html = if self.literate {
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
                    html.push_str(&super::escape(&self.text[cursor..chunk.start]));
                }
                let a = chunk.start.max(start);
                let b = chunk.end.min(end);
                html.push_str(&paint_tokens(
                    &self.text[a..b],
                    cursor.saturating_sub(a)..b - a,
                    Some((self, a)),
                ));
                cursor = b;
            }
            html.push_str(&super::escape(&self.text[cursor..end]));
            html
        } else {
            paint_tokens(
                &self.text[start..end],
                self.lines[rows.start].byte - start..end - start,
                Some((self, start)),
            )
        };
        let numbers = (rows.start + 1..=rows.end.min(self.lines.len()))
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        (html, numbers)
    }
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
    let mut start = 0;
    let mut depth = 0;
    for (r, k) in lex(body) {
        match k {
            Lexeme::Open(_) => depth += 1,
            Lexeme::Close | Lexeme::Comma if depth == 0 => {
                let arg = body[start..r.start].trim();
                if !arg.is_empty() {
                    args.push(arg.to_owned());
                }
                if k == Lexeme::Close {
                    return Some(args);
                }
                start = r.end;
            }
            Lexeme::Close => depth -= 1,
            _ => {}
        }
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
            let remaining = || {
                f.parameters()
                    .filter(|name| *name != "..." && !call.used.contains(name))
            };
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
                if call.used.contains(&arg) && f.parameters().any(|n| n == arg && n != "...") {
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

pub fn identifier(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_alphabetic()
        || first == '.' && !chars.as_str().starts_with(|c: char| c.is_ascii_digit()))
        && chars.all(|c| c.is_alphanumeric() || matches!(c, '.' | '_'))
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

fn reserved(name: &str) -> bool {
    matches!(
        name,
        "if" | "for"
            | "while"
            | "function"
            | "switch"
            | "return"
            | "repeat"
            | "in"
            | "else"
            | "break"
            | "next"
            | "TRUE"
            | "FALSE"
            | "NA"
            | "NULL"
            | "Inf"
            | "NaN"
    )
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
            literate: true,
            ..Default::default()
        };
        s.update("Dansk ø )\n```{r test}\nx <- 2)\n```\n```{python}\nwrong(]\n```".into());
        assert_eq!(s.issues.len(), 1);
        assert!(s.code(1, 2).is_none());
        assert!(s.inspect(6, false).is_none());
        let at = s.text.find("x <-").unwrap();
        assert_eq!(&s.text[s.code(at, at).unwrap()], "x <- 2)\n");
        assert!(s.code(at, s.text.len()).is_none());
        assert!(s.paint(0..7).0.contains("Dansk ø )"));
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
        ] {
            s.update(code.into());
            assert!(s.issues.is_empty(), "{code}");
        }
        for (code, bad) in [
            ("sum(1 2)", "2"),
            ("x <- 1 + * 2", "*"),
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
            assert!(s.paint(0..2).0.contains("class='wave'"));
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
        assert!(s.paint(0..10).0.contains("class='wave'"));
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
    }
}
