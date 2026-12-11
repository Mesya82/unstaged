mod store;

use gpui_kit::{
    base::{Disableable as _, StyledExt as _},
    component::{
        ActiveTheme as _, Icon, IconName,
        button::{Button, ButtonVariants as _},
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

impl Review {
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

    pub(super) fn open_folder_button(&self, cx: &Context<Self>) -> Button {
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
                let path = location.directory.to_string_lossy();
                let name = location
                    .directory
                    .file_name()
                    .map_or_else(|| path.clone(), |name| name.to_string_lossy());
                let details = match &location.distro {
                    Some(distro) => format!("WSL · {distro} · {path}"),
                    None => path.into_owned(),
                };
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
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(div().truncate().font_medium().child(name.to_string()))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child(details),
                                    ),
                            )
                            .on_click(cx.listener(move |view, _, _, cx| {
                                let location = open.clone();
                                view.open_worktree(
                                    move |action| Repository::open_at(location, Some(action)),
                                    cx,
                                );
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
