# R4VS

![Schematic illustration of the intended workflow, not a screenshot: Copilot Chat asks for approval to change a plot title while the Rust workbench shows Source, R Console, Environment and Plots for one live R session.](.github/assets/r4vs-hero.svg)

**A Rust-powered R IDE for Visual Studio Code.** R4VS brings the integrated workflow R users know from a dedicated R IDE (Source, Console, Environment, Plots, Help and a data viewer around one live R session) into Visual Studio Code. A Rust runtime supervises R, the workbench is written in Rust and compiled to WebAssembly, and GitHub Copilot can see and act on the same session through native VS Code tools that ask for your approval.

[Goals](#what-we-are-building) · [Status](#status) · [Architecture](docs/ARCHITECTURE.md) · [Build](#build-from-source) · [Security](SECURITY.md) · [License](#license)

> [!WARNING]
> **Engineering preview.** R4VS is an early experiment. There is no packaged release, no Marketplace listing and no stability guarantee. Only Windows x64 has been exercised so far. Use synthetic data only.

## What we are building

R users who move to Visual Studio Code gain a modern editor, remote development and native AI agents, but lose the integrated workflow of a dedicated R IDE. R4VS is an attempt to close that gap without compromise, and to make the result fast and AI-native from the start.

| Principle | What it means in practice |
| --- | --- |
| **One live R session** | Source, Console, Environment, History, Plots, `View(df)` and the AI agent all act on the same selected R process. No hidden background sessions and no silent restarts. |
| **Rust where it matters** | A Rust runtime owns sessions, queues, IPC and recovery. The workbench UI is Rust compiled to WebAssembly. The data viewer sorts and filters R's own vectors in place, in Rust, inside the R process. |
| **Native VS Code, not a replacement** | Chat, Explorer, Search, Source Control and Extensions stay native VS Code views. R4VS adds the analytical workbench beside them. |
| **AI-native with consent** | Copilot can inspect the plot, table, objects or Console you are looking at and run R in your session. Each disclosure and execution asks for confirmation through VS Code's own approval UI, subject to your VS Code auto-approve settings, and every agent action is visible in the workbench. |
| **Familiar interaction** | Keyboard shortcuts and behavior follow the conventions R users already know, such as Ctrl+Enter to run the current line or selection. |
| **Every platform VS Code runs on** | The goal is Windows, macOS, Linux, WSL, containers, remote hosts and browser clients. A Windows-only build does not count as done. |

Select a plot and tell Copilot *"I don't like the title on my plot"*. The agent should resolve "my plot" to the plot on screen, ask to see it, propose R code, run it in your session after approval and check the new image, without you pasting code, IDs or screenshots.

## Status

| Area | State |
| --- | --- |
| Rust-supervised R session with Source, Console, Environment, History, Packages and Help | Working in the Windows x64 preview |
| PNG plot history, and `View(df)` with sorting, filtering and distributions in Rust | Working in the Windows x64 preview |
| Embedded system terminal beside the R Console | Working in the Windows x64 preview |
| Shiny Run App in the VS Code Integrated Browser | Working in the Windows x64 preview |
| Native Copilot tools `#rSession`, `#rWorkbench`, `#runR` and `#rShiny` | Tool discovery tested. A full signed-in Agent Mode trial is open |
| macOS, Linux, ARM, WSL, remote and browser clients | Not yet built or tested |
| Interactive prompts, debugging, safe interrupt and crash recovery | Open. See the kernel comparison in [ARCHITECTURE.md](docs/ARCHITECTURE.md) |
| Quarto, packaged VSIX and bundled license notices | Not started |

## Architecture

```text
Microsoft VS Code on the workspace host
  Native sidebar ── Chat, Explorer, Search, Source Control, Extensions
  r4vs-workbench (Rust/Wasm webview) ── Source, Console, Environment, History, Plots
            │ webview messages                 native language model tools
            │ same typed execution entry ──────────┘
  TypeScript extension ── document edits, webview lifecycle, approvals
            │ private child stdio
  r4vs-runtime (Rust) ── identity, single execution, bounds, child lifetime
            │ private child stdio
  R ── persistent .GlobalEnv, R parser, graphics
```

| Directory | Contents |
| --- | --- |
| [`runtime/`](runtime) | Rust process and session runtime, the R helper and the in-process table query |
| [`workbench/`](workbench) | Rust/Wasm workbench, HTML shell and UI logic |
| [`extension/`](extension) | VS Code extension in TypeScript, resources and tests |
| [`fixtures/`](fixtures) | Synthetic R scripts for manual and automated tests |
| [`benchmarks/`](benchmarks) | Reproducible performance experiments |
| [`docs/`](docs) | [Architecture and decisions](docs/ARCHITECTURE.md) and [dependency review](docs/DEPENDENCIES.md) |

## Build from source

You need stable Rust with Cargo, the platform linker and the `wasm32-unknown-unknown` target, wasm-bindgen CLI 0.2.130, Node.js 24 with npm, Microsoft VS Code 1.142 or later, and R with the `jsonlite` package. The wasm-bindgen CLI must match the version pinned in [the workbench manifest](workbench/Cargo.toml).

1. Install R. The runtime searches PATH, then the location registered by the R installer on Windows. To use another version, set an absolute executable path in the machine setting `r4vs.rPath`.
2. Check that `Rscript --vanilla -e "library(jsonlite)"` succeeds. Install missing packages yourself in the intended R library. The extension never changes it.
3. Build from the repository root. The data viewer library is compiled against the matching 64-bit R headers and R shared library. Use the matching MSVC Build Tools on Windows or `R CMD SHLIB` on Unix (untested so far). Put `Rscript` and `R` on PATH or set `R_HOME`. The build places the runtime and viewer library together in `extension/out`.

```sh
npm --prefix extension ci --ignore-scripts
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.130 --locked
npm --prefix extension run build
```

Open an isolated development window with the included synthetic analysis. This PowerShell 7.3+ example removes the disposable profile when the window closes.

```powershell
$profileDir = [IO.Directory]::CreateTempSubdirectory('r4vs-preview-')
try {
    code --wait --new-window --user-data-dir "$profileDir" --extensions-dir "$profileDir/extensions" --extensionDevelopmentPath="$PWD/extension" "$PWD/fixtures/analysis.R"
} finally {
    $profileDir.Delete($true)
}
```

## Try the workbench

- Open an R script. It opens in the R4VS workbench and R starts by itself in a trusted window. Use **Reopen Editor With** for the plain text editor. In a brand-new development profile the first launch may still use the text editor. Reopen the file or run **R4VS: Setup Layout**.
- Wait for the R version above the Console. Select all of [analysis.R](fixtures/analysis.R) and press Ctrl+Enter or Cmd+Return, or click Run. Look for `df`, `model` and `results` in Environment and a fitted line in Plots.
- R4VS places native Chat and the Activity Bar on the left. Opening the workbench hides the bottom panel without ending terminal processes. Terminal runs an embedded system shell beside the R Console, and switching between them preserves the Console draft.
- Enter `confint(model)` in the Console. Try `sum(` and press Enter. At `+`, type `1, 2)` and press Enter for a single result. Shift+Enter inserts a newline and Up/Down recalls submitted commands. Alt+Enter or Option+Return in the editor runs code in place.
- Click a data frame in Environment or run `View(df)` to open it beside the script. Click a heading to sort. The filter below it opens column controls and a clickable distribution. Grid scrolls continuously and Cards pages through the same filtered rows.
- In Environment, click the arrow beside an object for its fields, types and sample values. Packages lists installed packages, and its checkbox runs `library()` or `detach()` visibly in the Console. Help shows installed documentation. Search a topic such as `stats::lm`, press F1 on a name, or run `?lm`.
- Open **History** with Ctrl+4 for each command's origin, start time, status and elapsed time. Ctrl+L clears the Console transcript and keeps History.
- For Shiny, install `shiny` and open a saved [app.R](fixtures/app.R). Click the play icon in the editor title or run **R4VS: Run App (Isolated Shiny)**. The app opens in the [VS Code Integrated Browser](https://code.visualstudio.com/docs/debugtest/integrated-browser) in a separate window with its own **Share with Agent** control. Press Esc in the idle Console or use **Stop Shiny** in the status bar to stop it.
- Select a plot and ask in Copilot Agent mode, for example *"I don't like the title on my plot."* Review each proposed disclosure and each piece of R code before you approve it.
- **R4VS: Stop R** discards the session after confirmation. A stopped or crashed session restarts only through **Start R**. This build has no password prompt support, safe interactive interrupt or automatic recovery.

## Security and privacy

R runs arbitrary code with your account's permissions and is not sandboxed. R4VS requires a trusted workspace, starts R without running project startup files and opens no network listener. The native agent tools are on by default. Each inspection and execution asks for approval in VS Code unless you have configured VS Code to auto-approve tools. Choose what may be shared with `r4vs.sharedSurfaces` and turn the tools off with `r4vs.agentTools`. Read [SECURITY.md](SECURITY.md) before using real data, and report vulnerabilities privately as described there.

## Contributing

R4VS is developed in small, independently testable blocks, and every feature gets an independent architecture review. See [CONTRIBUTING.md](CONTRIBUTING.md). Issues and discussion about R workflows in VS Code are welcome.

## License

Copyright (C) 2026 the R4VS authors.

R4VS is free software: you can redistribute it and/or modify it under the terms of the [GNU General Public License, version 3](LICENSE) (GPL-3.0-only). It is distributed in the hope that it will be useful, but WITHOUT ANY WARRANTY; without even the implied warranty of MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the license for details.

### R and third-party components

- **R** is free software by the R Core Team, licensed under the GNU GPL version 2 or 3. R4VS does not include or redistribute R. It starts the R installation you choose. The data viewer library is compiled against R's public API headers, which R distributes under the LGPL 2.1 or later, and links to the installed R. The experimental embedding test front end in `runtime/tests` also uses R's GPL-licensed front-end headers. GPL-3.0 is compatible with all of these terms.
- **R packages** used at runtime (`jsonlite`, and optionally `rlang` and `shiny`) are installed by you, under their own licenses.
- **Rust crates and npm packages** are used under their own permissive licenses (MIT, Apache-2.0, BSD-2-Clause, Zlib and Unicode-3.0, all compatible with GPL-3.0). The resolved versions are in [Cargo.lock](Cargo.lock) and [package-lock.json](extension/package-lock.json). See [DEPENDENCIES.md](docs/DEPENDENCIES.md).
- **No code or artwork from other IDEs.** R4VS contains no source code, icons, images or fonts from RStudio or any other IDE. The workbench icons and the schematic illustration above are original. Keyboard compatibility is implemented independently.

Before any binary or VSIX is distributed, the bundled components will be audited and their license notices included, as described in [DEPENDENCIES.md](docs/DEPENDENCIES.md#distribution-hold).

### Trademarks

R4VS is an independent project. It is not affiliated with, sponsored or endorsed by the R Foundation, Posit Software, PBC, Microsoft, GitHub or the Rust Foundation. RStudio, Posit, Shiny and Quarto are trademarks of Posit Software, PBC. Visual Studio Code, VS Code and GitHub Copilot are trademarks of Microsoft Corporation or GitHub, Inc. Rust is a trademark of the Rust Foundation. These names are used only to describe compatibility, and no logos of these projects are used.
