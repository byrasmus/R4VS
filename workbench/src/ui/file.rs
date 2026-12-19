// A file in its own tab, shown in the Source pane like a script, with Console, Environment
// and Plots around it. The host sends PNG, JPEG and SVG as they are. The runtime draws a
// PDF or TIFF at this page's pixel ratio, so the page asks for it when it shows.
use super::*;
use serde::Deserialize;
use web_sys::HtmlImageElement;

#[derive(Deserialize)]
pub(super) struct Shown {
    name: String,
    folder: String,
    detail: String,
    loading: bool,
    image: Option<String>,
    width: Option<f64>,
    error: Option<String>,
}

fn request() {
    let scale = web_sys::window()
        .unwrap()
        .device_pixel_ratio()
        .clamp(0.25, 8.0);
    el("file-stage").set_attribute("aria-busy", "true").unwrap();
    send(Action::OpenFile { scale });
}

pub(super) fn show(file: Shown) {
    el("editor").set_hidden(true);
    el("source-header").set_hidden(true);
    el("file").set_hidden(false);
    let title = el("file-title");
    title.set_text_content(Some(&file.name));
    title.set_title(&format!("{} in {}", file.name, file.folder));
    el("file-detail").set_text_content(Some(&file.detail));
    let state = el("file-state");
    let image: HtmlImageElement = el("file-image").unchecked_into();
    if file.loading {
        state.set_text_content(Some(&format!("Opening {}…", file.name)));
        return request();
    }
    el("file-stage")
        .set_attribute("aria-busy", "false")
        .unwrap();
    // A failed draw keeps the last image, dimmed, under the reason.
    el("file-stage")
        .class_list()
        .toggle_with_force("stale", file.error.is_some())
        .unwrap();
    state.set_text_content(file.error.as_deref());
    let Some(url) = file.image else {
        image.set_hidden(true);
        return;
    };
    image.set_alt(&file.name);
    // A drawn file has more pixels than CSS pixels on a high-density screen.
    match file.width {
        Some(width) => image.style().set_property("width", &format!("{width}px")),
        None => image.style().remove_property("width").map(drop),
    }
    .unwrap();
    image.set_src(&url);
    image.set_hidden(false);
}
