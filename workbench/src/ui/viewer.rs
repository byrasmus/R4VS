use super::*;

impl Filter {
    pub(super) fn criterion(&self) -> String {
        let mut parts = Vec::new();
        if let Some(n) = self.min {
            parts.push(format!("≥ {n}"));
        }
        if let Some(n) = self.max {
            parts.push(format!("≤ {n}"));
        }
        if !self.text.is_empty() {
            parts.push(format!("∋ {}", escape(&self.text)));
        }
        if !self.values.is_empty() {
            parts.push(format!("∈ {}", escape(&self.values.join(", "))));
        }
        if let Some(only) = self.missing {
            parts.push(if only { "only NA" } else { "no NA" }.into());
        }
        parts.join(" ")
    }
}

pub(super) fn step() -> usize {
    select_box("step").value().parse().unwrap_or(15)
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

pub(super) fn mode(cards: bool) {
    el("grid").set_hidden(cards);
    el("cards").set_hidden(!cards);
    el("jump-column").set_hidden(cards);
    for (id, active) in [("cards-mode", cards), ("grid-mode", !cards)] {
        el(id)
            .set_attribute("aria-pressed", &active.to_string())
            .unwrap();
    }
}

pub(super) fn column_tools(open: bool, summary: bool) {
    el("column-tools").set_hidden(!open);
    el("distribution").set_hidden(!summary);
    el("columns")
        .set_attribute("aria-expanded", &open.to_string())
        .unwrap();
    el("summary")
        .set_attribute("aria-pressed", &summary.to_string())
        .unwrap();
}

fn bound_type(shape: &str) -> (&'static str, f64) {
    // HTML date inputs use milliseconds. R dates use days and wall times use seconds.
    match shape {
        "date" => ("date", 86_400_000.0),
        "time" => ("datetime-local", 1000.0),
        _ => ("number", 1.0),
    }
}

impl Ui {
    fn first_row(&self) -> usize {
        if el("grid").hidden() {
            self.card_row
        } else {
            self.vertical.origin + self.vertical.previous / ROW_HEIGHT
        }
    }

    fn go_to(&mut self, row: usize) {
        let Some(table) = self.table.as_ref() else {
            return;
        };
        let row = row.min(table.rows.saturating_sub(1));
        self.card_row = row / step() * step();
        if el("grid").hidden() {
            el("cards").set_scroll_top(0);
        } else {
            let grid = el("grid");
            let height = (grid.client_height() as usize).saturating_sub(HEADER_HEIGHT);
            let top = self.vertical.seek(row, height, ROW_HEIGHT, table.rows);
            grid.set_scroll_top(top as i32);
        }
        self.painted_rows = 0..0;
        self.scroll_table();
    }

    pub(super) fn pager(&self) {
        let Some(table) = &self.table else { return };
        let rows = table.rows;
        let first = self.first_row().min(rows.saturating_sub(1));
        let grid = el("grid");
        let count = if grid.hidden() {
            step()
        } else {
            ((grid.client_height().max(0) as usize).saturating_sub(HEADER_HEIGHT)
                + self.vertical.previous % ROW_HEIGHT)
                / ROW_HEIGHT
        };
        let range = if rows == 0 {
            "0 rows".to_owned()
        } else {
            format!(
                "Rows {}–{} of {rows}",
                first + 1,
                (first + count.max(1)).min(rows)
            )
        };
        label("range", &range);
        // Grid scrolling is continuous. Only Cards has discrete pages.
        if grid.hidden() {
            label(
                "position",
                &format!("{} / {}", first / count + 1, rows.div_ceil(count).max(1)),
            );
        } else {
            label("position", "Jump by");
        }
        disabled("earlier", first == 0);
        disabled("later", first + count >= rows);
    }

    pub(super) fn cards(&self) {
        let Some(table) = &self.table else { return };
        let mut html = String::new();
        for row in self.card_row..(self.card_row + step()).min(table.rows) {
            if !table.loaded_rows().contains(&row) {
                return;
            }
            let i = row - table.row;
            write!(
                html,
                "<article><strong>{}</strong><dl>",
                escape(&table.names[i])
            )
            .unwrap();
            for column in &table.columns {
                let value = column.cells[i]
                    .as_deref()
                    .map(escape)
                    .unwrap_or_else(|| "<i>NA</i>".into());
                write!(html, "<dt>{}</dt><dd>{value}</dd>", escape(&column.name)).unwrap();
            }
            html.push_str("</dl></article>");
        }
        el("cards").set_inner_html(&html);
    }

    fn selected_column(&self) -> Option<(usize, &Column)> {
        let col = column_index()?;
        let table = self.table.as_ref()?;
        Some((col, table.columns.get(col.checked_sub(table.col)?)?))
    }

    pub(super) fn filter_fields(&self) {
        let Some((col, column)) = self.selected_column() else {
            return;
        };
        let filter = self
            .filters
            .iter()
            .find(|f| f.col == col && f.name == column.name);
        let text = column.shape == "text";
        let (kind, scale) = bound_type(&column.shape);
        for (id, value) in [
            ("minimum", filter.and_then(|f| f.min)),
            ("maximum", filter.and_then(|f| f.max)),
        ] {
            let input = field(id);
            input.set_hidden(text);
            input.set_type(kind);
            input.set_value_as_number(value.map_or(f64::NAN, |n| n * scale));
        }
        field("contains").set_hidden(!text);
        field("contains").set_value(filter.map_or("", |f| &f.text));
        select_box("missing").set_value(match filter.and_then(|f| f.missing) {
            Some(true) => "yes",
            Some(false) => "no",
            None => "",
        });
    }

    fn apply_filter(&mut self, pick: Option<usize>) {
        let Some((col, column)) = self.selected_column() else {
            return;
        };
        let (_, scale) = bound_type(&column.shape);
        let bound = |id| {
            let n = field(id).value_as_number();
            n.is_finite().then_some(n / scale)
        };
        let mut filter = Filter {
            col,
            name: column.name.clone(),
            min: bound("minimum"),
            max: bound("maximum"),
            text: field("contains").value(),
            values: self
                .filters
                .iter()
                .find(|f| f.col == col && f.name == column.name)
                .map(|f| f.values.clone())
                .unwrap_or_default(),
            missing: match select_box("missing").value().as_str() {
                "yes" => Some(true),
                "no" => Some(false),
                _ => None,
            },
        };
        if let Some(i) = pick {
            let Some(facet) = self
                .table
                .as_ref()
                .and_then(|t| t.facet.as_ref())
                .filter(|f| f.col == col)
            else {
                return;
            };
            if let Some(bin) = facet.bins.get(i) {
                filter.min = Some(bin.min);
                filter.max = Some(bin.max);
            } else if let Some((value, _)) = facet.values.get(i) {
                if filter.values.contains(value) {
                    filter.values.retain(|v| v != value);
                } else {
                    filter.values.push(value.clone());
                }
            }
            filter.missing = None;
        } else if !field("minimum").report_validity() || !field("maximum").report_validity() {
            return;
        }
        if filter.min.zip(filter.max).is_some_and(|(lo, hi)| lo > hi) {
            el("data-error").set_inner_text("Minimum must be at most the maximum.");
            el("data-error").set_hidden(false);
            return;
        }
        self.filters.retain(|f| f.col != col);
        if filter.missing.is_some()
            || filter.min.is_some()
            || filter.max.is_some()
            || !filter.text.is_empty()
            || !filter.values.is_empty()
        {
            self.filters.push(filter);
        }
        self.filter_fields();
        self.reload_table_from_top();
    }

    pub(super) fn controls(&self, changed: bool) {
        let Some(table) = &self.table else { return };
        disabled(
            "reset-data",
            self.filters.is_empty()
                && field("data-filter").value().is_empty()
                && self.sort.is_none(),
        );
        if changed {
            let mut options = String::new();
            for (i, column) in table.columns.iter().enumerate() {
                write!(
                    options,
                    "<option value='{}'>{}</option>",
                    table.col + i,
                    escape(&column.name)
                )
                .unwrap();
            }
            el("column").set_inner_html(&options);
            for id in [
                "apply-filter",
                "jump-column",
                "add-filter",
                "columns",
                "summary",
            ] {
                disabled(id, table.columns.is_empty());
            }
        }
        if let Some(facet) = &table.facet
            && table.loaded_cols().contains(&facet.col)
            && !self.stale
        {
            select_box("column").set_value(&facet.col.to_string());
        }
        if changed {
            self.filter_fields()
        }
        let mut chips = String::new();
        for f in &self.filters {
            let label = format!("{} {}", escape(&f.name), f.criterion());
            write!(
                chips,
                "<button data-remove='{}' title='Remove {label}'><span>{label}</span> ×</button>",
                f.col
            )
            .unwrap();
        }
        el("chips").set_inner_html(&chips);
        let Some(facet) = table
            .facet
            .as_ref()
            .filter(|f| Some(f.col) == column_index())
        else {
            el("distribution").set_text_content(None);
            return;
        };
        let mut html = format!("<span>{} NA</span>", facet.missing);
        if !facet.bins.is_empty() {
            let peak = facet.bins.iter().map(|b| b.count).max().unwrap_or(1).max(1);
            for (i, b) in facet.bins.iter().enumerate() {
                let h = (24 * b.count as u64 / peak as u64).max(1);
                if b.count == 0 {
                    html.push_str("<span class='bin'></span>");
                    continue;
                }
                write!(
                    html,
                    "<button class='bin' data-pick='{i}' title='{} to {} · {} rows'>\
                     <svg viewBox='0 0 8 24' preserveAspectRatio='none'>\
                     <rect y='{}' width='8' height='{h}'/></svg></button>",
                    b.min,
                    b.max,
                    b.count,
                    24 - h
                )
                .unwrap();
            }
        } else {
            write!(html, "<span>{} distinct</span>", facet.distinct).unwrap();
            let filter = self.filters.iter().find(|f| f.col == facet.col);
            for (i, (value, count)) in facet.values.iter().enumerate() {
                let picked = filter.is_some_and(|f| f.values.contains(value));
                let label = if value.is_empty() {
                    "(empty)".into()
                } else {
                    escape(value)
                };
                write!(
                    html,
                    "<button data-pick='{i}' aria-pressed='{picked}'>{label} · {count}</button>"
                )
                .unwrap();
            }
        }
        el("distribution").set_inner_html(&html);
    }
}

pub(super) fn viewer_events() {
    for id in ["columns", "add-filter", "summary", "close-column"] {
        click(id, move || {
            UI.with_borrow_mut(|ui| {
                let was_summary = !el("distribution").hidden();
                let summary = id == "summary" && !was_summary;
                let open = id == "add-filter"
                    || summary
                    || (id == "columns" && el("column-tools").hidden());
                column_tools(open, summary);
                ui.filter_fields();
                if open {
                    focus("column")
                } else if id == "close-column" {
                    focus("columns")
                }
                if summary != was_summary {
                    ui.stale = true;
                    ui.load_table();
                }
            })
        });
    }
    listen(&el("column"), "change", |_: web_sys::Event| {
        UI.with_borrow_mut(|ui| {
            ui.filter_fields();
            if !el("distribution").hidden() {
                ui.stale = true;
                ui.load_table();
            }
        })
    });
    click("jump-column", || {
        UI.with_borrow_mut(|ui| {
            let (Some(col), Some(table)) = (column_index(), &ui.table) else {
                return;
            };
            let grid = el("grid");
            let left = if table.cols > WINDOW_COLS {
                let width = (grid.client_width() as usize).saturating_sub(table.name_width());
                ui.horizontal.seek(col, width, COLUMN_WIDTH, table.cols)
            } else {
                table.column_left(col, 0)
            };
            grid.set_scroll_left(left as i32);
            ui.painted_cols = 0..0;
            ui.scroll_table();
            focus("grid");
        });
    });
    click("apply-filter", || {
        UI.with_borrow_mut(|ui| ui.apply_filter(None))
    });
    listen(&el("distribution"), "click", |e: MouseEvent| {
        if let Some(i) = row_index(&e, "data-pick") {
            UI.with_borrow_mut(|ui| ui.apply_filter(Some(i)))
        }
    });
    listen(&el("chips"), "click", |e: MouseEvent| {
        if let Some(col) = row_index(&e, "data-remove") {
            UI.with_borrow_mut(|ui| {
                ui.filters.retain(|f| f.col != col);
                ui.filter_fields();
                ui.reload_table_from_top();
            });
        }
    });
    for (id, cards) in [("grid-mode", false), ("cards-mode", true)] {
        click(id, move || {
            UI.with_borrow_mut(|ui| {
                let row = ui.first_row();
                mode(cards);
                ui.go_to(row);
            })
        });
    }
    for (id, next) in [("earlier", false), ("later", true)] {
        click(id, move || {
            UI.with_borrow_mut(|ui| {
                let row = ui.first_row();
                ui.go_to(if next {
                    row + step()
                } else {
                    row.saturating_sub(step())
                });
            })
        });
    }
    listen(&el("step"), "change", |_: web_sys::Event| {
        UI.with_borrow_mut(|ui| {
            ui.go_to(ui.first_row());
        })
    });
    click("export-data", || {
        UI.with_borrow(|ui| {
            if let Some(t) = &ui.table
                && !ui.loading
                && !ui.stale
            {
                let mut text = String::from("Row");
                for column in &t.columns {
                    write!(text, ",\"{}\"", column.name.replace('"', "\"\"")).unwrap()
                }
                for (i, name) in t.names.iter().enumerate() {
                    write!(text, "\r\n\"{}\"", name.replace('"', "\"\"")).unwrap();
                    for c in &t.columns {
                        match &c.cells[i] {
                            Some(v) => write!(text, ",\"{}\"", v.replace('"', "\"\"")).unwrap(),
                            None => text.push_str(",NA"),
                        }
                    }
                }
                send(Action::Csv { text: &text });
            }
        })
    });
}
