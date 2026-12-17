# R4VS

Write R in Visual Studio Code. Your script, Console, objects and plots share one live R session. You can use the workbench without Copilot or a subscription.

## Start here

1. Install [R](https://cran.r-project.org/) on the machine where your project runs. This preview has been tested on Windows x64 with R 4.4.2 and VS Code 1.151.
2. With the extension installed, open a saved `.R` file in a trusted project. If another editor opens, use **Reopen Editor With… → R4VS Workbench**.
3. Look for the R version above **Console**. Type `x <- 1:4` in your script and press **Ctrl+Enter** (**Cmd+Return** on macOS). Check for `x` in **Environment**.
4. Type `mean(x)` in **Console** and press **Enter**. You should see `2.5`. Try `plot(x)` to draw four points.

For this preview, use synthetic data. R runs with your account’s permissions.

## Work with your session

| To do this | Try this |
| --- | --- |
| Run a selection without moving the caret | **Alt+Enter** or **Option+Return** |
| Continue a Console expression | Enter `sum(`, then `1, 2)` at the `+` prompt |
| Explore a table | Run `View(data.frame(x = 1:10))`. Click a column heading to sort, or open its filter to see the distribution |
| Find documentation | Press **F1** on a function or run `?lm` |
| Revisit a command | Open **History** with **Ctrl+4**. **Ctrl+L** clears the Console display and keeps History |
| Switch to a shell | Choose **Terminal** beside **Console**. **Ctrl+2** returns to the R prompt |

## RStudio shortcuts

Shortcuts come with R4VS and work immediately in the workbench. Use **Ctrl+Enter** to run a line, **Ctrl+2** for Console and **Ctrl+1** to return to Source. On macOS, Run uses **Cmd+Return** and pane focus keeps **Ctrl**.

To customize, run **R4VS: Open RStudio Shortcuts (JSON)** from the Command Palette. Edit `r4vs.rstudioBindings` in VS Code’s application `settings.json` and save. These overrides apply across projects and profiles. Keep your other settings. This Windows/Linux example adds Ctrl+R for Run and clears the Console with F8.

```json
{
  "r4vs.rstudioBindings": {
    "executeCode": "Ctrl+Enter|Ctrl+R",
    "consoleClear": "F8"
  }
}
```

An empty string unbinds a command. Remove a property to restore its default or set `r4vs.rstudioBindings` to `{}` to reset all overrides. Turn off `r4vs.rstudioKeys` to disable the profile. A conflicting or unsupported binding keeps the last valid map in an open workbench. A new workbench starts with built-in defaults. Use one chord per alternative. Ctrl+Alt with printable keys is reserved for AltGr on Windows and Linux. Multi-step sequences, editor bindings and Addins remain open.

| Action | RStudio IDs for settings.json |
| --- | --- |
| Run with or without moving the caret | `executeCode`, `executeCodeWithoutMovingCursor` |
| Edit code | `insertAssignmentOperator`, `insertPipeOperator`, `commentUncomment` |
| Clear Console or switch between Source and Console | `consoleClear`, `switchFocusSourceConsole` |
| Focus Source, Console, Terminal or native Explorer | `activateSource`, `activateConsole`, `activateTerminal`, `activateFiles` |
| Select a workbench tab | `activateEnvironment`, `activateHistory`, `activatePlots`, `activatePackages`, `activateHelp` |
| Focus a placeholder tab only | `activateBackgroundJobs`, `activateBuild`, `activateConnections`, `activateViewer` |
| Navigate or zoom plots | `previousPlot`, `nextPlot`, `zoomPlot` |
| Look up a function, search or navigate Help | `goToHelp`, `helpSearch`, `helpBack`, `helpForward` |
| Reload the package list | `refreshPackages` |

## Run a Shiny app

With the `shiny` package installed, open a saved `app.R` and choose **Run App (Isolated Shiny)**. The app opens in the VS Code Integrated Browser in a separate window. You control **Share with Agent** on that page. Choose **Stop Shiny** in the status bar to end the app.

## Choose what Copilot sees

Native tools are enabled by default. Review inspection and execution requests in VS Code and check any auto-approval settings. Adjust `r4vs.sharedSurfaces` to choose what can be inspected or turn off `r4vs.agentTools`. Approved R code can access files and return output independently of those surface settings. [Security and privacy](https://github.com/byrasmus/R4VS/blob/main/SECURITY.md)

## If R does not start

R4VS searches PATH and, on Windows, the R installer registry. To select a version, set **R4VS: R Path** (`r4vs.rPath`) to the full path of `Rterm.exe` on Windows or `R` on macOS and Linux. Run **R4VS: Start R** from the Command Palette. **R4VS: Stop R** discards the session after confirmation.
