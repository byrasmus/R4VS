use super::*;

#[derive(Deserialize)]
pub(super) struct Preview {
    name: String,
    #[serde(rename = "artifactVersion")]
    version: Option<u32>,
    auto: bool,
    reuse: bool,
    running: bool,
    saved: bool,
    data: bool,
    stale: bool,
    kind: Option<String>,
    html: Option<String>,
    error: Option<String>,
}

// Template contents are inert, including network resources. Only move plain
// document structure, MathML and embedded raster figures into the live view.
fn page(html: &str) {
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
    pub(super) fn show(self, pending: bool) {
        el("render-label").set_inner_text(if self.name.to_ascii_lowercase().ends_with(".rmd") {
            "Knit"
        } else {
            "Render"
        });
        field("preview-auto").set_checked(self.auto);
        select_box("preview-mode").set_value(if self.reuse { "reuse" } else { "draft" });
        disabled("preview-mode", pending || self.running || !self.saved);
        disabled("preview-data", pending || !self.saved);
        el("preview-data").set_hidden(self.running);
        el("preview-cancel").set_hidden(!self.running);
        disabled("preview-refresh", self.data);
        if let Some(html) = self.html {
            page(&html);
        }
        let status = el("preview-state");
        let text = if self.running {
            if self.data {
                "Running in clean R…"
            } else {
                "Rendering…"
            }
        } else if self.error.is_some() {
            "Preview stopped"
        } else if !self.saved {
            "Unsaved changes"
        } else if self.stale {
            "Render to update"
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

pub(super) fn open() {
    el("desk").class_list().add_1("literate").unwrap();
    el("report-controls").set_hidden(false);
    el("viewer-empty").set_hidden(true);
    el("report-view").set_hidden(false);
    area("script")
        .set_attribute("aria-label", "Report source")
        .unwrap();
    select("viewer");
}

pub(super) fn refresh() {
    if el("preview-refresh").has_attribute("disabled") {
        return;
    }
    select("viewer");
    UI.with_borrow_mut(|ui| {
        if ui.pending {
            el("preview-state").set_inner_text("Waiting for edits…");
        }
        ui.save = Some(Action::Preview { action: "refresh" });
        ui.sync_edit();
    });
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
    click("preview-jump", || {
        let Some(row) = error_line() else { return };
        let offset = UI.with_borrow(|ui| {
            if ui.pending {
                return None;
            }
            let byte = ui
                .source
                .text
                .split_inclusive('\n')
                .take(row)
                .map(str::len)
                .sum();
            Some(ui.source.offset(byte) as u32)
        });
        if let Some(at) = offset {
            let editor = area("script");
            focus("script");
            editor.set_selection_range(at, at).unwrap();
            editor.set_scroll_top(
                (row as i32)
                    .saturating_mul(assistance::line_height())
                    .saturating_sub(editor.client_height() / 3),
            );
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
    click("preview-data", || send(Action::Preview { action: "data" }));
    click("preview-cancel", || {
        send(Action::Preview { action: "cancel" })
    });
    listen(&el("preview-mode"), "change", |_: web_sys::Event| {
        send(Action::Preview {
            action: &select_box("preview-mode").value(),
        })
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
