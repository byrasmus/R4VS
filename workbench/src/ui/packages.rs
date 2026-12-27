// The Packages panel: installed packages with attach/detach, Help links, Install (CRAN or local archive),
// Update (outdated packages check + selective update), confirmed Remove, and Refresh.
use super::*;

#[derive(Deserialize, Clone)]
pub(super) struct OutdatedPackage {
    pub(super) name: String,
    pub(super) installed: String,
    pub(super) available: String,
}

#[derive(Clone, PartialEq, Eq)]
struct RemoveTarget {
    name: String,
    version: String,
    lib_path: Option<String>,
}

#[derive(Default)]
struct Pane {
    outdated: Vec<OutdatedPackage>,
    remove_target: Option<RemoveTarget>,
}

thread_local! { static PANE: RefCell<Pane> = RefCell::default(); }

pub(super) fn render(ui: &Ui) {
    if !owns_pane("packages") {
        return;
    }
    let query = field("package-filter").value().to_lowercase();
    let mut rows = String::new();
    let mut count = 0;
    for (i, package) in ui.packages.iter().enumerate() {
        let title = package.title.as_deref().unwrap_or_default();
        if !package.name.to_lowercase().contains(&query) && !title.to_lowercase().contains(&query) {
            continue;
        }
        count += 1;
        let fixed = if package.name == "base" {
            " disabled"
        } else {
            ""
        };
        let is_base = package.priority.as_deref() == Some("base") || package.name == "base";
        let (name, title) = (escape(&package.name), escape(title));
        let remove = if is_base {
            "<span class='pkg-remove-pad'></span>".to_owned()
        } else {
            format!(
                "<button type='button' class='pkg-remove' data-remove='{i}' title='Remove {name}' aria-label='Remove {name}'>\
                 <svg><use href='#i-trash'/></svg></button>"
            )
        };
        write!(
            rows,
            "<div class='package'>\
             <button role='checkbox' aria-label='Attach {name}' data-package='{i}'{fixed}></button>\
             <button data-index='{i}'>{name}</button><small>{title}</small><small>{}</small>{remove}</div>",
            escape(&package.version)
        )
        .unwrap();
    }
    if rows.is_empty() && !ui.packages.is_empty() {
        rows = empty("search", "No matches", "Try another name.");
    }
    el("package-count").set_inner_text(&if ui.packages.is_empty() {
        String::new()
    } else {
        count.to_string()
    });
    el("library").set_inner_html(&rows);
    check_attached(ui);
    // Close any open Remove confirmation if its target package disappeared or changed version/library.
    let stale_remove = PANE.with_borrow(|pane| {
        pane.remove_target.as_ref().is_some_and(|target| {
            !ui.packages.iter().any(|p| {
                p.name == target.name
                    && p.version == target.version
                    && p.lib_path == target.lib_path
            })
        })
    });
    if stale_remove {
        close_remove(false);
    }
    let busy = !ui.ready || ui.submitted.is_some();
    disabled("pkg-install", busy);
    disabled("pkg-update", busy);
    disabled("pkg-refresh", !ui.ready);
}

pub(super) fn check_attached(ui: &Ui) {
    if !owns_pane("packages") {
        return;
    }
    let boxes = el("library").query_selector_all("[data-package]").unwrap();
    for i in 0..boxes.length() {
        let item: HtmlElement = boxes.item(i).unwrap().unchecked_into();
        let index: usize = item.get_attribute("data-package").unwrap().parse().unwrap();
        if let Some(pkg) = ui.packages.get(index) {
            let on = ui.source.attached.contains(&pkg.name);
            item.set_attribute("aria-checked", if on { "true" } else { "false" })
                .unwrap();
        }
    }
}

pub(super) fn sync_state(ui: &Ui) {
    if !owns_pane("packages") {
        return;
    }
    let busy = !ui.ready || ui.submitted.is_some();
    disabled("pkg-install", busy);
    disabled("pkg-update", busy);
    disabled("pkg-refresh", !ui.ready);
}

fn sync_install_mode() {
    let archive = select_box("pkg-install-from").value() == "archive";
    el("pkg-install-names-label").set_hidden(archive);
    el("pkg-install-cran-row").set_hidden(archive);
    el("pkg-install-deps-row").set_hidden(archive);
    el("pkg-install-archive-label").set_hidden(!archive);
    el("pkg-install-archive-row").set_hidden(!archive);
}

pub(super) fn open_install() {
    if !owns_pane("packages") || el("pkg-install").has_attribute("disabled") {
        return;
    }
    close_update(false);
    close_remove(false);
    el("pkg-install-error").set_hidden(true);
    sync_install_mode();
    el("pkg-install-form").set_hidden(false);
    el("pkg-install")
        .set_attribute("aria-expanded", "true")
        .unwrap();
    if select_box("pkg-install-from").value() == "archive" {
        focus("pkg-install-archive");
    } else {
        focus("pkg-install-names");
    }
}

pub(super) fn close_install(restore: bool) {
    if el("pkg-install-form").hidden() {
        return;
    }
    el("pkg-install-form").set_hidden(true);
    el("pkg-install")
        .set_attribute("aria-expanded", "false")
        .unwrap();
    if restore {
        focus("pkg-install");
    }
}

pub(super) fn submit_install() {
    let mode = select_box("pkg-install-from").value();
    let (session, ready) =
        UI.with_borrow(|ui| (ui.session.clone(), ui.ready && ui.submitted.is_none()));
    if !ready {
        show_install_error("Wait until R is ready before installing packages.");
        return;
    }
    if mode == "archive" {
        let archive = field("pkg-install-archive").value();
        let archive = archive.trim();
        if archive.is_empty() {
            show_install_error("Choose or enter a local package archive (.tar.gz, .tgz, or .zip).");
            return;
        }
        el("pkg-install-error").set_hidden(true);
        close_install(false);
        send(Action::PackageOp {
            action: "install",
            session: &session,
            packages: None,
            archive: Some(archive),
            dependencies: None,
            lib_path: None,
        });
    } else {
        let names_raw = field("pkg-install-names").value();
        let names: Vec<String> = names_raw
            .split(|c: char| c.is_whitespace() || c == ',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
        if names.is_empty() {
            show_install_error("Enter one or more package names (e.g. dplyr, tidyr).");
            return;
        }
        let deps = field("pkg-install-deps").checked();
        el("pkg-install-error").set_hidden(true);
        close_install(false);
        send(Action::PackageOp {
            action: "install",
            session: &session,
            packages: Some(&names),
            archive: None,
            dependencies: Some(deps),
            lib_path: None,
        });
    }
}

fn show_install_error(text: &str) {
    let err = el("pkg-install-error");
    err.set_inner_text(text);
    err.set_hidden(false);
}

pub(super) fn picked_archive(path: &str) {
    if !owns_pane("packages") {
        return;
    }
    select_box("pkg-install-from").set_value("archive");
    sync_install_mode();
    field("pkg-install-archive").set_value(path);
    el("pkg-install-error").set_hidden(true);
    focus("pkg-install-archive");
}

pub(super) fn open_update() {
    if !owns_pane("packages") || el("pkg-update").has_attribute("disabled") {
        return;
    }
    close_install(false);
    close_remove(false);
    let session = UI.with_borrow(|ui| ui.session.clone());
    PANE.with_borrow_mut(|pane| {
        pane.outdated.clear();
    });
    el("pkg-update-status").set_inner_text("Checking repositories for updates…");
    el("pkg-update-list").set_inner_html("");
    disabled("pkg-update-go", true);
    el("pkg-update-form").set_hidden(false);
    el("pkg-update")
        .set_attribute("aria-expanded", "true")
        .unwrap();
    focus("pkg-update-cancel");
    send(Action::PackageOp {
        action: "outdated",
        session: &session,
        packages: None,
        archive: None,
        dependencies: None,
        lib_path: None,
    });
}

pub(super) fn close_update(restore: bool) {
    if el("pkg-update-form").hidden() {
        return;
    }
    el("pkg-update-form").set_hidden(true);
    el("pkg-update")
        .set_attribute("aria-expanded", "false")
        .unwrap();
    if restore {
        focus("pkg-update");
    }
}

pub(super) fn show_outdated(
    session: &str,
    items: Option<Vec<OutdatedPackage>>,
    error: Option<&str>,
) {
    if !owns_pane("packages") {
        return;
    }
    let matches_session = UI.with_borrow(|ui| ui.session == session);
    if !matches_session {
        return;
    }
    PANE.with_borrow_mut(|pane| {
        pane.outdated = items.unwrap_or_default();
    });
    if let Some(error) = error {
        el("pkg-update-status").set_inner_text(&format!("Could not check for updates: {error}"));
        el("pkg-update-list").set_inner_html("");
        disabled("pkg-update-go", true);
        return;
    }
    let rows = PANE.with_borrow(|pane| {
        if pane.outdated.is_empty() {
            return String::new();
        }
        let mut html = String::new();
        for (i, pkg) in pane.outdated.iter().enumerate() {
            write!(
                html,
                "<label class='pkg-update-row'><input type='checkbox' data-update='{i}' checked /> \
                 <strong>{}</strong> <span class='subtle'>{} → {}</span></label>",
                escape(&pkg.name),
                escape(&pkg.installed),
                escape(&pkg.available)
            )
            .unwrap();
        }
        html
    });
    let count = PANE.with_borrow(|pane| pane.outdated.len());
    if count == 0 {
        el("pkg-update-status").set_inner_text("All installed packages are up to date.");
        el("pkg-update-list").set_inner_html("");
        disabled("pkg-update-go", true);
    } else {
        let noun = if count == 1 { "package" } else { "packages" };
        el("pkg-update-status").set_inner_text(&format!("{count} {noun} can be updated:"));
        el("pkg-update-list").set_inner_html(&rows);
        disabled("pkg-update-go", false);
    }
}

fn confirm_update() {
    let boxes = el("pkg-update-list")
        .query_selector_all("input[data-update]:checked")
        .unwrap();
    let selected: Vec<String> = PANE.with_borrow(|pane| {
        let mut names = Vec::new();
        for i in 0..boxes.length() {
            if let Some(el) = boxes.item(i)
                && let Some(idx) = el
                    .unchecked_into::<HtmlElement>()
                    .get_attribute("data-update")
                    .and_then(|s| s.parse::<usize>().ok())
                && let Some(pkg) = pane.outdated.get(idx)
            {
                names.push(pkg.name.clone());
            }
        }
        names
    });
    if selected.is_empty() {
        return;
    }
    close_update(false);
    let session = UI.with_borrow(|ui| ui.session.clone());
    send(Action::PackageOp {
        action: "update",
        session: &session,
        packages: Some(&selected),
        archive: None,
        dependencies: None,
        lib_path: None,
    });
}

fn open_remove(index: usize) {
    let info = UI.with_borrow(|ui| {
        let pkg = ui.packages.get(index)?;
        if pkg.priority.as_deref() == Some("base") || pkg.name == "base" {
            return None;
        }
        Some((
            RemoveTarget {
                name: pkg.name.clone(),
                version: pkg.version.clone(),
                lib_path: pkg.lib_path.clone(),
            },
            ui.label.clone(),
        ))
    });
    let Some((target, label)) = info else {
        return;
    };
    close_install(false);
    close_update(false);
    el("pkg-remove-title").set_inner_text(&format!(
        "Remove package {} ({})?",
        target.name, target.version
    ));
    let mut detail = String::new();
    if !label.is_empty() {
        detail.push_str(&label);
        detail.push('\n');
    }
    if let Some(lib) = target.lib_path.as_deref().filter(|s| !s.is_empty()) {
        detail.push_str(&format!("Library: {lib}\n"));
    }
    detail.push_str(
        "Detaches the package if loaded and deletes it from the library using remove.packages(). This can't be undone.",
    );
    PANE.with_borrow_mut(|pane| pane.remove_target = Some(target));
    el("pkg-remove-text").set_inner_text(&detail);
    el("pkg-remove-confirm").set_hidden(false);
    // Safe default focus on Cancel.
    focus("pkg-remove-cancel");
}

pub(super) fn close_remove(restore: bool) {
    if el("pkg-remove-confirm").hidden() {
        return;
    }
    el("pkg-remove-confirm").set_hidden(true);
    let target = PANE.with_borrow_mut(|pane| pane.remove_target.take());
    if restore
        && let Some(target) = target
        && let Some(idx) = UI.with_borrow(|ui| {
            ui.packages
                .iter()
                .position(|p| p.name == target.name && p.lib_path == target.lib_path)
        })
        && let Ok(Some(btn)) = el("library").query_selector(&format!("[data-remove='{idx}']"))
    {
        let _ = btn.unchecked_into::<HtmlElement>().focus();
    }
}

fn confirm_remove() {
    let target = PANE.with_borrow_mut(|pane| pane.remove_target.take());
    el("pkg-remove-confirm").set_hidden(true);
    let Some(target) = target else {
        return;
    };
    let (session, still_matches) = UI.with_borrow(|ui| {
        let ok = ui.packages.iter().any(|p| {
            p.name == target.name && p.version == target.version && p.lib_path == target.lib_path
        });
        (ui.session.clone(), ok)
    });
    if !still_matches {
        return;
    }
    let names = [target.name];
    send(Action::PackageOp {
        action: "remove",
        session: &session,
        packages: Some(&names),
        archive: None,
        dependencies: None,
        lib_path: target.lib_path.as_deref(),
    });
}

pub(super) fn close_all() {
    close_install(false);
    close_update(false);
    close_remove(false);
}

pub(super) fn mount() {
    listen(&el("pkg-install"), "click", |_: web_sys::Event| {
        if el("pkg-install-form").hidden() {
            open_install();
        } else {
            close_install(true);
        }
    });
    listen(&el("pkg-install-from"), "change", |_: web_sys::Event| {
        sync_install_mode();
    });
    listen(&el("pkg-install-browse"), "click", |_: web_sys::Event| {
        let session = UI.with_borrow(|ui| ui.session.clone());
        send(Action::PackageOp {
            action: "browse",
            session: &session,
            packages: None,
            archive: None,
            dependencies: None,
            lib_path: None,
        });
    });
    listen(&el("pkg-install-cancel"), "click", |_: web_sys::Event| {
        close_install(true);
    });
    listen(&el("pkg-install-go"), "click", |_: web_sys::Event| {
        submit_install();
    });
    listen(&el("pkg-update"), "click", |_: web_sys::Event| {
        if el("pkg-update-form").hidden() {
            open_update();
        } else {
            close_update(true);
        }
    });
    listen(&el("pkg-update-cancel"), "click", |_: web_sys::Event| {
        close_update(true);
    });
    listen(&el("pkg-update-go"), "click", |_: web_sys::Event| {
        confirm_update();
    });
    listen(&el("pkg-update-all"), "click", |_: web_sys::Event| {
        let boxes = el("pkg-update-list")
            .query_selector_all("input[data-update]")
            .unwrap();
        for i in 0..boxes.length() {
            if let Some(el) = boxes.item(i) {
                el.unchecked_into::<HtmlInputElement>().set_checked(true);
            }
        }
    });
    listen(&el("pkg-update-none"), "click", |_: web_sys::Event| {
        let boxes = el("pkg-update-list")
            .query_selector_all("input[data-update]")
            .unwrap();
        for i in 0..boxes.length() {
            if let Some(el) = boxes.item(i) {
                el.unchecked_into::<HtmlInputElement>().set_checked(false);
            }
        }
    });
    listen(&el("pkg-refresh"), "click", |_: web_sys::Event| {
        UI.with_borrow_mut(Ui::load_packages);
    });
    listen(&el("pkg-remove-cancel"), "click", |_: web_sys::Event| {
        close_remove(true);
    });
    listen(&el("pkg-remove-go"), "click", |_: web_sys::Event| {
        confirm_remove();
    });
    listen(&el("library"), "click", |e: MouseEvent| {
        if let Some(index) = row_index(&e, "data-package") {
            UI.with_borrow_mut(|ui| ui.toggle_package(index));
        } else if let Some(index) = row_index(&e, "data-index") {
            UI.with_borrow(|ui| {
                send(Action::Help {
                    topic: "",
                    package: ui.packages.get(index).map(|package| package.name.as_str()),
                    search: None,
                    vignette: None,
                })
            });
        } else if let Some(index) = row_index(&e, "data-remove") {
            open_remove(index);
        }
    });
}
