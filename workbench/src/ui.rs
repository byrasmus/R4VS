use super::commands::Operation;
use super::shortcuts::{ALT, CTRL, Keymap, META, SHIFT, Surface};
use super::{
    byte_at_utf16, css_rgb, escape, execution, format_bytes, help, highlight, history_cursor,
    next_window, operator_insertion, pipe_operator, r_type, short_path, split_topic,
    toggle_comment, topic_at,
};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::HashSet;
use std::fmt::Write;
use std::ops::Range;
use wasm_bindgen::{JsCast, prelude::*};
use web_sys::{HtmlElement, HtmlInputElement, HtmlTextAreaElement, KeyboardEvent, MouseEvent};

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace=window,js_name=r4vsSend)]
    fn send_event(value: JsValue);
    #[wasm_bindgen(js_namespace=window,js_name=r4vsTerminal)]
    fn open_terminal();
    // Clipboard writes need the click's user activation, so the page starts one before asking
    // the host for the image.
    #[wasm_bindgen(js_namespace=window,js_name=r4vsCopy)]
    fn copy_event(value: JsValue);
    #[wasm_bindgen(js_namespace=window,js_name=r4vsFind)]
    fn find_matches(
        pattern: &str,
        fallback: Option<&str>,
        ignore_case: bool,
        per_line: bool,
        expected_len: u32,
    ) -> JsValue;
    #[wasm_bindgen(js_namespace=window,js_name=r4vsFindGroups)]
    fn find_groups(
        pattern: &str,
        fallback: Option<&str>,
        ignore_case: bool,
        per_line: bool,
        expected_len: u32,
        ranges: &[u32],
    ) -> JsValue;
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct SourceActionPlan {
    request_id: u32,
    ok: bool,
    version: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    from: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    to: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    replacement: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    changed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    base_indent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    chunks: Option<Vec<(usize, String)>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    first_line: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_line: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    origin: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    topic: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    target_line: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    target_column: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Action<'a> {
    Preview {
        action: &'a str,
    },
    // VS Code's file dialog for one field of the parameter form.
    Browse {
        id: u32,
        index: usize,
    },
    // A report written with chosen parameters, bound to the version the form was made for.
    Knit {
        action: &'a str,
        id: u32,
        values: Vec<(String, parameters::Value)>,
    },
    Feedback {
        snapshot: u32,
        version: u32,
        errors: Option<Vec<crate::source::Diagnostic>>,
        fix: Option<usize>,
        caret: Option<usize>,
        evidence: Option<String>,
        environment: bool,
    },
    Start,
    Shortcuts {
        error: String,
    },
    StopShiny {
        session: &'a str,
        id: u32,
    },
    Build {
        action: &'a str,
        session: String,
        revision: u32,
        #[serde(skip_serializing_if = "Option::is_none")]
        snapshot: Option<u32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        count: Option<usize>,
    },
    Job {
        action: &'a str,
        session: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        snapshot: Option<u32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        revision: Option<u32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<&'a str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        script: Option<&'a str>,
        #[serde(rename = "workingDirectory", skip_serializing_if = "Option::is_none")]
        working_directory: Option<&'a str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        name: Option<&'a str>,
        #[serde(rename = "resultsMode", skip_serializing_if = "Option::is_none")]
        results_mode: Option<&'a str>,
        #[serde(rename = "resultsName", skip_serializing_if = "Option::is_none")]
        results_name: Option<&'a str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        target: Option<&'a str>,
    },
    Selection {
        version: u32,
        start: u32,
        end: u32,
        #[serde(skip_serializing_if = "Option::is_none")]
        chunk: Option<bool>,
        #[serde(skip_serializing_if = "Option::is_none")]
        whole: Option<bool>,
        // The command whose results show under the chunk, and whether the chunk changed since.
        #[serde(skip_serializing_if = "Option::is_none")]
        output: Option<u32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        stale: Option<bool>,
    },
    // The caret's line and the lines of the section, chunk or function around it, from one.
    Place {
        version: u32,
        offset: u32,
        line: usize,
        #[serde(skip_serializing_if = "Option::is_none")]
        part: Lines,
    },
    Clear {
        session: &'a str,
    },
    History {
        action: &'a str,
        session: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        text: Option<&'a str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        ids: Option<&'a [u32]>,
        #[serde(skip_serializing_if = "Option::is_none")]
        count: Option<usize>,
    },
    #[serde(rename = "setDirectory")]
    SetDirectory {
        session: &'a str,
        target: &'static str,
    },
    #[serde(rename = "clearEnvironment")]
    ClearEnvironment {
        session: &'a str,
        command: Option<u32>,
        count: usize,
        hidden: bool,
    },
    Versions,
    // Restarts the session after confirmation. `path` selects another listed R.
    Restart {
        session: &'a str,
        count: usize,
        #[serde(skip_serializing_if = "Option::is_none")]
        path: Option<&'a str>,
    },
    Save,
    Explorer,
    #[serde(rename = "formatCode")]
    FormatCode {
        session: &'a str,
        version: u32,
        mode: &'a str,
        from: u32,
        to: u32,
        code: &'a str,
        #[serde(rename = "baseIndent", skip_serializing_if = "str::is_empty")]
        base_indent: &'a str,
        #[serde(rename = "firstLine", skip_serializing_if = "Option::is_none")]
        first_line: Option<usize>,
        #[serde(rename = "lastLine", skip_serializing_if = "Option::is_none")]
        last_line: Option<usize>,
    },
    #[serde(rename = "sourceActionReply")]
    SourceActionReply(SourceActionPlan),
    // VS Code owns the search in files. It starts from the text selected here.
    #[serde(rename = "findInFiles")]
    FindInFiles {
        query: &'a str,
    },
    #[serde(rename = "projectNav")]
    ProjectNav {
        action: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        symbol: Option<&'a str>,
    },
    #[serde(rename = "sourceExec")]
    SourceExec {
        echo: bool,
        #[serde(rename = "pickFile")]
        pick_file: bool,
        session: &'a str,
    },
    Breakpoint {
        action: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        line: Option<usize>,
        session: &'a str,
    },
    Workspace {
        action: &'a str,
        session: &'a str,
    },
    Plot {
        action: &'a str,
        id: usize,
        session: &'a str,
    },
    #[serde(rename = "plot")]
    ExportPlot {
        action: &'static str,
        id: usize,
        session: &'a str,
        format: &'a str,
        width: u32,
        height: u32,
        dpi: u32,
        name: &'a str,
        open: bool,
    },
    #[serde(rename = "copyPlot")]
    CopyPlot {
        id: usize,
        session: &'a str,
        width: u32,
        height: u32,
        scale: f64,
    },
    #[serde(rename = "exportFolder")]
    ExportFolder {
        browse: bool,
    },
    #[serde(rename = "exportSettings")]
    ExportSettings {
        settings: export::Settings,
    },
    #[serde(rename = "exportClosed")]
    ExportClosed,
    #[serde(rename = "plotSize")]
    PlotSize {
        view: &'a str,
        width: u32,
        height: u32,
        scale: f64,
        closed: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        colors: Option<[u32; 2]>,
    },
    Detail {
        session: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        command: Option<u32>,
        name: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        env: Option<&'a str>,
    },
    Env {
        session: &'a str,
        name: &'a str,
    },
    #[serde(rename = "importBrowse")]
    ImportBrowse,
    #[serde(rename = "importPreview")]
    ImportPreview {
        request: u32,
        session: &'a str,
        path: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        format: Option<&'a str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        name: Option<&'a str>,
        header: bool,
        skip: u32,
        #[serde(skip_serializing_if = "Option::is_none")]
        sheet: Option<&'a str>,
        view: bool,
        #[serde(rename = "colTypes", skip_serializing_if = "Option::is_none")]
        col_types: Option<&'a std::collections::BTreeMap<String, String>>,
    },
    #[serde(rename = "importRun")]
    ImportRun {
        session: &'a str,
        request: u32,
    },
    Connection {
        action: &'a str,
        session: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        driver: Option<&'a str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        name: Option<&'a str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        path: Option<&'a str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        table: Option<&'a str>,
    },
    #[serde(rename = "editorMode")]
    EditorMode {
        mode: &'a str,
    },
    Packages {
        session: &'a str,
    },
    #[serde(rename = "packageOp")]
    PackageOp {
        action: &'a str,
        session: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        packages: Option<&'a [String]>,
        #[serde(skip_serializing_if = "Option::is_none")]
        archive: Option<&'a str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        dependencies: Option<bool>,
        #[serde(rename = "libPath", skip_serializing_if = "Option::is_none")]
        lib_path: Option<&'a str>,
    },
    Reference {
        session: &'a str,
        snapshot: u32,
        package: &'a str,
        topic: &'a str,
    },
    #[serde(rename = "exportData")]
    ExportData {
        format: &'a str,
    },
    #[serde(rename = "copyFilterCode")]
    CopyFilterCode {},
    #[serde(rename = "copyCell")]
    CopyCell {
        row: usize,
        #[serde(skip_serializing_if = "Option::is_none")]
        col: Option<usize>,
    },
    Displayed {
        generation: u32,
    },
    Summaries {
        request: u32,
        cols: &'a [usize],
        search: &'a str,
        filters: &'a [Filter],
    },
    Table {
        filters: &'a [Filter],
        facet: Option<usize>,
        row: usize,
        col: usize,
        sort: Option<usize>,
        down: bool,
        search: &'a str,
    },
    Help {
        topic: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        package: Option<&'a str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        search: Option<&'a str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        vignette: Option<&'a str>,
    },
    #[serde(rename = "helpAction")]
    HelpCommand {
        action: &'a str,
        session: &'a str,
    },
    // Shows a chunk's result in a window of its own.
    Popout {
        id: u32,
    },
    // The first lines of the chunks that wait for R.
    Queued {
        lines: &'a [usize],
    },
    Chunks {
        chunks: Vec<output::Kept>,
        codes: Vec<(u32, &'a str)>,
    },
    // Draws one plot of a chunk's results at the report's width.
    #[serde(rename = "chunkPlot")]
    ChunkPlot {
        id: u32,
        plot: &'a str,
        session: &'a str,
        width: u32,
        height: u32,
        scale: f64,
        #[serde(skip_serializing_if = "Option::is_none")]
        colors: Option<[u32; 2]>,
    },
    Execute {
        code: &'a str,
        session: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        version: Option<u32>,
        // Where the code starts in a report, so other views can place the results.
        #[serde(skip_serializing_if = "Option::is_none")]
        chunk: Option<usize>,
        #[serde(rename = "sourceLine", skip_serializing_if = "Option::is_none")]
        source_line: Option<usize>,
        prompt: bool,
        continuation: Option<u32>,
        cancel: bool,
    },
    Respond {
        session: &'a str,
        execution: u32,
        prompt: Option<u32>,
        answer: Option<&'a str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        frame: Option<u32>,
        interrupt: bool,
    },
    Edit {
        version: u32,
        from: usize,
        to: usize,
        text: &'a str,
    },
    // To Source or to the pane with this name.
    Route {
        target: &'static str,
        #[serde(skip_serializing_if = "Option::is_none")]
        button: Option<&'a str>,
        focus: bool,
    },
    Recall {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<u32>,
        text: &'a str,
    },
    #[serde(rename = "gotoLine")]
    GotoLine {
        line: usize,
    },
    #[serde(rename = "gotoFile")]
    GotoFile {
        file: &'a str,
        line: usize,
    },
    Profile {
        action: &'a str,
        session: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        code: Option<&'a str>,
    },
}

fn send(action: Action) {
    send_event(serde_wasm_bindgen::to_value(&action).unwrap());
}

#[derive(Deserialize)]
struct InputRequest {
    prompt: u32,
    kind: String,
    question: String,
    segment: Option<String>,
    scope: Option<DebugScope>,
}

#[derive(Deserialize)]
struct StackFrame {
    name: String,
    // The file and line this frame has reached.
    path: Option<String>,
    line: Option<u32>,
}

#[derive(PartialEq, Eq)]
struct HelpVisit {
    topic: String,
    package: Option<String>,
    search: Option<String>,
    vignette: Option<String>,
}

#[derive(Deserialize, Default)]
struct DebugScope {
    frame: u32,
    frames: Vec<StackFrame>,
    objects: Vec<Binding>,
    #[serde(default, rename = "sourceChanged")]
    source_changed: bool,
}

fn frame_label(name: &str) -> String {
    match name {
        ".GlobalEnv" => "Global Environment".to_owned(),
        "" | "<call>" => name.to_owned(),
        _ => format!("{name}()"),
    }
}

#[derive(Deserialize)]
struct Binding {
    name: String,
    // The name as R code, only when R does not read it bare.
    code: Option<String>,
    kind: String,
    rows: Option<usize>,
    cols: Option<usize>,
    preview: Option<String>,
    sample: Option<String>,
    length: Option<u64>,
    #[serde(default)]
    bytes: Option<u64>,
    #[serde(default)]
    s4: bool,
    #[serde(default)]
    model: bool,
    #[serde(default)]
    bins: Option<Vec<u8>>,
}

#[derive(Deserialize)]
struct StatMetric {
    label: String,
    value: String,
}

#[derive(Deserialize)]
struct StatTerm {
    term: String,
    estimate: String,
    #[serde(rename = "stdError")]
    std_error: String,
    statistic: String,
    #[serde(rename = "pValue")]
    p_value: String,
}

#[derive(Deserialize)]
struct StatSummary {
    title: String,
    #[serde(default)]
    metrics: Vec<StatMetric>,
    #[serde(default)]
    terms: Vec<StatTerm>,
}

#[derive(Deserialize)]
struct Detail {
    total: usize,
    fields: Vec<Binding>,
    #[serde(default)]
    stats: Option<StatSummary>,
}

impl Detail {
    fn html(&self) -> String {
        let mut html = String::new();
        if let Some(st) = &self.stats {
            write!(
                html,
                "<div class='stats-card'><strong>{}</strong>",
                escape(&st.title)
            )
            .unwrap();
            if !st.metrics.is_empty() {
                html.push_str("<div class='stats-metrics'>");
                for m in &st.metrics {
                    write!(
                        html,
                        "<span class='stats-metric'><small>{}</small><code>{}</code></span>",
                        escape(&m.label),
                        escape(&m.value)
                    )
                    .unwrap();
                }
                html.push_str("</div>");
            }
            if !st.terms.is_empty() {
                html.push_str("<table class='stats-table'><thead><tr><th>Term</th><th>Est</th><th>SE</th><th>Stat</th><th>p</th></tr></thead><tbody>");
                for t in &st.terms {
                    write!(
                        html,
                        "<tr><td><code>{}</code></td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                        escape(&t.term),
                        escape(&t.estimate),
                        escape(&t.std_error),
                        escape(&t.statistic),
                        escape(&t.p_value)
                    )
                    .unwrap();
                }
                html.push_str("</tbody></table>");
            }
            html.push_str("</div>");
        }
        // Rows read like str(): `$ mpg  num  21 21 22.8 …`.
        for field in &self.fields {
            let name = escape(&field.name);
            let label = if field.name.starts_with("[[") || field.name.starts_with('@') {
                name.clone()
            } else {
                format!("$ {name}")
            };
            let value = escape(field.preview.as_deref().unwrap_or_default());
            let mut spark = String::new();
            if let Some(bins) = &field.bins
                && bins.len() == 8
            {
                spark.push_str("<span class='spark' aria-hidden='true'>");
                for &b in bins {
                    let lvl = b.min(8);
                    write!(spark, "<i class='b{lvl}'></i>").unwrap();
                }
                spark.push_str("</span>");
            }
            write!(
                html,
                "<div class='member'><code title='{name}'>{label}</code>\
                <small title='{kind}'>{}</small>{spark}<span title='{value}'>{value}</span></div>",
                escape(&r_type(&field.kind, None)),
                kind = escape(&field.kind),
            )
            .unwrap();
        }
        if self.total == 0 {
            html.push_str("Empty object");
        } else if self.total > self.fields.len() {
            write!(html, "Showing {} of {}", self.fields.len(), self.total).unwrap();
        }
        html
    }
}

#[derive(Deserialize)]
struct Column {
    shape: String,
    name: String,
    kind: String,
    cells: Vec<Option<String>>,
}

#[derive(Serialize, Deserialize)]
struct Filter {
    col: usize,
    name: String,
    min: Option<f64>,
    max: Option<f64>,
    text: String,
    values: Vec<String>,
    missing: Option<bool>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    exclude: bool,
}

#[derive(Deserialize)]
struct Facet {
    col: usize,
    rows: usize,
    missing: usize,
    distinct: usize,
    values: Vec<(String, usize)>,
    bins: Vec<Bin>,
    #[serde(default)]
    stats: Option<ColumnStats>,
}

// R's own statistics for the rows the table shows. R has no spread for a single value.
#[derive(Deserialize)]
struct ColumnStats {
    distinct: usize,
    min: Option<f64>,
    median: Option<f64>,
    mean: Option<f64>,
    max: Option<f64>,
    sd: Option<f64>,
}

#[derive(Deserialize)]
struct Bin {
    count: usize,
    min: f64,
    max: f64,
}

// An R installation the workspace host offers, as the runtime lists it.
#[derive(Deserialize)]
struct RInstall {
    version: String,
    path: String,
    current: bool,
}

fn select_box(id: &str) -> web_sys::HtmlSelectElement {
    el(id).unchecked_into()
}

// One window of the table R is viewing.
#[derive(Deserialize)]
struct Table {
    facet: Option<Facet>,
    open: bool,
    automatic: bool,
    title: String,
    total: usize,
    rows: usize,
    #[serde(default, rename = "filterCode")]
    filter_code: Option<String>,
    cols: usize,
    row: usize,
    col: usize,
    names: Vec<String>,
    columns: Vec<Column>,
    // Columns the user hid from view. R, filters and sharing still have them.
    #[serde(skip)]
    hidden: std::collections::BTreeSet<usize>,
}

impl Table {
    // Prefetch often changes only the margins. Verify the painted rectangle
    // before keeping any DOM across R replies, including for active bindings.
    fn same_cells(&self, old: &Self, rows: &Range<usize>, cols: &Range<usize>) -> bool {
        if self.automatic != old.automatic
            || self.total != old.total
            || self.cols != old.cols
            || rows.is_empty()
            || cols.is_empty()
            || self.row > rows.start
            || self.loaded_rows().end < rows.end
            || self.col > cols.start
            || self.loaded_cols().end < cols.end
        {
            return false;
        }
        let a = rows.start - self.row..rows.end - self.row;
        let b = rows.start - old.row..rows.end - old.row;
        self.names[a.clone()] == old.names[b.clone()]
            && cols.clone().all(|index| {
                let x = &self.columns[index - self.col];
                let y = &old.columns[index - old.col];
                x.name == y.name
                    && x.kind == y.kind
                    && x.shape == y.shape
                    && x.cells[a.clone()] == y.cells[b.clone()]
            })
    }

    fn write_cells(&self, html: &mut String, i: usize, cols: &Range<usize>) {
        for (offset, column) in self.columns[cols.start - self.col..cols.end - self.col]
            .iter()
            .enumerate()
        {
            let col = cols.start + offset;
            if self.hidden.contains(&col) {
                continue;
            }
            let number = column.shape == "number";
            match &column.cells[i] {
                Some(text) if number => {
                    write!(
                        html,
                        "<td data-col='{col}' class='number' title='{0}'>{0}</td>",
                        escape(text)
                    )
                }
                Some(text) => {
                    write!(
                        html,
                        "<td data-col='{col}' title='{0}'>{0}</td>",
                        escape(text)
                    )
                }
                None if number => {
                    write!(html, "<td data-col='{col}' class='number missing'>NA</td>")
                }
                None => write!(html, "<td data-col='{col}' class='missing'>NA</td>"),
            }
            .unwrap();
        }
    }

    fn write_rows(&self, html: &mut String, rows: Range<usize>, cols: &Range<usize>) {
        for row in rows {
            let i = row - self.row;
            let name = &self.names[i];
            // Stripe by logical row, even when the first row is removed.
            write!(
                html,
                "<tr data-row='{row}'{}>",
                if row % 2 == 1 { " class='even'" } else { "" }
            )
            .unwrap();
            write!(
                html,
                "<th scope='row' data-row-header='{row}' title='{0}'>{0}</th>",
                escape(name)
            )
            .unwrap();
            self.write_cells(html, i, cols);
            html.push_str("</tr>");
        }
    }

    fn column_width(&self, index: usize) -> usize {
        if self.cols > WINDOW_COLS {
            return COLUMN_WIDTH;
        }
        if self.hidden.contains(&index) {
            return 0;
        }
        let col = &self.columns[index - self.col];
        let min = match col.shape.as_str() {
            "number" => 80,
            "time" => 152,
            _ => 96,
        };
        min.max(58 + 7 * col.name.chars().take(20).count())
    }

    fn column_left(&self, column: usize, origin: usize) -> usize {
        if self.cols > WINDOW_COLS {
            column.saturating_sub(origin) * COLUMN_WIDTH
        } else {
            (self.col..column).map(|i| self.column_width(i)).sum()
        }
    }

    fn name_width(&self) -> usize {
        if self.automatic {
            (self.total.to_string().len() * 7 + 16).max(34)
        } else {
            116
        }
    }

    fn loaded_rows(&self) -> Range<usize> {
        self.row..self.row + self.names.len()
    }
    fn loaded_cols(&self) -> Range<usize> {
        self.col..self.col + self.columns.len()
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Package {
    name: String,
    version: String,
    title: Option<String>,
    #[serde(default)]
    priority: Option<String>,
    #[serde(default)]
    lib_path: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Command {
    id: u32,
    text: String,
    origin: String,
    #[serde(default)]
    from_source: bool,
    started: String,
    status: String,
    duration_ms: Option<u64>,
    cpu_ms: Option<u64>,
    plot_pages: Option<usize>,
    #[serde(default)]
    submitted: bool,
}

impl Command {
    fn failed(&self) -> bool {
        matches!(self.status.as_str(), "error" | "rejected")
    }

    fn outcome(&self) -> String {
        let mut text = self.status.clone();
        if let Some(ms) = self.duration_ms {
            write!(text, " · {ms} ms elapsed").unwrap();
        }
        if let Some(ms) = self.cpu_ms {
            write!(text, " · {ms} ms CPU").unwrap();
        }
        if let Some(pages) = self.plot_pages.filter(|n| *n > 0) {
            let unit = if pages == 1 { "plot" } else { "plots" };
            write!(text, " · {pages} {unit}").unwrap();
        }
        text
    }
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Message {
    Refresh,
    Shortcuts {
        bindings: Vec<(String, String)>,
    },
    Shiny {
        id: Option<u32>,
    },
    Build(build::State),
    #[serde(rename = "buildOutput")]
    BuildOutput {
        revision: u32,
        text: String,
    },
    Jobs(jobs::State),
    #[serde(rename = "jobOutput")]
    JobOutput {
        id: String,
        text: String,
        #[serde(rename = "outputBytes")]
        output_bytes: u64,
    },
    #[serde(rename = "jobLog")]
    JobLog {
        id: String,
        text: String,
        #[serde(rename = "outputBytes")]
        output_bytes: u64,
    },
    #[serde(rename = "jobSelected")]
    JobSelected {
        id: String,
    },
    #[serde(rename = "jobBrowse")]
    JobBrowse {
        field: String,
        value: String,
    },
    #[serde(rename = "jobError")]
    JobError {
        text: String,
    },
    Preferences {
        #[serde(default, rename = "tabLine")]
        tab_line: bool,
        keys: bool,
        sharing: bool,
        #[serde(rename = "nativePipe")]
        native_pipe: bool,
    },
    Shared {
        id: usize,
    },
    Document {
        text: String,
        version: u32,
        crlf: bool,
        #[serde(default)]
        kind: crate::source::Kind,
    },
    Preview(report::Preview),
    #[serde(rename = "latexSections")]
    LatexSections {
        version: u32,
        sections: Vec<(usize, usize, String)>,
    },
    Ack {
        version: u32,
    },
    State {
        phase: String,
        #[serde(default)]
        snapshot: u32,
        label: String,
        session: String,
        continuation: Option<u32>,
        execution: Option<u32>,
        #[serde(rename = "interruptPrompt")]
        interrupt_prompt: Option<u32>,
        request: Option<InputRequest>,
        #[serde(default, rename = "preserveDraft")]
        preserve_draft: bool,
        // R stopped after a restart, so the Console keeps its lines, History and draft.
        #[serde(default, rename = "keepConsole")]
        keep_console: bool,
        // The first and last line R is paused at in this document.
        #[serde(default)]
        // The first and last line, the execution and its prompt.
        stopped: Option<(usize, usize, u64, u64)>,
    },
    Directory {
        wd: Option<String>,
        home: Option<String>,
        #[serde(default)]
        stale: bool,
    },
    Versions {
        versions: Option<Vec<RInstall>>,
        error: Option<String>,
    },
    Snapshot {
        #[serde(default)]
        snapshot: u32,
        objects: Option<Vec<Binding>>,
        count: usize,
        attached: Option<Vec<String>>,
        #[serde(rename = "searchPath")]
        search_path: Option<Vec<String>>,
        layers: Option<HashSet<String>>,
        #[serde(default)]
        command: Option<u32>,
    },
    Env {
        session: String,
        name: String,
        objects: Option<Vec<Binding>>,
        count: Option<usize>,
        error: Option<String>,
    },
    #[serde(rename = "importBrowse")]
    ImportBrowse {
        path: String,
    },
    #[serde(rename = "importPreview")]
    ImportPreview {
        request: u32,
        #[serde(default)]
        imported: bool,
        session: String,
        preview: Option<import::ImportPreviewData>,
        error: Option<String>,
    },
    Connections {
        session: String,
        data: Option<connections::ConnectionsReply>,
        error: Option<String>,
    },
    #[serde(rename = "connectionCode")]
    ConnectionCode {
        session: String,
        code: Option<String>,
        error: Option<String>,
    },
    #[serde(rename = "connectionBrowse")]
    ConnectionBrowse {
        path: String,
    },
    #[serde(rename = "setEditorMode")]
    SetEditorMode {
        mode: String,
    },
    Profile(Box<profile::ProfileData>),
    Reference {
        session: String,
        snapshot: u32,
        package: String,
        topic: String,
        reference: Option<crate::source::reference::Page>,
        error: Option<String>,
    },
    Detail {
        name: Option<String>,
        env: Option<String>,
        detail: Option<Detail>,
        error: Option<String>,
    },
    Plot {
        id: Option<usize>,
        png: Option<String>,
        // The pane when absent. Zoom and the export preview redraw at their own size.
        view: Option<String>,
        #[serde(default)]
        shared: bool,
        #[serde(default)]
        stale: bool,
        #[serde(default)]
        page: usize,
        #[serde(default)]
        total: usize,
    },
    #[serde(rename = "chunkRun")]
    ChunkRun {
        id: u32,
        version: u32,
        start: u32,
        #[serde(default)]
        submitted: bool,
    },
    #[serde(rename = "chunkResult")]
    ChunkResult(output::Results),
    Popout {
        result: output::Results,
        session: String,
    },
    Redraw,
    #[serde(rename = "plotsLost")]
    PlotsLost,
    Chunks {
        chunks: Vec<output::Restored>,
    },
    #[serde(rename = "chunkPlot")]
    ChunkPlot(output::Drawn),
    Parameters(parameters::Form),
    Picked(parameters::Picked),
    #[serde(rename = "plotStatus")]
    PlotStatus {
        text: String,
    },
    #[serde(rename = "exportFolder")]
    ExportFolder {
        label: String,
    },
    #[serde(rename = "exportOpen")]
    ExportOpen {
        settings: Option<export::Settings>,
        width: u32,
        height: u32,
    },
    Exported {
        error: Option<String>,
        #[serde(default)]
        cancelled: bool,
    },
    #[serde(rename = "dataExported")]
    DataExported {
        #[serde(default)]
        busy: bool,
        message: Option<String>,
        error: Option<String>,
    },
    Copied {
        error: Option<String>,
    },
    Packages {
        session: String,
        packages: Option<Vec<Package>>,
        error: Option<String>,
    },
    Outdated {
        session: String,
        packages: Option<Vec<packages::OutdatedPackage>>,
        error: Option<String>,
    },
    #[serde(rename = "packageBrowse")]
    PackageBrowse {
        path: String,
    },
    Table {
        filters: Option<Vec<Filter>>,
        generation: Option<u32>,
        #[serde(default)]
        failed: bool,
        search: Option<String>,
        sort: Option<usize>,
        down: Option<bool>,
        table: Option<Table>,
        error: Option<String>,
    },
    // The header distributions the table asked for, or none when R could not count them.
    Summaries {
        request: u32,
        #[serde(default)]
        summaries: Option<Vec<Facet>>,
    },
    Help {
        #[serde(default)]
        topic: String,
        package: Option<String>,
        search: Option<String>,
        vignette: Option<String>,
        html: Option<String>,
        error: Option<String>,
        #[serde(default, rename = "hasExamples")]
        has_examples: bool,
    },
    Command(Command),
    History {
        commands: Vec<Command>,
    },
    #[serde(rename = "commandId")]
    CommandId {
        command: Option<u32>,
    },
    Finished {
        id: u32,
        status: String,
        // None when R ended before the command finished.
        #[serde(default, rename = "durationMs")]
        duration_ms: Option<u64>,
        #[serde(rename = "cpuMs")]
        cpu_ms: Option<u64>,
        #[serde(rename = "plotPages")]
        plot_pages: Option<usize>,
    },
    Rejected {
        session: String,
    },
    Output {
        text: String,
        #[serde(default)]
        marks: Vec<Mark>,
    },
    Error {
        text: String,
    },
    Clear,
    Route {
        pane: Option<String>,
        button: Option<String>,
        #[serde(default)]
        focus: bool,
    },
    Recall {
        #[serde(default)]
        id: Option<u32>,
        text: String,
        focus: Option<bool>,
    },
    #[serde(rename = "gotoLine")]
    GotoLine {
        line: usize,
        #[serde(default)]
        column: u32,
        end: Option<(usize, u32)>,
    },
    #[serde(rename = "sourceCommand")]
    SourceCommand {
        action: String,
        #[serde(default, rename = "requestId")]
        request_id: Option<u32>,
        #[serde(default)]
        title: Option<String>,
        #[serde(default, rename = "newName")]
        new_name: Option<String>,
        #[serde(default)]
        width: Option<usize>,
        #[serde(default)]
        line: Option<usize>,
        #[serde(default)]
        snippet: Option<String>,
        #[serde(default)]
        echo: Option<bool>,
    },
    Breakpoints {
        lines: Vec<usize>,
        installed: Vec<usize>,
    },
    Formatted {
        version: u32,
        from: u32,
        to: u32,
        text: Option<String>,
        error: Option<String>,
    },
    Insert {
        text: String,
    },
}

#[derive(Default, PartialEq)]
enum PackageLoad {
    #[default]
    Idle,
    Waiting,
    Reading,
}

/// The first and last line of a part of the document, from one.
type Lines = Option<(usize, usize)>;

#[derive(Default)]
struct Ui {
    snapshot: u32,
    source: crate::source::Source,
    hints: assistance::Hints,
    version: u32,
    dirty: Option<crate::source::Edit>,
    selection: Option<(u32, u32, u32, bool)>,
    // The run shown under the selected chunk, and whether the chunk changed since.
    selected_output: Option<(u32, bool)>,
    caret_lines: Option<(u32, u32, Lines)>,
    pending: bool,
    save: Option<Action<'static>>,
    // A build waits like Save, so it never runs files older than Source shows.
    build: Option<Action<'static>>,
    // A cross-view Build button waits for pending Source edits before routing to Inspector.
    // A pane, the button to press in it, and whether it takes focus (e.g. a confirmation popover).
    route_after_edit: Option<(&'static str, &'static str, bool)>,
    keys: bool,
    shortcuts: Option<Keymap>,
    // What R says can join a plot with +.
    layers: HashSet<String>,
    native_pipe: bool,
    session: String,
    // R version and PID of the selected session, as the Console bar shows them.
    label: String,
    shiny: Option<u32>,
    ready: bool,
    continuation: Option<u32>,
    execution: Option<u32>,
    prompt: Option<u32>,
    restore_console: bool,
    debug_draft: String,
    debug_scope: Option<DebugScope>,
    restore_frame: bool,
    submitted: Option<String>,
    // The chunks left in a run of several and the command now running.
    queue: Option<Queue>,
    running_command: Option<u32>,
    last_command: Option<u32>,
    queued_lines: Vec<usize>,
    // Whether R can run a chunk now or after the code it runs.
    queues: bool,
    // How many waiting chunks an error, Stop or an edit left out.
    skipped: usize,
    outputs: output::Outputs,
    // UTF-16 offsets of the folded lines in order.
    folds: Vec<usize>,
    // 1-based line numbers with active Source breakpoints.
    breakpoints: std::collections::BTreeSet<usize>,
    // 1-based first and last line of the statement R is paused at.
    stopped: Option<(usize, usize)>,
    // The execution and prompt whose line was last brought into view.
    shown_stop: Option<(u64, u64)>,
    // The chunk options being edited, and whether new ones become #| lines.
    options: Option<options::Draft>,
    form: Option<parameters::Form>,
    find: find::Find,
    quarto: bool,
    // True while the Inspector Viewer holds an active Markdown report preview.
    preview_markdown: bool,
    outline: String,
    history: Vec<Command>,
    cursor: usize,
    draft: String,
    objects: Vec<Binding>,
    search_path: Vec<String>,
    active_env: String,
    env_objects: Option<(String, Vec<Binding>, usize)>,
    // R counted more objects than it listed, so a Clear count cannot be confirmed.
    partial: bool,
    // R's own object count, which a restart confirmation names.
    object_count: usize,
    installs: Vec<RInstall>,
    // The R a confirmed restart switches to. None restarts the current R.
    restart_path: Option<String>,
    // The object count the confirmation names, which the host checks again.
    restart_count: usize,
    expanded: Option<(String, String)>,
    pinned: std::collections::BTreeSet<String>,
    plot_id: Option<usize>,
    sharing: bool,
    shared: bool,
    packages: Vec<Package>,
    package_load: PackageLoad,
    visited: Vec<HelpVisit>,
    place: usize,
    help_has_page: bool,
    help_has_examples: bool,
    // Selected cell (row, Some(col)) or whole row (row, None) in Data Viewer.
    selected_cell: Option<(usize, Option<usize>)>,
    exporting_data: bool,
    table: Option<Table>,
    vertical: super::ScrollTrack,
    horizontal: super::ScrollTrack,
    painted_rows: Range<usize>,
    painted_cols: Range<usize>,
    sort: Option<(usize, bool)>,
    filters: Vec<Filter>,
    // The column the filter form is open for, and the levels picked there.
    filter_col: Option<usize>,
    filter_pick: Vec<String>,
    // Each header's distribution with the state of filters and data it was counted in.
    headers: std::collections::HashMap<usize, (u32, Option<Facet>)>,
    header_state: u32,
    header_id: u32,
    header_request: Option<u32>,
    header_cols: Vec<usize>,
    // The state with a column R could not summarise. Its columns are then asked for one at a time.
    header_single: Option<u32>,
    loading: bool,
    stale: bool,
}

// These sizes match the table rules in workbench.css and table_window in session.R.
const ROW_HEIGHT: usize = 24;
const HEADER_HEIGHT: usize = 78;
// Horizontal window offsets must remain stable even for columns outside the loaded slice.
const COLUMN_WIDTH: usize = 88;
const WINDOW_ROWS: usize = 100;
const WINDOW_COLS: usize = 30;

thread_local! { static UI: RefCell<Ui> = RefCell::default(); }

fn el(id: &str) -> HtmlElement {
    web_sys::window()
        .unwrap()
        .document()
        .unwrap()
        .get_element_by_id(id)
        .unwrap()
        .unchecked_into()
}
fn area(id: &str) -> HtmlTextAreaElement {
    el(id).unchecked_into()
}
fn field(id: &str) -> HtmlInputElement {
    el(id).unchecked_into()
}
fn empty(icon: &str, title: &str, hint: &str) -> String {
    format!(
        "<div class='empty'><svg><use href='#i-{icon}'/></svg><strong>{title}</strong><span>{hint}</span></div>"
    )
}
fn disabled(id: &str, yes: bool) {
    el(id).toggle_attribute_with_force("disabled", yes).unwrap();
}
fn focus(id: &str) {
    let options = web_sys::FocusOptions::new();
    // Source keeps its scroll position. A command that moves the caret shows it.
    options.set_prevent_scroll(id == "script");
    let mut target = el(id);
    // VS Code's tab line can stand in for a pane's own buttons, and it takes no focus from a page.
    if target.offset_parent().is_none() && !target.hidden() {
        if target.closest("#lower > .bar").unwrap().is_some() {
            target = el(if field("answer").offset_parent().is_some() {
                "answer"
            } else {
                "input"
            });
        } else if target.closest("#jobs > .toolbar").unwrap().is_some() {
            target = el("jobs");
        }
    }
    let _ = target.focus_with_options(&options);
}
fn listen<E: FromWasmAbi + 'static>(
    target: &web_sys::EventTarget,
    name: &str,
    handler: impl FnMut(E) + 'static,
) {
    let callback = Closure::<dyn FnMut(E)>::new(handler);
    target
        .add_event_listener_with_callback(name, callback.as_ref().unchecked_ref())
        .unwrap();
    callback.forget();
}
use wasm_bindgen::convert::FromWasmAbi;

fn click(id: &str, f: impl Fn() + 'static) {
    listen(&el(id), "click", move |_: web_sys::Event| f());
}

// Chromium spins a focused number field on wheel; values are typed, never scrolled (design.md).
fn prevent_number_wheel(target: &web_sys::EventTarget) {
    listen(target, "wheel", |e: web_sys::Event| {
        if let Some(input) = e
            .target()
            .and_then(|t| t.dyn_into::<HtmlInputElement>().ok())
            && input.type_() == "number"
            && web_sys::window()
                .and_then(|w| w.document())
                .and_then(|d| d.active_element())
                .as_deref()
                == Some(input.as_ref())
        {
            e.prevent_default();
        }
    });
}

#[wasm_bindgen]
pub fn source_resized() {
    UI.with_borrow_mut(|ui| {
        ui.resize_outputs();
        ui.reposition_source();
    });
}

#[wasm_bindgen]
pub fn source_settled() {
    // A drag can rest with the button held. It settles when the button is released.
    if !resizing() {
        UI.with_borrow_mut(Ui::settle);
    }
}

#[wasm_bindgen]
pub fn restyle() {
    UI.with_borrow_mut(Ui::restyle);
}

fn row_index(event: &MouseEvent, attribute: &str) -> Option<usize> {
    let target = event.target()?.unchecked_into::<HtmlElement>();
    let row = target.closest(&format!("[{attribute}]")).unwrap()?;
    row.get_attribute(attribute)?.parse().ok()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ViewMode {
    Workbench,
    Source,
    Data,
    Profile,
    Pane(&'static str),
}

// The tabs that VS Code shows as panes around the files. The host has the same names.
const PANES: [&str; 11] = [
    "console",
    "terminal",
    "jobs",
    "environment",
    "history",
    "connections",
    "build",
    "plots",
    "packages",
    "help",
    "viewer",
];

fn view_mode() -> ViewMode {
    let view = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.body())
        .and_then(|b| b.get_attribute("data-view"));
    match view.as_deref() {
        Some("source") => ViewMode::Source,
        Some("data") => ViewMode::Data,
        Some("profile") => ViewMode::Profile,
        // Save Plot as Image in a tab of its own shows only the dialog of that pane.
        Some("export") => ViewMode::Pane("plots"),
        // Help in an editor tab of its own reuses the Help pane without a second popout button.
        Some("help-window") => ViewMode::Pane("help"),
        Some(view) => PANES
            .into_iter()
            .find(|pane| *pane == view)
            .map_or(ViewMode::Workbench, ViewMode::Pane),
        None => ViewMode::Workbench,
    }
}

fn pane_owner(name: &str) -> &'static str {
    PANES
        .into_iter()
        .find(|pane| *pane == name)
        .unwrap_or("source")
}

fn owns_pane(name: &str) -> bool {
    match view_mode() {
        ViewMode::Workbench => true,
        ViewMode::Source | ViewMode::Data => pane_owner(name) == "source",
        ViewMode::Profile => false,
        ViewMode::Pane(pane) => pane == name,
    }
}

fn set_source_status(text: &str) {
    el(if owns_pane("console") {
        "state"
    } else {
        "source-state"
    })
    .set_inner_text(text);
}

// Selects a tab without loading its content, so it is safe while UI is borrowed.
fn select(name: &str) {
    if !owns_pane(name) {
        send(Action::Route {
            target: pane_owner(name),
            button: None,
            focus: false,
        });
        return;
    }
    let Some(selected) = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.get_element_by_id(&format!("tab-{name}")))
        .and_then(|e| e.dyn_into::<HtmlElement>().ok())
    else {
        return;
    };
    let tabs = selected.parent_element().unwrap().children();
    for i in 0..tabs.length() {
        let tab: HtmlElement = tabs.item(i).unwrap().unchecked_into();
        let on = tab == selected;
        tab.set_attribute("aria-selected", if on { "true" } else { "false" })
            .unwrap();
        tab.set_tab_index(if on { 0 } else { -1 });
        el(&tab.get_attribute("aria-controls").unwrap()).set_hidden(!on);
    }
    let in_inspect = matches!(name, "environment" | "history" | "connections" | "build");
    desk_class("viewing", !in_inspect && !el("viewer").hidden());
}

fn desk_class(name: &str, on: bool) {
    el("desk").class_list().toggle_with_force(name, on).unwrap();
}

fn expand_data(on: bool) {
    el("expand-data")
        .set_attribute("aria-pressed", if on { "true" } else { "false" })
        .unwrap();
    desk_class("expanded", on);
}

fn show(name: &str) {
    if !owns_pane(name) {
        send(Action::Route {
            target: pane_owner(name),
            button: None,
            focus: false,
        });
        return;
    }
    select(name);
    match name {
        "terminal" => open_terminal(),
        "history" => UI.with_borrow(Ui::history),
        "connections" => connections::refresh(),
        "packages" => UI.with_borrow_mut(Ui::load_packages),
        _ => {}
    }
}

fn show_and_focus(name: &str) {
    if !owns_pane(name) {
        send(Action::Route {
            target: pane_owner(name),
            button: None,
            focus: true,
        });
        return;
    }
    show(name);
    // VS Code has the tab of a pane.
    if let ViewMode::Pane(pane) = view_mode() {
        focus(pane);
    } else {
        focus(&format!("tab-{name}"));
    }
}

fn visible(origin: usize, offset: usize, length: usize, unit: usize) -> Range<usize> {
    origin + offset / unit..origin + (offset + length).div_ceil(unit)
}

fn ask_help(topic: &str) {
    let trimmed = topic.trim();
    if trimmed.is_empty() {
        if !owns_pane("help") {
            send(Action::Route {
                target: "help",
                button: Some("topic"),
                focus: true,
            });
            return;
        }
        show("help");
        focus("topic");
        return;
    }
    show("help");
    if let Some(query) = trimmed.strip_prefix("??") {
        let query = query.trim();
        if query.is_empty() {
            focus("topic");
            return;
        }
        let (package, search) = split_topic(query);
        send(Action::Help {
            topic: "",
            package,
            search: Some(search),
            vignette: None,
        });
        return;
    }
    let (package, topic) = split_topic(trimmed);
    send(Action::Help {
        topic,
        package,
        search: None,
        vignette: None,
    });
}

fn show_grid() {
    el("editor").set_hidden(true);
    el("source-header").set_hidden(true);
    el("data").set_hidden(false);
    desk_class("grid", true);
    focus("grid");
}

fn show_console() {
    if !owns_pane("console") {
        send(Action::Route {
            target: "console",
            button: None,
            focus: true,
        });
        return;
    }
    show("console");
    focus(if el("response").hidden() {
        "input"
    } else {
        "answer"
    });
}

// A message or a warning in R's output: start and end in UTF-16 units, and 1 for a warning.
type Mark = (usize, usize, u8);

fn marked(text: &str, marks: &[Mark]) -> String {
    let mut html = String::with_capacity(text.len());
    let (mut byte, mut unit) = (0, 0);
    // Marks come in order, so one walk finds every border.
    let mut take = |until: usize| {
        let from = byte;
        for c in text[from..].chars() {
            if unit >= until {
                break;
            }
            unit += c.len_utf16();
            byte += c.len_utf8();
        }
        // HTML would read a carriage return as a line break. Plain text does not.
        escape(&text[from..byte]).replace('\r', "&#13;")
    };
    for &(start, end, warning) in marks {
        html.push_str(&take(start));
        let class = if warning == 1 { "warned" } else { "said" };
        write!(html, "<span class='{class}'>{}</span>", take(end)).unwrap();
    }
    html.push_str(&take(usize::MAX));
    html
}

fn append(class: &str, text: &str, marks: &[Mark]) {
    if !owns_pane("console") {
        return;
    }
    let session = el("session");
    let follow = session.scroll_top() + session.client_height() >= session.scroll_height() - 8;
    let log = el("log");
    let line = log.owner_document().unwrap().create_element("div").unwrap();
    line.set_class_name(class);
    if matches!(class, "command" | "agent") {
        line.set_inner_html(&format!("<div>{}</div>", highlight(text)));
    } else if marks.is_empty() {
        line.set_text_content(Some(text));
    } else {
        line.set_inner_html(&marked(text, marks));
    }
    if log.child_element_count() >= 40 {
        log.first_element_child().unwrap().remove();
    }
    log.append_child(&line).unwrap();
    if follow {
        session.set_scroll_top(session.scroll_height());
    }
}

fn set_input(value: &str) {
    area("input").set_value(value);
}

enum RunTarget {
    Console,
    Statement { advance: bool },
    // The chunk whose button was pressed, or the one holding the caret.
    Chunk(Option<u32>),
}

struct Queue {
    session: String,
    // Where each chunk starts and ends. Edits move them.
    left: std::collections::VecDeque<Range<usize>>,
    // The command to wait for, once the host has named it, and whether it completed.
    command: Option<u32>,
    done: bool,
}

mod assistance;
mod build;
mod connections;
mod export;
mod find;
mod fold;
mod history;
mod import;
mod jobs;
mod options;
mod output;
mod packages;
mod parameters;
mod profile;
mod report;
mod viewer;
mod visual;
use viewer::viewer_events;

enum Submission<'a> {
    Source(Range<usize>),
    Console(String),
    Command(&'a str),
    Cancel,
}

impl Ui {
    fn publish_place(&mut self) {
        let offset = assistance::head();
        let at = self.source.byte(offset);
        let line = self.source.row(at) + 1;
        let part = self
            .source
            .part_at(at)
            .map(|(first, last)| (first + 1, last + 1));
        let next = Some((self.version, offset, part));
        if self.caret_lines != next {
            self.caret_lines = next;
            let version = self.version;
            send(Action::Place {
                version,
                offset,
                line,
                part,
            });
        }
    }

    fn publish_selection(&mut self, (start, end): (u32, u32)) {
        let current = !self.pending && el("conflict").hidden();
        let whole = (current && start == end)
            .then(|| self.source.current_chunk(start, end))
            .flatten();
        let (from, to) = whole.as_ref().map_or((start, end), |body| {
            (
                self.source.offset(body.start) as u32,
                self.source.offset(body.end) as u32,
            )
        });
        if current {
            self.publish_place();
        }
        let selected = current && from < to;
        // Selecting exactly the body and leaving a caret inside it have different scopes.
        let output = whole
            .as_ref()
            .and_then(|body| self.chunk_output(body.start));
        let next = selected.then_some((self.version, from, to, whole.is_some()));
        if self.selection != next || self.selected_output != output {
            self.selection = next;
            self.selected_output = output;
            send(Action::Selection {
                version: self.version,
                start: from,
                end: if selected { to } else { from },
                whole: whole.as_ref().map(|_| true),
                output: output.map(|(command, _)| command),
                stale: output.map(|(_, stale)| stale),
                chunk: (selected && self.source.literate()).then(|| {
                    self.source
                        .code(self.source.byte(start), self.source.byte(end))
                        .is_some()
                }),
            });
        }
    }

    fn sync_edit(&mut self) {
        // The line R paused at is only true of the code R read. An edit further down leaves the mark
        // until the host has compared the function.
        if let (Some(edit), Some((_, last))) = (self.dirty, self.stopped)
            && self.source.row(self.source.byte(edit.from as u32)) < last
        {
            self.stopped = None;
            self.draw_source();
        }
        if self.pending || !el("conflict").hidden() {
            return;
        }
        if let Some(edit) = self
            .dirty
            .take()
            .filter(|e| e.from != e.to || e.from != e.end)
        {
            send(Action::Edit {
                version: self.version,
                from: edit.from,
                to: edit.to,
                text: self.source.inserted(edit),
            });
            self.pending = true;
            if self.source.literate() {
                disabled("preview-data", true);
                disabled("preview-draft", true);
                disabled("preview-reuse", true);
            }
        } else {
            if let Some(action) = self.save.take() {
                send(action);
            }
            // The session of the click, so a later session refuses it.
            if let Some(action) = self.build.take() {
                send(action);
            }
            if let Some((target, button, focus)) = self.route_after_edit.take() {
                send(Action::Route {
                    target,
                    button: Some(button),
                    focus,
                });
            }
        }
    }

    fn execute(&mut self, target: RunTarget) {
        let source = !matches!(target, RunTarget::Console);
        let advance = matches!(target, RunTarget::Statement { advance: true });
        if self.submitted.is_some() || !self.ready && (source || self.continuation.is_none()) {
            return;
        }
        if source && !el("conflict").hidden() {
            set_source_status("Resolve the Source conflict first.");
            return;
        }
        let editor = area(if source { "script" } else { "input" });
        if source {
            if self.source.text.is_empty() {
                return;
            }
            let start = editor.selection_start().unwrap().unwrap();
            let end = editor.selection_end().unwrap().unwrap();
            let (start, end) = if let RunTarget::Chunk(chosen) = target {
                if self.pending {
                    set_source_status("Waiting for edits. Run the chunk again when synchronized.");
                    return;
                }
                let Some(body) = self
                    .source
                    .current_chunk(chosen.unwrap_or(start), chosen.unwrap_or(end))
                else {
                    set_source_status("Place the cursor inside a complete R chunk");
                    return;
                };
                (
                    self.source.offset(body.start) as u32,
                    self.source.offset(body.end) as u32,
                )
            } else {
                (start, end)
            };
            let Some(range) = self
                .source
                .code(self.source.byte(start), self.source.byte(end))
            else {
                set_source_status("Place the cursor inside one R chunk");
                return;
            };
            set_source_status("");
            let offset = self.source.offset(range.start) as u32;
            let (code, next) = execution(
                &self.source.text[range.clone()],
                start - offset,
                end - offset,
                advance,
            );
            let code = range.start + code.start..range.start + code.end;
            if self.source.text[code.clone()].trim().is_empty() {
                return;
            }
            self.submit(Submission::Source(code));
            if let Some(n) = next {
                editor.set_selection_range(n + offset, n + offset).unwrap();
            }
        } else {
            let value = editor.value();
            if !value.trim().is_empty() || self.continuation.is_some() {
                self.submit(Submission::Console(value));
            }
        }
    }

    /// Runs a chunk, or lets it wait for R. A waiting chunk leaves the queue again.
    fn run_chunk(&mut self, body: usize) {
        let chunk = self.source.whole(body);
        if let Some(queue) = &mut self.queue
            && let Some(i) = queue
                .left
                .iter()
                .position(|at| Some(at.start) == chunk.as_ref().map(|c| c.start))
        {
            queue.left.remove(i);
            return self.show_queue();
        }
        self.run_chunks([body]);
    }

    // Runs chunks one at a time so each keeps its own Console entry and source line. Chunks
    // chosen while R works come after those that wait already, like in RStudio.
    fn run_chunks(&mut self, bodies: impl IntoIterator<Item = usize>) -> bool {
        if !self.queues {
            set_source_status("R cannot take chunks now");
            return false;
        }
        if !el("conflict").hidden() {
            set_source_status("Resolve the Source conflict first.");
            return false;
        }
        let bodies: Vec<_> = bodies.into_iter().collect();
        if bodies.is_empty() {
            set_source_status("No R chunks to run here");
            return false;
        }
        if self.queue.is_none() {
            self.skipped = 0;
        }
        let running = self.running_command;
        let queue = self.queue.get_or_insert_with(|| Queue {
            session: self.session.clone(),
            left: Default::default(),
            command: running,
            done: running.is_none() && self.submitted.is_none(),
        });
        for chunk in bodies
            .into_iter()
            .filter_map(|body| self.source.whole(body))
        {
            if queue.left.iter().all(|at| at.start != chunk.start) {
                queue.left.push_back(chunk);
            }
        }
        self.next_chunk();
        self.show_queue();
        true
    }

    // An error, Stop or another session ends the run. Nothing is replayed. A chunk runs as it
    // reads when its turn comes, and only once VS Code has the same text.
    fn next_chunk(&mut self) {
        if self.pending || self.dirty.is_some() || self.submitted.is_some() || !self.ready {
            return;
        }
        let Some(mut queue) = self.queue.take_if(|queue| queue.done) else {
            return;
        };
        if queue.session != self.session {
            return self.show_queue();
        }
        while let Some(chunk) = queue.left.pop_front() {
            let Some(body) = self.source.fenced(chunk.start) else {
                self.skipped += 1;
                continue;
            };
            self.execute(RunTarget::Chunk(Some(body as u32)));
            if self.submitted.is_some() {
                queue.command = None;
                queue.done = false;
                self.queue = Some(queue);
                break;
            }
        }
        if self.queue.is_none() && self.skipped > 0 {
            set_source_status(&self.skipped_text());
        }
        self.show_queue();
    }

    /// Marks the waiting chunks and tells the host their lines, so Copilot can see them.
    fn show_queue(&mut self) {
        if self
            .queue
            .as_ref()
            .is_some_and(|q| q.left.is_empty() && q.done)
        {
            self.queue = None;
        }
        self.tell_queue();
        self.draw_source();
    }

    fn tell_queue(&mut self) {
        let lines: Vec<_> = self
            .queued()
            .map(|at| self.source.row(self.source.byte(at as u32)) + 1)
            .collect();
        if lines != self.queued_lines {
            send(Action::Queued { lines: &lines });
            self.queued_lines = lines;
        }
    }

    fn drop_queue(&mut self) {
        if let Some(queue) = self.queue.take() {
            self.skipped += queue.left.len();
            if self.ready && self.skipped > 0 {
                set_source_status(&self.skipped_text());
            }
            self.show_queue();
        }
    }

    fn skipped_text(&self) -> String {
        match self.skipped {
            1 => "1 waiting chunk did not run".into(),
            n => format!("{n} waiting chunks did not run"),
        }
    }

    fn queued(&self) -> impl Iterator<Item = usize> {
        let chunks = self.queue.iter().flat_map(|queue| &queue.left);
        chunks.map(|chunk| chunk.start)
    }

    fn submit(&mut self, submission: Submission) {
        let (code, source_line) = match &submission {
            Submission::Source(range) => (
                &self.source.text[range.clone()],
                Some(self.source.row(range.start) + 1),
            ),
            Submission::Console(value) => (value.as_str(), None),
            Submission::Command(code) => (*code, None),
            Submission::Cancel => ("", None),
        };
        let chunk = match &submission {
            Submission::Source(range) if self.source.literate() => Some(range.start),
            _ => None,
        };
        el("state").set_inner_text("Waiting for R…");
        send(Action::Execute {
            code,
            session: &self.session,
            version: source_line.map(|_| self.version),
            chunk: chunk.map(|byte| self.source.offset(byte)),
            source_line,
            prompt: matches!(submission, Submission::Console(_)),
            continuation: self.continuation,
            cancel: self.continuation.is_some() && code.trim().is_empty(),
        });
        self.submitted = Some(match submission {
            Submission::Console(value) => value,
            Submission::Cancel => area("input").value(),
            _ => String::new(),
        });
        if let Some(byte) = chunk {
            self.chunk_started(byte, None);
        }
    }

    fn cancel_input(&mut self) {
        if self.continuation.is_some() && self.submitted.is_none() {
            self.submit(Submission::Cancel);
        }
    }

    fn respond(&mut self, interrupt: bool) {
        if !interrupt && self.prompt.is_none() {
            return;
        }
        let Some(execution) = self.execution.take() else {
            return;
        };
        let answer = field("answer");
        send(Action::Respond {
            session: &self.session,
            execution,
            prompt: self.prompt,
            answer: (!interrupt).then(|| answer.value()).as_deref(),
            frame: None,
            interrupt,
        });
        answer.set_value("");
        self.restore_console = self.prompt.is_some();
        answer.set_disabled(true);
        disabled("send-answer", true);
        disabled("interrupt", true);
        el("state").set_inner_text(if interrupt {
            "Requesting interrupt…"
        } else {
            "Sending input…"
        });
    }

    fn view(&mut self, index: usize) {
        let bindings = self.visible_bindings();
        if self.ready
            && self.submitted.is_none()
            && let Some(item) = bindings.get(index)
        {
            let code = format!("View({})", item.code.as_ref().unwrap_or(&item.name));
            self.submit(Submission::Command(&code));
        }
    }

    fn visible_bindings(&self) -> &[Binding] {
        if let Some(scope) = &self.debug_scope {
            return &scope.objects;
        }
        if !self.active_env.is_empty()
            && self.active_env != ".GlobalEnv"
            && let Some((name, rows, _)) = &self.env_objects
            && name == &self.active_env
        {
            return rows;
        }
        &self.objects
    }

    fn render_env_menu(&self) {
        let current = if self.active_env.is_empty() {
            ".GlobalEnv"
        } else {
            self.active_env.as_str()
        };
        let mut html = String::new();
        let list: Vec<&str> = if self.search_path.is_empty() {
            vec![".GlobalEnv"]
        } else {
            self.search_path.iter().map(String::as_str).collect()
        };
        for name in list {
            let label = if name == ".GlobalEnv" {
                "Global Environment"
            } else {
                name
            };
            let checked = name == current;
            write!(
                html,
                "<button role='menuitemradio' aria-checked='{checked}' data-env='{}'>{}</button>",
                escape(name),
                escape(label)
            )
            .unwrap();
        }
        html.push_str(
            "<hr class='menu-sep'/>\
             <button role='menuitem' id='env-import-item'>Import Dataset…</button>\
             <button role='menuitem' id='env-load-ws'>Load Workspace…</button>\
             <button role='menuitem' id='env-save-ws'>Save Workspace…</button>\
             <button role='menuitem' id='env-gc'>Free Unused Memory (gc)</button>",
        );
        el("env-menu").set_inner_html(&html);
    }

    fn update_env_header(&self) {
        let current = if self.active_env.is_empty() {
            ".GlobalEnv"
        } else {
            self.active_env.as_str()
        };
        let label = if current == ".GlobalEnv" {
            "Global Environment"
        } else {
            current
        };
        el("global-label").set_inner_text(label);
        let count_text = if current == ".GlobalEnv" {
            if self.object_count > self.objects.len() {
                format!("{} / {}", self.objects.len(), self.object_count)
            } else {
                self.object_count.to_string()
            }
        } else if let Some((name, _, count)) = &self.env_objects
            && name == current
        {
            count.to_string()
        } else {
            "…".to_owned()
        };
        el("count").set_inner_text(&count_text);
        // The section headers count what is shown. This says only that R has more.
        let more = current == ".GlobalEnv" && self.object_count > self.objects.len();
        el("count").set_hidden(!more);
    }

    fn viewport(&mut self) -> (Range<usize>, Range<usize>) {
        let Some(table) = &self.table else {
            return (0..0, 0..0);
        };
        let grid = el("grid");
        let height = (grid.client_height() as usize).saturating_sub(HEADER_HEIGHT);
        let width = (grid.client_width() as usize).saturating_sub(table.name_width());
        let top = grid.scroll_top().max(0) as usize;
        let left = grid.scroll_left().max(0) as usize;
        let origin = (self.vertical.origin, self.horizontal.origin);
        let y = self.vertical.follow(top, height, ROW_HEIGHT, table.rows);
        if top != y {
            grid.set_scroll_top(y as i32);
        }
        let rows = visible(self.vertical.origin, y, height, ROW_HEIGHT);
        let cols = if table.cols <= WINDOW_COLS {
            let mut edge = 0;
            let mut start = table.col;
            let mut end = table.col;
            for col in table.loaded_cols() {
                if edge < left + width {
                    end = col + 1;
                }
                edge += table.column_width(col);
                if edge <= left {
                    start = col + 1;
                }
            }
            start..end
        } else {
            let x = self
                .horizontal
                .follow(left, width, COLUMN_WIDTH, table.cols);
            if left != x {
                grid.set_scroll_left(x as i32);
            }
            visible(self.horizontal.origin, x, width, COLUMN_WIDTH)
        };
        if origin != (self.vertical.origin, self.horizontal.origin) {
            self.painted_rows = 0..0;
            self.painted_cols = 0..0;
        }
        (rows, cols)
    }

    // Loads the rows and columns around the viewport. One request runs at a time.
    fn load_table(&mut self) {
        if self.loading || !self.ready || el("data").hidden() {
            return;
        }
        let (rows, cols) = self.viewport();
        self.fetch_window(rows, cols);
    }

    fn fetch_window(&mut self, rows: Range<usize>, cols: Range<usize>) {
        let Some(table) = &self.table else {
            self.request_table(0, 0);
            return;
        };
        let row = next_window(rows, table.loaded_rows(), WINDOW_ROWS, table.rows);
        let col = if table.cols <= WINDOW_COLS {
            None
        } else {
            next_window(cols, table.loaded_cols(), WINDOW_COLS, table.cols)
        };
        if !self.stale && row.is_none() && col.is_none() {
            return;
        }
        self.request_table(row.unwrap_or(table.row), col.unwrap_or(table.col));
    }

    fn request_table(&mut self, row: usize, col: usize) {
        self.stale = false;
        self.loading = true;
        el("grid").set_attribute("aria-busy", "true").unwrap();
        viewer::label("data-size", "Loading rows…");
        disabled("export-data", true);
        send(Action::Table {
            filters: &self.filters,
            facet: self.filter_col,
            row,
            col,
            sort: self.sort.map(|(column, _)| column),
            down: self.sort.is_some_and(|(_, down)| down),
            search: &field("data-filter").value(),
        });
    }

    fn reload_table_from_top(&mut self) {
        self.painted_rows = 0..0;
        self.clear_cell_selection();
        el("reset-data").set_hidden(false);
        self.vertical = Default::default();
        el("grid").set_scroll_top(0);
        self.stale = true;
        el("data-size").set_inner_text("Waiting for R…");
        self.load_table();
    }

    fn sort_by(&mut self, column: usize) {
        self.sort = match self.sort {
            Some((current, false)) if current == column => Some((column, true)),
            Some((current, true)) if current == column => None,
            _ => Some((column, false)),
        };
        self.reload_table_from_top();
    }

    fn receive_table(&mut self, mut table: Table, generation: Option<u32>, failed: bool) {
        self.loading = false;
        // A delayed scroll reply can belong to a position we have already left.
        // A changed result size must be applied first so the browser can clamp it.
        if !failed
            && !table.open
            && !self.stale
            && generation.is_some()
            && self
                .table
                .as_ref()
                .is_some_and(|old| old.rows == table.rows && old.cols == table.cols)
        {
            let (rows, cols) = self.viewport();
            let old = self.table.as_ref().unwrap();
            let missed = |view: Range<usize>, current: Range<usize>, incoming: Range<usize>| {
                if view.is_empty() || incoming.is_empty() {
                    return false;
                }
                // Reversing during prefetch must not uncover cells we already have.
                let covers =
                    |window: &Range<usize>| window.start <= view.start && window.end >= view.end;
                view.end <= incoming.start
                    || incoming.end <= view.start
                    || (covers(&current) && !covers(&incoming))
            };
            self.stale = missed(rows, old.loaded_rows(), table.loaded_rows())
                || missed(cols, old.loaded_cols(), table.loaded_cols());
        }
        if self.stale && !table.open {
            self.load_table();
            return;
        }
        // A replaced binding can shrink past the requested window. Re-read
        // from the start before exposing an empty or partial slice as current.
        if !failed
            && !table.open
            && ((table.row > 0 && table.row >= table.rows)
                || (table.col > 0 && (table.col >= table.cols || table.cols <= WINDOW_COLS)))
        {
            self.vertical = Default::default();
            self.horizontal = Default::default();
            el("grid").set_scroll_top(0);
            el("grid").set_scroll_left(0);
            self.request_table(0, 0);
            return;
        }
        el("grid").remove_attribute("aria-busy").unwrap();
        el("data-error").set_hidden(true);
        if table.open {
            self.exporting_data = false;
            self.stale = false;
            self.sort = None;
            self.filters.clear();
            self.selected_cell = None;
            self.vertical = Default::default();
            self.horizontal = Default::default();
            self.drop_filter();
            self.headers.clear();
            self.headers_changed();
            field("data-filter").set_value("");
            show_grid();
            el("grid").set_scroll_top(0);
            el("grid").set_scroll_left(0);
        } else if let Some((row, col)) = self.selected_cell
            && (row >= table.rows || col.is_some_and(|c| c >= table.cols))
        {
            self.selected_cell = None;
        }
        disabled("export-data", self.exporting_data);
        viewer::label("data-title", &table.title);
        let changed = table.open
            || self.table.as_ref().is_none_or(|old| {
                old.col != table.col
                    || !old
                        .columns
                        .iter()
                        .map(|c| (&c.name, &c.shape))
                        .eq(table.columns.iter().map(|c| (&c.name, &c.shape)))
            });
        // The same columns keep the user's choice of which to show, and their bars until R counts again.
        if let Some(old) = self.table.as_mut().filter(|_| !changed) {
            table.hidden = std::mem::take(&mut old.hidden);
        } else if table.cols <= WINDOW_COLS {
            self.headers.clear();
        }
        let size = table.size();
        viewer::label("data-size", &size);
        el("data-size").set_title(&size);
        el("data-title").set_title(&table.title);
        el("no-rows").set_hidden(table.rows != 0);
        viewer::label(
            "no-rows",
            if table.total == 0 {
                "This table has no rows."
            } else {
                "No matching rows. Try changing the filters."
            },
        );
        // Even a zoomed-out display must have scroll travel beyond the first
        // transport window. Allow for a partial item on each edge.
        let grid = el("grid").style();
        for (axis, limit, exceeds) in [
            (
                "max-height",
                HEADER_HEIGHT + (WINDOW_ROWS - 1) * ROW_HEIGHT,
                table.rows > WINDOW_ROWS,
            ),
            (
                "max-width",
                table.name_width() + (WINDOW_COLS - 1) * COLUMN_WIDTH,
                table.cols > WINDOW_COLS,
            ),
        ] {
            if exceeds {
                grid.set_property(axis, &format!("{limit}px")).unwrap();
            } else {
                grid.remove_property(axis).unwrap();
            }
        }
        let sheet = el("sheet").style();
        let height = super::ScrollTrack::extent(table.rows, ROW_HEIGHT) + HEADER_HEIGHT;
        let width = table.name_width()
            + if table.cols <= WINDOW_COLS {
                table.column_left(table.loaded_cols().end, 0)
            } else {
                super::ScrollTrack::extent(table.cols, COLUMN_WIDTH)
            };
        sheet
            .set_property("height", &format!("{height}px"))
            .unwrap();
        sheet.set_property("width", &format!("{width}px")).unwrap();
        let reuse = !table.open
            && generation.is_some()
            && (table.cols > WINDOW_COLS || !changed)
            && self.table.as_ref().is_some_and(|old| {
                (old.row != table.row || old.col != table.col)
                    && table.same_cells(old, &self.painted_rows, &self.painted_cols)
            });
        if !reuse {
            self.painted_rows = 0..0;
            self.painted_cols = 0..0;
        }
        self.table = Some(table);
        self.controls(changed);
        let (rows, cols) = self.viewport();
        self.draw_table(rows.clone(), cols.clone());
        if let Some(generation) = generation {
            send(Action::Displayed { generation });
        }
        if failed {
            self.table_error("The last refresh failed. Showing previous results.");
        } else if self.ready && !el("data").hidden() {
            self.fetch_window(rows, cols);
            self.request_headers();
        }
    }

    fn table_error(&mut self, error: &str) {
        self.loading = false;
        el("grid").remove_attribute("aria-busy").unwrap();
        disabled("export-data", true);
        el("data-error").set_inner_text(error);
        el("data-error").set_hidden(false);
        el("data-size").set_inner_text("Previous results · refresh failed");
        if self.stale {
            self.load_table();
        }
    }

    fn scroll_table(&mut self) {
        if self.table.is_none() || el("data").hidden() {
            return;
        }
        let (rows, cols) = self.viewport();
        self.draw_table(rows.clone(), cols.clone());
        if self.ready && !self.loading {
            self.fetch_window(rows, cols);
            self.request_headers();
        }
    }

    fn shift_columns(
        &self,
        table: &Table,
        body: &web_sys::Element,
        rows: Range<usize>,
        prior: &Range<usize>,
        cols: &Range<usize>,
    ) {
        let focus_before = body.owner_document().unwrap().active_element();
        let mut html = String::new();
        let mut update = |tr: &web_sys::Element, row: Option<usize>| {
            let label = tr.first_element_child().unwrap();
            for _ in prior.start..cols.start {
                label.next_element_sibling().unwrap().remove();
            }
            for _ in cols.end..prior.end {
                tr.last_element_child().unwrap().remove();
            }
            for (anchor, edge, entering) in [
                (&label, "afterend", cols.start..prior.start),
                (tr, "beforeend", prior.end..cols.end),
            ] {
                if entering.is_empty() {
                    continue;
                }
                html.clear();
                if let Some(i) = row {
                    table.write_cells(&mut html, i, &entering);
                } else {
                    self.write_headers(&mut html, table, entering);
                }
                anchor.insert_adjacent_html(edge, &html).unwrap();
            }
        };
        update(
            &el("cells").query_selector("thead tr").unwrap().unwrap(),
            None,
        );
        let mut next = body.first_element_child();
        for row in rows {
            let tr = next.unwrap();
            update(&tr, Some(row - table.row));
            next = tr.next_element_sibling();
        }
        if focus_before.is_some_and(|button| !button.is_connected()) {
            focus("grid");
        }
    }

    fn draw_table(&mut self, rows: Range<usize>, cols: Range<usize>) {
        let Some(table) = &self.table else { return };
        self.footer();
        let covered = |painted: &Range<usize>, view: &Range<usize>, total: usize| {
            painted.start <= view.start && painted.end >= view.end.min(total)
        };
        let keep_rows = covered(&self.painted_rows, &rows, table.rows);
        let keep_cols = covered(&self.painted_cols, &cols, table.cols);
        if keep_rows
            && keep_cols
            && (!self.painted_rows.is_empty() || !self.painted_cols.is_empty())
        {
            return;
        }
        // A diagonal scroll can leave just one of the two painted margins.
        let crop = |view: Range<usize>, loaded: Range<usize>, origin: usize| {
            let start = view
                .start
                .saturating_sub(3)
                .max(origin)
                .clamp(loaded.start, loaded.end);
            start..(view.end + 3).clamp(start, loaded.end)
        };
        let rows = if keep_rows {
            self.painted_rows.clone()
        } else {
            crop(rows, table.loaded_rows(), self.vertical.origin)
        };
        let cols = if keep_cols {
            self.painted_cols.clone()
        } else {
            crop(cols, table.loaded_cols(), self.horizontal.origin)
        };
        if (table.rows != 0 && rows.is_empty()) || (table.cols != 0 && cols.is_empty()) {
            return;
        }
        let cells = el("cells");
        let place = |name: &str, pixels: usize| {
            cells
                .style()
                .set_property(name, &format!("{pixels}px"))
                .unwrap();
        };
        place("top", (rows.start - self.vertical.origin) * ROW_HEIGHT);
        let old = std::mem::replace(&mut self.painted_rows, rows.clone());
        let prior = std::mem::replace(&mut self.painted_cols, cols.clone());
        if cols != prior || old.is_empty() {
            place(
                "left",
                table.column_left(cols.start, self.horizontal.origin),
            );
            place(
                "width",
                table.name_width() + cols.clone().map(|i| table.column_width(i)).sum::<usize>(),
            );
        }
        // Keep the overlap in place. Small tables have a variable-width colgroup
        // that must be laid out again when the set of columns changes.
        let shift = table.cols > WINDOW_COLS && cols.start < prior.end && prior.start < cols.end;
        if (cols == prior || shift) && rows.start < old.end && old.start < rows.end {
            let body = cells.query_selector("tbody").unwrap().unwrap();
            for _ in old.start..rows.start {
                body.first_element_child().unwrap().remove();
            }
            for _ in rows.end..old.end {
                body.last_element_child().unwrap().remove();
            }
            if cols != prior {
                let overlap = rows.start.max(old.start)..rows.end.min(old.end);
                self.shift_columns(table, &body, overlap, &prior, &cols);
            }
            for (edge, entering) in [
                ("afterbegin", rows.start..old.start),
                ("beforeend", old.end..rows.end),
            ] {
                if !entering.is_empty() {
                    let mut html = String::new();
                    table.write_rows(&mut html, entering, &cols);
                    body.insert_adjacent_html(edge, &html).unwrap();
                }
            }
            self.apply_cell_selection();
            return;
        }
        let row_label = if table.automatic { "#" } else { "row name" };
        let mut html = String::new();
        if table.cols <= WINDOW_COLS {
            write!(html, "<colgroup><col width='{}'>", table.name_width()).unwrap();
            for index in cols.clone().filter(|col| !table.hidden.contains(col)) {
                write!(html, "<col width='{}'>", table.column_width(index)).unwrap();
            }
            html.push_str("</colgroup>");
        }
        write!(
            html,
            "<thead><tr><th scope='col' aria-label='Row'>{row_label}</th>"
        )
        .unwrap();
        self.write_headers(&mut html, table, cols.clone());
        html.push_str("</tr></thead><tbody>");
        table.write_rows(&mut html, rows, &cols);
        html.push_str("</tbody>");

        let focused = el("data").owner_document().unwrap().active_element();
        let focused = focused
            .filter(|element| element.closest("#cells").unwrap().is_some())
            .and_then(|element| {
                ["data-index", "data-filter-col"]
                    .into_iter()
                    .find_map(|attr| {
                        element
                            .get_attribute(attr)
                            .map(|index| format!("[{attr}='{index}']"))
                    })
            });
        cells.set_inner_html(&html);
        place("--row-name", table.name_width());
        cells
            .class_list()
            .toggle_with_force("fit", table.cols == cols.len())
            .unwrap();
        cells
            .class_list()
            .toggle_with_force("indexed", table.automatic)
            .unwrap();
        if let Some(selector) = focused {
            if let Some(button) = cells.query_selector(&selector).unwrap() {
                let options = web_sys::FocusOptions::new();
                options.set_prevent_scroll(true);
                let _ = button
                    .unchecked_into::<HtmlElement>()
                    .focus_with_options(&options);
            } else {
                focus("grid");
            }
        }
        self.apply_cell_selection();
    }

    fn load_packages(&mut self) {
        if self.package_load == PackageLoad::Reading {
            return;
        }
        let status = el("package-status");
        status.set_hidden(false);
        el("retry-packages").set_hidden(true);
        if self.ready {
            self.package_load = PackageLoad::Reading;
            status.set_inner_text("Loading packages…");
            send(Action::Packages {
                session: &self.session,
            });
        } else {
            self.package_load = PackageLoad::Waiting;
            status.set_inner_text(if self.session.is_empty() {
                "Start R to see installed packages."
            } else {
                "Waiting for R…"
            });
        }
    }

    fn toggle_package(&mut self, index: usize) {
        if !self.ready || self.submitted.is_some() {
            return;
        }
        let Some(Package { name, .. }) = self.packages.get(index) else {
            return;
        };
        let action = if self.source.attached.contains(name) {
            "detach"
        } else {
            "attach"
        };
        let names = [name.clone()];
        send(Action::PackageOp {
            action,
            session: &self.session,
            packages: Some(&names),
            archive: None,
            dependencies: None,
            lib_path: None,
        });
    }

    fn library(&self) {
        packages::render(self);
    }

    // Updates the boxes in place so a toggled package keeps keyboard focus.
    fn check_attached(&self) {
        packages::check_attached(self);
    }

    fn visit(
        &mut self,
        page: HelpVisit,
        html: Option<&str>,
        error: Option<&str>,
        has_examples: bool,
    ) {
        let label = if let Some(query) = &page.search {
            match &page.package {
                Some(pkg) => format!("??{pkg}::{query}"),
                None => format!("??{query}"),
            }
        } else if let Some(item) = &page.vignette {
            match &page.package {
                Some(pkg) => format!("{pkg} (vignette: {item})"),
                None => format!("vignette: {item}"),
            }
        } else {
            match &page.package {
                Some(package) if page.topic.is_empty() => package.clone(),
                Some(package) => format!("{package}::{}", page.topic),
                None => page.topic.clone(),
            }
        };
        field("topic").set_value(&label);
        let article = el("article");
        if let Some(html) = html {
            help::render(
                &article,
                page.package.as_deref().unwrap_or_default(),
                html,
                has_examples,
            );
        } else {
            let (title, hint) = match error {
                Some(error) => ("Help is unavailable", escape(error)),
                None => (
                    "Nothing found",
                    format!("No installed package documents {}.", escape(&page.topic)),
                ),
            };
            let base = empty("help", title, &hint);
            if error.is_none() && !page.topic.is_empty() && page.search.is_none() {
                let button = format!(
                    "<button type='button' class='help-search' data-search='{}'>Search all Help for {}</button></div>",
                    escape(&page.topic),
                    escape(&page.topic)
                );
                article.set_inner_html(&base.replacen("</div>", &button, 1));
            } else {
                article.set_inner_html(&base);
            }
        }
        self.help_has_page = html.is_some();
        self.help_has_examples = html.is_some() && has_examples;
        if self.visited.get(self.place) != Some(&page) {
            self.visited.truncate(self.place + 1);
            self.visited.push(page);
            self.place = self.visited.len() - 1;
        }
        self.navigation();
    }

    fn navigation(&self) {
        disabled("back", self.place == 0);
        disabled("forward", self.place + 1 >= self.visited.len());
        disabled("help-examples", !self.ready || !self.help_has_examples);
        disabled("help-popout", !self.help_has_page);
    }

    fn revisit(&mut self, place: usize) {
        if let Some(page) = self.visited.get(place)
            && self.ready
        {
            send(Action::Help {
                topic: &page.topic,
                package: page.package.as_deref(),
                search: page.search.as_deref(),
                vignette: page.vignette.as_deref(),
            });
            self.place = place;
        }
    }

    fn history(&self) {
        history::render(&self.history, &self.label);
    }

    fn show_scope(&mut self, scope: Option<DebugScope>) {
        if scope.is_none() && self.debug_scope.is_none() {
            return;
        }
        let status = el("frame-status");
        if scope.is_some() {
            el("count").set_hidden(true);
        }
        status.set_hidden(scope.is_none());
        disabled("global-label", scope.is_some());
        if let Some(scope) = &scope {
            let name = scope
                .frames
                .get((scope.frame as usize).saturating_sub(1))
                .map_or("", |frame| &frame.name);
            el("global-label").set_inner_text(&frame_label(name));
            status.set_inner_text(if scope.frames.is_empty() {
                "Frame unavailable"
            } else if scope.source_changed {
                "Source changed"
            } else if scope.frame > 1 {
                "Caller"
            } else {
                "Paused"
            });
        } else {
            self.update_env_header();
        }
        self.debug_scope = scope;
        self.environment();
    }

    fn environment(&self) {
        if !owns_pane("environment") {
            return;
        }
        let bindings = self.visible_bindings();
        let query = field("filter").value().to_lowercase();
        let mut groups = [
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
        ];
        let mut counts = [0; 5];
        for (i, item) in bindings.iter().enumerate() {
            if !query.is_empty()
                && !item.name.to_lowercase().contains(&query)
                && !item.kind.to_lowercase().contains(&query)
                && !item
                    .preview
                    .as_ref()
                    .is_some_and(|p| p.to_lowercase().contains(&query))
            {
                continue;
            }
            let table = item.kind == "data.frame";
            let is_pinned = self.debug_scope.is_none() && self.pinned.contains(&item.name);
            let (base_index, kind) = if item.s4 {
                let slots = item.length.unwrap_or_default();
                let noun = if slots == 1 { "slot" } else { "slots" };
                (4, format!("S4 {} ({slots} {noun})", escape(&item.kind)))
            } else {
                match item.kind.as_str() {
                    "data.frame" => (
                        1,
                        format!(
                            "{} obs. of {} variables",
                            item.rows.unwrap_or_default(),
                            item.cols.unwrap_or_default()
                        ),
                    ),
                    _ if item.model => (2, escape(&item.kind)),
                    "closure" => (3, "function".to_owned()),
                    _ => (4, escape(&r_type(&item.kind, item.length))),
                }
            };
            let index = if is_pinned { 0 } else { base_index };
            counts[index] += 1;
            let name = escape(&item.name);
            // A list reads `List of 3` like RStudio. Its names still match a search.
            let preview = item
                .sample
                .as_ref()
                .or(item.preview.as_ref().filter(|_| item.kind != "list"))
                .map(|v| escape(v))
                .unwrap_or_default();
            // Like RStudio, only recursive objects expand; an atomic vector shows its values inline.
            let expandable = self.debug_scope.is_none()
                && (table
                    || item.model
                    || item.kind == "list"
                    || item.kind == "environment"
                    || item.s4);
            let open = self
                .expanded
                .as_ref()
                .filter(|(name, _)| expandable && name == &item.name);
            let row = &mut groups[index];
            // A value follows its type directly, like RStudio. Other descriptions get a separator.
            let about = if item.sample.is_some() {
                format!("<span class='values'>{preview}</span>")
            } else if preview.is_empty() {
                String::new()
            } else {
                format!(" · {preview}")
            };
            let size = if self.debug_scope.is_none() {
                item.bytes
                    .map(|b| format!("<small class='obj-size'>{}</small>", format_bytes(b)))
                    .unwrap_or_default()
            } else {
                String::new()
            };
            let pin_btn = if self.debug_scope.is_none() {
                format!(
                    "<button class='pin-btn' data-pin='{name}' aria-pressed='{is_pinned}' title='{} {name}' aria-label='{} {name}'>★</button>",
                    if is_pinned { "Unpin" } else { "Pin" },
                    if is_pinned { "Unpin" } else { "Pin" }
                )
            } else {
                String::new()
            };
            let line = format!("<code>{name}</code><span class='about'>{kind}{about}</span>{size}");
            if expandable {
                let arrow = "<svg aria-hidden='true'><use href='#i-arrow'/></svg>";
                let toggle = format!(
                    "id='binding-{i}' data-detail='{i}' data-name='{name}' aria-expanded='{}' aria-label='Inspect {name}'",
                    open.is_some()
                );
                if table {
                    write!(row, "<div class='binding'><button class='disclose' title='Inspect {name}' {toggle}>{arrow}</button>\
                        <button class='row' data-index='{i}' title='View {name} · {kind}  {preview}'>\
                        {line}<svg aria-hidden='true'><use href='#i-table'/></svg></button>{pin_btn}</div>").unwrap();
                } else {
                    write!(
                        row,
                        "<div class='binding'><button class='disclose' {toggle}>{arrow}</button>\
                        <button class='row' data-detail='{i}' title='{name} · {kind}  {preview}'>\
                        {line}</button>{pin_btn}</div>"
                    )
                    .unwrap();
                }
            } else {
                write!(row, "<div class='binding'><span></span><span class='row' title='{name}  {preview}'>{line}</span>{pin_btn}</div>").unwrap();
            }
            if let Some((_, html)) = open {
                write!(
                    row,
                    "<div class='members' role='region' aria-live='polite' aria-label='{name} preview'>{html}</div>"
                )
                .unwrap();
            }
        }
        let mut html = String::new();
        for ((name, rows), count) in ["Pinned", "Data", "Models", "Functions", "Values"]
            .iter()
            .zip(groups)
            .zip(counts)
        {
            if !rows.is_empty() {
                write!(html, "<h3>{name} <span>{count}</span></h3>{rows}").unwrap()
            }
        }
        let locals = html.is_empty();
        if locals {
            let (title, hint) = if self
                .debug_scope
                .as_ref()
                .is_some_and(|s| s.frames.is_empty())
            {
                (
                    "Frame unavailable",
                    "Check that rlang is installed. Continue or interrupt the paused R command.",
                )
            } else if query.is_empty() && self.debug_scope.is_some() {
                ("No local bindings", "This frame has no local objects.")
            } else if query.is_empty() {
                ("No objects yet", "Objects you create in R appear here.")
            } else {
                ("No matches", "Try another name or type.")
            };
            html = empty("box", title, hint)
        }
        if let Some(scope) = self.debug_scope.as_ref().filter(|s| !s.frames.is_empty()) {
            write!(
                html,
                "<h3>Call stack <span>{}</span></h3>",
                scope.frames.len()
            )
            .unwrap();
            for (i, frame) in scope.frames.iter().enumerate() {
                let id = i + 1;
                let current = if id == scope.frame as usize {
                    " aria-current='true'"
                } else {
                    ""
                };
                let path = frame.path.as_deref().unwrap_or_default();
                let file = path.rsplit('/').next().unwrap_or_default();
                let place = match frame.line {
                    Some(line) if file.is_empty() => format!("line {line}"),
                    Some(line) => format!("{file}:{line}"),
                    None => String::new(),
                };
                write!(
                    html,
                    "<button class='frame' data-frame='{id}'{current} title='{}'><svg aria-hidden='true'><use href='#i-stopped'/></svg><code>{}</code><span>{}</span></button>",
                    escape(path),
                    escape(&frame_label(&frame.name)),
                    escape(&place)
                )
                .unwrap();
            }
        }
        let objects = el("objects");
        let doc = objects.owner_document().unwrap();
        let focus = doc
            .active_element()
            .and_then(|e| e.get_attribute("data-name"));
        objects.set_inner_html(&html);
        self.clear_prompt();
        if let Some(name) = focus
            && let Some(i) = bindings.iter().position(|o| o.name == name)
            && let Some(button) = doc.get_element_by_id(&format!("binding-{i}"))
        {
            let _ = button.unchecked_into::<HtmlElement>().focus();
        }
    }

    // The confirmation names the session and the exact count. It follows every snapshot, so a
    // count changed by Copilot or a script while it is open is never stale.
    fn clear_count(&self, hidden: bool) -> usize {
        self.objects
            .iter()
            .filter(|o| hidden || !o.name.starts_with('.'))
            .count()
    }

    fn version_list(&self) {
        let items: String = self
            .installs
            .iter()
            .map(|install| {
                let path = escape(&install.path);
                format!(
                    "<button role=\"menuitemradio\" aria-checked=\"{}\" data-path=\"{path}\"><svg><use href=\"#i-check\"/></svg><span>R {}</span>{}<code>{path}</code></button>",
                    install.current,
                    escape(&install.version),
                    if install.current {
                        "<span class=\"badge\">Current</span>"
                    } else {
                        ""
                    }
                )
            })
            .collect();
        el("r-list").set_inner_html(&items);
    }

    fn clear_prompt(&self) {
        let hidden = self.objects.len() - self.clear_count(false);
        let count = self.clear_count(field("clear-hidden").checked());
        let is_global = self.active_env.is_empty() || self.active_env == ".GlobalEnv";
        let blocked = !self.ready || self.debug_scope.is_some() || !is_global;
        // A cleared Environment disables the button, so keyboard focus moves to the list.
        let button = el("clear-env");
        let had_focus =
            button.owner_document().unwrap().active_element().as_deref() == Some(&*button);
        disabled(
            "clear-env",
            blocked || self.partial || self.objects.is_empty(),
        );
        disabled("import-data", !self.ready || self.debug_scope.is_some());
        if had_focus && (self.objects.is_empty() || !is_global) {
            focus("objects");
        }
        disabled("clear-remove", blocked || count == 0);
        el("clear-env").set_title(if !is_global {
            "Clear Environment applies only to Global Environment"
        } else if self.debug_scope.is_some() {
            "Clear Environment is unavailable while R is paused"
        } else if self.partial {
            "Clear Environment · R has not listed its current objects"
        } else if !self.ready {
            "Clear Environment · waiting for R"
        } else {
            "Clear Environment"
        });
        let noun = if count == 1 { "object" } else { "objects" };
        let all = if count == self.objects.len() {
            "all "
        } else {
            ""
        };
        el("clear-text").set_inner_text(&format!(
            "Removes {all}{count} {noun} from the selected R session ({}). This can't be undone.",
            self.label
        ));
        el("clear-hidden-row").set_hidden(hidden == 0);
        el("clear-hidden-label").set_inner_text(&format!("Include hidden objects ({hidden})"));
        el("clear-remove-label").set_inner_text(&format!("Remove {count} {noun}"));
        if self.objects.is_empty() && !el("clear-confirm").hidden() {
            close_clear(false);
        }
    }

    fn sharing_status(&self) {
        let status = el("sharing");
        status.set_hidden(self.plot_id.is_none());
        let (label, hint) = if !self.sharing {
            (
                "Sharing off",
                "Enable agent tools and plot sharing in R4VS settings",
            )
        } else if self.shared {
            (
                "Shared with agent",
                "The native agent tool received this image.",
            )
        } else {
            (
                "On request",
                "Copilot can request the selected plot in Chat. No image has been shared yet.",
            )
        };
        el("share-label").set_inner_text(label);
        status.set_title(hint);
        status
            .class_list()
            .toggle_with_force("shared", self.shared && self.sharing)
            .unwrap();
    }

    fn plot(
        &mut self,
        id: Option<usize>,
        png: Option<String>,
        page: usize,
        total: usize,
        shared: bool,
    ) {
        self.plot_id = id;
        self.shared = shared;
        self.sharing_status();
        el("empty").set_hidden(total != 0);
        let img = el("image");
        img.set_hidden(total == 0);
        disabled("prev", page <= 1);
        disabled("next", page >= total);
        // R keeps every page of a run. An earlier page gets its image when it is shown.
        for button in ["zoom", "export", "copy-plot", "clear-plot"] {
            disabled(button, total == 0);
        }
        el("plot-locate").set_hidden(total == 0);
        if total == 0 {
            el("plot-locate")
                .set_attribute("aria-pressed", "false")
                .unwrap();
            el("plot-canvas").class_list().remove_1("locating").unwrap();
        }
        el("plot-status").set_inner_text(if png.is_none() && total != 0 {
            "Drawing plot…"
        } else {
            ""
        });
        match png {
            Some(png) => img.set_attribute("src", &png).unwrap(),
            None => img.remove_attribute("src").unwrap(),
        }
        export::follow(page, total);
        if total == 0 {
            el("page").set_inner_text("");
        } else {
            el("page").set_inner_text(&format!("{page} / {total}"));
        }
    }
}

// Each menu and the button it belongs to.
// The buttons VS Code shows in the tab line of Console and Jobs. Each one presses the pane's own.
const TAB_LINE: [&str; 10] = [
    "debug-continue",
    "debug-next",
    "debug-in",
    "debug-finish",
    "interrupt",
    "cancel-input",
    "wd",
    "r-version",
    "job-start",
    "job-clear",
];
const MENUS: [(&str, &str); 10] = [
    ("wd-menu", "wd"),
    ("r-menu", "r-version"),
    ("render-menu", "render-more"),
    ("chunk-menu", "chunk-more"),
    ("section-menu", "caret-section"),
    ("build-install-menu", "build-install-more"),
    ("build-more-menu", "build-more"),
    ("export-data-menu", "export-data"),
    ("columns-menu", "columns"),
    ("env-menu", "global-label"),
];

fn close_menu(menu: &str, restore: bool) {
    let (_, anchor) = MENUS.iter().find(|(id, _)| *id == menu).unwrap();
    el(menu).set_hidden(true);
    el(anchor).set_attribute("aria-expanded", "false").unwrap();
    if restore {
        focus(anchor);
    }
}

// Places a popover under its button, inside the pane that holds both.
fn under(popover: &str, anchor: &str) {
    let popover = el(popover);
    let pane = popover.offset_parent().unwrap().get_bounding_client_rect();
    let rect = el(anchor).get_bounding_client_rect();
    let room = pane.width() - f64::from(popover.offset_width()) - 4.0;
    let style = popover.style();
    let _ = style.set_property("top", &format!("{}px", rect.bottom() - pane.top() + 2.0));
    let _ = style.set_property(
        "left",
        &format!("{}px", (rect.left() - pane.left()).min(room).max(4.0)),
    );
}

// Opens a Source menu under its button, or closes it.
fn source_menu(menu: &'static str, anchor: &str) {
    let list = el(menu);
    if !list.hidden() {
        return close_menu(menu, true);
    }
    list.set_hidden(false);
    let button = el(anchor);
    button.set_attribute("aria-expanded", "true").unwrap();
    let pane = el("source").get_bounding_client_rect();
    let left = button.get_bounding_client_rect().left() - pane.left();
    let left = left.min(pane.width() - f64::from(list.offset_width()) - 8.0);
    list.style()
        .set_property("left", &format!("{}px", left.max(8.0)))
        .unwrap();
    menu_step(menu, "ArrowDown");
}

/// Runs a visible setwd() in the Console. A busy or paused R keeps its folder and says so.
fn set_directory(target: &'static str) {
    close_menu("wd-menu", true);
    UI.with_borrow(|ui| {
        if ui.debug_scope.is_some() {
            el("state").set_inner_text("Working directory unchanged · R is paused in the debugger");
            return;
        }
        if !ui.ready {
            el("state").set_inner_text("Working directory unchanged · R is busy");
            return;
        }
        // Choose opens VS Code's folder dialog first. R waits only after a folder is chosen.
        if target != "choose" {
            el("state").set_inner_text("Waiting for R…");
        }
        send(Action::SetDirectory {
            session: &ui.session,
            target,
        });
    });
}

/// Moves focus to the next or previous item of an open menu, or to its first item.
fn menu_step(menu: &str, key: &str) -> bool {
    let menu = el(menu);
    let items = menu
        .query_selector_all("[role^='menuitem']:not([hidden], :disabled)")
        .unwrap();
    let count = items.length();
    if menu.hidden() || count == 0 {
        return false;
    }
    let active = menu.owner_document().unwrap().active_element();
    let at = (0..count).find(|&i| {
        items
            .get(i)
            .is_some_and(|item| item.is_same_node(active.as_deref()))
    });
    let next = match (key, at) {
        ("End", _) => count - 1,
        ("ArrowDown", Some(at)) => (at + 1) % count,
        ("ArrowUp", Some(at)) => (at + count - 1) % count,
        _ => 0,
    };
    if let Some(item) = items.get(next) {
        let _ = item.unchecked_into::<HtmlElement>().focus();
    }
    true
}

/// Opens the restart confirmation. It names the session, the objects lost and, for a version
/// switch, the R that starts from then on.
fn open_restart(path: Option<String>) {
    close_menu("r-menu", false);
    UI.with_borrow_mut(|ui| {
        let target = path
            .as_ref()
            .and_then(|path| ui.installs.iter().find(|install| &install.path == path));
        let lost = match ui.object_count {
            0 => "Unloads packages.".to_owned(),
            1 => "Removes 1 object from Global Environment and unloads packages.".to_owned(),
            count => format!("Removes {count} objects from Global Environment and unloads packages."),
        };
        let (title, action, switch) = match target {
            Some(install) => (
                format!("Switch to R {}?", install.version),
                format!("Restart in R {}", install.version),
                format!(" R {} then starts from {}.", install.version, install.path),
            ),
            None => ("Restart R?".to_owned(), "Restart R".to_owned(), String::new()),
        };
        el("restart-title").set_inner_text(&title);
        el("restart-text").set_inner_text(&format!(
            "Ends the selected R session ({}) and starts a new one in the same project. {lost} Running code, a Shiny app and a package build stop. This can't be undone.{switch}",
            ui.label
        ));
        el("restart-go-label").set_inner_text(&action);
        ui.restart_path = target.map(|install| install.path.clone());
        ui.restart_count = ui.object_count;
    });
    el("restart-confirm").set_hidden(false);
    el("restart")
        .set_attribute("aria-expanded", "true")
        .unwrap();
    // The safe choice has focus. Restart needs a deliberate move.
    focus("restart-cancel");
}

fn close_restart(restore: bool) {
    el("restart-confirm").set_hidden(true);
    el("restart")
        .set_attribute("aria-expanded", "false")
        .unwrap();
    if restore {
        let from_menu = UI.with_borrow(|ui| ui.restart_path.is_some());
        focus(if from_menu { "r-version" } else { "restart" });
    }
}

fn close_clear(restore: bool) {
    el("clear-confirm").set_hidden(true);
    el("clear-env")
        .set_attribute("aria-expanded", "false")
        .unwrap();
    if restore {
        focus("clear-env");
    }
}

/// Reports the device-pixel size of the pane or Zoom window so R redraws the plot to fit.
#[wasm_bindgen]
pub fn plot_resized(view: &str) {
    // The canvas gives the size, the second element the colors.
    let (canvas, painted) = match view {
        "zoom" => ("zoom-view", "image"),
        "output" if view_mode() == ViewMode::Source => ("chunk-outputs", "desk"),
        "output" => ("chunk-outputs", "chunk-outputs"),
        _ => ("plot-canvas", "image"),
    };
    let canvas = el(canvas);
    let window = web_sys::window().unwrap();
    let ratio = window.device_pixel_ratio();
    // The image sits on the editor background in the editor foreground. R draws in them.
    let colors = window
        .get_computed_style(&el(painted))
        .ok()
        .flatten()
        .and_then(|style| {
            let color = |name| {
                style
                    .get_property_value(name)
                    .ok()
                    .and_then(|v| css_rgb(&v))
            };
            Some([color("background-color")?, color("color")?])
        });
    if view != "zoom" {
        UI.with_borrow_mut(|ui| ui.recolor_outputs(colors));
    }
    if view == "output" {
        return;
    }
    let (width, height) = (canvas.client_width(), canvas.client_height());
    if width < 1 || height < 1 {
        return; // Hidden. Keep the last image.
    }
    send(Action::PlotSize {
        view,
        width: (f64::from(width) * ratio).round() as u32,
        height: (f64::from(height) * ratio).round() as u32,
        scale: ratio,
        closed: false,
        colors,
    });
}

/// Show in New Window shows one chunk's whole result.
#[wasm_bindgen]
pub fn mount_output() {
    let document = web_sys::window().unwrap().document().unwrap();
    document.body().unwrap().set_inner_html(
        "<div id=output-status role=status></div>\
             <main id=chunk-outputs tabindex=-1 aria-label='Chunk Output'></main>",
    );
    output::mount_alone();
}

/// Plot Zoom shows only the selected plot, redrawn at the window's size.
#[wasm_bindgen]
pub fn mount_zoom() {
    web_sys::window()
        .unwrap()
        .document()
        .unwrap()
        .body()
        .unwrap()
        .set_inner_html(
            "<main id=zoom-view class=canvas aria-label='Plot Zoom'><img id=image alt='R plot' hidden>\
             <div class=empty id=empty><strong>No plot selected</strong>\
             <span>Draw or select a plot in R4VS Plots.</span></div></main>",
        );
}

#[wasm_bindgen]
pub fn grid_resized() {
    if !el("grid").hidden() {
        UI.with_borrow_mut(Ui::scroll_table);
    }
}

#[wasm_bindgen]
pub fn receive(value: JsValue) -> Result<(), JsValue> {
    let message: Message = serde_wasm_bindgen::from_value(value)?;
    // Handle cross-view routing before borrowing UI so show(), click() and jump() never re-enter RefCell.
    match message {
        Message::Route {
            pane,
            button,
            focus: want_focus,
        } => {
            if let Some(pane) = pane.as_deref() {
                // This page has every tab, but shows only its own.
                if view_mode() != ViewMode::Workbench && !owns_pane(pane) {
                    return Ok(());
                }
                if pane == "console" && button.is_none() && want_focus {
                    show_console();
                } else if want_focus && button.is_none() && pane != "terminal" {
                    show_and_focus(pane);
                } else {
                    show(pane);
                }
            }
            if let Some(button) = button.as_deref() {
                let allowed = crate::commands::COMMANDS.iter().any(|(_, op)| {
                    matches!(op, Operation::Button(p, b) if *b == button && pane.as_deref().is_none_or(|want| want == *p))
                });
                if button == "topic" {
                    focus("topic");
                } else if button == "profile-run"
                    && matches!(view_mode(), ViewMode::Source | ViewMode::Workbench)
                {
                    dispatch(Operation::Profile("run"), "script");
                } else if (allowed || TAB_LINE.contains(&button))
                    && let Some(target) = web_sys::window()
                        .and_then(|w| w.document())
                        .and_then(|d| d.get_element_by_id(button))
                        .and_then(|e| e.dyn_into::<HtmlElement>().ok())
                    && target.tag_name() == "BUTTON"
                    && !target.has_attribute("disabled")
                    && !target.hidden()
                {
                    target.click();
                }
            } else if pane.is_none() && want_focus {
                focus(if el("data").hidden() {
                    "script"
                } else {
                    "grid"
                });
            }
            return Ok(());
        }
        Message::ExportOpen {
            settings,
            width,
            height,
        } => {
            export::open_alone(settings, width, height);
            return Ok(());
        }
        Message::Recall { id, text, focus } => {
            UI.with_borrow_mut(|ui| {
                if ui.cursor == ui.history.len() {
                    ui.draft = area("input").value();
                }
                ui.cursor = id
                    .and_then(|wanted| ui.history.iter().position(|c| c.id == wanted))
                    .unwrap_or(ui.history.len());
                set_input(&text);
            });
            if focus.unwrap_or(true) {
                show_console();
            }
            return Ok(());
        }
        Message::GotoLine { line, column, end } => {
            if !UI.with_borrow(|ui| ui.pending) {
                assistance::jump(line, column);
                if let Some((row, col)) = end
                    && let Some(to) =
                        UI.with_borrow(|ui| ui.source.line_offset(row)?.checked_add(col))
                {
                    assistance::select_from(assistance::head(), to);
                }
            }
            return Ok(());
        }
        Message::Breakpoints { lines, installed } => {
            if installed.len() < lines.len() {
                set_source_status(
                    "Pending breakpoints. Source the script and select executable lines in functions.",
                );
            } else {
                set_source_status("");
            }
            UI.with_borrow_mut(|ui| {
                ui.breakpoints = lines.into_iter().collect();
                ui.draw_source();
            });
            return Ok(());
        }
        Message::SourceCommand {
            action,
            request_id,
            title,
            new_name,
            width,
            line,
            snippet,
            echo,
        } => {
            if let Some(request_id) = request_id {
                plan_source_command(SourceCommandArgs {
                    request_id,
                    action: &action,
                    title: title.as_deref(),
                    new_name: new_name.as_deref(),
                    width,
                    line,
                    snippet: snippet.as_deref(),
                    echo,
                });
            } else if owns_pane("source") {
                match action.as_str() {
                    "insertSection" => run_insert_section(title.as_deref()),
                    "insertRoxygen" => run_insert_roxygen(),
                    "reflowComment" => run_reflow_comment(width.unwrap_or(80)),
                    "runSection" => run_section_kind("runSection"),
                    "runToLine" => run_section_kind("runToLine"),
                    "runFromLine" => run_section_kind("runFromLine"),
                    "runFunction" => run_section_kind("runFunction"),
                    "goToDefinition" => assistance::go_to_definition(),
                    "goToFileFunction" => send(Action::ProjectNav {
                        action: "goToFileFunction",
                        symbol: None,
                    }),
                    "findUsages" => run_find_usages(title.as_deref()),
                    "sourceDocument" => run_source_document(echo.unwrap_or(false), false),
                    "sourceFile" => run_source_document(false, true),
                    "renameInScope" => assistance::open_rename(),
                    "extractFunction" => match new_name.as_deref() {
                        Some(name) => run_extract_direct(true, name),
                        None => assistance::open_extract(true),
                    },
                    "extractVariable" => match new_name.as_deref() {
                        Some(name) => run_extract_direct(false, name),
                        None => assistance::open_extract(false),
                    },
                    "reformatCode" => request_format(false),
                    "reindent" => request_format(true),
                    "moveLinesUp" => run_move_lines(false),
                    "moveLinesDown" => run_move_lines(true),
                    "copyLinesDown" => run_copy_lines_down(),
                    "removeLine" => run_remove_lines(),
                    "joinLines" => run_join_lines(),
                    "jumpToMatching" => assistance::jump_to_matching(),
                    "expandSelection" => assistance::expand_selection_cmd(),
                    "shrinkSelection" => assistance::shrink_selection_cmd(),
                    "insertSnippet" => run_insert_snippet(snippet.as_deref().or(title.as_deref())),
                    "toggleBreakpoint" => {
                        let target = line.unwrap_or_else(current_source_line);
                        toggle_breakpoint_line(target);
                    }
                    "clearBreakpoints" => clear_breakpoints(),
                    _ => {}
                }
            }
            return Ok(());
        }
        Message::Formatted {
            version,
            from,
            to,
            text,
            error,
        } => {
            if let Some(error) = error {
                set_source_status(&error);
                return Ok(());
            }
            let Some(text) = text else {
                return Ok(());
            };
            let plan = UI.with_borrow(|ui| {
                if ui.version != version || ui.pending || !el("conflict").hidden() {
                    set_source_status("Source changed while formatting. Try again.");
                    return None;
                }
                let from_byte = ui.source.byte(from);
                let to_byte = ui.source.byte(to);
                if ui.source.text.get(from_byte..to_byte) == Some(text.as_str()) {
                    set_source_status("");
                    return None;
                }
                Some(crate::source::TextPlan {
                    from: from_byte,
                    to: to_byte,
                    replacement: text,
                    select: None,
                    summary: "Format R code".into(),
                })
            });
            if let Some(plan) = plan {
                apply_text_plan(plan, "format this code");
                UI.with_borrow_mut(|ui| ui.hints.dismiss());
            }
            return Ok(());
        }
        Message::Insert { text } => {
            if owns_pane("source") && el("conflict").hidden() {
                let editor = area("script");
                let _ = editor.focus();
                type_text(&editor, &format!("{text}\n"), "insert from History");
            }
            return Ok(());
        }
        Message::Jobs(state) => {
            jobs::update(state);
            return Ok(());
        }
        Message::JobOutput {
            id,
            text,
            output_bytes,
        } => {
            jobs::append(&id, &text, output_bytes);
            return Ok(());
        }
        Message::JobLog {
            id,
            text,
            output_bytes,
        } => {
            jobs::set_log(&id, text, output_bytes);
            return Ok(());
        }
        Message::JobSelected { id } => {
            jobs::select(&id);
            return Ok(());
        }
        Message::JobBrowse { field, value } => {
            jobs::browse_result(&field, &value);
            return Ok(());
        }
        Message::Outdated {
            session,
            packages,
            error,
        } => {
            packages::show_outdated(&session, packages, error.as_deref());
            return Ok(());
        }
        Message::PackageBrowse { path } => {
            packages::picked_archive(&path);
            return Ok(());
        }
        Message::JobError { text } => {
            jobs::show_error(&text);
            return Ok(());
        }
        other => {
            UI.with_borrow_mut(|ui| match other {
        Message::Refresh => {
            show_grid();
            ui.load_table();
        }
        Message::Shiny { id } => ui.shiny = id,
        Message::Directory { wd, home, stale } => {
            let wd = wd.unwrap_or_default();
            let short = short_path(&wd, home.as_deref());
            let note = if stale {
                " · R cannot read this folder. It may have been removed."
            } else {
                ""
            };
            let button = el("wd");
            button.set_hidden(wd.is_empty());
            button.set_title(&format!("Working directory · {wd}{note}"));
            button
                .set_attribute("aria-label", &format!("Working directory {short}{note}"))
                .unwrap();
            button.class_list().toggle_with_force("stale", stale).unwrap();
            el("wd-label").set_inner_text(&short);
            el("wd-path").set_inner_text(&wd);
            if wd.is_empty() && !el("wd-menu").hidden() {
                close_menu("wd-menu", false);
            }
        }
        Message::Versions { versions, error } => {
            if let Some(versions) = versions {
                ui.installs = versions;
            }
            let status = match error {
                Some(error) => error,
                None if ui.installs.is_empty() => "No R installation found.".to_owned(),
                None => String::new(),
            };
            el("r-status").set_hidden(status.is_empty());
            el("r-status").set_inner_text(&status);
            ui.version_list();
            // Focus moves into a menu the user just opened from its button.
            let active = el("r-version").owner_document().unwrap().active_element();
            if !el("r-menu").hidden() && active.as_deref() == Some(&*el("r-version")) {
                let current = el("r-list").query_selector("[aria-checked='true']").ok().flatten();
                match current {
                    Some(item) => drop(item.unchecked_into::<HtmlElement>().focus()),
                    None => drop(menu_step("r-menu", "ArrowDown")),
                }
            }
        }
        Message::Build(state) => build::update(state),
        Message::BuildOutput { revision, text } => build::append(revision, &text),
        Message::Shortcuts { bindings } => match Keymap::resolve(&bindings, mac_client()) {
            Ok(map) => ui.shortcuts = Some(map),
            Err(error) => send(Action::Shortcuts { error }),
        },
        Message::Preferences {
            tab_line,
            keys,
            sharing,
            native_pipe,
        } => {
            let body = el("desk").owner_document().unwrap().body().unwrap();
            body.class_list().toggle_with_force("tab-line", tab_line).unwrap();
            ui.keys = keys;
            ui.native_pipe = native_pipe;
            ui.sharing = sharing;
            ui.sharing_status();
        }
        Message::Shared { id } => {
            if ui.plot_id == Some(id) {
                ui.shared = true;
                ui.sharing_status();
            }
        }
        Message::Preview(preview) => {
            if preview.is_active() && std::mem::replace(&mut ui.quarto, preview.quarto()) != ui.quarto {
                ui.draw_source();
            }
            ui.preview_markdown = preview.is_markdown(ui.source.kind);
            preview.show(ui.pending, ui.source.kind)
        }
        Message::LatexSections { version, sections } => {
            if version == ui.version && !ui.pending {
                ui.source.set_latex_sections(sections);
                ui.draw_outline();
                ui.publish_place();
            }
        }
        Message::Document {
            text,
            version,
            crlf,
            kind,
        } => {
            if kind != ui.source.kind {
                ui.source.kind = kind;
                report::open(kind);
            }
            let text = if crlf || text.contains('\r') {
                text.replace("\r\n", "\n").replace('\r', "\n")
            } else {
                text
            };
            if ui.pending && text != ui.source.text {
                el("conflict").set_hidden(false);
                ui.drop_queue();
                ui.route_after_edit = None;
                if ui.build.take().is_some() {
                    el("build-status").set_inner_text("Resolve the Source conflict first.");
                }
                ui.hints.dismiss();
                return;
            }
            ui.version = version;
            ui.pending = false;
            ui.dirty = None;
            let script = area("script");
            let pos = script.selection_start().unwrap().unwrap_or_default();
            script.set_value(&text);
            script.set_selection_range(pos, pos).unwrap();
            let cursor = assistance::selection();
            if let Some(edit) = ui.source.update(text) {
                ui.move_rows(edit);
                ui.widen();
            }
            // Someone else's edit leaves the view where the user scrolled it.
            ui.hints.keyed = false;
            ui.publish_selection(cursor);
            ui.hints.dismiss();
            ui.source_viewport();
            ui.draw_outline();
            ui.sync_edit();
            visual::sync_availability(ui);
            ui.feedback(true, cursor);
            ui.next_chunk();
        }
        Message::Ack { version } => {
            if ui.pending && ui.version.checked_add(1) == Some(version) {
                ui.pending = false;
                ui.version = version;
                ui.sync_edit();
                let cursor = assistance::selection();
                ui.publish_selection(cursor);
                ui.feedback(true, cursor);
                ui.next_chunk();
            }
        }
        Message::State {
            phase,
            snapshot,
            label,
            session,
            continuation,
            execution,
            interrupt_prompt,
            mut request,
            preserve_draft,
            keep_console,
            stopped,
        } => {
            let lines = stopped.map(|(first, last, ..)| (first, last));
            if ui.stopped != lines {
                ui.stopped = lines;
                ui.draw_source();
            }
            // Only a new stop moves the page. The same one can come back after an edit.
            if let Some((first, _, execution, prompt)) = stopped
                && (ui.session != session || ui.shown_stop != Some((execution, prompt)))
            {
                ui.shown_stop = Some((execution, prompt));
                ui.show_row(first - 1);
                ui.bring_into_view(first - 1);
            }
            if phase == "switching" {
                el("frame-status").set_inner_text("Loading…");
                el("state").set_inner_text("Loading frame…");
                disabled("answer", true);
                disabled("send-answer", true);
                disabled("interrupt", true);
                el("debug-actions").set_hidden(true);
                ui.execution = None;
                return;
            }
            let active = el("console").owner_document().unwrap().active_element();
            let focused = active.as_ref().map(|e| e.id());
            let on_body = active.as_ref().is_none_or(|e| e.tag_name() == "BODY");
            let prompt = request.as_ref().map(|r| r.prompt);
            let debugging = request.as_ref().is_some_and(|r| r.kind == "debug");
            let scope = request.as_mut().and_then(|r| r.scope.take());
            let caller = scope.as_ref().is_some_and(|s| s.frame > 1);
            let answer = field("answer");
            if ui.session != session || phase == "ready" {
                ui.debug_draft.clear();
                answer.set_value("");
            } else if ui.execution != execution || ui.prompt != prompt {
                // A step from Chat can arrive while a local expression is being typed.
                // Keep it in this panel and never put it in a private input prompt.
                if ui.debug_scope.is_some() {
                    ui.debug_draft = answer.value();
                }
                answer.set_value("");
            }
            let output = el("debug-output");
            output.set_hidden(!debugging);
            let segment = request.as_ref().and_then(|r| r.segment.as_deref());
            let keep_output = debugging && segment.is_none() && ui.session == session;
            if !keep_output {
                output.set_text_content(segment);
            }
            ui.show_scope(debugging.then(|| scope.unwrap_or_default()));
            if std::mem::take(&mut ui.restore_frame)
                && debugging
                && !el("environment").hidden()
                // Drawing the frames again drops the focus the chosen one had.
                && el("objects").owner_document().unwrap().active_element().is_none_or(|e| e.tag_name() == "BODY")
                && let Some(current) = el("objects").query_selector("[data-frame][aria-current]").unwrap()
            {
                let _ = current.unchecked_into::<HtmlElement>().focus();
            }
            el("debug-actions").set_hidden(!debugging || caller);
            answer.set_type(if debugging { "text" } else { "password" });
            if debugging && !ui.debug_draft.is_empty() {
                answer.set_value(&std::mem::take(&mut ui.debug_draft));
            }
            el("send-answer").set_inner_text(if debugging { "Evaluate" } else { "Send" });
            ui.execution = execution;
            ui.prompt = prompt.or(interrupt_prompt);
            el("interrupt").set_hidden(execution.is_none());
            disabled("interrupt", false);
            el("response").set_hidden(request.is_none());
            el("response").class_list().toggle_with_force("debug", debugging).unwrap();
            el("warning")
                .class_list()
                .toggle_with_force("announce", debugging && !caller)
                .unwrap();
            el("question").set_text_content(None);
            if let Some(request) = request {
                let question = if request.question.trim().is_empty() {
                    "R input"
                } else {
                    &request.question
                };
                el("question").set_text_content(Some(question));
                el("warning").set_inner_text(if caller {
                    "Inspecting a caller. Select the first frame under Call stack to evaluate or step."
                } else if debugging {
                    "R evaluates in browser(). A lazy argument can use a different environment from call #1."
                } else if request.kind == "code" {
                    "R may execute this as code. It can change objects and appear in output."
                } else {
                    "R can save this answer in objects or print it in output."
                });
                answer.set_disabled(caller);
                disabled("send-answer", caller);
            }
            let off = phase == "off";
            if ui.session != session || ui.snapshot != snapshot {
                ui.reset_reference(snapshot);
            }
            ui.ready = phase == "ready";
            // A stopped run can still complete. An unfinished expression names no command.
            if phase == "interrupting" || continuation.is_some() {
                ui.drop_queue();
            }
            let skipped = ui.skipped_text();
            if continuation.is_some() && continuation != ui.continuation {
                if let Some(mut sent) = ui.submitted.take()
                    && sent == area("input").value()
                {
                    sent.push('\n');
                    set_input(&sent);
                }
            } else if ui.ready
                && ui.continuation.is_some()
                && let Some(sent) = ui.submitted.take()
                && sent == area("input").value()
            {
                set_input("");
            }
            // A rejected replacement can restore the same prompt. Do not append another newline.
            if phase != "cancelling" && phase != "checking" {
                ui.continuation = continuation;
            }
            el("prompt-mark").set_inner_text(if continuation.is_some() { "+" } else { ">" });
            el("cancel-input").set_hidden(continuation.is_none());
            // A build still waiting for Source belongs to the session it was started in.
            if ui.session != session {
                ui.build = None;
                ui.route_after_edit = None;
                build::close_confirm(false);
                history::close_clear(false);
                jobs::close_form(false);
                jobs::close_import(false);
                packages::close_all();
                ui.last_command = None;
                // Another session can run another R, so its list is found again.
                ui.installs.clear();
            }
            ui.session = session;
            packages::sync_state(ui);
            if ui.ready {
                ui.refresh_card();
            }
            if ui.ready && ui.version > 0 {
                ui.feedback(false, assistance::selection());
            }
            if ui.ready && ui.package_load == PackageLoad::Waiting {
                ui.load_packages();
            }
            if ui.ready {
                ui.load_table();
            }
            connections::render_with(ui.ready && ui.debug_scope.is_none());
            el("desk").set_attribute("data-phase", &phase).unwrap();
            ui.label = label.replace("  ·  ", " · ");
            ui.clear_prompt();
            let status = el("state");
            status.set_title(&label);
            // The bar shows readiness on the dropdown. A screen reader still hears that R started.
            let started = phase == "ready"
                && matches!(status.inner_text().as_str(), "Starting R…" | "Restarting R…");
            status.class_list().toggle_with_force("announce", started).unwrap();
            status.set_inner_text(match phase.as_str() {
                "starting" => "Starting R…",
                "checking" => "Checking input…",
                "cancelling" => "Cancelling input…",
                "waiting" if caller => "Inspecting caller",
                "waiting" if debugging => "Paused in R",
                "waiting" if prompt.is_some() => "R needs input",
                "waiting" => "Waiting for input in another tab",
                "responding" => "Sending input…",
                "interrupting" => "Interrupt requested · waiting for R…",
                "detached" => "Original tab unavailable · Interrupt to stop R code",
                "continuation" if continuation.is_some() => "Continue expression",
                "continuation" => "Waiting for input in another tab",
                "busy" => "Running…",
                "restarting" => "Restarting R…",
                // Ready shows the version on its dropdown, with the status dot.
                "ready" if ui.skipped > 0 => &skipped,
                "ready" if started => "R is ready",
                "ready" => "",
                _ => "",
            });
            // Source in its own view has no Console bar to say it.
            if ui.ready && ui.skipped > 0 && !owns_pane("console") {
                set_source_status(&skipped);
            }
            el("offline").set_hidden(!off);
            el("prompt").set_hidden(
                off || matches!(phase.as_str(), "starting" | "restarting") || prompt.is_some(),
            );
            let version = label.split("  ·").next().unwrap_or_default();
            el("r-label").set_inner_text(version);
            el("r-version").set_title(&format!("{} · Choose the R version", ui.label));
            el("r-version").set_hidden(version.is_empty());
            el("restart").set_hidden(ui.session.is_empty());
            if ui.session.is_empty() {
                close_menu("r-menu", false);
                close_restart(false);
            }
            if debugging && !keep_output {
                let console = el("session");
                console.set_scroll_top(console.scroll_height());
            }
            if prompt.is_some()
                && focused.as_deref() == Some("input")
                && area("input").value().is_empty()
            {
                focus("answer");
            }
            if ui.restore_console && !matches!(phase.as_str(), "responding" | "interrupting") {
                ui.restore_console = false;
                if !off && on_body && !el("console").hidden() {
                    focus(if prompt.is_some() { "answer" } else { "input" });
                }
            }
            disabled("execute", !ui.ready);
            // While R runs or checks a chunk, the buttons and keys let another wait.
            ui.queues = ui.ready
                || phase == "busy"
                || execution.is_some()
                || phase == "checking" && ui.queue.is_some();
            disabled("chunk-actions", !ui.queues);
            if off || phase == "restarting" {
                // A restart keeps the Console's lines, History and draft, like RStudio.
                if off && !keep_console {
                    ui.history.clear();
                    ui.draft.clear();
                    ui.cursor = 0;
                }
                ui.expanded = None;
                ui.exporting_data = false;
                ui.selected_cell = None;
                ui.objects.clear();
                ui.search_path.clear();
                ui.active_env.clear();
                ui.env_objects = None;
                ui.pinned.clear();
                close_menu("env-menu", false);
                import::reset();
                connections::reset(ui.ready && ui.debug_scope.is_none());
                if view_mode() == ViewMode::Profile {
                    profile::reset();
                }
                el("global-label").set_inner_text("Global Environment");
                el("import-data").set_hidden(true);
                ui.object_count = 0;
                ui.source.live.clear();
                ui.hints.dismiss();
                ui.draw_source();
                ui.plot(None, None, 0, 0, false);
                ui.submitted = None;
                ui.packages.clear();
                ui.package_load = PackageLoad::Idle;
                el("package-status").set_hidden(true);
                el("retry-packages").set_hidden(true);
                if !el("packages").hidden() {
                    ui.load_packages();
                }
                ui.source.attached.clear();
                ui.layers.clear();
                ui.visited.clear();
                ui.place = 0;
                ui.help_has_page = false;
                ui.help_has_examples = false;
                ui.library();
                ui.navigation();
                field("topic").set_value("");
                el("article").set_inner_html(&empty(
                    "help",
                    "R documentation",
                    "Search above, or press F1 on a function in Source or the Console.",
                ));
                field("filter").set_value("");
                if off && !preserve_draft && !keep_console {
                    set_input("");
                }
                if off && !keep_console {
                    el("log").set_inner_text("");
                }
                el("count").set_inner_text("0");
                ui.history();
                ui.environment();
            }
            if off || phase == "restarting" {
                ui.running_command = None;
                ui.drop_queue();
                ui.chunks_offline();
            }
            ui.next_chunk();
            ui.draw_next_plot();
            ui.navigation();
        }
        Message::ChunkRun {
            id,
            version,
            start,
            submitted,
        } => ui.chunk_run(id, version, start, submitted),
        Message::ChunkResult(result) => ui.chunk_result(result),
        Message::Popout { result, session } => ui.popout(result, session),
        Message::Redraw => ui.draw_next_plot(),
        Message::PlotsLost => ui.lose_plots(),
        Message::Chunks { chunks } => ui.restore_outputs(chunks),
        Message::ChunkPlot(reply) => ui.chunk_plot(reply),
        Message::Parameters(form) => parameters::open(ui, form),
        Message::Picked(file) => parameters::picked(ui, file),
        Message::History { commands } => {
            ui.last_command = commands.last().map(|c| c.id);
            ui.history = commands;
            ui.cursor = ui.history.len();
            if !el("history").hidden() {
                ui.history();
            }
        }
        Message::CommandId { command } => {
            ui.last_command = command;
        }
        Message::Finished {
            id,
            status,
            duration_ms,
            cpu_ms,
            plot_pages,
        } => {
            if ui.running_command == Some(id) {
                ui.running_command = None;
            }
            let completed = status == "completed";
            // Only these two report results.
            if !completed && status != "error" {
                ui.chunk_ended(Some(Some(id)));
            }
            if let Some(command) = ui.history.last_mut().filter(|command| command.id == id) {
                command.status = status;
                command.duration_ms = duration_ms;
                command.cpu_ms = cpu_ms;
                command.plot_pages = plot_pages;
                if !el("history").hidden() {
                    if history::is_filtered() {
                        ui.history();
                    } else if let Some(node) = web_sys::window()
                        .and_then(|w| w.document())
                        .and_then(|d| d.get_element_by_id(&format!("outcome-{id}")))
                    {
                        node.set_text_content(Some(&command.outcome()));
                    }
                }
            }
            if let Some(queue) = ui.queue.as_mut().filter(|q| q.command == Some(id)) {
                queue.done = completed;
                if !completed {
                    ui.drop_queue();
                }
                ui.next_chunk();
            }
        }
        Message::Rejected { session } => {
            if ui.session == session {
                ui.submitted = None;
                ui.drop_queue();
                ui.chunk_ended(Some(None));
            }
        }
        Message::Command(command) => {
            ui.last_command = Some(command.id);
            if command.status == "running" {
                ui.running_command = Some(command.id);
            }
            // The host discards any outstanding window when execution starts.
            ui.loading = false;
            ui.stale = true;
            ui.headers_changed();
            if ui.table.is_some() {
                el("data-size").set_inner_text("Previous results · waiting for R…");
                disabled("export-data", true);
            }
            match &mut ui.queue {
                Some(queue) if command.submitted => queue.command = Some(command.id),
                Some(_) => {}
                None => ui.skipped = 0,
            }
            let submitted_prompt = command.submitted
                && ui
                    .submitted
                    .take()
                    .is_some_and(|sent| !sent.is_empty() && sent == area("input").value());
            if submitted_prompt {
                set_input("");
            }
            append(
                if command.origin == "agent" {
                    "agent"
                } else {
                    "command"
                },
                &command.text,
                &[],
            );
            if owns_pane("console") || owns_pane("history") {
                ui.cursor = history_cursor(ui.cursor, ui.history.len(), submitted_prompt);
                ui.history.push(command);
                if !el("history").hidden() {
                    ui.history();
                }
            }
        }
        Message::Packages {
            session,
            packages,
            error,
        } => {
            if session != ui.session
                || (packages.is_none() && ui.package_load != PackageLoad::Reading)
            {
                return;
            }
            ui.package_load = PackageLoad::Idle;
            let status = el("package-status");
            if let Some(mut packages) = packages {
                packages.sort_by_cached_key(|package| package.name.to_lowercase());
                ui.packages = packages;
                status.set_hidden(!ui.packages.is_empty());
                status.set_inner_text("No installed packages found.");
                el("retry-packages").set_hidden(true);
                ui.library();
            } else {
                let reason = error.as_deref().unwrap_or("No package list returned.");
                status.set_inner_text(&if ui.packages.is_empty() {
                    reason.to_owned()
                } else {
                    format!("Showing previous packages. {reason}")
                });
                el("retry-packages").set_hidden(false);
            }
        }
        Message::Table {
            table: Some(table),
            generation,
            failed,
            search,
            filters,
            sort,
            down,
            ..
        } => {
            if let Some(ref search) = search {
                if el("data").hidden() {
                    show_grid();
                }
                ui.filters = filters.unwrap_or_default();
                ui.drop_filter();
                ui.headers_changed();
                ui.vertical = Default::default();
                ui.horizontal = Default::default();
                field("data-filter").set_value(search);
                ui.sort = sort.map(|col| (col, down.unwrap_or_default()));
                ui.stale = false;
                el("grid").set_scroll_top(0);
                el("grid").set_scroll_left(0);
            }
            ui.receive_table(table, generation, failed);
            // A summary an agent asked for opens where the user would have asked for it.
            if search.is_some()
                && let Some(col) = ui.table.as_ref().and_then(|t| t.facet.as_ref()).map(|f| f.col)
                && let Some(button) = el("cells")
                    .query_selector(&format!("[data-filter-col='{col}']"))
                    .unwrap()
            {
                ui.show_filter(Some(col), &button.unchecked_into());
            }
        }
        Message::Summaries { request, summaries } => ui.receive_headers(request, summaries),
        Message::Table { error, .. } => {
            ui.table_error(error.as_deref().unwrap_or("No table result."));
        }
        Message::Help {
            topic,
            package,
            search,
            vignette,
            html,
            error,
            has_examples,
        } => {
            select("help");
            ui.visit(
                HelpVisit {
                    topic,
                    package,
                    search,
                    vignette,
                },
                html.as_deref(),
                error.as_deref(),
                has_examples,
            );
        }
        Message::Output { text, marks } => append("output", &text, &marks),
        Message::Error { text } => append("error", &text, &[]),
        Message::Clear => el("log").set_inner_text(""),
        Message::Plot {
            view: Some(view),
            png,
            stale,
            ..
        } => {
            let image = el(if view == "preview" {
                "plot-preview"
            } else {
                "image"
            });
            match png {
                Some(png) => image.set_attribute("src", &png).unwrap(),
                None => image.remove_attribute("src").unwrap(),
            }
            image
                .class_list()
                .toggle_with_force("stale", stale)
                .unwrap();
            if view == "zoom" {
                image.set_hidden(!image.has_attribute("src"));
                el("empty").set_hidden(image.has_attribute("src"));
            }
        }
        Message::Plot {
            id,
            png,
            page,
            total,
            shared,
            ..
        } => {
            ui.plot(id, png, page, total, shared);
            // A Markdown page in Viewer stays. A compiled file has only its status there.
            if (ui.source.kind != crate::source::Kind::Markdown && !ui.preview_markdown)
                || el("viewer").hidden()
            {
                show("plots");
            }
        }
        Message::PlotStatus { text } => el("plot-status").set_inner_text(&text),
        Message::ExportFolder { label } => {
            field("export-folder").set_value(&label);
            el("export-folder").set_title(&label);
        }
        Message::Exported { error, cancelled } => export::saved(error, cancelled),
        Message::DataExported {
            busy,
            message,
            error,
        } => ui.data_exported(busy, message.as_deref(), error.as_deref()),
        Message::Copied { error } => export::copied(error),
        Message::Detail {
            name,
            env,
            detail,
            error,
        } => {
            let target_env = env
                .as_deref()
                .filter(|e| !e.is_empty())
                .unwrap_or(".GlobalEnv");
            let active_env = if ui.active_env.is_empty() {
                ".GlobalEnv"
            } else {
                ui.active_env.as_str()
            };
            if name.is_none() || target_env == active_env {
                ui.expanded = name.map(|name| {
                    let html = match (detail, error) {
                        (Some(detail), _) => detail.html(),
                        (_, Some(message)) => {
                            format!("<span class='error'>{}</span>", escape(&message))
                        }
                        _ => "Loading preview…".to_owned(),
                    };
                    (name, html)
                });
                ui.environment();
            }
        }
        Message::Reference {
            session,
            snapshot,
            package,
            topic,
            reference,
            error,
        } => {
            if session == ui.session && snapshot == ui.snapshot {
                ui.receive_reference(
                    package,
                    topic,
                    reference
                        .ok_or_else(|| error.unwrap_or_else(|| "Reference unavailable.".into())),
                );
            }
        }
        Message::Snapshot {
            snapshot,
            objects,
            count,
            attached,
            search_path,
            layers,
            command,
        } => {
            if command.is_some() {
                ui.last_command = command;
            }
            if let Some(layers) = layers {
                ui.layers = layers;
            }
            if ui.snapshot != snapshot {
                ui.reset_reference(snapshot);
            }
            if let Some(names) = attached {
                ui.source.attached = names;
                if owns_pane("packages") {
                    ui.check_attached();
                }
            }
            if let Some(sp) = search_path {
                ui.search_path = sp;
                if owns_pane("environment") {
                    el("import-data").set_hidden(false);
                    if !ui.active_env.is_empty()
                        && ui.active_env != ".GlobalEnv"
                        && !ui.search_path.iter().any(|s| s == &ui.active_env)
                    {
                        ui.active_env.clear();
                        ui.env_objects = None;
                        ui.expanded = None;
                    }
                    ui.update_env_header();
                }
            }
            let listed = objects.is_some();
            if let Some(mut rows) = objects {
                rows.sort_unstable_by(|a, b| a.name.cmp(&b.name));
                ui.objects = rows;
            }
            // A higher count means R has objects it has not listed, a lower one that listed
            // objects are gone. Either way the list is not R's Environment.
            ui.object_count = count;
            let partial = count != ui.objects.len();
            ui.update_env_header();
            if listed || partial != ui.partial {
                ui.partial = partial;
                if owns_pane("source") {
                    ui.live_functions();
                }
                ui.environment();
            }
            if owns_pane("connections") && !el("connections").hidden() {
                connections::refresh_with(ui);
            }
        }
        Message::Env {
            session,
            name,
            objects,
            count,
            error,
        } => {
            if session != ui.session || !owns_pane("environment") {
                return;
            }
            if let Some(err) = error {
                ui.active_env.clear();
                ui.env_objects = None;
                ui.update_env_header();
                ui.environment();
                el("objects").set_inner_html(&empty("box", "Environment unavailable", &err));
                return;
            }
            if let Some(mut rows) = objects {
                rows.sort_unstable_by(|a, b| a.name.cmp(&b.name));
                let total = count.unwrap_or(rows.len());
                ui.active_env = name.clone();
                ui.env_objects = Some((name, rows, total));
                ui.expanded = None;
                ui.update_env_header();
                ui.environment();
            }
        }
        Message::ImportBrowse { path } => import::browsed(ui, &path),
        Message::ImportPreview {
            session,
            request,
            imported,
            preview,
            error,
        } => import::receive_preview(ui, &session, request, imported, preview, error.as_deref()),
        Message::Connections {
            session,
            data,
            error,
        } => connections::receive(ui, &session, data, error.as_deref()),
        Message::ConnectionCode {session,code,error} =>
            connections::preview(ui,&session,code.as_deref(),error.as_deref()),
        Message::ConnectionBrowse { path } => connections::browsed(ui,&path),
        Message::SetEditorMode { mode } => visual::set_mode_with(ui, mode == "visual"),
        Message::Profile(data) => profile::receive(*data),
        Message::Route { .. }
        | Message::ExportOpen { .. }
        | Message::Recall { .. }
        | Message::GotoLine { .. }
        | Message::SourceCommand { .. }
        | Message::Breakpoints { .. }
        | Message::Formatted { .. }
        | Message::Insert { .. }
        | Message::Jobs(_)
        | Message::JobOutput { .. }
        | Message::JobLog { .. }
        | Message::JobSelected { .. }
        | Message::JobBrowse { .. }
        | Message::Outdated { .. }
        | Message::PackageBrowse { .. }
        | Message::JobError { .. } => {}
    });
        }
    }
    Ok(())
}

fn clear_console() {
    UI.with_borrow(|ui| {
        send(Action::Clear {
            session: &ui.session,
        })
    });
}

// The editing command replaces the selection like typing does, so the change takes the
// normal input path and joins the editor's undo history. VS Code webviews run Chromium,
// which implements insertText for text areas. Report a refusal instead of dropping the key.
fn type_text(editor: &HtmlTextAreaElement, text: &str, action: &str) -> bool {
    let document: web_sys::HtmlDocument = editor.owner_document().unwrap().unchecked_into();
    let lines = text.contains(['\n', '\r']);
    UI.with_borrow_mut(|ui| ui.hints.typing = lines);
    // An empty insertText doesn't describe the deletion in its input event.
    // Only delete a selection, never backspace at a collapsed caret.
    let typed = if text.is_empty()
        && matches!(
            (editor.selection_start(), editor.selection_end()),
            (Ok(Some(start)), Ok(Some(end))) if start < end
        ) {
        document.exec_command("delete").unwrap_or(false)
    } else {
        lines && insert_lines(&document, editor, text)
            || document
                .exec_command_with_show_ui_and_value("insertText", false, text)
                .unwrap_or(false)
    };
    UI.with_borrow_mut(|ui| ui.hints.typing = false);
    if !typed {
        append("error", &format!("Could not {action} here."), &[]);
    }
    typed
}

// insertText adds one line at a time, and each costs as much as the whole text. As escaped
// markup the same characters arrive at once. WebKit can lose a line break at an edge, so the
// length tells whether everything came.
fn insert_lines(
    document: &web_sys::HtmlDocument,
    editor: &HtmlTextAreaElement,
    text: &str,
) -> bool {
    let start = editor.selection_start().ok().flatten().unwrap_or_default();
    let end = editor.selection_end().ok().flatten().unwrap_or_default();
    let added = text.encode_utf16().count() as u32;
    let length = editor.text_length() - (end - start) + added;
    let html = escape(text);
    let typed = document.exec_command_with_show_ui_and_value("insertHTML", false, &html);
    if !typed.unwrap_or(false) {
        return false;
    }
    if editor.text_length() != length {
        let _ = document.exec_command("undo");
        return false;
    }
    editor
        .set_selection_range(start + added, start + added)
        .is_ok()
}

fn toggle_comment_lines() {
    if UI.with_borrow(|ui| ui.source.rows() == 0) {
        return;
    }
    let editor = area("script");
    let (start, end) = assistance::selection();
    let original = editor
        .selection_direction()
        .ok()
        .flatten()
        .unwrap_or_default();
    let (range, replacement, selection, multiline) = UI.with_borrow(|ui| {
        let source = &ui.source;
        let (from, to) = (source.byte(start), source.byte(end));
        let (block, mut text, selection) = toggle_comment(&source.text, from, to);
        // Keep the unchanged ends in the native field, including indentation.
        let (prefix, suffix) = super::source::unchanged(&source.text[block.clone()], &text);
        let range = source.offset(block.start + prefix)..source.offset(block.end - suffix);
        text.truncate(text.len() - suffix);
        text.drain(..prefix);
        (range, text, selection, source.text[from..to].contains('\n'))
    });
    if range.is_empty() && replacement.is_empty() {
        return;
    }
    editor
        .set_selection_range(range.start as u32, range.end as u32)
        .unwrap();
    // RStudio selects the whole lines it replaced. A single line keeps its selection and
    // direction, and a refused edit restores the user's selection as it was.
    let (start, end, direction) = if type_text(&editor, &replacement, "comment these lines") {
        let direction = if multiline {
            "forward".into()
        } else {
            original
        };
        UI.with_borrow(|ui| {
            let at = |byte| ui.source.offset(byte) as u32;
            (at(selection.start), at(selection.end), direction)
        })
    } else {
        (start, end, original)
    };
    editor
        .set_selection_range_with_direction(start, end, &direction)
        .unwrap();
}

fn apply_text_plan(plan: crate::source::TextPlan, label: &str) {
    if !el("conflict").hidden() {
        set_source_status("Resolve the Source conflict first.");
        return;
    }
    let editor = area("script");
    let (range, replacement, select_offsets) = UI.with_borrow(|ui| {
        let source = &ui.source;
        let old = &source.text[plan.from..plan.to];
        let (prefix, suffix) = super::source::unchanged(old, &plan.replacement);
        let range =
            source.offset(plan.from + prefix) as u32..source.offset(plan.to - suffix) as u32;
        let text = &plan.replacement[prefix..plan.replacement.len() - suffix];
        let select_offsets = plan.select.as_ref().map(|sel| {
            let base = source.offset(plan.from) as u32;
            let s = base + plan.replacement[..sel.start].encode_utf16().count() as u32;
            let e = s + plan.replacement[sel.clone()].encode_utf16().count() as u32;
            (s, e)
        });
        (range, text, select_offsets)
    });
    if range.is_empty() && replacement.is_empty() {
        return;
    }
    focus("script");
    editor.set_selection_range(range.start, range.end).unwrap();
    if type_text(&editor, replacement, label) {
        set_source_status("");
        if let Some((s, e)) = select_offsets {
            editor.set_selection_range(s, e).unwrap();
        }
    }
}

fn run_insert_section(title: Option<&str>) {
    let (start, end) = assistance::selection();
    let plan = UI.with_borrow(|ui| {
        ui.source
            .plan_insert_section(ui.source.byte(start), ui.source.byte(end), title)
    });
    match plan {
        Ok(plan) => apply_text_plan(plan, "insert a section"),
        Err(error) => set_source_status(error),
    }
}

fn run_insert_roxygen() {
    let caret = assistance::head();
    let plan = UI.with_borrow(|ui| ui.source.plan_roxygen_skeleton(ui.source.byte(caret)));
    match plan {
        Ok(plan) => apply_text_plan(plan, "insert a roxygen skeleton"),
        Err(error) => set_source_status(error),
    }
}

fn run_reflow_comment(width: usize) {
    let (start, end) = assistance::selection();
    let plan = UI.with_borrow(|ui| {
        ui.source
            .plan_reflow_comment(ui.source.byte(start), ui.source.byte(end), width)
    });
    match plan {
        Ok(Some(plan)) => apply_text_plan(plan, "reflow this comment"),
        Ok(None) => set_source_status(""),
        Err(error) => set_source_status(error),
    }
}

fn run_section_kind(kind: &str) {
    let caret = assistance::head();
    show("console");
    UI.with_borrow_mut(|ui| {
        if ui.submitted.is_some() || !ui.ready {
            set_source_status("R is busy. Wait until R is ready.");
            return;
        }
        if !el("conflict").hidden() {
            set_source_status("Resolve the Source conflict first.");
            return;
        }
        let byte = ui.source.byte(caret);
        let plan = match kind {
            "runToLine" => ui.source.plan_execute_to_line(byte),
            "runFromLine" => ui.source.plan_execute_from_line(byte),
            "runFunction" => ui.source.plan_execute_function(byte),
            _ => ui.source.plan_execute_section(byte),
        };
        match plan {
            Ok(crate::source::SectionRun::Script { range, .. }) => {
                set_source_status("");
                ui.submit(Submission::Source(range));
            }
            Ok(crate::source::SectionRun::Chunks { bodies, .. }) => {
                set_source_status("");
                ui.run_chunks(bodies);
            }
            Err(error) => set_source_status(error),
        }
    });
}

fn run_extract_direct(is_function: bool, name: &str) {
    let (start, end) = assistance::selection();
    let plan = UI.with_borrow(|ui| {
        let (from, to) = (ui.source.byte(start), ui.source.byte(end));
        if is_function {
            ui.source.plan_extract_function(from, to, name)
        } else {
            ui.source.plan_extract_variable(from, to, name)
        }
    });
    match plan {
        Ok(plan) => {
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
        Err(error) => set_source_status(error),
    }
}

fn request_format(reindent: bool) {
    let (start, end) = assistance::selection();
    UI.with_borrow(|ui| {
        if ui.pending || !el("conflict").hidden() {
            set_source_status("Wait for Source to synchronize before formatting.");
            return;
        }
        if !ui.ready {
            set_source_status("Start R (or wait until R is ready) to format R code.");
            return;
        }
        let target =
            match ui
                .source
                .plan_format_target(ui.source.byte(start), ui.source.byte(end), reindent)
            {
                Ok(target) => target,
                Err(error) => {
                    set_source_status(error);
                    return;
                }
            };
        set_source_status(if reindent {
            "Reindenting with R styler…"
        } else {
            "Formatting with R styler…"
        });
        send(Action::FormatCode {
            session: &ui.session,
            version: ui.version,
            mode: if reindent { "reindent" } else { "reformat" },
            from: ui.source.offset(target.from) as u32,
            to: ui.source.offset(target.to) as u32,
            code: &target.code,
            base_indent: &target.base_indent,
            first_line: target.first_line,
            last_line: target.last_line,
        });
    });
}

fn run_find_usages(explicit: Option<&str>) {
    let symbol = explicit
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            UI.with_borrow(|ui| ui.source.symbol_name_at(ui.source.byte(assistance::head())))
        });
    if let Some(symbol) = symbol {
        set_source_status("");
        send(Action::ProjectNav {
            action: "findUsages",
            symbol: Some(&symbol),
        });
    } else {
        set_source_status("Place the cursor on a symbol name to find usages.");
    }
}

fn run_source_document(echo: bool, pick_file: bool) {
    UI.with_borrow(|ui| {
        if !pick_file && ui.source.literate() {
            set_source_status("Source Active Document is available for R scripts.");
            return;
        }
        send(Action::SourceExec {
            echo,
            pick_file,
            session: &ui.session,
        });
    });
}

fn edit_lines(
    label: &str,
    plan: impl FnOnce(&crate::source::Source, usize, usize) -> Option<crate::source::TextPlan>,
) {
    if !el("conflict").hidden() {
        set_source_status("Resolve the Source conflict first.");
        return;
    }
    let (start, end) = assistance::selection();
    let edit = UI.with_borrow(|ui| {
        let source = &ui.source;
        plan(source, source.byte(start), source.byte(end))
    });
    match edit {
        Some(plan) => apply_text_plan(plan, label),
        None => set_source_status(""),
    }
}

fn run_move_lines(down: bool) {
    let label = if down {
        "move lines down"
    } else {
        "move lines up"
    };
    edit_lines(label, |source, start, end| {
        source.plan_move_lines(start, end, down)
    });
}

fn run_copy_lines_down() {
    edit_lines("copy lines down", |source, start, end| {
        Some(source.plan_copy_lines_down(start, end))
    });
}

fn run_remove_lines() {
    edit_lines("remove lines", |source, start, end| {
        Some(source.plan_remove_lines(start, end))
    });
}

fn run_join_lines() {
    edit_lines("join lines", crate::source::Source::plan_join_lines);
}

fn run_insert_snippet(trigger: Option<&str>) {
    let caret = assistance::head();
    let plan = UI.with_borrow(|ui| {
        if !el("conflict").hidden() {
            return Err("Resolve the Source conflict first.");
        }
        ui.source.plan_snippet(ui.source.byte(caret), trigger)
    });
    match plan {
        Ok(plan) => {
            set_source_status("");
            apply_text_plan(plan, "insert snippet");
        }
        Err(msg) => set_source_status(msg),
    }
}

fn current_source_line() -> usize {
    UI.with_borrow(|ui| ui.source.row(ui.source.byte(assistance::head())) + 1)
}

fn toggle_breakpoint_line(line: usize) {
    UI.with_borrow_mut(|ui| {
        if ui.source.literate() {
            set_source_status("Breakpoints are available in R scripts.");
            return;
        }
        if line == 0 || line > ui.source.rows() {
            return;
        }
        if !ui.breakpoints.remove(&line) {
            ui.breakpoints.insert(line);
        }
        ui.draw_source();
        send(Action::Breakpoint {
            action: "toggle",
            line: Some(line),
            session: &ui.session,
        });
    });
}

fn clear_breakpoints() {
    UI.with_borrow_mut(|ui| {
        ui.breakpoints.clear();
        ui.draw_source();
        send(Action::Breakpoint {
            action: "clear",
            line: None,
            session: &ui.session,
        });
    });
}

struct SourceCommandArgs<'a> {
    request_id: u32,
    action: &'a str,
    title: Option<&'a str>,
    new_name: Option<&'a str>,
    width: Option<usize>,
    line: Option<usize>,
    snippet: Option<&'a str>,
    echo: Option<bool>,
}

fn plan_source_command(args: SourceCommandArgs<'_>) {
    let SourceCommandArgs {
        request_id,
        action,
        title,
        new_name,
        width,
        line,
        snippet,
        echo,
    } = args;
    let (start, end) = assistance::selection();
    let caret = assistance::head();
    let reply = UI.with_borrow(|ui| {
        let success = || SourceActionPlan {
            request_id,
            version: ui.version,
            ok: true,
            ..Default::default()
        };
        let err = |msg: String| SourceActionPlan {
            ok: false,
            error: Some(msg),
            ..success()
        };
        if ui.pending || !el("conflict").hidden() {
            return err("Wait for Source to synchronize before running this action.".into());
        }
        let from_byte = ui.source.byte(start);
        let to_byte = ui.source.byte(end);
        let caret_byte = ui.source.byte(caret);
        let ok_edit =
            |plan: crate::source::TextPlan, count: Option<usize>, name: Option<String>| {
                SourceActionPlan {
                    summary: Some(plan.summary),
                    from: Some(ui.source.offset(plan.from) as u32),
                    to: Some(ui.source.offset(plan.to) as u32),
                    replacement: Some(plan.replacement),
                    changed: Some(true),
                    count,
                    name,
                    ..success()
                }
            };
        let ok_run = |run: crate::source::SectionRun, label: &str| match run {
            crate::source::SectionRun::Script {
                range,
                first_line,
                last_line,
            } => SourceActionPlan {
                summary: Some(format!("{label} (lines {first_line}-{last_line})")),
                changed: Some(false),
                code: Some(ui.source.text[range].to_owned()),
                first_line: Some(first_line),
                last_line: Some(last_line),
                ..success()
            },
            crate::source::SectionRun::Chunks {
                bodies,
                first_line,
                last_line,
            } => {
                let items: Vec<(usize, String)> = bodies
                    .into_iter()
                    .filter_map(|body| {
                        let r = ui.source.current_chunk(body as u32, body as u32)?;
                        Some((body, ui.source.text[r].trim_end_matches('\n').to_owned()))
                    })
                    .collect();
                if items.is_empty() {
                    return err("No runnable R chunks found.".into());
                }
                let count = items.len();
                SourceActionPlan {
                    summary: Some(format!(
                        "{label}: {count} R {} (lines {first_line}-{last_line})",
                        if count == 1 { "chunk" } else { "chunks" }
                    )),
                    changed: Some(false),
                    chunks: Some(items),
                    first_line: Some(first_line),
                    last_line: Some(last_line),
                    count: Some(count),
                    ..success()
                }
            }
        };
        match action {
            "insertSection" => match ui.source.plan_insert_section(from_byte, to_byte, title) {
                Ok(plan) => ok_edit(plan, None, None),
                Err(msg) => err(msg.into()),
            },
            "insertRoxygen" => match ui.source.plan_roxygen_skeleton(caret_byte) {
                Ok(plan) => ok_edit(plan, None, None),
                Err(msg) => err(msg.into()),
            },
            "reflowComment" => {
                match ui
                    .source
                    .plan_reflow_comment(from_byte, to_byte, width.unwrap_or(80))
                {
                    Ok(Some(plan)) => ok_edit(plan, None, None),
                    Ok(None) => SourceActionPlan {
                        summary: Some("Comment is already reflowed.".into()),
                        changed: Some(false),
                        ..success()
                    },
                    Err(msg) => err(msg.into()),
                }
            }
            "extractFunction" => {
                let Some(name) = new_name.map(str::trim).filter(|s| !s.is_empty()) else {
                    return err("Provide newName for the extracted function.".into());
                };
                match ui.source.plan_extract_function(from_byte, to_byte, name) {
                    Ok(plan) => ok_edit(plan, None, Some(name.to_owned())),
                    Err(msg) => err(msg.into()),
                }
            }
            "extractVariable" => {
                let Some(name) = new_name.map(str::trim).filter(|s| !s.is_empty()) else {
                    return err("Provide newName for the extracted variable.".into());
                };
                match ui.source.plan_extract_variable(from_byte, to_byte, name) {
                    Ok(plan) => ok_edit(plan, None, Some(name.to_owned())),
                    Err(msg) => err(msg.into()),
                }
            }
            "reformatCode" | "reindent" => {
                let reindent = action == "reindent";
                match ui.source.plan_format_target(from_byte, to_byte, reindent) {
                    Ok(target) => SourceActionPlan {
                        summary: Some(target.summary),
                        from: Some(ui.source.offset(target.from) as u32),
                        to: Some(ui.source.offset(target.to) as u32),
                        code: Some(target.code),
                        base_indent: (!target.base_indent.is_empty()).then_some(target.base_indent),
                        first_line: target.first_line,
                        last_line: target.last_line,
                        ..success()
                    },
                    Err(msg) => err(msg.into()),
                }
            }
            "renameInScope" => {
                let Some(new_name) = new_name.map(str::trim).filter(|s| !s.is_empty()) else {
                    return err("Provide newName to rename the symbol in scope.".into());
                };
                match ui.source.plan_rename_in_scope(caret_byte, Some(new_name)) {
                    Ok(plan) => {
                        let count = plan.sites.len();
                        let old_name = plan.name;
                        let Some((from, to, replacement)) =
                            ui.source.apply_rename(&plan.sites, new_name)
                        else {
                            return err("Could not build rename replacement.".into());
                        };
                        ok_edit(
                            crate::source::TextPlan {
                                from,
                                to,
                                replacement,
                                select: None,
                                summary: format!(
                                    "Rename '{old_name}' to '{new_name}' ({count} {} in scope)",
                                    if count == 1 {
                                        "occurrence"
                                    } else {
                                        "occurrences"
                                    }
                                ),
                            },
                            Some(count),
                            Some(old_name),
                        )
                    }
                    Err(msg) => err(msg.into()),
                }
            }
            "goToDefinition" => match ui.source.plan_go_to_definition(caret_byte) {
                Ok(crate::source::DefinitionTarget::Local { name, row, column }) => {
                    SourceActionPlan {
                        summary: Some(format!(
                            "Jump to local definition of '{name}' on line {}",
                            row + 1
                        )),
                        changed: Some(false),
                        name: Some(name),
                        origin: Some("Source".into()),
                        target_line: Some(row),
                        target_column: Some(column),
                        ..success()
                    }
                }
                Ok(crate::source::DefinitionTarget::External {
                    name,
                    origin,
                    topic,
                }) => SourceActionPlan {
                    summary: Some(format!("'{name}' is defined in {origin}")),
                    changed: Some(false),
                    name: Some(name),
                    origin: Some(origin),
                    topic,
                    ..success()
                },
                Err(msg) => {
                    if let Some(symbol) = ui.source.symbol_name_at(caret_byte) {
                        SourceActionPlan {
                            summary: Some(format!("Search workspace for definition of '{symbol}'")),
                            changed: Some(false),
                            name: Some(symbol),
                            origin: Some("Workspace".into()),
                            ..success()
                        }
                    } else {
                        err(msg)
                    }
                }
            },
            "findUsages" => {
                let symbol = title
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .or_else(|| ui.source.symbol_name_at(caret_byte));
                let Some(symbol) = symbol else {
                    return err("Place the cursor on a symbol or pass title to find usages.".into());
                };
                SourceActionPlan {
                    summary: Some(format!("Find usages of '{symbol}'")),
                    changed: Some(false),
                    name: Some(symbol),
                    origin: Some("Workspace".into()),
                    ..success()
                }
            }
            "insertSnippet" => {
                let trigger = snippet.or(title);
                match ui.source.plan_snippet(caret_byte, trigger) {
                    Ok(plan) => ok_edit(plan, None, trigger.map(str::to_owned)),
                    Err(msg) => err(msg.into()),
                }
            }
            "toggleBreakpoint" => {
                if ui.source.literate() {
                    return err("Breakpoints are available in R scripts.".into());
                }
                let target = line.unwrap_or_else(|| ui.source.row(caret_byte) + 1);
                if target == 0 || target > ui.source.rows() {
                    return err("Line number is out of range.".into());
                }
                let active = ui.breakpoints.contains(&target);
                SourceActionPlan {
                    summary: Some(format!(
                        "{} breakpoint on line {target}",
                        if active { "Remove" } else { "Set" }
                    )),
                    changed: Some(true),
                    target_line: Some(target),
                    ..success()
                }
            }
            "clearBreakpoints" => SourceActionPlan {
                summary: Some(format!("Clear {} breakpoint(s)", ui.breakpoints.len())),
                changed: Some(!ui.breakpoints.is_empty()),
                count: Some(ui.breakpoints.len()),
                ..success()
            },
            "sourceDocument" => {
                if ui.source.literate() {
                    return err("Source Active Document is available for R scripts.".into());
                }
                let with_echo = echo.unwrap_or(false);
                SourceActionPlan {
                    summary: Some(if with_echo {
                        "Source active document with echo".into()
                    } else {
                        "Source active document".into()
                    }),
                    changed: Some(false),
                    ..success()
                }
            }
            "runSection" => match ui.source.plan_execute_section(caret_byte) {
                Ok(run) => ok_run(run, "Run section"),
                Err(msg) => err(msg.into()),
            },
            "runToLine" => match ui.source.plan_execute_to_line(caret_byte) {
                Ok(run) => ok_run(run, "Run to current line"),
                Err(msg) => err(msg.into()),
            },
            "runFromLine" => match ui.source.plan_execute_from_line(caret_byte) {
                Ok(run) => ok_run(run, "Run from current line"),
                Err(msg) => err(msg.into()),
            },
            "runFunction" => match ui.source.plan_execute_function(caret_byte) {
                Ok(run) => ok_run(run, "Run current function"),
                Err(msg) => err(msg.into()),
            },
            _ => err("Unknown Source action.".into()),
        }
    });
    send(Action::SourceActionReply(reply));
}

fn insert_operator(id: &str, pipe: bool) {
    let editor = area(id);
    let start = editor.selection_start().ok().flatten().unwrap_or_default();
    let end = editor.selection_end().ok().flatten().unwrap_or_default();
    let backward =
        start != end && editor.selection_direction().ok().flatten().as_deref() == Some("backward");
    let (operator, insertion) = UI.with_borrow(|ui| {
        let console = (id != "script").then(|| editor.value());
        let text = console.as_deref().unwrap_or(&ui.source.text);
        let byte = |offset| match &console {
            Some(text) => byte_at_utf16(text, offset),
            None => ui.source.byte(offset),
        };
        let from = byte(start);
        let cursor = if start == end || backward {
            from
        } else {
            byte(end)
        };
        let operator = if pipe {
            let prefix = if console.is_none() && !ui.source.literate() {
                ui.source.pipe_prefix(from)
            } else {
                &text[..from]
            };
            pipe_operator(prefix, ui.native_pipe, &ui.layers)
        } else {
            "<-"
        };
        (
            operator,
            operator_insertion(&text[..cursor], start != end, operator),
        )
    });
    type_text(&editor, &insertion, &format!("insert {operator}"));
}

fn dispatch(operation: Operation, id: &str) {
    if let Operation::Button(pane, button) = operation {
        let needs_focus = matches!(
            button,
            "restart"
                | "build-install"
                | "build-install-incremental"
                | "build-clean-install"
                | "history-clear"
                | "pkg-install"
                | "pkg-update"
                | "import-data"
        );
        if !owns_pane(pane) {
            if pane == "build"
                && !matches!(button, "build-stop" | "build-clear")
                && owns_pane("source")
            {
                if !el("conflict").hidden() {
                    set_source_status("Resolve the Source conflict first.");
                    return;
                }
                UI.with_borrow_mut(|ui| {
                    ui.route_after_edit = Some((pane_owner(pane), button, needs_focus));
                    ui.sync_edit();
                });
                return;
            }
            send(Action::Route {
                target: pane_owner(pane),
                button: Some(button),
                focus: needs_focus,
            });
            return;
        }
        if el(button).has_attribute("disabled") {
            return;
        }
    }
    if matches!(
        operation,
        Operation::Tab(_)
            | Operation::FocusSource
            | Operation::Explorer
            | Operation::SwitchEditor
            | Operation::HelpSearch
            | Operation::Button(..)
    ) {
        expand_data(false);
    }
    match operation {
        Operation::Run { advance } => {
            show("console");
            UI.with_borrow_mut(|ui| ui.execute(RunTarget::Statement { advance }));
        }
        Operation::RunChunk => {
            show("console");
            UI.with_borrow_mut(|ui| {
                let (start, end) = assistance::selection();
                match ui.source.current_chunk(start, end) {
                    Some(body) => {
                        ui.run_chunks([ui.source.offset(body.start)]);
                    }
                    None => ui.execute(RunTarget::Chunk(None)),
                }
            });
        }
        Operation::RunNextChunk => report::run_next(),
        Operation::RunChunksAbove => report::run_above(None),
        Operation::RunChunksBelow => report::run_below(),
        Operation::RunAllChunks => report::run_all(),
        Operation::InsertChunk => report::insert_chunk("r"),
        Operation::Knit => report::refresh(),
        Operation::Travel { back } => assistance::travel(back),
        Operation::Section { down } => report::section(down),
        Operation::Outline => report::toggle_outline(),
        Operation::Fold { close, all } => UI.with_borrow_mut(|ui| ui.fold(close, all)),
        Operation::InsertAssignment => insert_operator(id, false),
        Operation::InsertPipe => insert_operator(id, true),
        Operation::CommentLines => toggle_comment_lines(),
        Operation::InsertSection => run_insert_section(None),
        Operation::InsertRoxygen => run_insert_roxygen(),
        Operation::ReflowComment => run_reflow_comment(80),
        Operation::ExecuteSection => run_section_kind("runSection"),
        Operation::ExecuteToLine => run_section_kind("runToLine"),
        Operation::ExecuteFromLine => run_section_kind("runFromLine"),
        Operation::ExecuteFunction => run_section_kind("runFunction"),
        Operation::GoToDefinition => assistance::go_to_definition(),
        Operation::GoToFileFunction => send(Action::ProjectNav {
            action: "goToFileFunction",
            symbol: None,
        }),
        Operation::FindUsages => run_find_usages(None),
        Operation::SourceDocument { echo } => run_source_document(echo, false),
        Operation::SourceFile => run_source_document(false, true),
        Operation::RenameInScope => assistance::open_rename(),
        Operation::ExtractFunction => assistance::open_extract(true),
        Operation::ExtractVariable => assistance::open_extract(false),
        Operation::ReformatCode => request_format(false),
        Operation::Reindent => request_format(true),
        Operation::MoveLines { down } => run_move_lines(down),
        Operation::CopyLinesDown => run_copy_lines_down(),
        Operation::RemoveLine => run_remove_lines(),
        Operation::JoinLines => run_join_lines(),
        Operation::JumpToMatching => assistance::jump_to_matching(),
        Operation::ExpandSelection => assistance::expand_selection_cmd(),
        Operation::ShrinkSelection => assistance::shrink_selection_cmd(),
        Operation::InsertSnippet => run_insert_snippet(None),
        Operation::ToggleBreakpoint => toggle_breakpoint_line(current_source_line()),
        Operation::ClearBreakpoints => clear_breakpoints(),
        Operation::BlockExternalTerminal => {}
        Operation::Help => {
            let topic = if id == "script" {
                let pos = assistance::selection().0;
                UI.with_borrow(|ui| topic_at(&ui.source.text, pos).to_owned())
            } else {
                let editor = area(id);
                let position = editor.selection_start().ok().flatten().unwrap_or_default();
                topic_at(&editor.value(), position).to_owned()
            };
            ask_help(&topic);
        }
        Operation::ClearConsole => clear_console(),
        Operation::Profile(action) => {
            if action == "run" && !matches!(view_mode(), ViewMode::Source | ViewMode::Workbench) {
                send(Action::Route {
                    target: "source",
                    button: Some("profile-run"),
                    focus: true,
                });
                return;
            }
            UI.with_borrow(|ui| {
                if !ui.ready {
                    return;
                }
                let code = if action == "run" {
                    let (start, end) = assistance::selection();
                    let range = if ui.source.literate() {
                        let s = ui.source.byte(start);
                        let e = ui.source.byte(end);
                        if s < e {
                            ui.source.code(s, e)
                        } else {
                            ui.source.current_chunk(start, end)
                        }
                    } else {
                        let (r, _) = execution(&ui.source.text, start, end, false);
                        (!r.is_empty()).then_some(r)
                    };
                    range.map(|r| ui.source.text[r].to_owned())
                } else {
                    None
                };
                send(Action::Profile {
                    action,
                    session: &ui.session,
                    code: code.as_deref(),
                });
            });
        }
        Operation::Tab("terminal") => {
            if !owns_pane("terminal") {
                send(Action::Route {
                    target: "terminal",
                    button: None,
                    focus: true,
                });
            } else {
                show("terminal");
            }
        }
        Operation::SwitchEditor if id == "script" || view_mode() == ViewMode::Data => {
            show_console()
        }
        Operation::FocusSource | Operation::SwitchEditor => {
            if matches!(view_mode(), ViewMode::Pane(_)) {
                send(Action::Route {
                    target: "source",
                    button: None,
                    focus: true,
                });
            } else {
                focus(if el("data").hidden() {
                    "script"
                } else {
                    "grid"
                });
            }
        }
        Operation::Tab("console") => show_console(),
        Operation::Explorer => send(Action::Explorer),
        Operation::FindInFiles => {
            let selected = match id {
                "script" => {
                    let (start, end) = assistance::selection();
                    Some(UI.with_borrow(|ui| {
                        ui.source.text[ui.source.byte(start)..ui.source.byte(end)].to_owned()
                    }))
                }
                "input" => {
                    let editor = area("input");
                    let at = |at: Result<Option<u32>, _>| at.ok().flatten().unwrap_or_default();
                    let text = editor.value();
                    let (start, end) = (at(editor.selection_start()), at(editor.selection_end()));
                    Some(text[byte_at_utf16(&text, start)..byte_at_utf16(&text, end)].to_owned())
                }
                _ => None,
            };
            let query = selected
                .filter(|text| !text.contains('\n'))
                .unwrap_or_default();
            send(Action::FindInFiles { query: &query });
        }
        Operation::Find => find::open(false),
        Operation::FindSelection => find::open(true),
        Operation::FindNext { back } => find::next(back),
        Operation::ReplaceAndFind => find::replace(),
        Operation::Tab(pane) => show_and_focus(pane),
        Operation::HelpSearch => ask_help(""),
        Operation::Button(pane, button) => {
            show(pane);
            el(button).click();
        }
    }
}

fn keyboard(event: KeyboardEvent) {
    // The export dialog is modal. Its keys, Escape included, belong to the dialog.
    if event.is_composing() || export::is_open() {
        return;
    }
    let target = event.target().unwrap().unchecked_into::<HtmlElement>();
    let id = target.id();
    let key = event.key();
    let ctrl = event.ctrl_key() || event.meta_key();
    let terminal = target.closest("#terminal-screen").ok().flatten().is_some();
    let profile = UI.with_borrow(|ui| ui.keys);
    if id == "script"
        && !ctrl
        && !event.alt_key()
        && !event.shift_key()
        && assistance::key(&key, profile)
    {
        event.prevent_default();
        event.stop_propagation();
        return;
    }
    let finding = target.closest("#find-bar").ok().flatten().is_some();
    let surface = match id.as_str() {
        _ if terminal => Surface::Terminal,
        _ if finding => Surface::Find,
        "script" => Surface::Source,
        "input" => Surface::Console,
        _ => Surface::Other,
    };
    let modifiers = (u8::from(event.ctrl_key()) * CTRL)
        | (u8::from(event.alt_key()) * ALT)
        | (u8::from(event.shift_key()) * SHIFT)
        | (u8::from(event.meta_key()) * META);
    // The table is the only thing to search in here. Its search box is what Find opens.
    if ctrl
        && key.eq_ignore_ascii_case("f")
        && !event.alt_key()
        && !event.shift_key()
        && surface == Surface::Other
        && !el("data").hidden()
    {
        focus("data-filter");
        event.prevent_default();
        event.stop_propagation();
        return;
    }
    let code = event.code();
    let command = UI.with_borrow(|ui| {
        if !profile || event.get_modifier_state("AltGraph") {
            return None;
        }
        ui.shortcuts
            .as_ref()?
            .lookup(surface, &key, &code, modifiers)
    });
    if let Some(command) = command {
        if command == Operation::RunChunk
            && key == "Enter"
            && !UI.with_borrow(|ui| ui.source.literate())
        {
            if !event.repeat() {
                dispatch(Operation::SourceDocument { echo: true }, &id);
            }
            event.prevent_default();
            event.stop_propagation();
            return;
        }
        if command.report() {
            let moves = matches!(command, Operation::Section { .. });
            // Scripts have an outline and folds too. Their Ctrl+PageDown scrolls, as in RStudio.
            let anywhere = matches!(command, Operation::Outline | Operation::Fold { .. });
            if event.repeat() && !moves || !anywhere && !UI.with_borrow(|ui| ui.source.literate()) {
                return;
            }
        }
        dispatch(command, &id);
        event.prevent_default();
        event.stop_propagation();
        return;
    }
    // RStudio Shift+Tab expands a built-in snippet trigger at the caret in R code.
    if id == "script"
        && key == "Tab"
        && event.shift_key()
        && !ctrl
        && !event.alt_key()
        && !event.get_modifier_state("AltGraph")
    {
        let plan = UI.with_borrow(|ui| {
            if !el("conflict").hidden() {
                return None;
            }
            let (start, end) = assistance::selection();
            if start != end {
                return None;
            }
            ui.source.plan_snippet(ui.source.byte(start), None).ok()
        });
        if let Some(plan) = plan {
            apply_text_plan(plan, "insert snippet");
            event.prevent_default();
            event.stop_propagation();
            return;
        }
    }
    // Every other key belongs to the shell.
    if terminal {
        return;
    }
    if finding && !ctrl && !event.alt_key() && find::key(&id, &key, event.shift_key()) {
        event.prevent_default();
        event.stop_propagation();
        return;
    }
    // Tab leaves the menu like a click elsewhere and moves focus on as usual.
    let menu = MENUS.iter().map(|(menu, _)| *menu);
    let menu = menu.into_iter().find(|menu| !el(menu).hidden());
    if let Some(menu) = menu
        && key == "Tab"
    {
        close_menu(menu, false);
        return;
    }
    if matches!(key.as_str(), "ArrowDown" | "ArrowUp" | "Home" | "End")
        && menu.is_some_and(|menu| menu_step(menu, &key))
    {
        event.prevent_default();
        return;
    }
    match (id.as_str(), key.as_str()) {
        (_, "Escape") if !el("filter-form").hidden() => {
            UI.with_borrow_mut(|ui| ui.close_filter(true))
        }
        ("minimum" | "maximum" | "contains", "Enter") => {
            UI.with_borrow_mut(|ui| ui.apply_filter(false))
        }
        ("filter-column", "Enter") => {
            if let Some(first) = el("filter-columns")
                .query_selector("[data-choose]")
                .unwrap()
            {
                first.unchecked_into::<HtmlElement>().click();
            }
        }
        ("data-filter", "Escape") => {
            field("data-filter").set_value("");
            UI.with_borrow_mut(Ui::filters_changed);
        }
        (_, "Escape")
            if el("expand-data").get_attribute("aria-pressed").as_deref() == Some("true") =>
        {
            expand_data(false);
            focus("expand-data");
        }
        (_, "Escape") if !el("chunk-options").hidden() => options::close(false),
        (_, "Escape") if !el("parameters").hidden() => parameters::close(),
        ("chunk-name" | "chunk-width" | "chunk-height", "Enter") => {
            if !el("chunk-options-apply").has_attribute("disabled") {
                options::close(true);
            }
        }
        (_, "Escape") if !el("clear-confirm").hidden() => close_clear(true),
        (_, "Escape") if !el("history-clear-confirm").hidden() => history::close_clear(true),
        (_, "Escape") if !el("build-install-confirm").hidden() => build::close_confirm(true),
        (_, "Escape") if !el("job-form").hidden() => jobs::close_form(true),
        (_, "Escape") if !el("job-import-confirm").hidden() => jobs::close_import(true),
        (_, "Escape") if !el("pkg-install-form").hidden() => packages::close_install(true),
        (_, "Escape") if !el("pkg-update-form").hidden() => packages::close_update(true),
        (_, "Escape") if !el("pkg-remove-confirm").hidden() => packages::close_remove(true),
        (_, "Escape") if !el("import-form").hidden() => import::close(true),
        (_, "Escape") if !el("conn-form").hidden() => connections::close_form(true),
        (_, "F4")
            if event.shift_key() && (event.ctrl_key() || event.meta_key()) && !event.alt_key() =>
        {
            visual::toggle();
        }
        ("import-path" | "import-name", "Enter") => import::request_preview(),
        ("pkg-install-names" | "pkg-install-archive", "Enter") => packages::submit_install(),
        ("job-script" | "job-dir" | "job-name" | "job-results-name", "Enter") => {
            jobs::submit_form();
        }
        (_, "Escape") if menu.is_some() => close_menu(menu.unwrap_or_default(), true),
        (_, "Escape") if !el("restart-confirm").hidden() => close_restart(true),
        ("new-name", "Enter") => assistance::rename_calls(),
        ("extract-name", "Enter") => assistance::apply_extract(),
        ("new-name" | "extract-name", "Escape") => {
            UI.with_borrow_mut(|ui| ui.hints.dismiss());
            focus("script");
        }
        ("filter", "Escape") => {
            field("filter").set_value("");
            UI.with_borrow(Ui::environment);
            focus("filter");
        }
        ("history-filter", "Escape") => {
            field("history-filter").set_value("");
            UI.with_borrow(Ui::history);
            focus("history-filter");
        }
        ("package-filter", "Escape") => {
            field("package-filter").set_value("");
            UI.with_borrow(Ui::library);
            focus("package-filter");
        }
        ("grid", "Escape") if UI.with_borrow(|ui| ui.selected_cell.is_some()) => {
            UI.with_borrow_mut(Ui::clear_cell_selection);
        }
        ("grid", "c" | "C") if ctrl && !event.alt_key() => {
            let has_text_selection = web_sys::window()
                .and_then(|w| w.get_selection().ok().flatten())
                .and_then(|s| s.to_string().as_string())
                .is_some_and(|s| !s.is_empty());
            if !has_text_selection && UI.with_borrow(|ui| ui.copy_selected(event.shift_key())) {
                event.prevent_default();
                return;
            }
            return;
        }
        ("grid", "ArrowUp" | "ArrowDown" | "ArrowLeft" | "ArrowRight")
            if !ctrl && !event.alt_key() && !event.shift_key() =>
        {
            if UI.with_borrow_mut(|ui| ui.move_cell_selection(&key)) {
                event.prevent_default();
                return;
            }
            return;
        }
        (id, "ArrowLeft" | "ArrowRight") if id.starts_with("tab-") => {
            let tabs = target.parent_element().unwrap();
            let next = if key == "ArrowLeft" {
                target
                    .previous_element_sibling()
                    .or_else(|| tabs.last_element_child())
            } else {
                target
                    .next_element_sibling()
                    .or_else(|| tabs.first_element_child())
            };
            let next = next.unwrap().unchecked_into::<HtmlElement>();
            if !next.hidden() {
                show_and_focus(next.id().trim_start_matches("tab-"));
            }
        }
        ("topic", "Enter") => ask_help(field("topic").value().trim()),
        ("script", "s" | "S") if ctrl && !event.alt_key() && !event.shift_key() => UI
            .with_borrow_mut(|ui| {
                if ui.save.is_none() {
                    ui.save = Some(Action::Save);
                }
                ui.sync_edit();
            }),
        ("answer", "Enter")
            if !event.repeat() && !ctrl && !event.alt_key() && !event.shift_key() =>
        {
            UI.with_borrow_mut(|ui| ui.respond(false));
        }
        ("answer" | "input", "Escape")
            if profile
                && !ctrl
                && !event.alt_key()
                && !event.shift_key()
                && !event.repeat()
                && UI.with_borrow(|ui| ui.execution.is_some()) =>
        {
            UI.with_borrow_mut(|ui| ui.respond(true));
        }
        ("input", "Enter") if !ctrl && !event.alt_key() && !event.shift_key() => {
            if !event.repeat() {
                UI.with_borrow_mut(|ui| ui.execute(RunTarget::Console))
            }
        }
        ("input", "Escape") if profile && UI.with_borrow(|ui| ui.continuation.is_some()) => {
            UI.with_borrow_mut(Ui::cancel_input);
        }
        ("input", "Escape")
            if profile && !ctrl && !event.alt_key() && !event.shift_key() && !event.repeat() =>
        {
            let Some(id) =
                UI.with_borrow(|ui| ui.shiny.filter(|_| ui.ready && ui.submitted.is_none()))
            else {
                return;
            };
            UI.with_borrow(|ui| {
                send(Action::StopShiny {
                    session: &ui.session,
                    id,
                })
            });
        }
        ("input", "ArrowUp" | "ArrowDown") => {
            let value = area("input").value();
            let pos =
                super::byte_at_utf16(&value, area("input").selection_start().unwrap().unwrap());
            let up = key == "ArrowUp";
            if (if up { &value[..pos] } else { &value[pos..] }).contains('\n') {
                return;
            }
            UI.with_borrow_mut(|ui| {
                if ui.cursor == ui.history.len() {
                    ui.draft = value
                }
                ui.cursor = if up {
                    ui.cursor.saturating_sub(1)
                } else {
                    (ui.cursor + 1).min(ui.history.len())
                };
                set_input(
                    ui.history
                        .get(ui.cursor)
                        .map_or(&ui.draft, |command| &command.text),
                );
            });
        }
        _ => return,
    }
    event.prevent_default();
    event.stop_propagation();
}

fn splitters() {
    let mode = view_mode();
    let handles: &[(&str, &str, i32)] = match mode {
        ViewMode::Workbench => &[
            ("split-x", "--width", 40),
            ("split-y", "--left", 60),
            ("split-z", "--right", 49),
        ],
        _ => return,
    };
    let win = web_sys::window().unwrap();
    let desk = el("desk");
    for &(id, prop, initial) in handles {
        let handle = el(id);
        listen(&handle, "mousedown", move |e: MouseEvent| {
            e.prevent_default();
            el("desk").set_attribute("data-resize", prop).unwrap();
        });
        listen(&handle, "keydown", move |e: KeyboardEvent| {
            let delta = match e.key().as_str() {
                "ArrowLeft" | "ArrowUp" => -2,
                "ArrowRight" | "ArrowDown" => 2,
                _ => return,
            };
            let style = el("desk").style();
            let current = style.get_property_value(prop).unwrap();
            let initial = if prop == "--left" && !el("data").hidden() {
                71
            } else {
                initial
            };
            let n = current
                .trim_end_matches('%')
                .parse::<i32>()
                .unwrap_or(initial);
            adjust(prop, n + if prop == "--width" { -delta } else { delta });
        });
    }
    listen(&win, "mousemove", move |e: MouseEvent| {
        if let Some(prop) = desk.get_attribute("data-resize") {
            if e.buttons() == 0 {
                release();
                return;
            }
            let value = if prop == "--width" {
                100 - e.client_x() * 100 / desk.client_width().max(1)
            } else {
                e.client_y() * 100 / desk.client_height().max(1)
            };
            adjust(&prop, value);
        }
    });
    listen(&win, "mouseup", |_: MouseEvent| release());
}

fn resizing() -> bool {
    el("desk").has_attribute("data-resize")
}

fn release() {
    if resizing() {
        el("desk").remove_attribute("data-resize").unwrap();
        UI.with_borrow_mut(Ui::settle);
    }
}
fn adjust(prop: &str, value: i32) {
    let size = if prop == "--width" {
        format!("{}%", value.clamp(22, 55))
    } else {
        value.clamp(20, 80).to_string()
    };
    el("desk").style().set_property(prop, &size).unwrap();
}

fn mac_client() -> bool {
    web_sys::window()
        .unwrap()
        .navigator()
        .platform()
        .is_ok_and(|p| p.starts_with("Mac"))
}

#[wasm_bindgen]
pub fn mount() {
    match Keymap::resolve(&[], mac_client()) {
        Ok(map) => UI.with_borrow_mut(|ui| ui.shortcuts = Some(map)),
        Err(error) => send(Action::Shortcuts { error }),
    }
    let document = web_sys::window().unwrap().document().unwrap();
    document
        .body()
        .unwrap()
        .set_inner_html(include_str!("workbench.html"));
    let tabs = document
        .query_selector_all(
            "#inspect > .tabs [role=tab], #lower .tabs [role=tab], #output > .tabs [role=tab]",
        )
        .unwrap();
    for i in 0..tabs.length() {
        let tab = tabs.item(i).unwrap().unchecked_into::<HtmlElement>();
        if let Some(pane) = tab.get_attribute("aria-controls") {
            click(&tab.id(), move || show(&pane));
        }
    }
    let shown = match view_mode() {
        ViewMode::Workbench => None,
        ViewMode::Source | ViewMode::Data => Some("source"),
        ViewMode::Profile => {
            el("profile").set_hidden(false);
            el("profile").set_tab_index(-1);
            Some("profile")
        }
        ViewMode::Pane(pane) => {
            select(pane);
            el(pane).set_tab_index(-1);
            Some(pane)
        }
    };
    if let Some(shown) = shown {
        // The page has every pane. This view shows one, which fills it.
        desk_class("single", true);
        let section = el(shown).closest("section").unwrap().unwrap();
        section.class_list().add_1("shown").unwrap();
    }
    click("start", || {
        send(Action::Start);
        if view_mode() == ViewMode::Workbench {
            focus("script");
        }
    });
    click("execute", || {
        focus("script");
        dispatch(Operation::Run { advance: true }, "script");
    });
    click("erase", || {
        dispatch(Operation::ClearConsole, "input");
        show_console()
    });
    for (id, command) in [
        ("debug-continue", "c"),
        ("debug-next", "n"),
        ("debug-in", "s"),
        ("debug-finish", "f"),
    ] {
        click(id, move || {
            if el("debug-actions").hidden() {
                return;
            }
            let answer = field("answer");
            if !answer.value().is_empty() {
                el("state").set_inner_text("Evaluate or clear the expression first.");
                focus("answer");
                return;
            }
            answer.set_value(command);
            UI.with_borrow_mut(|ui| ui.respond(false));
        });
    }
    click("send-answer", || UI.with_borrow_mut(|ui| ui.respond(false)));
    click("interrupt", || UI.with_borrow_mut(|ui| ui.respond(true)));
    // Single-line inputs strip line breaks before Rust can check the original text.
    listen(&el("answer"), "paste", |event: web_sys::ClipboardEvent| {
        let text = event
            .clipboard_data()
            .and_then(|data| data.get_data("text/plain").ok());
        if text.is_none_or(|value| value.contains(['\r', '\n', '\0'])) {
            event.prevent_default();
            el("state").set_inner_text("Paste refused · use one line");
        }
    });
    listen(&el("answer"), "drop", |event: web_sys::Event| {
        event.prevent_default();
        el("state").set_inner_text("Drop refused · enter one line");
    });
    click("cancel-input", || {
        UI.with_borrow_mut(Ui::cancel_input);
        focus("input");
    });
    for action in ["prev", "next", "zoom", "clear-plot"] {
        click(action, move || {
            UI.with_borrow(|ui| {
                if let Some(id) = ui.plot_id {
                    send(Action::Plot {
                        action: if action == "clear-plot" {
                            "clear"
                        } else {
                            action
                        },
                        id,
                        session: &ui.session,
                    });
                }
            })
        });
    }
    click("plot-locate", || {
        let btn = el("plot-locate");
        let on = btn.get_attribute("aria-pressed").as_deref() != Some("true");
        btn.set_attribute("aria-pressed", if on { "true" } else { "false" })
            .unwrap();
        el("plot-canvas")
            .class_list()
            .toggle_with_force("locating", on)
            .unwrap();
        el("plot-status").set_inner_text(if on {
            "Click plot to pick coordinates…"
        } else {
            ""
        });
    });
    listen(&el("image"), "click", |event: MouseEvent| {
        if el("plot-locate").get_attribute("aria-pressed").as_deref() != Some("true") {
            return;
        }
        let img = el("image");
        let rect = img.get_bounding_client_rect();
        if rect.width() <= 0.0 || rect.height() <= 0.0 {
            return;
        }
        // Account for object-fit: contain letterboxing when computing normalized plot coordinates.
        let (plot_left, plot_top, plot_w, plot_h) =
            web_sys::js_sys::Reflect::get(&img, &"naturalWidth".into())
                .ok()
                .and_then(|w| w.as_f64())
                .zip(
                    web_sys::js_sys::Reflect::get(&img, &"naturalHeight".into())
                        .ok()
                        .and_then(|h| h.as_f64()),
                )
                .and_then(|(nw, nh)| {
                    if nw <= 0.0 || nh <= 0.0 {
                        return None;
                    }
                    let scale = (rect.width() / nw).min(rect.height() / nh);
                    let rw = nw * scale;
                    let rh = nh * scale;
                    Some((
                        rect.left() + (rect.width() - rw) / 2.0,
                        rect.top() + (rect.height() - rh) / 2.0,
                        rw,
                        rh,
                    ))
                })
                .unwrap_or((rect.left(), rect.top(), rect.width(), rect.height()));
        let rel_x = ((f64::from(event.client_x()) - plot_left) / plot_w).clamp(0.0, 1.0);
        let rel_y = (1.0 - (f64::from(event.client_y()) - plot_top) / plot_h).clamp(0.0, 1.0);
        let text = format!("({rel_x:.3}, {rel_y:.3})");
        el("plot-status").set_inner_text(&format!("Plot coord: {text}"));
        if let Some(win) = web_sys::window()
            && let Ok(clip) = web_sys::js_sys::Reflect::get(&win.navigator(), &"clipboard".into())
            && let Ok(write_fn) = web_sys::js_sys::Reflect::get(&clip, &"writeText".into())
            && let Ok(func) = write_fn.dyn_into::<web_sys::js_sys::Function>()
        {
            let _ = func.call1(&clip, &text.into());
        }
    });
    click("clear-env", || {
        if !el("clear-confirm").hidden() {
            return close_clear(true);
        }
        field("clear-hidden").set_checked(false);
        UI.with_borrow(Ui::clear_prompt);
        el("clear-confirm").set_hidden(false);
        el("clear-env")
            .set_attribute("aria-expanded", "true")
            .unwrap();
        // The safe choice has focus. Remove needs a deliberate move.
        focus("clear-cancel");
    });
    click("clear-cancel", || close_clear(true));
    click("restart", || {
        if !el("restart-confirm").hidden() {
            return close_restart(true);
        }
        // RStudio's shortcut also arrives here, and there is nothing to restart before R starts.
        if UI.with_borrow(|ui| ui.session.is_empty()) {
            return;
        }
        open_restart(None);
    });
    click("restart-cancel", || close_restart(true));
    click("restart-go", || {
        UI.with_borrow(|ui| {
            if ui.session.is_empty() {
                return;
            }
            el("state").set_inner_text("Restarting R…");
            send(Action::Restart {
                session: &ui.session,
                count: ui.restart_count,
                path: ui.restart_path.as_deref(),
            });
        });
        close_restart(false);
    });
    click("r-version", || {
        if !el("r-menu").hidden() {
            return close_menu("r-menu", true);
        }
        el("r-menu").set_hidden(false);
        el("r-version")
            .set_attribute("aria-expanded", "true")
            .unwrap();
        // The last list shows at once. The host looks again, since R can be installed meanwhile.
        el("r-status").set_hidden(false);
        el("r-status").set_inner_text("Finding R installations…");
        UI.with_borrow(Ui::version_list);
        send(Action::Versions);
    });
    listen(&el("r-list"), "click", |e: MouseEvent| {
        let Some(item) = e
            .target()
            .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
            .and_then(|t| t.closest("[data-path]").ok().flatten())
        else {
            return;
        };
        if item.get_attribute("aria-checked").as_deref() == Some("true") {
            return close_menu("r-menu", true);
        }
        open_restart(item.get_attribute("data-path"));
    });
    click("wd", || {
        if !el("wd-menu").hidden() {
            return close_menu("wd-menu", true);
        }
        el("wd-menu").set_hidden(false);
        el("wd").set_attribute("aria-expanded", "true").unwrap();
        focus("wd-project");
    });
    for (id, target) in [
        ("wd-project", "project"),
        ("wd-source", "source"),
        ("wd-choose", "choose"),
    ] {
        click(id, move || set_directory(target));
    }
    listen(&el("clear-hidden"), "change", |_: web_sys::Event| {
        UI.with_borrow(Ui::clear_prompt)
    });
    click("clear-remove", || {
        UI.with_borrow(|ui| {
            let hidden = field("clear-hidden").checked();
            let count = ui.clear_count(hidden);
            if !ui.ready || ui.debug_scope.is_some() || ui.partial || count == 0 {
                return;
            }
            el("state").set_inner_text("Waiting for R…");
            send(Action::ClearEnvironment {
                session: &ui.session,
                command: ui.last_command,
                count,
                hidden,
            });
        });
        close_clear(true);
    });
    click("global-label", || {
        let menu = el("env-menu");
        if !menu.hidden() {
            return close_menu("env-menu", true);
        }
        UI.with_borrow(|ui| {
            if !ui.ready || ui.debug_scope.is_some() {
                return;
            }
            ui.render_env_menu();
            menu.set_hidden(false);
            let btn = el("global-label");
            btn.set_attribute("aria-expanded", "true").unwrap();
            let pane = el("environment").get_bounding_client_rect();
            let rect = btn.get_bounding_client_rect();
            let style = menu.style();
            let _ = style.set_property(
                "top",
                &format!("{}px", (rect.bottom() - pane.top() + 2.0).max(0.0)),
            );
            let _ = style.set_property(
                "left",
                &format!("{}px", (rect.left() - pane.left()).max(4.0)),
            );
            if let Ok(Some(first)) = menu.query_selector("button") {
                let _ = first.unchecked_into::<HtmlElement>().focus();
            }
        });
    });
    listen(&el("env-menu"), "click", |e: MouseEvent| {
        let Some(target) = e
            .target()
            .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
        else {
            return;
        };
        if target.closest("#env-import-item").ok().flatten().is_some() {
            import::open();
            return;
        }
        for (sel, action) in [
            ("#env-load-ws", "load"),
            ("#env-save-ws", "save"),
            ("#env-gc", "gc"),
        ] {
            if target.closest(sel).ok().flatten().is_some() {
                close_menu("env-menu", true);
                UI.with_borrow(|ui| {
                    if ui.ready && ui.debug_scope.is_none() {
                        send(Action::Workspace {
                            action,
                            session: &ui.session,
                        });
                    }
                });
                return;
            }
        }
        let Some(item) = target.closest("[data-env]").ok().flatten() else {
            return;
        };
        let Some(name) = item.get_attribute("data-env") else {
            return;
        };
        close_menu("env-menu", true);
        UI.with_borrow_mut(|ui| {
            if name == ".GlobalEnv" {
                ui.active_env.clear();
                ui.env_objects = None;
                ui.expanded = None;
                ui.update_env_header();
                ui.environment();
            } else if ui.ready {
                ui.active_env = name.clone();
                ui.env_objects = None;
                ui.expanded = None;
                ui.update_env_header();
                el("objects").set_inner_html(&empty("box", "Loading environment…", &name));
                send(Action::Env {
                    session: &ui.session,
                    name: &name,
                });
            }
        });
    });
    listen(&el("objects"), "click", |e: MouseEvent| {
        if let Some(pin) = e
            .target()
            .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
            .and_then(|t| t.closest("[data-pin]").ok().flatten())
            && let Some(name) = pin.get_attribute("data-pin")
        {
            UI.with_borrow_mut(|ui| {
                if !ui.pinned.remove(&name) {
                    ui.pinned.insert(name);
                }
                ui.environment();
            });
            return;
        }
        if let Some(frame) = row_index(&e, "data-frame") {
            UI.with_borrow_mut(|ui| {
                if let (Some(execution), Some(prompt)) = (ui.execution, ui.prompt) {
                    ui.restore_frame = true;
                    el("frame-status").set_inner_text("Loading…");
                    send(Action::Respond {
                        session: &ui.session,
                        execution,
                        prompt: Some(prompt),
                        frame: u32::try_from(frame).ok(),
                        answer: None,
                        interrupt: false,
                    });
                }
            });
        } else if let Some(index) = row_index(&e, "data-index") {
            UI.with_borrow_mut(|ui| ui.view(index));
        } else if let Some(index) = row_index(&e, "data-detail") {
            UI.with_borrow(|ui| {
                let bindings = ui.visible_bindings();
                if ui.ready
                    && let Some(item) = bindings.get(index)
                {
                    let env = (!ui.active_env.is_empty() && ui.active_env != ".GlobalEnv")
                        .then_some(ui.active_env.as_str());
                    send(Action::Detail {
                        session: &ui.session,
                        command: ui.last_command,
                        name: &item.name,
                        env,
                    });
                }
            });
        }
    });
    listen(&el("cells"), "click", |e: MouseEvent| {
        if let Some(index) = row_index(&e, "data-index") {
            UI.with_borrow_mut(|ui| ui.sort_by(index));
        } else if let Some(index) = row_index(&e, "data-filter-col") {
            UI.with_borrow_mut(|ui| {
                if ui.filter_col == Some(index) {
                    return ui.close_filter(true);
                }
                if let Some(button) = el("cells")
                    .query_selector(&format!("[data-filter-col='{index}']"))
                    .unwrap()
                {
                    ui.open_filter(Some(index), &button.unchecked_into());
                }
            });
        } else if let Some(td) = e
            .target()
            .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
            .and_then(|t| t.closest("td[data-col]").ok().flatten())
        {
            if let (Some(col), Some(row)) = (
                td.get_attribute("data-col")
                    .and_then(|s| s.parse::<usize>().ok()),
                td.closest("tr[data-row]")
                    .ok()
                    .flatten()
                    .and_then(|tr| tr.get_attribute("data-row"))
                    .and_then(|s| s.parse::<usize>().ok()),
            ) {
                UI.with_borrow_mut(|ui| ui.select_cell(row, Some(col)));
                focus("grid");
            }
        } else if let Some(row) = row_index(&e, "data-row-header") {
            UI.with_borrow_mut(|ui| ui.select_cell(row, None));
            focus("grid");
        }
    });
    listen(&el("grid"), "scroll", |_: web_sys::Event| grid_resized());
    listen(&el("data-filter"), "input", |_: web_sys::Event| {
        UI.with_borrow_mut(Ui::filters_changed)
    });
    click("expand-data", || {
        let expanded = el("expand-data").get_attribute("aria-pressed");
        expand_data(expanded.as_deref() != Some("true"));
    });
    click("reset-data", || {
        field("data-filter").set_value("");
        UI.with_borrow_mut(|ui| {
            ui.filters.clear();
            ui.sort = None;
            ui.close_filter(false);
            ui.filters_changed();
        });
        focus("data-filter");
    });
    viewer_events();
    click("back", || {
        UI.with_borrow_mut(|ui| ui.revisit(ui.place.saturating_sub(1)))
    });
    click("forward", || {
        UI.with_borrow_mut(|ui| ui.revisit(ui.place + 1))
    });
    click("help-examples", || {
        UI.with_borrow(|ui| {
            if ui.ready && ui.help_has_examples {
                send(Action::HelpCommand {
                    action: "examples",
                    session: &ui.session,
                });
            }
        });
    });
    click("help-popout", || {
        UI.with_borrow(|ui| {
            if ui.help_has_page {
                send(Action::HelpCommand {
                    action: "popout",
                    session: &ui.session,
                });
            }
        });
    });
    listen(&el("article"), "click", |e: MouseEvent| {
        let target = e.target().unwrap().unchecked_into::<HtmlElement>();
        if target.closest("[data-run-examples]").unwrap().is_some() {
            e.prevent_default();
            UI.with_borrow(|ui| {
                if ui.ready && ui.help_has_examples {
                    send(Action::HelpCommand {
                        action: "examples",
                        session: &ui.session,
                    });
                }
            });
        } else if let Some(link) = target.closest("[data-topic]").unwrap() {
            e.prevent_default();
            send(Action::Help {
                topic: &link.get_attribute("data-topic").unwrap(),
                package: link.get_attribute("data-package").as_deref(),
                search: None,
                vignette: None,
            });
        } else if let Some(link) = target.closest("[data-vignette]").unwrap() {
            e.prevent_default();
            send(Action::Help {
                topic: "",
                package: link.get_attribute("data-package").as_deref(),
                search: None,
                vignette: link.get_attribute("data-vignette").as_deref(),
            });
        } else if let Some(btn) = target.closest("[data-search]").unwrap() {
            e.prevent_default();
            send(Action::Help {
                topic: "",
                package: None,
                search: btn.get_attribute("data-search").as_deref(),
                vignette: None,
            });
        }
    });
    click("retry-packages", || UI.with_borrow_mut(Ui::load_packages));
    packages::mount();
    import::mount();
    connections::mount();
    profile::mount();
    visual::mount();
    listen(&el("package-filter"), "input", |_: web_sys::Event| {
        UI.with_borrow(Ui::library)
    });
    listen(&el("filter"), "input", |_: web_sys::Event| {
        UI.with_borrow(Ui::environment)
    });
    assistance::mount();
    output::mount();
    fold::mount();
    options::mount();
    parameters::mount();
    find::mount();
    report::mount();
    build::mount();
    history::mount();
    jobs::mount();
    export::mount();
    listen(&el("input"), "input", |_: web_sys::Event| {
        let session = el("session");
        session.set_scroll_top(session.scroll_height());
    });
    // Chromium spins a focused number field on wheel; values are typed, never scrolled (design.md).
    let fields = document.query_selector_all("input[type=number]").unwrap();
    for i in 0..fields.length() {
        prevent_number_wheel(&fields.get(i).unwrap());
    }
    // Capture, because the terminal handles keys at its own text area before they bubble,
    // and pane shortcuts must not reach the shell or VS Code from there.
    let keys = Closure::<dyn FnMut(KeyboardEvent)>::new(keyboard);
    document
        .add_event_listener_with_callback_and_bool("keydown", keys.as_ref().unchecked_ref(), true)
        .unwrap();
    keys.forget();
    // Like other anchored popovers, the confirmation closes when the pointer or focus leaves it.
    for name in ["pointerdown", "focusin"] {
        listen(&document, name, |event: web_sys::Event| {
            let inside = event
                .target()
                .and_then(|t| t.dyn_into::<web_sys::Node>().ok())
                .is_some_and(|node| {
                    el("clear-confirm").contains(Some(&node))
                        || el("clear-env").contains(Some(&node))
                });
            if !inside && !el("clear-confirm").hidden() {
                close_clear(false);
            }
            let node = event
                .target()
                .and_then(|t| t.dyn_into::<web_sys::Node>().ok());
            let outside = |popover: &str, anchor: &str| {
                !el(popover).hidden()
                    && !node.as_ref().is_some_and(|node| {
                        el(popover).contains(Some(node)) || el(anchor).contains(Some(node))
                    })
            };
            for (menu, anchor) in MENUS {
                if outside(menu, anchor) {
                    close_menu(menu, false);
                }
            }
            if outside("chunk-options", "chunk-gears") {
                options::close(true);
            }
            if outside("filter-form", "add-filter")
                && !node
                    .as_ref()
                    .and_then(|node| node.dyn_ref::<web_sys::Element>())
                    .is_some_and(|e| e.closest("[data-filter-col]").unwrap().is_some())
            {
                // Moving focus can come from code that already holds the state.
                UI.with(|ui| {
                    if let Ok(mut ui) = ui.try_borrow_mut() {
                        ui.close_filter(false);
                    }
                });
            }
            if outside("restart-confirm", "restart") {
                close_restart(false);
            }
            if outside("build-install-confirm", "build-install") {
                build::close_confirm(false);
            }
            if outside("history-clear-confirm", "history-clear") {
                history::close_clear(false);
            }
            if outside("job-form", "job-start") {
                jobs::close_form(false);
            }
            if outside("job-import-confirm", "job-import") {
                jobs::close_import(false);
            }
            if outside("pkg-install-form", "pkg-install") {
                packages::close_install(false);
            }
            if outside("pkg-update-form", "pkg-update") {
                packages::close_update(false);
            }
            if outside("import-form", "import-data") {
                import::close(false);
            }
            if outside("conn-form", "conn-new") {
                connections::close_form(false);
            }
            if !el("pkg-remove-confirm").hidden()
                && !node.as_ref().is_some_and(|n| {
                    el("pkg-remove-confirm").contains(Some(n))
                        || n.dyn_ref::<web_sys::Element>()
                            .and_then(|e| e.closest("[data-remove]").ok().flatten())
                            .is_some()
                })
            {
                packages::close_remove(false);
            }
        });
    }
    splitters();
    if view_mode() == ViewMode::Data {
        show_grid();
    }
}
