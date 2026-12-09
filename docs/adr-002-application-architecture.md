# ADR 002. Unstaged application architecture

**Status** — Adopted. The [architecture guide](architecture.md) describes the source layout and contracts. This record captures the reason for the decision and the migration checks.

## Decision

Keep Unstaged as one Cargo package and one portable desktop executable. Organize it by responsibility using Rust modules. The GPUI app owns the review workflow and window state. The repository module owns Git and worktree access. The languages module owns packs, syntax, and LSP. Review notes own the saved draft and its Markdown representation.

This gives each feature a predictable place to change and keeps tests close to the behavior they check. The refactor preserves the installed Git and language servers, the existing WSL bridge, and optional language packs loaded at runtime. Windows remains the first distribution target. Host-specific code lives behind the worktree and app-data boundaries so a Linux or macOS build can use the same review workflow.

## Code audit before the refactor

The audit counted 7,885 lines across ten Rust source files, including comments, blank lines, and tests. Excluding inline test modules leaves 6,512 lines, with 63% in the four files below. The proposed boundaries follow distinct responsibilities within those files.

| File | Total / outside tests | Responsibilities identified during the audit |
| --- | ---: | --- |
| `main.rs` | 1,235 / 1,195 | Startup and rendering share a file with worktree scanning, diff cache and prefetch, change detection, language-server approval, session reuse, and definition routing. |
| `review_ui.rs` | 1,304 / 1,286 | The inline editor and review panel share a file with draft loading and saving, range capture, anchor reconciliation, and copy. A visual change and an anchor correctness fix should have different entry points. |
| `lsp.rs` | 1,278 / 1,003 | Manifest fields, client executable discovery, and Angular template detection share a file with JSON-RPC framing, process lifecycle, document synchronization, and coordinate conversion. |
| `repository.rs` | 1,017 / 641 | Git invocation and parsing, file identity, path containment, and host selection share a file. Real worktree tests account for much of its length. Preserve `Repository` as the caller-facing API. |

Two dependencies made simple file moves insufficient. Pack manifests referenced `Profile` from the client and `Syntax` from the renderer, while syntax loaded assets from the pack archive. The archive also used the note store's app-data path helper. The resulting design puts passive declarations and validation below the runtimes, with a shared app-data path function for both stores. [Manifest types](../src/languages/manifest.rs) · [App-data path](../src/app_data.rs)

The existing sidebar, typed change metadata, and bounded WSL protocol provided boundaries to preserve. [Changes sidebar](../src/app/changes_view.rs) · [Repository change types](../src/repository.rs) · [WSL transport](../src/repository/wsl.rs)

## Reference projects

These observations describe the upstream branches inspected on December 9, 2026. Package names and layouts can change.

| Project | Source structure | What Unstaged adopts |
| --- | --- | --- |
| Zed | `zed` assembles the application. `git_ui` consumes project and workspace APIs. `project`, `git`, and `lsp` have defined roles, with GPUI dependencies also present below the view crates. | Keep one composition root and name modules for capabilities. Keep Git and protocol operations callable without a window even where the syntax integration needs GPUI Kit. [Development guide](https://zed.dev/docs/development) · [`git_ui` manifest](https://github.com/zed-industries/zed/blob/main/crates/git_ui/Cargo.toml) · [`project` manifest](https://github.com/zed-industries/zed/blob/main/crates/project/Cargo.toml) · [`lsp` manifest](https://github.com/zed-industries/zed/blob/main/crates/lsp/Cargo.toml) |
| OpenCode Desktop | The main OpenCode project's current desktop app is Electron with a bundled CLI. Its Solid app is shared, with a desktop preload boundary for host integration. | Keep environment selection and process lifecycle outside view rendering. Unstaged can express that boundary as Rust calls within the desktop process. [Desktop README](https://github.com/anomalyco/opencode/blob/dev/packages/desktop/README.md) · [App package](https://github.com/anomalyco/opencode/blob/dev/packages/app/package.json) · [Preload](https://github.com/anomalyco/opencode/blob/dev/packages/desktop/src/preload/index.ts) |
| OpenCode Rune | The separate Rust rewrite documents a thin native entry point, a shared app library also used by the web entry point, and capability-based feature crates. | Keep startup thin, keep feature state together, and make subprocess lifetime explicit. Unstaged has one app entry point and can use modules today. [Rune architecture](https://github.com/anomalyco/opencode-rune/blob/dev/ARCHITECTURE.md) · [Sidecar lifecycle](https://github.com/anomalyco/opencode-rune/blob/dev/crates/opencode-servers/src/sidecar.rs) |
| Helix | Its terminal executable composes separate core, view, VCS, and LSP crates. | Separate editor-facing coordinates and project routing from LSP wire handling. A Cargo boundary is independent of how the desktop binary and optional packs are distributed. [Workspace](https://github.com/helix-editor/helix/blob/master/Cargo.toml) · [View dependencies](https://github.com/helix-editor/helix/blob/master/helix-view/Cargo.toml) |
| GitUI and Jujutsu | GitUI has an app package and a small set of supporting crates including `asyncgit`. Jujutsu has distinct CLI, library, working-copy, and Git backend packages. | Give Git operations an interface that review and future history can share. Keep fixture coverage at the boundary, including the actual Git executable. [GitUI workspace](https://github.com/gitui-org/gitui/blob/master/Cargo.toml) · [Jujutsu workspace](https://github.com/jj-vcs/jj/blob/main/Cargo.toml) |

Use the Rust Book's `name.rs` plus `name/` layout for a module with children. Keep child modules private by default and use `pub(super)` for parent-facing operations and `pub(crate)` for the small set called by other features. Rust enforces visibility within the package. Review enforces the direction of dependencies between features. Consider a library target or workspace member when a second executable needs a stable API, a dependency needs compile-time isolation, or build timings support extraction. File length is a signal to inspect ownership. [Rust module layout](https://doc.rust-lang.org/book/ch07-05-separating-modules-into-different-files.html) · [Cargo workspaces](https://doc.rust-lang.org/cargo/reference/workspaces.html)

## Migration and verification

The migration split the existing behavior by ownership, then integrated the window, repository, language, and note modules. The checks below describe the evidence needed to qualify that work.

| Step | Work | Evidence |
| --- | --- | --- |
| 0. Baseline | Record the existing build and review-journey results on a fixed fixture before moving code. Reuse the [fixture generator](../tests/create_review_fixture.py), [language fixtures](../tests/language-packs/README.md), and [performance and UI checks](implementation-plan.md#performance-and-correctness-gates). | Capture startup to first painted diff, cached and uncached file switches, warm definition lookup, and idle footprint. Record host, build, and catalog. |
| 1. Extract the window and review flow | Make `main` launch the app. Move layout, sidebar, worktree, diff, and navigation to named modules. Keep one window entity, with field groups and action methods owned by their feature. | Verify opening, refresh badge, selection stability, flat/tree sidebar resizing and change metadata, diff prefetch, and definition-to-diff/Back. Exercise superseded selection and refresh with deterministic completions where coverage is missing. |
| 2. Split comments | Move GPUI controls out of draft actions. Move app-data paths, storage, and Markdown to their owners. | Load an existing draft, create a range note, refresh through an edit or rename, save, reopen, and copy Markdown. Run existing anchoring and storage tests. |
| 3. Split Git and host | Keep the `Repository` API and separate command/parsing, source, and WSL responsibilities. Move the bridge script with the Rust transport. | Run real Git fixture tests for staged, unstaged, untracked, removed, renamed, and conflicted files. Check HEAD, index, and worktree contents and test transport limits and shutdown on WSL. |
| 4. Split languages | Move manifest shapes first, then archive validation and storage, syntax runtime, project selection, and LSP protocol. Keep existing manifest schema and pack artifact names. | Check portable and managed catalogs, invalid archives, fallback to plain text, C#/TypeScript/Angular fixtures, and revocation before a queued spawn. Exercise warm reuse, live source coordinates, outside-worktree targets, and stale results after refresh or pack change. |
| 5. Qualify the integrated build | Run format checks and the Rust suite. Cross-build the Windows release and run it on Windows against native and WSL worktrees. Compare to step 0 on the same fixtures, including clipboard, first Wasm highlight, and the empty-pack start. | Run the actual portable executable with adjacent ZIPs from Explorer, including from the WSL share. Inspect the native screenshots and interaction checks in the implementation plan. Confirm the cache still bounds memory and that Git, bridge, and LSP processes close cleanly. |

Use unit tests beside parsers, state transitions, and anchor rules. Keep heavier fixtures and native UI checks at the feature boundary. A change crossing the dependency diagram should explain the ownership change here. Revisit crate extraction after the module split if a second consumer, dependency constraint, or measured compile bottleneck gives it a concrete purpose.

## Refactor verification

The baseline had 25 passing Rust tests. The refactor has 26, including the relocated regression check for a definition pointing at an edited cached diff. The five opt-in tests passed in separate runs covering the Wasm syntax packs, Angular template classification, and C#, TypeScript, and Angular navigation with installed servers. Roslyn required execution outside the sandbox.

The x64 Windows release opened from a WSL share with the three adjacent language packs. It drew highlighted diffs for both native and WSL fixtures. The WSL fixture capture matched the previous preview pixel for pixel. This smoke check covered launch and rendering. The full interaction, DPI, and performance qualification remains in the implementation plan.
