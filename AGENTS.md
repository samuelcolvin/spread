# Repository Guidelines

`CLAUDE.md` is a symlink to this file.

## Project Structure & Module Organization

This is a small Rust GPUI spreadsheet viewer for CSV, Parquet and XLSX files. Editing is not supported.

- `src/main.rs` handles CLI parsing, the non-GUI `--display` output modes, window startup and app lifecycle.
- `src/workbook.rs` defines the in-memory sheet model (`WorkbookData`, `SheetData`, `CellData`, the `SheetSource` trait), dispatches loading by file extension in `load_workbook`, formats displayed values, calculates missing formula values, and handles clipboard, search and selection helpers.
- `src/sources/` holds one loader per format: `csv.rs`, `parquet.rs` and `xlsx.rs`.
- `src/view.rs` renders the spreadsheet with GPUI, including headers, cells, scrolling, scrollbars, selection and keyboard/mouse input.
- `build.rs` is the build script.
- `packaging/macos/` holds `Info.plist` (app bundle metadata and the file associations Finder uses) and the app icons.
- `scripts/xlsx_inspect.py` is an openpyxl-based reference inspector for comparing XLSX display output.
- `scripts/generate_macos_icons.sh` regenerates the macOS icons from `spread-logo.svg`.
- `examples/` holds a sample workbook (`construction-business-plan.xlsx`) and the README screenshots.

Unit tests live inline in the Rust modules under `#[cfg(test)]`. Some tests in `workbook.rs` read local fixture workbooks (`cloud-usage.xlsx`, `pydantic-by-numbers.xlsx`) from the repo root; these are not committed, and the tests return early when the file is missing.

## Build, Test, and Development Commands

- `make help`: list supported Make recipes.
- `make install-dev`: build the project and install pre-commit hooks (via `prek`).
- `make install-cli`: install the `spread` binary with `cargo install`.
- `make install-macos`: run `install-cli` and `macos-app`.
- `make macos-bundle`: build and ad-hoc sign `Spread.app` into `target/release/Spread.app` without installing it. CI uses this to produce the release asset.
- `make macos-app`: build and install only `Spread.app` (default `~/Applications/Spread.app`, override with `APP_DIR=...`) and register it with Launch Services.
- `make macos-icons`: regenerate the app and document icons.
- `make format`: run `cargo fmt --all`.
- `make check` (alias `make lint`): run `cargo clippy --all-targets -- -D warnings`.
- `make test`: run all Rust unit tests.
- `cargo run -- examples/construction-business-plan.xlsx`: open a workbook in the GPUI viewer.
- `cargo run -- --display json examples/construction-business-plan.xlsx`: print the Rust sheet inspection JSON. `--display` also accepts `xml`, `table` and `audit`; `--list-sheets` and `--sheet <name or 1-based index>` are also available.
- `uv run scripts/xlsx_inspect.py --json examples/construction-business-plan.xlsx`: print the openpyxl reference JSON.

On macOS, building needs full Xcode with the Metal toolchain, because `gpui` compiles Metal shaders at build time. The Command Line Tools alone fail with `unable to find utility "metal"`. See the README for setup.

## CI and Releases

`.github/workflows/ci.yml` runs lint, tests on Linux and macOS, and a `build-macos-app` job that runs `make macos-bundle` and uploads `Spread-macos-arm64.zip` as a workflow artifact on every push and PR. When a tag is pushed, `build-macos-app` first fails unless the tag (with or without a leading `v`) matches the `version` in `Cargo.toml`, so bump `Cargo.toml` before tagging. On tags, `sign-macos-app` takes that ad-hoc bundle into the protected `apple-signing` environment. It re-signs the bundle with the Developer ID certificate and hardened runtime, notarizes it with `notarytool`, staples the ticket and uploads `Spread-macos-arm64-signed`. The environment needs the secrets `APPLE_DEVELOPER_ID_P12_BASE64`, `APPLE_DEVELOPER_ID_P12_PASSWORD`, `APPLE_NOTARY_KEY_P8`, `APPLE_NOTARY_KEY_ID` and `APPLE_NOTARY_ISSUER_ID`. Then the `release` job creates the GitHub release for that tag if it doesn't exist and attaches the signed zip. The bundle version in `Info.plist` is set from the tag, with a leading `v` stripped.

## Coding Style & Naming Conventions

Use standard Rust formatting via `cargo fmt`. Keep code modular: format-specific parsing belongs in `src/sources/`; the shared sheet model and value formatting belong in `workbook.rs`; rendering and input handling belong in `view.rs`; CLI concerns stay in `main.rs`.

Prefer descriptive snake_case names for functions and variables. Types use UpperCamelCase. Keep comments sparse and only add them when they explain non-obvious behavior or API constraints.

## Testing Guidelines

Use Rust unit tests with `#[test]`, colocated with the module being tested. Name tests after the behavior, for example `formats_percentage_values` or `loads_pydantic_by_numbers_dollar_formats`.

At the end of every run, you MUST run `make check` and fix any issues. If the change is testable or could affect behavior, you MUST also run `make test` and fix any failures.

```sh
make check
make test
```

For XLSX display behavior, compare Rust JSON output against the Python reference script when practical.

## macOS App Bundle

Finder integration depends on `packaging/macos/Info.plist`. When adding support for a new file format, update all of these together: a loader in `src/sources/` plus the extension dispatch in `load_workbook` in `src/workbook.rs`, the README, and the app bundle document types in `Info.plist` (`CFBundleTypeExtensions` and `LSItemContentTypes`). Re-run `make macos-app` after changing app metadata so Launch Services sees the new associations.

## Commit & Pull Request Guidelines

Use short, imperative commit messages such as `Add percentage formatting` or `Fix horizontal scroll sync`.

The README says the project does not accept outside PRs; feature requests go through issues. When opening a PR here, include a concise description, the files or behavior changed, and the verification commands run. Include screenshots or short screen recordings for GPUI rendering or scrolling changes.
