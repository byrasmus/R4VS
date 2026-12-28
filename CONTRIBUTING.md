# Contributing to R4VS

Thank you for your interest in R4VS. The project is an early engineering preview, so issues that describe a concrete R workflow in VS Code, a bug with a synthetic reproduction or a platform we have not tested yet are especially useful.

## Before you start

- Follow the [build instructions](#build-from-source) below.
- Keep each change to one coherent, observable outcome, and match the scope of testing to the changed behavior.
- [Check what we can reuse](#reuse-before-implementation) before writing code. Remove superseded paths in the same change.
- Performance-sensitive work belongs in the Rust runtime or workbench. TypeScript bridges the VS Code API.
- Every feature must work both by hand and through native GitHub Copilot tools in the same live R session.
- Use synthetic data only, in code, tests, issues and screenshots.

## Reuse before implementation

**Build or extend a custom solution only when the demonstrated benefit outweighs the additional risk of defects and the cost of maintaining it.** If the evidence is inconclusive, reuse the existing solution where it meets the requirements. Otherwise keep the gap open and test the uncertain part in isolation.

1. **Find the best alternative.** Never hand-write a keyword list, pattern or parser before trying to get the answer from the language or tool that owns it, live or generated at build time. Start with existing R4VS operations. Check relevant public VS Code APIs, standard libraries, R, Quarto, knitr and maintained packages. Compare them against the same requirements, including supported hosts, privacy, licensing and dependency costs. Use RStudio as a reference for interaction and shortcuts.
2. **Name the gap before coding.** Show the user action the best alternative cannot support, a reproducible failure or a measured cost. Cite the API limitation, example or measurement. A preference for a language or an assumed speedup is insufficient.
3. **Own only the missing behavior.** Keep one operation and one owner of its state across buttons, shortcuts and Copilot. For example, a missing RStudio shortcut usually needs a binding to an existing operation. It rarely needs a new implementation of the operation.
4. **Verify the gain and the risk.** Compare the same input and action against the reference where available. For speed claims, measure the complete action on the same workload. Add a regression test for the most likely new failure and check recovery. Record the evidence, remaining risks and maintenance burden in the review.

## Build from source

You need stable Rust with Cargo, the platform linker and the `wasm32-unknown-unknown` target, wasm-bindgen CLI 0.2.130, Node.js 24.2 or later with npm, Microsoft VS Code 1.142 or later, and R with the `jsonlite` and `knitr` packages. The build takes the pattern of a chunk header from knitr. The wasm-bindgen CLI must match the version pinned in [the workbench manifest](workbench/Cargo.toml).

1. Install R. The runtime searches PATH, then the location registered by the R installer on Windows. To use another version, set an absolute executable path in the machine setting `r4vs.rPath`.
2. Check that `Rscript --vanilla -e "library(jsonlite); library(knitr)"` succeeds. Install missing packages yourself in the intended R library. The extension never changes it.
3. Build from the repository root. The data viewer library is compiled against the matching 64-bit R headers and R shared library. Use MSVC Build Tools with Windows SDK (winsqlite3ext.h) on Windows or `R CMD SHLIB` with SQLite development headers (sqlite3ext.h) on Unix (untested so far). Put `Rscript` and `R` on PATH or set `R_HOME`. The build places the runtime and viewer library together in `extension/out`.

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

## Map an RStudio command

1. Find the exact ID in the [offline catalog](workbench/src/rstudio.txt). Run `cargo test --locked -p r4vs-workbench command_coverage -- --nocapture` to print the operation or `unmapped` for every ID. The test rejects duplicate or unknown mappings.
2. Add one row to [COMMANDS](workbench/src/commands.rs). For example, `("previousPlot", Button("plots", "prev"))` reuses the control, disabled state and selection checks. `Tab("history")` uses the existing pane. Commands without defaults can receive keys through `r4vs.rstudioBindings`. Only introduce a new operation when the workbench needs different behavior. Define its [scope](workbench/src/shortcuts.rs) and [dispatch](workbench/src/ui.rs) and check the corresponding agent operation.
3. Test both platform columns and actual behavior, including focus, disabled controls and stale targets. See the [command mapping decision](docs/ARCHITECTURE.md#rstudio-keyboard-profile).

Run `./workbench/refresh-commands.ps1` in PowerShell 7.3+ when refreshing the pinned RStudio release. Only this maintainer step accesses GitHub. Review the tag, digest, platform conditions and [Posit reference](https://docs.posit.co/ide/user/ide/reference/shortcuts.html). Rows with defaults have Windows/Linux and macOS columns. A vertical bar separates alternatives, `-` means no default and `?` requires review of conditional or multi-step shortcuts. The anonymous F1 binding is associated with `goToHelp` locally. Keep unreviewed operations unmapped.

## Test an installed preview

Use the build prerequisites above and Microsoft's [vsce](https://code.visualstudio.com/api/working-with-extensions/publishing-extension#platformspecific-extensions) CLI on PATH (tested with `@vscode/vsce` 4.1.1). Build on the target host with matching Node, Rust, R and jsonlite architecture. Supply a trusted, reviewed, installed jsonlite directory for that R build. Packaging executes its code and includes its native library. Use only a disposable local profile under the [distribution hold](docs/DEPENDENCIES.md#distribution-hold).

```powershell
$previous = $env:R4VS_INSTALLED
$preview = [IO.Directory]::CreateTempSubdirectory('r4vs-install-')
try {
    $codec = Rscript --vanilla -e "cat(find.package('jsonlite'))"
    npm --prefix extension run package -- "$codec" "$preview/r4vs.vsix"
    if ($LASTEXITCODE) { throw 'Packaging failed' }
    code --user-data-dir "$preview/profile" --extensions-dir "$preview/extensions" --install-extension "$preview/r4vs.vsix"
    if ($LASTEXITCODE) { throw 'Installation failed' }
    $installed = @(Get-ChildItem "$preview/extensions" -Directory -Filter 'r4vs-local.r4vs-*')
    if ($installed.Count -ne 1) { throw 'Expected one installed R4VS preview' }
    $env:R4VS_INSTALLED = $installed[0].FullName
    node --test --test-name-pattern "installed preview" extension/tests/session.test.mts
    if ($LASTEXITCODE) { throw 'Installed preview check failed' }
} finally {
    $env:R4VS_INSTALLED = $previous
    $preview.Delete($true)
}
```

The local identity is `r4vs-local.r4vs`. The owner selects the public publisher before release. The package includes the supervisor, viewer, compiled workbench, terminal assets and a private jsonlite fallback. Installation needs no compiler, npm or changes to the user's R library.

## Tests

For a local PR check, review the code first, fetch `origin/main` and stage the intended changes or use a clean checkout. Run from the repository root.

```sh
git fetch origin main
npm --prefix extension run check:pr
```

The check requires the branch to contain the fetched main commit. It checks the complete diff, including staged files. Prose changes need a separate link and rendering review. Code runs rustfmt, Prettier and styler formatting checks, native and Wasm Clippy, workspace tests and TypeScript compilation. Workbench-only changes run Playwright, runtime source changes run the R group, and shared or unfamiliar changes run both in parallel. The check builds in temporary storage using Cargo's cache and leaves the running extension alone. R tests need local loopback access and the packages installed by the [Check workflow](.github/workflows/check.yml), including the database drivers, import readers and Plumber. UI tests require Playwright Chromium and the reviewed local baselines.

Install the Rust `rustfmt` component and the R package `styler` (`install.packages("styler")`) alongside the extension development dependencies. With Cargo and Rscript available, run `npm --prefix extension run format` to format Rust, JavaScript, TypeScript, HTML, CSS, JSON, YAML and R source, including Quarto fixtures. Run `npm --prefix extension run format:check` to verify formatting without writing files. Styler preserves R tokens and checks the parsed expression. The formatters run on repository source and exclude ignored files. VS Code formats web sources and Rust on save when the recommended Prettier and rust-analyzer extensions are installed.

The [Check workflow](.github/workflows/check.yml) runs the same command automatically on every pull request to `main` on Windows x64, and `main` requires it to pass before merge. It skips the pixel comparisons, which need the local baselines. Record the printed base and tree in the PR. Before merging, refresh main and verify the base and the PR commit's tree still match. Use `git rev-parse HEAD^{tree}` on the checked-out PR commit. Repeat the check if either changed. This local result does not cover Extension Host, live Copilot, visual review in VS Code, installation or other platforms. Complete the applicable checks separately.

Run the checks that cover your change, for example `npm --prefix extension test` for the Node tests, `cargo test` for Rust and the Extension Host tests for VS Code behavior. The Playwright pixel comparisons in `extension/tests/ui` read reviewed baselines from a local, untracked folder and are a maintainer-only check for now.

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

## Pull requests

Open a pull request against `main` and fill in the template. Describe the user-visible outcome, what was deleted or reused, the commands you ran with their results, and any platforms or risks you could not verify. Pull requests are merged by squash.

## Independent review brief

Before committing a feature, ask a fresh [`r4vs_reviewer`](.codex/agents/r4vs_reviewer.toml) to apply this brief. If named agents are unavailable, give the same brief to a fresh read-only subagent or an independent person. Supply the base commit, complete diff (including new files), intended outcome, acceptance criteria, applicable project rules and test evidence. The author cannot approve their own work.

**Reviewer instructions.** Work read-only. Do not edit files, run CI or delegate the review. Inspect the complete change against the stated base. For each changed implementation, answer the following questions independently.

1. **Should this code exist?** Try deletion first. Apply [Reuse before implementation](#reuse-before-implementation). Name the best alternative, verify its limitation and weigh the demonstrated user benefit against new failure modes and long-term upkeep. Challenge unnecessary dependencies, duplicated state and obsolete callers.
2. **Could something else give the answer?** Be uncompromising here. Make your own list of every special case the change adds or extends, or leaves in a function it changes: keyword and name lists, patterns, prefixes, text matching, hand-written parsers, version checks and branches for single names. Do not rely on the author's list. For each one ask whether the language, its parser, an installed package, the tool, a public API or a maintained library can supply the answer live, at build time or as a correction afterwards. Run a read-only probe when that can settle it. Report a table with the special case, the possible owner, the probe or source you checked, and `KEEP` or `REPLACE`. `KEEP` needs a demonstrated limitation or measurement and a test against the owner. Speed, simplicity, habit or RStudio parity without evidence is not enough. One `REPLACE` makes the verdict `REUSE`, and one case without evidence makes it `INSUFFICIENT EVIDENCE`. Never reduce either to a nit or a follow-up. An older case elsewhere in a changed file must have a row in the roadmap.
3. **Does it fit the product?** Check the requirements and [architecture decisions](docs/ARCHITECTURE.md). Trace a successful action and a failure through the affected components. Check ownership, data copies, permissions, stale targets, recovery and whether the UI and Copilot use the same operation where applicable.
4. **What proves it?** Check the comparison with the relevant reference, regression coverage and evidence for the affected platforms. Verify performance claims against the same end-to-end workload. Identify missing or redundant tests and state what remains unverified. Passing tests alone cannot justify custom code.

Give one verdict per feature or reviewed block. Cite the reviewed revision or diff, relevant decision, code locations and evidence. For each blocking finding give the consequence, a reproducer or supporting evidence, and the smallest fix.

| Verdict | Meaning |
| --- | --- |
| `APPROVED` | Required evidence supports the change and its benefits justify the remaining risk and upkeep. |
| `DELETE` | The behavior survives removal or serves no current requirement. |
| `REUSE` | An existing solution meets the requirements at lower overall risk. |
| `SIMPLIFY` | Necessary behavior can be kept with materially less complexity. |
| `REWORK` | Correctness, architecture or another requirement is violated. |
| `INSUFFICIENT EVIDENCE` | A required comparison, test or other proof is missing. Specify what would resolve it. |

Only `APPROVED` clears independent review. Without a reviewer, review stays pending. The author fixes findings and reruns affected checks. The reviewer rechecks the revised diff and evidence before approval. Record the reviewer, findings, corrections and final verdict in the review record. Every feature, however small, needs approval before completion, PR submission or merge.

## License of contributions

R4VS is licensed under [GPL-3.0-only](LICENSE). By submitting a contribution you agree that it is licensed under the same terms, and you confirm that you have the right to submit it. Do not contribute code, icons or other material copied from projects with incompatible licenses, such as RStudio.
