//! RStudio's chunk options behind the gear on each chunk. The panel only edits the header
//! and the leading #| lines, as one step in the editor's undo history.
use super::*;
use crate::options::{self, Output};

/// The options being edited, and the text they replace if the chunk still has it.
pub(super) struct Draft {
    start: usize,
    original: String,
    text: String,
    error: Option<&'static str>,
}

const SWITCHES: [(&str, &str); 3] = [
    ("chunk-warning", "warning"),
    ("chunk-message", "message"),
    ("chunk-paged", "paged.print"),
];
const SIZES: [(&str, &str); 2] = [("chunk-width", "fig.width"), ("chunk-height", "fig.height")];

fn choice(id: &str) -> web_sys::HtmlSelectElement {
    el(id).unchecked_into()
}

pub(super) fn open(row: usize) {
    // Options written to a chunk above move this one.
    let place = || {
        UI.with_borrow(|ui| {
            let above = ui.options.as_ref().map(|draft| ui.source.row(draft.start));
            (above.is_some_and(|above| above < row), ui.source.rows())
        })
    };
    let (below, before) = place();
    close(true);
    let row = if below { row + place().1 - before } else { row };
    let Some((start, original)) = UI.with_borrow(|ui| {
        let (start, chunk) = ui.source.chunk_at(row)?;
        Some((start, chunk[..options::head(chunk)].to_owned()))
    }) else {
        return;
    };
    let value = |name| options::get(&original, name).unwrap_or_default();
    field("chunk-name").set_value(value("label"));
    let output = options::output(&original);
    let shown = Output::ALL.iter().find(|(_, choice)| *choice == output);
    choice("chunk-output").set_value(shown.unwrap().0);
    for (id, name) in SWITCHES {
        choice(id).set_value(match options::flag(&original, name) {
            Some(true) => "TRUE",
            Some(false) => "FALSE",
            None => "",
        });
    }
    for (id, name) in SIZES {
        field(id).set_value(value(name));
    }
    UI.with_borrow_mut(|ui| {
        ui.options = Some(Draft {
            start,
            text: original.clone(),
            original,
            error: None,
        });
        ui.draw_options();
    });
    let panel = el("chunk-options");
    panel.set_hidden(false);
    let pane = el("source").get_bounding_client_rect();
    let gear = el("chunk-gears")
        .query_selector(&format!("[data-row='{row}']"))
        .unwrap();
    let below = gear.map_or(0.0, |gear| {
        gear.get_bounding_client_rect().bottom() - pane.top()
    });
    // A chunk near the lower edge opens its panel as far up as it needs.
    let top = (below + 2.0).min(pane.height() - f64::from(panel.offset_height()) - 8.0);
    panel
        .style()
        .set_property("top", &format!("{}px", top.max(8.0)))
        .unwrap();
    focus("chunk-name");
    field("chunk-name").select();
}

impl Ui {
    // Reads the controls into the draft. Only what differs from the document is written.
    fn draw_options(&mut self) {
        let Some(draft) = &self.options else {
            return;
        };
        let lines = self.quarto;
        let original = &draft.original;
        let mut text = original.clone();
        let mut error = None;
        let name = field("chunk-name").value();
        let name = name.trim();
        if name != options::get(original, "label").unwrap_or_default() {
            if self.source.has_label(name, draft.start) {
                error = Some("Another chunk has this name.");
            } else if name.is_empty() || options::is_label(name) {
                options::set(
                    &mut text,
                    "label",
                    (!name.is_empty()).then_some(name),
                    lines,
                );
            } else {
                error = Some("Use letters, digits, - and _ in the name.");
            }
        }
        let value = choice("chunk-output").value();
        let (_, output) = Output::ALL
            .into_iter()
            .find(|(key, _)| *key == value)
            .unwrap();
        if output != options::output(original) {
            options::set_output(&mut text, output, lines);
        }
        for (id, name) in SWITCHES {
            let value = choice(id).value();
            let new = (!value.is_empty()).then(|| value == "TRUE");
            if new != options::flag(original, name) {
                options::set(&mut text, name, new.map(|_| value.as_str()), lines);
            }
        }
        for (id, name) in SIZES {
            let raw = field(id).value();
            let raw = raw.trim();
            let current = options::get(original, name).unwrap_or_default();
            if raw == current {
                continue;
            }
            let value = raw.replace(',', ".");
            if value == current {
                continue;
            }
            if !value.is_empty() && !value.parse::<f64>().is_ok_and(|n| n.is_finite() && n > 0.0) {
                error = Some("Give the figure size in inches, such as 5 or 3.5.");
                continue;
            }
            options::set(
                &mut text,
                name,
                (!value.is_empty()).then_some(value.as_str()),
                lines,
            );
        }
        el("chunk-head").set_inner_text(text.trim_end());
        let alert = el("chunk-options-error");
        alert.set_hidden(error.is_none());
        alert.set_text_content(error);
        disabled("chunk-options-apply", error.is_some());
        let draft = self.options.as_mut().unwrap();
        draft.text = text;
        draft.error = error;
    }
}

/// Closes the panel. Like RStudio, only Escape and Cancel drop the changes.
pub(super) fn close(apply: bool) {
    let Some(draft) = UI.with_borrow_mut(|ui| ui.options.take()) else {
        return;
    };
    el("chunk-options").set_hidden(true);
    focus("script");
    let Draft {
        start,
        original,
        text,
        error,
    } = draft;
    if !apply {
        return;
    }
    // A click outside keeps the other choices and tells which one it could not.
    if let Some(error) = error {
        set_source_status(&format!("Not saved: {error}"));
    }
    if text == original {
        return;
    }
    let Some((old, new)) = UI.with_borrow(|ui| ui.source.replaced(start, &original, &text)) else {
        set_source_status("The chunk changed. Open its options again");
        return;
    };
    let new = &text[new];
    let editor = area("script");
    let (a, b) = assistance::selection();
    editor.set_selection_range(old.start, old.end).unwrap();
    if type_text(&editor, new, "change the chunk options") {
        let length = new.encode_utf16().count() as u32;
        let moved = |at: u32| match at {
            at if at >= old.end => at - old.end + old.start + length,
            at => at.min(old.start + length),
        };
        editor.set_selection_range(moved(a), moved(b)).unwrap();
    }
}

pub(super) fn mount() {
    listen(&el("chunk-gears"), "click", |e: MouseEvent| {
        if let Some(row) = row_index(&e, "data-row") {
            open(row);
        }
    });
    for name in ["input", "change"] {
        listen(&el("chunk-options"), name, |_: web_sys::Event| {
            UI.with_borrow_mut(Ui::draw_options);
        });
    }
    click("chunk-options-cancel", || close(false));
    click("chunk-options-apply", || close(true));
}
