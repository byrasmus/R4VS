// Import Dataset wizard inside the Environment pane: Browse, live R preview (CSV, CSV2, TSV, RDS, Excel),
// sheet selection, reproducible R code preview, and live Console execution.
use super::*;

#[derive(Deserialize, Clone)]
pub(super) struct ImportCol {
    pub(super) name: String,
    pub(super) kind: String,
}

#[derive(Deserialize, Clone)]
pub(super) struct ImportPreviewData {
    pub(super) format: String,
    pub(super) name: String,
    #[serde(rename = "suggestedName")]
    pub(super) suggested_name: String,
    #[serde(default)]
    pub(super) exists: bool,
    #[serde(default)]
    pub(super) sheets: Vec<String>,
    pub(super) sheet: Option<String>,
    pub(super) code: String,
    pub(super) kind: String,
    #[serde(rename = "totalCols")]
    pub(super) total_cols: Option<usize>,
    #[serde(default)]
    pub(super) cols: Vec<ImportCol>,
    #[serde(default)]
    pub(super) rows: Vec<Vec<String>>,
}

#[derive(Default)]
struct State {
    request: u32,
    preview_ready: bool,
    name_edited: bool,
    col_types: std::collections::BTreeMap<String, String>,
}

thread_local! { static STATE: RefCell<State> = RefCell::default(); }

fn sync_format_fields() {
    let fmt = select_box("import-format").value();
    let is_delim = matches!(fmt.as_str(), "csv" | "csv2" | "tsv");
    let is_xlsx = fmt == "xlsx";
    el("import-delim-opts").set_hidden(!is_delim);
    el("import-skip-row").set_hidden(!(is_delim || is_xlsx));
    el("import-sheet-row").set_hidden(!is_xlsx);
}

pub(super) fn open() {
    if !owns_pane("environment") {
        return;
    }
    let ready = UI.with_borrow(|ui| ui.ready && ui.debug_scope.is_none());
    if !ready {
        return;
    }
    close_menu("env-menu", false);
    close_clear(false);
    el("import-form").set_hidden(false);
    el("import-data")
        .set_attribute("aria-expanded", "true")
        .unwrap();
    sync_format_fields();
    focus("import-path");
}

pub(super) fn close(restore: bool) {
    let form = el("import-form");
    if form.hidden() {
        return;
    }
    form.set_hidden(true);
    invalidate();
    el("import-data")
        .set_attribute("aria-expanded", "false")
        .unwrap();
    if restore {
        if !el("import-data").hidden() {
            focus("import-data");
        } else {
            focus("global-label");
        }
    }
}

// Editing a field also invalidates a reply already on its way from R.
fn invalidate() -> u32 {
    disabled("import-submit", true);
    el("import-status").set_hidden(true);
    el("import-preview").set_inner_html("");
    el("import-code").set_text_content(Some(""));
    STATE.with_borrow_mut(|s| {
        s.preview_ready = false;
        s.request = s.request.wrapping_add(1);
        s.request
    })
}

pub(super) fn reset() {
    STATE.with_borrow_mut(|s| {
        s.name_edited = false;
        s.col_types.clear();
    });
    if el("import-form").hidden() {
        invalidate();
    } else {
        close(false);
    }
    field("import-path").set_value("");
    field("import-name").set_value("");
    field("import-skip").set_value("0");
    field("import-header").set_checked(true);
    field("import-view").set_checked(true);
    select_box("import-format").set_value("csv");
    el("import-sheet").set_inner_html("");
}

fn status(message: &str) {
    el("import-status").set_hidden(false);
    el("import-status").set_inner_text(message);
}

pub(super) fn request_preview() {
    UI.with_borrow(|ui| request_preview_with(ui, false));
}

fn request_preview_with(ui: &Ui, auto_format: bool) {
    let path = field("import-path").value();
    let trimmed = path.trim();
    let request = invalidate();
    if trimmed.is_empty() {
        return status("Choose a file to preview.");
    }
    if !ui.ready || ui.debug_scope.is_some() {
        return status("Wait for R to finish, then refresh the preview.");
    }
    let Ok(skip) = field("import-skip").value().trim().parse::<u32>() else {
        return status("Skip must be a non-negative whole number.");
    };
    let format = select_box("import-format").value();
    let format_arg = (!auto_format).then_some(format.as_str());
    let name_val = field("import-name").value();
    let name_edited = STATE.with_borrow(|s| s.name_edited);
    let name = if name_edited && !name_val.trim().is_empty() {
        Some(name_val.trim().to_owned())
    } else {
        None
    };
    let header = field("import-header").checked();
    let sheet_val = select_box("import-sheet").value();
    let sheet = (!auto_format && format == "xlsx" && !sheet_val.is_empty()).then_some(sheet_val);
    let view = field("import-view").checked();

    status("Loading preview…");
    STATE.with_borrow(|s| {
        send(Action::ImportPreview {
            request,
            session: &ui.session,
            path: trimmed,
            format: format_arg,
            name: name.as_deref(),
            header,
            skip,
            sheet: sheet.as_deref(),
            view,
            col_types: (!s.col_types.is_empty()).then_some(&s.col_types),
        })
    });
}

pub(super) fn browsed(ui: &Ui, path: &str) {
    if !owns_pane("environment") {
        return;
    }
    field("import-path").set_value(path);
    el("import-sheet").set_inner_html("");
    STATE.with_borrow_mut(|s| {
        s.name_edited = false;
        s.col_types.clear();
    });
    field("import-name").set_value("");
    request_preview_with(ui, true);
}

pub(super) fn receive_preview(
    ui: &Ui,
    session: &str,
    request: u32,
    imported: bool,
    preview: Option<ImportPreviewData>,
    error: Option<&str>,
) {
    if !owns_pane("environment")
        || ui.session != session
        || STATE.with_borrow(|s| s.request != request)
    {
        return;
    }
    if imported {
        return close(true);
    }
    let Some(data) = preview else {
        invalidate();
        return status(error.unwrap_or("Preview unavailable."));
    };
    select_box("import-format").set_value(&data.format);
    sync_format_fields();
    let edited = STATE.with_borrow(|s| s.name_edited);
    if !edited || field("import-name").value().trim().is_empty() {
        field("import-name").set_value(&data.suggested_name);
    }
    if !data.sheets.is_empty() {
        let mut opts = String::new();
        for s in &data.sheets {
            let selected = data.sheet.as_deref() == Some(s.as_str());
            let esc = escape(s);
            write!(
                opts,
                "<option value='{esc}'{}>{esc}</option>",
                if selected { " selected" } else { "" }
            )
            .unwrap();
        }
        el("import-sheet").set_inner_html(&opts);
    }
    el("import-code").set_text_content(Some(&data.code));
    if !data.cols.is_empty() {
        let col_types = STATE.with_borrow(|s| s.col_types.clone());
        let mut html = String::new();
        let skipped: Vec<&String> = col_types
            .iter()
            .filter_map(|(k, v)| (v == "skip").then_some(k))
            .collect();
        if !skipped.is_empty() {
            html.push_str("<div class='import-skipped'><span>Skipped:</span>");
            for name in skipped {
                let esc_name = escape(name);
                write!(
                    html,
                    "<span class='import-skip-chip'><span>{esc_name}</span>\
                     <select class='import-col-type' data-col='{esc_name}' aria-label='Restore skipped column {esc_name}'>\
                     <option value='auto'>restore</option><option value='skip' selected>skip</option></select></span>"
                )
                .unwrap();
            }
            html.push_str("</div>");
        }
        html.push_str("<table class='import-table'><thead><tr>");
        for col in &data.cols {
            let esc_name = escape(&col.name);
            let cur_type = col_types
                .get(&col.name)
                .map(String::as_str)
                .unwrap_or("auto");
            write!(
                html,
                "<th><div>{}<small>{}</small></div><select class='import-col-type' data-col='{esc_name}' aria-label='Type for {esc_name}'>",
                esc_name,
                escape(&col.kind)
            )
            .unwrap();
            for (val, label) in [
                ("auto", "auto"),
                ("character", "char"),
                ("numeric", "num"),
                ("integer", "int"),
                ("logical", "lgl"),
                ("Date", "Date"),
                ("skip", "skip"),
            ] {
                write!(
                    html,
                    "<option value='{val}'{}>{label}</option>",
                    if cur_type == val { " selected" } else { "" }
                )
                .unwrap();
            }
            html.push_str("</select></th>");
        }
        html.push_str("</tr></thead><tbody>");
        for row in &data.rows {
            html.push_str("<tr>");
            for cell in row {
                write!(html, "<td>{}</td>", escape(cell)).unwrap();
            }
            html.push_str("</tr>");
        }
        html.push_str("</tbody></table>");
        el("import-preview").set_inner_html(&html);
        let mut msg = format!(
            "{} · {} preview row{}",
            data.kind,
            data.rows.len(),
            if data.rows.len() == 1 { "" } else { "s" }
        );
        if let Some(total) = data.total_cols {
            write!(msg, " × {total} col{}", if total == 1 { "" } else { "s" }).unwrap();
        }
        if data.exists {
            write!(msg, " · Replaces existing '{}'", data.name).unwrap();
        }
        status(&msg);
    } else {
        el("import-preview").set_inner_html("");
        let mut msg = format!("RDS object ({})", data.kind);
        if data.exists {
            write!(msg, " · Replaces existing '{}'", data.name).unwrap();
        }
        status(&msg);
    }
    STATE.with_borrow_mut(|s| s.preview_ready = true);
    disabled("import-submit", false);
}

pub(super) fn submit() {
    let Some(request) =
        STATE.with_borrow_mut(|s| std::mem::take(&mut s.preview_ready).then_some(s.request))
    else {
        return;
    };
    disabled("import-submit", true);
    UI.with_borrow(|ui| {
        if !ui.ready || ui.debug_scope.is_some() {
            return status("Wait for R to finish, then refresh the preview.");
        }
        status("Importing…");
        send(Action::ImportRun {
            session: &ui.session,
            request,
        });
    });
}

pub(super) fn mount() {
    click("import-data", || {
        if el("import-form").hidden() {
            open();
        } else {
            close(true);
        }
    });
    click("import-cancel", || close(true));
    click("import-browse", || send(Action::ImportBrowse));
    click("import-refresh", request_preview);
    click("import-submit", submit);
    listen(&el("import-format"), "change", |_: web_sys::Event| {
        STATE.with_borrow_mut(|s| s.col_types.clear());
        sync_format_fields();
        if !field("import-path").value().trim().is_empty() {
            request_preview();
        }
    });
    listen(&el("import-path"), "input", |_: web_sys::Event| {
        invalidate();
        field("import-name").set_value("");
        el("import-sheet").set_inner_html("");
        STATE.with_borrow_mut(|s| {
            s.name_edited = false;
            s.col_types.clear();
        });
    });
    listen(&el("import-skip"), "input", |_: web_sys::Event| {
        invalidate();
    });
    listen(&el("import-path"), "change", |_: web_sys::Event| {
        if !field("import-path").value().trim().is_empty() {
            UI.with_borrow(|ui| request_preview_with(ui, true));
        }
    });
    listen(&el("import-name"), "input", |_: web_sys::Event| {
        invalidate();
        STATE.with_borrow_mut(|s| s.name_edited = true);
        if field("import-name").value().trim().is_empty() {
            status("Enter an object name and refresh preview.");
        }
    });
    listen(&el("import-name"), "change", |_: web_sys::Event| {
        if !field("import-path").value().trim().is_empty()
            && !field("import-name").value().trim().is_empty()
        {
            request_preview();
        }
    });
    listen(&el("import-preview"), "change", |e: web_sys::Event| {
        let Some(sel) = e
            .target()
            .and_then(|t| t.dyn_into::<web_sys::HtmlSelectElement>().ok())
        else {
            return;
        };
        if let Some(col) = sel.get_attribute("data-col") {
            let val = sel.value();
            STATE.with_borrow_mut(|s| {
                if val == "auto" {
                    s.col_types.remove(&col);
                } else {
                    s.col_types.insert(col, val);
                }
            });
            if !field("import-path").value().trim().is_empty() {
                request_preview();
            }
        }
    });
    for id in ["import-header", "import-skip", "import-sheet"] {
        listen(&el(id), "change", |_: web_sys::Event| {
            STATE.with_borrow_mut(|s| s.col_types.clear());
            if !field("import-path").value().trim().is_empty() {
                request_preview();
            }
        });
    }
    listen(&el("import-view"), "change", |_: web_sys::Event| {
        if !field("import-path").value().trim().is_empty() {
            request_preview();
        }
    });
}
