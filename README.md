![R4VS — R for Visual Studio Code](.github/assets/r4vs-hero.svg)

# R4VS

Run R code, explore a data frame and refine a plot in **one live R session** inside Visual Studio Code. Keep your RStudio shortcuts, VS Code’s file browser and Git tools, and bring in GitHub Copilot when you want a second pair of eyes.

[Get started](#get-started) · [Try an analysis](#try-an-analysis) · [Workbench guide](extension/README.md) · [Architecture](docs/ARCHITECTURE.md) · [Contribute](CONTRIBUTING.md)

## Get started

**Today** · The Windows x64 preview is available [from source](CONTRIBUTING.md#build-from-source). Use a trusted project with synthetic data. R runs with your account’s permissions.

**At launch** · With R installed, open **Extensions** in VS Code, search for **R4VS**, click **Install** and open an `.R` file. The Marketplace listing is still in preparation.

## Try an analysis

RStudio shortcuts are built in and enabled by default. To change one, use [R4VS: Open RStudio Shortcuts (JSON)](extension/README.md#rstudio-shortcuts) in the Command Palette.

Paste this into an R script, select the lines and press **Ctrl+Enter** (**Cmd+Return** on macOS).

```r
sales <- data.frame(day = 1:6, orders = c(4, 9, 7, 12, 14, 18))
fit <- lm(orders ~ day, data = sales)
plot(sales, pch = 19, col = "steelblue")
abline(fit, col = "seagreen", lwd = 2)
```

- **Environment** shows `sales` and `fit`. Run `View(sales)` to sort or filter the six rows.
- **Plots** shows the points and fitted line. In **Console**, run `predict(fit, data.frame(day = 7))` to estimate tomorrow’s orders.
- **Copilot** can use native VS Code tools. Try asking *“Give my plot a title that explains the trend.”* Review the data and code before approving. [Sharing controls](SECURITY.md#current-boundary)

## What works today

The Windows preview includes Source, R Console, an embedded terminal, History, Environment, data viewing, plot history, Packages, Help and [Shiny](extension/README.md#run-a-shiny-app). Rust supervises R and powers the WebAssembly workbench. R evaluates your code.

Other platforms, signed-in Copilot workflows, interactive prompts, interruption and crash recovery still need verification or implementation. Quarto and a public release are planned.

[Build and test](CONTRIBUTING.md) · [Security](SECURITY.md) · [Dependencies and distribution](docs/DEPENDENCIES.md#distribution-hold) · [GPL-3.0-only](LICENSE)

<details>
<summary>Credits and trademarks</summary>

Copyright © 2026 the R4VS authors. R4VS is distributed without warranty under the [GNU General Public License, version 3](LICENSE). R is installed separately. The [dependency inventory](docs/DEPENDENCIES.md) describes the components and their licenses.

R4VS is an independent project with original artwork. RStudio, Shiny and Quarto are trademarks of Posit Software, PBC. Visual Studio Code and GitHub Copilot are trademarks of Microsoft Corporation or GitHub, Inc. Product names describe compatibility. The project is unaffiliated with the R Foundation, Posit, Microsoft, GitHub and the Rust Foundation.

</details>
