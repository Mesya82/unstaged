# Unstaged functional specification

Status: MVP draft. Unstaged is a cross-platform desktop Git client with code navigation in diffs. Windows is the first distribution and test platform, with support for local Git worktrees and Linux worktrees in WSL 2.

The preview focuses on reviewing changes and handing feedback to coding agents. LSP support adds symbol navigation from the working-tree diff. The roadmap covers history, branch management, staging and commits, push and pull, and stashes. [Git client roadmap](implementation-plan.md#git-client-roadmap)

## Recent folders

- Launching Unstaged without a folder argument opens **Recent folders** in the main window. **Open folder** remains available. On a first launch or after removing the last entry, show **No recent folders** next to that action.
- Launch Unstaged again or choose **New window** to review another worktree alongside the current one. Each window has its own review, diff, and Git Console state. Closing a window leaves the other reviews open.
- Show up to 20 successfully opened Git worktrees, most recent first. Each row shows the folder name and path, with the distro name for WSL. Use the resolved worktree root so opening a subfolder or using either WSL share alias updates the same entry. Keep linked worktrees and the same Linux path in different distros as separate entries.
- Click a row or press Enter on the focused row to open it in **Changes**, including when the worktree is clean. Show opening progress while Git runs. A folder passed on the command line opens directly. Both entry points and the folder picker update recency after a successful open.
- Load the list from local app data off the UI thread. Git, folder availability checks, and WSL startup for an entry happen when the user opens it. The list persists across restarts and executable replacement.
- On the start screen, offer **Remove from recent** on every entry. This removes its saved shortcut. If a folder fails to open from the start screen, stay there, show the reason, and let the user retry or choose another folder.
- In Changes or History, use the arrow beside **Open folder** to choose a recent folder in the same window. Click an entry or use the arrow keys and Enter. Escape cancels. A failed open keeps the current review and shows the reason. A successful open switches to **Changes** and moves the folder to the top. The same safeguards apply as for **Open folder**.
- Remember the sidebar width for each worktree in local app data. Changes and History share the divider. Start at 272 pixels and limit the displayed width to fit the window. Restore the preferred width when space allows.

## Review workflow

1. Pick a recent folder, browse to a Windows folder, or select a WSL distro and Linux repository path. Open a linked Git worktree the same way. Show its root, branch or detached commit, and execution environment so the reviewer can identify the agent's worktree.
2. Land in **Changes**, showing the current worktree against HEAD. Include the net effect of staged and unstaged edits and list non-ignored untracked files. Fast paths lead to the next file or hunk. **History** is available from the same window.
3. Inspect changes in a read-only split diff. Switch to inline at narrow widths or by choice. See real old and new line numbers, intraline changes, syntax highlighting, collapsed unchanged context, and file status. Use keyboard shortcuts to move between files and hunks and search within the current diff.
   Use the hunk arrows to step through changes. At either edge of a diff, the first press shows a notice. Press the same arrow again to open the adjacent file at its nearest hunk. File order follows the sidebar view.
4. Ctrl-click a symbol in current working-tree text, or invoke **Go to Definition** from the keyboard. Open the target in a read-only source view and return to the exact diff, selection, and scroll position. Show a picker for multiple targets.
5. Add a comment to the file, a line, or a text selection on either side. Review comments in one list, then copy the review as Markdown for any agent.
6. If files change during review, show **Changes available**. Refresh on request. Preserve the active file and scroll or selection where possible, and show comments that need attention.

## Git scope

| View | Behavior |
| --- | --- |
| Changes | One sidebar shows Staged (HEAD to index) and Unstaged (index to working tree, including untracked files). The header counts files changed against HEAD. Each file row shows added and removed lines for its comparison when available. Stage or unstage a file, a Ctrl-click or Shift-click selection within a section, or all eligible files in a section. **Review file** compares HEAD to the working tree for comments and navigation. The footer commits the existing index. A failed write opens Git Console. |
| History | Load recent commits for the current or selected local ref in pages, with parent edges and ref labels. Select a commit to see message, author, date, hash and changed files. Compare against its first parent by default, select another parent for a merge, and use an empty baseline for a root commit. |
| Stashes | Select a stash to see its message, time, branch when known, base commit and net diff. Later edits can hide staged changes in this comparison. A question mark identifies captured untracked files. **Save stash** sets aside staged and unstaged tracked changes, with an optional message and **Include untracked files**. Ignored files and edits inside submodules stay in place. **Apply** requires a clean worktree, keeps the stash and offers **Restore staged changes**. Review any conflicts in Changes. **Drop** requires confirmation by message and base. If the stash list changed, select an entry again from the refreshed list. |
| File history | Select a file in Changes or History and choose **File history** below the workspace tabs. Start at the scanned HEAD in Changes or the selected commit in History. Browse older and newer pages, following renames where Git identifies them. Select a revision to see its diff immediately. A merge opens against the first parent that differs for this file. **Back** restores the original selection without switching branches. |
| Conflicts | **Changes** marks unmerged paths in Unstaged and reports the conflict count and any merge or rebase in progress. Select a conflicted file for a read-only split or inline diff of Git’s **Ours** and **Theirs** index stages. The banner counts conflicted files. The preview highlights matching working-tree conflict blocks in amber, opens at the first one and lets you jump between them. Refresh after external edits to update the block count. When markers cannot be matched, **Index only** shows the two versions without block navigation. Missing sides are identified explicitly. **Open terminal** starts in the worktree on its host. Resolve and stage files there, then use **Refresh** to see what remains. Commit and branch switching stay disabled until Git reports no unmerged paths and the merge or rebase has ended. |
| Special entries | Show add, modify, delete, rename, mode change, conflict, symlink, and submodule metadata. Show a clear summary for binary, oversized, or unavailable content. A conflict is labeled as such even when some text is viewable. |

Use the current Git worktree as the review boundary. Pre-existing edits appear alongside agent edits. Reviewing changes preserves the worktree, index, and refs and keeps review comments in local app data. The branch label opens one searchable picker for local and fetched remote branches. Editing files, pushing, merge resolution, arbitrary branch comparisons, and agent orchestration are outside this release. [Branch picker behavior](git-workflows.md#1-local-branches) · [Stage and commit behavior](git-workflows.md#2-stage-commit-and-push)

## Git Console

Open **Git Console** in a collapsible bottom panel to inspect Git commands run by Unstaged. The panel shows one scrollable console log with output directly below each command. **History** remains the view for commits. [IntelliJ IDEA Console](https://www.jetbrains.com/help/idea/version-control-tool-window-console-tab.html)

- Group commands under the app action that caused them, such as **Open folder**, **Refresh**, **Switch branch**, or **Commit**. Each entry shows the actual Git arguments with credentials redacted, the working directory, Windows or WSL distro, start time, duration, and exit status or execution error. Label retries and show commands that are still running.
- Show user actions and failures by default. **Show background commands** includes reads such as diff prefetch. For Git commands that return patches, file content, or machine-readable data, show a result summary and diagnostic text. For operations such as commit and push, preserve the available text from stdout and stderr, including multiline hook output. Label omitted or truncated output.
- Show a short explanation when an action fails and provide **View in Git Console** to select the relevant command, including when opening a folder fails on the start screen. A failed commit preserves the message and refreshes the staged view so the user can inspect the resulting index. If Git never ran, show which prerequisite blocked the action.
- Keep command history in memory for the window session, even while the panel is closed. Let users select and copy any text in the read-only log, copy the full visible log, and clear it. Use the same redacted text for display and copy. Leave environment values and stdin out of the transcript.

## Review comments

- Add a file-level comment from the file list or a line/range comment from the diff gutter, context menu, or keyboard. Attach each range to one side and keep the original selected text or a bounded excerpt. Show an inline marker and the comment in the review list. Support edit, delete, and jump to anchor.
- Persist saved comments per worktree across app restarts, with comparison identity for historical commits. Keep old and new paths for a rename and keep original coordinates and excerpt as evidence.
- Notify about changes without replacing the open diff. Keep loaded content visible within the cache limit. A changed file whose reviewed version was never loaded or has been evicted requires a refresh before it can be opened as current. Indicate the pending refresh and pause definition lookup for working-tree views whose source or project state may have changed.
- On refresh, keep anchors at exact positions when the content version matches. For a changed file, move the anchor only when the exact selection and surrounding context match once on the same side and path. Flag missing, ambiguous, or renamed anchors as **Outdated**. Keep the comment and its original reference, and allow the reviewer to reattach it explicitly.
- **Copy review as Markdown** copies the current review with a baseline ref or commit ID, repo-relative paths, old/new side, line or range when applicable, the comment, and a bounded excerpt when captured. Mark outdated references and preserve their original location. Preview the content before copying.

## Language navigation

The proposed MVP resolves definitions from the live worktree, including the working-tree side of an uncommitted diff and new untracked text. Historical and deleted text remain selectable and commentable. Use the real path and version of the active source rather than a diff-row number. No result, unavailable project setup, server startup, and stale source each have a visible state.

| Language profile | Release examples |
| --- | --- |
| Rust | From a changed `.rs` call site in a Cargo project, jump to a function in another module. |
| C# / .NET | From a changed `.cs` call site, jump to a definition in a second project in a restored solution. |
| TypeScript | From a changed `.ts` file, resolve an import through a configured `tsconfig` path alias. |
| Angular | From external HTML and inline templates, jump from a binding or component selector to its TypeScript definition. Normal TypeScript navigation also works in the same Angular project. |

Distribute TypeScript, C#, Rust, and Angular as optional language packs. Read ZIPs in place from a `language-packs` folder beside the portable executable. With no adjacent folder, let users install or remove packs in **Languages**. Register other stdio LSP servers through a user-owned profile manifest. A first-party pack qualifies as supported when its documented project setup and definition scenarios pass on Windows and WSL. Basic diff and history browsing work without a language pack. Highlighting runs in the desktop app and language servers run on the repository host.

Offer verified first-party downloads in **Languages**. Let users select multiple packs and show required dependencies before downloading. Use the downloaded ZIPs directly from the active pack folder, including on subsequent offline launches. [Official language pack download plan](language-pack-download-plan.md)

For managed Windows, use packs that supply language metadata and grammar assets. Validate packs before use and run grammar code in a bounded sandbox. Use language servers installed and approved separately on the repository host. Starting a server requires enabling language navigation for the worktree.

## Windows and WSL

- Distribute the first Windows release as a standalone x64 executable on GitHub Releases. Run it directly from a local folder or a WSL share. Replacing the executable preserves review drafts and settings stored in local app data.
- Qualify managed Windows use as a standard user under the organization's normal endpoint policy. Provide a signed release with a verifiable publisher, version, and SHA-256 digest so IT can review the exact artifact.
- Target Windows 11 x64, with Git for Windows for local worktrees and WSL 2 with Ubuntu as the reference distro. Support opening Linux-filesystem worktrees through a distro and Linux path. Accept `\\wsl.localhost\<distro>\…` and `\\wsl$\<distro>\…` paths as shortcuts to that identity. Windows-hosted repos reviewed through a WSL `/mnt/c` mount are deferred.
- Run Git and language servers inside the selected environment. Opening an explicit WSL repo may start its distro. Native Windows use works on systems without WSL.
- If a distro is stopped or missing, Git is absent, a server cannot start, or dependencies are missing, show the affected environment and a repair hint. Repo browsing works with Git alone. Server settings and permissions belong to the selected host and worktree.
- Provide a readable light and dark theme, non-color change indicators, clear control names, visible keyboard focus, keyboard-only review and navigation, and support Windows display scaling.

## Desktop design

The diff owns most of the window. A compact header shows the repository, branch or commit, and Windows or WSL environment. **Changes** and **History** share a left pane with the selected file or commit clearly marked. The main pane keeps the file name, baseline and target, and next/previous change controls visible as code scrolls. A comment opens next to its anchor. A review drawer opens on demand and keeps the selected line visible. At narrow widths, use the inline diff and collapse the drawer into a temporary panel.

Use the platform UI font for controls and a legible monospace font with aligned numerals for code and gutters. Apply one interaction accent alongside muted added and removed backgrounds with `+` and `−` signs. Give focus, active file, code selection, and comment anchors distinct treatments. Use one spacing scale and reuse the desktop component toolkit for controls and focus. Long paths truncate in the list and expose the full path in the diff header or tooltip. Empty and failure states offer a next action where one is available. Keep transitions immediate for file and hunk navigation.

- Use IntelliJ IDEA as the reference for moving from changes to a file diff and stepping through differences without losing context. [JetBrains Diff Viewer](https://www.jetbrains.com/help/idea/comparing-file-versions.html)
- Use Sublime Merge as the reference for keeping the commit graph, changed files, and selected diff in one investigation flow. [Sublime Merge interface](https://www.sublimemerge.com/docs/getting_started#understanding-the-interface)
- Use GitHub's file, line, and range comments as the interaction reference for drafting review feedback in place and handing it off together. [GitHub review workflow](https://docs.github.com/en/pull-requests/how-tos/review-pull-requests/reviewing-proposed-changes-in-a-pull-request)
- Use the UI Skills MCP's Baseline UI and Design-First UI Prompting guidance for hierarchy, tokens, and single-variable visual iteration. Apply their design principles to GPUI's native components. [Baseline UI](https://www.ui-skills.com/skills/ibelick/baseline-ui/llms.txt) · [Design-First UI Prompting](https://www.ui-skills.com/skills/mengto/design-first-ui-prompting/llms.txt)

## Release criteria

A reviewer completes open → diff → definition → inline comment → Markdown copy in both a local and WSL worktree. While reviewing, an external edit surfaces a refresh indicator and leaves the open selection intact. Refresh with changed or removed code preserves saved notes with accurate anchors or an outdated label. History, unusual Git entries, and language server failures have usable states. The performance and packaging gates are in the [implementation plan](implementation-plan.md).

## Existing tools

- IntelliJ IDEA provides the workflow reference for moving among file history, commit history, and individual diffs. [JetBrains Git history](https://www.jetbrains.com/help/idea/investigate-changes.html)
- Fresh already offers local review diffs, in-context comments, Markdown export, history, and LSP in a terminal IDE. Reviu is a close desktop analogue with native Rust/GPUI, local diffs and inline agent feedback. rgitui demonstrates GPUI for desktop Git history and diffs across Windows, Linux, and macOS. Their published feature lists establish substantial overlap. Native Windows review of a Linux-hosted worktree, framework-aware definitions, and agent-independent handoff together are the workflow to validate. [Fresh Git review](https://getfresh.dev/docs/features/git) · [Fresh features](https://getfresh.dev/docs/features/) · [Reviu](https://reviu.dev/) · [rgitui](https://github.com/noahbclarkson/rgitui)
- VS Code combines Git history with WSL development, and ExDiff adds semantic navigation from diff views. GitKraken brings agent worktrees into a desktop Git client. The product hypothesis is that a dedicated Windows desktop app can make this review loop faster and easier to keep open alongside any editor or agent. [VS Code Git history](https://code.visualstudio.com/docs/sourcecontrol/history) · [VS Code WSL](https://code.visualstudio.com/docs/remote/wsl) · [ExDiff](https://marketplace.visualstudio.com/items?itemName=xaxys.exdiff) · [GitKraken worktrees](https://help.gitkraken.com/gitkraken-desktop/worktrees/)
