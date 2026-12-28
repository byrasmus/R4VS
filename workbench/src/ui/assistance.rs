use super::viewport::{Chunks, Viewport, Wrap};
use super::*;
use crate::source::{Card, Function};

#[derive(Default)]
pub(super) struct Hints {
    pub(super) card: Option<Card>,
    rename_target: Option<usize>,
    extract_target: Option<(usize, usize, bool)>,
    pub(super) selection_stack: Vec<(u32, u32)>,
    selected: Option<usize>,
    cursor: Option<(u32, u32)>,
    pub(super) hover: Option<usize>,
    composing: bool,
    // The native caret has one shape. Every other one is drawn with the selection.
    pub(super) drawn: bool,
    // A command is typing text that can span lines.
    pub(super) typing: bool,
    // Whether this browser breaks lines where Rust does, once that is known.
    pub(super) agrees: Option<bool>,
    pub(super) chunks: Chunks,
    pub(super) gaps: super::super::Gaps,
    // How far the native text lies from its own place, and the sizes the field was given.
    pub(super) shift: i32,
    pub(super) size: (i32, i32),
    pub(super) wrap: Wrap,
    pub(super) numbers: super::super::Numbers,
    // The row whose number the others count from.
    pub(super) numbered: usize,
    // Where the caret was, to leave a fold in the direction it moves.
    pub(super) head: Option<u32>,
    // The keyboard, not the mouse, was used last. Its selection changes scroll to the caret.
    pub(super) keyed: bool,
    // The last key moves along the line, not between lines.
    along: bool,
    // The column that repeated page keys aim for, past shorter lines.
    pub(super) goal: Option<u32>,
    pub(super) trail: super::super::Trail,
    pub(super) viewport: Viewport,
    pending: Option<(String, String)>,
}

impl Ui {
    fn draw_trail(&self) {
        disabled("source-back", self.hints.trail.back.is_empty());
        disabled("source-forward", self.hints.trail.forward.is_empty());
    }
}

impl Hints {
    pub(super) fn along(&self) -> bool {
        self.along
    }

    pub(super) fn dismiss(&mut self) {
        self.card = None;
        self.rename_target = None;
        self.extract_target = None;
        self.selected = None;
        self.hover = None;
        el("hints").set_hidden(true);
        el("script")
            .remove_attribute("aria-activedescendant")
            .unwrap();
    }
}

// The end of the selection that the keyboard moves.
pub(super) fn head() -> u32 {
    let script = area("script");
    let offset = match script.selection_direction() {
        Ok(Some(direction)) if direction == "backward" => script.selection_start(),
        _ => script.selection_end(),
    };
    offset.ok().flatten().unwrap_or_default()
}

pub(super) fn line_height() -> i32 {
    web_sys::window()
        .unwrap()
        .get_computed_style(&el("script"))
        .ok()
        .flatten()
        .and_then(|css| css.get_property_value("line-height").ok())
        .and_then(|s| s.trim_end_matches("px").parse::<f64>().ok())
        .filter(|n| n.is_finite())
        .map(|n| n.round() as i32)
        .unwrap_or(1)
        .max(1)
}

pub(super) fn selection() -> (u32, u32) {
    let script = area("script");
    (
        script.selection_start().ok().flatten().unwrap_or_default(),
        script.selection_end().ok().flatten().unwrap_or_default(),
    )
}

/// Selects from one offset to another, where the caret stays.
pub(super) fn select_from(anchor: u32, head: u32) {
    let direction = if head < anchor { "backward" } else { "forward" };
    area("script")
        .set_selection_range_with_direction(anchor.min(head), anchor.max(head), direction)
        .unwrap();
}

impl Ui {
    pub(super) fn reset_reference(&mut self, snapshot: u32) {
        self.snapshot = snapshot;
        self.hints.pending = None;
        if !self.source.libraries.is_empty() {
            self.source.libraries.clear();
            self.hints.dismiss();
            self.draw_source();
        }
    }

    pub(super) fn refresh_card(&mut self) {
        if self.hints.selected.is_some()
            || !self
                .hints
                .card
                .as_ref()
                .is_some_and(|c| c.request.is_some() || c.retry.is_some())
        {
            return;
        }
        if let Some(byte) = self.hints.hover {
            self.show_card(byte, true);
        } else if let Some((start, end)) = self.hints.cursor
            && start == end
        {
            self.show_card(self.source.byte(start), false);
        }
    }

    pub(super) fn receive_reference(
        &mut self,
        package: String,
        topic: String,
        result: Result<crate::source::reference::Page, String>,
    ) {
        if !self
            .hints
            .pending
            .as_ref()
            .is_some_and(|(p, t)| *p == package && *t == topic)
        {
            return;
        }
        self.hints.pending = None;
        self.source.install_page(package, &topic, result);
        self.draw_source();
        self.refresh_card();
        self.feedback(false, selection());
    }

    pub(super) fn live_functions(&mut self) {
        self.source.live = self
            .objects
            .iter()
            .filter(|b| !self.partial && b.kind == "closure" && b.code.is_none())
            .filter_map(|b| {
                let args = b.preview.as_ref()?.strip_prefix('(')?.strip_suffix(')')?;
                if args.contains('`') {
                    return None;
                }
                Some(Function {
                    name: b.name.clone(),
                    origin: "Environment".into(),
                    summary: "Function in the current R session".into(),
                    args: args
                        .split(", ")
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .collect(),
                    example: String::new(),
                    ..Function::default()
                })
            })
            .collect();
        self.hints.dismiss();
        self.draw_source();
        self.feedback(false, selection());
    }

    fn suggestion(&self, byte: usize, hover: bool) -> Option<Card> {
        self.source.inspect_with(byte, hover, |prefix, card| {
            if self.partial || !self.ready {
                return;
            }
            // Snapshot rows are already ordered by name. Borrow just the matching
            // range without inspecting values, forcing promises or querying R.
            let first = self.objects.partition_point(|b| b.name.as_str() < prefix);
            for b in self.objects[first..]
                .iter()
                .take_while(|b| b.name.starts_with(prefix))
            {
                if matches!(
                    b.kind.as_str(),
                    "closure" | "active binding" | "promise" | "unavailable"
                ) || b.code.is_some()
                {
                    continue;
                }
                if card.choices.is_empty() {
                    *card = Card {
                        title: format!("{} · Environment", b.name),
                        detail: b.kind.clone(),
                        environment: true,
                        replace: card.replace.clone(),
                        ..Card::default()
                    };
                }
                card.choices
                    .push((b.name.clone(), format!("Environment · {}", b.kind)));
            }
        })
    }

    // Only the acknowledged document can supply host diagnostics or a tool target.
    pub(super) fn feedback(&self, changed: bool, (start, end): (u32, u32)) {
        if self.pending || !el("conflict").hidden() || self.hints.composing {
            return;
        }
        let caret = (start == end).then_some(start as usize);
        let card = caret.and_then(|_| self.suggestion(self.source.byte(start), false));
        send(Action::Feedback {
            version: self.version,
            snapshot: self.snapshot,
            caret,
            evidence: card.as_ref().map(Card::evidence),
            fix: card.as_ref().and_then(|c| c.fix_offset),
            environment: card.is_some_and(|c| c.environment),
            errors: changed.then(|| {
                self.source
                    .issues
                    .iter()
                    .map(|e| e.diagnostic(&self.source.text))
                    .collect()
            }),
        });
    }

    // Positions `#hints` anchored to `byte` using CSSOM only (no inline style attributes).
    // Returns false when `byte` lies outside the visible viewport.
    fn place_hints(&self, byte: usize) -> bool {
        let view = self.hints.viewport;
        let h = view.line.max(1);
        let row = self.source.row(byte);
        let within = self.wrapped_at(byte);
        let lines = within.map_or(0, |(lines, _)| lines);
        let top = 6 + self.hints.gaps.top(row, h) + lines * h - view.top;
        if view.height > 0 && (top + h < 0 || top > view.height) {
            return false;
        }
        let panel = el("hints");
        let x = view.origin - view.left + within.map_or(0, |(_, left)| left);
        let below = view.height - top - h;
        let above = top;
        let css = panel.style();
        css.set_property(
            "max-height",
            &format!("{}px", (above.max(below) - 6).max(120)),
        )
        .unwrap();
        let (edge, other, y) = if below >= above || view.height == 0 {
            ("top", "bottom", top + h + 3)
        } else {
            ("bottom", "top", view.height - top + 3)
        };
        css.remove_property(other).unwrap();
        css.set_property(edge, &format!("{y}px")).unwrap();
        let prefix = self.source.text[..byte]
            .rsplit('\n')
            .next()
            .unwrap_or_default();
        let measure = el("measure");
        measure.set_text_content(within.is_none().then_some(prefix));
        measure
            .style()
            .set_property("left", &format!("{x}px"))
            .unwrap();
        true
    }

    pub(super) fn show_card(&mut self, byte: usize, hover: bool) {
        self.hints.dismiss();
        if self.hints.composing || !el("conflict").hidden() {
            return;
        }
        let Some(mut card) = self.suggestion(byte, hover) else {
            return;
        };
        if card.request.is_none()
            && card.retry.is_none()
            && !card.warning
            && !card.environment
            && card.definition.is_none()
            && card
                .topic
                .as_deref()
                .is_none_or(|t| !self.source.text[..byte].ends_with(t))
        {
            card.request = self.source.next_library().and_then(|c| c.request);
        }
        if let Some((package, topic)) = &card.request {
            if self.ready && self.hints.pending.is_none() {
                send(Action::Reference {
                    session: &self.session,
                    snapshot: self.snapshot,
                    package,
                    topic,
                });
                self.hints.pending = Some((package.clone(), topic.clone()));
            }
            if card.detail.is_empty() {
                card.detail = if self.ready {
                    format!("Reading {package} documentation…")
                } else {
                    "Package reference available when R is ready.".into()
                };
            }
        }
        if !self.place_hints(byte) {
            // An input can scroll the caret into view after the input event.
            self.hints.card = Some(card);
            return;
        }
        let panel = el("hints");
        let mut html = String::from("<div><div class='hint-head'>");
        let style = if card.warning { "warning" } else { "" };
        write!(
            html,
            "<strong class='{style}'>{}</strong>",
            escape(&card.title)
        )
        .unwrap();
        if let Some(version) = &card.reference {
            write!(html, "<span class='subtle'>{}</span>", escape(version)).unwrap();
        }
        if let Some((row, _)) = &card.definition {
            write!(
                html,
                "<button data-source-line='{row}'>Definition · {}</button>",
                row + 1
            )
            .unwrap();
            if !self.source.literate() {
                html.push_str("<button id='find-calls'>Find calls</button>");
            }
        } else if card.retry.is_some() {
            html.push_str("<button id='retry-reference'>Retry</button>");
        } else if card.topic.is_some() {
            html.push_str("<button id='open-topic'>Open Help ↗</button>");
        }
        html.push_str("</div>");
        if !card.choices.is_empty() {
            html.push_str("<div class='choices' id='choices'>");
            html.push_str(&choices(&card, 0));
            html.push_str("</div>");
        }
        html.push_str("<div class='summary'>");
        if !card.signature.is_empty() {
            let long = card
                .signature
                .iter()
                .map(|arg| arg.len() + 2)
                .sum::<usize>()
                > 54;
            if long {
                html.push_str("<details><summary>");
                let arg = card.signature.iter().find(|arg| card.is_active(arg));
                if let Some(arg) = arg {
                    write!(html, "<code><mark>{}</mark></code>", escape(arg)).unwrap();
                }
                html.push_str("<span>Full signature</span></summary>");
            }
            html.push_str("<code class='signature'>(");
            for (i, arg) in card.signature.iter().enumerate() {
                if i > 0 {
                    html.push_str(", ");
                }
                if card.is_active(arg) {
                    write!(html, "<b>{}</b>", escape(arg)).unwrap();
                } else {
                    html.push_str(&escape(arg));
                }
            }
            html.push_str(")</code>");
            if long {
                html.push_str("</details>");
            }
        }
        write!(
            html,
            "<div id='hint-description' role='status'>{}</div>",
            escape(&card.detail)
        )
        .unwrap();
        if !card.example.is_empty() {
            write!(
                html,
                "<div class='example'><span>Example</span><code>{}</code></div>",
                escape(&card.example)
            )
            .unwrap();
        }
        html.push_str("</div></div>");
        panel.set_inner_html(&html);
        panel.set_hidden(false);
        self.hints.hover = hover.then_some(byte);
        self.hints.card = Some(card);
    }
}

// Four scroll heights per page. The keyboard traverses the full list.
const PAGE: usize = 12;

fn choices(card: &Card, start: usize) -> String {
    let mut html = String::new();
    if start > 0 {
        write!(
            html,
            "<button data-page='{}'>Previous suggestions</button>",
            start - PAGE
        )
        .unwrap();
    }
    for (i, (value, label)) in card.choices.iter().enumerate().skip(start).take(PAGE) {
        write!(
            html,
            "<button id='choice-{i}' data-choice='{i}'><code>{}</code><span>{}</span></button>",
            escape(value),
            escape(label)
        )
        .unwrap();
    }
    if start + PAGE < card.choices.len() {
        write!(
            html,
            "<button data-page='{}'>More suggestions · {} total</button>",
            start + PAGE,
            card.choices.len()
        )
        .unwrap();
    }
    html
}

pub(super) fn jump(row: usize, column: u32) {
    let from = head();
    let to = UI.with_borrow(|ui| ui.source.line_offset(row)?.checked_add(column));
    if let Some(to) = to {
        go(to);
        UI.with_borrow_mut(|ui| {
            if to != from {
                ui.hints.trail.leave(from as usize);
            }
            ui.draw_trail();
        });
    }
}

/// Goes to the caret's place before the last jump, or forward again.
pub(super) fn travel(back: bool) {
    let here = head() as usize;
    if let Some(at) = UI.with_borrow_mut(|ui| ui.hints.trail.step(back, here)) {
        go(at as u32);
    }
    UI.with_borrow(Ui::draw_trail);
}

fn go(at: u32) {
    let row = UI.with_borrow_mut(|ui| {
        ui.hints.dismiss();
        let row = ui.source.row(ui.source.byte(at));
        ui.show_row(row);
        ui.align(row);
        row
    });
    focus("script");
    area("script").set_selection_range(at, at).unwrap();
    let sheet = el("source-sheet");
    let top = UI.with_borrow(|ui| ui.hints.gaps.top(row, line_height()));
    sheet.set_scroll_top(top - sheet.client_height() / 3);
}

pub(super) fn go_to_definition() {
    let (result, fallback_symbol) = UI.with_borrow(|ui| {
        let byte = ui.source.byte(head());
        (
            ui.source.plan_go_to_definition(byte),
            ui.source.symbol_name_at(byte),
        )
    });
    match result {
        Ok(crate::source::DefinitionTarget::Local { row, column, .. }) => {
            set_source_status("");
            jump(row, column);
        }
        Ok(crate::source::DefinitionTarget::External { name, origin, .. }) => {
            set_source_status(&format!(
                "'{name}' is defined in {origin} (press F1 for Help)."
            ));
        }
        Err(error) => {
            if let Some(symbol) = fallback_symbol {
                set_source_status("");
                send(Action::ProjectNav {
                    action: "goToDefinition",
                    symbol: Some(&symbol),
                });
            } else {
                set_source_status(&error);
            }
        }
    }
}

pub(super) fn jump_to_matching() {
    let target = UI.with_borrow(|ui| {
        let byte = ui.source.byte(head());
        ui.source
            .matching_bracket(byte)
            .map(|dest| ui.source.offset(dest) as u32)
    });
    if let Some(offset) = target {
        set_source_status("");
        go(offset);
    } else {
        set_source_status("Place the cursor next to a bracket to jump to its match.");
    }
}

pub(super) fn expand_selection_cmd() {
    let (start, end) = selection();
    let next = UI.with_borrow_mut(|ui| {
        let (from, to) = (ui.source.byte(start), ui.source.byte(end));
        let range = ui.source.expand_selection(from, to)?;
        let next_start = ui.source.offset(range.start) as u32;
        let next_end = ui.source.offset(range.end) as u32;
        if ui.hints.selection_stack.last() != Some(&(start, end)) {
            ui.hints.selection_stack.push((start, end));
        }
        Some((next_start, next_end))
    });
    if let Some((a, b)) = next {
        focus("script");
        area("script").set_selection_range(a, b).unwrap();
    }
}

pub(super) fn shrink_selection_cmd() {
    let prev = UI.with_borrow_mut(|ui| ui.hints.selection_stack.pop());
    if let Some((a, b)) = prev {
        focus("script");
        area("script").set_selection_range(a, b).unwrap();
    }
}

pub(super) fn open_rename() {
    let opened = UI.with_borrow_mut(|ui| {
        if !el("conflict").hidden() {
            set_source_status("Resolve the Source conflict first.");
            return false;
        }
        let byte = ui.source.byte(head());
        let plan = match ui.source.plan_rename_in_scope(byte, None) {
            Ok(plan) => plan,
            Err(error) => {
                set_source_status(error);
                return false;
            }
        };
        set_source_status("");
        ui.show_byte(byte);
        ui.source_viewport();
        ui.hints.dismiss();
        ui.hints.rename_target = Some(byte);
        let label = match plan.kind {
            crate::source::RenameKind::Function => {
                let calls = plan.sites.len().saturating_sub(1);
                format!(
                    "{} · {calls} direct {}",
                    escape(&plan.name),
                    if calls == 1 { "call" } else { "calls" }
                )
            }
            crate::source::RenameKind::Local => {
                let n = plan.sites.len();
                format!(
                    "{} · {n} {} in scope",
                    escape(&plan.name),
                    if n == 1 { "occurrence" } else { "occurrences" }
                )
            }
        };
        let mut html = format!("<div><div class='hint-head'><strong>{label}</strong></div><div class='choices'>");
        for (index, r) in plan.sites.into_iter().enumerate() {
            let line = ui.source.row(r.start);
            let column =
                ui.source.offset(r.start) - ui.source.line_offset(line).unwrap_or_default() as usize;
            let kind = match (plan.kind, index) {
                (crate::source::RenameKind::Function, 0) => "Definition",
                (crate::source::RenameKind::Function, _) => "Call",
                (crate::source::RenameKind::Local, _) => "Occurrence",
            };
            write!(
                html,
                "<button data-source-line='{line}' data-column='{column}'>{kind} · line {}, column {}</button>",
                line + 1,
                column + 1
            )
            .unwrap();
        }
        write!(
            html,
            "</div><div class='summary'>Only the listed names will change. Check dynamic uses separately.\
             <div class='hint-head'><input id='new-name' value='{0}' placeholder='New name' aria-label='New name' />\
             <button id='rename-calls'>Rename</button></div><div role='status' id='rename-error'></div></div></div>",
            escape(&plan.name)
        )
        .unwrap();
        ui.place_hints(byte);
        let panel = el("hints");
        panel.set_inner_html(&html);
        panel.set_hidden(false);
        true
    });
    if opened {
        let input = field("new-name");
        let _ = input.focus();
        input.select();
    }
}

fn find_calls() {
    UI.with_borrow_mut(|ui| {
        let Some(card) = ui.hints.card.as_mut() else { return };
        let Some((row, name)) = &card.definition else { return };
        let Ok(sites) = ui.source.direct_calls(*row, name, None) else { return };
        card.choices.clear();
        ui.hints.selected = None;
        el("script").remove_attribute("aria-activedescendant").unwrap();
        let mut html = format!(
            "<div><div class='hint-head'><strong>{} · {} direct calls</strong></div><div class='choices'>",
            escape(name), sites.len() - 1
        );
        for (index, r) in sites.into_iter().enumerate() {
            let line = ui.source.row(r.start);
            let column = ui.source.offset(r.start) - ui.source.line_offset(line).unwrap_or_default() as usize;
            let kind = if index == 0 { "Definition" } else { "Call" };
            write!(html, "<button data-source-line='{line}' data-column='{column}'>{kind} · line {}, column {}</button>",
                line + 1, column + 1).unwrap();
        }
        html.push_str(concat!(
            "</div><div class='summary'>Only the listed names will change. Check dynamic uses separately.",
            "<div class='hint-head'><input id='new-name' placeholder='New function name' aria-label='New function name' />",
            "<button id='rename-calls'>Rename</button></div><div role='status' id='rename-error'></div></div></div>"
        ));
        el("hints").set_inner_html(&html);
    });
    let input = field("new-name");
    let _ = input.focus();
}

pub(super) fn rename_calls() {
    let new = field("new-name").value();
    let edit = UI.with_borrow(|ui| {
        if ui.pending || !el("conflict").hidden() {
            el("rename-error").set_inner_text("Wait for Source to synchronize.");
            return None;
        }
        let sites = if let Some(byte) = ui.hints.rename_target {
            match ui.source.plan_rename_in_scope(byte, Some(&new)) {
                Ok(plan) => plan.sites,
                Err(error) => {
                    el("rename-error").set_inner_text(error);
                    return None;
                }
            }
        } else {
            let (row, name) = ui.hints.card.as_ref().and_then(|c| c.definition.as_ref())?;
            match ui.source.direct_calls(*row, name, Some(&new)) {
                Ok(sites) => sites,
                Err(error) => {
                    el("rename-error").set_inner_text(error);
                    return None;
                }
            }
        };
        let (from, to, text) = ui.source.apply_rename(&sites, &new)?;
        Some((
            ui.source.offset(from) as u32,
            ui.source.offset(to) as u32,
            text,
        ))
    });
    if let Some((from, to, text)) = edit {
        UI.with_borrow_mut(|ui| ui.hints.dismiss());
        let script = area("script");
        focus("script");
        script.set_selection_range(from, to).unwrap();
        type_text(&script, &text, "rename in scope");
        // `type_text` triggers the input listener which may re-open a signature card at the caret.
        UI.with_borrow_mut(|ui| ui.hints.dismiss());
    }
}

pub(super) fn open_extract(is_function: bool) {
    let (start, end) = selection();
    let opened = UI.with_borrow_mut(|ui| {
        if !el("conflict").hidden() {
            set_source_status("Resolve the Source conflict first.");
            return false;
        }
        let (from, to) = (ui.source.byte(start), ui.source.byte(end));
        let heading = if is_function {
            match ui.source.infer_extract_params(from, to) {
                Ok(params) if params.is_empty() => "Extract function (no parameters)".to_owned(),
                Ok(params) => format!("Extract function ({})", escape(&params.join(", "))),
                Err(error) => {
                    set_source_status(error);
                    return false;
                }
            }
        } else {
            if let Err(error) = ui.source.checked_selection(from, to) {
                set_source_status(error);
                return false;
            }
            "Extract local variable".to_owned()
        };
        set_source_status("");
        ui.show_byte(from);
        ui.source_viewport();
        ui.hints.dismiss();
        ui.hints.extract_target = Some((from, to, is_function));
        let (default_name, aria) = if is_function {
            ("extracted_fn", "New function name")
        } else {
            ("value", "New variable name")
        };
        let html = format!(
            "<div><div class='hint-head'><strong>{heading}</strong></div>\
             <div class='summary'><div class='hint-head'>\
             <input id='extract-name' value='{default_name}' placeholder='{aria}' aria-label='{aria}' />\
             <button id='extract-apply'>Extract</button></div>\
             <div role='status' id='extract-error'></div></div></div>"
        );
        ui.place_hints(from);
        let panel = el("hints");
        panel.set_inner_html(&html);
        panel.set_hidden(false);
        true
    });
    if opened {
        let input = field("extract-name");
        let _ = input.focus();
        input.select();
    }
}

pub(super) fn apply_extract() {
    let name = field("extract-name").value();
    let plan = UI.with_borrow(|ui| {
        if ui.pending || !el("conflict").hidden() {
            el("extract-error").set_inner_text("Wait for Source to synchronize.");
            return None;
        }
        let (from, to, is_function) = ui.hints.extract_target?;
        let res = if is_function {
            ui.source.plan_extract_function(from, to, &name)
        } else {
            ui.source.plan_extract_variable(from, to, &name)
        };
        match res {
            Ok(plan) => Some((plan, is_function)),
            Err(error) => {
                el("extract-error").set_inner_text(error);
                None
            }
        }
    });
    if let Some((plan, is_function)) = plan {
        UI.with_borrow_mut(|ui| ui.hints.dismiss());
        apply_text_plan(
            plan,
            if is_function {
                "extract this function"
            } else {
                "extract this variable"
            },
        );
        UI.with_borrow_mut(|ui| ui.hints.dismiss());
    }
}

fn accept(index: usize) {
    let edit = UI.with_borrow_mut(|ui| {
        let card = ui.hints.card.as_ref()?;
        let (insert, _) = card.choices.get(index)?;
        let range = card.replace.clone();
        let edit = (
            ui.source.offset(range.start) as u32,
            ui.source.offset(range.end) as u32,
            insert.clone(),
        );
        ui.hints.dismiss();
        Some(edit)
    });
    let Some((from, to, text)) = edit else { return };
    let script = area("script");
    focus("script");
    script.set_selection_range(from, to).unwrap();
    if text.is_empty() {
        let doc: web_sys::HtmlDocument = script.owner_document().unwrap().unchecked_into();
        if !doc.exec_command("delete").unwrap_or(false) {
            append("error", "Could not remove the delimiter.", &[]);
        }
    } else {
        type_text(&script, &text, "apply this suggestion");
    }
}

pub(super) fn key(key: &str, profile: bool) -> bool {
    if el("hints").hidden() {
        return false;
    }
    if key == "Escape" {
        UI.with_borrow_mut(|ui| ui.hints.dismiss());
        focus("script");
        return true;
    }
    if !profile {
        return false;
    }
    let selected = UI.with_borrow(|ui| ui.hints.selected);
    if let Some(i) = selected
        && matches!(key, "Enter" | "Tab")
    {
        accept(i);
        return true;
    }
    if !matches!(key, "ArrowUp" | "ArrowDown") {
        return false;
    }
    UI.with_borrow_mut(|ui| {
        let Some(card) = &ui.hints.card else {
            return false;
        };
        let n = card.choices.len();
        if n == 0 || ui.hints.hover.is_some() {
            return false;
        }
        if let Some(i) = selected {
            el(&format!("choice-{i}"))
                .remove_attribute("aria-current")
                .unwrap();
        }
        let i = if key == "ArrowDown" {
            selected.map_or(0, |i| (i + 1) % n)
        } else {
            (selected.unwrap_or(0) + n - 1) % n
        };
        ui.hints.selected = Some(i);
        let id = format!("choice-{i}");
        if el("choices")
            .query_selector(&format!("#{id}"))
            .unwrap()
            .is_none()
        {
            el("choices").set_inner_html(&choices(card, i / PAGE * PAGE));
        }
        let choice = el(&id);
        choice.set_attribute("aria-current", "true").unwrap();
        el("script")
            .set_attribute("aria-activedescendant", &id)
            .unwrap();
        choice.scroll_into_view_with_bool(false);
        true
    })
}

pub(super) fn mount() {
    click("source-back", || travel(true));
    click("source-forward", || travel(false));
    let script = el("script");
    let editor = el("editor");
    for name in ["pointerdown", "pointermove"] {
        listen(&editor, name, move |event: MouseEvent| {
            UI.with_borrow_mut(|ui| {
                // The browser finds the place of a click before the event, so the field must
                // have its width when the pointer comes. The splitter's own drag passes too.
                if !super::resizing() {
                    ui.settle();
                }
                if name == "pointerdown" {
                    ui.hints.keyed = false;
                    ui.hints.goal = None;
                }
                ui.align_pointer(&event);
            });
        });
    }
    listen(&script, "keydown", |event: KeyboardEvent| {
        // A key can also run a command that needs the workbench state.
        let _ = UI.try_with(|ui| {
            if let Ok(mut ui) = ui.try_borrow_mut() {
                ui.settle();
                ui.hints.keyed = true;
                let caret = head();
                if !ui.hints.gaps.is_empty() {
                    let row = ui.source.row(ui.source.byte(caret));
                    ui.align(row);
                }
                let key = event.key();
                // Selection events can arrive together, so the key press tells where it began.
                ui.hints.head = Some(caret);
                ui.hints.along = matches!(key.as_str(), "ArrowLeft" | "ArrowRight");
                let page = matches!(key.as_str(), "PageUp" | "PageDown");
                if !page && key != "Shift" {
                    ui.hints.goal = None;
                }
                if page
                    && !(event.ctrl_key() || event.alt_key() || event.meta_key())
                    && !event.default_prevented()
                {
                    event.prevent_default();
                    ui.turn_page(key == "PageDown", event.shift_key());
                }
            }
        });
    });
    listen(&script, "selectionchange", |_: web_sys::Event| {
        UI.with_borrow_mut(|ui| {
            // Each native offset read can scan the textarea. A fold can move the selection.
            let mut caret = head();
            let from = ui.hints.head.replace(caret);
            if !ui.hints.gaps.hidden.is_empty() {
                ui.leave_fold(Some(from.unwrap_or_default()));
                caret = head();
            }
            let (start, end) = selection();
            if ui.hints.keyed {
                ui.follow_caret(caret);
            }
            let row = ui.source.row(ui.source.byte(caret));
            let moved = std::mem::replace(&mut ui.hints.numbered, row) != row;
            if moved && ui.hints.numbers != super::super::Numbers::On {
                ui.draw_source();
            } else {
                ui.draw_matches();
                ui.draw_selection();
            }
            ui.draw_place();
            ui.publish_selection((start, end));
            if ui.hints.cursor == Some((start, end)) {
                return;
            }
            ui.hints.cursor = Some((start, end));
            ui.hints.dismiss();
            if start == end && el("script").matches(":focus").unwrap_or(false) {
                ui.show_card(ui.source.byte(start), false);
            }
            ui.feedback(false, (start, end));
        });
    });
    listen(&script, "input", |event: web_sys::InputEvent| {
        UI.with_borrow_mut(|ui| {
            ui.hints.composing = event.is_composing();
            el("editor")
                .class_list()
                .toggle_with_force("composing", ui.hints.composing)
                .unwrap();
            let cursor = selection();
            let script = area("script");
            // Chromium reports each inserted line separately after applying the entire
            // command. Only single-line commands can use the native delta.
            let delta = if event.is_trusted()
                && !ui.hints.typing
                && !event.is_composing()
                && cursor.0 == cursor.1
            {
                match event.input_type().as_str() {
                    "insertText" => event.data().filter(|s| !s.is_empty()),
                    "insertLineBreak" => Some("\n".into()),
                    "deleteContentBackward" | "deleteContentForward" => Some(String::new()),
                    _ => None,
                }
            } else {
                None
            };
            let rows = ui.source.rows();
            // Undo, paste, composition and synthetic edits can replace arbitrary ranges.
            let edit = delta
                .and_then(|s| ui.source.input(cursor.0, script.text_length(), &s))
                .or_else(|| ui.source.update(script.value()));
            if let Some(edit) = edit {
                ui.hints.selection_stack.clear();
                ui.dirty = Some(ui.dirty.map_or(edit, |prior| prior.then(edit)));
                ui.move_rows(edit);
                ui.widen();
                // Typing at a fold's edge can reach into it.
                if !ui.hints.gaps.is_empty() {
                    ui.show_row(ui.source.row(ui.source.byte(head())));
                }
                // The sheet grows with the lines, after the browser tried to reach the caret.
                if !ui.hints.gaps.is_empty() || ui.hints.wrap.on || ui.source.rows() != rows {
                    ui.fit();
                    ui.follow_caret(head());
                }
            }
            ui.draw_source();
            ui.draw_outline();
            ui.hints.cursor = Some(cursor);
            ui.show_card(ui.source.byte(cursor.0), false);
            ui.sync_edit();
        })
    });
    listen(&script, "compositionend", |_: web_sys::Event| {
        UI.with_borrow_mut(|ui| {
            ui.hints.composing = false;
            el("editor").class_list().remove_1("composing").unwrap();
            let cursor = selection();
            ui.show_card(ui.source.byte(cursor.0), false);
            ui.feedback(true, cursor);
        })
    });
    listen(&el("source-sheet"), "scroll", |_: web_sys::Event| {
        UI.with_borrow_mut(Ui::reposition_source);
    });
    listen(&script, "mousemove", |event: MouseEvent| {
        if event.buttons() != 0 {
            return;
        }
        let paint = el("paint");
        let sheet = el("source-sheet");
        sheet
            .style()
            .set_property("pointer-events", "none")
            .unwrap();
        paint
            .style()
            .set_property("pointer-events", "auto")
            .unwrap();
        let target = paint
            .owner_document()
            .unwrap()
            .element_from_point(event.client_x() as f32, event.client_y() as f32);
        paint.style().remove_property("pointer-events").unwrap();
        sheet.style().remove_property("pointer-events").unwrap();
        let byte = target
            .and_then(|e| e.get_attribute("data-byte"))
            .and_then(|s| s.parse().ok());
        UI.with_borrow_mut(|ui| {
            if byte == ui.hints.hover {
                return;
            }
            if let Some(b) = byte {
                ui.show_card(b, true);
            } else if ui.hints.hover.is_some() {
                let panel = el("hints").get_bounding_client_rect();
                let y = event.client_y() as f64;
                let gap = (line_height() + 6) as f64;
                if y < panel.top() - gap || y > panel.bottom() + gap {
                    ui.hints.dismiss();
                }
            }
        });
    });
    listen(&el("hints"), "mousedown", |e: MouseEvent| {
        let target = e.target().unwrap().unchecked_into::<HtmlElement>();
        if target.closest("button,summary").ok().flatten().is_some() {
            e.prevent_default();
        }
    });
    listen(&el("hints"), "click", |e: MouseEvent| {
        let id = e.target().unwrap().unchecked_into::<HtmlElement>().id();
        if id == "find-calls" {
            return find_calls();
        }
        if id == "rename-calls" {
            return rename_calls();
        }
        if id == "extract-apply" {
            return apply_extract();
        }
        if let Some(row) = row_index(&e, "data-source-line") {
            jump(row, row_index(&e, "data-column").unwrap_or_default() as u32);
        } else if let Some(i) = row_index(&e, "data-choice") {
            accept(i);
        } else if let Some(start) = row_index(&e, "data-page") {
            UI.with_borrow_mut(|ui| {
                if let Some(card) = &ui.hints.card {
                    ui.hints.selected = None;
                    el("script")
                        .remove_attribute("aria-activedescendant")
                        .unwrap();
                    el("choices").set_inner_html(&choices(card, start));
                    el("choices").set_scroll_top(0);
                }
            });
        } else if id == "retry-reference" {
            UI.with_borrow_mut(|ui| {
                if let Some(package) = ui.hints.card.as_ref().and_then(|c| c.retry.as_ref()) {
                    ui.source.libraries.retain(|l| l.name != *package);
                    ui.refresh_card();
                }
            });
        } else if id == "open-topic" {
            let topic = UI.with_borrow_mut(|ui| {
                let topic = ui.hints.card.as_mut()?.topic.take();
                ui.hints.dismiss();
                topic
            });
            if let Some(topic) = topic {
                ask_help(&topic);
            }
        }
    });
    listen(&el("gutter"), "click", |event: MouseEvent| {
        let line = UI.with_borrow(|ui| {
            let sheet = el("source-sheet");
            let y = event.client_y() - sheet.get_bounding_client_rect().top() as i32 - 6;
            let row = ui.hints.gaps.row_at(y + sheet.scroll_top(), line_height());
            (row < ui.source.rows()).then_some(row + 1)
        });
        if let Some(line) = line {
            toggle_breakpoint_line(line);
        }
    });
    listen(&el("desk"), "mousedown", |e: MouseEvent| {
        let target = e.target().unwrap().unchecked_into::<HtmlElement>();
        if target.closest("#hints").ok().flatten().is_none() {
            UI.with_borrow_mut(|ui| ui.hints.dismiss());
        }
    });
}
