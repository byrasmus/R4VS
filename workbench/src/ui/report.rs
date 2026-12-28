use super::*;
use crate::source::Kind;

#[derive(Deserialize)]
struct Written {
    name: String,
    version: u32,
}

#[derive(Deserialize)]
pub(super) struct Preview {
    #[serde(rename = "documentKind")]
    document_kind: Option<Kind>,
    #[serde(default)]
    active: Option<bool>,
    #[serde(rename = "version")]
    document: Option<u32>,
    #[serde(default)]
    quarto: bool,
    #[serde(rename = "artifactVersion")]
    version: Option<u32>,
    #[serde(default)]
    auto: bool,
    #[serde(default)]
    reuse: bool,
    #[serde(default)]
    running: bool,
    #[serde(default)]
    saved: bool,
    #[serde(default)]
    data: bool,
    #[serde(default)]
    asking: bool,
    #[serde(default)]
    stale: bool,
    // The file being written, then the latest one written.
    format: Option<String>,
    file: Option<Written>,
    kind: Option<String>,
    html: Option<String>,
    error: Option<String>,
}

// Template contents are inert, including network resources. Only move plain
// document structure, MathML and embedded raster figures into the live view.
fn draw(html: &str) {
    let paper = el("paper");
    let template: web_sys::HtmlTemplateElement = paper
        .owner_document()
        .unwrap()
        .create_element("template")
        .unwrap()
        .unchecked_into();
    template.set_inner_html(html);
    let fragment = template.content();
    let nodes = fragment.query_selector_all("*").unwrap();
    for i in 0..nodes.length() {
        let node: web_sys::Element = nodes.item(i).unwrap().unchecked_into();
        let name = node.local_name();
        let tag = name.as_str();
        if !help::ELEMENTS.contains(&tag)
            && !matches!(
                tag,
                "header"
                    | "h1"
                    | "h6"
                    | "section"
                    | "footer"
                    | "figure"
                    | "figcaption"
                    | "caption"
                    | "tfoot"
                    | "img"
                    | "del"
                    | "mark"
                    | "math"
                    | "semantics"
                    | "mrow"
                    | "mi"
                    | "mn"
                    | "mo"
                    | "mfrac"
                    | "msub"
                    | "msup"
                    | "msubsup"
                    | "mroot"
                    | "msqrt"
                    | "mtext"
                    | "mtable"
                    | "mtd"
                    | "mtr"
                    | "munder"
                    | "mover"
                    | "munderover"
                    | "mspace"
                    | "mstyle"
                    | "mpadded"
                    | "mphantom"
                    | "mmultiscripts"
                    | "mprescripts"
                    | "none"
            )
        {
            node.remove();
            continue;
        }
        let mut raster = false;
        for attr in node.get_attribute_names() {
            let key = attr.as_string().unwrap();
            match (tag, key.as_str()) {
                ("img", "alt") => continue,
                ("img", "src")
                    if node.get_attribute("src").is_some_and(|s| {
                        s.starts_with("data:image/png;base64,")
                            || s.starts_with("data:image/jpeg;base64,")
                    }) =>
                {
                    raster = true;
                    continue;
                }
                ("math", "display")
                    if node.get_attribute("display").as_deref() == Some("block") =>
                {
                    continue;
                }
                _ => node.remove_attribute(&key).unwrap(),
            }
        }
        if tag == "img" && !raster {
            node.set_attribute(
                "alt",
                &format!(
                    "[Image omitted · {}]",
                    node.get_attribute("alt").unwrap_or_default()
                ),
            )
            .unwrap();
        }
    }
    let scroll = el("paper-scroll");
    let top = scroll.scroll_top();
    paper.set_text_content(None);
    paper.append_child(&fragment).unwrap();
    paper.set_hidden(false);
    scroll.set_scroll_top(top);
}

impl Preview {
    // A new chunk option becomes a #| line in Quarto, as RStudio writes it.
    pub(super) fn quarto(&self) -> bool {
        self.quarto
    }

    pub(super) fn is_active(&self) -> bool {
        self.active != Some(false)
    }

    pub(super) fn is_markdown(&self, kind: Kind) -> bool {
        self.is_active() && self.document_kind.unwrap_or(kind) == Kind::Markdown
    }

    pub(super) fn show(self, pending: bool, kind: Kind) {
        if self.active == Some(false) {
            if view_mode() == ViewMode::Pane("viewer") {
                desk_class("literate", false);
                desk_class("viewing", false);
                el("viewer-empty").set_hidden(false);
                el("report-view").set_hidden(true);
                el("preview-error").set_hidden(true);
                el("preview-error").set_text_content(None);
                el("preview-jump").set_hidden(true);
                el("preview-open").set_hidden(true);
                el("preview-cancel").set_hidden(true);
                el("paper").set_text_content(None);
                el("paper").set_hidden(true);
            }
            return;
        }
        let kind = self.document_kind.unwrap_or(kind);
        let page = kind == Kind::Markdown;
        if view_mode() == ViewMode::Pane("viewer") {
            desk_class("literate", page);
            if page {
                el("viewer-empty").set_hidden(true);
                el("report-view").set_hidden(false);
                el("page-zoom").set_hidden(false);
                el("paper-scroll").set_hidden(false);
                if self.html.is_none() && self.kind.is_none() {
                    el("paper").set_text_content(None);
                    el("paper").set_hidden(true);
                }
            } else {
                el("page-zoom").set_hidden(true);
                el("paper-scroll").set_hidden(true);
                el("paper").set_text_content(None);
                el("paper").set_hidden(true);
                if !self.running && self.error.is_none() && self.file.is_none() {
                    el("viewer-empty").set_hidden(false);
                    el("report-view").set_hidden(true);
                }
            }
        }
        let label = if !page {
            "Compile PDF"
        } else if self.quarto {
            "Render"
        } else {
            "Knit"
        };
        el("render-label").set_inner_text(label);
        el("auto-label").set_inner_text(&format!("{label} on save"));
        disabled("source-save", self.saved);
        field("preview-auto").set_checked(self.auto);
        let busy = pending || self.running || !self.saved;
        for (id, current) in [
            ("preview-draft", !self.reuse),
            ("preview-reuse", self.reuse),
        ] {
            el(id)
                .set_attribute("aria-checked", if current { "true" } else { "false" })
                .unwrap();
            disabled(id, busy);
        }
        disabled("preview-data", busy);
        // A file saves the document first, like the button.
        for id in [
            "preview-html",
            "preview-pdf",
            "preview-word",
            "preview-parameters",
        ] {
            disabled(id, self.running && self.data);
        }
        el("format-title").set_inner_text(&format!("{label} to a file"));
        el("parameters-label").set_inner_text(&format!("{label} with Parameters…"));
        let open = el("preview-open");
        open.set_hidden(self.file.is_none() || self.running);
        if let Some(file) = &self.file {
            let old = self.document.is_some_and(|version| version != file.version);
            let title = if old {
                "Open the file from an earlier version"
            } else {
                "Open the file"
            };
            open.set_attribute("title", title).unwrap();
            open.last_element_child()
                .unwrap()
                .set_text_content(Some(&file.name));
        }
        el("preview-cancel").set_hidden(!self.running);
        disabled("preview-refresh", self.data);
        if !page && (self.running || self.error.is_some() || self.file.is_some()) {
            el("viewer-empty").set_hidden(true);
            el("report-view").set_hidden(false);
        }
        if let Some(html) = self.html {
            draw(&html);
        }
        let status = el("preview-state");
        let stale = format!("{label} to update");
        let text = if self.running {
            if let Some(format) = self.format.as_deref() {
                match format {
                    "html" => "Writing HTML…",
                    "pdf" => "Writing PDF…",
                    _ => "Writing Word…",
                }
            } else if self.data {
                "Running in clean R…"
            } else if self.asking {
                "Reading parameters…"
            } else {
                "Rendering…"
            }
        } else if self.error.is_some() {
            if page {
                "Preview stopped"
            } else {
                "Compile failed"
            }
        } else if !self.saved {
            "Unsaved changes"
        } else if self.stale {
            stale.as_str()
        } else if !page {
            "PDF written"
        } else {
            match self.kind.as_deref() {
                Some("data") => "Updated · clean R",
                Some("cached") => "Cached results · external data not checked",
                Some("changed") => "No matching cache · code skipped",
                _ => "Draft · code skipped",
            }
        };
        status.set_inner_text(&if self.stale && self.kind.is_some() {
            format!(
                "{text} · showing earlier preview v{}",
                self.version.unwrap_or_default()
            )
        } else {
            text.to_owned()
        });
        status.set_class_name(if self.stale { "stale" } else { "" });
        el("preview-error").set_hidden(self.error.is_none());
        el("preview-error").set_text_content(self.error.as_deref());
        el("preview-jump").set_hidden(error_line().is_none());
    }
}

pub(super) fn open(kind: Kind) {
    el("desk").class_list().add_1("literate").unwrap();
    // Each chunk carries its own Run button and Render handles the document.
    el("execute").set_hidden(true);
    area("script")
        .set_attribute("aria-label", "Report source")
        .unwrap();
    el("section-tools").set_hidden(false);
    el("chunk-tools").set_hidden(kind == Kind::Latex);
    // Sweave and LaTeX have neither a preview nor chunks in other languages.
    el("report-controls").set_hidden(false);
    if kind == Kind::Markdown {
        el("viewer-empty").set_hidden(true);
        el("report-view").set_hidden(false);
        select("viewer");
    } else {
        for id in [
            "chunk-more",
            "render-more",
            "auto-choice",
            "page-zoom",
            "paper-scroll",
        ] {
            el(id).set_hidden(true);
        }
        el("render-icon").set_attribute("href", "#i-pdf").unwrap();
        el("preview-refresh")
            .set_attribute(
                "title",
                if kind == Kind::Sweave {
                    "Save, run all code, replace the .tex and .pdf files and open the PDF (Ctrl+Shift+K)"
                } else {
                    "Save, replace the PDF and open it (Ctrl+Shift+K)"
                },
            )
            .unwrap();
    }
}

pub(super) fn refresh() {
    if !el("preview-refresh").has_attribute("disabled") {
        let page = UI.with_borrow(|ui| ui.source.kind == Kind::Markdown);
        request(if page { "refresh" } else { "pdf" });
    }
}

// Follows the edits still on their way to the host, which then saves.
fn request(action: &'static str) {
    select("viewer");
    UI.with_borrow_mut(|ui| {
        if ui.pending {
            el("preview-state").set_inner_text("Waiting for edits…");
        }
        ui.save = Some(Action::Preview { action });
        ui.sync_edit();
    });
}

// The caret as a byte in the draft.
fn caret(ui: &Ui) -> (usize, usize) {
    let (start, end) = assistance::selection();
    (ui.source.byte(start), ui.source.byte(end))
}

// A chunk without an end cannot run, and running only those after it would hide that.
fn refuses(ui: &Ui, bytes: Range<usize>) -> bool {
    let refused = ui.source.unclosed(bytes);
    if refused {
        set_source_status("Close the unfinished chunk before running the chunks");
    }
    refused
}

fn run_range(ui: &mut Ui, bytes: Range<usize>) {
    if !refuses(ui, bytes.clone()) {
        let bodies: Vec<_> = ui.source.evaluated(bytes).collect();
        ui.run_chunks(bodies);
    }
}

pub(super) fn run_above(chunk: Option<u32>) {
    show("console");
    UI.with_borrow_mut(|ui| {
        let at = chunk.map_or_else(|| caret(ui).0, |start| ui.source.byte(start));
        // The chunk holding the caret is not above it.
        let end = ui.source.code(at, at).map_or(at, |body| body.start);
        run_range(ui, 0..end);
    });
}

pub(super) fn run_below() {
    show("console");
    UI.with_borrow_mut(|ui| {
        let at = caret(ui).0;
        // The chunk holding the caret is not below it either, also from its first line.
        let from = ui.source.block(at).map_or(at, |block| block.end);
        run_range(ui, from..ui.source.text.len());
    });
}

pub(super) fn run_all() {
    show("console");
    UI.with_borrow_mut(|ui| {
        run_range(ui, 0..ui.source.text.len());
    });
}

pub(super) fn run_next() {
    show("console");
    let row = UI.with_borrow_mut(|ui| {
        let at = caret(ui).0;
        let from = ui.source.text[at..]
            .chars()
            .next()
            .map_or(at, |c| at + c.len_utf8());
        let next = ui.source.evaluated(from..ui.source.text.len()).next();
        let end = next.map_or(ui.source.text.len(), |start| ui.source.byte(start as u32));
        if refuses(ui, from..end) {
            return None;
        }
        let Some(start) = next else {
            set_source_status("No R chunks below");
            return None;
        };
        ui.run_chunks([start])
            .then(|| ui.source.row(ui.source.byte(start as u32)))
    });
    if let Some(row) = row {
        assistance::jump(row, 0);
    }
}

pub(super) fn insert_chunk(language: &str) {
    let editor = area("script");
    focus("script");
    let (start, _) = assistance::selection();
    let Some((text, caret)) = UI.with_borrow(|ui| {
        let (from, to) = caret(ui);
        ui.source.new_chunk(from, to, language)
    }) else {
        let latex = UI.with_borrow(|ui| ui.source.kind == Kind::Latex);
        set_source_status(if latex {
            "A LaTeX file has no R chunks"
        } else {
            "Place the cursor in text or in an R chunk"
        });
        return;
    };
    if type_text(&editor, &text, "insert a chunk") {
        let at = start + text[..caret].encode_utf16().count() as u32;
        editor.set_selection_range(at, at).unwrap();
    }
}

pub(super) fn section(down: bool) {
    let row = UI.with_borrow(|ui| {
        let row = ui.source.row(caret(ui).0);
        ui.source.section(row, down)
    });
    if let Some(row) = row {
        assistance::jump(row, 0);
    }
}

pub(super) fn toggle_outline() {
    let show = el("outline").hidden();
    el("outline").set_hidden(!show);
    el("editor")
        .class_list()
        .toggle_with_force("outlined", show)
        .unwrap();
    el("outline-toggle")
        .set_attribute("aria-pressed", if show { "true" } else { "false" })
        .unwrap();
    UI.with_borrow_mut(Ui::draw_outline);
}

fn open_sections() {
    let list = el("section-menu");
    if list.hidden() {
        let html = UI.with_borrow(|ui| {
            let at = ui.source.byte(assistance::selection().0);
            let here = ui.source.section_at(at).map(|(row, _)| row);
            let mut html = String::new();
            for (row, level, title) in ui.source.sections() {
                let current = if Some(row) == here { " aria-current='location'" } else { "" };
                let title = escape(&title);
                write!(html, "<button role='menuitem' class='level-{level}' data-row='{row}'{current}>{title}</button>").unwrap();
            }
            html
        });
        list.set_inner_html(&html);
    }
    source_menu("section-menu", "caret-section");
    if let Ok(Some(item)) = list.query_selector("[aria-current]") {
        let _ = item.unchecked_into::<HtmlElement>().focus();
    }
}

impl Ui {
    // The line, column and section or chunk of the caret, like RStudio's status bar.
    pub(super) fn draw_place(&self) {
        let at = self.source.byte(self.hints.head.unwrap_or_default());
        let (row, column) = self.source.position(at);
        el("caret-place").set_inner_text(&format!("{}:{}", row + 1, column + 1));
        let place = self.source.section_at(at);
        let title = place.map_or_else(|| "(Top Level)".to_owned(), |(_, title)| title);
        el("caret-title").set_inner_text(&title);
        el("caret-section").set_hidden(!self.source.has_sections());
    }

    pub(super) fn draw_outline(&mut self) {
        self.draw_place();
        // The open list holds the rows from before the text changed.
        if !el("section-menu").hidden() {
            close_menu("section-menu", false);
        }
        let list = el("outline");
        if list.hidden() {
            return;
        }
        let mut html = String::new();
        for entry in self.source.contents() {
            let (row, level, title) = (entry.row, entry.level, escape(&entry.title));
            let kind = if entry.section { "" } else { " function" };
            write!(
                html,
                "<button class='level-{level}{kind}' data-row='{row}' title='{title}'>{title}</button>"
            )
            .unwrap();
        }
        if html.is_empty() {
            html.push_str("<p>No headings</p>");
        }
        // Typing below a heading leaves the list alone.
        if self.outline != html {
            list.set_inner_html(&html);
            self.outline = html;
        }
    }
}

fn error_line() -> Option<usize> {
    el("preview-error")
        .text_content()?
        .strip_prefix("Line ")?
        .split_whitespace()
        .next()?
        .parse::<usize>()
        .ok()?
        .checked_sub(1)
}

pub(super) fn mount() {
    listen(&el("chunk-actions"), "click", |e: MouseEvent| {
        if let Some(start) = row_index(&e, "data-chunk") {
            focus("script");
            show("console");
            UI.with_borrow_mut(|ui| ui.run_chunk(start));
        } else if let Some(start) = row_index(&e, "data-above") {
            focus("script");
            run_above(Some(start as u32));
        }
    });
    listen(&el("outline"), "click", |e: MouseEvent| {
        if let Some(row) = row_index(&e, "data-row") {
            assistance::jump(row, 0);
        }
    });
    click("insert-chunk", || insert_chunk("r"));
    click("chunk-more", || {
        UI.with_borrow(|ui| ui.offer_outputs());
        source_menu("chunk-menu", "chunk-more");
    });
    listen(&el("chunk-menu"), "click", |e: MouseEvent| {
        let target = e.target().unwrap().unchecked_into::<HtmlElement>();
        let chosen = |name: &str| {
            let item = target.closest(&format!("[{name}]")).unwrap()?;
            item.get_attribute(name)
        };
        if let Some(language) = chosen("data-language") {
            close_menu("chunk-menu", false);
            insert_chunk(&language);
        } else if let Some(action) = chosen("data-outputs") {
            close_menu("chunk-menu", false);
            focus("script");
            UI.with_borrow_mut(|ui| ui.change_outputs(&action));
        }
    });
    let runs: [(&str, fn()); 3] = [
        ("chunks-above", || run_above(None)),
        ("chunks-below", run_below),
        ("chunks-all", run_all),
    ];
    for (id, run) in runs {
        click(id, move || {
            close_menu("chunk-menu", false);
            focus("script");
            run();
        });
    }
    click("caret-section", open_sections);
    listen(&el("section-menu"), "click", |e: MouseEvent| {
        if let Some(row) = row_index(&e, "data-row") {
            close_menu("section-menu", false);
            assistance::jump(row, 0);
        }
    });
    click("source-save", || {
        UI.with_borrow_mut(|ui| {
            ui.save.get_or_insert(Action::Save);
            ui.sync_edit();
        });
    });
    click("render-more", || source_menu("render-menu", "render-more"));
    for (id, action) in [
        ("preview-draft", "draft"),
        ("preview-reuse", "reuse"),
        ("preview-data", "data"),
    ] {
        click(id, move || {
            close_menu("render-menu", true);
            select("viewer");
            send(Action::Preview { action });
        });
    }
    for (id, action) in [
        ("preview-html", "html"),
        ("preview-pdf", "pdf"),
        ("preview-word", "word"),
        ("preview-parameters", "parameters"),
    ] {
        click(id, move || {
            close_menu("render-menu", true);
            request(action);
        });
    }
    click("section-previous", || section(false));
    click("section-next", || section(true));
    click("outline-toggle", toggle_outline);
    click("preview-jump", || {
        let Some(row) = error_line() else { return };
        if !owns_pane("source") {
            send(Action::GotoLine { line: row });
        } else if !UI.with_borrow(|ui| ui.pending) {
            assistance::jump(row, 0);
        }
    });
    click("preview-auto", || {
        send(Action::Preview {
            action: if field("preview-auto").checked() {
                "resume"
            } else {
                "pause"
            },
        })
    });
    click("preview-refresh", refresh);
    click("preview-open", || send(Action::Preview { action: "open" }));
    click("preview-cancel", || {
        send(Action::Preview { action: "cancel" })
    });
    for (id, delta) in [
        ("preview-less", -10),
        ("preview-more", 10),
        ("preview-size", 0),
    ] {
        click(id, move || {
            let button = el("preview-size");
            let current = button
                .inner_text()
                .trim_end_matches('%')
                .parse::<i32>()
                .unwrap_or(100);
            let scale = if delta == 0 {
                100
            } else {
                (current + delta).clamp(50, 300)
            };
            button.set_inner_text(&format!("{scale}%"));
            el("paper")
                .style()
                .set_property("zoom", &format!("{scale}%"))
                .unwrap();
            disabled("preview-less", scale == 50);
            disabled("preview-more", scale == 300);
        });
    }
}
