//! Results of report chunks, shown under the chunk that ran like RStudio.
use super::*;
use std::hash::{Hash, Hasher};

struct Plot {
    id: String,
    url: Option<String>,
    // The theme it was drawn in. Another theme draws it again.
    colors: Option<[u32; 2]>,
    error: Option<String>,
}

impl Plot {
    fn release(&mut self) {
        if let Some(url) = self.url.take() {
            let _ = web_sys::Url::revoke_object_url(&url);
        }
    }
}

impl Drop for Plot {
    fn drop(&mut self) {
        self.release();
    }
}

struct Run {
    // The host's command, unknown until it accepts a run submitted here.
    command: Option<u32>,
    session: String,
    // The whole chunk as it ran.
    code: String,
    // The host has the code.
    told: bool,
}

struct Output {
    // The run without a result yet. Until it has one, the results shown keep their own run.
    pending: Option<Run>,
    shows: Option<Run>,
    // UTF-16 offset of the opening fence. Edits above move it.
    at: usize,
    stale: bool,
    text: String,
    marks: Vec<Mark>,
    error: Option<String>,
    plots: Vec<Plot>,
    // The Console text comes first, then each plot.
    shown: usize,
    folded: bool,
    height: i32,
    view: HtmlElement,
}

impl Output {
    fn new(view: HtmlElement, at: usize, pending: Option<Run>) -> Self {
        view.set_hidden(true);
        Self {
            pending,
            shows: None,
            at,
            stale: false,
            text: String::new(),
            marks: Vec::new(),
            error: None,
            plots: Vec::new(),
            shown: 0,
            folded: false,
            height: 0,
            view,
        }
    }

    fn console(&self) -> usize {
        usize::from(!self.text.is_empty() || self.error.is_some())
    }

    fn status(&self) -> &'static str {
        match (self.pending.is_some(), self.stale) {
            (true, _) => "Running…",
            (_, true) => "Chunk changed since this run",
            _ => "",
        }
    }

    fn label(&self) {
        self.view
            .class_list()
            .toggle_with_force("stale", self.pending.is_some() || self.stale)
            .unwrap();
        if let Some(status) = self.view.query_selector("[role=status]").unwrap() {
            status.set_text_content(Some(self.status()));
        }
    }

    // Results replace the content at once. Until then the last ones stay readable.
    fn draw(&mut self) {
        let console = self.console();
        let count = console + self.plots.len();
        if count == 0 {
            self.view.set_hidden(true);
            self.view.set_inner_html("");
            self.height = 0;
            return;
        }
        let mut html = format!(
            "<div class='output-head'><span role='status'>{}</span>\
             <button data-output='window' title='Show in New Window' aria-label='Show in new window'>\
             <svg><use href='#i-window'/></svg></button>\
             <button data-output='fold' aria-expanded='{}' title='Expand or Collapse Output' \
             aria-label='Output'><svg><use href='#i-chevron'/></svg></button>\
             <button data-output='clear' title='Clear Output' aria-label='Clear output'>\
             <svg><use href='#i-close'/></svg></button></div>",
            self.status(),
            !self.folded
        );
        if !self.folded {
            if count > 1 {
                html.push_str("<div class='output-views'>");
                for i in 0..count {
                    let plot = i.checked_sub(console);
                    let name = plot.map_or("R Console".into(), |i| format!("Plot {}", i + 1));
                    write!(
                        html,
                        "<button data-output='{i}' aria-pressed='{}' title='{name}'>{}</button>",
                        i == self.shown,
                        plot.map_or(name.clone(), |i| self.thumbnail(i))
                    )
                    .unwrap();
                }
                html.push_str("</div>");
            }
            match self.shown.checked_sub(console) {
                None => {
                    html.push_str("<div class='output-text' tabindex='0' role='group' aria-label='R Console'>");
                    if !self.text.is_empty() {
                        write!(
                            html,
                            "<pre>{}</pre>",
                            marked(self.text.trim_end(), &self.marks)
                        )
                        .unwrap();
                    }
                    if let Some(error) = &self.error {
                        write!(
                            html,
                            "<pre class='error'>{}</pre>",
                            escape(error.trim_end())
                        )
                        .unwrap();
                    }
                    html.push_str("</div>");
                }
                Some(i) => html.push_str(&self.plot(i)),
            }
        }
        self.view.set_inner_html(&html);
        self.view.set_hidden(false);
        self.label();
        self.height = self.measure();
    }

    fn thumbnail(&self, i: usize) -> String {
        match &self.plots[i].url {
            Some(url) => format!("<img src='{url}' alt='Plot {}'>", i + 1),
            None => format!("Plot {}", i + 1),
        }
    }

    fn plot(&self, i: usize) -> String {
        let plot = &self.plots[i];
        match &plot.url {
            Some(url) => format!(
                "<img class='output-plot' src='{url}' alt='Plot {} of {}'>",
                i + 1,
                self.plots.len()
            ),
            None => format!(
                "<div class='output-plot'>{}</div>",
                escape(plot.error.as_deref().unwrap_or("Drawing plot…"))
            ),
        }
    }

    // Replaces one plot. The text beside it keeps its scroll position, selection and focus.
    fn redraw(&mut self, i: usize) {
        if self.folded {
            return;
        }
        let at = i + self.console();
        let find = |query: &str| self.view.query_selector(query).unwrap();
        if let Some(button) = find(&format!(".output-views [data-output='{at}']")) {
            button.set_inner_html(&self.thumbnail(i));
        }
        if at == self.shown
            && let Some(plot) = find(".output-plot")
        {
            plot.set_outer_html(&self.plot(i));
        }
        // A broken fence hides the results, which then have no height to measure.
        if !self.view.hidden() {
            self.height = self.measure();
        }
    }

    // Whole pixels, like the space made for it between the lines.
    fn measure(&self) -> i32 {
        let style = self.view.style();
        style.remove_property("height").unwrap();
        let height = self.view.offset_height();
        style
            .set_property("height", &format!("{height}px"))
            .unwrap();
        height
    }
}

#[derive(Default)]
pub(super) struct Outputs {
    list: Vec<Output>,
    // One plot is drawn at a time, so a run waits for at most one.
    drawing: bool,
    // The last report to the host, so an edit that changes nothing here sends nothing.
    reported: u64,
    // This page is a window of its own with one result and no report.
    alone: bool,
    // The window changed while R drew, so the plot on its way has the old size.
    again: bool,
    colors: Option<[u32; 2]>,
}

impl Ui {
    /// Marks the chunk holding this byte as running, before the host answers.
    pub(super) fn chunk_started(&mut self, byte: usize, command: Option<u32>) {
        let Some(block) = self.source.block(byte) else {
            return;
        };
        let at = self.source.offset(block.start);
        let code = self.source.chunk(block).to_owned();
        let session = self.session.clone();
        let pending = Some(Run {
            command,
            session,
            code,
            told: false,
        });
        if let Some(output) = self.outputs.list.iter_mut().find(|o| o.at == at) {
            output.pending = pending;
            output.label();
        } else {
            let layer = el("chunk-outputs");
            let view: HtmlElement = layer
                .owner_document()
                .unwrap()
                .create_element("section")
                .unwrap()
                .unchecked_into();
            // Tab and screen readers meet results in the order of the report.
            let index = self.outputs.list.partition_point(|o| o.at < at);
            let next = self.outputs.list.get(index).map(|o| o.view.as_ref());
            layer.insert_before(&view, next).unwrap();
            let output = Output::new(view, at, pending);
            self.outputs.list.insert(index, output);
        }
        self.draw_source();
    }

    /// The host accepted the run submitted here, or another view or Copilot started one.
    pub(super) fn chunk_run(&mut self, id: u32, version: u32, start: u32, submitted: bool) {
        if submitted {
            let mut runs = self.outputs.list.iter_mut().flat_map(|o| &mut o.pending);
            if let Some(run) = runs.find(|run| run.command.is_none()) {
                run.command = Some(id);
            }
        } else if version == self.version && !self.pending {
            self.chunk_started(self.source.byte(start), Some(id));
        }
        self.report_outputs();
    }

    pub(super) fn chunk_result(&mut self, result: Results) {
        let id = Some(result.id);
        let waits = |o: &&mut Output| o.pending.as_ref().is_some_and(|r| r.command == id);
        let Some(output) = self.outputs.list.iter_mut().find(waits) else {
            return;
        };
        output.shows = output.pending.take();
        output.fill(result);
        output.draw();
        let at = output.at;
        self.place_rows();
        self.show_output(at);
        self.publish_selection(assistance::selection());
        self.draw_next_plot();
    }

    /// Ends runs that will not report a result. None ends every one.
    pub(super) fn chunk_ended(&mut self, command: Option<Option<u32>>) {
        self.outputs.list.retain_mut(|output| {
            let ends = |run: &Run| command.is_none_or(|id| id == run.command);
            if output.pending.as_ref().is_some_and(ends) {
                output.pending = None;
                output.label();
            }
            let keep = output.pending.is_some() || output.shows.is_some();
            if !keep {
                output.view.remove();
            }
            keep
        });
        self.place_rows();
        self.draw_source();
        self.publish_selection(assistance::selection());
    }

    /// R ended with its plots. Images already drawn stay.
    pub(super) fn chunks_offline(&mut self) {
        self.lose_plots();
        self.chunk_ended(None);
    }

    pub(super) fn lose_plots(&mut self) {
        if self.outputs.alone {
            self.session.clear();
        }
        for output in &mut self.outputs.list {
            for i in 0..output.plots.len() {
                let plot = &mut output.plots[i];
                if plot.url.is_none() && plot.error.is_none() {
                    plot.error = Some("R ended before this plot was drawn.".into());
                    output.redraw(i);
                }
            }
        }
    }

    pub(super) fn running_chunk(&self) -> Option<usize> {
        let output = self.outputs.list.iter().find(|o| o.pending.is_some())?;
        Some(self.source.row(self.source.byte(output.at as u32)))
    }

    /// The run whose results the chunk at this byte shows, and whether the chunk changed since.
    pub(super) fn chunk_output(&self, byte: usize) -> Option<(u32, bool)> {
        let at = self.source.offset(self.source.block(byte)?.start);
        let output = self.outputs.list.iter().find(|o| o.at == at)?;
        if output.pending.is_some() {
            return None;
        }
        Some((output.shows.as_ref()?.command?, output.stale))
    }

    pub(super) fn move_rows(&mut self, edit: crate::source::Edit) {
        let source = &self.source;
        self.hints.trail.edited(edit, |at| source.follow(at));
        self.find.edited(edit);
        if let Some(queue) = &mut self.queue {
            let waited = queue.left.len();
            queue.left.retain_mut(|chunk| {
                let moved = |at: usize| at + edit.end - edit.to;
                if edit.from >= chunk.end {
                    return true;
                }
                if edit.to <= chunk.start {
                    *chunk = moved(chunk.start)..moved(chunk.end);
                    return true;
                }
                // One edit across a chunk's border can put another chunk in its place.
                if edit.from <= chunk.start || edit.to > chunk.end {
                    return false;
                }
                chunk.end = moved(chunk.end);
                let block = source.block(source.byte(chunk.start as u32));
                block.is_some_and(|b| (source.offset(b.start)..source.offset(b.end)) == *chunk)
            });
            self.skipped += waited - queue.left.len();
            self.tell_queue();
        }
        let wrapped = self.wrap_edit(edit);
        if self.outputs.list.is_empty() && self.folds.is_empty() {
            if wrapped {
                self.place_rows();
            }
            return;
        }
        self.move_folds(edit);
        let source = &self.source;
        // Chunks open alike, so the first that changed can begin before the edit.
        let from = source.byte(edit.from as u32);
        let from = source.block(from).map_or(from, |block| block.start);
        let changed = from..source.byte(edit.end as u32);
        let first = source.offset(from).min(edit.from);
        self.outputs.list.retain_mut(|output| {
            if output.at >= edit.to {
                output.at = output.at + edit.end - edit.to;
            } else if output.at >= first {
                // Chunks can also have moved. The result belongs to the code it came from.
                let run = output.pending.as_ref().or(output.shows.as_ref());
                let ran = |byte: &usize| {
                    let block = source.block(*byte).filter(|block| block.start == *byte);
                    block.is_some_and(|b| run.is_some_and(|run| source.chunk(b) == run.code))
                };
                let row = Some(output.at).filter(|at| *at < edit.from);
                let row = row.or_else(|| source.follow(output.at));
                let followed = row.map(|at| source.byte(at as u32));
                let followed =
                    followed.filter(|at| source.block(*at).is_some_and(|b| b.start == *at));
                let mut same = source.chunk_starts(changed.clone()).filter(ran);
                let moved = same.next().filter(|_| same.next().is_none());
                let chunk = followed.filter(ran).or(moved).or(followed);
                let chunk = chunk.map(|byte| source.offset(byte));
                let Some(at) = chunk else {
                    // The edit left this fence alone. A broken one above only hides the result.
                    if output.at < edit.from {
                        return true;
                    }
                    output.view.remove();
                    return false;
                };
                output.at = at;
            }
            true
        });
        // A moved result can come after another, or to a chunk that has one for older code.
        let current = |output: &Output| {
            let block = source.block(source.byte(output.at as u32));
            let run = output.pending.as_ref().or(output.shows.as_ref());
            run.map(|run| run.code.as_str()) == block.map(|block| source.chunk(block))
        };
        let list = &mut self.outputs.list;
        let ordered = list.is_sorted_by_key(|output| output.at);
        list.sort_by_key(|output| (output.at, output.pending.is_none(), !current(output)));
        list.dedup_by(|later, first| {
            let double = later.at == first.at;
            if double {
                later.view.remove();
            }
            double
        });
        // Tab and screen readers meet results in the order of the report.
        if !ordered {
            for output in list {
                el("chunk-outputs").append_child(&output.view).unwrap();
            }
        }
        self.place_rows();
    }

    // Hides the folded rows, finds the row above each result and moves the text below it down.
    pub(super) fn place_rows(&mut self) {
        let line = assistance::line_height();
        let mut gaps = super::super::Gaps {
            hidden: self.hidden_rows(),
            tall: self.wrapped(),
            ..Default::default()
        };
        for output in &mut self.outputs.list {
            let start = self.source.byte(output.at as u32);
            // A broken fence hides the results until it is whole again.
            let block = self.source.block(start).filter(|b| b.start == start);
            output
                .view
                .set_hidden(block.is_none() || output.height == 0);
            let Some(block) = block else { continue };
            let code = output.shows.as_ref().map(|run| run.code.as_str());
            let stale = code.is_some_and(|code| self.source.chunk(block.clone()) != code);
            if stale != output.stale {
                output.stale = stale;
                output.label();
            }
            if output.height == 0 {
                continue;
            }
            let row = self.source.row(block.end - 1);
            if gaps.hides(row).is_some() {
                output.view.set_hidden(true);
                continue;
            }
            let top = gaps.top(row, line) + gaps.height(row) * line;
            output
                .view
                .style()
                .set_property("top", &format!("{top}px"))
                .unwrap();
            gaps.spaces.push((row, output.height));
        }
        self.set_gaps(gaps);
        self.report_outputs();
    }

    /// Tells the host which run each chunk shows, so an editor opened later can show it again.
    fn report_outputs(&mut self) {
        let chunks: Vec<_> = self
            .outputs
            .list
            .iter()
            .map(|output| {
                let start = self.source.byte(output.at as u32);
                let block = self.source.block(start).filter(|b| b.start == start);
                let text = block.map(|block| self.source.chunk(block));
                let run = output.shows.as_ref().or(output.pending.as_ref());
                let same = text.is_some() && text == run.map(|run| run.code.as_str());
                Kept {
                    at: output.at,
                    same,
                    text: text.filter(|_| !same).map(str::to_owned),
                    folded: output.folded,
                    shows: output.shows.as_ref().and_then(|run| run.command),
                    pending: output.pending.as_ref().and_then(|run| run.command),
                }
            })
            .collect();
        let mut hash = std::hash::DefaultHasher::new();
        chunks.hash(&mut hash);
        let hash = if chunks.is_empty() { 0 } else { hash.finish() };
        if hash != self.outputs.reported {
            self.outputs.reported = hash;
            // This runs for each edit, and the host can be far away. Send a run's code only once.
            let runs = self.outputs.list.iter_mut();
            let runs = runs.flat_map(|o| [&mut o.shows, &mut o.pending]).flatten();
            let mut codes = Vec::new();
            for run in runs {
                if let Some(id) = run.command.filter(|_| !run.told) {
                    run.told = true;
                    codes.push((id, run.code.as_str()));
                }
            }
            send(Action::Chunks { chunks, codes });
        }
    }

    /// Shows results from an earlier editor of this report. Each needs a chunk with the text it
    /// had then: at the same place, or the only one.
    pub(super) fn restore_outputs(&mut self, chunks: Vec<Restored>) {
        for chunk in chunks {
            let same = |byte: &usize| {
                let block = self.source.block(*byte).filter(|b| b.start == *byte);
                block.is_some_and(|b| self.source.chunk(b) == chunk.text)
            };
            let there = Some(self.source.byte(chunk.at as u32)).filter(same);
            let only = || {
                let whole = 0..self.source.text.len();
                let mut every = self.source.chunk_starts(whole).filter(same);
                every.next().filter(|_| every.next().is_none())
            };
            let Some(byte) = there.or_else(only) else {
                continue;
            };
            let at = self.source.offset(byte);
            if self.outputs.list.iter().any(|output| output.at == at) {
                continue;
            }
            let session = self.session.clone();
            let run = |(id, code): (u32, String)| Run {
                command: Some(id),
                session: session.clone(),
                code,
                told: true,
            };
            self.chunk_started(byte, None);
            let Some(output) = self.outputs.list.iter_mut().find(|o| o.at == at) else {
                continue;
            };
            output.pending = chunk.pending.map(run);
            if let (Some(shows), Some(result)) = (chunk.shows, chunk.result) {
                output.shows = Some(run(shows));
                output.fill(result);
                output.folded = chunk.folded;
                output.draw();
            }
        }
        self.place_rows();
        self.draw_source();
        self.publish_selection(assistance::selection());
        self.draw_next_plot();
    }

    pub(super) fn resize_outputs(&mut self) {
        let mut changed = false;
        for output in &mut self.outputs.list {
            if output.height > 0 && !output.view.hidden() {
                let height = output.measure();
                changed |= height != output.height;
                output.height = height;
            }
        }
        if changed {
            self.place_rows();
        }
    }

    // Scrolls results into view while the chunk's first line stays visible.
    fn show_output(&mut self, at: usize) {
        let Some(output) = self.outputs.list.iter().find(|o| o.at == at) else {
            return;
        };
        if output.view.hidden() {
            return;
        }
        let bottom = output.view.offset_top() + output.height;
        let row = self.source.row(self.source.byte(at as u32));
        self.reveal(self.gaps().top(row, assistance::line_height()), bottom);
    }

    /// Shows one result in this window, or a newer run of the same chunk.
    pub(super) fn popout(&mut self, result: Results, session: String) {
        // Without a session nothing draws.
        self.session = if result.ended {
            String::new()
        } else {
            session.clone()
        };
        self.ready = true;
        let layer = el("chunk-outputs");
        if !self.outputs.list.is_empty() {
            el("output-status").set_text_content(Some(&format!("Result of command {}", result.id)));
        }
        let focused = layer.query_selector(":focus").unwrap().is_some();
        layer.set_inner_html("");
        self.outputs.list.clear();
        self.outputs.drawing = false;
        self.outputs.again = false;
        let view = layer.owner_document().unwrap();
        let view = view.create_element("section").unwrap();
        layer.append_child(&view).unwrap();
        let mut output = Output::new(view.unchecked_into(), 0, None);
        output.shows = Some(Run {
            command: Some(result.id),
            session,
            code: String::new(),
            told: true,
        });
        output.fill(result);
        if output.console() + output.plots.len() == 0 {
            layer.set_inner_html(
                "<div class=empty><strong>No output</strong>\
                 <span>The last run of this chunk printed nothing.</span></div>",
            );
        }
        output.draw();
        self.outputs.list.push(output);
        if focused {
            layer.focus().unwrap();
        }
        self.draw_next_plot();
    }

    // Draws the plot in view again after a new size. The last image stays.
    fn redraw_alone(&mut self) {
        self.outputs.again = self.outputs.drawing;
        for output in &mut self.outputs.list {
            let live = output
                .shows
                .as_ref()
                .is_some_and(|run| run.session == self.session);
            if live && let Some(i) = output.shown.checked_sub(output.console()) {
                output.plots[i].colors = None;
                // It may fit now.
                if output.plots[i].error.take().is_some() {
                    output.redraw(i);
                }
            }
        }
        self.draw_next_plot();
    }

    pub(super) fn recolor_outputs(&mut self, colors: Option<[u32; 2]>) {
        self.outputs.colors = colors;
        if self.outputs.alone {
            self.redraw_alone();
        } else {
            self.draw_next_plot();
        }
    }

    // The visible plot of each chunk first, then the thumbnails.
    pub(super) fn draw_next_plot(&mut self) {
        if self.outputs.drawing || !self.ready || self.queue.is_some() || self.submitted.is_some() {
            return;
        }
        let colors = self.outputs.colors;
        let next = |visible: bool| {
            self.outputs.list.iter().find_map(|output| {
                let run = output
                    .shows
                    .as_ref()
                    .filter(|r| r.session == self.session)?;
                let console = output.console();
                output
                    .plots
                    .iter()
                    .enumerate()
                    .find(|(i, plot)| {
                        plot.error.is_none()
                            && (plot.url.is_none() || plot.colors != colors)
                            && (!visible || i + console == output.shown)
                    })
                    .map(|(_, plot)| (run.command, &plot.id))
            })
        };
        let Some((Some(id), plot)) = next(true).or_else(|| next(false)) else {
            return;
        };
        let ratio = web_sys::window().unwrap().device_pixel_ratio();
        // knitr's default figure is 7 × 5 inches.
        let layer = el("chunk-outputs");
        let shown = layer
            .query_selector(".output-plot")
            .unwrap()
            .filter(|_| self.outputs.alone);
        let width = match shown {
            // The styles fit it to the window. R cannot draw its margins in a very small one.
            Some(plot) => f64::from(plot.client_width()).max(280.0),
            None => f64::from(layer.client_width() - 24).clamp(140.0, 672.0),
        };
        send(Action::ChunkPlot {
            id,
            plot,
            session: &self.session,
            width: (width * ratio).round() as u32,
            height: (width * 5.0 / 7.0 * ratio).round() as u32,
            scale: ratio,
            colors,
        });
        self.outputs.drawing = true;
    }

    pub(super) fn chunk_plot(&mut self, reply: Drawn) {
        self.outputs.drawing = false;
        let colors = reply.colors;
        let mut url = reply.png;
        if let Some(output) = self.outputs.list.iter_mut().find(|o| {
            o.shows
                .as_ref()
                .is_some_and(|r| r.command == Some(reply.id))
        }) && let Some(i) = output.plots.iter().position(|p| p.id == reply.plot)
        {
            let plot = &mut output.plots[i];
            if url.is_some() {
                plot.release();
                plot.url = url.take();
                plot.colors = colors;
            } else if !reply.busy {
                plot.error = Some(reply.error.unwrap_or_default());
            }
            if !reply.busy {
                output.redraw(i);
                if !self.outputs.alone {
                    self.place_rows();
                }
            }
        }
        if let Some(url) = url {
            let _ = web_sys::Url::revoke_object_url(&url);
        }
        let again = std::mem::take(&mut self.outputs.again);
        // A busy R draws again when it is ready.
        if !reply.busy {
            if again {
                self.redraw_alone();
            } else {
                self.draw_next_plot();
            }
        }
    }

    // The results a command of the Chunk menu changes. A run without a result keeps its place.
    fn output_targets(&self, action: &str) -> impl Fn(&Output) -> bool + use<> {
        let block = self.source.block(self.source.byte(assistance::head()));
        let here = block.map(|block| self.source.offset(block.start));
        let action = action.to_owned();
        move |output| match action.as_str() {
            "expand" => output.folded,
            "collapse" => !output.folded && output.height > 0,
            // A run that printed nothing shows nothing to clear, and Copilot can still find it.
            _ if output.pending.is_some() || output.height == 0 => false,
            "clear" => Some(output.at) == here,
            _ => true,
        }
    }

    /// Opens the Chunk menu with only the output commands that would change something.
    pub(super) fn offer_outputs(&self) {
        let items = el("chunk-menu")
            .query_selector_all("[data-outputs]")
            .unwrap();
        for item in (0..items.length()).filter_map(|i| items.get(i)) {
            let item = item.unchecked_into::<web_sys::Element>();
            let target = self.output_targets(&item.get_attribute("data-outputs").unwrap());
            let idle = !self.outputs.list.iter().any(target);
            item.toggle_attribute_with_force("disabled", idle).unwrap();
        }
    }

    pub(super) fn change_outputs(&mut self, action: &str) {
        let target = self.output_targets(action);
        let clear = action.starts_with("clear");
        self.outputs.list.retain_mut(|output| {
            if !target(output) {
                return true;
            }
            if clear {
                output.view.remove();
            } else {
                output.folded = !output.folded;
                output.draw();
            }
            !clear
        });
        self.place_rows();
        self.publish_selection(assistance::selection());
        self.draw_next_plot();
    }

    fn output_action(&mut self, view: &HtmlElement, action: &str) {
        let Some(index) = self.outputs.list.iter().position(|o| o.view == *view) else {
            return;
        };
        let output = &mut self.outputs.list[index];
        if self.outputs.alone {
            if let Ok(shown) = action.parse() {
                output.shown = shown;
                output.draw();
                output.focus(action);
                self.redraw_alone();
            }
            return;
        }
        if action == "window" {
            if let Some(id) = output.shows.as_ref().and_then(|run| run.command) {
                send(Action::Popout { id });
            }
            return;
        }
        if action == "clear" {
            if output.pending.is_some() {
                return;
            }
            output.view.remove();
            self.outputs.list.remove(index);
            focus("script");
        } else {
            if action == "fold" {
                output.folded = !output.folded;
            } else if let Ok(shown) = action.parse() {
                output.shown = shown;
            }
            output.draw();
            output.focus(action);
        }
        self.place_rows();
        self.publish_selection(assistance::selection());
        self.draw_next_plot();
    }
}

impl Output {
    fn fill(&mut self, result: Results) {
        self.text = result.output;
        self.marks = result.marks;
        self.error = result.error;
        self.folded = false;
        self.plots = result
            .plots
            .into_iter()
            .map(|id| Plot {
                id,
                url: None,
                colors: None,
                error: result.ended.then(|| {
                    "R has ended since, and the plot with it. Run the chunk again.".into()
                }),
            })
            .collect();
        // An error matters most, then the newest plot.
        self.shown = if self.error.is_some() {
            0
        } else {
            (self.console() + self.plots.len()).saturating_sub(1)
        };
    }

    fn focus(&self, action: &str) {
        if let Ok(Some(button)) = self
            .view
            .query_selector(&format!("[data-output='{action}']"))
        {
            let _ = button.unchecked_into::<HtmlElement>().focus();
        }
    }
}

/// What a run gave: the complete text, the error and the IDs of its plots.
#[derive(Deserialize)]
pub(super) struct Results {
    id: u32,
    output: String,
    #[serde(default)]
    marks: Vec<Mark>,
    error: Option<String>,
    plots: Vec<String>,
    // Its R session is gone, and with it the plots.
    #[serde(default)]
    ended: bool,
}

/// A chunk with a run. The host keeps it while no editor shows the report.
#[derive(Hash, Serialize)]
pub(super) struct Kept {
    at: usize,
    // It reads as it did in the run shown, or else in the pending one.
    same: bool,
    // What it reads now if not. Neither while a fence is broken.
    text: Option<String>,
    folded: bool,
    // Commands. The code of each follows once.
    shows: Option<u32>,
    pending: Option<u32>,
}

#[derive(Deserialize)]
pub(super) struct Restored {
    at: usize,
    text: String,
    folded: bool,
    // The command and the whole chunk as it ran.
    shows: Option<(u32, String)>,
    pending: Option<(u32, String)>,
    result: Option<Results>,
}

#[derive(Deserialize)]
pub(super) struct Drawn {
    id: u32,
    plot: String,
    png: Option<String>,
    colors: Option<[u32; 2]>,
    error: Option<String>,
    #[serde(default)]
    busy: bool,
}

/// A window with one result has no report around it.
pub(super) fn mount_alone() {
    UI.with_borrow_mut(|ui| ui.outputs.alone = true);
    listen_buttons();
}

fn listen_buttons() {
    let layer = el("chunk-outputs");
    listen(&layer, "click", |e: MouseEvent| {
        let target = e.target().unwrap().unchecked_into::<web_sys::Element>();
        let Some(button) = target.closest("[data-output]").unwrap() else {
            return;
        };
        let action = button.get_attribute("data-output").unwrap();
        let view: HtmlElement = button.closest("section").unwrap().unwrap().unchecked_into();
        UI.with_borrow_mut(|ui| ui.output_action(&view, &action));
    });
}

pub(super) fn mount() {
    listen_buttons();
    let layer = el("chunk-outputs");
    // Results lie above the text field. Scroll the report once their own text is at its end.
    listen(&layer, "wheel", |e: web_sys::WheelEvent| {
        let target = e.target().unwrap().unchecked_into::<web_sys::Element>();
        // Sideways scrolling and zoom keep their native meaning.
        if e.ctrl_key() || e.shift_key() || e.delta_x().abs() > e.delta_y().abs() {
            return;
        }
        let down = e.delta_y() > 0.0;
        if let Some(text) = target.closest(".output-text").unwrap() {
            let end = text.scroll_height() - text.client_height();
            if if down {
                text.scroll_top() < end - 1
            } else {
                text.scroll_top() > 0
            } {
                return;
            }
        }
        let sheet = el("source-sheet");
        let lines = if e.delta_mode() == 1 {
            f64::from(assistance::line_height())
        } else {
            1.0
        };
        sheet.set_scroll_top(sheet.scroll_top() + (e.delta_y() * lines) as i32);
        e.prevent_default();
    });
}
