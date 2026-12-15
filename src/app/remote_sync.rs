mod history;
mod view;

use std::{
    cell::Cell,
    collections::{HashMap, hash_map::Entry},
    rc::Rc,
    sync::mpsc,
    time::{Duration, Instant},
};

use gpui_kit::{
    component::{
        IndexPath, WindowExt as _,
        dialog::{DialogEntrance, DialogId},
        searchable_list::SearchableVec,
        select::SelectState,
    },
    *,
};

use crate::repository::{
    FetchObservation, PullOutcome, PullStage, RemoteStatus, UpstreamComparison,
};

use super::Review;

type RemotePicker = Entity<SelectState<SearchableVec<SharedString>>>;

#[derive(Default)]
pub(super) struct RemoteSync {
    status: Option<RemoteStatus>,
    status_task: Option<Task<()>>,
    status_error: Option<Notice>,
    remotes: Vec<String>,
    remotes_error: Option<Notice>,
    last_remote: Option<String>,
    fetch_picker: Option<RemotePicker>,
    operation: Option<Task<()>>,
    progress_task: Option<Task<()>>,
    progress: Option<String>,
    pending_fetch: HashMap<String, (FetchObservation, Instant)>,
    last_fetch: HashMap<String, (FetchObservation, Instant)>,
    last_fetched_at: Option<Instant>,
    notice: Option<Notice>,
    dialog: Option<DialogId>,
    history: history::HistoryView,
}

struct Notice {
    text: String,
    failure: Option<u64>,
    comparison: Option<UpstreamComparison>,
}

impl RemoteSync {
    pub(super) fn is_running(&self) -> bool {
        self.operation.is_some()
    }

    pub(super) fn cancel_status_read(&mut self) {
        self.status_task = None;
        self.status = None;
        self.status_error = None;
        self.remotes_error = None;
        self.last_fetched_at = None;
    }

    pub(super) fn clear_result(&mut self) {
        self.notice = None;
    }

    fn apply_fetch_time(&mut self, status: &RemoteStatus) {
        self.last_fetched_at = None;
        let Some(remote) = status
            .upstream
            .as_ref()
            .and_then(|upstream| upstream.remote.as_ref())
        else {
            return;
        };
        if let Entry::Occupied(pending) = self.pending_fetch.entry(remote.clone())
            && status.matches_fetch(&pending.get().0)
        {
            self.last_fetched_at = Some(pending.get().1);
            self.last_fetch.insert(remote.clone(), pending.remove());
        } else {
            self.last_fetched_at = self
                .last_fetch
                .get(remote)
                .filter(|(observation, _)| status.matches_fetch(observation))
                .map(|&(_, time)| time);
        }
    }

    fn fetch_selection(&self) -> Option<IndexPath> {
        let upstream_remote = self
            .status
            .as_ref()
            .and_then(|status| status.upstream.as_ref())
            .and_then(|upstream| upstream.remote.as_ref());
        self.last_remote
            .iter()
            .chain(upstream_remote)
            .find_map(|remote| self.remotes.iter().position(|name| name == remote))
            .map(IndexPath::new)
    }

    fn remote_items(&self) -> SearchableVec<SharedString> {
        SearchableVec::new(
            self.remotes
                .iter()
                .cloned()
                .map(SharedString::from)
                .collect::<Vec<_>>(),
        )
    }

    fn divergence(&self) -> Option<&UpstreamComparison> {
        self.notice
            .as_ref()
            .and_then(|notice| notice.comparison.as_ref())
            .or_else(|| self.status.as_ref()?.comparison.as_ref())
            .filter(|comparison| comparison.ahead > 0 && comparison.behind > 0)
    }
}

impl Notice {
    fn message(text: String) -> Self {
        Self {
            text,
            failure: None,
            comparison: None,
        }
    }

    fn error(text: String, failure: u64) -> Self {
        Self {
            text,
            failure: Some(failure),
            comparison: None,
        }
    }
}

impl Review {
    pub(super) fn reload_remote_status(&mut self, cx: &mut Context<Self>) {
        let Some(repo) = self.worktree.repo.clone() else {
            return;
        };
        let location = repo.location();
        let action = self
            .git_console
            .history
            .action("Read upstream status", true);
        let list_action = self.git_console.history.action("List remotes", true);
        let repo = repo.with_git_action(action.clone());
        self.remote_sync.status_task = Some(cx.spawn(async move |view, cx| {
            let (status, remotes) = cx
                .background_executor()
                .spawn(async move {
                    let status = repo.remote_status().map_err(|error| {
                        let id = action.record_failure(&error, &repo.label());
                        Notice::error(error, id)
                    });
                    let remotes = match &status {
                        Ok(status) => Ok(status.remotes.clone()),
                        Err(_) => repo
                            .with_git_action(list_action.clone())
                            .remote_names()
                            .map_err(|error| {
                                let id = list_action.record_failure(&error, &repo.label());
                                Notice::error(error, id)
                            }),
                    };
                    (status, remotes)
                })
                .await;
            cx.update(|cx| {
                cx.with_window(view.entity_id(), |window, cx| {
                    let _ = view.update(cx, |view, cx| {
                        if view.worktree.is_scanning()
                            || view
                                .worktree
                                .repo
                                .as_ref()
                                .is_none_or(|repo| repo.location() != location)
                        {
                            return;
                        }
                        let sync = &mut view.remote_sync;
                        sync.status_task = None;
                        match status {
                            Ok(status) => {
                                sync.apply_fetch_time(&status);
                                sync.status = Some(status);
                                sync.status_error = None;
                            }
                            Err(error) => sync.status_error = Some(error),
                        }
                        sync.remotes_error = match remotes {
                            Ok(remotes) => {
                                if remotes != sync.remotes {
                                    sync.remotes = remotes;
                                    if let Some(picker) = &sync.fetch_picker {
                                        picker.update(cx, |picker, cx| {
                                            picker.set_items(sync.remote_items(), window, cx);
                                        });
                                    }
                                }
                                None
                            }
                            Err(error) => Some(error).filter(|error| {
                                sync.status_error
                                    .as_ref()
                                    .is_none_or(|status| status.text != error.text)
                            }),
                        };
                        cx.notify();
                    });
                });
            });
        }));
        cx.notify();
    }

    fn can_fetch(&self, remote: &str) -> bool {
        self.can_open_folder() && self.remote_sync.remotes.iter().any(|name| name == remote)
    }

    fn choose_fetch_remote(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_open_folder() || self.remote_sync.dialog.is_some() {
            return;
        }
        match self.remote_sync.remotes.as_slice() {
            [] => return,
            [remote] => return self.fetch_remote(remote.clone(), window, cx),
            _ => {}
        }
        let selected = self.remote_sync.fetch_selection();
        let picker =
            cx.new(|cx| SelectState::new(self.remote_sync.remote_items(), selected, window, cx));
        cx.observe(&picker, |_, _, cx| cx.notify()).detach();
        self.remote_sync.fetch_picker = Some(picker.clone());
        let input = picker.clone();
        self.open_remote_dialog("Fetch changes", false, window, cx, move |view, cx| {
            view.fetch_form(&input, cx)
        });
        picker.update(cx, |picker, cx| picker.focus(window, cx));
    }

    fn open_pull_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.can_open_folder() && self.remote_sync.dialog.is_none() {
            self.open_remote_dialog("Pull changes", true, window, cx, Self::pull_form);
            self.reload_remote_status(cx);
        }
    }

    fn open_remote_dialog(
        &mut self,
        title: &'static str,
        centered: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
        render: impl Fn(&Review, &Context<Review>) -> (Div, Div) + 'static,
    ) {
        let owner = cx.weak_entity();
        let id = Rc::new(Cell::new(None));
        let dialog_id = id.clone();
        let opened = window.open_dialog(cx, move |dialog, window, cx| {
            let id = dialog_id.get();
            let (body, footer) = owner
                .update(cx, |view, cx| {
                    (id.is_some() && view.remote_sync.dialog == id).then(|| render(view, cx))
                })
                .ok()
                .flatten()
                .unwrap_or_else(|| (div(), div()));
            let owner = owner.clone();
            let dialog = if centered {
                dialog.centered()
            } else {
                dialog.margin_top(px(16.))
            };
            dialog
                .title(title)
                .width((window.viewport_size().width - px(32.)).clamp(px(1.), px(440.)))
                .entrance(DialogEntrance::None)
                .overlay_closable(false)
                .child(body)
                .footer(footer)
                .on_ok(|_, _, cx| {
                    cx.propagate();
                    false
                })
                .on_close(move |_, _, cx| {
                    let _ = owner.update(cx, |view, cx| {
                        if id.is_some() && view.remote_sync.dialog == id {
                            view.remote_sync.dialog = None;
                            view.remote_sync.fetch_picker = None;
                            cx.notify();
                        }
                    });
                })
        });
        id.set(Some(opened));
        self.remote_sync.dialog = Some(opened);
    }

    fn close_remote_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.remote_sync.fetch_picker = None;
        if let Some(id) = self.remote_sync.dialog.take() {
            window.close_dialog_by_id(id, cx);
            cx.notify();
        }
    }

    pub(super) fn dismiss_remote_dialogs(&mut self, cx: &mut Context<Self>) {
        self.remote_sync.fetch_picker = None;
        let dialogs = [
            self.remote_sync.dialog.take(),
            self.remote_sync.history.take_dialog(),
        ];
        if dialogs.iter().any(Option::is_some) {
            let owner = cx.entity_id();
            cx.defer(move |cx| {
                cx.with_window(owner, |window, cx| {
                    for dialog in dialogs.into_iter().flatten() {
                        window.close_dialog_by_id(dialog, cx);
                    }
                });
            });
        }
    }

    fn fetch_remote(&mut self, remote: String, window: &Window, cx: &mut Context<Self>) {
        let Some(repo) = self
            .worktree
            .repo
            .clone()
            .filter(|_| self.can_fetch(&remote))
        else {
            return;
        };
        self.remote_sync.progress = Some(format!("Fetching {remote}…"));
        self.remote_sync.notice = None;
        self.remote_sync.status_task = None;
        let action = self.git_console.history.action("Fetch", false);
        let repo = repo.with_git_action(action.clone());
        self.remote_sync.operation = Some(cx.spawn_in(window, async move |view, cx| {
            let name = remote.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    repo.fetch_remote(&name).map_err(|error| {
                        let id = action.record_failure(&error, &repo.label());
                        Notice::error(error, id)
                    })
                })
                .await;
            let _ = view.update_in(cx, |view, _, cx| {
                view.remote_sync.operation = None;
                view.remote_sync.progress = None;
                view.remote_sync.notice = Some(match result {
                    Ok(observation) => {
                        view.remote_sync
                            .pending_fetch
                            .insert(remote.clone(), (observation, Instant::now()));
                        Notice::message(format!("Fetched {remote}."))
                    }
                    Err(error) => error,
                });
                view.reload_remote_status(cx);
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn pull_upstream(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(repo) = self
            .worktree
            .repo
            .clone()
            .filter(|_| self.can_open_folder())
        else {
            return;
        };
        if self.remote_sync.status_task.is_some() || self.remote_sync.status_error.is_some() {
            return;
        }
        let Some(status) = self
            .remote_sync
            .status
            .clone()
            .filter(|status| !status.head_changed && status.pull_blocked.is_none())
        else {
            return;
        };
        let (Some(branch), Some(upstream)) = (status.branch.clone(), status.upstream.clone())
        else {
            return;
        };

        self.remote_sync.notice = None;
        self.remote_sync.progress = Some("Checking branch and worktree…".into());
        let action = self.git_console.history.action("Pull", false);
        let repo = repo.with_git_action(action.clone());
        let worker_action = action.clone();
        let (progress_tx, progress_rx) = mpsc::channel();
        let pulling_branch = branch.clone();
        let fetching_remote = upstream.remote.clone();
        self.remote_sync.progress_task = Some(cx.spawn_in(window, async move |view, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                let Some(stage) = progress_rx.try_iter().last() else {
                    continue;
                };
                let message = match stage {
                    PullStage::Fetching => format!(
                        "Fetching {}…",
                        fetching_remote.as_deref().unwrap_or("upstream")
                    ),
                    PullStage::FastForwarding => format!("Fast-forwarding {pulling_branch}…"),
                };
                if view
                    .update_in(cx, |view, _, cx| {
                        view.remote_sync.progress = Some(message);
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));
        self.remote_sync.operation = Some(cx.spawn_in(window, async move |view, cx| {
            let (report, failure) = cx
                .background_executor()
                .spawn(async move {
                    let report = repo.pull_upstream(&status, |stage| {
                        let _ = progress_tx.send(stage);
                    });
                    let failure = report
                        .result
                        .as_ref()
                        .err()
                        .map(|error| worker_action.record_failure(error, &repo.label()));
                    (report, failure)
                })
                .await;

            if report.refresh {
                // A save already in flight must settle before the rescan reconciles notes.
                while view
                    .read_with(cx, |view, _| view.notes.saving())
                    .unwrap_or(false)
                {
                    cx.background_executor()
                        .timer(Duration::from_millis(50))
                        .await;
                }
            }
            let _ = view.update_in(cx, |view, _, cx| {
                let sync = &mut view.remote_sync;
                sync.operation = None;
                sync.progress_task = None;
                sync.progress = None;
                if let (Some(remote), Some(observation)) = (upstream.remote, report.fetched) {
                    sync.pending_fetch
                        .insert(remote, (observation, Instant::now()));
                }
                sync.notice = Some(match report.result {
                    Ok(outcome) => pull_notice(outcome, &branch, &upstream.label),
                    Err(error) => Notice {
                        text: error,
                        failure,
                        comparison: None,
                    },
                });
                if report.refresh {
                    view.rescan_after_pull(action, cx);
                } else {
                    view.reload_remote_status(cx);
                }
                cx.notify();
            });
        }));
        cx.notify();
    }
}

fn pull_notice(outcome: PullOutcome, branch: &str, upstream: &str) -> Notice {
    match outcome {
        PullOutcome::Updated { commits: 1 } => {
            Notice::message(format!("Updated {branch} by 1 commit."))
        }
        PullOutcome::Updated { commits } => {
            Notice::message(format!("Updated {branch} by {commits} commits."))
        }
        PullOutcome::UpToDate => {
            Notice::message(format!("Pull found no incoming commits from {upstream}."))
        }
        PullOutcome::Ahead { commits } => Notice::message(format!(
            "Pull found no incoming commits. {branch} was {commits} ahead of {upstream}."
        )),
        PullOutcome::Diverged(comparison) => Notice {
            text: format!(
                "Pull stopped. {branch} is {} ahead and {} behind {upstream}.",
                comparison.ahead, comparison.behind
            ),
            failure: None,
            comparison: Some(comparison),
        },
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use std::{
        fs, os::unix::fs::PermissionsExt as _, path::Path, process::Command, time::Duration,
    };

    use gpui_kit::{AsyncApp, Entity, init, platform};

    use crate::{
        app::{AppAssets, Review, open_review_window},
        repository::{GitHistory, Repository},
    };

    fn git(folder: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .current_dir(folder)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    async fn wait_for_sync(review: &Entity<Review>, cx: &AsyncApp) {
        for _ in 0..200 {
            if review.read_with(cx, |view, _| {
                view.remote_sync.status_task.is_none()
                    && !view.remote_sync.is_running()
                    && !view.worktree.is_scanning()
            }) {
                return;
            }
            cx.background_executor()
                .timer(Duration::from_millis(10))
                .await;
        }
        panic!("Remote sync did not finish");
    }

    #[test]
    fn fetch_survives_upstream_errors_and_refreshes_counts_after_failure() {
        let fixture = tempfile::tempdir().unwrap();
        let folder = fixture.path();
        git(
            folder,
            &["init", "--quiet", "--template=", "--initial-branch=main"],
        );
        git(folder, &["config", "user.name", "Test"]);
        git(folder, &["config", "user.email", "test@example.invalid"]);
        git(folder, &["config", "commit.gpgSign", "false"]);
        git(folder, &["commit", "--allow-empty", "-m", "Base"]);
        git(folder, &["remote", "add", "origin", "./missing"]);
        git(folder, &["config", "branch.main.remote", "origin"]);
        git(folder, &["config", "branch.main.merge", "refs/heads/main"]);
        let tracking = "refs/remotes/origin/main";
        git(folder, &["update-ref", tracking, "HEAD"]);
        let incoming = git(
            folder,
            &["commit-tree", "HEAD^{tree}", "-p", "HEAD", "-m", "Incoming"],
        );
        let (repo, _) = Repository::open(folder.to_owned(), None).unwrap();
        let config_path = folder.join(".git/config");
        let original_config = fs::read(&config_path).unwrap();
        let mut invalid_config = original_config.clone();
        invalid_config.extend(b"\n[branch \"main\"]\n\tmerge = refs/heads/\xff\n");
        fs::write(&config_path, invalid_config).unwrap();

        let history = GitHistory::default();
        platform::headless().with_assets(AppAssets).run(move |cx| {
            init(cx);
            let opened = open_review_window(history.clone(), None, cx);
            cx.spawn(async move |cx| {
                let (window, review) = opened.await.unwrap();
                review.update(cx, |view, cx| {
                    view.worktree.repo = Some(repo);
                    view.reload_remote_status(cx);
                });
                wait_for_sync(&review, cx).await;
                review.read_with(cx, |view, _| {
                    assert!(view.remote_sync.status_error.is_some());
                    assert!(view.can_fetch("origin"));
                });
                window
                    .update(cx, |_, window, cx| {
                        review.update(cx, |view, cx| {
                            view.choose_fetch_remote(window, cx);
                            assert!(view.remote_sync.is_running());
                        });
                    })
                    .unwrap();
                wait_for_sync(&review, cx).await;
                review.read_with(cx, |view, _| {
                    assert!(view.remote_sync.status_error.is_some());
                    assert!(view.remote_sync.notice.as_ref().unwrap().failure.is_some());
                });

                fs::write(config_path, original_config).unwrap();
                review.update(cx, |view, cx| view.reload_remote_status(cx));
                wait_for_sync(&review, cx).await;
                review.read_with(cx, |view, _| {
                    let status = view.remote_sync.status.as_ref().unwrap();
                    assert_eq!(status.comparison.as_ref().unwrap().behind, 0);
                });
                git(fixture.path(), &["update-ref", tracking, &incoming]);

                window
                    .update(cx, |_, window, cx| {
                        review.update(cx, |view, cx| view.choose_fetch_remote(window, cx));
                    })
                    .unwrap();
                wait_for_sync(&review, cx).await;
                review.read_with(cx, |view, _| {
                    let sync = &view.remote_sync;
                    let status = sync.status.as_ref().unwrap();
                    assert_eq!(status.comparison.as_ref().unwrap().behind, 1);
                    assert!(sync.last_fetched_at.is_none());
                    let failure = sync.notice.as_ref().unwrap().failure.unwrap();
                    assert!(history.entries().iter().any(|entry| {
                        entry.id == failure && entry.action == "Fetch" && entry.failed()
                    }));
                });
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    }

    #[test]
    fn fetch_times_follow_tracking_refs_and_dirty_pull_refreshes_changes() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path();
        let remote = root.join("remote");
        let client = root.join("client");
        fs::create_dir(&remote).unwrap();
        git(
            &remote,
            &["init", "--quiet", "--template=", "--initial-branch=main"],
        );
        git(&remote, &["config", "user.name", "Test"]);
        git(&remote, &["config", "user.email", "test@example.invalid"]);
        git(&remote, &["config", "commit.gpgSign", "false"]);
        git(&remote, &["commit", "--allow-empty", "-m", "Base"]);
        git(&remote, &["branch", "other"]);
        git(
            root,
            &["clone", "--quiet", "--template=", "remote", "client"],
        );
        git(&client, &["config", "user.name", "Test"]);
        git(&client, &["config", "user.email", "test@example.invalid"]);
        git(&client, &["config", "commit.gpgSign", "false"]);
        git(&client, &["remote", "add", "fork", "../remote"]);
        let excluded = "^refs/heads/main";
        git(
            &client,
            &["config", "--add", "remote.origin.fetch", excluded],
        );
        git(&remote, &["commit", "--allow-empty", "-m", "Incoming"]);
        let (repo, _) = Repository::open(client.clone(), None).unwrap();

        platform::headless().with_assets(AppAssets).run(move |cx| {
            init(cx);
            let opened = open_review_window(GitHistory::default(), None, cx);
            cx.spawn(async move |cx| {
                let (window, review) = opened.await.unwrap();
                review.update(cx, |view, cx| {
                    view.worktree.repo = Some(repo);
                    view.reload_remote_status(cx);
                });
                wait_for_sync(&review, cx).await;

                let fetch = |remote: &str, cx: &mut AsyncApp| {
                    window
                        .update(cx, |_, window, cx| {
                            review.update(cx, |view, cx| {
                                view.fetch_remote(remote.to_owned(), window, cx);
                                assert!(view.remote_sync.is_running());
                            });
                        })
                        .unwrap();
                };
                let fetched_at = |cx: &AsyncApp| {
                    review.read_with(cx, |view, _| {
                        let sync = &view.remote_sync;
                        let notice = sync.notice.as_ref().unwrap();
                        assert!(notice.failure.is_none(), "{}", notice.text);
                        sync.last_fetched_at
                    })
                };

                fetch("origin", cx);
                wait_for_sync(&review, cx).await;
                assert!(fetched_at(cx).is_none());
                git(
                    &client,
                    &["config", "--fixed-value", "--unset-all", "remote.origin.fetch", excluded],
                );
                fetch("origin", cx);
                wait_for_sync(&review, cx).await;
                let origin_time = fetched_at(cx).unwrap();
                fetch("fork", cx);
                wait_for_sync(&review, cx).await;
                assert_eq!(fetched_at(cx), Some(origin_time));
                git(&client, &["config", "branch.main.remote", "fork"]);
                review.update(cx, |view, cx| view.reload_remote_status(cx));
                wait_for_sync(&review, cx).await;
                assert!(fetched_at(cx).is_some());
                git(&client, &["config", "branch.main.remote", "origin"]);
                review.update(cx, |view, cx| view.reload_remote_status(cx));
                wait_for_sync(&review, cx).await;
                assert_eq!(fetched_at(cx), Some(origin_time));

                let another_tip = git(
                    &client,
                    &["commit-tree", "HEAD^{tree}", "-p", "HEAD", "-m", "Another tip"],
                );
                git(&client, &["update-ref", "refs/remotes/origin/main", &another_tip]);
                review.update(cx, |view, cx| view.reload_remote_status(cx));
                wait_for_sync(&review, cx).await;
                assert!(fetched_at(cx).is_none());

                let hook = client.join(".git/hooks/reference-transaction");
                fs::create_dir_all(hook.parent().unwrap()).unwrap();
                git(&client, &["config", "core.hooksPath", ".git/hooks"]);
                fs::write(
                    &hook,
                    "#!/bin/sh\nif [ \"$1\" = committed ] && grep -q ' refs/remotes/origin/main$'; then\n    touch added-during-pull.txt\nfi\n",
                )
                .unwrap();
                fs::set_permissions(hook, fs::Permissions::from_mode(0o700)).unwrap();
                window
                    .update(cx, |_, window, cx| {
                        review.update(cx, |view, cx| {
                            assert!(view.worktree.changes.is_empty());
                            view.pull_upstream(window, cx);
                            assert!(view.remote_sync.is_running());
                        });
                    })
                    .unwrap();
                wait_for_sync(&review, cx).await;
                review.read_with(cx, |view, _| {
                    let notice = view.remote_sync.notice.as_ref().unwrap();
                    assert!(notice.text.contains("untracked files"), "{}", notice.text);
                    assert!(notice.failure.is_some());
                    assert!(
                        view.worktree
                            .changes
                            .iter()
                            .any(|change| change.path == "added-during-pull.txt" && change.untracked)
                    );
                });
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    }
}
