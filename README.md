<p align="center">
  <img src="extension/resources/icon.png" width="116" alt="R4VS logo">
</p>

<h1 align="center">R4VS</h1>

<p align="center">
  <strong>One live R session for you and GitHub Copilot</strong><br>
  Write R, explore data and turn results into reports in Visual Studio Code.
</p>

<p align="center">
  <a href="#try-it">Try it</a> ·
  <a href="extension/README.md#rstudio-shortcuts">Keyboard shortcuts</a> ·
  <a href="CONTRIBUTING.md#build-from-source">Build from source</a>
</p>

## Run a line. See what changed.

Press **Ctrl+Enter** to run a line. Your objects appear in **Environment**, output lands in **Console**, and your chart opens in **Plots**. Keep the script in sight as you explore the result. If you know RStudio, the panes and shortcuts will feel familiar.

Select a chart and ask in VS Code’s native Chat, *“Which observation looks unusual in my plot?”* Then ask *“Show me the row behind that point.”* R4VS gives Copilot tools to inspect the selected plot, read approved data and run R where your objects already live.

You can also do the whole analysis yourself. Copilot is optional.

## Try it

[Build R4VS from source](CONTRIBUTING.md#build-from-source), install the `ragg` package for plots and open a saved `.R` file in a trusted VS Code project. Run these lines one at a time with **Ctrl+Enter** or **Cmd+Return** on macOS.

```r
rides <- data.frame(km = c(2, 4, 6, 8, 10), minutes = c(9, 17, 26, 54, 42))
plot(rides$km, rides$minutes, pch = 19, xlab = "Distance (km)", ylab = "Time (min)")
View(rides)
```

Did the longest ride take the most time? Click the **minutes** heading in **Data Viewer** to sort the trips. The 8 km ride took 54 minutes, 12 minutes longer than the 10 km ride.

## Keep the analysis moving

| When you want to… | In R4VS |
| --- | --- |
| Explore a large table | Open `View(df)`, filter columns and sort rows. Rust reads the columns directly in the R process. |
| Compare figures | Step through plot history, zoom in and export the figure you want to keep. |
| Write a report | Run chunks in Quarto or R Markdown, read results under the code and preview the saved document in Viewer. |
| Test a Shiny app | Open `app.R` and choose **Run App**. The app opens in VS Code’s Integrated Browser in a separate window. |
| Pick up an earlier idea | Find a command in History and check how long it took. Use **F1** on a function to open its R help. |

## Choose what you share

Choose which parts of the workbench Copilot can inspect with `r4vs.sharedSurfaces`, or turn off the tools with `r4vs.agentTools`. Review requests and your VS Code approval settings. R code runs with your account’s permissions. Use synthetic data when trying R4VS.

[Workbench guide](extension/README.md) · [Security and privacy](SECURITY.md) · [Contributing](CONTRIBUTING.md) · [How it works](docs/ARCHITECTURE.md)

## License

Free software under the [GNU General Public License, version 3](LICENSE), distributed without warranty. Copyright © 2026 the R4VS authors. R is installed separately. Third-party licenses are listed in the [dependency inventory](docs/DEPENDENCIES.md).

<sub>R4VS is an independent project with original artwork. It is not affiliated with the R Foundation, Posit, Microsoft, GitHub or the Rust Foundation. RStudio, Shiny and Quarto are trademarks of Posit Software, PBC. Visual Studio Code and GitHub Copilot are trademarks of Microsoft Corporation or GitHub, Inc.</sub>
