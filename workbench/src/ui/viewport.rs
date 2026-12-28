// Source editor viewport scrolling, line wrapping and layer rendering.
use super::assistance::{head, line_height, select_from, selection};
use super::*;

const SPACE: &str = "<i class='space'></i>";

// The drawn chunks. Rows become pixels through the line height.
#[derive(Default, PartialEq)]
pub(super) struct Chunks {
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
pub(super) struct Wrap {
    pub(super) on: bool,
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
pub(super) struct Viewport {
    pub(super) height: i32,
    pub(super) line: i32,
    pub(super) top: i32,
    // The browser scrolls by whole device pixels, a fraction of a CSS pixel on scaled screens.
    exact: f64,
    pub(super) left: i32,
    pub(super) origin: i32,
}

impl Ui {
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
    pub(super) fn draw_selection(&self) {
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
    pub(super) fn align(&mut self, row: usize) {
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
    pub(super) fn fit(&mut self) {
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
    pub(super) fn wrapped_at(&self, byte: usize) -> Option<(i32, i32)> {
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
    pub(super) fn turn_page(&mut self, down: bool, extend: bool) {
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
    pub(super) fn follow_caret(&mut self, caret: u32) {
        let row = self.source.row(self.source.byte(caret));
        self.align(row);
        let line = line_height();
        let within = self.wrapped_at(self.source.byte(caret));
        let top = self.hints.gaps.top(row, line) + within.map_or(0, |(lines, _)| lines * line);
        self.reveal(top, top + line);
    }

    pub(super) fn align_pointer(&mut self, event: &MouseEvent) {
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
}
