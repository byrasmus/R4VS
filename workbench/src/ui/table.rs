// Data Viewer table model, windowing and rendering.
use super::*;

// These sizes match the table rules in workbench.css and table_window in session.R.
pub(super) const ROW_HEIGHT: usize = 24;
pub(super) const HEADER_HEIGHT: usize = 78;
// Horizontal window offsets must remain stable even for columns outside the loaded slice.
pub(super) const COLUMN_WIDTH: usize = 88;
const WINDOW_ROWS: usize = 100;
pub(super) const WINDOW_COLS: usize = 30;

#[derive(Deserialize)]
pub(super) struct Column {
    pub(super) shape: String,
    pub(super) name: String,
    pub(super) kind: String,
    cells: Vec<Option<String>>,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Filter {
    pub(super) col: usize,
    pub(super) name: String,
    pub(super) min: Option<f64>,
    pub(super) max: Option<f64>,
    pub(super) text: String,
    pub(super) values: Vec<String>,
    pub(super) missing: Option<bool>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) exclude: bool,
}

#[derive(Deserialize)]
pub(super) struct Facet {
    pub(super) col: usize,
    pub(super) rows: usize,
    pub(super) missing: usize,
    pub(super) distinct: usize,
    pub(super) values: Vec<(String, usize)>,
    pub(super) bins: Vec<Bin>,
    #[serde(default)]
    pub(super) stats: Option<ColumnStats>,
}

// R's own statistics for the rows the table shows. R has no spread for a single value.
#[derive(Deserialize)]
pub(super) struct ColumnStats {
    pub(super) distinct: usize,
    pub(super) min: Option<f64>,
    pub(super) median: Option<f64>,
    pub(super) mean: Option<f64>,
    pub(super) max: Option<f64>,
    pub(super) sd: Option<f64>,
}

#[derive(Deserialize)]
pub(super) struct Bin {
    pub(super) count: usize,
    pub(super) min: f64,
    pub(super) max: f64,
}

// One window of the table R is viewing.
#[derive(Deserialize)]
pub(super) struct Table {
    pub(super) facet: Option<Facet>,
    open: bool,
    automatic: bool,
    pub(super) title: String,
    pub(super) total: usize,
    pub(super) rows: usize,
    #[serde(default, rename = "filterCode")]
    pub(super) filter_code: Option<String>,
    pub(super) cols: usize,
    row: usize,
    pub(super) col: usize,
    pub(super) names: Vec<String>,
    pub(super) columns: Vec<Column>,
    // Columns the user hid from view. R, filters and sharing still have them.
    #[serde(skip)]
    pub(super) hidden: std::collections::BTreeSet<usize>,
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

    pub(super) fn column_left(&self, column: usize, origin: usize) -> usize {
        if self.cols > WINDOW_COLS {
            column.saturating_sub(origin) * COLUMN_WIDTH
        } else {
            (self.col..column).map(|i| self.column_width(i)).sum()
        }
    }

    pub(super) fn name_width(&self) -> usize {
        if self.automatic {
            (self.total.to_string().len() * 7 + 16).max(34)
        } else {
            116
        }
    }

    pub(super) fn loaded_rows(&self) -> Range<usize> {
        self.row..self.row + self.names.len()
    }
    pub(super) fn loaded_cols(&self) -> Range<usize> {
        self.col..self.col + self.columns.len()
    }
}

fn visible(origin: usize, offset: usize, length: usize, unit: usize) -> Range<usize> {
    origin + offset / unit..origin + (offset + length).div_ceil(unit)
}

impl Ui {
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
    pub(super) fn load_table(&mut self) {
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

    pub(super) fn reload_table_from_top(&mut self) {
        self.painted_rows = 0..0;
        self.clear_cell_selection();
        el("reset-data").set_hidden(false);
        self.vertical = Default::default();
        el("grid").set_scroll_top(0);
        self.stale = true;
        el("data-size").set_inner_text("Waiting for R…");
        self.load_table();
    }

    pub(super) fn sort_by(&mut self, column: usize) {
        self.sort = match self.sort {
            Some((current, false)) if current == column => Some((column, true)),
            Some((current, true)) if current == column => None,
            _ => Some((column, false)),
        };
        self.reload_table_from_top();
    }

    pub(super) fn receive_table(
        &mut self,
        mut table: Table,
        generation: Option<u32>,
        failed: bool,
    ) {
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
        let height = crate::ScrollTrack::extent(table.rows, ROW_HEIGHT) + HEADER_HEIGHT;
        let width = table.name_width()
            + if table.cols <= WINDOW_COLS {
                table.column_left(table.loaded_cols().end, 0)
            } else {
                crate::ScrollTrack::extent(table.cols, COLUMN_WIDTH)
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

    pub(super) fn table_error(&mut self, error: &str) {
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

    pub(super) fn scroll_table(&mut self) {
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
}
