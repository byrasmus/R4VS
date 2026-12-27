//! RStudio's find and replace bar over Source. Matches are painted in their own layer, so
//! they show while the bar has the focus. Every change is one step in the editor's undo.
use super::*;
use crate::find::{
    Compiled, Query, caret_after_replace, expand, literal, replace_all, step, utf16_ranges,
};
use web_sys::js_sys::{Array, Reflect, Uint32Array};

#[derive(Default)]
pub(super) struct Find {
    query: Query,
    // Only true for the text they were found in. `stale` says the text has changed since.
    found: Vec<Range<usize>>,
    stale: bool,
    // How many were replaced, until the next search, step or edit.
    note: String,
    // True when a user regular expression failed to compile in the browser.
    invalid: bool,
    // An expression found places without text, such as ^ or $.
    empty: bool,
    // UTF-16 offsets of the only part to search, moved along by edits.
    scope: Option<(usize, usize)>,
}

impl Find {
    /// The text changed.
    pub(super) fn edited(&mut self, edit: crate::source::Edit) {
        self.renew();
        self.scope = self.scope.and_then(|(start, end)| {
            let moved = |at: usize| at + edit.end - edit.to;
            // What was replaced at an edge belongs to the part, also when undo brings it back.
            if edit.from >= start && edit.to <= end {
                Some((start, moved(end)))
            } else if edit.to <= start {
                Some((moved(start), moved(end)))
            } else {
                (edit.from >= end).then_some((start, end))
            }
        });
    }

    fn renew(&mut self) {
        self.stale = true;
        self.note.clear();
    }

    fn index(&self, range: &Range<usize>) -> Option<usize> {
        self.found
            .binary_search_by_key(&range.start, |m| m.start)
            .ok()
            .filter(|&i| self.found[i] == *range)
    }

    fn has(&self, range: &Range<usize>) -> bool {
        self.index(range).is_some()
    }
}

const SWITCHES: [&str; 3] = ["find-case", "find-word", "find-regex"];

fn is_open() -> bool {
    !el("find-bar").hidden()
}

fn pressed(id: &str) -> bool {
    el(id).get_attribute("aria-pressed").as_deref() == Some("true")
}

fn expand_groups(
    compiled: &Compiled,
    expected_len: u32,
    ranges: &[u32],
    with: &str,
) -> Option<Vec<String>> {
    let raw = find_groups(
        &compiled.pattern,
        compiled.fallback.as_deref(),
        compiled.ignore_case,
        compiled.per_line,
        expected_len,
        ranges,
    );
    let rows: Array = raw.dyn_into().ok()?;
    let expected = ranges.len() / 2;
    if rows.length() as usize != expected {
        return None;
    }
    let mut out = Vec::with_capacity(expected);
    for row in rows.iter() {
        let groups: Array = row.dyn_into().ok()?;
        let captured: Vec<String> = groups
            .iter()
            .map(|group| group.as_string().unwrap_or_default())
            .collect();
        out.push(expand(with, &captured));
    }
    Some(out)
}

impl Ui {
    fn selected(&self) -> Range<usize> {
        let (start, end) = assistance::selection();
        self.source.byte(start)..self.source.byte(end)
    }

    fn search(&mut self) {
        self.find.query = Query {
            needle: field("find-text").value(),
            case: pressed("find-case"),
            word: pressed("find-word"),
            regex: pressed("find-regex"),
        };
        self.find.renew();
        self.draw_matches();
    }

    fn scope(&self) -> Option<Range<usize>> {
        let (start, end) = self.find.scope?;
        Some(self.source.byte(start as u32)..self.source.byte(end as u32))
    }

    fn draw_scope(&self) {
        let layer = el("find-scope");
        let on = self.find.scope.is_some();
        let toggle = el("find-selection");
        toggle
            .set_attribute("aria-pressed", &on.to_string())
            .unwrap();
        let Some(scope) = self.scope() else {
            return layer.set_inner_html("");
        };
        let text = &self.source.text;
        self.draw_layer(&layer, |html, bytes, _| {
            let (a, b) = (
                scope.start.clamp(bytes.start, bytes.end),
                scope.end.clamp(bytes.start, bytes.end),
            );
            html.push_str(&escape(&text[bytes.start..a]));
            html.push_str(&format!("<mark>{}</mark>", escape(&text[a..b])));
            html.push_str(&escape(&text[b..bytes.end]));
        });
    }

    // Expands replacements for the given byte ranges when regex mode is active and `with` uses
    // capture groups or escape sequences.
    fn replacements(&self, ranges: &[Range<usize>], with: &str) -> Option<Vec<String>> {
        let compiled = self.find.query.compile()?;
        let text = &self.source.text;
        let expected_len = self.source.offset(text.len()) as u32;
        // Start at the first requested match. Recounting from the start of its line
        // for every capture makes Replace All quadratic on a long line.
        let mut byte = ranges.first()?.start;
        let mut offset = self.source.offset(byte) as u32;
        let mut units = Vec::with_capacity(ranges.len() * 2);
        for range in ranges {
            for end in [range.start, range.end] {
                offset += text.get(byte..end)?.encode_utf16().count() as u32;
                units.push(offset);
                byte = end;
            }
        }
        expand_groups(&compiled, expected_len, &units, with)
    }

    /// Paints the matches in the visible rows and counts all of them.
    pub(super) fn draw_matches(&mut self) {
        let layer = el("matches");
        if !is_open() {
            for layer in [layer, el("find-scope")] {
                if layer.has_child_nodes() {
                    layer.set_inner_html("");
                }
            }
            return;
        }
        if std::mem::take(&mut self.find.stale) {
            let text = &self.source.text;
            let mut found = Vec::new();
            let mut keep_stale = false;
            self.find.empty = false;
            self.find.invalid = false;
            if let Some(compiled) = self.find.query.compile() {
                let expected = self.source.offset(text.len());
                let raw = find_matches(
                    &compiled.pattern,
                    compiled.fallback.as_deref(),
                    compiled.ignore_case,
                    compiled.per_line,
                    expected as u32,
                );
                if raw.is_null() {
                    self.find.invalid = self.find.query.regex;
                } else if raw.is_undefined() {
                    keep_stale = true;
                } else {
                    self.find.empty = Reflect::get(&raw, &"empty".into())
                        .ok()
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    if let Ok(array) = Reflect::get(&raw, &"ranges".into())
                        .and_then(|v| v.dyn_into::<Uint32Array>())
                    {
                        let units = array.to_vec();
                        let ascii = expected == text.len();
                        if let Some(ranges) = utf16_ranges(text, &units, ascii) {
                            found = ranges;
                        } else {
                            keep_stale = true;
                        }
                    } else {
                        keep_stale = true;
                    }
                }
            }
            if keep_stale {
                self.find.stale = true;
                self.find.found.clear();
            } else {
                if let Some(scope) = self.scope() {
                    found.retain(|m| scope.start <= m.start && m.end <= scope.end);
                }
                self.find.found = found;
            }
        }
        self.draw_scope();
        let found = &self.find.found;
        let selected = self.selected();
        let current = self.find.index(&selected);
        let invalid = self.find.invalid;
        let count = match (current, found.len()) {
            _ if !self.find.note.is_empty() => self.find.note.clone(),
            _ if invalid => "Invalid regex".into(),
            (_, 0) if self.find.empty => "Matches no text".into(),
            (_, 0) => "No results".into(),
            (Some(i), all) => format!("{} of {all}", i + 1),
            (None, 1) => "1 result".into(),
            (None, all) => format!("{all} results"),
        };
        el("find-text")
            .set_attribute("aria-invalid", &invalid.to_string())
            .unwrap();
        let shown = el("find-count");
        if shown.text_content().as_deref() != Some(&count) {
            shown.set_text_content(Some(&count));
        }
        let none = found.is_empty() && !self.find.query.needle.is_empty();
        let none = none && self.find.note.is_empty();
        shown.class_list().toggle_with_force("none", none).unwrap();
        for id in ["find-previous", "find-next", "replace", "replace-all"] {
            disabled(id, found.is_empty());
        }
        if found.is_empty() {
            layer.set_inner_html("");
            return;
        }
        let text = &self.source.text;
        self.draw_layer(&layer, |html, bytes, _| {
            let mut from = bytes.start;
            let first = found.partition_point(|m| m.end <= bytes.start);
            for (i, m) in found.iter().enumerate().skip(first) {
                if m.start >= bytes.end {
                    break;
                }
                let (a, b) = (m.start.max(bytes.start), m.end.min(bytes.end));
                let class = if current == Some(i) {
                    " class='current'"
                } else {
                    ""
                };
                html.push_str(&escape(&text[from..a]));
                html.push_str(&format!("<mark{class}>{}</mark>", escape(&text[a..b])));
                from = b;
            }
            html.push_str(&escape(&text[from..bytes.end]));
        });
    }
}

// With the focus on a button the browser puts back the selection from before, once it reports
// the last edit. The field must hold the focus while it changes.
fn mark(start: u32, end: u32) {
    let active = web_sys::window()
        .unwrap()
        .document()
        .unwrap()
        .active_element();
    let button = active.filter(|e| e.matches("#find-bar button").unwrap_or(false));
    if button.is_some() {
        focus("script");
    }
    area("script").set_selection_range(start, end).unwrap();
    if let Some(button) = button {
        focus(&button.id());
    }
}

// Selects a match without taking the focus from the bar, and brings it into view.
fn select(found: Range<usize>) {
    let (start, end) = UI.with_borrow_mut(|ui| {
        ui.settle();
        ui.hints.dismiss();
        // The view follows the caret after a key in Source only. Here it is moved below.
        ui.hints.keyed = false;
        ui.show_row(ui.source.row(found.start));
        let offset = |byte| ui.source.offset(byte) as u32;
        (offset(found.start), offset(found.end))
    });
    mark(start, end);
    UI.with_borrow_mut(|ui| {
        ui.show_byte(found.start);
        ui.source_viewport();
    });
    let Some(mark) = el("matches").query_selector(".current").unwrap() else {
        return;
    };
    let (mark, view) = (
        mark.get_bounding_client_rect(),
        el("source-sheet").get_bounding_client_rect(),
    );
    let sheet = el("source-sheet");
    let right = view.left() + f64::from(sheet.client_width()) - 24.0;
    let by = if mark.right() > right {
        // The start of a match wider than the view matters most.
        (mark.right() - right).min(mark.left() - view.left() - 24.0)
    } else {
        (mark.left() - view.left() - 24.0).min(0.0)
    };
    if by != 0.0 {
        sheet.set_scroll_left(sheet.scroll_left() + by as i32);
    }
}

fn go(from: Range<usize>, back: bool) {
    let next = UI.with_borrow_mut(|ui| {
        ui.find.note.clear();
        let found = &ui.find.found;
        step(found, from, back).map(|i| found[i].clone())
    });
    if let Some(next) = next {
        select(next);
    }
}

pub(super) fn open(from_selection: bool) {
    // Several lines are where to search, like in RStudio. A match is what was just found.
    let selected = UI.with_borrow_mut(|ui| {
        let range = ui.selected();
        if !ui.find.stale && ui.find.has(&range) {
            return String::new();
        }
        let text = &ui.source.text[range.clone()];
        if text.contains('\n') {
            ui.find.scope = Some((ui.source.offset(range.start), ui.source.offset(range.end)));
            return String::new();
        }
        text.to_owned()
    });
    el("find-bar").set_hidden(false);
    el("find-toggle")
        .set_attribute("aria-pressed", "true")
        .unwrap();
    if !selected.is_empty() {
        let regex = pressed("find-regex");
        field("find-text").set_value(&if regex { literal(&selected) } else { selected });
    }
    UI.with_borrow_mut(Ui::search);
    if from_selection {
        // RStudio goes on to the next one and leaves the focus in the document.
        next(false);
    } else {
        focus("find-text");
        field("find-text").select();
    }
}

fn show_replace(show: bool) {
    el("replace-row").set_hidden(!show);
    let toggle = el("replace-toggle");
    toggle
        .set_attribute("aria-expanded", &show.to_string())
        .unwrap();
}

pub(super) fn close() {
    el("find-bar").set_hidden(true);
    el("find-toggle")
        .set_attribute("aria-pressed", "false")
        .unwrap();
    UI.with_borrow_mut(|ui| {
        // The matches still hold, so opening the bar again knows the current one.
        if ui.find.scope.take().is_some() {
            ui.find.renew();
        }
        ui.draw_matches();
    });
    focus("script");
}

pub(super) fn next(back: bool) {
    if !is_open() {
        // F3 without the bar repeats the last search, or asks for one.
        if field("find-text").value().is_empty() {
            return open(false);
        }
        el("find-bar").set_hidden(false);
        el("find-toggle")
            .set_attribute("aria-pressed", "true")
            .unwrap();
        UI.with_borrow_mut(Ui::search);
    }
    go(UI.with_borrow(Ui::selected), back);
}

// Typing goes through the native field, which must have the focus while it happens.
fn type_over(span: Range<usize>, text: &str) -> bool {
    let active = web_sys::window()
        .unwrap()
        .document()
        .unwrap()
        .active_element();
    // Asked before the focus moves, because a field that loses it is replaced.
    let active = active.filter(|e| e.closest("#find-bar").is_ok_and(|bar| bar.is_some()));
    let (start, end) = UI.with_borrow_mut(|ui| {
        ui.settle();
        (
            ui.source.offset(span.start) as u32,
            ui.source.offset(span.end) as u32,
        )
    });
    focus("script");
    let script = area("script");
    script.set_selection_range(start, end).unwrap();
    let typed = type_text(&script, text, "replace");
    if let Some(active) = active {
        // A button without matches left is disabled and cannot hold the focus.
        let id = active.id();
        UI.with_borrow_mut(Ui::draw_matches);
        focus(if active.has_attribute("disabled") {
            "replace-text"
        } else {
            &id
        });
    }
    typed
}

/// Replaces the selected match and goes to the next. Without one it only finds the next.
pub(super) fn replace() {
    // What replaces the match must be in sight before anything is replaced.
    if !is_open() || el("replace-row").hidden() {
        if !is_open() {
            open(false);
        }
        show_replace(true);
        return focus("replace-text");
    }
    let with = field("replace-text").value();
    let selected = UI.with_borrow(|ui| {
        let selected = ui.selected();
        if !ui.find.has(&selected) {
            return None;
        }
        let replacement = if ui.find.query.regex && with.contains(['$', '\\']) {
            ui.replacements(std::slice::from_ref(&selected), &with)?
                .pop()?
        } else {
            with.clone()
        };
        Some((selected, replacement))
    });
    let Some((selected, with)) = selected else {
        return next(false);
    };
    if type_over(selected.clone(), &with) {
        UI.with_borrow_mut(Ui::draw_matches);
        let end = selected.start + with.len();
        go(end..end, false);
    }
}

fn replace_every() {
    let with = field("replace-text").value();
    let Some((span, new, count, caret)) = UI.with_borrow(|ui| {
        let found = &ui.find.found;
        let each = if ui.find.query.regex && with.contains(['$', '\\']) {
            Some(ui.replacements(found, &with)?)
        } else {
            None
        };
        let new = |i: usize| each.as_ref().map_or(with.as_str(), |each| &each[i]);
        let (span, replaced) = replace_all(&ui.source.text, found, new)?;
        let caret_u16 = assistance::selection().0;
        let caret_byte = ui.source.byte(caret_u16);
        let caret = caret_after_replace(&ui.source.text, found, new, caret_byte, caret_u16);
        Some((span, replaced, found.len(), caret))
    }) else {
        return;
    };
    let sheet = el("source-sheet");
    let (top, left) = (sheet.scroll_top(), sheet.scroll_left());
    if !type_over(span, &new) {
        return;
    }
    mark(caret, caret);
    sheet.set_scroll_top(top);
    sheet.set_scroll_left(left);
    let plural = if count == 1 { "" } else { "s" };
    UI.with_borrow_mut(|ui| {
        ui.find.note = format!("{count} occurrence{plural} replaced");
        ui.source_viewport();
    });
}

pub(super) fn key(id: &str, key: &str, shift: bool) -> bool {
    match (id, key) {
        (_, "Escape") => close(),
        ("find-text", "Enter") => next(shift),
        ("replace-text", "Enter") => replace(),
        _ => return false,
    }
    true
}

pub(super) fn mount() {
    let bar = el("find-bar");
    let entry = |target: Option<web_sys::EventTarget>| {
        let entry = target?.dyn_into::<web_sys::HtmlInputElement>().ok()?;
        Some((entry.id(), entry))
    };
    // The page has one undo history for all its fields. A new field in place of the one just
    // left takes what was typed there out of it, so undo in Source is about the document.
    listen(&bar, "focusout", move |e: web_sys::Event| {
        let document = web_sys::window().unwrap().document().unwrap();
        let Some((_, old)) = entry(e.target()).filter(|_| document.has_focus().unwrap_or(true))
        else {
            return;
        };
        let new: web_sys::HtmlInputElement = old.clone_node().unwrap().unchecked_into();
        new.set_value(&old.value());
        if let (Ok(Some(start)), Ok(Some(end))) = (old.selection_start(), old.selection_end()) {
            let _ = new.set_selection_range(start, end);
        }
        old.replace_with_with_node_1(&new).unwrap();
    });
    listen(&bar, "input", move |e: web_sys::Event| {
        if entry(e.target()).is_none_or(|(id, _)| id != "find-text") {
            return;
        }
        UI.with_borrow_mut(Ui::search);
        let start = UI.with_borrow(Ui::selected).start;
        go(start..start, false);
    });
    click("find-selection", || {
        UI.with_borrow_mut(|ui| {
            let (start, end) = assistance::selection();
            let match_only = ui.find.has(&ui.selected());
            let on = ui.find.scope.is_none() && start < end && !match_only;
            let missing = ui.find.scope.is_none() && !on;
            ui.find.scope = on.then_some((start as usize, end as usize));
            ui.find.renew();
            if missing {
                ui.find.note = "Select text first".into();
            }
            ui.draw_matches();
        });
    });
    for id in SWITCHES {
        click(id, move || {
            let on = (!pressed(id)).to_string();
            el(id).set_attribute("aria-pressed", &on).unwrap();
            UI.with_borrow_mut(Ui::search);
        });
    }
    click(
        "find-toggle",
        || if is_open() { close() } else { open(false) },
    );
    click("replace-toggle", || {
        let show = el("replace-row").hidden();
        show_replace(show);
        focus(if show { "replace-text" } else { "find-text" });
    });
    click("find-previous", || next(true));
    click("find-next", || next(false));
    click("replace", replace);
    click("replace-all", replace_every);
    click("find-close", close);
}
