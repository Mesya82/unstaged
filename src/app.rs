mod changes_view;
mod comments;
mod diff;
mod language_settings;
mod navigation;
mod recent_folders;
mod view;
mod worktree;

use std::{path::PathBuf, sync::mpsc};

use gpui_kit::*;

use crate::repository::Repository;

use self::{
    changes_view::ChangesSidebar,
    comments::ReviewNotes,
    diff::DiffPane,
    language_settings::LanguageSettings,
    navigation::Navigation,
    recent_folders::RecentFolders,
    worktree::{Worktree, WorktreeScan},
};

#[derive(Default)]
struct Review {
    worktree: Worktree,
    recent: RecentFolders,
    diff: DiffPane,
    navigation: Navigation,
    sidebar: ChangesSidebar,
    languages: LanguageSettings,
    notes: ReviewNotes,
}

impl Review {
    fn new(startup: Option<mpsc::Receiver<WorktreeScan>>, cx: &mut Context<Self>) -> Self {
        let mut review = Self::default();
        review.load_recent_folders(cx);
        review.load_languages(cx);
        if let Some(startup) = startup {
            review.load_worktree(
                move || startup.recv().map_err(|error| error.to_string())?,
                None,
                true,
                cx,
            );
        }
        Self::watch_displayed_file(cx);
        review
    }
}

pub(crate) fn run(path: Option<PathBuf>) {
    let startup = path.map(|path| {
        let (sender, receiver) = mpsc::sync_channel(1);
        std::thread::spawn(move || {
            let _ = sender.send(Repository::open(path));
        });
        receiver
    });
    application().with_assets(assets::Assets).run(move |cx| {
        init(cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(1120.), px(760.)),
                cx,
            ))),
            ..Default::default()
        };
        open_window(options, cx, move |_, cx| {
            cx.new(|cx| Review::new(startup, cx))
        })
        .detach_and_log_err(cx);
    });
}
