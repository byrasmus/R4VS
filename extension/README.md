# R4VS

**Write R, explore tables and build reports in Visual Studio Code.** Keep your script above the R Console and your objects beside your plots. Run a line, inspect the result and try a different approach in the same live R session.

R4VS brings familiar RStudio shortcuts to VS Code, with a Rust-powered Data Viewer and optional GitHub Copilot tools that work with the objects you already have.

## Open a project

R4VS opens the panes and starts R when you open a trusted folder in VS Code. **File → Open Folder** sets the project root and R's initial working directory. With a package open, run `devtools::load_all()` in Console or choose **Build → Load All**. You need devtools installed in the selected R library. Opening the folder does not execute package code.

An empty window starts R in your home directory with no active project. Scripts from different folders share that session and its working directory. For a workspace with several folders, open one folder in its own window to start R.

In VS Code Explorer, double-click a `.Rproj` file to open its folder in the same window. If R is running, choose **Switch Project** to end that session or **Cancel** to keep it. A switch starts a fresh session in the new trusted folder when enabled there. Opening the current project's file leaves R running. Previewing a file does nothing. With previews disabled, a single open can trigger the shortcut. R4VS leaves your system file associations unchanged.

**R4VS: Auto Start** defaults to on. Set `"r4vs.autoStart": false` in User Settings (JSON) to opt out. Put `"r4vs.autoStart": true` in a project's `.vscode/settings.json` to enable it there. The folder setting also lets you opt out of a global default of `true`. Changes apply the next time the window opens. R scripts and reports still open in the workbench.

## Your first plot

1. Install [R](https://cran.r-project.org/) on the machine where your project runs. For plots, install `ragg` in R with `install.packages("ragg")`.
2. Open a saved `.R` file in a trusted project. If another editor opens, choose **Reopen Editor With… → R4VS Workbench**.
3. When the R version appears above **Console**, run each line with **Ctrl+Enter** (**Cmd+Return** on macOS).

```r
rides <- data.frame(km = c(2, 4, 6, 8, 10), minutes = c(9, 17, 26, 54, 42))
plot(rides$km, rides$minutes, pch = 19, xlab = "Distance (km)", ylab = "Time (min)")
```

Look at the two points on the right. The shorter ride took longer. Type `View(rides)` in **Console** and press **Enter** to see the numbers behind the plot. Click a heading to sort, or open a column filter to narrow the table.

## Ask Copilot about your work

Open **Chat** using the speech bubble in the left Activity Bar. With GitHub Copilot enabled, try one of these prompts.

- *“Which ride in my plot took the most minutes per kilometre? Show me the calculation in R.”*
- *“Explain the error in my Console before changing anything.”*
- *“Run my selection and check which objects it created.”*

R4VS tools use your current R session. You can also use the workbench without Copilot.

## Choose what Copilot sees

Use `r4vs.sharedSurfaces` to choose which panes the tools can inspect. Set `r4vs.agentTools` to `false` to disable the tools. Review requests and any auto-approval settings in VS Code. R runs with your account’s permissions. Approved code can read files and return data independently of pane settings. Use synthetic data when trying R4VS. [Security and privacy](https://github.com/byrasmus/R4VS/blob/main/SECURITY.md)

## Reports and figures

- **Quarto and R Markdown** — Open a `.qmd` or `.Rmd` file and run an R chunk to see text, plots and errors beneath it. Preview the saved report in **Viewer**. Rendering with data runs code in a clean R process, separate from your interactive session.
- **Plots** — Browse earlier figures, zoom in and export a plot to share.

## Run a Shiny app

With the `shiny` package installed, open a saved `app.R` and choose **Run App (Isolated Shiny)**. This command runs the selected file with that exact spelling. It skips Shiny’s directory search, which can select a different script such as `server.R`. The app opens in VS Code’s Integrated Browser in a separate window. You control **Share with Agent** on that page. Choose **Stop Shiny** in the status bar to end the app.

## RStudio shortcuts

| Action | Windows and Linux | macOS |
| --- | --- | --- |
| Run a line or selection | **Ctrl+Enter** | **Cmd+Return** |
| Run and keep the caret in place | **Alt+Enter** | **Option+Return** |
| Focus Source | **Ctrl+1** | **Ctrl+1** |
| Focus Console | **Ctrl+2** | **Ctrl+2** |
| Open History | **Ctrl+4** | **Ctrl+4** |
| Look up a function in Help | **F1** | **F1** |

Choose **Terminal** beside **Console** for a shell. Return to the R prompt with **Ctrl+2**.

### Customize your keys

To customize, run **R4VS: Open RStudio Shortcuts (JSON)** from the Command Palette. Edit `r4vs.rstudioBindings` in VS Code’s application `settings.json` and save. These overrides apply across projects and profiles. Keep your other settings. This Windows/Linux example adds Ctrl+R for Run and clears the Console with F8.

```json
{
  "r4vs.rstudioBindings": {
    "executeCode": "Ctrl+Enter|Ctrl+R",
    "consoleClear": "F8"
  }
}
```

An empty string unbinds a command. Remove a property to restore its default or set `r4vs.rstudioBindings` to `{}` to reset all overrides. Turn off `r4vs.rstudioKeys` to disable the profile. A conflicting or unsupported binding keeps the last valid map in an open workbench. A new workbench starts with built-in defaults. Use one chord per alternative. Ctrl+Alt with printable keys is reserved for AltGr on Windows and Linux.

| Action | RStudio IDs for settings.json |
| --- | --- |
| Run with or without moving the caret | `executeCode`, `executeCodeWithoutMovingCursor` |
| Edit code | `insertAssignmentOperator`, `insertPipeOperator`, `commentUncomment` |
| Clear Console or switch between Source and Console | `consoleClear`, `switchFocusSourceConsole` |
| Focus Source, Console, Terminal or native Explorer | `activateSource`, `activateConsole`, `activateTerminal`, `activateFiles` |
| Select a workbench tab | `activateEnvironment`, `activateHistory`, `activatePlots`, `activatePackages`, `activateHelp`, `activateBuild`, `activateViewer` |
| Navigate or zoom plots | `previousPlot`, `nextPlot`, `zoomPlot` |
| Look up a function, search or navigate Help | `goToHelp`, `helpSearch`, `helpBack`, `helpForward` |
| Reload the package list | `refreshPackages` |

## If R does not start

R4VS searches PATH and, on Windows, the R installer registry. To select a version, set **R4VS: R Path** (`r4vs.rPath`) to the full path of `Rterm.exe` on Windows or `R` on macOS and Linux. Run **R4VS: Start R** from the Command Palette. **R4VS: Stop R** discards the session after confirmation.
