//! Folding of report sections and chunks like RStudio. The field keeps every line.
use super::*;

/// One folded or foldable row in view.
#[derive(PartialEq)]
pub(super) struct Arrow {
    pub(super) row: usize,
    // When folded, the visible line and the closing line drawn after it. That line can start
    // another fold, like } else {, and is then followed by its own.
    folded: Vec<(usize, String)>,
}

impl Ui {
    pub(super) fn arrows(&self, rows: Range<usize>) -> Vec<Arrow> {
        let gaps = self.gaps();
        self.source
            .folds(rows)
            .filter(|row| gaps.hides(*row).is_none())
            .map(|row| Arrow {
                row,
                folded: self.folded_line(row),
            })
            .collect()
    }

    fn folded_line(&self, row: usize) -> Vec<(usize, String)> {
        let mut parts = Vec::new();
        let mut next = Some((row, self.source.line(row)));
        while let Some((row, text)) = next {
            parts.push((row, text.to_owned()));
            let last = self.source.fold(row).filter(|_| self.folded(row));
            next = last.map(|last| (last, self.source.fold_end(row)));
        }
        if parts.len() < 2 {
            parts.clear();
        }
        parts
    }

    fn folded(&self, row: usize) -> bool {
        let at = self.source.line_offset(row);
        at.is_some_and(|at| self.folds.contains(&(at as usize)))
    }

    /// Applies RStudio's Collapse, Expand, Collapse All and Expand All at the caret.
    pub(super) fn fold(&mut self, close: bool, all: bool) {
        let at = self.source.byte(assistance::head());
        let caret = self.source.row(at);
        let rows = match (close, all) {
            (true, true) => self.source.outer_folds(),
            (true, false) => self.source.fold_around(at).into_iter().collect(),
            (false, true) => {
                self.folds.clear();
                Vec::new()
            }
            (false, false) => {
                self.set_fold(caret, false);
                Vec::new()
            }
        };
        for row in rows {
            self.set_fold(row, true);
        }
        self.place_rows();
        self.leave_fold(None);
    }

    fn set_fold(&mut self, row: usize, close: bool) {
        let Some(at) = self.source.line_offset(row).map(|at| at as usize) else {
            return;
        };
        match (self.folds.binary_search(&at), close) {
            (Err(i), true) => self.folds.insert(i, at),
            (Ok(i), false) => {
                self.folds.remove(i);
            }
            _ => {}
        }
    }

    pub(super) fn toggle_fold(&mut self, row: usize) {
        self.set_fold(row, !self.folded(row));
        self.place_rows();
        self.leave_fold(None);
    }

    /// Opens every fold over a row that something else goes to.
    pub(super) fn show_row(&mut self, row: usize) {
        if self.gaps().hides(row).is_none() {
            return;
        }
        let (source, folds) = (&self.source, &mut self.folds);
        folds.retain(|at| {
            let start = source.row(source.byte(*at as u32));
            row <= start || source.fold(start).is_none_or(|last| row > last)
        });
        self.place_rows();
    }

    /// Moves the folds with an edit and drops the ones that start in replaced text.
    pub(super) fn move_folds(&mut self, edit: crate::source::Edit) {
        let source = &self.source;
        self.folds.retain_mut(|at| {
            if *at >= edit.to {
                *at = *at + edit.end - edit.to;
            } else if *at >= edit.from {
                let Some(moved) = source.follow(*at) else {
                    return false;
                };
                *at = moved;
            }
            true
        });
    }

    /// The hidden rows. Folds inside another fold add nothing.
    pub(super) fn hidden_rows(&mut self) -> Vec<Range<usize>> {
        let (source, folds) = (&self.source, &mut self.folds);
        let mut hidden: Vec<Range<usize>> = Vec::new();
        folds.retain(|at| {
            let row = source.row(source.byte(*at as u32));
            // An edit that ends the section or chunk also opens it.
            let last = (source.line_offset(row) == Some(*at as u32))
                .then(|| source.fold(row))
                .flatten();
            if let Some(last) = last {
                match hidden.last_mut() {
                    // The closing line of one fold can start the next.
                    Some(run) if run.end == row + 1 => run.end = last + 1,
                    Some(run) if run.end > row => {}
                    _ => hidden.push(row + 1..last + 1),
                }
            }
            last.is_some()
        });
        hidden
    }

    /// Takes a caret out of hidden rows, onward in the direction it moved.
    pub(super) fn leave_fold(&mut self, from: Option<u32>) {
        let head = assistance::head();
        let row = self.source.row(self.source.byte(head));
        let Some(run) = self.gaps().hides(row).cloned() else {
            return;
        };
        let (start, end) = assistance::selection();
        let line = |row: usize| self.source.line_offset(row);
        let below = run.end < self.source.rows() && from.is_some_and(|from| from < head);
        let next = if below {
            self.source
                .place(run.end, head - line(row).unwrap_or_default())
        } else if start < end && from.is_some_and(|from| from < head) {
            // A selection to the end of the report includes its hidden rows.
            return;
        } else {
            let up = from.is_some() && !self.hints.along();
            let column = head - line(row).unwrap_or_default();
            let column = if up { column } else { u32::MAX };
            self.source.place(run.start - 1, column)
        };
        let anchor = if start == end || from.is_none() {
            next
        } else if head == start {
            end
        } else {
            start
        };
        assistance::select_from(anchor, next);
    }
}

/// The arrows beside the line numbers and the marker after a folded line.
pub(super) fn arrows_html(arrows: &[Arrow]) -> String {
    let mut html = String::new();
    for Arrow { row, folded } in arrows {
        let open = folded.is_empty();
        let title = if open { "Collapse" } else { "Expand" };
        write!(
            html,
            "<span><button data-fold='{row}' aria-expanded='{}' title='{title}' \
             aria-label='{title} line {}'><svg><use href='#i-chevron'/></svg></button>",
            open,
            row + 1
        )
        .unwrap();
        if let Some((_, line)) = folded.first() {
            write!(html, "<code><i>{}</i>", escape(line)).unwrap();
            for parts in folded.windows(2) {
                write!(
                    html,
                    "<button data-fold='{}' tabindex='-1' title='Expand' \
                     aria-hidden='true'>⋯</button>{}",
                    parts[0].0,
                    escape(&parts[1].1)
                )
                .unwrap();
            }
            html.push_str("</code>");
        }
        html.push_str("</span>");
    }
    html
}

pub(super) fn mount() {
    listen(&el("folds"), "click", |e: MouseEvent| {
        if let Some(row) = row_index(&e, "data-fold") {
            focus("script");
            UI.with_borrow_mut(|ui| ui.toggle_fold(row));
        }
    });
}
