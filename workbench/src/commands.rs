// Only this table connects RStudio IDs to local actions. A catalog entry alone
// never enables a command. Pane and button names here belong to the workbench.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Operation {
    Run { advance: bool },
    RunChunk,
    RunNextChunk,
    RunChunksAbove,
    RunChunksBelow,
    RunAllChunks,
    InsertChunk,
    Section { down: bool },
    Travel { back: bool },
    Outline,
    Find,
    FindSelection,
    FindNext { back: bool },
    ReplaceAndFind,
    FindInFiles,
    Fold { close: bool, all: bool },
    InsertAssignment,
    InsertPipe,
    CommentLines,
    BlockExternalTerminal,
    Help,
    HelpSearch,
    ClearConsole,
    FocusSource,
    Explorer,
    SwitchEditor,
    Tab(&'static str),
    Button(&'static str, &'static str),
    RefreshPackages,
}

impl Operation {
    // Only a report has chunks and sections. Elsewhere the key keeps its other meaning.
    pub(super) fn report(self) -> bool {
        use Operation::*;
        matches!(
            self,
            RunChunk
                | RunNextChunk
                | RunChunksAbove
                | RunChunksBelow
                | RunAllChunks
                | InsertChunk
                | Section { .. }
                | Outline
                | Fold { .. }
        )
    }
}

pub(super) const COMMANDS: &[(&str, Operation)] = {
    use Operation::*;
    &[
        ("executeCode", Run { advance: true }),
        ("executeCodeWithoutMovingCursor", Run { advance: false }),
        ("executeCurrentChunk", RunChunk),
        ("executeNextChunk", RunNextChunk),
        ("executePreviousChunks", RunChunksAbove),
        ("executeSubsequentChunks", RunChunksBelow),
        ("executeAllCode", RunAllChunks),
        ("insertChunk", InsertChunk),
        ("goToPrevSection", Section { down: false }),
        ("goToNextSection", Section { down: true }),
        ("sourceNavigateBack", Travel { back: true }),
        ("sourceNavigateForward", Travel { back: false }),
        ("toggleDocumentOutline", Outline),
        ("findReplace", Find),
        ("findFromSelection", FindSelection),
        ("findNext", FindNext { back: false }),
        ("findPrevious", FindNext { back: true }),
        ("replaceAndFind", ReplaceAndFind),
        ("findInFiles", FindInFiles),
        (
            "fold",
            Fold {
                close: true,
                all: false,
            },
        ),
        (
            "foldAll",
            Fold {
                close: true,
                all: true,
            },
        ),
        (
            "unfold",
            Fold {
                close: false,
                all: false,
            },
        ),
        (
            "unfoldAll",
            Fold {
                close: false,
                all: true,
            },
        ),
        ("insertAssignmentOperator", InsertAssignment),
        ("insertPipeOperator", InsertPipe),
        ("commentUncomment", CommentLines),
        ("consoleClear", ClearConsole),
        ("setWorkingDir", Button("console", "wd-choose")),
        ("setWorkingDirToActiveDoc", Button("console", "wd-source")),
        ("setWorkingDirToProjectDir", Button("console", "wd-project")),
        ("restartR", Button("console", "restart")),
        ("goToHelp", Help),
        ("helpSearch", HelpSearch),
        ("switchFocusSourceConsole", SwitchEditor),
        ("activateSource", FocusSource),
        ("activateFiles", Explorer),
        ("activateConsole", Tab("console")),
        ("activateTerminal", Tab("terminal")),
        ("activateBackgroundJobs", Tab("jobs")),
        ("activateHelp", Tab("help")),
        ("activateHistory", Tab("history")),
        ("activatePlots", Tab("plots")),
        ("activatePackages", Tab("packages")),
        ("activateEnvironment", Tab("environment")),
        ("activateViewer", Tab("viewer")),
        ("activateConnections", Tab("connections")),
        ("activateBuild", Tab("build")),
        ("previousPlot", Button("plots", "prev")),
        ("nextPlot", Button("plots", "next")),
        ("zoomPlot", Button("plots", "zoom")),
        ("helpBack", Button("help", "back")),
        ("helpForward", Button("help", "forward")),
        ("refreshPackages", RefreshPackages),
        ("testPackage", Button("build", "build-test")),
        ("checkPackage", Button("build", "build-check")),
        ("roxygenizePackage", Button("build", "build-document")),
        ("devtoolsLoadAll", Button("build", "build-load")),
    ]
};

pub(super) fn catalog() -> impl Iterator<Item = (&'static str, &'static str, &'static str)> {
    include_str!("rstudio.txt").lines().map(|line| {
        let mut fields = line.split_whitespace();
        let id = fields.next().unwrap_or_default();
        // The F1 declaration has no refid. Posit's named action is goToHelp.
        let fallback = if id == "goToHelp" { "F1" } else { "-" };
        let windows = fields.next().unwrap_or(fallback);
        let macos = fields.next().unwrap_or(fallback);
        // Posit's reference lists F3 on Windows and Ctrl+G on Linux. Both work on either.
        match id {
            "findReplace" => (id, "Ctrl+F", macos),
            "findNext" => (id, "F3|Ctrl+G", "Meta+G"),
            "findPrevious" => (id, "Shift+F3|Ctrl+Shift+G", "Meta+Shift+G"),
            _ => (id, windows, macos),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn command_coverage() {
        let mut entries = BTreeMap::new();
        for (id, _, _) in catalog() {
            assert!(!id.is_empty() && entries.insert(id, None).is_none(), "{id}");
        }
        for &(id, operation) in COMMANDS {
            let slot = entries
                .get_mut(id)
                .unwrap_or_else(|| panic!("Unknown RStudio command {id}"));
            assert!(
                slot.replace(operation).is_none(),
                "Duplicate mapping for {id}"
            );
        }
        println!(
            "{} mapped, {} unmapped, {} total",
            COMMANDS.len(),
            entries.len() - COMMANDS.len(),
            entries.len()
        );
        for (id, operation) in entries {
            match operation {
                Some(op) => println!("{id} -> {op:?}"),
                None => println!("{id} -> unmapped"),
            }
        }
    }
}
