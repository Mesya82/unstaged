# Working on Unstaged

Read [the architecture guide](docs/architecture.md) before changing code. Use the [functional specification](docs/functional-spec.md) for user-facing behavior and the [implementation plan](docs/implementation-plan.md) for performance, UI, and release checks.

Default to the newest available Sol model for delegated repository work, overriding the model defaults in the native-orchestration skill.

## Code ownership

- Keep `main.rs` limited to startup arguments and `app::run`. Put window composition in `app.rs` and UI actions and state under `app/`.
- Put Git, filesystem source reads, and native or WSL execution in `repository/`. Views and language code use `Repository` for worktree access.
- Put language declarations, ZIP storage, Wasm validation, syntax, and LSP under `languages/`. Keep framework detection out of the protocol client. Keep GPUI diff types in `app/`. The parser registry integration belongs in `languages/syntax.rs`.
- Put anchor matching, persisted draft data, and Markdown export in `review_notes`. Put selection capture, reconciliation against repository text, and comment interactions in `app/comments`.
- Use `app_data::data_directory` for per-user storage. Keep capability-owned files under the corresponding feature directory.
- Follow the dependency direction in the guide. Keep implementation modules private and expose the smallest caller-facing API. Add a module when it has a distinct responsibility and update the guide if ownership changes.

## Behavior to preserve

- Review staged, unstaged, and untracked changes against HEAD. Keep Git reads bounded and preserve the index and worktree contents.
- Keep native and WSL paths in their own namespaces, and run Git and language servers on the worktree's host.
- Keep Git, filesystem, grammar compilation, and server operations off the GPUI thread. Retain the owning task and invalidate results when its worktree, selection, file revision, or language catalog is superseded.
- Keep language packs optional. Preserve manifest and draft compatibility, the portable ZIP folder, and the revocable approval at language-server spawn.

## Verification

Run `cargo fmt --all -- --check` and `cargo test --locked` for Rust changes. Use the existing synthetic Git fixture and language fixtures for affected integration paths. The [architecture guide](docs/architecture.md#verification) explains the test boundaries. For a Windows preview, build using the [Windows build instructions](docs/implementation-plan.md#build-windows-prototypes-from-wsl) and provide the Windows Explorer UNC path to the executable. Report the build and host runtime checks separately.
