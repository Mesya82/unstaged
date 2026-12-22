# Unstaged MVP implementation plan

Status: Draft. Windows is the first distribution and product test platform. The desktop stack must have a credible route to macOS and Linux.

The first end-to-end milestone is opening an existing WSL worktree, reading a changed file, jumping to a definition, adding a range comment, and copying the review as Markdown. Run the same journey on native Windows.

Use the [architecture guide](architecture.md) for module ownership, state and dependency rules, and feature verification. The [application architecture ADR](adr-002-application-architecture.md) records the refactor decision and migration checks.

## 0. De-risk the stack, WSL and project loading

Start with one GPUI Kit diff view, an in-diff comment, a virtualized file list, and a simulated definition jump. Prove the required hooks exist in the exact pinned release, and check selection bounds and click offsets on tabs, emoji and long lines. Reuse the stock widget for selection, inline/split layout, context collapse, and hunk navigation. Time-box the proof to two days. Run the same slice with Tauri/Monaco and the same Rust inputs if the first candidate misses its gates.

| Check | Evidence required to proceed |
| --- | --- |
| Cross-platform fit | Check the actual shell, editor dependencies, text/rendering backends, and distribution paths for Windows, Linux and macOS. Run a minimal compile or launch check on macOS and Linux if runners are available. Record engine-specific issues and licenses. Evaluate product builds and benchmarks on Windows first. |
| Windows UI | On an integrated-GPU laptop, run the resource checks and confirm selection, change navigation, annotation, and DPI behavior. Qualify GPUI if it meets the workflow, resource and platform goals with the stock widget and a small adapter. A missing released API for source coordinates or a need to maintain a private widget fork is a reason to run the Tauri fallback. If both need changes to meet the budget, profile editor and transport costs before committing. |
| WSL | Open a worktree under `/home` in a named WSL 2 distro, run Git and a real server with stdio, read selected source, observe an external change, and close without leaving a Linux child behind. Record warm and cold distro latencies. Prototype direct execution first and justify a helper only with observed gaps. |
| C#, TS and Angular | On both hosts, resolve real cross-project C# symbols, a TypeScript alias import, and symbols in both kinds of Angular template. Use the same versioned fixture on each host. Document required server, SDK, Node and dependency versions, whether explicit root selection or extra LSP calls are required, and startup cost. Validate an ordinary locally registered server with a small test profile. |

Freeze the chosen frontend in the ADR after these checks. Keep the Git and WSL probe narrow enough to retain for the first implementation.

### Build Windows prototypes from WSL

Use the WSL Rust toolchain, LLVM and Cargo xwin to target `x86_64-pc-windows-msvc`. Windows remains the host for executing the resulting app and for UI verification. [Cargo xwin usage](https://github.com/rust-cross/cargo-xwin#usage)

GPUI Kit 0.13.0 uses `gpui-pre-d3d11` 0.3.16, which needs matching Direct3D shader bytecode to render a cross-built binary. On the development machine, the 16 shader files generated with Windows' Direct3D compiler are cached by that crate version. Regenerate them from the matching HLSL whenever the renderer changes. [GPUI shader build logic](https://docs.rs/crate/gpui-pre-d3d11/0.3.16/source/build.rs) · [Microsoft D3DCompile](https://learn.microsoft.com/en-us/windows/win32/api/d3dcompiler/nf-d3dcompiler-d3dcompile)

Tree-sitter uses Wasmtime's static C API. Cargo xwin sets its own target C flags, so pass the static-link definitions through `CL_FLAGS` when cross-building. On Windows, `.cargo/config.toml` supplies them for a native Cargo build. Verify the release by opening a diff that uses a Wasm grammar. [Wasmtime C API linking](https://docs.wasmtime.dev/c-api/index.html#linking-against-the-c-api)

```bash
. "$HOME/.cargo/env"
GPUI_SHADERS_DIR=/path/to/gpui-pre-d3d11-0.3.16/shaders \
  CL_FLAGS="-DWASM_API_EXTERN= -DWASI_API_EXTERN=" \
  XWIN_ARCH=x86_64 cargo xwin build --release --target x86_64-pc-windows-msvc
```

Before launching a Windows preview from a WSL share, copy `unstaged.exe` into a fresh preview directory for that build. This keeps Cargo rebuilds from replacing the file Windows is running.

## 1. Deliver the Git review shell

The preview accepts a folder through **Recent folders**, **Open folder**, or as its first command-line argument. A repository supplied at launch starts scanning while the window initializes. On Windows, opening a `\\wsl.localhost\<distro>\…` or `\\wsl$\<distro>\…` folder starts a reusable helper in that distro for Git commands, file reads, and revision checks. Use **Refresh** to rescan the change list. When the displayed file changes, the preview keeps the current diff and shows **Changes available**.

The preview retains up to six recent prepared diffs with an estimated 24 MiB cache budget and prepares the next changed file in the background. Selecting another file supersedes the pending selection. The sidebar renders visible rows as you scroll.

- Implement one host boundary with native Windows and WSL adapters. Resolve repository root, actual Git directory, common Git directory, worktree identity, branch and HEAD. Add recent worktrees, an explicit environment indicator and actionable setup errors.
- Read the repo change list from NUL-delimited Git output. Use the HEAD-to-worktree tracked diff and non-ignored untracked entries. Combine conflict and other metadata while excluding canceled staged edits and stat-only changes. Test those cases with index writes disabled. Handle unborn HEAD explicitly.
- Load only the selected file into the app. Read baseline blobs by object ID once resolved and live files through their host adapter. Bound reads before materializing editor buffers, cancel superseded reads, and keep only a small bounded set of loaded documents. Show binary, oversized, submodule and symlink results as metadata where appropriate. Set a Git comparison budget and test the command's behavior on large blobs. Preserve names with spaces and Unicode and show escaped names where a path cannot be opened losslessly.
- Build Changes, split and inline views, hunk/file shortcuts, and diff search. Attach host-side change detection and coalesce bursts. Keep the existing review visible until the user refreshes, and use generation tags plus file-version checks to reject stale content. Watch linked worktree metadata as well as file edits. Handle concurrent deletes and rewrites without publishing a mixed file pair as current.

Exit with the same clean, dirty, linked worktree and external edit scenarios passing on Windows NTFS and WSL ext4.

### Git Console

Instrument the current open and refresh actions before adding branch writes. Record command attempts in the repository execution layer and associate them with the action that started them. Normalize native and WSL results at that boundary, including the actual exit status, whether it was expected, and failures before Git started. Each WSL retry gets its own attempt record. The app owns the panel and failure links. [Git Console behavior](functional-spec.md#git-console)

Keep the existing raw Git responses for parsers and diff rendering. Capture a bounded diagnostic excerpt and avoid copying bulk stdout into the console. The current native and WSL read paths cap stderr at 4 KiB, so propagate a truncation marker and give the write runner its own diagnostic budget before wiring it to commit. Redact known credential-bearing fields, such as URL user info and authorization headers, before storing or copying a transcript. Start with up to 200 entries and 4 MiB per window, with up to 64 KiB per diagnostic stream for writes. Keep the beginning and end if output exceeds the cap. Keep the attempt being recorded and prefer evicting older successful background entries. Logging issues must leave the underlying Git result available, and collecting diagnostics must keep file switches responsive with the panel closed.

Verify native and WSL open and refresh, a normal diff exit status that Git uses to signal differences, and a failed Git launch. Once commits are available, use a real rejecting hook that writes to both streams. Check that **View in Git Console** selects that attempt and its output identifies the cause. Exercise verbose output, credential redaction in display and copy, and repeated diff prefetch against the memory cap.

## 2. Deliver inline review and agent handoff

The preview supports file comments from the diff toolbar and line or range comments from **+** beside the code. Saved comments appear inline and in **Review**. Refresh checks anchors on the selected side and preserves each original excerpt. An outdated note can be reattached by choosing a new file or range. **Preview Markdown** shows the text before copying.

- Store one active Changes review per worktree, with separate identities for historical comparisons. Keep a versioned per-worktree record in app data. Use a single writer and atomic replacement for saved comments. A record carries the comparison, path, side, range, text fingerprint, bounded excerpt and surrounding context, plus the note itself.
- Implement file, line, and range comments, including selected text on the old side. Provide inline markers, a review list, edit/delete, jump, and manual reattach. Keep original references after moving or invalidating an anchor. Test shifted, edited, deleted, duplicated, and renamed selections.
- Preview and copy Markdown with worktree context, baseline hash, repo-relative path, side and line/range, text and optional excerpt. Quote unusual paths and preserve indentation and Markdown safely. Surface stale references in the export. Verify that copied text is readable in a generic agent prompt.

Exit when a reviewer can preserve a note across a restart, see it relocate or go outdated after a refresh, and copy it without writing to the worktree.

## 3. Deliver Go to Definition

The TypeScript preview supports Ctrl-click on a `.ts` or `.tsx` symbol on the working-tree side. A definition in a changed file opens at its line in the diff and can reuse a validated cached diff. A definition in an unchanged file opens in a read-only source view. **Back** returns to the previous diff position. The first Ctrl-click asks for approval for this worktree and pack set, then continues the jump. After approval, opening a matching diff can warm its language server in the background. Unstaged keeps one open document synchronized and closes the session after two minutes of inactivity. Run Node.js and `typescript-language-server` on the same host as the repo. For Windows repos, install `typescript` and `typescript-language-server` globally with npm or under `%LOCALAPPDATA%\Unstaged\tools\node`. For WSL repos, install them in the selected distro and ensure `typescript-language-server` is available on `PATH` or in `~/.local/bin`.

Put prebuilt Wasm ZIPs in `language-packs` beside the executable and use **Languages → Reload packs** after changing the folder. Without that folder, use **Languages → Install local ZIPs…** to import one or more ZIPs into app data. The same ZIP works across desktop hosts. The TypeScript pack includes TypeScript, TSX, JavaScript, CSS, and HTML highlighting. Angular depends on TypeScript. C# and Rust are independent. The app loads highlighting when the file is opened and can show it before the language server starts. Removing a pack falls back to the core diff view. [Pack setup](../packs/README.md)

The **Languages** panel discovers official packs from the newest compatible published GitHub catalog. It resolves dependencies, verifies downloads, and reads the saved ZIPs through the existing pack loader. [Official language pack downloads](language-pack-download-plan.md)

Use the TypeScript, C#, Rust, and Angular fixtures to confirm bounded validation for portable and imported ZIPs. Verify that Unstaged reads portable ZIPs in place and that enabling navigation starts only the separately installed server selected for the worktree.

- Implement stdio framing, initialization and capability negotiation, workspace/configuration responses, document sync, position conversion, cancellation, and process cleanup. Use a fake server to verify ordering, Unicode encoding, delayed responses, cancellation, and both definition response shapes.
- Wire Ctrl-click and its keyboard equivalent to live document positions. Show readiness and no-result states. Open a validated target in a read-only view with Back navigation. Reload or invalidate the source session after relevant external changes.
- Verify the three first-party packs and a manifest-only user profile. Ship a tested setup matrix for each host. Handle missing tools and unsupported workspaces with a useful Git-only review mode. Record cold and warm definition latency, server CPU/memory, and shutdown behavior. Keep at most two server sessions per review window and release them when idle. [Language fixture setup](../tests/language-packs/README.md)

Exit after the three language fixtures and generic test profile pass with correct paths and coordinates on both Windows and WSL.

## 4. Deliver History and qualify Windows distribution

- Show a paged commit list and compact parent graph for a pinned local ref, commit metadata, selected parent comparison, and file history. Use the same diff and note views for historical content. Cover merge commits, root commits, and rename-aware file history with Git fixtures.
- Publish the standalone Windows x64 executable on GitHub Releases. On a clean Windows 11 x64 system, launch the downloaded file as a standard user from a local folder and from a WSL share. Verify that replacing the executable preserves saved drafts. Test offline startup with prerequisites, missing Git, absent WSL, a stopped distro, and incomplete language setup. Document Windows and WSL prerequisites and supported server versions.
- Sign and timestamp the Windows release executable with the authorized publisher credential. Record the source tag and SHA-256 of the signed artifact. [Microsoft SignTool guidance](https://learn.microsoft.com/en-us/windows/win32/seccrypto/using-signtool-to-sign-a-file)
- With IT, qualify launch, loading pre-positioned ZIPs and first highlighting, pack import or download, and explicit language-server startup on a managed test device under its normal endpoint policy. If an alert recurs, record the operation in progress, artifact SHA-256, pack selection, and event details for IT.
- Walk the full acceptance flow with real repositories from the intended audience. Polish text selection, focus, resizing, hunk navigation, long lines, spacing and light/dark themes. Record known limits and benchmark results before declaring the MVP ready.

TrendAI Behavior Monitoring labeled two development builds as **Crypto-ransomware behavior**. Each report listed three temporary ZIP paths in the per-user language-pack directory. IT confirmed the detection category was rapid changes to many files. The exact operations that triggered termination remain unknown. [Pack importer](../src/languages/packs/storage.rs) · [TrendAI Behavior Monitoring](https://success.trendmicro.com/en-US/solution/ka-0010027)

## Git client roadmap

Build on the preview's diff and review workflow in this order. The [Git Console](#git-console) supplies command diagnostics from the first branch write onward.

1. **History and branches.** Browse and compare commits. Add local branch listing, switch, create, and delete. [History specification](functional-spec.md#git-scope) · [Local branch behavior](git-workflows.md#1-local-branches)
2. **Stage, commit, and push.** Add a commit view with staged and unstaged comparisons, then show the destination before a push. [Commit and push behavior](git-workflows.md#2-stage-commit-and-push)
3. **Pull and stashes.** Start with fast-forward-only pull and stash list, preview, save, apply, and drop. Show conflicted files and open the worktree in a terminal or editor for resolution. [Pull](git-workflows.md#3-fetch-and-pull) · [Stashes](git-workflows.md#4-stashes) · [Conflict options](git-workflows.md#conflicts)

The diff remains a review surface throughout these workflows. Keep working-tree definition lookup tied to live file revisions and keep review browsing read-only. Repository changes come from explicit Git actions.

## Performance and correctness gates

Starting targets to validate in the prototype. Use a Windows 11 x64 laptop with an integrated GPU, at least four physical cores, 16 GB of RAM and SSD storage. Use a normal fixture with about 10,000 tracked files, 10,000 commits, and 100 changed files. Time the first selected text diff at about 2,000 lines. Repeat on NTFS and warm WSL ext4 with the same source. Keep a separate stress fixture for many changes and very large files.

| Metric | Proposed target |
| --- | --- |
| Launch to interactive window | p95 ≤ 1.5 s on a fresh process with prerequisites installed |
| Open repo to first usable diff | p95 ≤ 1 s on NTFS and ≤ 1.5 s in a warm distro |
| Switch among normal files | p95 ≤ 150 ms for an uncached file |
| Scroll and keyboard response | p95 frame time ≤ 20 ms while scrolling, key-to-update p95 ≤ 100 ms |
| App idle with a loaded diff, servers off | ≤ 150 MiB private bytes as a target, 200 MiB provisional ceiling, ≤ 0.5% average total machine CPU over 60 s |
| Notify about an external change | p95 ≤ 1.5 s foreground; the displayed diff and scroll position stay stable |
| Warm definition lookup | p95 ≤ 500 ms on reference projects, after language server readiness |
| Lifecycle | No remaining app-owned Git, bridge, or language server processes after repo close or app exit. A repeated file-switch/refresh cycle stays within the bounded cache after settling. |

The optimized preview measured a median of 2.4 s to the first painted diff on NTFS and 2.0 s on warm WSL with the executable on NTFS. The synthetic fixture had 10,000 tracked files and 100 changes. With an already-running TypeScript server and a cached destination diff, the median backend jump was 5 ms on NTFS and 20 ms on WSL. These startup medians use three runs per host and the cached jump medians use 15 runs per host.

Use 30 samples per primary latency scenario in a release build, report p50/p95, and capture idle CPU, peak and idle private bytes and working set across the app and its helpers. Report language servers and WSL VM cost separately and also show the whole footprint for an active review. Report cold WSL start and language-server startup separately with visible loading states. Measure on idle runners and record the hardware, versions, fixture sizes, and cold/warm conditions.

Start with a per-side text limit of 2 MiB or 50,000 lines and a bounded comparison time. Validate that pathological inputs produce a named summary without hanging or silently truncating line mappings. Include CRLF, emoji and percent-encoded paths, whitespace-only edits, symlinks/reparse points, Git filters, partial clones, and server crashes. Check standard operations with known fixtures against Git itself and verify the app preserves HEAD, the index, and worktree contents.

## Automated UI verification

For concurrent Windows reviews, use **New window** to open an NTFS and a WSL worktree side by side. Close either window and refresh the other, then check that both worktrees are listed in **Recent folders**.

Build the first UI check into the prototype. Use a real worktree from the [fixture generator](../tests/create_review_fixture.py) on both NTFS and the WSL 2 Linux filesystem. It creates a new directory and verifies that the review includes a staged-plus-unstaged edit and an untracked file, skips canceled staged edits, stat-only changes and ignored files, and preserves HEAD and the index. Run `python3 tests/create_review_fixture.py /path/to/new-fixture` (or `py -3` on Windows). Add deterministic fake LSP responses for the UI tests and keep real C#, Rust, TypeScript, and Angular servers in the host integration suite.

| Layer | Automated check |
| --- | --- |
| Production view tests | Use GPUI Kit's dev-only `test-support` on the chosen pin. Select files by stable element IDs. Send real keyboard, mouse, and scroll events to the view. Assert selected path, diff focus, hunk position, source byte offset, comment range, Back restoration and Markdown output. Test resize and scaling and assert essential controls stay in bounds and clickable. [GPUI Kit testing](https://gpui-kit.com/docs/test/) |
| Screenshot regression checks | Render the production view with fixed fixture, window, font, theme and scale. Compare with reviewed baseline PNGs using a small tolerance derived from repeated captures of the same build. Start with a wide split diff in light and dark, a narrow inline diff, and one selected range with the comment composer. Add the refresh and outdated-comment states when implemented. Record baseline, actual and highlighted diff on failure. Review baseline updates along with the UI change. |
| Native Windows smoke | On an interactive Windows 11 runner, launch the release build and drive one review with actual keyboard and pointer input. Open the NTFS and WSL fixtures, verify branch and path labels, Ctrl-click, Back, range comment, real clipboard content, and refresh after an external edit. Capture the actual app window at 100% and 150% display scaling and confirm text, scroll and selection render correctly. GPUI test windows and offscreen captures cover different behavior from native window input and drawing. [Windows input API](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-sendinput) · [Window capture API](https://learn.microsoft.com/en-us/windows/win32/api/windows.graphics.capture.interop/nf-windows-graphics-capture-interop-igraphicscaptureiteminterop-createforwindow) |
| Visual critique | Give before and after screenshots to a screenshot-capable reviewer with the design brief. Ask for the affected region and a concrete fix for each issue in hierarchy, spacing, text legibility, focus, hunk alignment, or discoverability. Use its findings to improve the preview. Require an initial human review of baseline screens since tests and image comparison measure regressions against the chosen design. |

Wait for named application states or stable frames before capturing, with bounded timeouts. Keep screenshot inputs local and synthetic. Run deterministic tests on every UI change and Windows smoke and captures on the Windows runner before a preview release. A first pass uses GPUI Kit's harness and a single native smoke script. If the Tauri fallback is selected, keep fixture and assertions and use its WebDriver harness for the webview. [Tauri WebDriver](https://tauri.app/develop/tests/webdriver/)

## Dependencies and risks

The stack and WSL probes precede a permanent UI choice. The three language checks can run on a minimal harness before the app shell is complete. Changes, comments and navigation share the same path and version model. History reuses that model with immutable commit IDs.

The schedule depends most on Angular project routing, WSL process cleanup and notifications, and how much diff behavior the chosen editor supplies. A first estimate for one engineer is **one week of spikes and five to eight more weeks for a tested Windows preview**, conditional on those gates. Confirm the range after recording the proof-of-concept results. Linux and macOS release work is outside this estimate.

Review obligations and technical decisions are tracked in the separate documents. [Functional specification](functional-spec.md) · [ADR 001](adr-001-desktop-git-wsl-lsp.md)
