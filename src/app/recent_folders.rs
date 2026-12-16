mod store;

use gpui_kit::{
    base::{Disableable as _, StyledExt as _},
    component::{
        ActiveTheme as _, Icon, IconName,
        button::{Button, ButtonVariants as _, DropdownButton},
        menu::PopupMenuItem,
        tooltip::Tooltip,
    },
    *,
};

use crate::repository::{Repository, Result, WorktreeLocation};

use super::Review;

pub(super) use store::remember;

#[derive(Default)]
pub(super) struct RecentFolders {
    entries: Vec<WorktreeLocation>,
    error: Option<String>,
    task: Option<Task<()>>,
    removing: bool,
}

impl RecentFolders {
    pub(super) fn is_removing(&self) -> bool {
        self.removing
    }

    pub(super) fn apply(&mut self, result: Result<Vec<WorktreeLocation>>) {
        self.task = None;
        self.removing = false;
        self.error = match result {
            Ok(entries) => {
                self.entries = entries;
                None
            }
            Err(error) => Some(error),
        };
    }
}

fn folder_name(location: &WorktreeLocation) -> String {
    let path = &location.directory;
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

fn folder_labels(location: &WorktreeLocation) -> (String, String) {
    let path = location.directory.to_string_lossy();
    let details = match &location.distro {
        Some(distro) => format!("WSL · {distro} · {path}"),
        None => path.into_owned(),
    };

    (folder_name(location), details)
}

fn folder_text(name: String, details: String, cx: &App) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .child(div().truncate().font_medium().child(name))
        .child(
            div()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis_middle()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(details),
        )
}

impl Review {
    fn open_recent(&mut self, location: WorktreeLocation, cx: &mut Context<Self>) {
        let name = folder_name(&location);
        self.open_worktree(
            move |action| {
                Repository::open_at(location, Some(action))
                    .map_err(|error| format!("Could not open “{name}”. {error}"))
            },
            cx,
        );
    }

    pub(super) fn folder_actions(&self, cx: &Context<Self>) -> DropdownButton {
        let view = cx.weak_entity();
        DropdownButton::new("folder-actions")
            .button(self.open_folder_button(cx))
            .menu_accessibility_label("Recent folders")
            .disabled(!self.can_open_folder())
            .dropdown_menu_with_anchor(Anchor::TopLeft, move |menu, window, cx| {
                let Some(review) = view.upgrade() else {
                    return menu;
                };
                let review = review.read(cx);
                let width = px(460.)
                    .min(window.viewport_size().width - px(32.))
                    .max(px(64.));
                let mut menu = menu
                    .min_w(width)
                    .max_w(width)
                    .scrollable(true)
                    .label("Recent folders");
                if let Some(error) = &review.recent.error {
                    menu = menu.label(error.clone());
                }
                if review.recent.entries.is_empty() {
                    return menu.label("No recent folders");
                }
                let current = review.worktree.repo.as_ref().map(Repository::location);
                for (index, location) in review.recent.entries.iter().enumerate() {
                    let (name, details) = folder_labels(location);
                    let is_current = current.as_ref() == Some(location);
                    let name = if is_current {
                        format!("{name} · Current")
                    } else {
                        name
                    };
                    let label = format!("{name} · {details}");
                    let view = view.clone();
                    let location = location.clone();
                    menu = menu.item(
                        PopupMenuItem::element(move |_, cx| {
                            let path = details.clone();
                            folder_text(name.clone(), details.clone(), cx)
                                .id(("recent-folder-path", index))
                                .py_1()
                                .max_w(width - px(32.))
                                .tooltip(move |window, cx| {
                                    Tooltip::new(path.clone()).build(window, cx)
                                })
                        })
                        .accessibility_label(label)
                        .disabled(is_current)
                        .on_click(move |_, _, cx| {
                            let _ =
                                view.update(cx, |view, cx| view.open_recent(location.clone(), cx));
                        }),
                    );
                }
                menu
            })
    }

    pub(super) fn load_recent_folders(&mut self, cx: &mut Context<Self>) {
        self.read_recent_folders(store::load, cx);
    }

    fn remove_recent_folder(&mut self, location: WorktreeLocation, cx: &mut Context<Self>) {
        if !self.can_open_folder() {
            return;
        }
        self.worktree.message = None;
        self.worktree.git_failure = None;
        self.recent.removing = true;
        self.read_recent_folders(move || store::remove(location), cx);
        cx.notify();
    }

    fn read_recent_folders(
        &mut self,
        read: impl FnOnce() -> Result<Vec<WorktreeLocation>> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        self.recent.task = Some(cx.spawn(async move |view, cx| {
            let result = cx.background_executor().spawn(async move { read() }).await;
            let _ = view.update(cx, |view, cx| {
                view.recent.apply(result);
                cx.notify();
            });
        }));
    }

    fn open_folder_button(&self, cx: &Context<Self>) -> Button {
        Button::new("open-folder")
            .label("Open folder")
            .disabled(!self.can_open_folder())
            .on_click(cx.listener(|view, _, _, cx| view.choose_folder(cx)))
    }

    pub(super) fn recent_folders_view(&self, cx: &Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let status = if self.worktree.is_scanning() {
            Some("Opening worktree…")
        } else {
            self.worktree.message.as_deref()
        };
        let rows = self
            .recent
            .entries
            .iter()
            .enumerate()
            .map(|(index, location)| {
                let (name, details) = folder_labels(location);
                let open = location.clone();
                let remove = location.clone();
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        Button::new(("open-recent", index))
                            .ghost()
                            .h(px(52.))
                            .flex_1()
                            .min_w_0()
                            .accessibility_label(format!("Open {name}"))
                            .tooltip(details.clone())
                            .disabled(!self.can_open_folder())
                            .child(Icon::new(IconName::Folder).text_color(theme.muted_foreground))
                            .child(folder_text(name.clone(), details, cx))
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.open_recent(open.clone(), cx);
                            })),
                    )
                    .child(
                        Button::new(("remove-recent", index))
                            .ghost()
                            .icon(IconName::Close)
                            .accessibility_label(format!("Remove {name} from recent"))
                            .tooltip("Remove from recent")
                            .disabled(!self.can_open_folder())
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.remove_recent_folder(remove.clone(), cx);
                            })),
                    )
            });

        div()
            .id("recent-folders")
            .size_full()
            .overflow_y_scroll()
            .flex()
            .justify_center()
            .p_6()
            .child(
                div()
                    .w_full()
                    .max_w(px(680.))
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(div().text_xl().font_semibold().child("Recent folders"))
                            .child(self.open_folder_button(cx).primary()),
                    )
                    .children(status.map(|message| {
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_x_2()
                            .text_sm()
                            .text_color(if self.worktree.git_failure.is_some() {
                                theme.foreground
                            } else {
                                theme.muted_foreground
                            })
                            .child(div().max_w_full().child(message.to_owned()))
                            .children(self.git_failure_link(cx))
                    }))
                    .children(self.recent.error.as_ref().map(|message| {
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(message.clone())
                    }))
                    .children(
                        (self.recent.entries.is_empty() && self.recent.task.is_none()).then(|| {
                            div()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child("No recent folders")
                        }),
                    )
                    .children((!self.recent.entries.is_empty()).then(|| {
                        div()
                            .rounded_md()
                            .border_1()
                            .border_color(theme.border)
                            .p_1()
                            .children(rows)
                    })),
            )
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::{Review, WorktreeLocation, store};
    use crate::{
        app::{AppAssets, open_review_window},
        repository::GitHistory,
    };
    use gpui_kit::{AsyncApp, Entity, init, platform};
    use std::{process::Command, time::Duration};

    async fn wait_for_open(review: &Entity<Review>, cx: &mut AsyncApp) {
        for _ in 0..500 {
            if review.read_with(cx, |view, _| !view.worktree.is_scanning()) {
                return;
            }
            cx.background_executor()
                .timer(Duration::from_millis(10))
                .await;
        }
        panic!("Folder did not finish opening");
    }

    #[test]
    fn failed_switch_keeps_history_and_retry_opens_changes() {
        // Isolate the real recent-folder store without changing the environment of parallel tests.
        let temp = tempfile::tempdir().unwrap();
        if std::env::var_os("UNSTAGED_SWITCH_TEST").is_none() {
            let status = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", std::thread::current().name().unwrap()])
                .env("UNSTAGED_SWITCH_TEST", "1")
                .env("XDG_DATA_HOME", temp.path())
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        let folder = |name| WorktreeLocation {
            directory: temp.path().join(name),
            distro: None,
        };
        let a = folder("a");
        let b = folder("b");
        let missing = folder("missing");
        for item in [&a, &b] {
            assert!(
                Command::new("git")
                    .args(["init", "--quiet", "--template="])
                    .arg(&item.directory)
                    .status()
                    .unwrap()
                    .success()
            );
        }
        store::remember(b.clone()).unwrap();
        store::remember(missing.clone()).unwrap();
        platform::headless().with_assets(AppAssets).run(move |cx| {
            init(cx);
            let opened = open_review_window(GitHistory::default(), None, cx);
            cx.spawn(async move |cx| {
                let (window, review) = opened.await.unwrap();
                review.update(cx, |view, cx| view.open_recent(a.clone(), cx));
                wait_for_open(&review, cx).await;
                window
                    .update(cx, |_, window, cx| {
                        review.update(cx, |view, cx| view.open_history(window, cx));
                    })
                    .unwrap();
                let before = store::load().unwrap();
                assert_eq!(before, [a.clone(), missing.clone(), b.clone()]);
                let menu_keys = |keys: &[&'static str], cx: &mut AsyncApp| {
                    window
                        .update(cx, |_, window, cx| {
                            window.draw(cx).clear(cx);
                            window.blur(cx);
                            window.focus_next(cx);
                            window.focus_next(cx);
                        })
                        .unwrap();
                    for key in keys {
                        window
                            .update(cx, |_, window, cx| {
                                window.draw(cx).clear(cx);
                                assert!(
                                    window.dispatch_keystroke(
                                        gpui_kit::Keystroke::parse(key).unwrap(),
                                        cx
                                    ),
                                    "{key}"
                                );
                            })
                            .unwrap();
                    }
                };
                menu_keys(&["enter", "down", "escape"], cx);
                review.read_with(cx, |view, _| {
                    assert!(view.can_open_folder());
                    assert!(view.worktree.open_error.is_none());
                    assert!(view.history.is_some());
                });
                menu_keys(&["enter", "down", "enter"], cx);
                wait_for_open(&review, cx).await;
                review.read_with(cx, |view, _| {
                    assert_eq!(view.worktree.repo.as_ref().unwrap().location(), a);
                    assert!(view.history.is_some());
                    assert!(
                        view.worktree
                            .open_error
                            .as_ref()
                            .unwrap()
                            .0
                            .contains("missing")
                    );
                    assert_eq!(view.recent.entries, before);
                    assert!(view.can_open_folder());
                });
                assert_eq!(store::load().unwrap(), before);
                menu_keys(&["enter", "down", "down", "enter"], cx);
                wait_for_open(&review, cx).await;
                review.read_with(cx, |view, _| {
                    assert_eq!(view.worktree.repo.as_ref().unwrap().location(), b);
                    assert!(view.history.is_none());
                    assert!(view.worktree.open_error.is_none());
                    assert_eq!(view.recent.entries[0], b);
                });
                assert_eq!(store::load().unwrap()[0], b);
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    }
}
