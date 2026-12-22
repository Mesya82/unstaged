# Unstaged architecture

Unstaged is a desktop Git client with code navigation in diffs. Reviewing changes is read-only. The branch picker, staging controls and Stashes tab start explicit Git writes. One Rust package builds one GPUI desktop executable. The portable Windows distribution supports native worktrees and Linux worktrees inside WSL. Syntax packs are optional ZIPs, and language servers run in the selected worktree's environment. [Functional specification](functional-spec.md) · [Desktop stack decision](adr-001-desktop-git-wsl-lsp.md) · [Architecture decision](adr-002-application-architecture.md)

## Source map

The parent file names the capability and exposes its caller-facing operations. Child files own its implementation. The app assembles the capabilities with direct calls and GPUI tasks.

| Path | Owns |
| --- | --- |
| [`main.rs`](../src/main.rs), [`app.rs`](../src/app.rs) | Binary entry point, argument handling, GPUI initialization, one `Review` entity per window |
| [`app/worktree.rs`](../src/app/worktree.rs) | Open and refresh tasks, published repository and change list, change notification |
| [`app/branches.rs`](../src/app/branches.rs), [`repository/branches.rs`](../src/repository/branches.rs) | Branch picker and confirmation, Git ref and worktree lookup, guarded branch writes |
| [`app/commit.rs`](../src/app/commit.rs), [`repository/commit.rs`](../src/repository/commit.rs) | Staging list and commit footer, staged and unstaged comparisons, guarded index writes, commit message and result |
| [`app/commit/conflicts.rs`](../src/app/commit/conflicts.rs) | Read-only conflict preview, alignment of working-tree markers with index stages, highlighting and navigation |
| [`app/remote_sync.rs`](../src/app/remote_sync.rs), [`app/remote_sync/`](../src/app/remote_sync), [`repository/remotes.rs`](../src/repository/remotes.rs) | Fetch and Pull actions and views, upstream status, guarded fast-forward, and the scoped commit comparison |
| [`app/push.rs`](../src/app/push.rs), [`repository/push.rs`](../src/repository/push.rs) | Push preview, local commit and diff reads, destination validation, and guarded non-force push |
| [`app/history.rs`](../src/app/history.rs), [`repository/history.rs`](../src/repository/history.rs) | History tab, local branch and tag selection, pinned commit pages, messages and parent selection |
| [`app/stashes.rs`](../src/app/stashes.rs), [`app/stashes/view.rs`](../src/app/stashes/view.rs), [`repository/stash.rs`](../src/repository/stash.rs), [`repository/stash_write.rs`](../src/repository/stash_write.rs) | Stash list, preview and dialogs, object selection, guarded save, apply and drop |
| [`app/comparison.rs`](../src/app/comparison.rs) | Changed files and highlighted commit diffs shared by History, Stashes and Push |
| [`app/recent_folders.rs`](../src/app/recent_folders.rs), [`app/recent_folders/store.rs`](../src/app/recent_folders/store.rs) | Start screen, recent folders menu and persisted worktree shortcuts |
| [`app/diff.rs`](../src/app/diff.rs) | Selection, diff preparation, split/unified mode, prefetch and cache, GPUI diff snapshots |
| [`app/git_console.rs`](../src/app/git_console.rs) | Console visibility, command grouping and selection, clipboard, and failure links |
| [`app/navigation.rs`](../src/app/navigation.rs) | Approval scope, bounded server reuse, Ctrl-click, destination and Back |
| [`app/view.rs`](../src/app/view.rs), [`app/changes_view.rs`](../src/app/changes_view.rs) | Window layout, toolbar, banners, resizable sidebar, virtualized flat and tree rows |
| [`app/language_settings.rs`](../src/app/language_settings.rs) | Languages dialog, pack actions, catalog activation and displayed diff rehighlighting |
| [`app/comments.rs`](../src/app/comments.rs), [`app/comments/`](../src/app/comments) | Draft actions and state, source resolution for anchors, editor and review-panel views |
| [`repository.rs`](../src/repository.rs), [`repository/`](../src/repository) | `Repository`, `Change`, `FileRevision`, Git invocations and parsing, file reads, host routing and WSL transport |
| [`repository/console.rs`](../src/repository/console.rs) | Action identities, bounded per-window command history, diagnostic redaction, and transcript formatting |
| [`languages.rs`](../src/languages.rs), [`languages/`](../src/languages) | Catalog API, syntax selection, project detection, profiles and archives, Wasm and LSP runtimes |
| [`review_notes.rs`](../src/review_notes.rs), [`review_notes/`](../src/review_notes) | `Draft`, `Note`, `Anchor`, source matching, versioned storage, Markdown serialization |
| [`app_data.rs`](../src/app_data.rs) | Platform-specific app-data root for both reviews and managed language packs |

## Dependency direction

```mermaid
flowchart TD
    Main[main] --> App[app]
    App --> Repo[repository]
    App --> Languages[languages]
    App --> Notes[review_notes]
    App --> Data[app_data]
    Languages --> Repo
    Languages --> Data[app_data]
    Notes --> Data
```

`app` owns GPUI window and diff types. `languages/syntax.rs` owns the GPUI Kit registry and parser-factory integration. The repository, language protocol, pack storage, and notes logic are callable without a window. The view uses `Change` and `FileRevision` directly. Keep types private unless a caller needs them through the parent module. Use a standard `name.rs` file with a `name/` directory when it gains children.

## Review window and background work

`Review` composes `Worktree`, `DiffPane`, `Navigation`, `ChangesSidebar`, `LanguageSettings`, and `ReviewNotes`. Inputs dispatch methods on `Review`. Keep the state and transitions in their feature file and publish results on the GPUI thread. Git, file I/O, grammar compilation, and server waits run on background workers.

| State | Identity and invalidation |
| --- | --- |
| Worktree | A `Repository` holds the host, worktree root, and resolved baseline. Each successful scan publishes a new immutable `Arc<[Change]>` with that repository. Its order gives the sidebar and diff their indexes. The scan task owns the right to publish its result. |
| Selected file | A `FileDiff` holds an index, prepared `DiffSnapshot`, and GPUI diff entity. The snapshot carries a file revision and estimated cost. A refresh cancels file work and clears the cache. A new catalog generation cancels affected file work and rehighlights the current diff. |
| Definition | A lookup captures the origin diff, live file revision, published change list, catalog, and approval. Selection, refresh, or revocation drops the continuation. Publication also verifies the origin snapshot and approval identity. |
| Comments | Draft loading and edits use a review generation scoped to the current worktree and scan. Captured ranges are checked against the source revision. Store revisions guard saves from concurrent writers. |

Opening a CLI path can start a scan while GPUI initializes. Refresh reuses the worktree, restores the selected path when possible, and reconciles comments. The displayed-file watcher polls its revision every two seconds while the view is eligible. A change sets **Changes available** and keeps the visible diff until the user refreshes. The watcher ties its result to the diff entity it inspected.

The start screen reads `recent-folders/folders.json` in local app data on a background worker. It keeps up to 20 resolved worktree locations using the Git root and optional WSL distro. A successful open records its location in the same worker that scanned the worktree. The store merges updates under a file lock and replaces the list atomically. The start screen and the menu beside Open folder use the same list and open flow. An active review reloads the list when its window regains focus. The scan keeps the previous review until the new worktree opens successfully, then resets the window to Changes.

`app/sidebar_width.rs` stores the shared Changes, History and Stashes divider width under `sidebar-widths/` in local app data, keyed by the same worktree label as review drafts. The open worker loads the preference. Only a completed divider drag saves it, so layout limits never overwrite it.

On selection, `app/diff.rs` reuses a prepared diff or loads a bounded patch on a worker. It verifies the file revision around the read, checking the old name too for a rename. It parses the patch into GPUI Kit `DiffFile`s and asks the languages facade for the syntax name. `app/diff/hunks.rs` indexes the edit runs in the validated patch so the arrows can stop at file boundaries. The pending file selection carries the first or last hunk to reveal after opening. Publication checks the change-list identity and catalog generation. The cache keeps up to six prepared files within an estimated 24 MiB. Adjacent prefetch uses the same path and yields to explicit file selection.

The Stashes tab pins a preview to the stash object and its first parent. Files captured in a third parent use a separate comparison against the empty tree. The preview and apply action use the saved object ID. Drop rechecks the full list and reflog position under the common Git write lock. Save and Apply return to Changes and rescan the actual worktree even if Git reports a failure.

## Repository and execution host

`Repository::open` and `refresh` return the resolved repository and typed changes. `repository/git.rs` owns subprocess limits, read-only Git flags, and NUL-delimited parsing. The scan combines porcelain v2 status with raw and numstat output against the resolved HEAD. It includes staged, unstaged, conflicted, and untracked paths. Keep one `Change` per review destination, a distinct old path for a detected rename, and optional line totals for binary and special entries.

`repository/source.rs` owns bounded source reads and revisions. Working paths must stay inside the worktree after symlink resolution. Baseline reads resolve objects from the saved commit or empty-tree baseline. Use `source_revision` for the file served to LSP and `file_revision` for the displayed path. The current caps are 2 MiB for source and 5 MiB for Git output. Preserve Git path arguments literally and keep the existing subprocess flags when adding repository operations.

`repository/host.rs` recognizes `\\wsl.localhost\<distro>\…` and `\\wsl$\<distro>\…` as picker aliases for Linux roots. The worktree identity includes the distro. Keep path containment, case, and file URI rules in the worktree's namespace. Local processes use the native current directory. For WSL, Git and source reads use `repository/wsl.rs` and the embedded `wsl.sh`, while language servers use a stdio process launched through `wsl.exe` in the same distro.

The WSL bridge keeps one shared connection per repository. The embedded helper writes a versioned startup marker before reading requests. The transport checks for that marker within a bounded amount of launcher output and redacts startup diagnostics on failure. Requests contain NUL-delimited directory, operation, argument count, and arguments. Responses carry exit status and bounded stdout/stderr lengths, followed by those bytes. Both sides must agree on framing. The transport handles deadlines and process cleanup, and the helper cleans its scratch directory when its input closes. Keep this boundary private to `repository`.

The window creates a Git action for open, refresh, explicit diff loads, and diff prefetch. Native Git and the WSL transport record each attempt under that action, including a separate entry if the WSL helper retries. The bridge response also reports whether stderr was capped. The console retains summaries and redacted stderr while parsers consume raw stdout. The panel reads the session history only while open.

Git writes run on the repository host under a per-user lock keyed by the common Git directory and distro. Git checks the current index and worktree during a switch. The Changes sidebar groups Staged and Unstaged files. Review file opens the selected path’s net diff against HEAD for notes and navigation. Bulk staging uses literal path lists over stdin and refreshes the index after success or failure. Each index write checks the branch tip and staged snapshot, then uses Git to stage paths, restore index entries from the baseline, or commit the index. The commit message travels over stdin. Git Console retains bounded, redacted excerpts of commit stdout and stderr. WSL writes wait for Git to finish, including when output reaches its cap. If the WSL bridge loses a write reply, it waits for the helper to exit and treats the result as uncertain. The app rescans after success or failure and reconciles the per-worktree review draft against Changes.

The commit index counts unmerged paths from porcelain status. The index and branch picker read merge and rebase markers from the worktree’s own Git directory through the same host checks as Pull. Commit and branch switching recheck the state under the Git write lock. The Changes banner opens a terminal through `repository/host.rs` on a worker. Windows uses PowerShell for native paths and `wsl.exe` with the selected distro and Linux directory for WSL paths. Refresh rescans the index and operation markers after external resolution.

Fetch writes remote-tracking refs under the same lock. It retrieves objects before installing the tracking refs in one transaction that checks the previous values and updates each named ref directly. A WSL fetch uses its own bridge connection so file reads can continue during the network operation. The displayed fetch time follows the upstream ref and tip covered by the fetch result. Pull verifies the previewed branch and upstream, fetches the configured source, and compares pinned commit IDs. It reserves the index and branch, then prepares the changed files in a private worktree with an alternate index and symbolic HEAD. Before installing, Pull rechecks the live worktree, verifies displaced files against their snapshots, and publishes prepared files with exclusive creation. The ref transaction advances the branch after installation and a final upstream check. Rollback restores displaced files where possible and retains blocked restorations in the checkout journal. The app rescans after an attempted update or a dirty-worktree refusal. The divergence dialog pages each side against the same commit IDs. The window owns the status, operation, and history tasks. [Fetch and Pull UI plan](fetch-pull-ui-plan.md)

History pins the selected ref to a commit ID and keeps one page of 100 commits. Selecting a commit loads its message and compares it with its first parent, or the empty tree for a root. Changing parents replaces the file list and diff. Returning to Changes drops the History tasks and preserves the working review. Refresh history resolves the selected ref again.

File history pins the scanned HEAD and baseline path from Changes or the selected commit and destination path from History. It uses the same commit list and comparison pane. Git’s `--follow` can miss renames when `--skip` omits the rename commit, so the file log walks from the pinned tip through the requested page within the Git output cap. At a merge, the walk identifies each parent’s path independently. It excludes shared ancestry from the topic branch only when another parent will cover it. This keeps independent edits from both branches and visits shared ancestry once. The repository records each revision’s path and rename source for the diff. Back restores the previous History selection or returns to Changes.

Push preview reads the configured destination and cached tracking refs on the repository host. It pages commits and loads files and patches on selection. A confirmed push rechecks the source tip, the effective push URL, and the known destination under the write lock. Git receives a single branch refspec, with hooks and credential helpers inherited from the worktree host. Git Console keeps bounded, redacted output from the push.

## Language packs, syntax, and navigation

### Pack lifecycle

`languages/manifest.rs` owns versioned manifest types and declarative syntax and server options. `languages/packs.rs` reads ZIP metadata and declared assets, checks paths and sizes, and verifies dependencies and identity. `languages/wasm.rs` validates grammar bytes for import and the runtime loader. `languages/packs/storage.rs` owns discovery, installation, and removal. A portable `language-packs/` directory beside the executable takes precedence over managed app data. Unstaged reads those ZIPs in place. A managed import stages and validates ZIPs, then publishes them with the existing lock and dependency order. A successful dependency can remain installed if a later archive fails to commit. [Pack format and build instructions](../packs/README.md)

The app compares a replacement catalog to the previous one by ordered pack digests through `Catalog::advance_generation`. The Languages dialog sees installed names, IDs, problems, and mode. Archive handles and manifest contents belong to the language subsystem. `languages/packs/official.rs` validates the GitHub catalog and plans and stages selected packs. It uses the same pack validator and storage commit as local imports. The Languages dialog owns the background tasks and applies the refreshed catalog once after installation. [Official downloads](language-pack-download-plan.md)

### Syntax

`languages::language_for` matches path suffixes, extensions, and project markers. `languages/syntax.rs` owns the process-wide grammar cache and parser registry. It lazily loads the needed Wasm grammar and registered query injections, reuses resources by pack digest, and handles catalog invalidation. An unavailable grammar or unsupported file degrades to plain text. The app passes a syntax name to the diff widget. Grammar code runs in the restricted Tree-sitter Wasm environment. [Syntax runtime](../src/languages/syntax.rs) · [Byte validation](../src/languages/wasm.rs)

### Navigation

1. A Ctrl-click on the working side of a diff captures an `Origin` with path, line, byte offset, and displayed text. `app/navigation.rs` checks the current diff, asks for permission on first use, and scopes it to root, distro, and catalog generation. Refresh of the same scope preserves approval. A worktree or catalog change, manual disable, or window close revokes it.
2. `languages::find_project` chooses a matching profile and project root. Framework profiles get first chance to match. `languages/lsp.rs` detects Angular inline template positions using the TypeScript parser, while external templates match their own file rules. `languages/lsp/launch.rs` resolves the host command and arguments. Only the approved spawn callback creates the server process.
3. `languages/lsp/session.rs` initializes the server, synchronizes live working files, and exchanges bounded JSON-RPC messages over stdio. `locations.rs` owns path and URI translation and UTF-16 offsets. The app can reuse up to two sessions in the active approval scope, warms an eligible file after approval, and expires idle sessions after two minutes.
4. The worker verifies source freshness, then the app looks up the definition path in the current change list. A changed target reuses or opens its diff and records one Back destination. An allowed unchanged target opens the read-only source preview. An obsolete cached target requires refresh. A historical document needs a separate revision context before live LSP can support it.

Adding a language usually means adding a manifest, grammar, queries, and a fixture under `packs/` and `tests/`. Change server launch code for a real host requirement. Change project selection for a new routing rule. Keep client framing and document sync common across profiles.

## Comments and storage

`app/comments.rs` owns the active draft, editor and save actions, and review-panel state. `app/comments/anchors.rs` converts GPUI selections into file or range anchors and obtains baseline or worktree content through `Repository`. It groups reconciliation by source path and side. `app/comments/view.rs` renders the composer, inline annotations, review list, and Markdown preview.

`review_notes.rs` owns the schema types and anchor matching against source text. Preserve baseline, old path on renamed files, side, line range, fingerprint, and excerpt when editing this logic. Match the original range first and relocate only when the match is unambiguous. Outdated notes remain in the draft and can be reattached.

`review_notes/store.rs` stores versioned JSON in `reviews/` under the app-data directory, using a hash of the worktree key as the filename. A bounded read, a revision check under lock, and an atomic replacement protect existing drafts. `review_notes/markdown.rs` turns anchors and their current status into a review for clipboard copy. The app owns the clipboard operation.

`app_data.rs` resolves `%LOCALAPPDATA%/Unstaged` on Windows, `~/Library/Application Support/unstaged` on macOS, and `$XDG_DATA_HOME/unstaged` or `~/.local/share/unstaged` on Linux. Drafts and managed packs are stored there. Windows language-server discovery checks `%LOCALAPPDATA%/Unstaged/tools/node/node_modules` and the user's npm directory. Opening the portable executable and reading adjacent packs require no installer.

## Where to make common changes

| Change | Start here |
| --- | --- |
| Incorrect rename or line totals | `repository/git.rs` and `repository/tests.rs`. Sidebar rendering uses the typed change. |
| Refresh indicator or stale selection | `app/worktree.rs` and `app/diff.rs`. Check which worktree generation and file entity can publish. |
| Wrong definition pane or Back behavior | `app/navigation.rs`. For path and character mismatches, inspect `languages/lsp/locations.rs`. |
| Wrong comment location after refresh | `app/comments/anchors.rs` for inputs and `review_notes.rs` for matching. |
| History | Start with `repository/history.rs` and `app/history.rs`. History and Push share `CommitChanges` and the comparison pane. |

## Verification

Run `cargo fmt --all -- --check` and `cargo test --locked`. Unit tests sit with their owner. Repository fixtures exercise real Git and the WSL protocol with Bash, and app navigation tests cover stale targets and approval revocation. A synthetic repository is available through `python3 tests/create_review_fixture.py <new-directory>`.

Language integration tests are marked ignored because they use generated ZIPs and installed servers. Set `UNSTAGED_TEST_LANGUAGE_PACK_DIR` to the ZIP directory and `UNSTAGED_TS_FIXTURE`, `UNSTAGED_CSHARP_FIXTURE`, `UNSTAGED_RUST_FIXTURE`, or `UNSTAGED_ANGULAR_FIXTURE` to the applicable worktree, then run `cargo test --locked <test-name> -- --ignored`. Run the runtime syntax test separately from LSP fixtures because it changes the process-wide registry. [Language fixture setup](../tests/language-packs/README.md)

Cross-build the x64 Windows release using the [pinned toolchain and shader instructions](implementation-plan.md#build-windows-prototypes-from-wsl). For Windows qualification, launch the release in Explorer with adjacent ZIPs, open native and WSL worktrees, exercise first highlighting, definition and Back, comments and clipboard, and refresh after an external edit. Check normal and high-DPI screenshots. Compare startup, file switches, warm navigation, and idle footprint against the same fixture and build settings. [Performance gates](implementation-plan.md#performance-and-correctness-gates) · [UI checks](implementation-plan.md#automated-ui-verification)
