// Visual Markdown Editor UI (§22) for .qmd and .Rmd reports.
// Switches cleanly between Source and Visual mode; edits write exact UTF-16 ranges back to the
// single underlying VS Code TextDocument so untouched YAML, math, citations and chunks never change.
use super::*;
use crate::source::{Kind, unchanged};
use crate::visual::{BlockKind, VisualBlock, parse_blocks};

#[derive(Default)]
struct State {
    active: bool,
    // Keep the live textarea mounted through edits and acknowledgements. Only
    // this block can change size until the next render.
    editing: Option<usize>,
    rendered_len: usize,
    blocks: Vec<VisualBlock>,
}

impl State {
    fn range(&self, idx: usize, len: usize, body: bool) -> Option<Range<usize>> {
        let block = self.blocks.get(idx)?;
        let mut range = if body {
            block.body.clone()
        } else {
            block.start..block.end
        };
        if let Some(start) = self.editing {
            let shift = |at: usize| len.checked_sub(self.rendered_len.checked_sub(at)?);
            if block.start >= start {
                range.end = shift(range.end)?;
            }
            if block.start > start {
                range.start = shift(range.start)?;
            }
        }
        (range.start <= range.end && range.end <= len).then_some(range)
    }
}

thread_local! { static STATE: RefCell<State> = RefCell::default(); }

pub(super) fn is_active() -> bool {
    STATE.with_borrow(|s| s.active)
}

pub(super) fn sync_availability(ui: &mut Ui) {
    if !owns_pane("source") {
        return;
    }
    let allowed = ui.source.kind == Kind::Markdown;
    el("visual-switch").set_hidden(!allowed);
    if !allowed && is_active() {
        set_mode_with(ui, false);
    } else if allowed && is_active() {
        render_with(ui);
    }
}

pub(super) fn set_mode(visual: bool) {
    UI.with_borrow_mut(|ui| set_mode_with(ui, visual));
}

pub(super) fn set_mode_with(ui: &mut Ui, visual: bool) {
    if !owns_pane("source") {
        return;
    }
    let visual = visual && ui.source.kind == Kind::Markdown;
    STATE.with_borrow_mut(|s| {
        s.active = visual;
        s.editing = None;
    });
    el("mode-source")
        .set_attribute("aria-pressed", if visual { "false" } else { "true" })
        .unwrap();
    el("mode-visual")
        .set_attribute("aria-pressed", if visual { "true" } else { "false" })
        .unwrap();
    el("editor").set_hidden(visual);
    el("visual-editor").set_hidden(!visual);
    send(Action::EditorMode {
        mode: if visual { "visual" } else { "source" },
    });
    if visual {
        render_with(ui);
    } else {
        ui.widen();
        ui.source_viewport();
        ui.draw_outline();
        focus("script");
    }
}

pub(super) fn toggle() {
    set_mode(!is_active());
}

fn commit_range(ui: &mut Ui, range: Range<usize>, replacement: &str) {
    let Some(old) = ui.source.text.get(range.clone()) else {
        set_source_status("Source changed. Reopen this block before editing.");
        return;
    };
    if old == replacement {
        return;
    }
    let (prefix, suffix) = unchanged(old, replacement);
    let from = ui.source.offset(range.start + prefix) as u32;
    let to = ui.source.offset(range.end - suffix) as u32;
    let insert = &replacement[prefix..replacement.len() - suffix];
    let script = area("script");
    // setRangeText preserves the Source selection without moving focus out of Visual.
    if script
        .set_range_text_with_start_and_end(insert, from, to)
        .is_err()
    {
        set_source_status("Could not apply the visual edit to Source.");
        return;
    }
    let end = from + insert.encode_utf16().count() as u32;
    if let Some(edit) = ui
        .source
        .input(end, script.text_length(), insert)
        .or_else(|| ui.source.update(script.value()))
    {
        ui.hints.selection_stack.clear();
        ui.dirty = Some(ui.dirty.map_or(edit, |prior| prior.then(edit)));
        ui.move_rows(edit);
        ui.sync_edit();
    }
}

// Source owns execution. If Markdown and knitr disagree about either fence, never
// run a different range from the one visible in this card.
fn runnable(ui: &Ui, block: Range<usize>, body: &Range<usize>) -> Option<usize> {
    let source = &ui.source;
    source.text.get(block.clone())?;
    let (at, actual) = source.fenced_body(block.start)?;
    (actual == *body).then_some(at)
}

fn render_with(ui: &Ui) {
    if !owns_pane("source") || !is_active() {
        return;
    }
    let text = &ui.source.text;
    let mut blocks = parse_blocks(text);
    let editing = STATE.with_borrow(|s| {
        let start = s.editing?;
        blocks.iter().position(|b| b.start == start)
    });
    let mut html = String::with_capacity(text.len());
    if blocks.is_empty() {
        html.push_str(
            "<div class='vis-empty'>Empty Markdown document. Use the toolbar above to add headings, text or R chunks.</div>",
        );
    }
    for (idx, b) in blocks.iter_mut().enumerate() {
        let editing = editing == Some(idx);
        let chunk = matches!(b.kind, BlockKind::Chunk(_));
        let class = match &b.kind {
            BlockKind::Yaml => "vis-yaml",
            BlockKind::Chunk(_) => "vis-chunk",
            BlockKind::Heading(_) => "vis-heading",
            BlockKind::Quote => "vis-quote",
            BlockKind::List => "vis-list",
            BlockKind::Paragraph => "vis-para",
            _ => "vis-card",
        };
        write!(
            html,
            "<div class='vis-block {class}' data-vis-block='{idx}'>"
        )
        .unwrap();
        let label = match &b.kind {
            BlockKind::Yaml => Some("YAML Front Matter"),
            BlockKind::Chunk(lang) => Some(lang.as_str()),
            BlockKind::Math => Some("Math"),
            BlockKind::Callout => Some("Callout"),
            BlockKind::Table => Some("Table"),
            BlockKind::Raw => Some("Markdown"),
            _ => None,
        };
        if let Some(label) = label {
            html.push_str("<div class='vis-bar-row'>");
            if b.kind == BlockKind::Yaml {
                write!(html, "<strong>{label}</strong>").unwrap();
            } else {
                write!(html, "<span class='badge'>{}</span>", escape(label)).unwrap();
            }
            if chunk && runnable(ui, b.start..b.end, &b.body).is_some() {
                write!(html,"<button class='vis-run-chunk' data-vis-run='{idx}' title='Run R chunk'>▶ Run</button>").unwrap();
            }
            let action = if editing { "Done" } else { "Edit" };
            write!(html,"<span class='space'></span><button class='vis-edit-btn' data-vis-edit='{idx}'>{action}</button></div>").unwrap();
        }
        let slice = &text[b.body.clone()];
        if editing {
            let (class, attr, rows, value) = if chunk {
                (
                    " vis-code-area",
                    " data-vis-body='1'",
                    slice.lines().count().clamp(3, 20),
                    slice,
                )
            } else {
                (
                    "",
                    "",
                    slice.lines().count().clamp(2, 18),
                    slice.strip_suffix('\n').unwrap_or(slice),
                )
            };
            // HTML strips exactly one initial newline in a textarea.
            writeln!(
                html,
                "<textarea class='vis-edit-area{class}' data-vis-area='{idx}'{attr} rows='{rows}'>"
            )
            .unwrap();
            crate::escape_into(&mut html, value);
            html.push_str("</textarea>");
        } else if label.is_some() {
            let class = if chunk { "vis-code" } else { "vis-verbatim" };
            write!(html, "<pre class='{class}'>").unwrap();
            crate::escape_into(&mut html, slice.trim_end());
            html.push_str("</pre>");
        } else {
            let tag = match b.kind {
                BlockKind::Heading(level) => format!("h{level}"),
                _ => "div".to_owned(),
            };
            write!(
                html,
                "<{tag} class='vis-click' data-vis-edit='{idx}'>{}</{tag}>",
                b.html
            )
            .unwrap();
        }
        // State retains only the original ranges until the next render.
        b.html = String::new();
        html.push_str("</div>");
    }
    STATE.with_borrow_mut(|s| {
        s.editing = editing.map(|idx| blocks[idx].start);
        s.rendered_len = text.len();
        s.blocks = blocks;
    });
    el("visual-doc").set_inner_html(&html);
    if let Some(idx) = editing
        && let Ok(Some(area)) = el("visual-doc").query_selector(&format!("[data-vis-area='{idx}']"))
        && let Ok(he) = area.dyn_into::<HtmlElement>()
    {
        let _ = he.focus();
    }
}

fn insert_snippet(snippet: &str) {
    UI.with_borrow_mut(|ui| {
        let text = &ui.source.text;
        let needs_nl = !text.is_empty() && !text.ends_with('\n');
        let prefix = if needs_nl {
            "\n\n"
        } else if !text.is_empty() && !text.ends_with("\n\n") {
            "\n"
        } else {
            ""
        };
        let insert = format!("{prefix}{snippet}\n");
        let end = text.len();
        commit_range(ui, end..end, &insert);
        STATE.with_borrow_mut(|s| s.editing = None);
        render_with(ui);
    });
}

pub(super) fn mount() {
    click("mode-source", || set_mode(false));
    click("mode-visual", || set_mode(true));
    listen(&el("visual-bar"), "click", |e: MouseEvent| {
        let Some(btn) = e
            .target()
            .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
            .and_then(|t| t.closest("[data-vis-insert]").ok().flatten())
        else {
            return;
        };
        let Some(kind) = btn.get_attribute("data-vis-insert") else {
            return;
        };
        let snippet = match kind.as_str() {
            "h1" => "# Heading",
            "h2" => "## Section",
            "h3" => "### Subsection",
            "bold" => "**bold text**",
            "italic" => "*italic text*",
            "code" => "`code`",
            "list" => "- Item 1\n- Item 2",
            "quote" => "> Quote",
            "math" => "$$\ny = x\n$$",
            "cite" => "[@citation]",
            "table" => "| Col 1 | Col 2 |\n| --- | --- |\n| a | b |",
            "chunk" => "```{r}\n\n```",
            _ => return,
        };
        insert_snippet(snippet);
    });
    listen(&el("visual-doc"), "click", |e: MouseEvent| {
        let Some(target) = e
            .target()
            .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
        else {
            return;
        };
        if let Some(btn) = target.closest("[data-vis-run]").ok().flatten()
            && let Some(idx) = btn
                .get_attribute("data-vis-run")
                .and_then(|v| v.parse::<usize>().ok())
        {
            UI.with_borrow_mut(|ui| {
                let target = STATE.with_borrow(|s| {
                    let len = ui.source.text.len();
                    runnable(ui, s.range(idx, len, false)?, &s.range(idx, len, true)?)
                });
                if let Some(body) = target {
                    ui.run_chunk(body);
                } else {
                    set_source_status("The chunk changed. Check its fences in Source.");
                }
            });
            return;
        }
        if let Some(btn) = target.closest("[data-vis-edit]").ok().flatten()
            && let Some(idx) = btn
                .get_attribute("data-vis-edit")
                .and_then(|v| v.parse::<usize>().ok())
        {
            UI.with_borrow(|ui| {
                STATE.with_borrow_mut(|s| {
                    let start = s.range(idx, ui.source.text.len(), false).map(|r| r.start);
                    s.editing = start.filter(|&at| s.editing != Some(at));
                });
                render_with(ui);
            });
        }
    });
    listen(&el("visual-doc"), "input", |e: web_sys::Event| {
        let Some(area) = e
            .target()
            .and_then(|t| t.dyn_into::<web_sys::HtmlTextAreaElement>().ok())
        else {
            return;
        };
        let Some(idx) = area
            .get_attribute("data-vis-area")
            .and_then(|v| v.parse::<usize>().ok())
        else {
            return;
        };
        let is_body = area.get_attribute("data-vis-body").is_some();
        UI.with_borrow_mut(|ui| {
            let Some(range) = STATE.with_borrow(|s| s.range(idx, ui.source.text.len(), is_body))
            else {
                return;
            };
            let mut replacement = area.value();
            let newline = if is_body {
                !replacement.is_empty()
            } else {
                ui.source.text[range.clone()].ends_with('\n')
            };
            if newline && !replacement.ends_with('\n') {
                replacement.push('\n');
            }
            commit_range(ui, range, &replacement);
        });
    });
}
