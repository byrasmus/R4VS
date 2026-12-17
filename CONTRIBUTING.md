# Contributing to R4VS

Thank you for your interest in R4VS. The project is an early engineering preview, so issues that describe a concrete R workflow in VS Code, a bug with a synthetic reproduction or a platform we have not tested yet are especially useful.

## Before you start

- Build with the [instructions in the README](README.md#build-from-source).
- Keep each change to one coherent, observable outcome, and match the scope of testing to the changed behavior.
- Prefer deleting or reusing code over adding layers. Remove superseded paths in the same change.
- Performance-sensitive work belongs in the Rust runtime or workbench. TypeScript bridges the VS Code API.
- Every feature must work both by hand and through native GitHub Copilot tools in the same live R session.
- Use synthetic data only, in code, tests, issues and screenshots.

## Tests

Run the checks that cover your change, for example `npm --prefix extension test` for the Node tests, `cargo test` for Rust and the Extension Host tests for VS Code behavior. The Playwright pixel comparisons in `extension/tests/ui` read reviewed baselines from a local, untracked folder and are a maintainer-only check for now.

## Pull requests

Open a pull request against `main` and fill in the template. Describe the user-visible outcome, what was deleted or reused, the commands you ran with their results, and any platforms or risks you could not verify. Pull requests are merged by squash.

## Independent review brief

Every feature, including small changes, requires independent confirmation that it fits the planned architecture before completion, PR submission or merge.

> Compare each feature with the stated outcome and the [architecture decisions](docs/ARCHITECTURE.md). Trace component responsibilities, data flow and shared UI/Copilot operations. Cite the decision and code supporting each verdict. Withhold approval if evidence is missing or the implementation conflicts with the plan. Recheck corrections.
>
> Review the intended outcome and the complete diff against the stated base, read-only. Trace one happy path and one failure from UI to R and back. Identify deletable code and tests, stale callers, unsafe assumptions, workflow regressions and missing evidence. Prioritize user-visible harm. Give file, location, reproducer and smallest fix for each material finding. State what you did not verify. Do not edit files or run CI.

## License of contributions

R4VS is licensed under [GPL-3.0-only](LICENSE). By submitting a contribution you agree that it is licensed under the same terms, and you confirm that you have the right to submit it. Do not contribute code, icons or other material copied from projects with incompatible licenses, such as RStudio.
