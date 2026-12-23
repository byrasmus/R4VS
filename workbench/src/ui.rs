use super::commands::Operation;
use super::shortcuts::{ALT, CTRL, Keymap, META, SHIFT, Surface};
use super::{
    HISTORY_LIMIT, byte_at_utf16, css_rgb, escape, execution, help, highlight, history_cursor,
    next_window, operator_insertion, pipe_operator, r_type, short_path, split_topic,
    toggle_comment, topic_at, view_call,
};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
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
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Action<'a> {
    Preview {
        action: &'a str,
    },
    // VS Code's file dialog for one field of the parameter form.
    Browse {
        version: u32,
        index: usize,
    },
    // A report written with chosen parameters, bound to the version the form was made for.
    Knit {
        action: &'a str,
        version: u32,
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
        session: &'a str,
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
        line: usize,
        #[serde(skip_serializing_if = "Option::is_none")]
        part: Lines,
    },
    Clear {
        session: &'a str,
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
    // VS Code owns the search in files. It starts from the text selected here.
    #[serde(rename = "findInFiles")]
    FindInFiles {
        query: &'a str,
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
    #[serde(rename = "openFile")]
    OpenFile {
        scale: f64,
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
        command: u32,
        name: &'a str,
    },
    Packages {
        session: &'a str,
    },
    Reference {
        session: &'a str,
        snapshot: u32,
        package: &'a str,
        topic: &'a str,
    },
    Csv {
        text: &'a str,
    },
    Displayed {
        generation: u32,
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
        package: Option<&'a str>,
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
    line: Option<u32>,
}

#[derive(Deserialize, Default)]
struct DebugScope {
    frame: u32,
    frames: Vec<StackFrame>,
    objects: Vec<Binding>,
    #[serde(rename = "sourceVersion")]
    source_version: Option<u32>,
}

#[derive(Deserialize)]
struct Binding {
    name: String,
    kind: String,
    rows: Option<usize>,
    cols: Option<usize>,
    preview: Option<String>,
    sample: Option<String>,
    length: Option<u64>,
}

#[derive(Deserialize)]
struct Detail {
    total: usize,
    fields: Vec<Binding>,
}

impl Detail {
    fn html(&self) -> String {
        let mut html = String::new();
        // Rows read like str(): `$ mpg  num  21 21 22.8 …`.
        for field in &self.fields {
            let name = escape(&field.name);
            let label = if field.name.starts_with("[[") {
                name.clone()
            } else {
                format!("$ {name}")
            };
            let value = escape(field.preview.as_deref().unwrap_or_default());
            write!(
                html,
                "<div class='member'><code title='{name}'>{label}</code>\
                <small title='{kind}'>{}</small><span title='{value}'>{value}</span></div>",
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
}

#[derive(Deserialize)]
struct Facet {
    col: usize,
    missing: usize,
    distinct: usize,
    values: Vec<(String, usize)>,
    bins: Vec<Bin>,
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

fn column_index() -> Option<usize> {
    select_box("column").value().parse().ok()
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
    cols: usize,
    row: usize,
    col: usize,
    names: Vec<String>,
    columns: Vec<Column>,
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
        for column in &self.columns[cols.start - self.col..cols.end - self.col] {
            let number = matches!(column.kind.as_str(), "numeric" | "integer");
            match &column.cells[i] {
                Some(text) if number => {
                    write!(
                        html,
                        "<td class='number' title='{0}'>{0}</td>",
                        escape(text)
                    )
                }
                Some(text) if matches!(column.kind.as_str(), "factor" | "logical" | "ordered") => {
                    write!(
                        html,
                        "<td><span class='category' title='{0}'>{0}</span></td>",
                        escape(text)
                    )
                }
                Some(text) => write!(html, "<td title='{0}'>{0}</td>", escape(text)),
                None if number => write!(html, "<td class='number missing'>NA</td>"),
                None => write!(html, "<td class='missing'>NA</td>"),
            }
            .unwrap();
        }
    }

    fn write_rows(&self, html: &mut String, rows: Range<usize>, cols: &Range<usize>) {
        for row in rows {
            let i = row - self.row;
            let name = &self.names[i];
            // Stripe by logical row, even when the first row is removed.
            html.push_str(if row % 2 == 1 {
                "<tr class='even'>"
            } else {
                "<tr>"
            });
            write!(html, "<th scope='row' title='{0}'>{0}</th>", escape(name)).unwrap();
            self.write_cells(html, i, cols);
            html.push_str("</tr>");
        }
    }

    fn column_width(&self, index: usize) -> usize {
        if self.cols > WINDOW_COLS {
            return COLUMN_WIDTH;
        }
        let col = &self.columns[index - self.col];
        let min = match col.shape.as_str() {
            "number" => 64,
            "time" => 152,
            _ => 96,
        };
        min.max(30 + 7 * col.name.chars().take(20).count())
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
struct Package {
    name: String,
    version: String,
    title: Option<String>,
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
    Preferences {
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
    },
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
    File(file::Shown),
    Exported {
        error: Option<String>,
        #[serde(default)]
        cancelled: bool,
    },
    Copied {
        error: Option<String>,
    },
    Packages {
        session: String,
        packages: Option<Vec<Package>>,
        error: Option<String>,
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
    Help {
        topic: String,
        package: Option<String>,
        html: Option<String>,
        error: Option<String>,
    },
    Command(Command),
    History {
        commands: Vec<Command>,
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
    caret_lines: Option<(u32, usize, Lines)>,
    pending: bool,
    save: Option<Action<'static>>,
    // A build waits like Save, so it never runs files older than Source shows.
    build: Option<(&'static str, String)>,
    keys: bool,
    shortcuts: Option<Keymap>,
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
    queued_lines: Vec<usize>,
    // Whether R can run a chunk now or after the code it runs.
    queues: bool,
    // How many waiting chunks an error, Stop or an edit left out.
    skipped: usize,
    outputs: output::Outputs,
    // UTF-16 offsets of the folded lines in order.
    folds: Vec<usize>,
    // The chunk options being edited, and whether new ones become #| lines.
    options: Option<options::Draft>,
    form: Option<parameters::Form>,
    find: find::Find,
    quarto: bool,
    outline: String,
    history: Vec<Command>,
    cursor: usize,
    draft: String,
    objects: Vec<Binding>,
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
    plot_id: Option<usize>,
    sharing: bool,
    shared: bool,
    packages: Vec<Package>,
    package_load: PackageLoad,
    visited: Vec<(String, Option<String>)>,
    place: usize,
    table: Option<Table>,
    vertical: super::ScrollTrack,
    horizontal: super::ScrollTrack,
    painted_rows: Range<usize>,
    painted_cols: Range<usize>,
    sort: Option<(usize, bool)>,
    filters: Vec<Filter>,
    card_row: usize,
    loading: bool,
    stale: bool,
}

// These sizes match the table rules in workbench.css and table_window in session.R.
const ROW_HEIGHT: usize = 22;
const HEADER_HEIGHT: usize = 52;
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
    let _ = el(id).focus_with_options(&options);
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

// Selects a tab without loading its content, so it is safe while UI is borrowed.
fn select(name: &str) {
    let selected = el(&format!("tab-{name}"));
    let tabs = selected.parent_element().unwrap().children();
    for i in 0..tabs.length() {
        let tab: HtmlElement = tabs.item(i).unwrap().unchecked_into();
        let on = tab == selected;
        tab.set_attribute("aria-selected", if on { "true" } else { "false" })
            .unwrap();
        tab.set_tab_index(if on { 0 } else { -1 });
        el(&tab.get_attribute("aria-controls").unwrap()).set_hidden(!on);
    }
    desk_class("viewing", !el("viewer").hidden());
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
    select(name);
    match name {
        "terminal" => open_terminal(),
        "history" => UI.with_borrow(Ui::history),
        "packages" => UI.with_borrow_mut(Ui::load_packages),
        _ => {}
    }
}

fn show_and_focus(name: &str) {
    show(name);
    focus(&format!("tab-{name}"));
}

fn visible(origin: usize, offset: usize, length: usize, unit: usize) -> Range<usize> {
    origin + offset / unit..origin + (offset + length).div_ceil(unit)
}

fn ask_help(topic: &str) {
    show("help");
    if topic.is_empty() {
        focus("topic");
        return;
    }
    let (package, topic) = split_topic(topic);
    send(Action::Help { topic, package });
}

fn show_grid() {
    el("editor").set_hidden(true);
    el("source-header").set_hidden(true);
    el("data").set_hidden(false);
    desk_class("grid", true);
    focus("grid");
}

fn show_console() {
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
mod export;
mod file;
mod find;
mod fold;
mod options;
mod output;
mod parameters;
mod report;
mod viewer;
use viewer::{column_tools, mode, step, viewer_events};

enum Submission<'a> {
    Source(Range<usize>),
    Console(String),
    Command(&'a str),
    Cancel,
}

impl Ui {
    fn publish_place(&mut self) {
        let at = self.source.byte(assistance::head());
        let line = self.source.row(at) + 1;
        let part = self
            .source
            .part_at(at)
            .map(|(first, last)| (first + 1, last + 1));
        let next = Some((self.version, line, part));
        if self.caret_lines != next {
            self.caret_lines = next;
            let version = self.version;
            send(Action::Place {
                version,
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
        if let Some(version) = self
            .debug_scope
            .as_ref()
            .and_then(|scope| scope.source_version)
            && (self.dirty.is_some() || version != self.version)
        {
            el("frame-status").set_inner_text("Source changed");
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
            if let Some((action, session)) = self.build.take() {
                send(Action::Build {
                    action,
                    session: &session,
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
            el("state").set_inner_text("Resolve the Source conflict first.");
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
                    el("state").set_inner_text(
                        "Waiting for edits. Run the chunk again when synchronized.",
                    );
                    return;
                }
                let Some(body) = self
                    .source
                    .current_chunk(chosen.unwrap_or(start), chosen.unwrap_or(end))
                else {
                    el("state").set_inner_text("Place the cursor inside a complete R chunk");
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
                el("state").set_inner_text("Place the cursor inside one R chunk");
                return;
            };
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
            el("state").set_inner_text("R cannot take chunks now");
            return false;
        }
        if !el("conflict").hidden() {
            el("state").set_inner_text("Resolve the Source conflict first.");
            return false;
        }
        let bodies: Vec<_> = bodies.into_iter().collect();
        if bodies.is_empty() {
            el("state").set_inner_text("No R chunks to run here");
            return false;
        }
        if self.queue.is_none() {
            self.skipped = 0;
        }
        let running = self.history.last().filter(|c| c.status == "running");
        let queue = self.queue.get_or_insert_with(|| Queue {
            session: self.session.clone(),
            left: Default::default(),
            command: running.map(|command| command.id),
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
            el("state").set_inner_text(&self.skipped_text());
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
                el("state").set_inner_text(&self.skipped_text());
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
        if self.ready
            && self.submitted.is_none()
            && let Some(item) = self.objects.get(index)
        {
            let code = view_call(&item.name);
            self.submit(Submission::Command(&code));
        }
    }

    fn viewport(&mut self) -> (Range<usize>, Range<usize>) {
        let Some(table) = &self.table else {
            return (0..0, 0..0);
        };
        let grid = el("grid");
        if grid.hidden() {
            return (self.card_row..self.card_row + step(), table.loaded_cols());
        }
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
        let col = if el("grid").hidden() || table.cols <= WINDOW_COLS {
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
            facet: if el("distribution").hidden() {
                None
            } else {
                column_index()
            },
            row,
            col,
            sort: self.sort.map(|(column, _)| column),
            down: self.sort.is_some_and(|(_, down)| down),
            search: &field("data-filter").value(),
        });
    }

    fn reload_table_from_top(&mut self) {
        self.painted_rows = 0..0;
        disabled("reset-data", false);
        self.card_row = 0;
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

    fn receive_table(&mut self, table: Table, generation: Option<u32>, failed: bool) {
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
                || (!el("grid").hidden() && missed(cols, old.loaded_cols(), table.loaded_cols()));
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
            self.card_row = 0;
            el("grid").set_scroll_top(0);
            el("grid").set_scroll_left(0);
            self.request_table(0, 0);
            return;
        }
        el("grid").remove_attribute("aria-busy").unwrap();
        el("data-error").set_hidden(true);
        disabled("export-data", false);
        viewer::label("data-title", &table.title);
        if table.open {
            self.stale = false;
            self.sort = None;
            self.filters.clear();
            self.card_row = 0;
            self.vertical = Default::default();
            self.horizontal = Default::default();
            column_tools(false, false);
            mode(false);
            field("data-filter").set_value("");
            show_grid();
            el("grid").set_scroll_top(0);
            el("grid").set_scroll_left(0);
        }
        let changed = table.open
            || self.table.as_ref().is_none_or(|old| {
                old.col != table.col
                    || !old
                        .columns
                        .iter()
                        .map(|c| (&c.name, &c.shape))
                        .eq(table.columns.iter().map(|c| (&c.name, &c.shape)))
            });
        self.card_row = self.card_row.min(table.rows.saturating_sub(1));
        let mut size = format!(
            "{} row{} × {} column{}",
            table.total,
            if table.total == 1 { "" } else { "s" },
            table.cols,
            if table.cols == 1 { "" } else { "s" }
        );
        if table.rows != table.total {
            write!(size, " · {} matching", table.rows).unwrap();
        }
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
            && !el("grid").hidden()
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
        }
    }

    fn write_headers(&self, html: &mut String, table: &Table, cols: Range<usize>) {
        for index in cols {
            let column = &table.columns[index - table.col];
            let (order, arrow) = match self.sort {
                Some((current, down)) if current == index => {
                    if down {
                        ("descending", "↓")
                    } else {
                        ("ascending", "↑")
                    }
                }
                _ => ("none", "<svg><use href='#i-sort'/></svg>"),
            };
            let name = escape(&column.name);
            let filter = self.filters.iter().find(|f| f.col == index);
            let criterion = filter.map_or_else(|| "Filter".to_owned(), Filter::criterion);
            write!(
                html,
                "<th scope='col' aria-sort='{order}'><button data-index='{index}' aria-label='Sort by {name}' title='Sort by {name}'>\
                 <span>{name}<small>{}</small></span>{arrow}</button>\
                 <button data-filter-col='{index}' aria-label='Filter {name}' title='{name} · {criterion}' aria-pressed='{}'>\
                 <svg><use href='#i-filter'/></svg><span>{criterion}</span></button></th>",
                escape(&column.kind),
                filter.is_some()
            )
            .unwrap();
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
        self.pager();
        if el("grid").hidden() {
            self.cards();
            return;
        }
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
            return;
        }
        let row_label = if table.automatic { "#" } else { "Row name" };
        let mut html = String::new();
        if table.cols <= WINDOW_COLS {
            write!(html, "<colgroup><col width='{}'>", table.name_width()).unwrap();
            for index in cols.clone() {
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
        let code = if self.source.attached.contains(name) {
            format!("detach(\"package:{name}\", unload = TRUE)")
        } else {
            format!("library({name})")
        };
        self.submit(Submission::Command(&code));
    }

    fn library(&self) {
        let query = field("package-filter").value().to_lowercase();
        let mut rows = String::new();
        let mut count = 0;
        for (i, package) in self.packages.iter().enumerate() {
            let title = package.title.as_deref().unwrap_or_default();
            if !package.name.to_lowercase().contains(&query)
                && !title.to_lowercase().contains(&query)
            {
                continue;
            }
            count += 1;
            let fixed = if package.name == "base" {
                " disabled"
            } else {
                ""
            };
            let (name, title) = (escape(&package.name), escape(title));
            write!(
                rows,
                "<div class='package'>\
                 <button role='checkbox' aria-label='Attach {name}' data-package='{i}'{fixed}></button>\
                 <button data-index='{i}'>{name}</button><small>{title}</small><small>{}</small></div>",
                escape(&package.version)
            )
            .unwrap();
        }
        if rows.is_empty() && !self.packages.is_empty() {
            rows = empty("search", "No matches", "Try another name.");
        }
        el("package-count").set_inner_text(&if self.packages.is_empty() {
            String::new()
        } else {
            count.to_string()
        });
        el("library").set_inner_html(&rows);
        self.check_attached();
    }

    // Updates the boxes in place so a toggled package keeps keyboard focus.
    fn check_attached(&self) {
        let boxes = el("library").query_selector_all("[data-package]").unwrap();
        for i in 0..boxes.length() {
            let item: HtmlElement = boxes.item(i).unwrap().unchecked_into();
            let index: usize = item.get_attribute("data-package").unwrap().parse().unwrap();
            let on = self.source.attached.contains(&self.packages[index].name);
            item.set_attribute("aria-checked", if on { "true" } else { "false" })
                .unwrap();
        }
    }

    fn visit(
        &mut self,
        topic: String,
        package: Option<String>,
        html: Option<&str>,
        error: Option<&str>,
    ) {
        let label = match &package {
            Some(package) if topic.is_empty() => package.clone(),
            Some(package) => format!("{package}::{topic}"),
            None => topic.clone(),
        };
        field("topic").set_value(&label);
        let article = el("article");
        if let Some(html) = html {
            help::render(&article, package.as_deref().unwrap_or_default(), html);
        } else {
            let (title, hint) = match error {
                Some(error) => ("Help is unavailable", escape(error)),
                None => (
                    "Nothing found",
                    format!("No installed package documents {}.", escape(&topic)),
                ),
            };
            article.set_inner_html(&empty("help", title, &hint));
        }
        let page = (topic, package);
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
    }

    fn revisit(&mut self, place: usize) {
        if let Some((topic, package)) = self.visited.get(place)
            && self.ready
        {
            send(Action::Help {
                topic,
                package: package.as_deref(),
            });
            self.place = place;
        }
    }

    fn history(&self) {
        let mut rows = String::new();
        for (i, command) in self.history.iter().enumerate().rev() {
            let agent = command.origin == "agent";
            // Only a single line is visible. Keep full commands for recall outside the DOM.
            let preview = match command.text.char_indices().nth(160) {
                Some((end, _)) => escape(&command.text[..end]) + "…",
                None => escape(&command.text),
            };
            write!(
                rows,
                "<button data-index='{i}' title='Copy to Console'><span><b>{}{}</b> {} UTC \
                 <span id='outcome-{}'>{}</span></span><code>{}</code></button>",
                if agent { "Agent" } else { "You" },
                if command.from_source {
                    " · Source"
                } else {
                    ""
                },
                escape(command.started.get(11..19).unwrap_or_default()),
                command.id,
                escape(&command.outcome()),
                preview
            )
            .unwrap();
        }
        if rows.is_empty() {
            rows = empty(
                "clock",
                "No commands yet",
                "Commands from this session appear here.",
            );
        }
        el("commands").set_inner_html(&rows);
    }

    fn show_scope(&mut self, scope: Option<DebugScope>) {
        if scope.is_none() && self.debug_scope.is_none() {
            return;
        }
        let picker = select_box("debug-frame");
        let status = el("frame-status");
        let mut options = String::new();
        el("global-label").set_hidden(scope.is_some());
        el("count").set_hidden(scope.is_some());
        status.set_hidden(scope.is_none());
        if let Some(scope) = &scope {
            for (index, frame) in scope.frames.iter().enumerate() {
                let id = index + 1;
                let name = escape(&frame.name);
                let line = frame
                    .line
                    .map(|line| match scope.source_version {
                        Some(version) => format!(" · call line {line} (v{version})"),
                        None => format!(" · call line {line}"),
                    })
                    .unwrap_or_default();
                write!(options, "<option value='{id}'>#{id}  {name}{line}</option>").unwrap();
            }
            status.set_inner_text(if scope.frames.is_empty() {
                "Frame unavailable"
            } else if scope
                .source_version
                .is_some_and(|v| v != self.version || self.pending)
            {
                "Source changed"
            } else if scope.frame > 1 {
                "Caller"
            } else {
                "Call stack"
            });
        }
        picker.set_hidden(options.is_empty());
        picker.set_inner_html(&options);
        picker.set_disabled(false);
        if let Some(scope) = &scope {
            picker.set_value(&scope.frame.to_string());
        }
        self.debug_scope = scope;
        self.environment();
    }

    fn environment(&self) {
        let bindings = self
            .debug_scope
            .as_ref()
            .map_or(&self.objects, |scope| &scope.objects);
        let query = field("filter").value().to_lowercase();
        let mut groups = [String::new(), String::new(), String::new(), String::new()];
        let mut counts = [0; 4];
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
            let (index, kind) = match item.kind.as_str() {
                "data.frame" => (
                    0,
                    format!(
                        "{} obs. of {} variables",
                        item.rows.unwrap_or_default(),
                        item.cols.unwrap_or_default()
                    ),
                ),
                "lm" | "glm" | "summary.lm" => (1, escape(&item.kind)),
                "closure" => (2, "function".to_owned()),
                _ => (3, escape(&r_type(&item.kind, item.length))),
            };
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
            let expandable =
                self.debug_scope.is_none() && (table || index == 1 || item.kind == "list");
            let open = self
                .expanded
                .as_ref()
                .filter(|(name, _)| expandable && name == &item.name);
            let row = &mut groups[index];
            // A value follows its type directly, like RStudio. Other descriptions get a separator.
            let class = if item.sample.is_some() {
                " class='values'"
            } else {
                ""
            };
            let line =
                format!("<code>{name}</code><small>{kind}</small><span{class}>{preview}</span>");
            if expandable {
                let arrow = "<svg aria-hidden='true'><use href='#i-arrow'/></svg>";
                let toggle = format!(
                    "id='binding-{i}' data-detail='{i}' data-name='{name}' aria-expanded='{}' aria-label='Inspect {name}'",
                    open.is_some()
                );
                if table {
                    write!(row, "<div class='binding'><button class='disclose' title='Inspect {name}' {toggle}>{arrow}</button>\
                        <button class='row' data-index='{i}' title='View {name} · {kind}  {preview}'>\
                        {line}<svg aria-hidden='true'><use href='#i-table'/></svg></button></div>").unwrap();
                } else {
                    write!(
                        row,
                        "<button class='binding' {toggle} title='{name} · {kind}  {preview}'>\
                        {arrow}<span class='row'>{line}</span></button>"
                    )
                    .unwrap();
                }
            } else {
                write!(row, "<div class='binding'><span></span><span class='row' title='{name}  {preview}'>{line}</span></div>").unwrap();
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
        for ((name, rows), count) in ["Data", "Models", "Functions", "Values"]
            .iter()
            .zip(groups)
            .zip(counts)
        {
            if !rows.is_empty() {
                write!(html, "<h3>{name} <span>{count}</span></h3>{rows}").unwrap()
            }
        }
        if html.is_empty() {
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
        let objects = el("objects");
        let doc = objects.owner_document().unwrap();
        let focus = doc
            .active_element()
            .and_then(|e| e.get_attribute("data-name"));
        objects.set_inner_html(&html);
        self.clear_prompt();
        if let Some(name) = focus
            && let Some(i) = self.objects.iter().position(|o| o.name == name)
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
        let blocked = !self.ready || self.debug_scope.is_some();
        // A cleared Environment disables the button, so keyboard focus moves to the list.
        let button = el("clear-env");
        let had_focus =
            button.owner_document().unwrap().active_element().as_deref() == Some(&*button);
        disabled(
            "clear-env",
            blocked || self.partial || self.objects.is_empty(),
        );
        if had_focus && self.objects.is_empty() {
            focus("objects");
        }
        disabled("clear-remove", blocked || count == 0);
        el("clear-env").set_title(if self.debug_scope.is_some() {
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
const MENUS: [(&str, &str); 5] = [
    ("wd-menu", "wd"),
    ("r-menu", "r-version"),
    ("render-menu", "render-more"),
    ("chunk-menu", "chunk-more"),
    ("section-menu", "caret-section"),
];

fn close_menu(menu: &str, restore: bool) {
    let (_, anchor) = MENUS.iter().find(|(id, _)| *id == menu).unwrap();
    el(menu).set_hidden(true);
    el(anchor).set_attribute("aria-expanded", "false").unwrap();
    if restore {
        focus(anchor);
    }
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
    UI.with_borrow_mut(|ui| match message {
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
            keys,
            sharing,
            native_pipe,
        } => {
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
            if std::mem::replace(&mut ui.quarto, preview.quarto()) != ui.quarto {
                ui.draw_source();
            }
            preview.show(ui.pending, ui.source.kind)
        },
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
        } => {
            if phase == "switching" {
                el("frame-status").set_inner_text("Loading…");
                el("state").set_inner_text("Loading frame…");
                disabled("debug-frame", true);
                disabled("answer", true);
                disabled("send-answer", true);
                disabled("interrupt", true);
                el("debug-actions").set_hidden(true);
                ui.execution = None;
                return;
            }
            let focused = el("console")
                .owner_document()
                .unwrap()
                .active_element()
                .map(|e| e.id());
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
                && debugging && focused.as_deref() == Some("") && !el("environment").hidden()
            {
                focus("debug-frame");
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
            el("question").set_text_content(None);
            if let Some(request) = request {
                let question = if request.question.trim().is_empty() {
                    "R input"
                } else {
                    &request.question
                };
                el("question").set_text_content(Some(question));
                el("warning").set_inner_text(if caller {
                    "Inspecting a caller. Select frame #1 in Environment to evaluate or step."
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
                // Another session can run another R, so its list is found again.
                ui.installs.clear();
            }
            ui.session = session;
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
                if !off && focused.as_deref() == Some("") && !el("console").hidden() {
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
                ui.objects.clear();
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
                ui.visited.clear();
                ui.place = 0;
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
                ui.drop_queue();
                ui.chunks_offline();
            }
            ui.next_chunk();
            ui.draw_next_plot();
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
        Message::History { mut commands } => {
            // After Clear Console the host can restore more than one local window.
            commands.drain(..commands.len().saturating_sub(HISTORY_LIMIT));
            ui.history = commands;
            ui.cursor = ui.history.len();
            if !el("history").hidden() {
                ui.history();
            }
        }
        Message::Finished {
            id,
            status,
            duration_ms,
            cpu_ms,
            plot_pages,
        } => {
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
                    el(&format!("outcome-{id}")).set_inner_text(&command.outcome());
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
            // The host discards any outstanding window when execution starts.
            ui.loading = false;
            ui.stale = true;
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
            ui.cursor = history_cursor(ui.cursor, ui.history.len(), submitted_prompt);
            if ui.history.len() == HISTORY_LIMIT {
                ui.history.remove(0);
            }
            ui.history.push(command);
            if !el("history").hidden() {
                ui.history();
            }
        }
        Message::Packages {
            session,
            packages,
            error,
        } => {
            if session != ui.session || ui.package_load != PackageLoad::Reading {
                return;
            }
            ui.package_load = PackageLoad::Idle;
            let status = el("package-status");
            if let Some(mut packages) = packages {
                packages.sort_by_cached_key(|package| package.name.to_lowercase());
                ui.packages = packages;
                status.set_hidden(!ui.packages.is_empty());
                status.set_inner_text("No installed packages found.");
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
                ui.card_row = 0;
                ui.vertical = Default::default();
                ui.horizontal = Default::default();
                column_tools(table.facet.is_some(), table.facet.is_some());
                field("data-filter").set_value(search);
                ui.sort = sort.map(|col| (col, down.unwrap_or_default()));
                ui.stale = false;
                el("grid").set_scroll_top(0);
                el("grid").set_scroll_left(0);
            }
            ui.receive_table(table, generation, failed);
            if search.is_some() {
                ui.filter_fields();
            }
        }
        Message::Table { error, .. } => {
            ui.table_error(error.as_deref().unwrap_or("No table result."));
        }
        Message::Help {
            topic,
            package,
            html,
            error,
        } => {
            select("help");
            ui.visit(topic, package, html.as_deref(), error.as_deref());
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
            if ui.source.kind != crate::source::Kind::Markdown || el("viewer").hidden() {
                show("plots");
            }
        }
        Message::PlotStatus { text } => el("plot-status").set_inner_text(&text),
        Message::ExportFolder { label } => {
            field("export-folder").set_value(&label);
            el("export-folder").set_title(&label);
        }
        Message::File(shown) => file::show(shown),
        Message::Exported { error, cancelled } => export::saved(error, cancelled),
        Message::Copied { error } => export::copied(error),
        Message::Detail {
            name,
            detail,
            error,
        } => {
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
        } => {
            if ui.snapshot != snapshot {
                ui.reset_reference(snapshot);
            }
            if let Some(names) = attached {
                ui.source.attached = names;
                ui.check_attached();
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
            el("count").set_inner_text(&if count > ui.objects.len() {
                format!("{} / {count}", ui.objects.len())
            } else {
                count.to_string()
            });
            if listed || partial != ui.partial {
                ui.partial = partial;
                ui.live_functions();
                ui.environment();
            }
        }
    });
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
    let (start, end) = assistance::selection();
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
            pipe_operator(prefix, ui.native_pipe)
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
    if let Operation::Button(_, button) = operation
        && el(button).has_attribute("disabled")
    {
        return;
    }
    if matches!(
        operation,
        Operation::Tab(_)
            | Operation::FocusSource
            | Operation::Explorer
            | Operation::SwitchEditor
            | Operation::HelpSearch
            | Operation::RefreshPackages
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
        Operation::Travel { back } => assistance::travel(back),
        Operation::Section { down } => report::section(down),
        Operation::Outline => report::toggle_outline(),
        Operation::Fold { close, all } => UI.with_borrow_mut(|ui| ui.fold(close, all)),
        Operation::InsertAssignment => insert_operator(id, false),
        Operation::InsertPipe => insert_operator(id, true),
        Operation::CommentLines => toggle_comment_lines(),
        Operation::BlockExternalTerminal => {}
        Operation::Help => {
            let editor = area(id);
            let position = editor.selection_start().unwrap().unwrap();
            ask_help(topic_at(&editor.value(), position));
        }
        Operation::ClearConsole => clear_console(),
        Operation::Tab("terminal") => show("terminal"),
        Operation::SwitchEditor if id == "script" => show_console(),
        Operation::FocusSource | Operation::SwitchEditor => focus(if el("data").hidden() {
            "script"
        } else {
            "grid"
        }),
        Operation::Tab("console") => show_console(),
        Operation::Explorer => send(Action::Explorer),
        Operation::FindInFiles => {
            let editor = matches!(id, "script" | "input").then(|| area(id));
            let selected = editor.map(|editor| {
                let at = |at: Result<Option<u32>, _>| at.ok().flatten().unwrap_or_default();
                let text = editor.value();
                let (start, end) = (at(editor.selection_start()), at(editor.selection_end()));
                text[byte_at_utf16(&text, start)..byte_at_utf16(&text, end)].to_owned()
            });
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
        Operation::RefreshPackages => show("packages"),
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
    let command = UI.with_borrow(|ui| {
        if !profile || event.get_modifier_state("AltGraph") {
            return None;
        }
        ui.shortcuts.as_ref()?.lookup(surface, &key, modifiers)
    });
    if let Some(command) = command {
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
        (_, "Escape") if menu.is_some() => close_menu(menu.unwrap_or_default(), true),
        (_, "Escape") if !el("restart-confirm").hidden() => close_restart(true),
        ("filter", "Escape") => {
            field("filter").set_value("");
            UI.with_borrow(Ui::environment);
            focus("filter");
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
        ("script", "K" | "k")
            if profile
                && modifiers == (SHIFT | if mac_client() { META } else { CTRL })
                && UI.with_borrow(|ui| ui.source.literate()) =>
        {
            report::refresh()
        }
        ("script", "s") if ctrl => UI.with_borrow_mut(|ui| {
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
        ("input", "Enter") if !event.shift_key() => {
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
    let win = web_sys::window().unwrap();
    let desk = el("desk");
    for (id, prop, initial) in [
        ("split-x", "--width", 40),
        ("split-y", "--left", 60),
        ("split-z", "--right", 49),
    ] {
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
    let tabs = document.query_selector_all("[role=tab]").unwrap();
    for i in 0..tabs.length() {
        let tab = tabs.item(i).unwrap().unchecked_into::<HtmlElement>();
        let pane = tab.get_attribute("aria-controls").unwrap();
        click(&tab.id(), move || show(&pane));
    }
    click("start", || {
        send(Action::Start);
        focus("script")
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
                command: ui.history.last().map(|c| c.id),
                count,
                hidden,
            });
        });
        close_clear(true);
    });
    listen(&el("objects"), "click", |e: MouseEvent| {
        if let Some(index) = row_index(&e, "data-index") {
            UI.with_borrow_mut(|ui| ui.view(index));
        } else if let Some(index) = row_index(&e, "data-detail") {
            UI.with_borrow(|ui| {
                if ui.ready
                    && let (Some(item), Some(command)) = (ui.objects.get(index), ui.history.last())
                {
                    send(Action::Detail {
                        session: &ui.session,
                        command: command.id,
                        name: &item.name,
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
                column_tools(true, true);
                select_box("column").set_value(&index.to_string());
                ui.filter_fields();
                ui.stale = true;
                ui.load_table();
                focus(if field("contains").hidden() {
                    "minimum"
                } else {
                    "contains"
                });
            });
        }
    });
    listen(&el("grid"), "scroll", |_: web_sys::Event| grid_resized());
    listen(&el("data-filter"), "input", |_: web_sys::Event| {
        UI.with_borrow_mut(Ui::reload_table_from_top)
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
            ui.filter_fields();
            ui.reload_table_from_top();
        });
        focus("data-filter");
    });
    viewer_events();
    listen(&el("commands"), "click", |e: MouseEvent| {
        if let Some(index) = row_index(&e, "data-index") {
            UI.with_borrow_mut(|ui| {
                if let Some(command) = ui.history.get(index) {
                    if ui.cursor == ui.history.len() {
                        ui.draft = area("input").value();
                    }
                    ui.cursor = index;
                    set_input(&command.text);
                }
            });
            show_console();
        }
    });
    click("back", || {
        UI.with_borrow_mut(|ui| ui.revisit(ui.place.saturating_sub(1)))
    });
    click("forward", || {
        UI.with_borrow_mut(|ui| ui.revisit(ui.place + 1))
    });
    listen(&el("article"), "click", |e: MouseEvent| {
        let target = e.target().unwrap().unchecked_into::<HtmlElement>();
        if let Some(link) = target.closest("[data-topic]").unwrap() {
            e.prevent_default();
            send(Action::Help {
                topic: &link.get_attribute("data-topic").unwrap(),
                package: link.get_attribute("data-package").as_deref(),
            });
        }
    });
    click("retry-packages", || UI.with_borrow_mut(Ui::load_packages));
    listen(&el("library"), "click", |e: MouseEvent| {
        if let Some(index) = row_index(&e, "data-package") {
            UI.with_borrow_mut(|ui| ui.toggle_package(index));
        } else if let Some(index) = row_index(&e, "data-index") {
            UI.with_borrow(|ui| {
                send(Action::Help {
                    topic: "",
                    package: ui.packages.get(index).map(|package| package.name.as_str()),
                })
            });
        }
    });
    listen(&el("package-filter"), "input", |_: web_sys::Event| {
        UI.with_borrow(Ui::library)
    });
    listen(&el("debug-frame"), "change", |_: web_sys::Event| {
        UI.with_borrow_mut(|ui| {
            let picker = select_box("debug-frame");
            if let (Some(execution), Some(prompt), Ok(frame)) =
                (ui.execution, ui.prompt, picker.value().parse())
            {
                ui.restore_frame = true;
                picker.set_disabled(true);
                el("frame-status").set_inner_text("Loading…");
                send(Action::Respond {
                    session: &ui.session,
                    execution,
                    prompt: Some(prompt),
                    frame: Some(frame),
                    answer: None,
                    interrupt: false,
                });
            }
        });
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
    export::mount();
    listen(&el("input"), "input", |_: web_sys::Event| {
        let session = el("session");
        session.set_scroll_top(session.scroll_height());
    });
    // Chromium spins a focused number field on wheel; values are typed, never scrolled (design.md).
    let fields = document.query_selector_all("input[type=number]").unwrap();
    for i in 0..fields.length() {
        let field: HtmlElement = fields.get(i).unwrap().unchecked_into();
        let document = document.clone();
        listen(&field.clone(), "wheel", move |e: web_sys::Event| {
            if document.active_element().as_ref() == Some(&*field) {
                e.prevent_default();
            }
        });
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
            if outside("restart-confirm", "restart") {
                close_restart(false);
            }
        });
    }
    splitters();
}
