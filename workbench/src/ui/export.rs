// Save Plot as Image, like RStudio's dialog. R draws the preview, the file and the clipboard
// image from the same recording. Pixels are what the file gets. In inches or centimetres the
// physical size is what the user typed, so a new resolution keeps it and changes the pixels.
use super::*;
use crate::{MAX_PIXELS, Unit, other_side, pixels, rename, show};
use web_sys::{HtmlDialogElement, PointerEvent};

// R's agg devices take the resolution as a scale of 96 dpi, and the host allows up to 16×.
const MAX_DPI: u32 = 1536;

// Name, pixels, resolution and the unit the size reads best in.
const PRESETS: [(&str, u32, u32, u32, Unit); 4] = [
    ("slide", 1200, 800, 150, Unit::Px),
    ("wide", 2000, 1125, 150, Unit::Px),
    ("report", 1800, 1200, 300, Unit::In),
    ("a4", 2480, 3508, 300, Unit::Cm),
];

// What the next export starts with. The host keeps it, because the dialog's page closes.
#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct Settings {
    file: String,
    format: String,
    width: u32,
    height: u32,
    dpi: u32,
    unit: String,
    linked: bool,
    open: bool,
}

struct Dialog {
    // The size of the Plots pane when the dialog has a page of its own.
    pane: Option<(u32, u32)>,
    width: u32,
    height: u32,
    dpi: u32,
    unit: Unit,
    linked: bool,
    // Width ÷ height kept while the lock is closed.
    ratio: f64,
    actual: bool,
    // Screen pixels per exported pixel in the shown preview.
    shown: f64,
    saving: bool,
    drag: Option<(f64, f64, u32, u32)>,
}

impl Default for Dialog {
    fn default() -> Self {
        Dialog {
            pane: None,
            width: 672,
            height: 504,
            dpi: 96,
            unit: Unit::Px,
            linked: true,
            ratio: 672.0 / 504.0,
            actual: false,
            shown: 1.0,
            saving: false,
            drag: None,
        }
    }
}

thread_local! { static DIALOG: RefCell<Dialog> = RefCell::default(); }

fn dialog() -> HtmlDialogElement {
    el("export-dialog").unchecked_into()
}

pub(super) fn is_open() -> bool {
    dialog().open()
}

fn format() -> String {
    el("export-format")
        .query_selector("input:checked")
        .ok()
        .flatten()
        .map(|input| input.unchecked_into::<HtmlInputElement>().value())
        .unwrap_or_else(|| "png".to_owned())
}

// Busy, but still focusable, so a keyboard user keeps their place.
fn busy(id: &str, yes: bool) {
    el(id)
        .set_attribute("aria-disabled", &yes.to_string())
        .unwrap();
}

fn status(text: &str) {
    el("export-status").set_inner_text(text);
}

impl Dialog {
    fn pane(&self) -> (u32, u32) {
        self.pane.unwrap_or_else(|| {
            let canvas = el("plot-canvas");
            (
                canvas.client_width().max(1) as u32,
                canvas.client_height().max(1) as u32,
            )
        })
    }

    // Writes every derived label. Fields are rewritten only when the user is not typing in them.
    fn refresh(&self, keep: Option<&str>) {
        for (id, value) in [("export-width", self.width), ("export-height", self.height)] {
            if keep != Some(id) {
                field(id).set_value(&show(value, self.unit, self.dpi));
                el(id).remove_attribute("aria-invalid").unwrap();
            }
        }
        if keep != Some("export-dpi") {
            field("export-dpi").set_value(&self.dpi.to_string());
            el("export-dpi").remove_attribute("aria-invalid").unwrap();
        }
        select_box("export-unit").set_value(self.unit.name());
        el("export-lock")
            .set_attribute("aria-pressed", &self.linked.to_string())
            .unwrap();
        let inches = |n: u32| show(n, Unit::In, self.dpi);
        el("export-inches").set_inner_text(&format!(
            "dpi · {} × {} in",
            inches(self.width),
            inches(self.height)
        ));
        el("export-size").set_inner_text(&format!("{} × {} px", self.width, self.height));
        let pane = self.pane();
        let presets = el("export-presets").query_selector_all("button").unwrap();
        for i in 0..presets.length() {
            let button = presets.item(i).unwrap().unchecked_into::<HtmlElement>();
            let name = button.get_attribute("data-preset").unwrap_or_default();
            let size = PRESETS
                .iter()
                .find(|p| p.0 == name)
                .map_or((pane.0, pane.1, 96), |p| (p.1, p.2, p.3));
            let pressed = size == (self.width, self.height, self.dpi);
            button
                .set_attribute("aria-pressed", &pressed.to_string())
                .unwrap();
        }
    }

    // R draws the preview with the file's layout in inches, but only as many pixels as the
    // preview shows. A large size never makes R allocate that raster until 100 % is chosen.
    fn preview(&mut self) {
        let ratio = web_sys::window().unwrap().device_pixel_ratio();
        let stage = el("export-stage");
        let room = (
            f64::from(stage.client_width() - 48).max(1.0),
            f64::from(stage.client_height() - 88).max(1.0),
        );
        let fit = (room.0 * ratio / f64::from(self.width))
            .min(room.1 * ratio / f64::from(self.height))
            .min(1.0);
        let scale = if self.actual { 1.0 } else { fit };
        self.shown = scale / ratio;
        self.frame();
        el("export-fit").set_inner_text(&if self.actual {
            "Fit".to_owned()
        } else {
            format!("Fit · {} %", (fit * 100.0).round())
        });
        for (id, on) in [("export-fit", !self.actual), ("export-actual", self.actual)] {
            el(id)
                .set_attribute("aria-pressed", &on.to_string())
                .unwrap();
        }
        send(Action::PlotSize {
            view: "preview",
            width: (f64::from(self.width) * scale).round().max(1.0) as u32,
            height: (f64::from(self.height) * scale).round().max(1.0) as u32,
            scale: scale * f64::from(self.dpi) / 96.0,
            closed: false,
            colors: None,
        });
    }

    // The preview box at its true proportions. While dragging, the browser scales the last image.
    fn frame(&self) {
        let style = el("export-frame").style();
        style
            .set_property(
                "width",
                &format!("{}px", f64::from(self.width) * self.shown),
            )
            .unwrap();
        style
            .set_property(
                "height",
                &format!("{}px", f64::from(self.height) * self.shown),
            )
            .unwrap();
    }

    fn resize(&mut self, width: u32, height: u32) {
        self.width = width;
        self.height = height;
        if !self.linked {
            self.ratio = f64::from(width) / f64::from(height);
        }
    }
}

pub(super) fn follow(page: usize, total: usize) {
    el("export-plot").set_inner_text(&format!("Plot {page} of {total}"));
    if total == 0 && is_open() {
        dialog().close();
    }
}

// The host opens this page over the window for a pane, which has no room for the dialog.
pub(super) fn open_alone(settings: Option<Settings>, width: u32, height: u32) {
    DIALOG.with_borrow_mut(|d| {
        d.pane = Some((width, height));
        if let Some(settings) = settings {
            field("export-file").set_value(&settings.file);
            field("export-open").set_checked(settings.open);
            let format = format!("input[value='{}']", settings.format);
            if let Ok(Some(input)) = el("export-format").query_selector(&format) {
                input.unchecked_into::<HtmlInputElement>().set_checked(true);
            }
            d.linked = settings.linked;
            d.dpi = settings.dpi;
            d.unit = Unit::parse(&settings.unit);
            d.width = settings.width;
            d.height = settings.height;
            d.ratio = f64::from(d.width) / f64::from(d.height);
            d.refresh(None);
        }
    });
    if !is_open() {
        open();
    }
}

fn open() {
    let file = field("export-file");
    if file.value().is_empty() {
        file.set_value(&rename("Rplot", &format()));
    }
    status("");
    DIALOG.with_borrow_mut(|d| {
        if field("export-width").value().is_empty() {
            let (width, height) = d.pane();
            d.resize(width, height);
            d.ratio = f64::from(width) / f64::from(height);
        }
        d.refresh(None);
    });
    send(Action::ExportFolder { browse: false });
    dialog().show_modal().unwrap();
    DIALOG.with_borrow_mut(Dialog::preview);
    focus("export-file");
}

pub(super) fn saved(error: Option<String>, cancelled: bool) {
    DIALOG.with_borrow_mut(|d| d.saving = false);
    busy("export-save", false);
    match error {
        // A result that arrives after the dialog closed belongs to the Plots toolbar.
        Some(error) if !is_open() => {
            el("plot-status").set_inner_text(&format!("Not saved · {error}"))
        }
        Some(error) => status(&error),
        None if cancelled => status("Not saved."),
        None => dialog().close(),
    }
}

pub(super) fn copied(error: Option<String>) {
    let text = match error {
        Some(error) => format!("Not copied · {error}"),
        None => "Copied to the clipboard".to_owned(),
    };
    if is_open() {
        status(&text);
    } else {
        el("plot-status").set_inner_text(&text);
    }
}

fn copy(width: u32, height: u32, scale: f64) {
    UI.with_borrow(|ui| {
        if let Some(id) = ui.plot_id {
            copy_event(
                serde_wasm_bindgen::to_value(&Action::CopyPlot {
                    id,
                    session: &ui.session,
                    width,
                    height,
                    scale,
                })
                .unwrap(),
            );
        }
    });
}

fn typed(id: &'static str) {
    DIALOG.with_borrow_mut(|d| {
        let input = field(id);
        if id == "export-dpi" {
            let Some(dpi) = input
                .value()
                .trim()
                .parse::<u32>()
                .ok()
                .filter(|n| (1..=MAX_DPI).contains(n))
            else {
                el(id).set_attribute("aria-invalid", "true").unwrap();
                return status(&format!("Enter a resolution from 1 to {MAX_DPI} dpi."));
            };
            el(id).remove_attribute("aria-invalid").unwrap();
            // Pixels stay put, unless the size was typed in inches or centimetres.
            let factor = f64::from(dpi) / f64::from(d.dpi);
            if d.unit != Unit::Px {
                let scaled = |n: u32| (f64::from(n) * factor).round().clamp(1.0, MAX_PIXELS) as u32;
                let (width, height) = (scaled(d.width), scaled(d.height));
                d.resize(width, height);
            }
            d.dpi = dpi;
        } else {
            let Some(value) = pixels(&input.value(), d.unit, d.dpi) else {
                el(id).set_attribute("aria-invalid", "true").unwrap();
                return status("Enter a positive size.");
            };
            el(id).remove_attribute("aria-invalid").unwrap();
            let width = id == "export-width";
            let other = if d.linked {
                other_side(value, d.ratio, width)
            } else if width {
                d.height
            } else {
                d.width
            };
            let (w, h) = if width {
                (value, other)
            } else {
                (other, value)
            };
            d.resize(w, h);
        }
        status("");
        d.refresh(Some(id));
        d.preview();
    });
}

fn remember() {
    if view_mode() == ViewMode::Workbench {
        return;
    }
    DIALOG.with_borrow(|d| {
        send(Action::ExportSettings {
            settings: Settings {
                file: field("export-file").value(),
                format: format(),
                width: d.width,
                height: d.height,
                dpi: d.dpi,
                unit: d.unit.name().to_owned(),
                linked: d.linked,
                open: field("export-open").checked(),
            },
        })
    });
}

pub(super) fn mount() {
    click("export", || {
        if view_mode() == ViewMode::Workbench {
            return open();
        }
        UI.with_borrow(|ui| {
            if let Some(id) = ui.plot_id {
                send(Action::Plot {
                    action: "openExport",
                    id,
                    session: &ui.session,
                });
            }
        });
    });
    click("export-close", || dialog().close());
    click("export-cancel", || dialog().close());
    // Escape, Cancel and Close all end here.
    listen(&dialog(), "close", |_: web_sys::Event| {
        DIALOG.with_borrow_mut(|d| d.drag = None);
        send(Action::PlotSize {
            view: "preview",
            width: 0,
            height: 0,
            scale: 1.0,
            closed: true,
            colors: None,
        });
        if view_mode() == ViewMode::Workbench {
            return focus("export");
        }
        remember();
        send(Action::ExportClosed);
    });
    // VS Code can close the page without a word, as when the saved file opens.
    for change in ["input", "change", "click"] {
        listen(&dialog(), change, |_: web_sys::Event| remember());
    }
    for id in ["export-width", "export-height", "export-dpi"] {
        listen(&el(id), "input", move |_: web_sys::Event| typed(id));
    }
    listen(&el("export-unit"), "change", |_: web_sys::Event| {
        DIALOG.with_borrow_mut(|d| {
            d.unit = Unit::parse(&select_box("export-unit").value());
            d.refresh(None);
        })
    });
    click("export-lock", || {
        DIALOG.with_borrow_mut(|d| {
            d.linked = !d.linked;
            d.ratio = f64::from(d.width) / f64::from(d.height);
            d.refresh(None);
        })
    });
    listen(&el("export-format"), "change", |_: web_sys::Event| {
        let file = field("export-file");
        file.set_value(&rename(&file.value(), &format()));
    });
    listen(&el("export-presets"), "click", |e: MouseEvent| {
        let Some(name) = e
            .target()
            .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
            .and_then(|t| t.closest("[data-preset]").ok().flatten())
            .and_then(|t| t.get_attribute("data-preset"))
        else {
            return;
        };
        DIALOG.with_borrow_mut(|d| {
            let (width, height, dpi, unit) = match PRESETS.iter().find(|p| p.0 == name) {
                Some(&(_, w, h, dpi, unit)) => (w, h, dpi, unit),
                None => {
                    let (w, h) = d.pane();
                    (w, h, 96, Unit::Px)
                }
            };
            d.width = width;
            d.height = height;
            d.ratio = f64::from(width) / f64::from(height);
            d.dpi = dpi;
            d.unit = unit;
            status("");
            d.refresh(None);
            d.preview();
        });
    });
    for (id, actual) in [("export-fit", false), ("export-actual", true)] {
        click(id, move || {
            DIALOG.with_borrow_mut(|d| {
                d.actual = actual;
                d.preview();
            })
        });
    }
    click("export-browse", || {
        send(Action::ExportFolder { browse: true })
    });
    click("export-copy", || {
        status("Copying…");
        let (width, height, dpi) = DIALOG.with_borrow(|d| (d.width, d.height, d.dpi));
        copy(width, height, f64::from(dpi) / 96.0);
    });
    // The toolbar copies the plot as the pane shows it, in the plot's own colours.
    click("copy-plot", || {
        el("plot-status").set_inner_text("Copying…");
        let ratio = web_sys::window().unwrap().device_pixel_ratio();
        let (width, height) = DIALOG.with_borrow(Dialog::pane);
        let device = |n: u32| (f64::from(n) * ratio).round().max(1.0) as u32;
        copy(device(width), device(height), ratio);
    });
    click("export-save", || {
        let name = field("export-file").value();
        if name.trim().is_empty() {
            return status("Enter a file name.");
        }
        UI.with_borrow(|ui| {
            let Some(id) = ui.plot_id else { return };
            DIALOG.with_borrow_mut(|d| {
                if d.saving {
                    return;
                }
                d.saving = true;
                status("Saving…");
                busy("export-save", true);
                send(Action::ExportPlot {
                    action: "export",
                    id,
                    session: &ui.session,
                    format: &format(),
                    width: d.width,
                    height: d.height,
                    dpi: d.dpi,
                    name: name.trim(),
                    open: field("export-open").checked(),
                });
            });
        });
    });
    // Drag the corner to resize. The browser scales the last image until the pointer lets go.
    let handle = el("export-handle");
    listen(&handle, "pointerdown", |e: PointerEvent| {
        el("export-handle")
            .set_pointer_capture(e.pointer_id())
            .unwrap();
        DIALOG.with_borrow_mut(|d| {
            d.drag = Some((
                f64::from(e.client_x()),
                f64::from(e.client_y()),
                d.width,
                d.height,
            ));
        });
        e.prevent_default();
    });
    listen(&handle, "pointermove", |e: PointerEvent| {
        DIALOG.with_borrow_mut(|d| {
            let Some((x, y, width, height)) = d.drag else {
                return;
            };
            let grow = |start: u32, delta: f64| {
                (f64::from(start) + delta / d.shown)
                    .round()
                    .clamp(1.0, MAX_PIXELS) as u32
            };
            let w = grow(width, f64::from(e.client_x()) - x);
            let h = if d.linked {
                other_side(w, d.ratio, true)
            } else {
                grow(height, f64::from(e.client_y()) - y)
            };
            d.resize(w, h);
            d.refresh(None);
            d.frame();
        });
    });
    for name in ["pointerup", "pointercancel"] {
        listen(&handle, name, |_: PointerEvent| {
            DIALOG.with_borrow_mut(|d| {
                if d.drag.take().is_some() {
                    d.preview();
                }
            })
        });
    }
}
