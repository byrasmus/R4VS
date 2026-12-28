// Interactive R Profiler viewer (Rprof Flame Graph + By Self / By Total / By Line hotspots).
use super::*;

#[derive(Deserialize, PartialEq)]
pub(super) struct ProfileLoc {
    pub(super) file: String,
    pub(super) line: usize,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ProfileFnRow {
    pub(super) name: String,
    pub(super) self_time_sec: f64,
    pub(super) self_pct: f64,
    pub(super) total_time_sec: f64,
    pub(super) total_pct: f64,
    #[serde(default)]
    pub(super) mem_total_mb: f64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ProfileLineRow {
    pub(super) location: String,
    pub(super) file: Option<String>,
    pub(super) line: Option<usize>,
    pub(super) self_time_sec: f64,
    pub(super) self_pct: f64,
    pub(super) total_time_sec: f64,
    pub(super) total_pct: f64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ProfileSpan {
    #[serde(default)]
    pub(super) stack: Vec<String>,
    #[serde(default)]
    pub(super) locs: Vec<Option<ProfileLoc>>,
    pub(super) start_ms: f64,
    pub(super) duration_ms: f64,
    pub(super) samples: usize,
    #[serde(default)]
    pub(super) gc: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ProfileData {
    #[serde(default)]
    pub(super) measured: bool,
    #[serde(default)]
    pub(super) source: String,
    pub(super) sample_interval_sec: f64,
    pub(super) sampling_time_sec: f64,
    pub(super) total_samples: usize,
    #[serde(default)]
    pub(super) gc_samples: usize,
    #[serde(default)]
    pub(super) total_mem_mb: f64,
    #[serde(default)]
    pub(super) by_self: Vec<ProfileFnRow>,
    #[serde(default)]
    pub(super) by_total: Vec<ProfileFnRow>,
    #[serde(default)]
    pub(super) by_line: Vec<ProfileLineRow>,
    #[serde(default)]
    pub(super) spans: Vec<ProfileSpan>,
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Tab {
    #[default]
    Flame,
    BySelf,
    ByTotal,
    ByLine,
}

struct FlameBar {
    depth: usize,
    span: usize,
    start_ms: f64,
    duration_ms: f64,
    samples: usize,
    gc: bool,
}

#[derive(Default)]
struct State {
    data: Option<ProfileData>,
    tab: Tab,
    bars: Vec<FlameBar>,
    selected_bar: Option<usize>,
}

thread_local! { static STATE: RefCell<State> = RefCell::default(); }

// Active indices are the previous sample's stack. Once a caller changes,
// none of its descendants can continue, even if a callee has the same name.
fn merge_flame_bars(spans: &[ProfileSpan]) -> Vec<FlameBar> {
    let mut bars: Vec<FlameBar> = Vec::new();
    let mut active: Vec<usize> = Vec::new();
    for (index, span) in spans.iter().enumerate() {
        active.truncate(span.stack.len());
        for (depth, name) in span.stack.iter().enumerate() {
            if let Some(&id) = active.get(depth) {
                let bar = &mut bars[id];
                let first = &spans[bar.span];
                let end = bar.start_ms + bar.duration_ms;
                if first.stack[depth] == *name
                    && first.locs.get(depth).and_then(Option::as_ref)
                        == span.locs.get(depth).and_then(Option::as_ref)
                    && (end - span.start_ms).abs() < 0.05
                {
                    bar.duration_ms += span.duration_ms;
                    bar.samples += span.samples;
                    bar.gc |= span.gc;
                    continue;
                }
                active.truncate(depth);
            }
            active.push(bars.len());
            bars.push(FlameBar {
                span: index,
                depth,
                start_ms: span.start_ms,
                duration_ms: span.duration_ms,
                samples: span.samples,
                gc: span.gc,
            });
        }
    }
    bars
}

fn format_ms(sec: f64) -> String {
    let ms = sec * 1000.0;
    if ms >= 1000.0 {
        format!("{sec:.2} s")
    } else {
        format!("{ms:.0} ms")
    }
}

fn short_file(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

pub(super) fn receive(data: ProfileData) {
    let bars = merge_flame_bars(&data.spans);
    STATE.with_borrow_mut(|s| {
        s.data = Some(data);
        s.bars = bars;
        s.selected_bar = None;
    });
    render();
}

pub(super) fn reset() {
    STATE.with_borrow_mut(|s| {
        s.data = None;
        s.bars.clear();
        s.selected_bar = None;
    });
    render();
}

const PROF_TABS: [(&str, Tab); 4] = [
    ("prof-tab-flame", Tab::Flame),
    ("prof-tab-self", Tab::BySelf),
    ("prof-tab-total", Tab::ByTotal),
    ("prof-tab-line", Tab::ByLine),
];

fn set_tab(tab: Tab, move_focus: bool) {
    STATE.with_borrow_mut(|s| s.tab = tab);
    for (id, t) in PROF_TABS {
        let active = t == tab;
        let node = el(id);
        node.set_attribute("aria-selected", if active { "true" } else { "false" })
            .unwrap();
        node.set_tab_index(if active { 0 } else { -1 });
        if active && move_focus {
            let _ = node.focus();
        }
    }
    render();
}

fn render_detail() {
    let detail = el("profile-detail");
    STATE.with_borrow(|s| {
        let Some(data) = &s.data else {
            detail.set_hidden(true);
            return;
        };
        let Some(bar) = s.selected_bar.filter(|_| s.tab == Tab::Flame).and_then(|i| s.bars.get(i)) else {
            detail.set_hidden(true);
            return;
        };
        let total_ms = (data.sampling_time_sec * 1000.0).max(0.001);
        let span = &data.spans[bar.span];
        let pct = (bar.duration_ms / total_ms) * 100.0;
        let mut html = format!(
            "<strong>{}</strong> <span class='subtle'>{:.0} ms ({:.1}% · {} sample{})</span>",
            escape(&span.stack[bar.depth]),
            bar.duration_ms,
            pct,
            bar.samples,
            if bar.samples == 1 { "" } else { "s" }
        );
        if bar.gc {
            html.push_str(" <span class='prof-gc-pill'>GC</span>");
        }
        if let Some(Some(ProfileLoc { file, line })) = span.locs.get(bar.depth) {
            write!(
                html,
                " <button type='button' class='prof-loc' data-file='{}' data-line='{line}'>{}:{line}</button>",
                escape(file),
                escape(short_file(file))
            )
            .unwrap();
        }
        write!(
            html,
            "<div class='prof-stack subtle'>{}</div>",
            escape(&span.stack[..=bar.depth].join(" → "))
        )
        .unwrap();
        detail.set_inner_html(&html);
        detail.set_hidden(false);
    });
}

fn render() {
    let body = el("profile-body");
    let summary = el("profile-summary");
    let query = field("profile-filter").value().trim().to_lowercase();
    STATE.with_borrow(|s| {
        let Some(data) = &s.data else {
            summary.set_inner_html("");
            el("profile-detail").set_hidden(true);
            body.set_inner_html(&empty(
                "chart",
                "No profile recorded",
                "Run Profile Selected Code or Start/Stop Profiling to inspect R CPU and memory hotspots.",
            ));
            return;
        };
        let source = if data.source.is_empty() {
            "utils::Rprof"
        } else {
            &data.source
        };
        let mut sum_html = format!(
            "<span class='prof-pill'><strong>{}</strong> sampling</span>\
             <span class='prof-pill'><strong>{}</strong> samples ({:.0} ms interval)</span>\
             <span class='prof-pill'><strong>{:.1} MB</strong> alloc</span>\
             <span class='prof-pill'><strong>{}</strong> GC</span>\
             <span class='prof-pill subtle'>{} ({})</span>",
            escape(&format_ms(data.sampling_time_sec)),
            data.total_samples,
            data.sample_interval_sec * 1000.0,
            data.total_mem_mb,
            data.gc_samples,
            if data.measured { "Measured" } else { "Estimated" },
            escape(source)
        );
        if data.total_samples == 0 {
            sum_html.push_str(" <span class='prof-pill subtle'>0 samples</span>");
        }
        summary.set_inner_html(&sum_html);

        if data.total_samples == 0 {
            el("profile-detail").set_hidden(true);
            body.set_inner_html(&empty(
                "chart",
                "No samples recorded",
                &format!(
                    "Execution finished faster than the {:.0} ms sampling interval. Try profiling a longer workload or a smaller interval.",
                    data.sample_interval_sec * 1000.0
                ),
            ));
            return;
        }

        match s.tab {
            Tab::Flame => {
                let total_ms = (data.sampling_time_sec * 1000.0).max(
                    data.spans
                        .last()
                        .map_or(1.0, |sp| sp.start_ms + sp.duration_ms),
                );
                let max_depth = s.bars.iter().map(|b| b.depth + 1).max().unwrap_or(1);
                let row_h = 24usize;
                let height = max_depth * row_h + 12;
                let mut html = String::from(
                    "<div class='prof-flame' role='region' aria-label='Flame graph'>",
                );
                for (index, bar) in s.bars.iter().enumerate() {
                    let name = &data.spans[bar.span].stack[bar.depth];
                    let matched = !query.is_empty() && name.to_lowercase().contains(&query);
                    let dimmed = !query.is_empty() && !matched;
                    let selected = s.selected_bar == Some(index);
                    let title = format!(
                        "{} — {:.0} ms ({:.1}%)",
                        name,
                        bar.duration_ms,
                        (bar.duration_ms / total_ms) * 100.0
                    );
                    write!(
                        html,
                        "<button type='button' class='prof-bar{}{}{}' data-bar='{index}' \
                         title='{}'><span>{}</span></button>",
                        if matched { " matched" } else { "" },
                        if dimmed { " dimmed" } else { "" },
                        if selected { " selected" } else { "" },
                        escape(&title),
                        escape(name)
                    )
                    .unwrap();
                }
                html.push_str("</div>");
                body.set_inner_html(&html);
                // Apply dynamic layout via CSSOM (no inline style= attributes under VS Code CSP).
                if let Ok(Some(flame)) = body.query_selector(".prof-flame") {
                    let _ = flame
                        .unchecked_into::<HtmlElement>()
                        .style()
                        .set_property("height", &format!("{height}px"));
                }
                if let Ok(nodes) = body.query_selector_all(".prof-bar") {
                    for i in 0..nodes.length() {
                        let Some(bar) = s.bars.get(i as usize) else {
                            break;
                        };
                        let Some(node) = nodes.item(i) else { continue };
                        let style = node.unchecked_into::<HtmlElement>().style();
                        let left = (bar.start_ms / total_ms) * 100.0;
                        let width = ((bar.duration_ms / total_ms) * 100.0).max(0.4);
                        let top = bar.depth * row_h + 4;
                        let _ = style.set_property("left", &format!("{left:.3}%"));
                        let _ = style.set_property("width", &format!("{width:.3}%"));
                        let _ = style.set_property("top", &format!("{top}px"));
                    }
                }
            }
            Tab::BySelf | Tab::ByTotal => {
                el("profile-detail").set_hidden(true);
                let rows = if s.tab == Tab::BySelf {
                    &data.by_self
                } else {
                    &data.by_total
                };
                let mut html = String::from(
                    "<table class='prof-table'><thead><tr>\
                     <th>Function</th><th>Self</th><th>Self %</th><th>Total</th><th>Total %</th><th>Memory</th>\
                     </tr></thead><tbody>",
                );
                for row in rows {
                    if !query.is_empty() && !row.name.to_lowercase().contains(&query) {
                        continue;
                    }
                    let bar_pct = if s.tab == Tab::BySelf {
                        row.self_pct
                    } else {
                        row.total_pct
                    }
                    .clamp(0.0, 100.0);
                    write!(
                        html,
                        "<tr><td class='prof-fn'><code>{}</code></td>\
                         <td class='num'>{}</td>\
                         <td class='num'><span class='prof-pct'><span data-pct='{bar_pct:.1}'></span></span>{:.1}%</td>\
                         <td class='num'>{}</td>\
                         <td class='num'>{:.1}%</td>\
                         <td class='num'>{:.1} MB</td></tr>",
                        escape(&row.name),
                        escape(&format_ms(row.self_time_sec)),
                        row.self_pct,
                        escape(&format_ms(row.total_time_sec)),
                        row.total_pct,
                        row.mem_total_mb
                    )
                    .unwrap();
                }
                html.push_str("</tbody></table>");
                body.set_inner_html(&html);
                apply_pct_bars(&body);
            }
            Tab::ByLine => {
                el("profile-detail").set_hidden(true);
                if data.by_line.is_empty() {
                    body.set_inner_html(&empty(
                        "lines",
                        "No source line numbers recorded",
                        "Source files evaluated with keep.source = TRUE (such as source() or scripts) show per-line timing here.",
                    ));
                    return;
                }
                let mut html = String::from(
                    "<table class='prof-table'><thead><tr>\
                     <th>Location</th><th>Self</th><th>Self %</th><th>Total</th><th>Total %</th>\
                     </tr></thead><tbody>",
                );
                for row in &data.by_line {
                    if !query.is_empty() && !row.location.to_lowercase().contains(&query) {
                        continue;
                    }
                    let loc_cell = match (&row.file, row.line) {
                        (Some(file), Some(line)) => format!(
                            "<button type='button' class='prof-loc' data-file='{}' data-line='{line}'>{}</button>",
                            escape(file),
                            escape(&row.location)
                        ),
                        _ => format!("<code>{}</code>", escape(&row.location)),
                    };
                    let bar_pct = row.self_pct.clamp(0.0, 100.0);
                    write!(
                        html,
                        "<tr><td>{loc_cell}</td>\
                         <td class='num'>{}</td>\
                         <td class='num'><span class='prof-pct'><span data-pct='{bar_pct:.1}'></span></span>{:.1}%</td>\
                         <td class='num'>{}</td>\
                         <td class='num'>{:.1}%</td></tr>",
                        escape(&format_ms(row.self_time_sec)),
                        row.self_pct,
                        escape(&format_ms(row.total_time_sec)),
                        row.total_pct
                    )
                    .unwrap();
                }
                html.push_str("</tbody></table>");
                body.set_inner_html(&html);
                apply_pct_bars(&body);
            }
        }
    });
    render_detail();
}

fn apply_pct_bars(body: &HtmlElement) {
    if let Ok(nodes) = body.query_selector_all(".prof-pct > span[data-pct]") {
        for i in 0..nodes.length() {
            let Some(node) = nodes.item(i) else { continue };
            let el = node.unchecked_into::<HtmlElement>();
            if let Some(pct) = el.get_attribute("data-pct") {
                let _ = el.style().set_property("width", &format!("{pct}%"));
            }
        }
    }
}

pub(super) fn mount() {
    click("prof-tab-flame", || set_tab(Tab::Flame, false));
    click("prof-tab-self", || set_tab(Tab::BySelf, false));
    click("prof-tab-total", || set_tab(Tab::ByTotal, false));
    click("prof-tab-line", || set_tab(Tab::ByLine, false));
    if let Ok(Some(tablist)) = el("profile").query_selector("[role='tablist']") {
        listen(
            &tablist.unchecked_into::<HtmlElement>(),
            "keydown",
            |e: KeyboardEvent| {
                let cur = STATE.with_borrow(|s| s.tab);
                let idx = PROF_TABS.iter().position(|(_, t)| *t == cur).unwrap_or(0);
                let next = match e.key().as_str() {
                    "ArrowRight" => (idx + 1) % PROF_TABS.len(),
                    "ArrowLeft" => (idx + PROF_TABS.len() - 1) % PROF_TABS.len(),
                    "Home" => 0,
                    "End" => PROF_TABS.len() - 1,
                    _ => return,
                };
                e.prevent_default();
                set_tab(PROF_TABS[next].1, true);
            },
        );
    }
    listen(&el("profile-filter"), "input", |_: web_sys::Event| render());
    listen(&el("profile-body"), "click", |e: MouseEvent| {
        let Some(target) = e
            .target()
            .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
        else {
            return;
        };
        if let Some(loc) = target.closest("[data-file][data-line]").ok().flatten() {
            if let (Some(file), Some(line)) = (
                loc.get_attribute("data-file"),
                loc.get_attribute("data-line")
                    .and_then(|s| s.parse::<usize>().ok()),
            ) {
                send(Action::GotoFile { file: &file, line });
            }
            return;
        }
        if let Some(btn) = target.closest("[data-bar]").ok().flatten()
            && let Some(idx) = btn
                .get_attribute("data-bar")
                .and_then(|s| s.parse::<usize>().ok())
        {
            STATE.with_borrow_mut(|s| s.selected_bar = Some(idx));
            render();
        }
    });
    listen(&el("profile-detail"), "click", |e: MouseEvent| {
        let Some(target) = e
            .target()
            .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
        else {
            return;
        };
        if let Some(loc) = target.closest("[data-file][data-line]").ok().flatten()
            && let (Some(file), Some(line)) = (
                loc.get_attribute("data-file"),
                loc.get_attribute("data-line")
                    .and_then(|s| s.parse::<usize>().ok()),
            )
        {
            send(Action::GotoFile { file: &file, line });
        }
    });
}
