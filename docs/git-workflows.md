# Branches, commits, and synchronization

Proposed for releases after the read-only review preview. [History and file history](functional-spec.md#git-scope) already have their own specification.

Use **Changes** for review, staging, and committing. The sidebar lists Staged and Unstaged files. **Review file** opens the net diff against HEAD, and the footer opens the commit message. Put branch actions in the branch picker. Show **Fetch**, **Pull**, and **Push** beside the current branch and upstream. Each write starts from an explicit action and records its commands and results in [Git Console](functional-spec.md#git-console).

## 1. Local branches

| Action | Behavior |
| --- | --- |
| List | Search local branches and fetched remote-tracking branches in one picker. Mark the current branch or show the detached or unborn HEAD state. Show upstreams and linked worktrees on local rows. Click a branch or highlight it with the arrow keys and press Enter to open its actions beside the row. Click outside the menu to dismiss it. Escape closes the menu and returns to the search. |
| Switch | Switch to a selected local branch. If the worktree has edits, explain that compatible edits can carry across. Ask Git to stop if it would overwrite local changes, untracked files, or ignored files. Report the reason and keep the current review available. |
| Create | Start from the current commit by default or choose a direct ref. The selector labels local branches and remote-tracking branches by namespace. Offer **Create branch** and **Create and switch**. Starting from a remote-tracking ref shows the selected upstream explicitly. Validate the name and refuse an existing name. |
| Track | Select a fetched remote branch and choose **Track branch…** to fill in the name and upstream of a new local branch. If a local branch already tracks that ref, the remote row offers to switch to it or open its linked worktree. Opening the picker reads the refs Git already has locally. |
| Delete | Show the local branch name and tip before deletion. Use Git's non-forced deletion check and show the upstream or HEAD that Git compares against. If Git refuses because the branch is checked out or has unmerged commits, expose the reason and offer to inspect its history. |

Use the branch-only switch operation and disable remote-name guessing when a local branch was selected. A branch checked out in another worktree stays assigned to that worktree. Initial deletion applies to local branches. Remote deletion and force deletion are separate product decisions. [Git switch](https://git-scm.com/docs/git-switch) · [Git checkout and ignored files](https://git-scm.com/docs/git-checkout) · [Git branch](https://git-scm.com/docs/git-branch) · [Git worktree](https://git-scm.com/docs/git-worktree)

## 2. Stage, commit, and push

- **Stage and unstage files.** Show **Staged** (HEAD to index) and **Unstaged** (index to working tree). A partially staged file appears in both lists. Stage and unstage selected paths, including new files, deletions, and both sides of a detected rename. Ctrl-click toggles a file and Shift-click selects a range within the same section. Any selected file’s action applies to the selection. The section header action applies to every eligible file in that section. Unstaging updates the index and preserves working files. Start with whole files. Hunk staging can follow after the index comparison and stale-diff checks are proven. [Git status](https://git-scm.com/docs/git-status) · [Git restore](https://git-scm.com/docs/git-restore)
- **Commit.** Show what is staged, the active branch, and a message field. Commit the existing index, including on an unborn branch. Honor the repository's hooks and signing configuration. If identity, signing, or a hook blocks the commit, keep the message and link to that attempt in **Git Console**. On success, show the commit ID and refresh the view. [Git commit](https://git-scm.com/docs/git-commit)
- **Push.** Open a preview from beside the branch selector. Show the local branch, editable remote and destination branch, and outgoing commits based on cached tracking refs. Select a commit to browse the files and diffs against its first parent, or review the combined changes when the fetched destination is an ancestor. If the destination history is unavailable, label the local commit list accordingly. On the first push, default to setting the upstream and let the user change that choice. Confirm a single branch update without forcing, using the repository host's configured credentials and hooks. Keep the preview and show Git Console on rejection. Commit and Push remain individually available. [Git push](https://git-scm.com/docs/git-push)

## 3. Fetch and pull

**Fetch** explicitly updates the selected remote's tracking refs and refreshes the branch's ahead/behind counts. Keep network activity off the review path. Show the last fetch time alongside counts if known. [Git fetch](https://git-scm.com/docs/git-fetch)

**Pull** uses fast-forward-only updates. Show the configured upstream and require a clean index and worktree before changing the local branch. Fetch, then evaluate the refreshed upstream against the current branch. Protect untracked and ignored files where a checkout would replace them. Disable autostash for this operation. [Git pull](https://git-scm.com/docs/git-pull) · [Git merge](https://git-scm.com/docs/git-merge)

| After fetch | Result |
| --- | --- |
| Up to date or ahead only | Show that there are no incoming commits to apply. Keep local commits. |
| Behind only | Fast-forward to the fetched upstream. Refresh the branch, diff, and history. |
| Diverged | Show ahead and behind counts and let the user inspect both histories. Leave the local branch, index, and working files as they were. |
| Missing upstream, rejected update, or dirty worktree | Explain what blocked the update and let the user choose an upstream, inspect changes, or open the worktree in a terminal as appropriate. |

A future **Merge** or **Rebase** action should name the source, target, and effect on local history. Merge preserves the existing commits and may add a merge commit. Rebase recreates local commits on a different base. An integration that rewrites commits already shared with others needs a separate design. [Git merge](https://git-scm.com/docs/git-merge) · [Git rebase](https://git-scm.com/docs/git-rebase)

## 4. Stashes

| Action | First-release behavior |
| --- | --- |
| List and preview | Show the message, creation time, original branch when available, and base commit. Reuse the diff view, including untracked files captured in the stash. Stashes are shared by linked worktrees. |
| Save | Capture staged and unstaged tracked changes with an optional message. Offer **Include untracked files** explicitly and leave ignored files alone. Show which changes will leave the active worktree. |
| Apply | Apply the selected stash to a clean worktree and keep the stash entry. Offer **Restore staged changes** when the user wants Git to restore the saved index. Explain that applying to a different commit can still conflict. |
| Drop | Confirm the selected stash by message and base. Recheck the reflog entry against the preview before removing it. If the list changed, refresh and ask the user to select it again. |

Preview and apply by stash object ID. `stash@{N}` is a position in the reflog and can refer to a different entry after another process saves or drops a stash. Qualify drop against changes from another window or a terminal before offering it. Keep stash apply and drop as distinct actions. [Git stash](https://git-scm.com/docs/git-stash) · [Shared worktree refs](https://git-scm.com/docs/git-worktree#_refs)

## Conflicts

| Option | What Unstaged would do | Tradeoff |
| --- | --- | --- |
| Show and hand off | List unmerged paths in **Changes**, identify a merge or rebase when Git exposes its state, and open the affected worktree in a terminal on its host or a configured editor that can access it. Refresh after resolution and show what Git still needs. | Supports conflicts from other tools and stash apply with the existing review workflow. Users resolve them with tools they already use. |
| Read-only three-way view | Show the base, current, and incoming index stages where present. Reuse diff styling and describe missing sides for additions and deletions. Keep the terminal handoff available. | Helps users understand conflicts in Unstaged. Resolution still happens externally. |
| Resolve in Unstaged | Add explicit choices for a side, editable results, staging of resolutions, and operation-specific continue or abort actions. | Requires handling binary files, renames, deleted files, rebase role labels, and external edits. This is a separate feature. |

Start with **Show and hand off**. Detect unmerged index entries even when the app did not start the operation. Keep the normal commit and branch-switch actions unavailable while a detected merge or rebase still needs resolution. If stash apply conflicts, keep the original stash, show that other files may already have been applied, and refresh. A stash apply has no dedicated abort command. Only offer an operation-specific abort once its effects and recovery paths are designed. [Git status](https://git-scm.com/docs/git-status) · [Git index stages](https://git-scm.com/docs/git-ls-files) · [Git stash](https://git-scm.com/docs/git-stash)

## Implementation and acceptance

- Keep write operations in `repository/` and run them on the worktree's host. Use a separate write entry point so background review reads retain their existing restrictions. Pass exact paths and refs as arguments. Run work off the UI thread, show progress, and preserve the host's authentication and signing behavior.
- Serialize app-initiated writes that share a common Git directory, including linked worktrees. Recheck HEAD, the index, and the relevant ref or stash just before a write. Honor Git's process locks and expect external changes between checks. If Git fails or stops midway, read back the actual state before offering a retry. Git operations can legitimately leave partial state.
- Publish a fresh snapshot after writes. Invalidate stale diffs and definition destinations when HEAD or the index changes. Keep review drafts tied to their original comparison and flag notes that no longer resolve. Existing manual refresh still handles changes made by an agent or terminal.
- Test on Windows NTFS and WSL using a local bare remote and linked worktrees. Cover a clean switch, compatible carried edits, an overwrite refusal including an ignored file, deletion of a merged branch, and refusal to delete a branch checked out elsewhere. Verify a partially staged file commits only the index content, a failed hook preserves the message, a rejected push preserves the commit, and a diverged pull leaves the worktree intact. Verify a conflicting stash apply retains the stash and shows unmerged paths, and an external change to the stash list invalidates a pending drop confirmation.
