// The Build pane. The host runs Install, Clean and Install, Source/Binary Package,
// Test, Check and Document in a separate R process and streams its log here.
// Load All saves package files and runs in the R Console like RStudio.
use super::*;

#[derive(Deserialize)]
pub(super) struct State {
    revision: u32,
    package: Option<String>,
    #[serde(rename = "loadAll")]
    load_all: Option<String>,
    #[serde(rename = "installCommand")]
    install_command: Option<String>,
    #[serde(rename = "cleanInstallCommand")]
    clean_install_command: Option<String>,
    phase: String,
    action: Option<String>,
    origin: Option<String>,
    #[serde(rename = "exitCode")]
    exit_code: Option<i32>,
    #[serde(rename = "durationMs")]
    duration_ms: Option<u32>,
    // The complete log when the pane must replace what it shows.
    log: Option<String>,
}

#[derive(Default)]
struct Pane {
    revision: u32,
    package: Option<String>,
    load_all: Option<String>,
    install_command: Option<String>,
    clean_install_command: Option<String>,
    running: bool,
    confirm: Option<Action<'static>>,
}

thread_local! { static PANE: RefCell<Pane> = RefCell::default(); }

const LABELS: [(&str, &str); 7] = [
    ("install", "Install"),
    ("cleanInstall", "Clean and Install"),
    ("sourcePackage", "Build Source Package"),
    ("binaryPackage", "Build Binary Package"),
    ("test", "Test"),
    ("check", "Check"),
    ("document", "Document"),
];

const PACKAGE_BUTTONS: [&str; 10] = [
    "build-install",
    "build-install-more",
    "build-install-clean",
    "build-install-incremental",
    "build-test",
    "build-check",
    "build-clean-install",
    "build-source",
    "build-binary",
    "build-document",
];

fn label(action: Option<&str>) -> &str {
    LABELS
        .iter()
        .find(|(id, _)| Some(*id) == action)
        .map_or("Build", |(_, label)| label)
}

fn status(state: &State) -> String {
    let name = label(state.action.as_deref());
    let by = if state.origin.as_deref() == Some("agent") {
        "Copilot · "
    } else {
        ""
    };
    let seconds = state
        .duration_ms
        .map(|ms| format!(" · {:.1} s", f64::from(ms) / 1000.0))
        .unwrap_or_default();
    match state.phase.as_str() {
        "running" => format!("{by}{name} running…"),
        "passed" => format!("{by}{name} passed{seconds}"),
        "failed" => match state.exit_code {
            Some(code) => format!("{by}{name} failed (exit {code}){seconds}"),
            None => format!("{by}{name} failed{seconds}"),
        },
        "stopped" => format!("{by}{name} stopped{seconds}"),
        _ => state
            .package
            .as_ref()
            .map(|name| format!("Package {name}"))
            .unwrap_or_default(),
    }
}

pub(super) fn update(state: State) {
    let running = state.phase == "running";
    let package = state.package.is_some();
    for id in PACKAGE_BUTTONS {
        disabled(id, !package || running);
    }
    disabled("build-load", state.load_all.is_none());
    disabled("build-more", !package);
    el("build-stop").set_hidden(!running);
    el("build-bar").set_hidden(!package);
    el("build-empty").set_hidden(package);
    let status = el("build-status");
    let text = self::status(&state);
    status.set_inner_text(&text);
    // A narrow pane may truncate a long status line.
    status.set_title(&text);
    let log = el("build-log");
    if let Some(text) = &state.log {
        log.set_text_content(Some(text));
        log.set_scroll_top(log.scroll_height());
    }
    let log_empty = !log.has_child_nodes();
    log.set_hidden(!package || (state.phase == "idle" && log_empty));
    disabled(
        "build-clear",
        running || !package || (state.phase == "idle" && log_empty),
    );
    if !package || running {
        close_confirm(false);
        close_menu("build-install-menu", false);
        close_menu("build-more-menu", false);
    }
    PANE.with_borrow_mut(|pane| {
        pane.revision = state.revision;
        pane.package = state.package;
        pane.load_all = state.load_all;
        pane.install_command = state.install_command;
        pane.clean_install_command = state.clean_install_command;
        pane.running = running;
    });
}

// Chunks of the latest build in arrival order, also when they arrive after it ended.
// A newer build replaces the log first.
pub(super) fn append(revision: u32, text: &str) {
    let (matches, running) = PANE.with_borrow(|pane| (pane.revision == revision, pane.running));
    if !matches {
        return;
    }
    let log = el("build-log");
    let follow = log.scroll_top() + log.client_height() >= log.scroll_height() - 8;
    log.insert_adjacent_text("beforeend", text).unwrap();
    log.set_hidden(false);
    if !running {
        disabled("build-clear", false);
    }
    if follow {
        log.set_scroll_top(log.scroll_height());
    }
}

fn open_menu(menu: &'static str, anchor: &str) {
    let list = el(menu);
    if !list.hidden() {
        return close_menu(menu, true);
    }
    close_confirm(false);
    for other in ["build-install-menu", "build-more-menu"] {
        if other != menu && !el(other).hidden() {
            close_menu(other, false);
        }
    }
    list.set_hidden(false);
    let button = el(anchor);
    button.set_attribute("aria-expanded", "true").unwrap();
    let pane = el("build").get_bounding_client_rect();
    let left = button.get_bounding_client_rect().left() - pane.left();
    let left = left.min(pane.width() - f64::from(list.offset_width()) - 8.0);
    list.style()
        .set_property("left", &format!("{}px", left.max(8.0)))
        .unwrap();
    menu_step(menu, "ArrowDown");
}

pub(super) fn open_confirm(action: &'static str) {
    close_menu("build-install-menu", false);
    close_menu("build-more-menu", false);
    let clean = action == "cleanInstall";
    let Some((pkg, cmd)) = PANE.with_borrow(|pane| {
        if pane.running {
            return None;
        }
        let pkg = pane.package.clone()?;
        let cmd = if clean {
            pane.clean_install_command.clone()
        } else {
            pane.install_command.clone()
        };
        Some((pkg, cmd))
    }) else {
        return;
    };
    let ready = UI.with_borrow(|ui| {
        if ui.session.is_empty() {
            return None;
        }
        Some((
            ui.label.clone(),
            ui.session.clone(),
            ui.object_count,
            ui.snapshot,
        ))
    });
    let Some((session_label, session, count, snapshot)) = ready else {
        return;
    };
    let title = if clean {
        format!("Clean and install {pkg} and restart R?")
    } else {
        format!("Install {pkg} and restart R?")
    };
    let lost = match count {
        0 => "unloads packages.".to_owned(),
        1 => "removes 1 object from Global Environment and unloads packages.".to_owned(),
        n => format!("removes {n} objects from Global Environment and unloads packages."),
    };
    let runs = cmd.map(|cmd| format!("Runs {cmd}. ")).unwrap_or_default();
    el("build-install-title").set_inner_text(&title);
    el("build-install-text").set_inner_text(&format!(
        "{runs}On success, ends {session_label}, {lost} Running code and any Shiny app stop. This can't be undone. Starts a new R session and loads {pkg}."
    ));
    el("build-install-go-label").set_inner_text(if clean {
        "Clean and Install"
    } else {
        "Install and Restart"
    });
    PANE.with_borrow_mut(|pane| {
        pane.confirm = Some(Action::Build {
            action,
            session,
            revision: pane.revision,
            count: Some(count),
            snapshot: Some(snapshot),
        });
    });
    el("build-install-confirm").set_hidden(false);
    el("build-install")
        .set_attribute("aria-expanded", "true")
        .unwrap();
    // The safe choice has focus. Installing and restarting R needs a deliberate move.
    focus("build-install-cancel");
}

pub(super) fn close_confirm(restore: bool) {
    if el("build-install-confirm").hidden() {
        return;
    }
    el("build-install-confirm").set_hidden(true);
    el("build-install")
        .set_attribute("aria-expanded", "false")
        .unwrap();
    PANE.with_borrow_mut(|pane| pane.confirm = None);
    if restore {
        focus("build-install");
    }
}

fn confirm_install(ui: &mut Ui) {
    let confirmed = PANE.with_borrow_mut(|pane| pane.confirm.take());
    close_confirm(false);
    let Some(action) = confirmed else {
        return;
    };
    if !el("conflict").hidden() {
        el("build-status").set_inner_text("Resolve the Source conflict first.");
        return;
    }
    ui.build = Some(action);
    if ui.pending || ui.dirty.is_some() {
        el("build-status").set_inner_text("Waiting for Source…");
    }
    ui.sync_edit();
}

pub(super) fn start(action: &'static str, ui: &mut Ui) {
    close_menu("build-install-menu", false);
    close_menu("build-more-menu", false);
    let request = Action::Build {
        action,
        session: ui.session.clone(),
        revision: PANE.with_borrow(|pane| pane.revision),
        snapshot: None,
        count: None,
    };
    if matches!(action, "stop" | "clear") {
        send(request);
        return;
    }
    if action == "load" {
        if PANE.with_borrow(|pane| pane.load_all.is_none()) {
            return;
        }
        if !(ui.ready && ui.submitted.is_none()) {
            el("build-status").set_inner_text("R is busy. Load All again when R is ready.");
            return;
        }
    }
    if !el("conflict").hidden() {
        el("build-status").set_inner_text("Resolve the Source conflict first.");
        return;
    }
    ui.build = Some(request);
    if ui.pending || ui.dirty.is_some() {
        el("build-status").set_inner_text("Waiting for Source…");
    }
    ui.sync_edit();
}

pub(super) fn mount() {
    click("build-install", || {
        if !el("build-install-confirm").hidden() {
            return close_confirm(true);
        }
        open_confirm("install");
    });
    click("build-install-more", || {
        open_menu("build-install-menu", "build-install-more")
    });
    click("build-install-clean", || open_confirm("cleanInstall"));
    click("build-install-incremental", || open_confirm("install"));
    click("build-more", || open_menu("build-more-menu", "build-more"));
    click("build-clean-install", || open_confirm("cleanInstall"));
    click("build-install-cancel", || close_confirm(true));
    click("build-install-go", || {
        UI.with_borrow_mut(confirm_install);
    });
    for (button, action) in [
        ("build-test", "test"),
        ("build-check", "check"),
        ("build-document", "document"),
        ("build-source", "sourcePackage"),
        ("build-binary", "binaryPackage"),
        ("build-load", "load"),
        ("build-stop", "stop"),
        ("build-clear", "clear"),
    ] {
        click(button, move || UI.with_borrow_mut(|ui| start(action, ui)));
    }
}
