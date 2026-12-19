# Dependency inventory and reuse review

Snapshot 2026-12-14. Exact resolved trees are [Cargo.lock](../Cargo.lock) and [package-lock.json](../extension/package-lock.json). Use cargo tree and npm ls --all to inspect changes. No candidates below are bundled simply because they were reviewed. On 2026-12-17 the license fields of every locked Rust crate read MIT, Apache-2.0, BSD-2-Clause, Zlib, Unlicense or Unicode-3.0, alone or as alternatives. r-efi also offers LGPL-2.1-or-later as an alternative. All are compatible with GPL-3.0. R's COPYRIGHTS file places R.h, Rinternals.h and R_ext headers under LGPL-2.1 or later, while Rembedded.h and Rinterface.h, used only by the embedding test front end, remain GPL.

## Prototype inputs

| Component | Role | Evidence and constraints |
| --- | --- | --- |
| Stable Rust 1.100.1, Cargo and MSVC | Local Windows build | No Rust needed at end-user runtime once binaries are packaged |
| serde 1.0.230, serde_json 1.0.157, getrandom 0.3.4 | Native protocol and OS randomness | Verify MIT/Apache terms and transitive target-specific grants before shipment |
| portable-pty 0.9 | Embedded system terminal beside the R Console | MIT per crate metadata. Pulls platform crates such as filedescriptor, nix, serial2, winapi and winreg. Include them in the release review |
| hashbrown 0.16.1, memchr 2.8.4, rayon 1.12.0 | Column indexing, substring matching and parallel work in the Rust viewer | Locked Cargo metadata reports MIT OR Apache-2.0 for hashbrown and rayon, Unlicense OR MIT for memchr |
| icu_collator 2.4.1, icu_locale_core 2.4.0 | Locale-aware text ordering | Unicode-3.0 per locked Cargo metadata. Include the data dependencies in the release review |
| Optional [Shiny](https://shiny.posit.co/r/reference/shiny/latest/runapp) 1.13.0 | Run App and the local Shiny tests | Selected R library, installed separately. Windows DESCRIPTION reports MIT + file LICENSE. Tested 2026-12-17 |
| Optional rlang 1.2.0 | Detect lazy and active bindings before inventory reads. Without rlang only names and generic kinds are available | Installed Windows DESCRIPTION reports MIT + file LICENSE |
| wasm-bindgen 0.2.130 with matching CLI, web-sys 0.3.107 | Rust workbench in the webview, browser bindings | MIT OR Apache-2.0. Generated JS and Wasm ship in the VSIX, so include notices |
| serde-wasm-bindgen 0.6.5 | Typed webview messages | MIT |
| @xterm/xterm 6.0.0, @xterm/addon-fit 0.11.0 | Terminal rendering in the workbench webview, loaded from node_modules | MIT per installed package.json. Ships in the VSIX, so include notices |
| TypeScript 5.9.3, @types/node 22.15.30, @types/vscode 1.140.0 | Dev only | Includes native tool image results. Host manifest requires 1.142+. Verify bundled output and notices separately |
| [Prettier](https://prettier.io/) 3.10.3 | Formats JavaScript, TypeScript, HTML, CSS, JSON and YAML | Dev only. MIT. Locked in `extension/package-lock.json`. No transitive npm dependencies or packaged formatter code. |
| [styler](https://styler.r-lib.org/) 1.11.0 (locally tested version) | Formats R code and Quarto fixtures | Dev only. MIT. CRAN package with dependencies. Line-break scope preserves tokens and validates the parsed expression. No formatter code in the shipped runtime. |
| [Playwright Test](https://playwright.dev/docs/test-snapshots) 1.59.1 | Local browser checks and pixel comparisons of built Wasm | Dev only. Apache-2.0 for the runner, Playwright and core. Optional macOS fsevents is MIT. Matching Chromium is installed separately. No browser in the extension |
| [R](https://www.r-project.org/about.html) 4.4.2 + jsonlite 1.8.9 | User-installed R and the session protocol codec | R GPL, jsonlite local DESCRIPTION MIT + file LICENSE. The local VSIX stages jsonlite with its license as a private fallback. Verify native binaries, bundled components and notices for each target before release. The viewer links the installed R runtime |
| [ragg](https://ragg.r-lib.org/) 1.5.2 with systemfonts 1.3.2 and textshaping 1.0.5 | In-memory plot capture and PNG, JPEG and TIFF export in the user's R | User-installed. MIT + file LICENSE for all three. Without ragg, Plots shows an install command and never installs it. Bundling per target is open |
| [Pandoc](https://pandoc.org/) 3.13 | Saved document Viewer converts Markdown to HTML in a separate process | User-installed, found through QUARTO_PANDOC, RSTUDIO_PANDOC or PATH. GPL-2.0-or-later. Never bundled or linked, so it ships no notice obligation. Without Pandoc the Viewer reports the missing converter. The official Quarto CLI remains an open alternative |
| Optional knitr 1.51 | Clean data run of a saved .qmd or .Rmd in a separate R process | User-installed. Local DESCRIPTION reports GPL. Runs in its own R process, never in the Console session |
| Optional devtools 2.5.1 | Build pane Test, Check and Document in a separate R process, and Load All in the selected session | User-installed. Local DESCRIPTION reports MIT + file LICENSE. Without devtools the Build pane asks for install.packages("devtools") |
| png 0.18.1 with fdeflate, flate2, miniz_oxide, crc32fast, simd-adler32, adler2 and bitflags | Rust encodes plot pixels borrowed from R | MIT or Apache-2.0. miniz_oxide also offers Zlib. Verify notices before shipment |
| [@vscode/vsce](https://github.com/microsoft/vscode-vsce) 4.1.1 | Local VSIX packaging only | Microsoft CLI, MIT. Installed separately. Neither the CLI nor its dependencies ship in the extension |
| [hayro](https://github.com/LaurenzV/hayro) 0.10.0 with `embed-fonts`, and [tiff](https://github.com/image-rs/image-tiff) 0.11.3 | `r4vs-runtime --file` draws a saved PDF or TIFF plot for the Source pane in its own process | Locked Cargo metadata: hayro, its hayro-* crates, vello_cpu, vello_common, kurbo, peniko, fearless_simd, skrifa, read-fonts and font-types Apache-2.0 OR MIT; tiff MIT; weezl MIT OR Apache-2.0; zune-jpeg MIT OR Apache-2.0 OR Zlib; yoke Unicode-3.0. `embed-fonts` ships replacement fonts for PDFs that do not embed theirs, as R's `pdf()` fallback without cairo writes. Verify those font licences and notices before release. The runtime grew from 1.2 MB to 8.2 MB, see [P21](PERFORMANCE.md) |
| [Viewer library](../runtime/view.c) | C and Rust static library using existing Rayon | Linked against R.dll using matching headers on Windows x64. Review platform ABIs, R linkage and distribution obligations before shipping |
| Original SVG | Workbench icons | No copied RStudio images or bundled fonts |

## Evaluate before adding code

Public README, package metadata and repository activity identify candidates. Push dates are maintenance signals only. No reliability, support or redistribution claim follows from a repository label. Recheck exact versions, transitive licenses, recent releases, support channels, binaries and security history at selection.

| Candidate and observed public activity | Decision to test |
| --- | --- |
| [vscode-R](https://github.com/REditorSupport/vscode-R) MIT, Dec 2026. [radian](https://github.com/randy3k/radian) MIT, Nov 2026 | Learn editor and completion behavior. Avoid duplicate language commands or Python runtime ownership. Resolve the specific R Console extension identity before evaluation |
| [Ark](https://github.com/posit-dev/ark) MIT repository, Dec 2026 | Kernel trial in [architecture](ARCHITECTURE.md). Audit R linkage, embedded libraries, license notices and supported APIs independently |
| [languageserver](https://github.com/REditorSupport/languageserver) MIT + file LICENSE, [Air](https://github.com/posit-dev/air) MIT, Dec 2026 | Compare static LSP behavior, formatting, package footprint, cold startup, live completions and coexistence before choosing one provider per feature |
| [httpgd](https://github.com/nx10/httpgd) GPL-2.0, Dec 2026 | Test plot history, resize, grid, replay, HiDPI, authentication and private forwarding. Check vendored code and graphics license terms. GPL-2.0-only code cannot be combined with GPL-3.0-only R4VS, so confirm "or later" before bundling |
| [Quarto monorepo](https://github.com/quarto-dev/quarto) Dec 2026 | Prefer official extension and visual editor. Old [standalone repo](https://github.com/quarto-dev/quarto-vscode) archived. Verify per-package terms, execution target, source round-trip, mixed languages and [Quarto CLI](https://quarto.org/docs/tools/vscode/) |
| [R debugger](https://github.com/ManuelHentschel/VSCode-R-Debugger) and [vscDebugger](https://github.com/ManuelHentschel/vscDebugger), MIT, Oct 2026 | Check DAP attach to the same PID and frame visibility. Reject silent parallel sessions |
| [rstudioapi](https://rstudio.github.io/rstudioapi/reference/index.html), [mcptools](https://github.com/posit-dev/mcptools), [btw](https://github.com/posit-dev/btw), Dec 2026 | Evaluate documented contracts and bounded summaries. Check exact DESCRIPTION and notices. No generic availability claim or second chat |
| [TanStack Virtual](https://github.com/TanStack/virtual) and [Glide Data Grid](https://github.com/glideapps/glide-data-grid), MIT, Dec 2026 | Compare accessible DOM and canvas options, React cost, two-axis virtualization, memory, selection and screen readers. Prove million-row interaction first |
| DBI, renv, knitr, devtools, testthat, reticulate | Prefer established R interfaces. Verify optional package licenses, process boundaries, failure behavior and library isolation separately |

## Distribution hold

R4VS targets free open source. The project license is [GPL-3.0-only](../LICENSE). The source repository contains only original R4VS code and synthetic fixtures. No third-party source, images or fonts are vendored, and dependencies are referenced through the lockfiles. The hold below applies to binaries, packaged VSIX files and Marketplace listings. Do not publish those until the dependency compatibility review is complete. Never assert rights from a dependency license or copy AGPL source, such as RStudio code, into the extension. Audit actual release binaries, generated assets, R code, native libraries, external helpers and every target. Document compatibility, source availability, applicable notices and contributor rights. Review name and trademarks independently. Add third-party notices when supported by that review. Keep an SBOM per VSIX and record the hashes, approved source and build recipe.
