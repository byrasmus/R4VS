use super::*;
use crate::source::{Card, Function};

#[derive(Default)]
pub(super) struct Hints {
    card: Option<Card>,
    rename_target: Option<usize>,
    extract_target: Option<(usize, usize, bool)>,
    pub(super) selection_stack: Vec<(u32, u32)>,
    selected: Option<usize>,
    cursor: Option<(u32, u32)>,
    hover: Option<usize>,
    composing: bool,
    // The native caret has one shape. Every other one is drawn with the selection.
    drawn: bool,
    // A command is typing text that can span lines.
    pub(super) typing: bool,
    // Whether this browser breaks lines where Rust does, once that is known.
    agrees: Option<bool>,
    chunks: Chunks,
    gaps: super::super::Gaps,
    // How far the native text lies from its own place, and the sizes the field was given.
    shift: i32,
    size: (i32, i32),
    wrap: Wrap,
    numbers: super::super::Numbers,
    // The row whose number the others count from.
    numbered: usize,
    // Where the caret was, to leave a fold in the direction it moves.
    pub(super) head: Option<u32>,
    // The keyboard, not the mouse, was used last. Its selection changes scroll to the caret.
    pub(super) keyed: bool,
    // The last key moves along the line, not between lines.
    along: bool,
    // The column that repeated page keys aim for, past shorter lines.
    goal: Option<u32>,
    pub(super) trail: super::super::Trail,
    viewport: Viewport,
    pending: Option<(String, String)>,
}

// The drawn chunks. Rows become pixels through the line height.
#[derive(Default, PartialEq)]
struct Chunks {
    line: i32,
    gaps: super::super::Gaps,
    running: Option<usize>,
    // The body offsets of the chunks that wait for R.
    queued: Vec<usize>,
    blocks: Vec<std::ops::Range<usize>>,
    // The fence row and body offset of each toolbar, and whether it can run the chunks above.
    heads: Vec<(usize, usize, bool)>,
    arrows: Vec<fold::Arrow>,
    // The fence rows of the chunks whose options the panel can write.
    gears: Vec<usize>,
}

// The field's own, left and right.
const PADDING: f64 = 10.0;

// Word wrap as the browser does it. Only lines that may be too long are measured.
#[derive(Default)]
struct Wrap {
    on: bool,
    // What the rows below were measured for.
    width: f64,
    columns: usize,
    // Every letter is as wide as a column, so Rust can wrap plain text itself.
    even: bool,
    // The field still has the width from before a drag, and every layer is drawn over it.
    lags: bool,
    rows: usize,
    tall: std::rc::Rc<super::super::Tall>,
}

#[derive(Default, Clone, Copy)]
struct Viewport {
    height: i32,
    line: i32,
    top: i32,
    // The browser scrolls by whole device pixels, a fraction of a CSS pixel on scaled screens.
    exact: f64,
    left: i32,
    origin: i32,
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

const SPACE: &str = "<i class='space'></i>";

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

    // Read layout only when the viewport moves. Measuring during input forces
    // Chromium to lay out the entire textarea before it can draw the changes.
    pub(super) fn source_viewport(&mut self) {
        let script = el("source-sheet");
        self.hints.viewport = Viewport {
            height: script.client_height(),
            line: line_height(),
            top: script.scroll_top().max(0),
            exact: web_sys::js_sys::Reflect::get(&script, &"scrollTop".into())
                .ok()
                .and_then(|top| top.as_f64())
                .unwrap_or_default()
                .max(0.0),
            left: script.scroll_left(),
            origin: script.offset_left() + 2,
        };
        if self.hints.wrap.on && self.wrap_all() {
            self.place_rows();
        }
        self.draw_source();
    }

    pub(super) fn reposition_source(&mut self) {
        self.source_viewport();
        if self.hints.card.is_some() && self.hints.hover.is_none() {
            self.show_card(self.source.byte(selection().0), false);
        } else {
            self.hints.dismiss();
        }
    }

    pub(super) fn draw_source(&mut self) {
        let Viewport {
            height,
            line: h,
            exact,
            left,
            ..
        } = self.hints.viewport;
        if height == 0 {
            return;
        }
        self.fit();
        let rows = self.visible_rows();
        let y = f64::from(self.hints.gaps.top(rows.start, h)) - exact;
        let (mut html, mut numbers) = (String::new(), String::new());
        for (part, spaced) in self.parts(rows.clone()) {
            if spaced {
                html.push_str(SPACE);
                numbers.push_str(SPACE);
            } else if !numbers.is_empty() {
                numbers.push('\n');
            }
            html.push_str(&self.source.paint(part.clone()));
            let last = self.source.rows();
            for row in part.start..part.end.min(last) {
                let gaps = &self.hints.gaps;
                if row > part.start {
                    numbers.push('\n');
                }
                let label = self
                    .hints
                    .numbers
                    .label(row, self.hints.numbered, last, gaps);
                let line_num = row + 1;
                if self.stopped.is_some_and(|(first, _)| first == line_num) {
                    numbers.push_str("<svg class='stopped'><use href='#i-stopped'/></svg>");
                }
                if self.breakpoints.contains(&line_num) {
                    write!(
                        numbers,
                        "<span class='bp-row' data-bp-line='{line_num}'><i class='bp' aria-hidden='true'></i>{label}</span>"
                    )
                    .unwrap();
                } else {
                    numbers.push_str(&label);
                }
                numbers.extend((1..gaps.height(row)).map(|_| '\n'));
            }
        }
        let paint = el("paint");
        // The text moves horizontally, the adjacent line numbers stay fixed.
        paint
            .style()
            .set_property("clip-path", &format!("inset(0 0 0 {left}px)"))
            .unwrap();
        paint
            .style()
            .set_property("transform", &format!("translate({}px,{y}px)", -left))
            .unwrap();
        paint.set_inner_html(&html);
        let gutter = el("gutter");
        gutter
            .style()
            .set_property("transform", &format!("translateY({y}px)"))
            .unwrap();
        gutter.set_inner_html(&numbers);
        self.space(&paint, &rows);
        self.space(&gutter, &rows);
        self.draw_matches();
        self.draw_selection();
        let band = el("stop-line");
        band.set_hidden(self.stopped.is_none());
        if let Some((first, last)) = self.stopped {
            let top = self.hints.gaps.top(first - 1, h);
            let style = band.style();
            style.set_property("top", &format!("{top}px")).unwrap();
            let size = self.hints.gaps.top(last - 1, h) + h - top;
            style.set_property("height", &format!("{size}px")).unwrap();
        }
        let (bands, actions) = (el("chunk-bands"), el("chunk-actions"));
        let folds = el("folds");
        folds
            .style()
            .set_property("--left", &format!("{}px", -left))
            .unwrap();
        let gears = el("chunk-gears");
        for layer in [
            &bands,
            &actions,
            &gears,
            &folds,
            &band,
            &el("chunk-outputs"),
        ] {
            layer
                .style()
                .set_property("transform", &format!("translateY({}px)", -exact))
                .unwrap();
        }
        let chunks = Chunks {
            line: h,
            gaps: self.hints.gaps.clone(),
            running: self.running_chunk(),
            queued: self
                .queued()
                .filter_map(|at| self.source.fenced(at))
                .collect(),
            blocks: self
                .source
                .chunk_blocks(rows.clone())
                .filter(|block| self.hints.gaps.hides(block.start).is_none())
                .collect(),
            heads: self
                .source
                .chunk_heads(rows.clone())
                .filter(|(row, ..)| self.hints.gaps.hides(*row).is_none())
                .collect(),
            arrows: self.arrows(rows.clone()),
            gears: self
                .source
                .chunk_blocks(rows)
                .map(|block| block.start)
                .filter(|row| {
                    let chunk = self.source.chunk_at(*row);
                    self.source.kind == crate::source::Kind::Markdown
                        && self.hints.gaps.hides(*row).is_none()
                        && chunk.is_some_and(|(_, text)| {
                            !self.quarto || crate::options::takes_lines(text)
                        })
                })
                .collect(),
        };
        // Keep the button under the pointer or focus while unrelated text changes.
        if self.hints.chunks == chunks {
            return;
        }
        let band = |block: &Range<usize>| match chunks.running == Some(block.start) {
            true => "<div class='running'></div>",
            false => "<div></div>",
        };
        bands.set_inner_html(&chunks.blocks.iter().map(band).collect::<String>());
        let mut html = String::new();
        for (row, start, above) in &chunks.heads {
            let line = row + 1;
            html.push_str("<span>");
            if *above {
                write!(
                    html,
                    "<button data-above='{start}' title='Run All Chunks Above' \
                     aria-label='Run chunks above line {line}'><svg><use href='#i-above'/></svg></button>"
                )
                .unwrap();
            }
            if chunks.queued.contains(start) {
                write!(
                    html,
                    "<button class='waits' data-chunk='{start}' title='Waiting for R. Click to remove from the queue' \
                     aria-label='Remove chunk at line {line} from the queue'><svg><use href='#i-clock'/></svg></button></span>"
                )
            } else {
                write!(
                    html,
                    "<button data-chunk='{start}' title='Run Current Chunk' \
                     aria-label='Run chunk at line {line}'><svg><use href='#i-play'/></svg></button></span>"
                )
            }
            .unwrap();
        }
        actions.set_inner_html(&html);
        // The gear stands left of the buttons that run R.
        let mut html = String::new();
        for row in &chunks.gears {
            let head = chunks.heads.iter().find(|head| head.0 == *row);
            let beside = head.map_or(0, |(_, _, above)| 1 + usize::from(*above));
            write!(
                html,
                "<button class='beside-{beside}' data-row='{row}' title='Chunk Options' aria-haspopup='dialog' \
                 aria-label='Options of chunk at line {}'><svg><use href='#i-gear'/></svg></button>",
                row + 1
            )
            .unwrap();
        }
        gears.set_inner_html(&html);
        folds.set_inner_html(&fold::arrows_html(&chunks.arrows));
        let place = |layer: &HtmlElement, i: usize, row: usize, lines: i32| {
            let item: HtmlElement = layer.children().item(i as u32).unwrap().unchecked_into();
            for (name, size) in [("top", chunks.gaps.top(row, h)), ("height", lines * h)] {
                item.style()
                    .set_property(name, &format!("{size}px"))
                    .unwrap();
            }
        };
        for (i, block) in chunks.blocks.iter().enumerate() {
            let lines = chunks.gaps.lines(block.end) - chunks.gaps.lines(block.start);
            place(&bands, i, block.start, lines);
        }
        for (i, row) in chunks.gears.iter().enumerate() {
            place(&gears, i, *row, 1);
        }
        for (i, (row, ..)) in chunks.heads.iter().enumerate() {
            place(&actions, i, *row, 1);
        }
        for (i, arrow) in chunks.arrows.iter().enumerate() {
            place(&folds, i, arrow.row, 1);
        }
        self.hints.chunks = chunks;
    }

    fn visible_rows(&self) -> Range<usize> {
        let Viewport {
            height, line, top, ..
        } = self.hints.viewport;
        let gaps = &self.hints.gaps;
        gaps.row_at(top, line).saturating_sub(1)..gaps.row_at(top + height, line) + 2
    }

    pub(super) fn gaps(&self) -> &super::super::Gaps {
        &self.hints.gaps
    }

    // Runs of visible rows without results between them, and whether results lie above.
    fn parts(&self, rows: Range<usize>) -> Vec<(Range<usize>, bool)> {
        let gaps = &self.hints.gaps;
        let spaces = gaps
            .spaces
            .iter()
            .filter(|(above, _)| rows.contains(above) && above + 1 < rows.end)
            .map(|(above, _)| (above + 1..above + 1, true));
        let hidden = gaps
            .hidden
            .iter()
            .filter(|run| run.start < rows.end && run.end > rows.start)
            .map(|run| (run.clone(), false));
        let mut cuts: Vec<_> = spaces.chain(hidden).collect();
        cuts.sort_by_key(|(cut, _)| cut.start);
        let mut parts = Vec::new();
        let (mut start, mut spaced) = (rows.start, false);
        for (cut, space) in cuts {
            if start < cut.start {
                parts.push((start..cut.start, spaced));
                spaced = false;
            }
            spaced |= space;
            start = cut.end;
        }
        if start < rows.end {
            parts.push((start..rows.end, spaced));
        }
        parts
    }

    fn space(&self, layer: &HtmlElement, rows: &Range<usize>) {
        if self.hints.gaps.spaces.is_empty() {
            return;
        }
        let spaces = layer.query_selector_all(".space").unwrap();
        let shown = self
            .hints
            .gaps
            .spaces
            .iter()
            .filter(|(row, _)| rows.contains(row));
        for (i, (_, height)) in shown.enumerate() {
            if let Some(space) = spaces.item(i as u32) {
                space
                    .unchecked_into::<HtmlElement>()
                    .style()
                    .set_property("height", &format!("{height}px"))
                    .unwrap();
            }
        }
    }

    // The native field cannot leave space between lines. With results in the report it still
    // owns text, undo, selection and input methods, while this layer shows caret and selection.
    fn draw_selection(&self) {
        let layer = el("selection");
        if self.hints.gaps.is_empty() && !self.hints.drawn && !self.hints.wrap.lags {
            if layer.has_child_nodes() {
                layer.set_inner_html("");
            }
            return;
        }
        let (start, end) = selection();
        let (start, end) = (self.source.byte(start), self.source.byte(end));
        let text = &self.source.text;
        self.draw_layer(&layer, |html, bytes, last| {
            let (a, b) = (
                start.clamp(bytes.start, bytes.end),
                end.clamp(bytes.start, bytes.end),
            );
            html.push_str(&escape(&text[bytes.start..a]));
            if start < end {
                write!(html, "<mark>{}</mark>", escape(&text[a..b])).unwrap();
            } else if a == start && (start < bytes.end || last && start == text.len()) {
                html.push_str("<i class='caret'></i>");
            }
            html.push_str(&escape(&text[b..bytes.end]));
        });
    }

    /// Fills a layer behind the text with the visible rows, laid out like the text itself.
    /// Says of each part whether it is the last, which the empty line at the end belongs to.
    pub(super) fn draw_layer(
        &self,
        layer: &HtmlElement,
        mut fill: impl FnMut(&mut String, Range<usize>, bool),
    ) {
        let rows = self.visible_rows();
        let mut html = String::new();
        for (part, spaced) in self.parts(rows.clone()) {
            if spaced {
                html.push_str(SPACE);
            }
            let last = part.end >= self.source.rows();
            if let Some(bytes) = self.source.row_bytes(part) {
                fill(&mut html, bytes, last);
            }
        }
        layer.set_inner_html(&html);
        for name in ["transform", "clip-path"] {
            let value = el("paint").style().get_property_value(name).unwrap();
            layer.style().set_property(name, &value).unwrap();
        }
        self.space(layer, &rows);
    }

    /// Scrolls a place in the text into view, a third from the top if it was out of it.
    pub(super) fn show_byte(&mut self, byte: usize) {
        let row = self.source.row(byte);
        self.align(row);
        let line = line_height();
        let within = self.wrapped_at(byte).map_or(0, |(lines, _)| lines * line);
        let top = self.hints.gaps.top(row, line) + within;
        let sheet = el("source-sheet");
        let (from, height) = (sheet.scroll_top(), sheet.client_height());
        if top < from || top + line + 12 > from + height {
            sheet.set_scroll_top(top - height / 3);
        }
    }

    pub(super) fn set_gaps(&mut self, gaps: super::super::Gaps) {
        if self.hints.gaps == gaps {
            return;
        }
        // Results above the first visible line must not move the text being read.
        let Viewport { line, top, .. } = self.hints.viewport;
        let row = self.hints.gaps.row_at(top, line.max(1));
        let line = line.max(1);
        let moved = gaps.top(row, line) - self.hints.gaps.top(row, line);
        el("editor")
            .class_list()
            .toggle_with_force("spaced", !gaps.is_empty())
            .unwrap();
        self.hints.gaps = gaps;
        self.align(self.source.row(self.source.byte(head())));
        self.fit();
        if moved != 0 {
            el("source-sheet").set_scroll_top(top + moved);
        }
        self.source_viewport();
    }

    /// Fits the text again after VS Code's typography or caret changed. The top row stays.
    pub(super) fn restyle(&mut self) {
        let Viewport { line, top, .. } = self.hints.viewport;
        let row = self.hints.gaps.row_at(top, line.max(1));
        let editor = el("editor");
        self.hints.drawn = editor.class_list().contains("drawn");
        let numbers = editor.get_attribute("data-numbers").unwrap_or_default();
        self.hints.numbers = super::super::Numbers::named(&numbers);
        self.hints.wrap = Wrap {
            on: editor.class_list().contains("wrapped"),
            ..Default::default()
        };
        el("editor").class_list().remove_1("lagging").unwrap();
        if !self.hints.wrap.on {
            el("script").style().remove_property("width").unwrap();
            self.place_rows();
        }
        self.widen();
        self.resize_outputs();
        self.source_viewport();
        self.align(self.source.row(self.source.byte(head())));
        self.fit();
        if top > 0 {
            el("source-sheet").set_scroll_top(self.hints.gaps.top(row, line_height()));
        }
        self.reposition_source();
    }

    // Moves the native text so this row lies exactly under its painted line.
    fn align(&mut self, row: usize) {
        if self.hints.wrap.lags {
            return;
        }
        let line = line_height();
        let gaps = &self.hints.gaps;
        let shift = gaps.top(row, line) - gaps.field_lines(row) * line;
        if self.hints.shift != shift {
            self.hints.shift = shift;
            el("script")
                .style()
                .set_property("top", &format!("{shift}px"))
                .unwrap();
        }
    }

    // The sheet scrolls over what is painted. The field is as tall as all its lines, and a
    // sheet more so it covers the end wherever it lies.
    fn fit(&mut self) {
        let Viewport { height, line, .. } = self.hints.viewport;
        let rows = self.source.rows();
        let size = (
            self.hints.gaps.top(rows, line) + 18,
            // A new height would make the browser lay out the field.
            match self.hints.wrap.lags {
                true => self.hints.size.1,
                false => self.hints.gaps.field_lines(rows) * line + 18 + height,
            },
        );
        if self.hints.size == size {
            return;
        }
        self.hints.size = size;
        for (id, size) in [("source-page", size.0), ("script", size.1)] {
            el(id)
                .style()
                .set_property("height", &format!("{size}px"))
                .unwrap();
        }
    }

    pub(super) fn wrapped(&self) -> std::rc::Rc<super::super::Tall> {
        self.hints.wrap.tall.clone()
    }

    // Measures every row again for a new width or font. A hidden editor has no width yet.
    fn wrap_all(&mut self) -> bool {
        let width = el("field-width").get_bounding_client_rect().width() - PADDING;
        if width <= 0.0 || width == self.hints.wrap.width {
            return false;
        }
        // Set on each layer. On the editor it would style the whole field again.
        for id in [
            "paint",
            "selection",
            "matches",
            "find-scope",
            "ruler",
            "folds",
        ] {
            el(id)
                .style()
                .set_property("--wrap-width", &format!("{width}px"))
                .unwrap();
        }
        // Without equal letters only a line of nothing wider than these is known to fit.
        let ruler = el("ruler");
        let samples = ['W', '@', '%', 'i', '.', '–', 'ø', 'Ð', 'ÿ'];
        ruler.set_inner_html(
            &samples
                .map(|letter| format!("<div><span>{}</span></div>", letter.to_string().repeat(100)))
                .concat(),
        );
        let spans = ruler.query_selector_all("span").unwrap();
        let widths: [f64; 9] = std::array::from_fn(|i| {
            let span: HtmlElement = spans.item(i as u32).unwrap().unchecked_into();
            span.get_bounding_client_rect().width() / 100.0
        });
        // The first width goes to the field at once. After that a drag must not wait for it.
        let first = self.hints.wrap.width == 0.0;
        let letter = widths.iter().fold(1.0_f64, |a, b| a.max(*b));
        let columns = width / letter;
        self.hints.wrap.width = width;
        self.hints.wrap.columns = columns.max(1.0) as usize;
        // The browser rounds every letter a little, so a width that ends at a column is left to it.
        let near = (columns - columns.round()).abs() * letter < 0.05 + columns * 0.0002;
        self.hints.wrap.even = !near && widths.iter().all(|w| (letter - w).abs() < 0.001);
        if self.hints.wrap.even {
            // The signs do not depend on the width, so one look is enough.
            let agrees = match self.hints.agrees {
                Some(agrees) => agrees,
                None => self.agrees(letter),
            };
            self.hints.agrees = Some(agrees);
            self.hints.wrap.even = agrees;
        }
        let rows = self.source.rows();
        self.hints.wrap.rows = rows;
        let measured = self.extra_lines(0..rows);
        self.hints.wrap.lags = !first;
        el("editor")
            .class_list()
            .toggle_with_force("lagging", !first)
            .unwrap();
        if first {
            self.widen_field();
        }
        self.hints.wrap.tall = super::super::Tall::default()
            .replace(0..0, 0, &measured)
            .into();
        true
    }

    // Browsers do not all break lines at the same signs. Where this one differs it measures
    // every line. In eight columns each word takes a line less if it breaks at its signs.
    fn agrees(&self, letter: f64) -> bool {
        const COLUMNS: usize = 8;
        let signs: Vec<char> = ('!'..='~')
            .filter(|c| !c.is_ascii_alphanumeric())
            .chain(['a', '1', 'æ', '–'])
            .collect();
        let mut words = Vec::new();
        for &before in &signs {
            let earlier: &[char] = match before {
                '-' => &['a', '1', ')', '"', '!', 'æ'],
                _ => &['a'],
            };
            for &first in earlier {
                for &after in &signs {
                    words.push(format!("aaaa {first}{before}{after}zzzzzz"));
                }
            }
        }
        let expected: Vec<_> = words
            .iter()
            .filter_map(|word| Some((word, super::super::wrapped_lines(word, COLUMNS)?)))
            .collect();
        let ruler = el("ruler");
        let width = ruler.style().get_property_value("--wrap-width").unwrap();
        let narrow = format!("{}px", letter * (COLUMNS as f64 + 0.5));
        ruler.style().set_property("--wrap-width", &narrow).unwrap();
        let html = expected
            .iter()
            .map(|(word, _)| format!("<div>{}</div>", escape(word)));
        ruler.set_inner_html(&html.collect::<String>());
        let height = line_height();
        let mut shown = ruler.first_element_child();
        let same = expected.iter().all(|(_, lines)| {
            let word: HtmlElement = shown.take().unwrap().unchecked_into();
            shown = word.next_element_sibling();
            word.offset_height() / height == *lines
        });
        ruler.set_inner_html("");
        ruler.style().set_property("--wrap-width", &width).unwrap();
        same
    }

    fn widen_field(&self) {
        let width = self.hints.wrap.width + PADDING;
        el("script")
            .style()
            .set_property("width", &format!("{width}px"))
            .unwrap();
    }

    /// Gives the field the width that Rust already shows, once the drag ends or the user acts.
    pub(super) fn settle(&mut self) {
        if !std::mem::take(&mut self.hints.wrap.lags) {
            return;
        }
        el("editor").class_list().remove_1("lagging").unwrap();
        self.widen_field();
        self.fit();
        self.align(self.source.row(self.source.byte(head())));
        self.draw_matches();
        self.draw_selection();
    }

    /// Measures the rows an edit changed. Says whether any row moved.
    pub(super) fn wrap_edit(&mut self, edit: crate::source::Edit) -> bool {
        if self.hints.wrap.width == 0.0 {
            return false;
        }
        let row = |at: usize| self.source.row(self.source.byte(at as u32));
        let rows = row(edit.from)..row(edit.end) + 1;
        let after = self.source.rows() - rows.end;
        let old = rows.start..self.hints.wrap.rows - after;
        self.hints.wrap.rows = self.source.rows();
        let measured = self.extra_lines(rows.clone());
        let tall = self.hints.wrap.tall.replace(old, rows.len(), &measured);
        if tall == *self.hints.wrap.tall {
            return false;
        }
        self.hints.wrap.tall = tall.into();
        true
    }

    fn extra_lines(&self, rows: Range<usize>) -> Vec<(usize, i32)> {
        let short = |line: &str| {
            line.len() <= self.hints.wrap.columns && line.is_ascii() && !line.contains('\t')
        };
        let mut html = String::new();
        // The rows with more than one line. The browser fills in the zeros.
        let mut extra = Vec::new();
        let mut unknown = false;
        for row in rows {
            let line = self.source.line(row);
            if short(line) {
                continue;
            }
            let wrap = &self.hints.wrap;
            let lines = wrap
                .even
                .then(|| super::super::wrapped_lines(line, wrap.columns))
                .flatten();
            if lines == Some(1) {
                continue;
            }
            if lines.is_none() {
                write!(html, "<div>{}</div>", escape(line)).unwrap();
                unknown = true;
            }
            extra.push((row, lines.map_or(0, |lines| lines - 1)));
        }
        if !unknown {
            return extra;
        }
        let (ruler, height) = (el("ruler"), line_height());
        ruler.set_inner_html(&html);
        let mut next = ruler.first_element_child();
        for (_, lines) in extra.iter_mut().filter(|(_, lines)| *lines == 0) {
            let Some(line) = next else { break };
            next = line.next_element_sibling();
            *lines = line.unchecked_into::<HtmlElement>().offset_height() / height - 1;
        }
        ruler.set_inner_html("");
        extra.retain(|(_, lines)| *lines > 0);
        extra
    }

    // The line within a wrapped row that shows this byte, and how far into it.
    fn wrapped_at(&self, byte: usize) -> Option<(i32, i32)> {
        let row = self.source.row(byte);
        if self.hints.gaps.height(row) == 1 {
            return None;
        }
        let start = self.source.row_bytes(row..row + 1)?.start;
        let (before, after) = self.source.line(row).split_at(byte - start);
        let letter = after.chars().next().map_or(0, char::len_utf8);
        let ruler = el("ruler");
        ruler.set_inner_html(&format!(
            "<div>{}<i>{}</i>{}</div>",
            escape(before),
            escape(&after[..letter]),
            escape(&after[letter..])
        ));
        let mark: HtmlElement = ruler.query_selector("i").ok()??.unchecked_into();
        // A letter can be taller than its line, so its middle tells which line it is on.
        let middle = mark.offset_top() + mark.offset_height() / 2;
        let place = (middle / line_height(), mark.offset_left());
        ruler.set_inner_html("");
        Some(place)
    }

    /// Gives the field the width of its longest line where the browser cannot do it.
    pub(super) fn widen(&self) {
        if self.hints.wrap.on {
            return;
        }
        if web_sys::css::supports_with_value("field-sizing", "content").unwrap_or(false) {
            return;
        }
        let (script, sheet) = (el("script"), el("source-sheet"));
        // Measuring at the pane's width would lose the horizontal scroll.
        let left = sheet.scroll_left();
        script.style().remove_property("width").unwrap();
        let width = script.scroll_width();
        if width > script.client_width() {
            script
                .style()
                .set_property("width", &format!("{width}px"))
                .unwrap();
            sheet.set_scroll_left(left);
        }
    }

    // The field does not scroll, so the browser has no page to move the caret by.
    fn turn_page(&mut self, down: bool, extend: bool) {
        if self.source.rows() == 0 {
            return;
        }
        let Viewport { height, line, .. } = self.hints.viewport;
        let from = head();
        let row = self.source.row(self.source.byte(from));
        let column = from - self.source.line_offset(row).unwrap_or_default();
        let columns = match self.hints.wrap.columns {
            0 => u32::MAX,
            columns => columns as u32,
        };
        let column = *self.hints.goal.get_or_insert(column % columns);
        let page = (height - line).max(line);
        let within = self.wrapped_at(self.source.byte(from));
        let within = within.map_or(0, |(lines, _)| lines * line);
        let top = self.hints.gaps.top(row, line) + within + if down { page } else { -page };
        let last = self.source.rows() - 1;
        let to = self.hints.gaps.row_at(top, line).min(last);
        let to = self.hints.gaps.hides(to).map_or(to, |run| run.start - 1);
        // A wrapped row is taller than one line, and each line holds about as many columns.
        let gaps = &self.hints.gaps;
        let lines = ((top - gaps.top(to, line)) / line).clamp(0, gaps.height(to) - 1);
        let column = column.saturating_add((lines as u32).saturating_mul(columns));
        let next = self.source.place(to, column);
        let (start, end) = selection();
        let anchor = match (extend, from == start) {
            (false, _) => next,
            (true, true) => end,
            (true, false) => start,
        };
        select_from(anchor, next);
        let sheet = el("source-sheet");
        sheet.set_scroll_top(sheet.scroll_top() + if down { page } else { -page });
        if next - self.source.line_offset(to).unwrap_or_default() < column {
            // The end of a shorter line can lie left of what is shown.
            sheet.set_scroll_left(0);
        }
        self.follow_caret(next);
    }

    /// Scrolls just enough to show from one height down to another, the first one first.
    pub(super) fn reveal(&self, start: i32, bottom: i32) {
        let sheet = el("source-sheet");
        let (top, height) = (sheet.scroll_top(), sheet.client_height());
        let next = top.max(bottom + 12 - height).min(start);
        if next != top {
            sheet.set_scroll_top(next);
        }
    }

    /// Brings a line into view and leaves the caret where the user has it.
    pub(super) fn bring_into_view(&mut self, row: usize) {
        self.align(row);
        let line = line_height();
        let top = self.hints.gaps.top(row, line);
        self.reveal(top, top + line);
    }

    // The browser scrolls to the native caret, which moves when it passes results.
    fn follow_caret(&mut self, caret: u32) {
        let row = self.source.row(self.source.byte(caret));
        self.align(row);
        let line = line_height();
        let within = self.wrapped_at(self.source.byte(caret));
        let top = self.hints.gaps.top(row, line) + within.map_or(0, |(lines, _)| lines * line);
        self.reveal(top, top + line);
    }

    fn align_pointer(&mut self, event: &MouseEvent) {
        if self.hints.gaps.is_empty() {
            return;
        }
        let sheet = el("source-sheet");
        let y = event.client_y() - sheet.get_bounding_client_rect().top() as i32 - 6;
        let row = self
            .hints
            .gaps
            .row_at(y + sheet.scroll_top(), line_height());
        self.align(row);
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

    fn show_card(&mut self, byte: usize, hover: bool) {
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
