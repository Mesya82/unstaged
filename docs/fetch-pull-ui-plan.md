# Fetch and fast-forward Pull UI plan

Put **Fetch…** and **Pull…** below the current branch in the **Changes** sidebar. Show the branch’s upstream and its last known ahead/behind counts in the same area. Fetch checks a selected remote while users review or edit files. Pull shows the exact upstream before it fetches and applies a fast-forward to a clean worktree. [Issue #10](https://github.com/Mesya82/unstaged/issues/10) · [Unstaged synchronization specification](git-workflows.md#3-fetch-and-pull)

## Product references

| Product | Documented workflow | Use in Unstaged |
| --- | --- | --- |
| IntelliJ IDEA | The VCS widget puts incoming and outgoing indicators beside the branch and offers **Fetch**. **Git → Pull** opens a dialog with remote and branch controls, defaults to the tracked branch, and offers `--ff-only` under **Modify options**. **Compare with Current** opens the commits unique to one side of the comparison and lets users swap sides. [Sync with a remote](https://www.jetbrains.com/help/idea/sync-with-a-remote-repository.html) · [Compare branches](https://www.jetbrains.com/help/idea/manage-branches.html#compare-branches) | Keep status with the branch, make the upstream explicit before Pull, and make both sides of a divergence easy to inspect. Use fast-forward only as the fixed Pull behavior. |
| GitHub Desktop | One repository-bar control switches between Fetch, Pull, and Push as the branch state changes. It names the remote and shows last-fetch time and ahead/behind counts as applicable. [Sync a branch](https://docs.github.com/en/desktop/working-with-your-remote-repository-on-github-or-github-enterprise/syncing-your-branch-in-github-desktop) · [Toolbar implementation](https://github.com/desktop/desktop/blob/development/app/src/ui/toolbar/push-pull-button.tsx) | Name the remote in the action and result, such as **Fetch origin** and **Fetched origin**. Give each action a stable position. |
| VS Code | The status bar shows counts against the last known upstream. The Source Control Graph lets users inspect incoming and outgoing changes. Fetch and Pull are individually available, and **Sync Changes** also pushes. [Repositories and remotes](https://code.visualstudio.com/docs/sourcecontrol/repos-remotes) · [Source Control Graph](https://code.visualstudio.com/docs/sourcecontrol/history#understand-incoming-and-outgoing-commits) | Make freshness visible and provide two named commit lists. Use explicit Fetch and Pull labels so the effect of each is clear. |
| GitKraken Desktop | The Pull dropdown groups **Fetch All** with multiple Pull strategies, including **Fast-forward only**. Branch indicators report ahead/behind after Fetch. [Push, Pull, and Fetch](https://help.gitkraken.com/gitkraken-desktop/pushing-and-pulling/) | Keep the commands adjacent and show the result in branch status. Fetch one chosen remote on demand. |

## Changes sidebar

```text
[ main ▾                        ] [ Push… ]
  ┌──────────────────────────────────────┐
  │ Upstream  origin/main                │
  │ ↑ 2 ahead   ↓ 3 behind               │
  │ Fetched 1 min ago                    │
  │ [ Fetch… ]            [ Pull… ]      │
  └──────────────────────────────────────┘
  Branches diverged       [ Inspect history ]
  ─────────────────────────────────────────
  Changes (0)                  [ Flat | Tree ]
```

Keep the branch picker in its existing row and budget space for the pending **Push…** control. Keep the top-bar **Refresh** focused on local changes. Use GPUI’s existing buttons, selector, dialog, theme, and focus styles. Wrap the status and actions in the resizable sidebar. Let the branch controls scroll in short windows while keeping the Changes header and commit footer in view. Long names can truncate in the sidebar with a tooltip and full accessible text. The Pull dialog shows the full names. Use text labels for counts and keep messages and actions available when the file list is empty. [Changes sidebar](../src/app/changes_view.rs) · [Push preview #16](https://github.com/Mesya82/unstaged/pull/16)

## Fetch

With one configured remote, show a direct action such as **Fetch origin**. With several remotes, **Fetch…** opens a compact chooser. Preselect the upstream’s remote when available and require a selection otherwise. The chooser’s primary button names the selected remote. A named remote can be fetched on a dirty worktree, on a branch without upstream, or in detached HEAD. With no remotes configured, explain that a Git remote is needed.

Opening the chooser and refreshing the app read locally. Show counts from the fetched tracking ref, including **0 ahead · 0 behind** when the refs match. Show **Fetched … ago** when a successful fetch time is known, or **Last known remote state** when it is unknown. Show **Counts unavailable** if the upstream ref cannot be resolved. During a fetch show **Fetching origin…**. On success recompute counts against the configured Pull upstream and refresh the Branches picker’s remote refs. Fetching `fork` records that remote’s result while the status for `origin/main` keeps its own freshness. On failure retain the last known counts and link to **View in Git Console**. Preserve the current file, diff, and selection throughout Fetch. [Git fetch](https://git-scm.com/docs/git-fetch)

## Pull

**Pull…** opens a centered confirmation. **From upstream** names the configured ref and **Into local branch** names the checked-out branch. Show the last known counts in a separate row below the refs. For a remote upstream, explain that Pull checks for new commits. Keep the target fixed in the dialog and show **Fast-forward only** in the footer alongside the Pull action. Confirming with **Pull** closes the dialog and starts the operation. Show progress and the result beside the branch controls. A clean branch with cached counts of zero or ahead only can still pull and check for new commits.

Check the index and worktree before starting. On confirmation, fetch the upstream remote, evaluate the fetched tip, then recheck the branch, upstream configuration, and cleanliness before applying any update. Show **Fetching origin…** and **Fast-forwarding main…** as applicable. A same-repository upstream can be evaluated against its local ref. If an external process changes the current branch, upstream, or worktree mid-operation, stop the update and show the new prerequisite. Use the repository host’s Git execution path in the background. Block conflicting writes while keeping file review responsive. [Git pull](https://git-scm.com/docs/git-pull) · [Repository execution and writes](architecture.md#repository-and-execution-host)

| State | Message and action |
| --- | --- |
| Behind only | Fast-forward and show **Updated `main` by 3 commits**. Refresh the branch status and Changes view, reconcile review notes, and restore the selected path when available. |
| Up to date | **Pull found no incoming commits from `origin/main`.** |
| Ahead only | **Pull found no incoming commits. `main` was 2 ahead of `origin/main`.** |
| Diverged | **`main` is 2 ahead and 3 behind `origin/main`. A fast-forward is unavailable.** Offer **Inspect history**. Preserve the local branch tip, index, and working files. The fetched tracking ref and status can advance. |
| Dirty index or worktree | **Pull needs a clean worktree.** Give the reason, including staged edits, unstaged edits or untracked files, and offer **Review changes**. |
| Missing upstream | **`feature` has no upstream. Configure tracking in Git, then refresh.** Fetch remains available if a remote is configured. |
| Upstream configured, tip unavailable | Allow a fetch to resolve the upstream. If the branch is unavailable after fetching, report the specific upstream and stop. |
| Detached, unborn, or Git operation in progress | Explain the state and the prerequisite for Pull, such as **Switch to a local branch to pull** or **Finish the current Git operation to pull**. |
| Fetch or update refused | Show the reason, such as an inaccessible remote or an ignored file that Git would overwrite. Link **View in Git Console** to the relevant attempt. Keep the last confirmed state visible and rescan if the result of a write is uncertain. |

Keep the reason visible when Pull is blocked and show the result beside the branch controls after the dialog closes. Pull uses an explicit fast-forward guard, disables autostash, and protects ignored files that would be replaced. Group all Git attempts under **Fetch** or **Pull** and reuse the existing redacted console and failure links. [Git merge safeguards](https://git-scm.com/docs/git-merge) · [Git Console #4](https://github.com/Mesya82/unstaged/issues/4)

Fetch and remote Pull use Git 2.41 or later on the worktree host for machine-readable fetch results. Fast-forward checkout uses the files ref backend, Git’s built-in `ort` strategy, and Bash on the worktree host, including the Bash bundled with Git for Windows. Git applies branch-level signature checks and prepares files in a private worktree. Filter commands run from the live worktree so they can open repository-relative scripts and inputs. The live filesystem needs to support exclusive hard-link creation for installing files. Pull stops when branch merge options require a custom strategy or the private checkout would change conditional configuration. If the sparse checkout rules differ from the index, reapply them before pulling. When rollback cannot put a saved file back safely, the error gives its recovery directory. [Git 2.41 release notes](https://github.com/git/git/blob/master/Documentation/RelNotes/2.41.0.adoc)

## Inspect history

Open a read-only comparison from a diverged result in Fetch or Pull. Show the direction, ref, and count above each list, with commit subjects and short IDs below. Pin both lists to the commit IDs used for the displayed comparison and page them as needed. Stack the lists at narrow widths and give a short list only the height it needs. Keep **Close** in the dialog footer. Return to the same Changes selection and focus on close. The scoped comparison can ship with #10 and provide an entry into the broader History view when it lands. [History #6](https://github.com/Mesya82/unstaged/issues/6)

## Acceptance walkthrough

1. Use a disposable bare remote and two clones on native Windows and in WSL. Push from the second clone, fetch in Unstaged, and verify that the counts and remote-tracking ref advance while the checked-out branch, index, and working files stay at their starting state. Pull from the first clone and verify a clean fast-forward to the expected tip.
2. Create independent local and remote commits. Pull, verify both counts and the two commit lists, and compare the local ref, index, and worktree before and after. Also exercise up-to-date and ahead-only branches.
3. Check missing upstream, dirty staged and unstaged files, untracked files, an ignored file that would be overwritten, and a failed fetch. Verify the explanation and console link where applicable. Fetch a second remote and verify that the Pull target still names the configured upstream.
4. On a narrow window and at high DPI, use the keyboard to select a remote, confirm or dismiss Pull, open and close history, and follow a failure into Git Console. Verify that long ref names are available in full and that divergence remains actionable with **Changes (0)**. [Desktop UI verification](implementation-plan.md#automated-ui-verification)
