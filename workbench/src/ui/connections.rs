// Database Connections pane: lists live DBI connections in .GlobalEnv,
// explores tables & fields via DBI::dbListTables / dbListFields, previews bounded rows
// in Data Viewer, disconnects cleanly, and builds reproducible DBI::dbConnect() calls.
use super::*;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Deserialize, Clone)]
pub(super) struct ConnectionEntry {
    pub(super) name: String,
    pub(super) driver: String,
    pub(super) valid: bool,
}

#[derive(Deserialize, Clone)]
pub(super) struct ConnectionsReply {
    #[serde(default)]
    pub(super) available: bool,
    pub(super) message: Option<String>,
    pub(super) connections: Option<Vec<ConnectionEntry>>,
    pub(super) name: Option<String>,
    pub(super) tables: Option<Vec<String>>,
    pub(super) table: Option<String>,
    pub(super) fields: Option<Vec<String>>,
}

#[derive(Default)]
struct State {
    available: Option<bool>,
    message: Option<String>,
    items: Vec<ConnectionEntry>,
    expanded: BTreeSet<String>,
    tables: BTreeMap<String, Vec<String>>,
    expanded_tables: BTreeSet<(String, String)>,
    fields: BTreeMap<(String, String), Vec<String>>,
    preview: Option<ConnectionForm>,
}

thread_local! { static STATE: RefCell<State> = RefCell::default(); }

#[derive(PartialEq)]
struct ConnectionForm {
    driver: String,
    name: String,
    path: String,
}

impl ConnectionForm {
    fn read() -> Self {
        Self {
            driver: select_box("conn-driver").value(),
            name: field("conn-var").value().trim().to_owned(),
            path: field("conn-path").value().trim().to_owned(),
        }
    }

    fn send(&self, action: &'static str, session: &str) {
        send(Action::Connection {
            action,
            session,
            driver: Some(&self.driver),
            name: Some(&self.name),
            path: Some(&self.path),
            table: None,
        });
    }
}

// R quotes both the preview and the executed call. Coalesce edits while a
// response is outstanding, then refresh only if the fields still differ.
fn update_code_preview(ui: &Ui) {
    let form = ConnectionForm::read();
    el("conn-browse").set_hidden(!matches!(form.driver.as_str(), "sqlite" | "duckdb"));
    disabled("conn-connect", true);
    el("conn-code").set_inner_text("Preparing R code…");
    STATE.with_borrow_mut(|state| {
        if state.preview.is_none() {
            form.send("connectCode", &ui.session);
            state.preview = Some(form);
        }
    });
}

pub(super) fn preview(ui: &Ui, session: &str, code: Option<&str>, error: Option<&str>) {
    if !owns_pane("connections") || ui.session != session {
        return;
    }
    let pending = STATE.with_borrow_mut(|state| state.preview.take());
    if pending.is_none() || el("conn-form").hidden() {
        return;
    }
    if pending != Some(ConnectionForm::read()) {
        update_code_preview(ui);
        return;
    }
    el("conn-code").set_inner_text(
        error
            .or(code)
            .unwrap_or("R did not return connection code."),
    );
    disabled("conn-connect", error.is_some() || code.is_none());
}

pub(super) fn open_form() {
    if !owns_pane("connections") {
        return;
    }
    let ready = UI.with_borrow(|ui| ui.ready && ui.debug_scope.is_none());
    if !ready {
        return;
    }
    el("conn-form").set_hidden(false);
    el("conn-new")
        .set_attribute("aria-expanded", "true")
        .unwrap();
    UI.with_borrow(update_code_preview);
    focus("conn-var");
}

pub(super) fn close_form(restore: bool) {
    let form = el("conn-form");
    if form.hidden() {
        return;
    }
    form.set_hidden(true);
    el("conn-new")
        .set_attribute("aria-expanded", "false")
        .unwrap();
    if restore {
        focus("conn-new");
    }
}

pub(super) fn reset(ready: bool) {
    STATE.with_borrow_mut(|s| *s = State::default());
    close_form(false);
    render_with(ready);
}

pub(super) fn refresh() {
    UI.with_borrow(refresh_with);
}

pub(super) fn refresh_with(ui: &Ui) {
    if !owns_pane("connections") || !ui.ready || ui.debug_scope.is_some() {
        return;
    }
    el("conn-status").set_hidden(false);
    el("conn-status").set_inner_text("Refreshing connections…");
    send(Action::Connection {
        action: "list",
        session: &ui.session,
        driver: None,
        name: None,
        path: None,
        table: None,
    });
}

pub(super) fn browsed(ui: &Ui, path: &str) {
    if !owns_pane("connections") {
        return;
    }
    field("conn-path").set_value(path);
    update_code_preview(ui);
}

pub(super) fn receive(ui: &Ui, session: &str, data: Option<ConnectionsReply>, error: Option<&str>) {
    if !owns_pane("connections") || ui.session != session {
        return;
    }
    let status = el("conn-status");
    if let Some(err) = error {
        status.set_hidden(false);
        status.set_inner_text(err);
        // Collapse any pending expansion that never resolved so it does not stay stuck on "Loading…".
        STATE.with_borrow_mut(|s| {
            let tables = &s.tables;
            s.expanded.retain(|k| tables.contains_key(k));
            let fields = &s.fields;
            s.expanded_tables.retain(|k| fields.contains_key(k));
        });
        render_with(ui.ready && ui.debug_scope.is_none());
        return;
    }
    status.set_hidden(true);
    let Some(reply) = data else { return };
    STATE.with_borrow_mut(|s| {
        s.available = Some(reply.available);
        s.message = reply.message;
        if let Some(items) = reply.connections {
            let live: BTreeSet<String> = items.iter().map(|c| c.name.clone()).collect();
            s.expanded.retain(|k| live.contains(k));
            s.tables.retain(|k, _| live.contains(k));
            s.expanded_tables.retain(|(k, _)| live.contains(k));
            s.fields.retain(|(k, _), _| live.contains(k));
            s.items = items;
        }
        if let (Some(name), Some(tables)) = (reply.name.clone(), reply.tables) {
            s.tables.insert(name.clone(), tables);
            s.expanded.insert(name);
        }
        if let (Some(name), Some(table), Some(fields)) = (reply.name, reply.table, reply.fields) {
            s.fields.insert((name.clone(), table.clone()), fields);
            s.expanded_tables.insert((name, table));
        }
    });
    render_with(ui.ready && ui.debug_scope.is_none());
}

pub(super) fn render() {
    let ready = UI.with_borrow(|ui| ui.ready && ui.debug_scope.is_none());
    render_with(ready);
}

pub(super) fn render_with(ready: bool) {
    if !owns_pane("connections") {
        return;
    }
    disabled("conn-new", !ready);
    disabled("conn-refresh", !ready);
    let query = field("conn-filter").value().trim().to_lowercase();
    let list = el("conn-list");
    let empty = el("conn-empty");
    STATE.with_borrow(|s| {
        if s.items.is_empty() {
            list.set_inner_html("");
            empty.set_hidden(false);
            if let Some(msg) = &s.message {
                el("conn-empty-msg").set_inner_text(msg);
            } else {
                el("conn-empty-msg").set_inner_text(
                    "Connect with DBI::dbConnect() or click New Connection to browse tables and columns.",
                );
            }
            return;
        }
        empty.set_hidden(true);
        let mut html = String::new();
        for conn in &s.items {
            if !query.is_empty()
                && !conn.name.to_lowercase().contains(&query)
                && !conn.driver.to_lowercase().contains(&query)
            {
                continue;
            }
            let esc_name = escape(&conn.name);
            let esc_driver = escape(&conn.driver);
            let is_open = s.expanded.contains(&conn.name);
            let badge = if conn.valid { "open" } else { "closed" };
            write!(
                html,
                "<div class='conn-item'><div class='conn-row'>\
                 <button class='conn-toggle' data-conn='{esc_name}' aria-expanded='{is_open}'>\
                 <svg class='conn-caret' aria-hidden='true'><use href='#i-chevron'/></svg><strong>{esc_name}</strong>\
                 <small>{esc_driver}</small><span class='badge'>{badge}</span></button>\
                 <button class='conn-disconnect' data-disconnect='{esc_name}' title='Disconnect {esc_name}'>Disconnect</button>\
                 </div>"
            )
            .unwrap();
            if is_open {
                html.push_str("<div class='conn-tables'>");
                if let Some(tables) = s.tables.get(&conn.name) {
                    if tables.is_empty() {
                        html.push_str("<p class='subtle'>No tables found.</p>");
                    }
                    for tbl in tables {
                        let esc_tbl = escape(tbl);
                        let key = (conn.name.clone(), tbl.clone());
                        let t_open = s.expanded_tables.contains(&key);
                        write!(
                            html,
                            "<div class='conn-table-row'>\
                             <button class='conn-table-toggle' data-conn='{esc_name}' data-table='{esc_tbl}' aria-expanded='{t_open}'>\
                             <svg class='conn-caret' aria-hidden='true'><use href='#i-chevron'/></svg><span>{esc_tbl}</span></button>\
                             <button class='conn-preview-btn' data-preview-conn='{esc_name}' data-preview-table='{esc_tbl}' title='Preview first 100 rows in Data Viewer'>Preview</button>\
                             </div>"
                        )
                        .unwrap();
                        if t_open {
                            if let Some(fields) = s.fields.get(&key) {
                                html.push_str("<div class='conn-fields'>");
                                for f in fields {
                                    write!(html, "<code>{}</code>", escape(f)).unwrap();
                                }
                                html.push_str("</div>");
                            } else {
                                html.push_str("<p class='subtle'>Loading fields…</p>");
                            }
                        }
                    }
                } else {
                    html.push_str("<p class='subtle'>Loading tables…</p>");
                }
                html.push_str("</div>");
            }
            html.push_str("</div>");
        }
        list.set_inner_html(&html);
    });
}

pub(super) fn mount() {
    click("conn-new", || {
        if el("conn-form").hidden() {
            open_form();
        } else {
            close_form(true);
        }
    });
    click("conn-refresh", refresh);
    click("conn-cancel", || close_form(true));
    click("conn-browse", || {
        UI.with_borrow(|ui| {
            send(Action::Connection {
                action: "browse",
                session: &ui.session,
                driver: None,
                name: None,
                path: None,
                table: None,
            });
        });
    });
    click("conn-connect", || {
        UI.with_borrow(|ui| {
            if ui.ready && ui.debug_scope.is_none() {
                ConnectionForm::read().send("connect", &ui.session);
                close_form(true);
            }
        });
    });
    for id in ["conn-driver", "conn-var", "conn-path"] {
        listen(&el(id), "input", |_: web_sys::Event| {
            UI.with_borrow(update_code_preview)
        });
    }
    listen(&el("conn-filter"), "input", |_: web_sys::Event| render());
    listen(&el("conn-list"), "click", |e: MouseEvent| {
        let Some(target) = e
            .target()
            .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
        else {
            return;
        };
        if let Some(btn) = target.closest("[data-disconnect]").ok().flatten()
            && let Some(name) = btn.get_attribute("data-disconnect")
        {
            UI.with_borrow(|ui| {
                if ui.ready && ui.debug_scope.is_none() {
                    send(Action::Connection {
                        action: "disconnect",
                        session: &ui.session,
                        driver: None,
                        name: Some(&name),
                        path: None,
                        table: None,
                    });
                }
            });
            return;
        }
        if let Some(btn) = target.closest("[data-preview-conn]").ok().flatten()
            && let (Some(name), Some(table)) = (
                btn.get_attribute("data-preview-conn"),
                btn.get_attribute("data-preview-table"),
            )
        {
            UI.with_borrow(|ui| {
                if ui.ready && ui.debug_scope.is_none() {
                    send(Action::Connection {
                        action: "preview",
                        session: &ui.session,
                        driver: None,
                        name: Some(&name),
                        path: None,
                        table: Some(&table),
                    });
                }
            });
            return;
        }
        if let Some(btn) = target.closest("[data-table]").ok().flatten()
            && let (Some(name), Some(table)) = (
                btn.get_attribute("data-conn"),
                btn.get_attribute("data-table"),
            )
        {
            let key = (name.clone(), table.clone());
            let open_now = STATE.with_borrow_mut(|s| {
                if s.expanded_tables.remove(&key) {
                    false
                } else {
                    s.expanded_tables.insert(key.clone());
                    true
                }
            });
            render();
            if open_now {
                UI.with_borrow(|ui| {
                    if ui.ready && ui.debug_scope.is_none() {
                        send(Action::Connection {
                            action: "fields",
                            session: &ui.session,
                            driver: None,
                            name: Some(&name),
                            path: None,
                            table: Some(&table),
                        });
                    }
                });
            }
            return;
        }
        if let Some(btn) = target.closest("[data-conn]").ok().flatten()
            && let Some(name) = btn.get_attribute("data-conn")
        {
            let open_now = STATE.with_borrow_mut(|s| {
                if s.expanded.remove(&name) {
                    false
                } else {
                    s.expanded.insert(name.clone());
                    true
                }
            });
            render();
            if open_now {
                UI.with_borrow(|ui| {
                    if ui.ready && ui.debug_scope.is_none() {
                        send(Action::Connection {
                            action: "tables",
                            session: &ui.session,
                            driver: None,
                            name: Some(&name),
                            path: None,
                            table: None,
                        });
                    }
                });
            }
        }
    });
}
