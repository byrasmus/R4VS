// Editing, navigation, formatting and refactoring commands for Source.
use super::*;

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
        let stmt = crate::statement(&self.text[code_range.clone()], expr_from - code_range.start);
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
        let stmt = crate::statement(&self.text[code_range.clone()], from - code_range.start);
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
        let common = crate::shared_indent(if written.is_empty() {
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
            let base_indent = crate::shared_indent(if written.is_empty() {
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
            let stmt = crate::statement(slice, from.saturating_sub(code_range.start));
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
}

#[cfg(test)]
mod tests {
    use super::*;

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
