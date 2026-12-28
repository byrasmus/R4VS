// The Background Jobs pane. Starts isolated R scripts, streams live output from
// multiple simultaneous jobs, stops running process trees and explicitly imports
// captured results into the live R session.
use super::*;
use std::collections::HashMap;

#[derive(Deserialize)]
pub(super) struct Skipped {
    name: String,
    reason: String,
}

#[derive(Deserialize)]
pub(super) struct Item {
    id: String,
    name: String,
    script: String,
    #[serde(rename = "workingDirectory")]
    working_directory: String,
    phase: String,
    origin: String,
    #[serde(rename = "resultsMode")]
    results_mode: String,
    #[serde(rename = "resultsName")]
    results_name: Option<String>,
    #[serde(rename = "resultsReady")]
    results_ready: bool,
    #[serde(rename = "resultsObjects")]
    results_objects: Option<Vec<String>>,
    #[serde(rename = "skippedObjects")]
    skipped_objects: Option<Vec<Skipped>>,
    imported: bool,
    #[serde(rename = "importedTarget")]
    imported_target: Option<String>,
    #[serde(rename = "exitCode")]
    exit_code: Option<i32>,
    #[serde(rename = "durationMs")]
    duration_ms: Option<u32>,
}

#[derive(Deserialize)]
pub(super) struct State {
    revision: u32,
    available: bool,
    #[serde(rename = "defaultScript")]
    default_script: Option<String>,
    #[serde(rename = "defaultDir")]
    default_dir: Option<String>,
    items: Vec<Item>,
}

#[derive(Default)]
struct Pane {
    revision: u32,
    available: bool,
    default_script: Option<String>,
    default_dir: Option<String>,
    items: Vec<Item>,
    selected: Option<String>,
    // Tracks which job's log is currently painted into #job-log so unrelated job updates
    // never wipe text selection or jump the user's scroll position.
    rendered_log: Option<String>,
    logs: HashMap<String, String>,
    confirm_import: Option<(String, u32)>,
    script_dirty: bool,
    dir_dirty: bool,
}

thread_local! { static PANE: RefCell<Pane> = RefCell::default(); }

fn format_duration(ms: Option<u32>) -> String {
    match ms {
        Some(ms) if ms < 1000 => format!("{ms} ms"),
        Some(ms) => format!("{:.1} s", f64::from(ms) / 1000.0),
        None => String::new(),
    }
}

fn phase_label(item: &Item) -> String {
    let time = format_duration(item.duration_ms);
    let sep = if time.is_empty() { "" } else { " · " };
    match item.phase.as_str() {
        "running" => "Running…".to_owned(),
        "succeeded" => format!("Done{sep}{time}"),
        "stopped" => format!("Stopped{sep}{time}"),
        _ => match item.exit_code {
            Some(code) => format!("Failed (exit {code}){sep}{time}"),
            None => format!("Failed{sep}{time}"),
        },
    }
}

fn results_note(item: &Item) -> String {
    if item.imported {
        let target = item
            .imported_target
            .as_deref()
            .unwrap_or("Global Environment");
        return format!("Imported → {target}");
    }
    if item.results_ready {
        let count = item.results_objects.as_ref().map_or(0, Vec::len);
        let noun = if count == 1 { "object" } else { "objects" };
        return format!("{count} {noun} ready");
    }
    if item.phase == "succeeded" && item.results_mode != "none" {
        if item
            .skipped_objects
            .as_ref()
            .is_some_and(|skipped| !skipped.is_empty())
        {
            return "No serializable objects".to_owned();
        }
        return "No objects created".to_owned();
    }
    String::new()
}

pub(super) fn update(state: State) {
    let need_log = PANE.with_borrow_mut(|pane| {
        pane.available = state.available;
        pane.default_script = state.default_script;
        pane.default_dir = state.default_dir;
        pane.logs = state
            .items
            .iter()
            .filter_map(|item| pane.logs.remove_entry(&item.id))
            .collect();
        pane.items = state.items;
        if !pane
            .selected
            .as_ref()
            .is_some_and(|id| pane.items.iter().any(|item| &item.id == id))
        {
            pane.selected = pane.items.last().map(|item| item.id.clone());
            pane.rendered_log = None;
        }
        if pane.revision != state.revision {
            pane.revision = state.revision;
            pane.confirm_import = None;
        }
        pane.selected
            .as_ref()
            .filter(|id| !pane.logs.contains_key(*id))
            .cloned()
    });
    if !el("job-form").hidden() {
        sync_form_defaults(false);
    }
    if PANE.with_borrow(|pane| pane.confirm_import.is_none()) {
        close_import(false);
    }
    render();
    if let Some(id) = need_log {
        send_job("log", Some(&id));
    }
}

pub(super) fn append(id: &str, text: &str, output_bytes: u64) {
    let should_paint = PANE.with_borrow_mut(|pane| {
        // A snapshot requested while output was in flight may already include this chunk.
        let Some(buf) = pane.logs.get_mut(id) else {
            return false;
        };
        if output_bytes <= buf.len() as u64 {
            return false;
        }
        let selected = pane.selected.as_deref() == Some(id);
        if output_bytes != (buf.len() + text.len()) as u64 {
            pane.logs.remove(id);
            if selected {
                pane.rendered_log = None;
                send_job("log", Some(id));
            }
            return false;
        }
        buf.push_str(text);
        selected && pane.rendered_log.as_deref() == Some(id)
    });
    if !should_paint {
        return;
    }
    let log = el("job-log");
    let follow = log.scroll_top() + log.client_height() >= log.scroll_height() - 8;
    log.insert_adjacent_text("beforeend", text).unwrap();
    if follow {
        log.set_scroll_top(log.scroll_height());
    }
}

pub(super) fn set_log(id: &str, text: String, output_bytes: u64) {
    let is_selected = PANE.with_borrow_mut(|pane| {
        if !pane.items.iter().any(|item| item.id == id)
            || pane
                .logs
                .get(id)
                .is_some_and(|log| log.len() as u64 >= output_bytes)
        {
            return false;
        }
        pane.logs.insert(id.to_owned(), text);
        if pane.selected.as_deref() == Some(id) {
            pane.rendered_log = None;
            true
        } else {
            false
        }
    });
    if is_selected {
        PANE.with_borrow_mut(render_detail);
    }
}

pub(super) fn select(id: &str) {
    // A successful Start emits jobSelected; close the Start form now that validation succeeded.
    close_form(false);
    let need_log = PANE.with_borrow_mut(|pane| {
        if !pane.items.iter().any(|i| i.id == id) {
            return None;
        }
        if pane.selected.as_deref() != Some(id) {
            pane.selected = Some(id.to_owned());
            pane.rendered_log = None;
        }
        (!pane.logs.contains_key(id)).then(|| id.to_owned())
    });
    close_import(false);
    render();
    if let Some(id) = need_log {
        send_job("log", Some(&id));
    }
}

pub(super) fn browse_result(field_kind: &str, value: &str) {
    match field_kind {
        "script" => {
            field("job-script").set_value(value);
            PANE.with_borrow_mut(|pane| pane.script_dirty = true);
            el("job-form-error").set_hidden(true);
        }
        "dir" => {
            field("job-dir").set_value(value);
            PANE.with_borrow_mut(|pane| pane.dir_dirty = true);
            el("job-form-error").set_hidden(true);
        }
        _ => {}
    }
}

pub(super) fn show_error(text: &str) {
    if !el("job-form").hidden() {
        let err = el("job-form-error");
        err.set_inner_text(text);
        err.set_hidden(false);
        return;
    }
    let banner = el("job-error");
    banner.set_inner_text(text);
    banner.set_hidden(text.is_empty());
}

fn clear_error() {
    el("job-error").set_hidden(true);
    el("job-form-error").set_hidden(true);
}

fn send_job(action: &str, id: Option<&str>) {
    let session = UI.with_borrow(|ui| ui.session.clone());
    if session.is_empty() {
        return;
    }
    send(Action::Job {
        action,
        snapshot: None,
        revision: None,
        session: &session,
        id,
        script: None,
        working_directory: None,
        name: None,
        results_mode: None,
        results_name: None,
        target: None,
    });
}

fn render() {
    PANE.with_borrow(render_list);
    PANE.with_borrow_mut(render_detail);
}

fn render_list(pane: &Pane) {
    let items = &pane.items;
    let running = items.iter().filter(|i| i.phase == "running").count();
    let finished = items.len().saturating_sub(running);
    disabled("job-start", !pane.available);
    disabled("job-clear", finished == 0);
    let count = el("jobs-count");
    if items.is_empty() {
        count.set_inner_text("");
    } else {
        let mut parts = Vec::new();
        if running > 0 {
            parts.push(format!("{running} running"));
        }
        if finished > 0 {
            parts.push(format!("{finished} finished"));
        }
        count.set_inner_text(&parts.join(" · "));
    }
    el("jobs-empty").set_hidden(!items.is_empty());
    el("jobs-body").set_hidden(items.is_empty());

    let mut html = String::new();
    // Show newest jobs at the top, like RStudio's Background Jobs list.
    for item in items.iter().rev() {
        let active = pane.selected.as_deref() == Some(item.id.as_str());
        let phase_class = match item.phase.as_str() {
            "running" => "running",
            "succeeded" => "succeeded",
            "stopped" => "stopped",
            _ => "failed",
        };
        let badge = if item.origin == "agent" {
            r#"<span class="badge">Copilot</span>"#
        } else {
            ""
        };
        let mut about = vec![
            item.script.clone(),
            format!("Working directory: {}", item.working_directory),
        ];
        about.extend(Some(results_note(item)).filter(|note| !note.is_empty()));
        html.push_str(&format!(
            r#"<button type="button" class="job-row {phase_class}" role="option" aria-selected="{active}" data-job="{id}" title="{about}"><span class="job-title">{name}</span>{badge}<span class="job-phase">{phase}</span></button>"#,
            id = escape(&item.id),
            name = escape(&item.name),
            phase = escape(&phase_label(item)),
            about = escape(&about.join("\n")),
        ));
    }
    el("jobs-list").set_inner_html(&html);
    // The selected row holds the actions. They stay the same buttons while rows are drawn again.
    if let Some(row) = el("jobs-list")
        .query_selector("[aria-selected='true']")
        .unwrap()
    {
        let row: HtmlElement = row.unchecked_into();
        let style = el("job-actions").style();
        let _ = style.set_property("top", &format!("{}px", row.offset_top()));
    }
}

fn render_detail(pane: &mut Pane) {
    let item = pane
        .items
        .iter()
        .find(|i| Some(&i.id) == pane.selected.as_ref());
    el("job-actions").set_hidden(item.is_none());
    let Some(item) = item else {
        el("job-detail").set_hidden(true);
        el("job-log").set_text_content(None);
        return;
    };
    el("job-detail").set_hidden(false);
    let running = item.phase == "running";
    el("job-stop").set_hidden(!running);
    el("job-import").set_hidden(!item.results_ready);
    el("job-restart").set_hidden(running);
    el("job-remove").set_hidden(running);
    if pane.rendered_log.as_ref() != Some(&item.id) {
        let log = el("job-log");
        let text = pane.logs.get(&item.id);
        log.set_text_content(text.map(String::as_str));
        pane.rendered_log = text.map(|_| item.id.clone());
        log.set_scroll_top(log.scroll_height());
    }
}

fn sync_form_defaults(force: bool) {
    let (script, dir, script_dirty, dir_dirty) = PANE.with_borrow(|pane| {
        (
            pane.default_script.clone(),
            pane.default_dir.clone(),
            pane.script_dirty,
            pane.dir_dirty,
        )
    });
    if force || !script_dirty {
        field("job-script").set_value(script.as_deref().unwrap_or(""));
    }
    if force || !dir_dirty {
        field("job-dir").set_value(dir.as_deref().unwrap_or("."));
    }
    update_results_name_visibility();
}

fn update_results_name_visibility() {
    let mode = select_box("job-results").value();
    let is_env = mode == "env";
    el("job-results-name-label").set_hidden(!is_env);
    el("job-results-name").set_hidden(!is_env);
}

pub(super) fn open_form() {
    let available = PANE.with_borrow(|pane| pane.available);
    if !available {
        return;
    }
    close_import(false);
    clear_error();
    PANE.with_borrow_mut(|pane| {
        pane.script_dirty = false;
        pane.dir_dirty = false;
    });
    send_job("defaults", None);
    sync_form_defaults(true);
    field("job-name").set_value("");
    field("job-results-name").set_value("");
    el("job-form").set_hidden(false);
    el("job-start")
        .set_attribute("aria-expanded", "true")
        .unwrap();
    focus("job-script");
}

pub(super) fn close_form(restore: bool) {
    if el("job-form").hidden() {
        return;
    }
    el("job-form").set_hidden(true);
    el("job-form-error").set_hidden(true);
    el("job-start")
        .set_attribute("aria-expanded", "false")
        .unwrap();
    if restore {
        focus("job-start");
    }
}

pub(super) fn submit_form() {
    let session = UI.with_borrow(|ui| ui.session.clone());
    if session.is_empty() {
        show_error("Start R before running a background job.");
        return;
    }
    let script = field("job-script").value().trim().to_owned();
    if script.is_empty() {
        show_error("Choose an R script to run.");
        focus("job-script");
        return;
    }
    let dir = field("job-dir").value().trim().to_owned();
    let name = field("job-name").value().trim().to_owned();
    let mode = select_box("job-results").value();
    let results_name = field("job-results-name").value().trim().to_owned();
    // Keep the form open until the host confirms via jobSelected so typos show inline without losing drafts.
    clear_error();
    send(Action::Job {
        action: "start",
        snapshot: None,
        revision: None,
        session: &session,
        id: None,
        script: Some(&script),
        working_directory: (!dir.is_empty()).then_some(dir.as_str()),
        name: (!name.is_empty()).then_some(name.as_str()),
        results_mode: Some(&mode),
        results_name: (mode == "env" && !results_name.is_empty()).then_some(results_name.as_str()),
        target: None,
    });
}

fn open_import_confirm() {
    close_form(false);
    let opened = PANE.with_borrow_mut(|pane| {
        let Some(item) = pane
            .items
            .iter()
            .find(|i| Some(&i.id) == pane.selected.as_ref() && i.results_ready)
        else {
            return false;
        };
        pane.confirm_import = Some((item.id.clone(), UI.with_borrow(|ui| ui.snapshot)));
        describe_import(item);
        true
    });
    if !opened {
        return;
    }
    el("job-import-confirm").set_hidden(false);
    el("job-import")
        .set_attribute("aria-expanded", "true")
        .unwrap();
    focus("job-import-cancel");
}

fn describe_import(item: &Item) {
    let session_label = UI.with_borrow(|ui| ui.label.clone());
    let target_label = if item.results_mode == "env" {
        item.results_name
            .clone()
            .unwrap_or_else(|| "job_results".to_owned())
    } else {
        "Global Environment".to_owned()
    };
    let objects = item.results_objects.as_deref().unwrap_or_default();
    let count = objects.len();
    let noun = if count == 1 { "object" } else { "objects" };
    let list = if objects.len() <= 8 {
        objects.join(", ")
    } else {
        format!("{} and {} more", objects[..8].join(", "), objects.len() - 8)
    };
    let skipped_note = match item.skipped_objects.as_deref() {
        Some(skipped) if !skipped.is_empty() => format!(
            " Skipped non-serializable: {}.",
            skipped
                .iter()
                .map(|s| format!("{} ({})", s.name, s.reason))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        _ => String::new(),
    };
    el("job-import-title").set_inner_text(&format!("Import results from {}?", item.name));
    el("job-import-text").set_inner_text(&format!(
        "Imports {count} {noun} ({list}) into {target_label} in {session_label}. Existing objects with the same name will be overwritten.{skipped_note}"
    ));
}

pub(super) fn close_import(restore: bool) {
    if el("job-import-confirm").hidden() {
        return;
    }
    el("job-import-confirm").set_hidden(true);
    el("job-import")
        .set_attribute("aria-expanded", "false")
        .unwrap();
    PANE.with_borrow_mut(|pane| pane.confirm_import = None);
    if restore {
        focus("job-import");
    }
}

fn confirm_import() {
    let target = PANE.with_borrow_mut(|pane| pane.confirm_import.take());
    close_import(false);
    let Some((id, snapshot)) = target else {
        return;
    };
    let session = UI.with_borrow(|ui| ui.session.clone());
    if session.is_empty() {
        return;
    }
    clear_error();
    PANE.with_borrow(|pane| {
        if let Some(item) = pane.items.iter().find(|i| i.id == id && i.results_ready) {
            send(Action::Job {
                action: "import",
                snapshot: Some(snapshot),
                revision: Some(pane.revision),
                session: &session,
                id: Some(&id),
                script: None,
                working_directory: None,
                name: None,
                results_mode: None,
                results_name: item.results_name.as_deref(),
                target: Some(&item.results_mode),
            });
        }
    });
}

pub(super) fn mount() {
    listen(&el("job-start"), "click", |_: web_sys::Event| {
        if el("job-form").hidden() {
            open_form();
        } else {
            close_form(true);
        }
    });
    listen(&el("job-form-cancel"), "click", |_: web_sys::Event| {
        close_form(true);
    });
    listen(&el("job-form-run"), "click", |_: web_sys::Event| {
        submit_form();
    });
    listen(&el("job-script"), "input", |_: web_sys::Event| {
        PANE.with_borrow_mut(|pane| pane.script_dirty = true);
    });
    listen(&el("job-dir"), "input", |_: web_sys::Event| {
        PANE.with_borrow_mut(|pane| pane.dir_dirty = true);
    });
    listen(&el("job-results"), "change", |_: web_sys::Event| {
        update_results_name_visibility();
    });
    for (button, action) in [
        ("job-browse-script", "browseScript"),
        ("job-browse-dir", "browseDir"),
        ("job-clear", "clear"),
    ] {
        listen(&el(button), "click", move |_: web_sys::Event| {
            if action == "clear" {
                clear_error();
            }
            send_job(action, None);
        });
    }
    listen(&el("jobs-list"), "click", |event: web_sys::Event| {
        let Some(target) = event
            .target()
            .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
        else {
            return;
        };
        if let Ok(Some(row)) = target.closest("[data-job]")
            && let Some(id) = row.get_attribute("data-job")
        {
            select(&id);
        }
    });
    listen(&el("jobs-list"), "keydown", |event: KeyboardEvent| {
        let delta: isize = match event.key().as_str() {
            "ArrowDown" => 1,
            "ArrowUp" => -1,
            _ => return,
        };
        event.prevent_default();
        // The list renders newest first (reverse of pane.items).
        let next = PANE.with_borrow(|pane| {
            if pane.items.is_empty() {
                return None;
            }
            let order: Vec<&str> = pane.items.iter().rev().map(|i| i.id.as_str()).collect();
            let pos = pane
                .selected
                .as_deref()
                .and_then(|id| order.iter().position(|candidate| *candidate == id))
                .unwrap_or(0);
            let target = (pos as isize + delta).clamp(0, (order.len() - 1) as isize) as usize;
            Some(order[target].to_owned())
        });
        if let Some(id) = next {
            select(&id);
            if let Ok(Some(row)) = el("jobs-list").query_selector(&format!(r#"[data-job="{id}"]"#))
            {
                let _ = row.unchecked_into::<HtmlElement>().focus();
            }
        }
    });
    for (button, action) in [
        ("job-stop", "stop"),
        ("job-restart", "restart"),
        ("job-remove", "remove"),
    ] {
        listen(&el(button), "click", move |_: web_sys::Event| {
            PANE.with_borrow(|pane| {
                if let Some(id) = &pane.selected {
                    clear_error();
                    send_job(action, Some(id));
                }
            });
        });
    }
    listen(&el("job-import"), "click", |_: web_sys::Event| {
        if el("job-import-confirm").hidden() {
            open_import_confirm();
        } else {
            close_import(true);
        }
    });
    listen(&el("job-import-cancel"), "click", |_: web_sys::Event| {
        close_import(true);
    });
    listen(&el("job-import-go"), "click", |_: web_sys::Event| {
        confirm_import();
    });
}
