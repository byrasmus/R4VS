// The History panel: searchable session history with origin filtering, multi-selection,
// To Console, To Source, Remove Selected, confirmed Clear History, and .Rhistory load/save.
use super::*;
use std::collections::BTreeSet;

#[derive(Default)]
struct Pane {
    // Only visible commands may be recalled or removed.
    selected: BTreeSet<u32>,
    // Last clicked command ID for Shift+Click range selection.
    anchor: Option<u32>,
}

thread_local! { static PANE: RefCell<Pane> = RefCell::default(); }

fn filter_values() -> (String, String) {
    let query = field("history-filter").value().trim().to_lowercase();
    let origin = select_box("history-origin").value();
    (query, origin)
}

pub(super) fn is_filtered() -> bool {
    let (query, origin) = filter_values();
    !query.is_empty() || origin != "all"
}

fn matches(command: &Command, query: &str, origin: &str) -> bool {
    if origin == "user" && command.origin != "user" {
        return false;
    }
    if origin == "agent" && command.origin != "agent" {
        return false;
    }
    if query.is_empty() {
        return true;
    }
    command.text.to_lowercase().contains(query) || command.outcome().to_lowercase().contains(query)
}

// Returns visible (index_in_ui_history, command_id) pairs in displayed order (newest first).
fn visible(history: &[Command], query: &str, origin: &str) -> Vec<(usize, u32)> {
    history
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, cmd)| matches(cmd, query, origin))
        .map(|(i, cmd)| (i, cmd.id))
        .collect()
}

pub(super) fn render(history: &[Command], label: &str) {
    if !owns_pane("history") {
        return;
    }
    let (query, origin) = filter_values();
    let total = history.len();
    disabled("history-save", total == 0);
    disabled("history-clear", total == 0);
    if total == 0 {
        close_clear(false);
    } else if !el("history-clear-confirm").hidden() {
        update_clear_prompt(total, label);
    }

    let mut rows = String::new();
    let has_selection = PANE.with_borrow_mut(|pane| {
        let mut selected = BTreeSet::new();
        let mut anchor = None;
        for (i, command) in history.iter().enumerate().rev() {
            if !matches(command, &query, &origin) {
                continue;
            }
            let id = command.id;
            let agent = command.origin == "agent";
            let is_selected = pane.selected.contains(&id);
            if is_selected {
                selected.insert(id);
            }
            if pane.anchor == Some(id) {
                anchor = Some(id);
            }
            // Only a single line is visible. Keep full commands for recall outside the DOM.
            let preview = match command.text.char_indices().nth(160) {
                Some((end, _)) => escape(&command.text[..end]) + "…",
                None => escape(&command.text),
            };
            let timestamp = command
                .started
                .get(11..19)
                .map(|t| format!(" · {t} UTC"))
                .unwrap_or_default();
            write!(
                rows,
                "<button type='button' role='option' aria-selected='{is_selected}' class='{}' \
                 data-index='{i}' data-id='{id}' title='Copy to Console (Ctrl/Shift+Click to multi-select)'>\
                 <code>{preview}</code><span>{}{}{}</span><span id='outcome-{}'>{}</span></button>",
                if command.failed() { "failed" } else { "" },
                if agent { "Agent" } else { "You" },
                if command.from_source {
                    " · Source"
                } else {
                    ""
                },
                escape(&timestamp),
                command.id,
                escape(&command.outcome())
            )
            .unwrap();
        }
        pane.selected = selected;
        pane.anchor = anchor;
        !pane.selected.is_empty()
    });
    disabled("history-console", !has_selection);
    disabled("history-source", !has_selection);
    disabled("history-remove", !has_selection);
    if rows.is_empty() {
        rows = if total == 0 {
            empty(
                "clock",
                "No commands yet",
                "Commands from this session appear here.",
            )
        } else {
            empty(
                "search",
                "No matching commands",
                "Adjust the search or origin filter to see earlier commands.",
            )
        };
    }
    el("commands").set_inner_html(&rows);
}

// Selected commands in chronological execution order (oldest first), matching RStudio's To Console/To Source.
fn selected_commands(history: &[Command]) -> Option<(Option<u32>, String)> {
    PANE.with_borrow(|pane| {
        let mut commands = history.iter().filter(|cmd| pane.selected.contains(&cmd.id));
        let first = commands.next()?;
        let mut text = first.text.clone();
        let mut single_id = Some(first.id);
        for command in commands {
            single_id = None;
            text.push('\n');
            text.push_str(&command.text);
        }
        Some((single_id, text))
    })
}

fn send_to_console() {
    let recalled = UI.with_borrow_mut(|ui| {
        let (single_id, text) = selected_commands(&ui.history)?;
        if owns_pane("console") {
            if ui.cursor == ui.history.len() {
                ui.draft = area("input").value();
            }
            if let Some(id) = single_id
                && let Some(idx) = ui.history.iter().position(|c| c.id == id)
            {
                ui.cursor = idx;
            } else {
                ui.cursor = ui.history.len();
            }
            set_input(&text);
            Some(None)
        } else {
            Some(Some((single_id, text)))
        }
    });
    match recalled {
        Some(Some((id, text))) => send(Action::Recall { id, text: &text }),
        Some(None) => show_console(),
        None => {}
    }
}

fn send_to_source() {
    let Some((session, text)) = UI.with_borrow(|ui| {
        let (_, text) = selected_commands(&ui.history)?;
        Some((ui.session.clone(), text))
    }) else {
        return;
    };
    if owns_pane("source") {
        let editor = area("script");
        let _ = editor.focus();
        type_text(&editor, &format!("{text}\n"), "insert from History");
    } else {
        send(Action::History {
            action: "toSource",
            session: &session,
            text: Some(&text),
            ids: None,
            count: None,
        });
    }
}

fn remove_selected() {
    let (session, ids) = UI.with_borrow(|ui| {
        let ids: Vec<u32> = PANE.with_borrow(|pane| {
            ui.history
                .iter()
                .filter(|c| pane.selected.contains(&c.id))
                .map(|c| c.id)
                .collect()
        });
        (ui.session.clone(), ids)
    });
    if ids.is_empty() {
        return;
    }
    PANE.with_borrow_mut(|pane| {
        pane.selected.clear();
        pane.anchor = None;
    });
    send(Action::History {
        action: "remove",
        session: &session,
        text: None,
        ids: Some(&ids),
        count: None,
    });
}

fn update_clear_prompt(total: usize, label: &str) {
    let noun = if total == 1 { "command" } else { "commands" };
    el("history-clear-title").set_inner_text(&format!("Clear {total} {noun} from History?"));
    let body = "Removes all commands from this session's History list. Objects in Global Environment and saved .Rhistory files are not affected. This can't be undone.";
    let detail = if label.is_empty() {
        body.to_owned()
    } else {
        format!("{label}\n{body}")
    };
    el("history-clear-text").set_inner_text(&detail);
}

pub(super) fn open_clear() {
    let (total, label) = UI.with_borrow(|ui| (ui.history.len(), ui.label.clone()));
    if total == 0 {
        return;
    }
    update_clear_prompt(total, &label);
    el("history-clear-confirm").set_hidden(false);
    el("history-clear")
        .set_attribute("aria-expanded", "true")
        .unwrap();
    // Safe default focus on Cancel.
    focus("history-clear-cancel");
}

pub(super) fn close_clear(restore: bool) {
    if el("history-clear-confirm").hidden() {
        return;
    }
    el("history-clear-confirm").set_hidden(true);
    el("history-clear")
        .set_attribute("aria-expanded", "false")
        .unwrap();
    if restore {
        focus("history-clear");
    }
}

fn confirm_clear() {
    close_clear(false);
    PANE.with_borrow_mut(|pane| {
        pane.selected.clear();
        pane.anchor = None;
    });
    let (session, total) = UI.with_borrow(|ui| (ui.session.clone(), ui.history.len()));
    send(Action::History {
        action: "clear",
        session: &session,
        text: None,
        ids: None,
        count: Some(total),
    });
}

fn refresh() {
    UI.with_borrow(|ui| render(&ui.history, &ui.label));
}

fn focus_command(id: u32) {
    if let Ok(Some(row)) = el("commands").query_selector(&format!("[data-id='{id}']")) {
        let _ = row.unchecked_into::<HtmlElement>().focus();
    }
}

pub(super) fn mount() {
    listen(&el("history-filter"), "input", |_: web_sys::Event| {
        refresh();
    });
    listen(&el("history-origin"), "change", |_: web_sys::Event| {
        refresh();
    });
    listen(&el("history-console"), "click", |_: web_sys::Event| {
        send_to_console();
    });
    listen(&el("history-source"), "click", |_: web_sys::Event| {
        send_to_source();
    });
    listen(&el("history-remove"), "click", |_: web_sys::Event| {
        remove_selected();
    });
    listen(&el("history-clear"), "click", |_: web_sys::Event| {
        if el("history-clear-confirm").hidden() {
            open_clear();
        } else {
            close_clear(true);
        }
    });
    listen(&el("history-clear-cancel"), "click", |_: web_sys::Event| {
        close_clear(true);
    });
    listen(&el("history-clear-go"), "click", |_: web_sys::Event| {
        confirm_clear();
    });
    listen(&el("history-load"), "click", |_: web_sys::Event| {
        let session = UI.with_borrow(|ui| ui.session.clone());
        send(Action::History {
            action: "load",
            session: &session,
            text: None,
            ids: None,
            count: None,
        });
    });
    listen(&el("history-save"), "click", |_: web_sys::Event| {
        let session = UI.with_borrow(|ui| ui.session.clone());
        send(Action::History {
            action: "save",
            session: &session,
            text: None,
            ids: None,
            count: None,
        });
    });
    listen(&el("commands"), "click", |e: MouseEvent| {
        let Some(index) = row_index(&e, "data-index") else {
            return;
        };
        let multi = e.ctrl_key() || e.meta_key();
        let range = e.shift_key();
        let selected = UI.with_borrow(|ui| {
            let clicked_id = ui.history.get(index)?.id;
            PANE.with_borrow_mut(|pane| {
                if range {
                    let (query, origin) = filter_values();
                    let shown = visible(&ui.history, &query, &origin);
                    let anchor_id = pane.anchor.unwrap_or(clicked_id);
                    if let (Some(a), Some(b)) = (
                        shown.iter().position(|&(_, id)| id == anchor_id),
                        shown.iter().position(|&(_, id)| id == clicked_id),
                    ) {
                        if !multi {
                            pane.selected.clear();
                        }
                        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
                        for &(_, id) in &shown[lo..=hi] {
                            pane.selected.insert(id);
                        }
                    } else {
                        pane.selected.insert(clicked_id);
                        pane.anchor = Some(clicked_id);
                    }
                } else if multi {
                    if !pane.selected.remove(&clicked_id) {
                        pane.selected.insert(clicked_id);
                    }
                    pane.anchor = Some(clicked_id);
                } else {
                    pane.selected.clear();
                    pane.selected.insert(clicked_id);
                    pane.anchor = Some(clicked_id);
                }
            });
            render(&ui.history, &ui.label);
            Some(clicked_id)
        });
        if let Some(id) = selected {
            if multi || range {
                focus_command(id);
            } else {
                send_to_console();
            }
        }
    });
    listen(&el("commands"), "keydown", |event: KeyboardEvent| {
        let key = event.key();
        match key.as_str() {
            "ArrowDown" | "ArrowUp" => {
                event.prevent_default();
                let delta: isize = if key == "ArrowDown" { 1 } else { -1 };
                let target_id = UI.with_borrow(|ui| {
                    let (query, origin) = filter_values();
                    let shown = visible(&ui.history, &query, &origin);
                    if shown.is_empty() {
                        return None;
                    }
                    let current = PANE.with_borrow(|pane| pane.anchor);
                    let pos = current
                        .and_then(|id| shown.iter().position(|&(_, cid)| cid == id))
                        .unwrap_or(0);
                    let next = (pos as isize + delta).clamp(0, (shown.len() - 1) as isize) as usize;
                    let id = shown[next].1;
                    PANE.with_borrow_mut(|pane| {
                        if !event.shift_key() {
                            pane.selected.clear();
                        }
                        pane.selected.insert(id);
                        pane.anchor = Some(id);
                    });
                    render(&ui.history, &ui.label);
                    Some(id)
                });
                if let Some(id) = target_id {
                    focus_command(id);
                }
            }
            "Enter" => {
                event.prevent_default();
                send_to_console();
            }
            "Delete" | "Backspace" => {
                event.prevent_default();
                remove_selected();
            }
            _ => {}
        }
    });
}
