mod branches;
mod changes_view;
mod comments;
mod commit;
mod comparison;
mod diff;
mod git_console;
mod history;
mod language_settings;
mod navigation;
mod push;
mod recent_folders;
mod remote_sync;
mod sidebar_width;
mod stashes;
mod view;
mod worktree;

use std::{borrow::Cow, path::PathBuf, process::Command, sync::mpsc};

use gpui_kit::*;

use crate::repository::{GitAction, GitHistory, Repository};

use self::{
    branches::BranchPicker,
    changes_view::ChangesSidebar,
    comments::ReviewNotes,
    commit::CommitView,
    diff::DiffPane,
    git_console::GitConsole,
    language_settings::LanguageSettings,
    navigation::Navigation,
    push::PushView,
    recent_folders::RecentFolders,
    remote_sync::RemoteSync,
    worktree::{Worktree, WorktreeScan},
};

const APP_TITLE: &str = "Unstaged";

assets::icon_assets!(
    ReviewIcons,
    [
        AppWindow,
        ArrowDownToLine,
        ArrowUpFromLine,
        CircleDot,
        CodeXml,
        MessageSquareText,
        CloudDownload,
        GitBranch
    ]
);

struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        match ReviewIcons.load(path)? {
            Some(icon) => Ok(Some(icon)),
            None => assets::Assets.load(path),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut entries = assets::Assets.list(path)?;
        entries.extend(ReviewIcons.list(path)?);
        Ok(entries)
    }
}

#[derive(Default)]
struct Review {
    worktree: Worktree,
    recent: RecentFolders,
    diff: DiffPane,
    navigation: Navigation,
    sidebar: ChangesSidebar,
    languages: LanguageSettings,
    notes: ReviewNotes,
    git_console: GitConsole,
    branches: BranchPicker,
    commit: CommitView,
    push: PushView,
    comparison: comparison::Comparison,
    history: Option<history::History>,
    stashes: Option<stashes::Stashes>,
    remote_sync: RemoteSync,
}

impl Review {
    fn new(
        history: GitHistory,
        startup: Option<(mpsc::Receiver<WorktreeScan>, GitAction)>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut review = Self::default();
        review.git_console.history = history;
        review.load_recent_folders(cx);
        review.load_languages(cx);
        if let Some((startup, action)) = startup {
            review.load_worktree(
                move || startup.recv().map_err(|error| error.to_string())?,
                action,
                None,
                true,
                cx,
            );
        }
        Self::watch_displayed_file(cx);
        review
    }

    fn open_new_window(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async {
                    let mut child = Command::new(std::env::current_exe()?).spawn()?;
                    std::thread::spawn(move || {
                        let _ = child.wait();
                    });
                    Ok::<(), std::io::Error>(())
                })
                .await;
            if let Err(error) = result {
                let _ = view.update(cx, |view, cx| {
                    view.show_error(format!("Could not open a new window. {error}"));
                    cx.notify();
                });
            }
        })
        .detach();
    }
}

pub(crate) fn run(path: Option<PathBuf>) {
    let history = GitHistory::default();
    let startup = path.map(|path| {
        let (sender, receiver) = mpsc::sync_channel(1);
        let action = history.action("Open folder", false);
        let worker_action = action.clone();
        std::thread::spawn(move || {
            let _ = sender.send(Repository::open(path, Some(worker_action)));
        });
        (receiver, action)
    });
    application().with_assets(AppAssets).run(move |cx| {
        init(cx);
        open_review_window(history, startup, cx).detach_and_log_err(cx);
    });
}

fn open_review_window(
    history: GitHistory,
    startup: Option<(mpsc::Receiver<WorktreeScan>, GitAction)>,
    cx: &mut App,
) -> Task<anyhow::Result<(AnyWindowHandle, Entity<Review>)>> {
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(1120.), px(760.)),
            cx,
        ))),
        window_min_size: Some(size(px(440.), px(300.))),
        #[cfg(target_os = "linux")]
        window_decorations: Some(WindowDecorations::Client),
        #[cfg(target_os = "linux")]
        window_background: WindowBackgroundAppearance::Transparent,
        ..component::TitleBar::window_options()
    };
    open_window(options, cx, move |window, cx| {
        window.set_window_title(APP_TITLE);
        let review = cx.new(|cx| {
            cx.observe_window_activation(window, |view: &mut Review, window, cx| {
                if window.is_window_active()
                    && view.worktree.repo.is_some()
                    && !view.worktree.is_scanning()
                {
                    view.load_recent_folders(cx);
                }
            })
            .detach();
            Review::new(history, startup, cx)
        });
        let mut previous_directory = None;
        window
            .observe(&review, cx, move |review, window, cx| {
                let directory = review
                    .read(cx)
                    .worktree
                    .repo
                    .as_ref()
                    .map(|repo| &repo.directory);
                if directory == previous_directory.as_ref() {
                    return;
                }
                previous_directory = directory.cloned();
                let title = directory.map_or_else(
                    || APP_TITLE.to_owned(),
                    |path| format!("{} - {APP_TITLE}", recent_folders::folder_name(path)),
                );
                window.set_window_title(&title);
            })
            .detach();
        review
    })
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::{AppAssets, open_review_window};
    use crate::repository::{GitHistory, Repository};
    use gpui_kit::{AsyncApp, init, platform};
    use std::process::Command;

    #[test]
    fn window_title_follows_the_open_worktree() {
        let fixture = tempfile::tempdir().unwrap();
        let folder = fixture.path().join("Démo repo");
        assert!(
            Command::new("git")
                .args(["init", "--quiet", "--template="])
                .arg(&folder)
                .status()
                .unwrap()
                .success()
        );
        let subfolder = folder.join("nested");
        std::fs::create_dir(&subfolder).unwrap();
        let (repo, _) = Repository::open(subfolder, None).unwrap();

        platform::headless().with_assets(AppAssets).run(move |cx| {
            init(cx);
            let opened = open_review_window(GitHistory::default(), None, cx);
            cx.spawn(async move |cx| {
                let (window, review) = opened.await.unwrap();
                let title = |cx: &mut AsyncApp| {
                    window
                        .update(cx, |_, window, _| window.window_title())
                        .unwrap()
                };
                assert_eq!(title(cx), "Unstaged");

                review.update(cx, |view, cx| {
                    view.worktree.repo = Some(repo);
                    cx.notify();
                });
                assert_eq!(title(cx), "Démo repo - Unstaged");

                review.update(cx, |view, cx| {
                    view.worktree.repo = None;
                    cx.notify();
                });
                assert_eq!(title(cx), "Unstaged");
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    }
}
