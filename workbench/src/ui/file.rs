// A file in its own tab, shown in the Source pane like a script, with Console, Environment
// and Plots around it. The host sends PNG, JPEG and SVG as they are. The runtime draws one
// page of a PDF or TIFF at this page's pixel ratio, so the page asks for it when it shows.
use super::*;
use serde::Deserialize;
use std::cell::Cell;
use web_sys::HtmlImageElement;

#[derive(Deserialize)]
pub(super) struct Shown {
    name: String,
    folder: String,
    detail: String,
    loading: bool,
    page: usize,
    pages: usize,
    image: Option<String>,
    width: Option<f64>,
    error: Option<String>,
}

// The page shown and the page count.
thread_local! { static PAGE: Cell<(usize, usize)> = const { Cell::new((0, 1)) }; }

fn request(page: usize) {
    let scale = web_sys::window()
        .unwrap()
        .device_pixel_ratio()
        .clamp(0.25, 8.0);
    el("file-stage").set_attribute("aria-busy", "true").unwrap();
    send(Action::OpenFile { page, scale });
}

pub(super) fn show(file: Shown) {
    el("editor").set_hidden(true);
    el("source-header").set_hidden(true);
    el("file").set_hidden(false);
    let title = el("file-title");
    title.set_text_content(Some(&file.name));
    title.set_title(&format!("{} in {}", file.name, file.folder));
    el("file-detail").set_text_content(Some(&file.detail));
    PAGE.set((file.page, file.pages));
    el("file-pages").set_hidden(file.pages < 2);
    el("file-page").set_text_content(Some(&format!("Page {} of {}", file.page + 1, file.pages)));
    disabled("file-prev", file.page == 0);
    disabled("file-next", file.page + 1 >= file.pages);
    let state = el("file-state");
    let image: HtmlImageElement = el("file-image").unchecked_into();
    if file.loading {
        state.set_text_content(Some(&format!("Opening {}…", file.name)));
        return request(file.page);
    }
    el("file-stage")
        .set_attribute("aria-busy", "false")
        .unwrap();
    // A failed page keeps the last image, dimmed, under the reason.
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
    // A drawn page has more pixels than CSS pixels on a high-density screen.
    match file.width {
        Some(width) => image.style().set_property("width", &format!("{width}px")),
        None => image.style().remove_property("width").map(drop),
    }
    .unwrap();
    image.set_src(&url);
    image.set_hidden(false);
}

pub(super) fn mount() {
    let turn = |step: isize| {
        let (page, pages) = PAGE.get();
        let Some(next) = page.checked_add_signed(step).filter(|&p| p < pages) else {
            return;
        };
        el("file-state").set_text_content(Some(&format!("Opening page {}…", next + 1)));
        request(next);
    };
    click("file-prev", move || turn(-1));
    click("file-next", move || turn(1));
}
