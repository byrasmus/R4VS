<p align="center">
  <img src="extension/resources/icon.png" width="140" alt="R4VS logo">
</p>

<h1 align="center">R4VS</h1>

<h3 align="center">The AI-native R IDE for Visual Studio Code. Written in Rust.</h3>

<p align="center">
  You and GitHub Copilot work in <b>the same live R session</b>.<br>
  Same objects, same plots, same tables. Rust keeps queries on a million rows fast.
</p>

<p align="center">
  <a href="#copilot-works-in-your-session">AI-native</a> ·
  <a href="#ask-about-anything-on-screen">What you can ask</a> ·
  <a href="#you-stay-in-charge">Control</a> ·
  <a href="#built-in-rust-for-speed">Rust speed</a> ·
  <a href="#status">Status</a>
</p>

<br>

## Copilot works in your session

Most R tools add AI as a chat box beside your code. You paste output in, copy code back and hope it matches what you're running.

R4VS works differently. GitHub Copilot connects to **the same R process you're using**. It looks at the plot on your screen, the table you've filtered and the code you've selected. It runs R in your session, and you watch the result show up in your own panes.

The native tools behind these workflows ship today. End-to-end trials with a signed-in Copilot model are still in progress (see [Status](#status)).

> **You:** *“My plot needs a title that explains the trend.”*
>
> Copilot finds the plot you have selected, looks at the image and redraws it in your live session. Then it checks the new version. The new plot appears in your Plots pane.

> **You:** *“Why did that fail?”*
>
> Copilot reads the latest error from your Console and the objects involved in Environment. It proposes a fix and runs it after you approve. Then it checks the result by looking again instead of trusting a return code.

> **You:** *“Sort my table by price and keep only 2024.”*
>
> Copilot applies the same sort and filter you'd get by clicking a column header, and `View(df)` updates in front of you.

## Ask about anything on screen

Say “my plot”, “that table” or “the object I expanded”. R4VS tells Copilot exactly what that refers to, so you never paste IDs, logs or screenshots.

| Surface | Try asking | What Copilot can do |
| --- | --- | --- |
| **Plots** | *“Make the axis labels readable.”* | See the selected image, redraw it and check the new plot |
| **Data Viewer** | *“Show only rows where score is missing.”* | Read the visible window or, with approval, the full filtered table, then sort and filter |
| **Environment** | *“What's inside `fit`?”* | Inspect an object's fields and values |
| **Console** | *“What went wrong just now?”* | Read recent output and errors |
| **Source** | *“Run my selection.”* | Run exactly the selected code, nothing more and nothing less |
| **History** | *“How long did the last model take?”* | See origin, status and timing of earlier commands |
| **Shiny** | *“Start my app.”* | Launch `app.R` in VS Code's Integrated Browser, where you decide whether to share the page |

For each surface above, Copilot uses **the same operations** you trigger by clicking. Whatever Copilot changes appears in your panes, and whatever you change Copilot can read.

## You stay in charge

- **Native approvals.** Reading your data and every line of R go through VS Code's own approval dialog. You see the session and the exact code before anything runs. Only the session status lookup, which shares no values, runs without asking.
- **No acting on stale state.** If the plot, table, selection or session changes while a request waits for you, it is refused, never silently redirected.
- **You choose what's shareable.** Turn individual surfaces on or off with `r4vs.sharedSurfaces`, or disable the tools entirely.
- **No hidden limits.** When you approve sharing, nothing is quietly cut short: no sampling and no secret row caps.
- **Native, not bolted on.** R4VS uses VS Code's own Chat, models, agents and sign-in. It adds no separate AI service, account or telemetry.

[What Copilot can see and how to control it](extension/README.md#choose-what-copilot-sees) · [Security model](SECURITY.md)

## Built in Rust for speed

An agent working at full speed needs a session that keeps up. A Rust supervisor owns the R process, the protocol and recovery. The workbench is Rust compiled to WebAssembly. Table queries run in Rust **inside the R process** and read R's own column memory directly, without exporting a copy first.

| On a million rows | First query | Repeat |
| --- | ---: | ---: |
| Filter a numeric column | **8 ms** | **2 ms** |
| Sort a numeric column | **23 ms** | **3 ms** |
| Sort 10 million doubles | 267 ms p95 | **3 ms** p95 |
| Sort a million distinct strings | 301 ms | **3 ms** |
| Source round trip (`1+1`) | **1.2 ms** | |

<sub>Median request-to-reply time unless marked p95. Windows x64, R 4.4.2, release build, synthetic data, excluding screen painting. Method in <a href="docs/ARCHITECTURE.md#in-process-table-queries">the architecture notes</a>.</sub>

Coming from RStudio? The panes, layout and [keyboard shortcuts](extension/README.md#rstudio-shortcuts) will feel familiar from the first minute.

## Status

> [!NOTE]
> R4VS is an early preview. Build it [from source](CONTRIBUTING.md#build-from-source) and use synthetic data in a trusted project. R runs with your account’s permissions. The VS Code Marketplace release comes later.

| | |
| :---: | --- |
| ✅ | Native Copilot tools for session status, inspection, execution and Shiny |
| ✅ | Source, R Console, Terminal, History, Environment, Data Viewer, Plots, Packages, Help and [Shiny](extension/README.md#run-a-shiny-app) on Windows x64 |
| 🔄 | End-to-end trials with a signed-in Copilot model, interrupts and crash recovery |
| 🔄 | macOS, Linux, remote hosts and browser clients |
| 🗓️ | Quarto, R Markdown and the Marketplace release |

### Interrupt long SQLite computations

In the standard R4VS Console, opt in once on a trusted RSQLite connection named `con` that already allows extension loading. This replaces any existing SQLite progress handler on that connection until disconnect. Skip this if another tool needs that handler.

```r
DBI::dbGetQuery(con, "SELECT load_extension(?, 'sqlite3_r4vs_init')",
                params = list(getLoadedDLLs()[["r4vsview"]][["path"]]))
```

Use Console Interrupt or cancel the running Copilot tool. Wait for R to respond and check the transaction state before continuing. SQLite can roll back a transaction. The progress handler covers SQLite VM work. A lock wait can keep R busy even after Stop.

### Interrupt a SQLite lock wait

For a connection you control, RSQLite can return to R between lock retries. This is a separate opt-in that replaces the connection's busy handler or numeric timeout. Skip it if another tool manages that policy. It works without loading a SQLite extension.

```r
RSQLite::sqliteSetBusyHandler(con, function(attempt) {
  if (attempt >= 150L) return(0L)
  Sys.sleep(0.01)
  1L
})
```

This example waits 10 ms between retries for up to 150 retries per lock encounter. RSQLite can report `database is locked` for both an interrupt and an exhausted retry budget. Check the transaction and the affected rows before deciding whether to retry. To remove the handler, run `RSQLite::sqliteSetBusyHandler(con, NULL)`. Reapply any previous policy explicitly.

## Get involved

Bug reports with a synthetic reproduction, AI workflows you wish worked and runs on platforms we haven't tested yet are the most useful contributions right now. Start with [CONTRIBUTING.md](CONTRIBUTING.md). Report vulnerabilities privately as described in [SECURITY.md](SECURITY.md).

## License

Free software under the [GNU General Public License, version 3](LICENSE), distributed without warranty. Copyright © 2026 the R4VS authors. R is installed separately. Third-party licenses are listed in the [dependency inventory](docs/DEPENDENCIES.md).

<sub>R4VS is an independent project with original artwork. It is not affiliated with the R Foundation, Posit, Microsoft, GitHub or the Rust Foundation. RStudio, Shiny and Quarto are trademarks of Posit Software, PBC. Visual Studio Code and GitHub Copilot are trademarks of Microsoft Corporation or GitHub, Inc.</sub>
