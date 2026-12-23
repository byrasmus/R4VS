// The Build pane. The host runs Test, Check and Document in a separate R process and
// streams its log here. Load All runs in the R Console like RStudio.
use super::*;

#[derive(Deserialize)]
pub(super) struct State {
    revision: u32,
    package: Option<String>,
    #[serde(rename = "loadAll")]
    load_all: Option<String>,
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
    load_all: Option<String>,
}

thread_local! { static PANE: RefCell<Pane> = RefCell::default(); }

const ACTIONS: [(&str, &str); 3] = [
    ("test", "Test"),
    ("check", "Check"),
    ("document", "Document"),
];

fn label(action: Option<&str>) -> &str {
    ACTIONS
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
    for (id, _) in ACTIONS {
        disabled(&format!("build-{id}"), !package || running);
    }
    disabled("build-load", state.load_all.is_none());
    el("build-stop").set_hidden(!running);
    el("build-empty").set_hidden(package);
    let status = el("build-status");
    status.set_inner_text(&self::status(&state));
    // The toolbar may cut the text short.
    status.set_title(&status.inner_text());
    let log = el("build-log");
    if let Some(text) = &state.log {
        log.set_text_content(Some(text));
        log.set_scroll_top(log.scroll_height());
    }
    log.set_hidden(
        !package || state.phase == "idle" && log.text_content().unwrap_or_default().is_empty(),
    );
    PANE.with_borrow_mut(|pane| {
        *pane = Pane {
            revision: state.revision,
            load_all: state.load_all,
        }
    });
}

// Chunks of the latest build in arrival order, also when they arrive after it ended.
// A newer build replaces the log first.
pub(super) fn append(revision: u32, text: &str) {
    if PANE.with_borrow(|pane| pane.revision != revision) {
        return;
    }
    let log = el("build-log");
    let follow = log.scroll_top() + log.client_height() >= log.scroll_height() - 8;
    log.insert_adjacent_text("beforeend", text).unwrap();
    log.set_hidden(false);
    if follow {
        log.set_scroll_top(log.scroll_height());
    }
}

pub(super) fn start(action: &'static str, ui: &mut Ui) {
    if action == "load" {
        let code = PANE.with_borrow(|pane| pane.load_all.clone());
        if let Some(code) = code {
            if ui.ready && ui.submitted.is_none() {
                ui.submit(Submission::Command(&code));
            } else {
                el("build-status").set_inner_text("R is busy. Load All again when R is ready.");
            }
        }
        return;
    }
    if action == "stop" {
        send(Action::Build {
            action,
            session: &ui.session,
        });
        return;
    }
    if !el("conflict").hidden() {
        el("build-status").set_inner_text("Resolve the Source conflict first.");
        return;
    }
    ui.build = Some((action, ui.session.clone()));
    if ui.pending || ui.dirty.is_some() {
        el("build-status").set_inner_text("Waiting for Source…");
    }
    ui.sync_edit();
}

pub(super) fn mount() {
    for (id, _) in ACTIONS {
        click(&format!("build-{id}"), move || {
            UI.with_borrow_mut(|ui| start(id, ui))
        });
    }
    click("build-load", || UI.with_borrow_mut(|ui| start("load", ui)));
    click("build-stop", || UI.with_borrow_mut(|ui| start("stop", ui)));
}
