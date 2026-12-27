use super::*;

// The columns one query summarises, so a waiting scroll request is never far behind.
const HEADER_BATCH: usize = 6;
// More levels than this say nothing as bars. The header then shows only their number.
const LEVEL_BARS: usize = 20;

// JavaScript owns the shortest text of a number, so 1e300 does not print 300 digits.
fn number(value: f64) -> String {
    web_sys::js_sys::Number::from(value)
        .to_string_with_radix(10)
        .map_or_else(|_| value.to_string(), String::from)
}

fn bound_type(shape: &str) -> (&'static str, f64) {
    // HTML date inputs use milliseconds. R dates use days and wall times use seconds.
    match shape {
        "date" => ("date", 86_400_000.0),
        "time" => ("datetime-local", 1000.0),
        _ => ("number", 1.0),
    }
}

// The wall clock of an R date or time, written as HTML writes it.
fn moment(value: f64, shape: &str) -> Option<String> {
    let (kind, scale) = bound_type(shape);
    let date = web_sys::js_sys::Date::new(&(value * scale).into());
    if !date.get_time().is_finite() {
        return None;
    }
    let iso = date.to_iso_string().as_string()?;
    if kind == "date" {
        return iso.split('T').next().map(str::to_owned);
    }
    let local = iso.strip_suffix('Z')?;
    let local = local.strip_suffix(".000").unwrap_or(local);
    Some(local.strip_suffix(":00").unwrap_or(local).to_owned())
}

fn bound_text(value: f64, shape: &str) -> String {
    match shape {
        "date" | "time" => moment(value, shape).map(|text| text.replace('T', " ")),
        _ => None,
    }
    .unwrap_or_else(|| number(value))
}

fn count_text(count: usize, one: &str) -> String {
    format!("{count} {one}{}", if count == 1 { "" } else { "s" })
}

impl Filter {
    // Each part is a relation and its value, so a chip can dim the relation.
    fn criteria(&self, shape: &str) -> Vec<(&'static str, String)> {
        let mut parts = Vec::new();
        if self.exclude {
            parts.push(("not", String::new()));
        }
        match (self.min, self.max) {
            (Some(min), Some(max)) => parts.push((
                "",
                format!("{} – {}", bound_text(min, shape), bound_text(max, shape)),
            )),
            (Some(min), None) => parts.push(("≥", bound_text(min, shape))),
            (None, Some(max)) => parts.push(("≤", bound_text(max, shape))),
            (None, None) => {}
        }
        if !self.text.is_empty() {
            parts.push(("contains", self.text.clone()));
        }
        if !self.values.is_empty() {
            let shown = |v: &String| {
                if v.is_empty() {
                    "(empty)".to_owned()
                } else {
                    v.clone()
                }
            };
            let values: Vec<_> = self.values.iter().map(shown).collect();
            parts.push(("is", values.join(", ")));
        }
        if let Some(only) = self.missing {
            parts.push((if only { "is" } else { "is not" }, "NA".to_owned()));
        }
        parts
    }

    fn criterion(&self, shape: &str) -> String {
        let parts: Vec<_> = self
            .criteria(shape)
            .into_iter()
            .flat_map(|(relation, value)| [relation.to_owned(), value])
            .filter(|part| !part.is_empty())
            .collect();
        parts.join(" ")
    }

    fn is_empty(&self) -> bool {
        self.min.is_none()
            && self.max.is_none()
            && self.text.is_empty()
            && self.values.is_empty()
            && self.missing.is_none()
    }
}

// Replacing a text node on every scroll invalidates ancestor selectors in the workbench.
pub(super) fn label(id: &str, text: &str) {
    let element = el(id);
    if let Some(node) = element.first_child() {
        if node.node_value().as_deref() != Some(text) {
            node.set_node_value(Some(text));
        }
    } else {
        element.set_text_content(Some(text));
    }
}

// Bars of one summary in a box that is `height` high and one unit wide per bar.
fn bars(counts: &[usize], height: f64, picked: impl Fn(usize) -> bool) -> String {
    let peak = counts.iter().copied().max().unwrap_or(1).max(1) as f64;
    let mut html = String::new();
    for (i, &count) in counts.iter().enumerate().filter(|(_, count)| **count > 0) {
        let h = (count as f64 / peak * height).max(1.5);
        write!(
            html,
            "<rect x='{i}.06' y='{:.2}' width='.88' height='{h:.2}'{}/>",
            height - h,
            if picked(i) { " class='on'" } else { "" }
        )
        .unwrap();
    }
    html
}

impl Facet {
    fn counts(&self) -> Vec<usize> {
        if self.bins.is_empty() {
            self.values.iter().map(|(_, count)| *count).collect()
        } else {
            self.bins.iter().map(|bin| bin.count).collect()
        }
    }

    // The smallest and largest value. An empty bin has no endpoints of its own.
    fn span(&self) -> Option<(f64, f64)> {
        let full = || self.bins.iter().filter(|bin| bin.count > 0);
        Some((full().next()?.min, full().next_back()?.max))
    }

    fn header(&self, shape: &str) -> String {
        let counts = self.counts();
        let shown = !self.bins.is_empty() || self.distinct <= LEVEL_BARS;
        let mut range = match self.span() {
            Some((min, max)) if min == max => bound_text(min, shape),
            Some((min, max)) => {
                format!("{} – {}", bound_text(min, shape), bound_text(max, shape))
            }
            None if self.distinct == 0 => "no values".to_owned(),
            None => format!("{} distinct", self.distinct),
        };
        if self.missing > 0 {
            write!(range, " · {} NA", self.missing).unwrap();
        }
        let range = escape(&range);
        format!(
            "<svg viewBox='0 0 {} 19' preserveAspectRatio='none' aria-hidden='true'>{}</svg><em title='{range}'>{range}</em>",
            counts.len().max(1),
            if shown {
                bars(&counts, 19.0, |_| true)
            } else {
                String::new()
            }
        )
    }
}

impl Table {
    pub(super) fn size(&self) -> String {
        let rows = if self.rows == self.total {
            count_text(self.total, "row")
        } else {
            format!("{} of {}", self.rows, count_text(self.total, "row"))
        };
        format!("{rows} · {}", count_text(self.cols, "column"))
    }

    fn column(&self, col: usize) -> Option<&Column> {
        self.columns.get(col.checked_sub(self.col)?)
    }

    fn shape(&self, col: usize) -> &str {
        self.column(col).map_or("", |column| &column.shape)
    }
}

impl Ui {
    fn first_row(&self) -> usize {
        self.vertical.origin + self.vertical.previous / ROW_HEIGHT
    }

    // What the footer says about the rows on screen and their order.
    pub(super) fn footer(&self) {
        let Some(table) = &self.table else { return };
        label(
            "matching",
            &format!("{} matching · {} total", table.rows, table.total),
        );
        let first = self.first_row().min(table.rows.saturating_sub(1));
        let count = ((el("grid").client_height().max(0) as usize).saturating_sub(HEADER_HEIGHT)
            + self.vertical.previous % ROW_HEIGHT)
            / ROW_HEIGHT;
        let range = if table.rows == 0 {
            "0 rows".to_owned()
        } else {
            format!(
                "Rows {}–{}",
                first + 1,
                (first + count.max(1)).min(table.rows)
            )
        };
        label("range", &range);
        let sorted = match self.sort {
            Some((col, down)) => format!(
                "Sorted by {} {}",
                table
                    .column(col)
                    .map_or_else(|| format!("column {}", col + 1), |c| c.name.clone()),
                if down { "↓" } else { "↑" }
            ),
            None => "Sorted by row order".to_owned(),
        };
        label("sorted", &sorted);
    }

    // ---- Column headers -------------------------------------------------------------------

    // Another filter, search or R command gives other matching rows. The old bars stay until then.
    pub(super) fn headers_changed(&mut self) {
        self.header_state += 1;
        self.header_request = None;
    }

    pub(super) fn filters_changed(&mut self) {
        self.headers_changed();
        self.reload_table_from_top();
    }

    pub(super) fn request_headers(&mut self) {
        if self.loading
            || self.stale
            || !self.ready
            || self.header_request.is_some()
            || el("data").hidden()
        {
            return;
        }
        let Some(table) = &self.table else { return };
        let cols: Vec<usize> = self
            .painted_cols
            .clone()
            .filter(|col| !table.hidden.contains(col))
            .filter(|col| {
                self.headers
                    .get(col)
                    .is_none_or(|(state, _)| *state != self.header_state)
            })
            .take(if self.header_single == Some(self.header_state) {
                1
            } else {
                HEADER_BATCH
            })
            .collect();
        if cols.is_empty() {
            return;
        }
        self.header_id += 1;
        self.header_request = Some(self.header_id);
        self.header_cols.clone_from(&cols);
        send(Action::Summaries {
            request: self.header_id,
            cols: &cols,
            search: &field("data-filter").value(),
            filters: &self.filters,
        });
    }

    pub(super) fn receive_headers(&mut self, request: u32, found: Option<Vec<Facet>>) {
        if self.header_request != Some(request) {
            return;
        }
        self.header_request = None;
        let asked = std::mem::take(&mut self.header_cols);
        let mut found = found.unwrap_or_default();
        if found.is_empty() && asked.len() > 1 {
            // One unreadable column must not hide the others.
            self.header_single = Some(self.header_state);
            self.request_headers();
            return;
        }
        for col in asked {
            let facet = found.iter().position(|facet| facet.col == col);
            let facet = facet.map(|i| found.swap_remove(i));
            self.headers.insert(col, (self.header_state, facet));
            if let Some(cell) = el("cells")
                .query_selector(&format!("th[data-col='{col}'] .summary"))
                .unwrap()
            {
                cell.set_class_name("summary");
                cell.set_inner_html(&self.header_summary(col));
            }
        }
        self.request_headers();
    }

    fn header_summary(&self, col: usize) -> String {
        let shape = self.table.as_ref().map_or("", |table| table.shape(col));
        self.headers
            .get(&col)
            .and_then(|(_, facet)| facet.as_ref())
            .map_or_else(String::new, |facet| facet.header(shape))
    }

    pub(super) fn write_headers(&self, html: &mut String, table: &Table, cols: Range<usize>) {
        for index in cols.filter(|col| !table.hidden.contains(col)) {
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
            let criterion = filter.map_or_else(
                || "Filter".to_owned(),
                |filter| escape(&filter.criterion(&column.shape)),
            );
            let found = self.headers.get(&index);
            let facet = found.and_then(|(_, facet)| facet.as_ref());
            // The bars of another filter stay dimmed until R has counted again.
            let old =
                facet.is_some() && found.is_some_and(|(state, _)| *state != self.header_state);
            write!(
                html,
                "<th scope='col' data-col='{index}' aria-sort='{order}' class='{}'><div>\
                 <button data-index='{index}' aria-label='Sort by {name}' title='Sort by {name}'><b>{name}</b></button>\
                 <button data-filter-col='{index}' aria-label='Filter {name}' title='{name} · {criterion}' aria-pressed='{}'>\
                 <svg><use href='#i-filter'/></svg></button>\
                 <button data-index='{index}' tabindex='-1' aria-hidden='true' class='order'>{arrow}</button></div>\
                 <small>{}</small><span class='summary{}'>{}</span></th>",
                if self.filter_col == Some(index) { "on" } else { "" },
                filter.is_some(),
                escape(&r_type(&column.kind, None)),
                if old { " old" } else { "" },
                facet.map_or_else(String::new, |facet| facet.header(&column.shape))
            )
            .unwrap();
        }
    }

    // ---- The filter form ------------------------------------------------------------------

    fn open_column(&self) -> Option<(usize, &Column)> {
        let col = self.filter_col?;
        Some((col, self.table.as_ref()?.column(col)?))
    }

    // The summary R sent for the open column, if it still belongs to it.
    fn open_facet(&self) -> Option<&Facet> {
        let col = self.filter_col?;
        self.table.as_ref()?.facet.as_ref().filter(|f| f.col == col)
    }

    // Opens the form for a column, or for choosing one, under what the user pressed.
    pub(super) fn open_filter(&mut self, col: Option<usize>, anchor: &HtmlElement) {
        self.show_filter(col, anchor);
        if col.is_some() {
            self.stale = true;
            self.load_table();
        }
        focus(self.first_field());
    }

    pub(super) fn show_filter(&mut self, col: Option<usize>, anchor: &HtmlElement) {
        close_menu("columns-menu", false);
        self.filter_col = col;
        el("filter-form").set_hidden(false);
        el("filter-search").set_hidden(col.is_some());
        field("filter-column").set_value("");
        el("add-filter")
            .set_attribute("aria-expanded", &col.is_none().to_string())
            .unwrap();
        self.filter_columns();
        self.fill_form();
        let pane = el("data").get_bounding_client_rect();
        let rect = anchor.get_bounding_client_rect();
        let width = f64::from(el("filter-form").offset_width());
        let left = (rect.left() - pane.left())
            .min(pane.width() - width - 8.0)
            .max(8.0);
        // Under the whole header, so the column's own bars stay in view.
        let below = anchor
            .closest("th")
            .ok()
            .flatten()
            .map_or(rect.bottom(), |th| th.get_bounding_client_rect().bottom());
        let style = el("filter-form").style();
        let _ = style.set_property("left", &format!("{left}px"));
        let _ = style.set_property("top", &format!("{}px", below - pane.top() + 2.0));
        self.mark_column();
    }

    fn first_field(&self) -> &'static str {
        match self.open_column() {
            None => "filter-column",
            Some((_, column)) if column.shape == "text" => "contains",
            Some(_) => "minimum",
        }
    }

    // Another table or an agent's selection replaces what the form was open for.
    pub(super) fn drop_filter(&mut self) {
        self.filter_col = None;
        el("filter-form").set_hidden(true);
        el("add-filter")
            .set_attribute("aria-expanded", "false")
            .unwrap();
    }

    pub(super) fn close_filter(&mut self, restore: bool) {
        if self.filter_col.is_some() {
            // The shared table keeps no summary of a column nobody has open.
            self.stale = true;
        }
        self.leave_filter(restore);
        if self.stale {
            self.load_table();
        }
    }

    // Closes the form for a caller that reads the table again itself.
    fn leave_filter(&mut self, restore: bool) {
        if el("filter-form").hidden() {
            return;
        }
        let col = self.filter_col;
        self.drop_filter();
        self.mark_column();
        if restore {
            let button = col.and_then(|col| {
                el("cells")
                    .query_selector(&format!("[data-filter-col='{col}']"))
                    .unwrap()
            });
            match button {
                Some(button) => {
                    let _ = button.unchecked_into::<HtmlElement>().focus();
                }
                None => focus("add-filter"),
            }
        }
    }

    fn mark_column(&self) {
        for th in el("cells")
            .query_selector_all("th[data-col]")
            .unwrap()
            .values()
            .into_iter()
            .flatten()
        {
            let th = th.unchecked_into::<web_sys::Element>();
            let col = th.get_attribute("data-col").and_then(|c| c.parse().ok());
            let on = col.is_some() && col == self.filter_col;
            th.class_list().toggle_with_force("on", on).unwrap();
        }
    }

    // The loaded columns whose name contains what is typed.
    fn filter_columns(&self) {
        let Some(table) = &self.table else { return };
        let query = field("filter-column").value().to_lowercase();
        let mut html = String::new();
        for (i, column) in table.columns.iter().enumerate() {
            if self.filter_col.is_none() && column.name.to_lowercase().contains(&query) {
                write!(
                    html,
                    "<button data-choose='{}'><code>{}</code>{}</button>",
                    table.col + i,
                    escape(&r_type(&column.kind, None)),
                    escape(&column.name)
                )
                .unwrap();
            }
        }
        if html.is_empty() && self.filter_col.is_none() {
            html.push_str("<p>No loaded column has that name.</p>");
        }
        el("filter-columns").set_inner_html(&html);
    }

    fn choose_column(&mut self, col: usize) {
        self.filter_col = Some(col);
        if let Some((_, column)) = self.open_column() {
            field("filter-column").set_value(&column.name);
        }
        self.filter_columns();
        self.fill_form();
        self.mark_column();
        self.stale = true;
        self.load_table();
        focus(self.first_field());
    }

    // Shows the column's current filter. What the user picks next stays here until it is applied.
    fn fill_form(&mut self) {
        let open = self.open_column().map(|(col, column)| {
            let filter = self
                .filters
                .iter()
                .find(|f| f.col == col && f.name == column.name);
            label("filter-name", &column.name);
            let text = column.shape == "text";
            el("filter-range").set_hidden(text);
            field("contains").set_hidden(!text);
            for (id, value) in [
                ("minimum", filter.and_then(|f| f.min)),
                ("maximum", filter.and_then(|f| f.max)),
            ] {
                set_bound(id, value, &column.shape);
            }
            field("contains").set_value(filter.map_or("", |f| &f.text));
            select_box("missing").set_value(match filter.and_then(|f| f.missing) {
                Some(true) => "yes",
                Some(false) => "no",
                None => "",
            });
            el("remove-filter").set_hidden(filter.is_none());
            filter.map(|f| f.values.clone()).unwrap_or_default()
        });
        el("filter-body").set_hidden(open.is_none());
        self.filter_pick = open.unwrap_or_default();
        el("filter-error").set_hidden(true);
        self.draw_filter();
    }

    fn draft(&self) -> Option<Filter> {
        let (col, column) = self.open_column()?;
        Some(Filter {
            col,
            name: column.name.clone(),
            min: read_bound("minimum", &column.shape),
            max: read_bound("maximum", &column.shape),
            text: field("contains").value(),
            values: self.filter_pick.clone(),
            missing: match select_box("missing").value().as_str() {
                "yes" => Some(true),
                "no" => Some(false),
                _ => None,
            },
            exclude: false,
        })
    }

    // Draws the open column's statistics, distribution and the part the form selects.
    pub(super) fn draw_filter(&self) {
        let (Some((_, column)), Some(draft)) = (self.open_column(), self.draft()) else {
            return;
        };
        let kind = escape(&r_type(&column.kind, None));
        let Some(facet) = self.open_facet() else {
            el("filter-kind").set_inner_html(&format!("{kind} · loading…"));
            el("filter-stats").set_hidden(true);
            el("distribution").set_text_content(None);
            el("filter-axis").set_hidden(true);
            label("filter-count", " ");
            return;
        };
        let distinct = facet.stats.as_ref().map_or(facet.distinct, |s| s.distinct);
        let distinct = (distinct > 0).then(|| format!(" · {distinct} distinct"));
        el("filter-kind").set_inner_html(&format!(
            "{kind}{} · {} NA",
            distinct.unwrap_or_default(),
            facet.missing
        ));
        el("filter-stats").set_hidden(facet.stats.is_none());
        if let Some(stats) = &facet.stats {
            let mut html = String::new();
            for (name, value) in [
                ("min", stats.min),
                ("median", stats.median),
                ("mean", stats.mean),
                ("max", stats.max),
                ("sd", stats.sd),
            ] {
                let full = value.map_or_else(|| "NA".to_owned(), number);
                let short = value
                    .and_then(|v| web_sys::js_sys::Number::from(v).to_precision(5).ok())
                    .and_then(|text| String::from(text).parse().ok())
                    .map_or_else(|| "NA".to_owned(), number);
                write!(
                    html,
                    "<div title='{full}'><dt>{name}</dt><dd>{short}</dd></div>"
                )
                .unwrap();
            }
            el("filter-stats").set_inner_html(&html);
        }
        let counts = facet.counts();
        let axis = el("filter-axis");
        let chart = el("distribution");
        if let Some((low, high)) = facet.span() {
            let inside = |i: usize| {
                let bin = &facet.bins[i];
                draft.min.is_none_or(|min| bin.max >= min)
                    && draft.max.is_none_or(|max| bin.min <= max)
            };
            chart.set_attribute("class", "bars").unwrap();
            chart.set_inner_html(&format!(
                "<svg viewBox='0 0 {} 64' preserveAspectRatio='none'>{}</svg>",
                counts.len(),
                bars(&counts, 64.0, inside)
            ));
            axis.set_hidden(false);
            label("axis-low", &bound_text(low, &column.shape));
            label("axis-high", &bound_text(high, &column.shape));
        } else {
            axis.set_hidden(true);
            chart.set_attribute("class", "levels").unwrap();
            let peak = counts.iter().copied().max().unwrap_or(1).max(1);
            let query = draft.text.to_lowercase();
            let mut html = String::new();
            for (i, (value, count)) in facet.values.iter().enumerate() {
                let picked = draft.values.contains(value);
                if !picked && !value.to_lowercase().contains(&query) {
                    continue;
                }
                let name = if value.is_empty() {
                    "(empty)".to_owned()
                } else {
                    escape(value)
                };
                write!(
                    html,
                    "<button data-pick='{i}' role='checkbox' aria-checked='{picked}'><i></i><span title='{name}'>{name}</span>\
                     <svg viewBox='0 0 60 5' aria-hidden='true'><rect x='{:.1}' width='{1:.1}' height='5' rx='2.5'/></svg><small>{count}</small></button>",
                    60.0 - 60.0 * *count as f64 / peak as f64,
                    60.0 * *count as f64 / peak as f64,
                )
                .unwrap();
            }
            chart.set_inner_html(&html);
        }
        self.filter_count(facet, &draft);
    }

    // The rows the form would keep, counted from the summary R already sent.
    fn filter_count(&self, facet: &Facet, draft: &Filter) {
        let total = facet.rows;
        let (count, exact) = if draft.is_empty() || !draft.text.is_empty() {
            (None, true)
        } else if draft.missing == Some(true) {
            (Some(facet.missing), true)
        } else if draft.missing == Some(false)
            && draft.values.is_empty()
            && draft.min.is_none()
            && draft.max.is_none()
        {
            (Some(total - facet.missing), true)
        } else if !draft.values.is_empty() {
            let picked = |(value, _): &&(String, usize)| draft.values.contains(value);
            let count = facet.values.iter().filter(picked).map(|(_, n)| n).sum();
            (Some(count), true)
        } else {
            let mut exact = true;
            let mut count = 0;
            for bin in facet.bins.iter().filter(|bin| bin.count > 0) {
                let above = draft.min.is_none_or(|min| bin.min >= min);
                let below = draft.max.is_none_or(|max| bin.max <= max);
                if above && below {
                    count += bin.count;
                } else if draft.min.is_none_or(|min| bin.max >= min)
                    && draft.max.is_none_or(|max| bin.min <= max)
                {
                    exact = false;
                    count += bin.count;
                }
            }
            (Some(count), exact)
        };
        // Part of a bar can lie outside the range. Its rows are counted, so this is a ceiling.
        let text = count.map_or_else(
            || count_text(total, "row"),
            |count| format!("{}{count} of {total} rows", if exact { "" } else { "≤ " }),
        );
        label("filter-count", &text);
        let apply = match (draft.is_empty(), draft.min, draft.max) {
            (true, ..) => "Filter".to_owned(),
            (_, Some(min), Some(max)) => {
                let shape = self.open_column().map_or("", |(_, c)| &c.shape);
                format!(
                    "Filter {}–{}",
                    bound_text(min, shape),
                    bound_text(max, shape)
                )
            }
            _ => "Filter".to_owned(),
        };
        label("apply-label", &apply);
        for id in ["apply-filter", "exclude-filter"] {
            disabled(id, draft.is_empty());
        }
    }

    pub(super) fn apply_filter(&mut self, exclude: bool) {
        let Some(mut filter) = self.draft() else {
            return;
        };
        if filter.is_empty()
            || !field("minimum").report_validity()
            || !field("maximum").report_validity()
        {
            return;
        }
        if filter.min.zip(filter.max).is_some_and(|(lo, hi)| lo > hi) {
            label("filter-error", "From must be at most To.");
            el("filter-error").set_hidden(false);
            return;
        }
        filter.exclude = exclude;
        self.filters.retain(|f| f.col != filter.col);
        self.filters.push(filter);
        self.leave_filter(true);
        self.filters_changed();
    }

    pub(super) fn remove_filter(&mut self, col: usize) {
        self.filters.retain(|f| f.col != col);
        self.filters_changed();
    }

    // Selects the bars between two places on the distribution.
    fn drag_range(&self, from: f64, to: f64) {
        let (Some((_, column)), Some(facet)) = (self.open_column(), self.open_facet()) else {
            return;
        };
        let count = facet.bins.len();
        if count == 0 {
            return;
        }
        let at = |x: f64| ((x.clamp(0.0, 1.0) * count as f64) as usize).min(count - 1);
        let (first, last) = (at(from.min(to)), at(from.max(to)));
        let mut hit = facet.bins[first..=last].iter().filter(|bin| bin.count > 0);
        let Some(low) = hit.next() else { return };
        let high = hit.next_back().unwrap_or(low);
        set_bound("minimum", Some(low.min), &column.shape);
        set_bound("maximum", Some(high.max), &column.shape);
        self.draw_filter();
    }

    // ---- Chips and columns ------------------------------------------------------------------

    pub(super) fn controls(&mut self, changed: bool) {
        let Some(table) = &self.table else { return };
        let mut chips = String::new();
        for f in &self.filters {
            let shape = table.shape(f.col);
            let name = escape(&f.name);
            write!(
                chips,
                "<button data-remove='{}' title='Remove {name} {}'><b>{name}</b>",
                f.col,
                escape(&f.criterion(shape))
            )
            .unwrap();
            for (relation, value) in f.criteria(shape) {
                write!(chips, "<i>{relation}</i><span>{}</span>", escape(&value)).unwrap();
            }
            chips.push_str("<svg><use href='#i-close'/></svg></button>");
        }
        el("filters").set_inner_html(&chips);
        let clean = self.filters.is_empty()
            && field("data-filter").value().is_empty()
            && self.sort.is_none();
        el("reset-data").set_hidden(clean);
        for id in ["add-filter", "columns"] {
            disabled(id, table.columns.is_empty());
        }
        label(
            "columns-label",
            &format!("Columns {}/{}", table.cols - table.hidden.len(), table.cols),
        );
        if changed && !el("columns-menu").hidden() {
            self.column_menu();
        }
        if changed && self.filter_col.is_some() && self.open_column().is_none() {
            self.drop_filter();
        }
        if !self.stale {
            self.draw_filter();
        }
    }

    fn column_menu(&self) {
        let Some(table) = &self.table else { return };
        let query = field("column-search").value().to_lowercase();
        // A table wider than one window scrolls by equal columns, so its columns cannot be hidden.
        let hides = table.cols <= WINDOW_COLS;
        let mut html = String::new();
        for (i, column) in table.columns.iter().enumerate() {
            if !column.name.to_lowercase().contains(&query) {
                continue;
            }
            let col = table.col + i;
            let name = escape(&column.name);
            let shown = !table.hidden.contains(&col);
            html.push_str("<div>");
            if hides {
                write!(
                    html,
                    "<button data-show='{col}' role='menuitemcheckbox' aria-checked='{shown}' aria-label='Show {name}'><i></i></button>"
                )
                .unwrap();
            }
            write!(
                html,
                "<button data-jump='{col}' role='menuitem' title='Go to {name}'{}><span>{name}</span><small>{}</small></button></div>",
                if shown { "" } else { " disabled" },
                escape(&r_type(&column.kind, None))
            )
            .unwrap();
        }
        if html.is_empty() {
            html.push_str("<p>No loaded column has that name.</p>");
        }
        el("column-list").set_inner_html(&html);
    }

    fn toggle_column(&mut self, col: usize) {
        let Some(table) = &mut self.table else { return };
        if !table.hidden.remove(&col) {
            // One column stays, so the table never looks empty.
            if table.hidden.len() + 1 >= table.cols {
                return;
            }
            table.hidden.insert(col);
        }
        let width = table.name_width() + table.column_left(table.loaded_cols().end, 0);
        el("sheet")
            .style()
            .set_property("width", &format!("{width}px"))
            .unwrap();
        self.painted_rows = 0..0;
        self.painted_cols = 0..0;
        self.controls(false);
        self.column_menu();
        if let Some(button) = el("column-list")
            .query_selector(&format!("[data-show='{col}']"))
            .unwrap()
        {
            let _ = button.unchecked_into::<HtmlElement>().focus();
        }
        self.scroll_table();
    }

    fn jump_to(&mut self, col: usize) {
        let Some(table) = &self.table else { return };
        let grid = el("grid");
        let left = if table.cols > WINDOW_COLS {
            let width = (grid.client_width() as usize).saturating_sub(table.name_width());
            self.horizontal.seek(col, width, COLUMN_WIDTH, table.cols)
        } else {
            table.column_left(col, 0)
        };
        grid.set_scroll_left(left as i32);
        self.painted_cols = 0..0;
        self.scroll_table();
        focus("grid");
    }

    pub(super) fn data_exported(&mut self, busy: bool, message: Option<&str>, error: Option<&str>) {
        self.exporting_data = busy;
        let can_export = self.table.is_some() && !self.loading && !self.stale && !busy;
        disabled("export-data", !can_export);
        if busy {
            el("data-error").set_hidden(true);
            label("data-size", "Exporting…");
            return;
        }
        if let Some(err) = error {
            el("data-error").set_inner_text(err);
            el("data-error").set_hidden(false);
        } else {
            el("data-error").set_hidden(true);
        }
        if let Some(msg) = message {
            label("data-size", msg);
            el("data-size").set_title(msg);
        } else if let Some(table) = &self.table {
            let size = table.size();
            label("data-size", &size);
            el("data-size").set_title(&size);
        }
    }

    pub(super) fn apply_cell_selection(&self) {
        let cells = el("cells");
        for node in cells
            .query_selector_all(".selected, .selected-row")
            .unwrap()
            .values()
        {
            if let Ok(val) = node
                && let Ok(elem) = val.dyn_into::<web_sys::Element>()
            {
                let _ = elem.class_list().remove_2("selected", "selected-row");
                let _ = elem.remove_attribute("aria-selected");
            }
        }
        let Some((row, col)) = self.selected_cell else {
            disabled("copy-cell", true);
            disabled("copy-row", true);
            return;
        };
        disabled("copy-row", false);
        disabled("copy-cell", col.is_none());
        let selector = match col {
            Some(c) => format!("tbody tr[data-row='{row}'] td[data-col='{c}']"),
            None => format!("tbody tr[data-row='{row}']"),
        };
        if let Ok(Some(elem)) = cells.query_selector(&selector) {
            let class = if col.is_some() {
                "selected"
            } else {
                "selected-row"
            };
            let _ = elem.class_list().add_1(class);
            let _ = elem.set_attribute("aria-selected", "true");
        }
    }

    pub(super) fn select_cell(&mut self, row: usize, col: Option<usize>) {
        self.selected_cell = Some((row, col));
        self.apply_cell_selection();
    }

    pub(super) fn clear_cell_selection(&mut self) {
        self.selected_cell = None;
        self.apply_cell_selection();
    }

    pub(super) fn move_cell_selection(&mut self, key: &str) -> bool {
        let Some(table) = &self.table else {
            return false;
        };
        if table.rows == 0 || table.cols == 0 {
            return false;
        }
        let (row, col) = match self.selected_cell {
            Some((r, Some(c))) => (r, c),
            Some((r, None)) => (r, table.col),
            None => return false,
        };
        let loaded_rows = table.loaded_rows();
        let loaded_cols = table.loaded_cols();
        if loaded_rows.is_empty() || loaded_cols.is_empty() {
            return false;
        }
        let clamped_row = row.clamp(loaded_rows.start, loaded_rows.end - 1);
        let clamped_col = col.clamp(loaded_cols.start, loaded_cols.end - 1);
        let shown = |col: &usize| !table.hidden.contains(col);
        let next = match key {
            "ArrowUp" => (
                clamped_row.saturating_sub(1).max(loaded_rows.start),
                clamped_col,
            ),
            "ArrowDown" => ((clamped_row + 1).min(loaded_rows.end - 1), clamped_col),
            "ArrowLeft" => (
                clamped_row,
                (loaded_cols.start..clamped_col)
                    .rfind(shown)
                    .unwrap_or(clamped_col),
            ),
            "ArrowRight" => (
                clamped_row,
                (clamped_col + 1..loaded_cols.end)
                    .find(shown)
                    .unwrap_or(clamped_col),
            ),
            _ => return false,
        };
        self.selected_cell = Some((next.0, Some(next.1)));
        self.apply_cell_selection();
        true
    }

    pub(super) fn copy_selected(&self, whole_row: bool) -> bool {
        let (Some(table), Some((row, col))) = (&self.table, self.selected_cell) else {
            return false;
        };
        if self.loading || self.stale || row >= table.rows {
            return false;
        }
        let target_col = if whole_row { None } else { col };
        if target_col.is_some_and(|c| c >= table.cols) {
            return false;
        }
        send(Action::CopyCell {
            row,
            col: target_col,
        });
        true
    }
}

fn set_bound(id: &str, value: Option<f64>, shape: &str) {
    let (kind, scale) = bound_type(shape);
    let input = field(id);
    input.set_type(kind);
    if kind == "datetime-local" {
        // HTML forbids valueAsNumber on datetime-local (throws in Firefox/WebKit).
        input.set_value(&value.and_then(|v| moment(v, shape)).unwrap_or_default());
    } else {
        input.set_value_as_number(value.map_or(f64::NAN, |n| n * scale));
    }
}

fn read_bound(id: &str, shape: &str) -> Option<f64> {
    let (kind, scale) = bound_type(shape);
    let input = field(id);
    let value = if kind == "datetime-local" {
        let raw = input.value();
        if raw.is_empty() {
            return None;
        }
        web_sys::js_sys::Date::parse(&format!("{raw}Z"))
    } else {
        input.value_as_number()
    };
    value.is_finite().then_some(value / scale)
}

// Where on the distribution the pointer is, from 0 at the left to 1 at the right.
fn along(event: &MouseEvent) -> f64 {
    let rect = el("distribution").get_bounding_client_rect();
    (f64::from(event.client_x()) - rect.left()) / rect.width().max(1.0)
}

pub(super) fn viewer_events() {
    click("add-filter", || {
        UI.with_borrow_mut(|ui| {
            if el("filter-form").hidden() || ui.filter_col.is_some() {
                ui.open_filter(None, &el("add-filter"));
            } else {
                ui.close_filter(true);
            }
        })
    });
    listen(&el("filter-column"), "input", |_: web_sys::Event| {
        UI.with_borrow_mut(|ui| {
            ui.filter_col = None;
            ui.filter_columns();
            ui.fill_form();
            ui.mark_column();
        })
    });
    listen(&el("filter-columns"), "click", |e: MouseEvent| {
        if let Some(col) = row_index(&e, "data-choose") {
            UI.with_borrow_mut(|ui| ui.choose_column(col))
        }
    });
    for (id, name) in [
        ("minimum", "input"),
        ("maximum", "input"),
        ("contains", "input"),
        ("missing", "change"),
    ] {
        listen(&el(id), name, |_: web_sys::Event| {
            UI.with_borrow(Ui::draw_filter)
        });
    }
    click("apply-filter", || {
        UI.with_borrow_mut(|ui| ui.apply_filter(false))
    });
    click("exclude-filter", || {
        UI.with_borrow_mut(|ui| ui.apply_filter(true))
    });
    click("remove-filter", || {
        UI.with_borrow_mut(|ui| {
            if let Some(col) = ui.filter_col {
                ui.leave_filter(true);
                ui.remove_filter(col);
            }
        })
    });
    click("cancel-filter", || {
        UI.with_borrow_mut(|ui| ui.close_filter(true))
    });
    let start = std::rc::Rc::new(std::cell::Cell::new(None::<f64>));
    let from = start.clone();
    listen(&el("distribution"), "pointerdown", move |e: MouseEvent| {
        if e.button() == 0 && el("distribution").class_name() == "bars" {
            e.prevent_default();
            from.set(Some(along(&e)));
            UI.with_borrow(|ui| ui.drag_range(along(&e), along(&e)));
        }
    });
    let window = web_sys::window().unwrap();
    listen(&window, "pointermove", move |e: MouseEvent| {
        if let Some(from) = start.get() {
            if e.buttons() == 0 {
                start.set(None);
            } else {
                UI.with_borrow(|ui| ui.drag_range(from, along(&e)));
            }
        }
    });
    listen(&el("distribution"), "click", |e: MouseEvent| {
        if let Some(i) = row_index(&e, "data-pick") {
            UI.with_borrow_mut(|ui| {
                let Some((value, _)) = ui.open_facet().and_then(|f| f.values.get(i)) else {
                    return;
                };
                let value = value.clone();
                if let Some(at) = ui.filter_pick.iter().position(|v| *v == value) {
                    ui.filter_pick.remove(at);
                } else {
                    ui.filter_pick.push(value);
                }
                ui.draw_filter();
                if let Some(button) = el("distribution")
                    .query_selector(&format!("[data-pick='{i}']"))
                    .unwrap()
                {
                    let _ = button.unchecked_into::<HtmlElement>().focus();
                }
            })
        }
    });
    listen(&el("filters"), "click", |e: MouseEvent| {
        if let Some(col) = row_index(&e, "data-remove") {
            UI.with_borrow_mut(|ui| ui.remove_filter(col));
            focus("add-filter");
        }
    });
    click("columns", || {
        let menu = el("columns-menu");
        if !menu.hidden() {
            return close_menu("columns-menu", true);
        }
        field("column-search").set_value("");
        UI.with_borrow_mut(|ui| {
            ui.close_filter(false);
            ui.column_menu();
        });
        menu.set_hidden(false);
        under("columns-menu", "columns");
        focus("column-search");
    });
    listen(&el("column-search"), "input", |_: web_sys::Event| {
        UI.with_borrow(Ui::column_menu)
    });
    listen(&el("column-list"), "click", |e: MouseEvent| {
        if let Some(col) = row_index(&e, "data-show") {
            UI.with_borrow_mut(|ui| ui.toggle_column(col));
        } else if let Some(col) = row_index(&e, "data-jump") {
            close_menu("columns-menu", false);
            UI.with_borrow_mut(|ui| ui.jump_to(col));
        }
    });
    click("export-data", || {
        let menu = el("export-data-menu");
        if !menu.hidden() {
            return close_menu("export-data-menu", true);
        }
        UI.with_borrow(|ui| {
            if ui.table.is_none() || ui.loading || ui.stale || ui.exporting_data {
                return;
            }
            ui.apply_cell_selection();
            disabled(
                "copy-filter-code",
                ui.table.as_ref().is_none_or(|t| t.filter_code.is_none()),
            );
            menu.set_hidden(false);
            under("export-data-menu", "export-data");
            focus("export-csv");
        });
    });
    for (id, fmt) in [("export-csv", "csv"), ("export-xlsx", "xlsx")] {
        click(id, move || {
            close_menu("export-data-menu", true);
            UI.with_borrow(|ui| {
                if ui.table.is_some() && !ui.loading && !ui.stale && !ui.exporting_data {
                    send(Action::ExportData { format: fmt });
                }
            });
        });
    }
    click("copy-cell", || {
        close_menu("export-data-menu", true);
        UI.with_borrow(|ui| {
            ui.copy_selected(false);
        });
    });
    click("copy-row", || {
        close_menu("export-data-menu", true);
        UI.with_borrow(|ui| {
            ui.copy_selected(true);
        });
    });
    click("copy-filter-code", || {
        close_menu("export-data-menu", true);
        UI.with_borrow(|ui| {
            if !ui.loading
                && !ui.stale
                && !ui.exporting_data
                && ui.table.as_ref().is_some_and(|t| t.filter_code.is_some())
            {
                send(Action::CopyFilterCode {});
            }
        });
    });
}
