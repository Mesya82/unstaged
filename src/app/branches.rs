use std::{collections::HashMap, sync::Arc};

use gpui_kit::{
    base::{
        Align, Disableable as _, POPUP_PRIORITY, Placement, Positioner, StyledExt as _,
        actions::Cancel,
    },
    component::{
        ActiveTheme as _, Icon, IconName, IndexPath, Sizable as _, WindowExt,
        button::{Button, ButtonVariant, ButtonVariants as _},
        command::{Command, CommandGroup, CommandItem, CommandState},
        dialog::DialogId,
        input::{Input, InputEvent, InputState},
        menu::{PopupMenu, PopupMenuItem},
        searchable_list::{SearchableListItem, SearchableVec},
        select::{Select, SelectState},
        tooltip::Tooltip,
    },
    prelude::FluentBuilder as _,
    *,
};

use crate::repository::{BranchCatalog, BranchOperation, LocalBranch, Repository};

use super::Review;

const PICKER_WIDTH: Pixels = px(516.);
const ACTIONS_WIDTH: Pixels = px(260.);

#[derive(Clone)]
struct BranchInputs {
    search: Entity<InputState>,
    name: Entity<InputState>,
    start: Entity<SelectState<SearchableVec<StartingRef>>>,
}

#[derive(Clone)]
struct StartingRef(String);

impl SearchableListItem for StartingRef {
    type Value = String;

    fn title(&self) -> SharedString {
        if let Some(name) = self.0.strip_prefix("refs/heads/") {
            format!("Local · {name}").into()
        } else if let Some(name) = self.0.strip_prefix("refs/remotes/") {
            format!("Remote · {name}").into()
        } else {
            self.0.clone().into()
        }
    }

    fn value(&self) -> &String {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::{SearchableListItem, StartingRef};

    #[test]
    fn starting_ref_labels_distinguish_local_and_remote_names() {
        let local = StartingRef("refs/heads/origin/main".into());
        let remote = StartingRef("refs/remotes/origin/main".into());
        assert_eq!(local.title().as_str(), "Local · origin/main");
        assert_eq!(remote.title().as_str(), "Remote · origin/main");
        assert_eq!(local.value(), "refs/heads/origin/main");
        assert_eq!(remote.value(), "refs/remotes/origin/main");
    }
}

#[derive(Default)]
pub(super) struct BranchPicker {
    task: Option<Task<()>>,
    catalog: Option<Arc<BranchCatalog>>,
    failure: Option<(String, Option<u64>)>,
    dialog: Option<DialogId>,
    creating: bool,
    menu: Option<(IndexPath, Entity<PopupMenu>)>,
}

impl Review {
    pub(super) fn branch_button(&self, repo: &Repository, cx: &Context<Self>) -> Button {
        let label = repo.head.label();
        Button::new("branches")
            .small()
            .self_start()
            .min_w_0()
            .max_w_full()
            .ghost()
            .icon(gpui_kit::assets::IconName::GitBranch)
            .dropdown_caret(true)
            .accessibility_label(format!("Branches · {label}"))
            .tooltip(format!("Manage branches · {label}"))
            .child(div().min_w_0().truncate().font_semibold().child(label))
            .disabled(!self.can_open_folder())
            .on_click(cx.listener(|review, _, window, cx| review.open_branches(window, cx)))
    }

    fn open_branches(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self
            .worktree
            .repo
            .clone()
            .filter(|_| self.can_open_folder())
        else {
            return;
        };
        self.branches = BranchPicker::default();
        let command = cx.new(|cx| CommandState::new(window, cx));
        let inputs = BranchInputs {
            search: cx.new(|cx| InputState::new(window, cx).placeholder("Search branches")),
            name: cx.new(|cx| InputState::new(window, cx).placeholder("Branch name")),
            start: cx.new(|cx| {
                SelectState::new(SearchableVec::new(Vec::new()), None, window, cx).searchable(true)
            }),
        };
        cx.subscribe(&inputs.search, |review, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                review.branches.menu = None;
                cx.notify();
            }
        })
        .detach();
        cx.observe(&inputs.name, |_, _, cx| cx.notify()).detach();
        cx.observe(&inputs.start, |_, _, cx| cx.notify()).detach();

        let view = cx.weak_entity();
        let start = inputs.start.clone();
        let search_focus = inputs.search.read(cx).focus_handle(cx);
        let id = window.open_dialog(cx, move |dialog, window, cx| {
            let content = view
                .read_with(cx, |review, cx| {
                    let height =
                        (window.viewport_size().height - px(196.)).clamp(px(80.), px(320.));
                    review.branch_content(&view, &inputs, &command, height, cx)
                })
                .ok();
            let owner = view.clone();
            let cancel_owner = view.clone();
            let search = inputs.search.clone();
            dialog
                .title("Branches")
                .width(PICKER_WIDTH)
                .children(content)
                .on_cancel(move |event, window, cx| {
                    if !event.is_keyboard() {
                        return true;
                    }
                    cancel_owner
                        .update(cx, |review, cx| {
                            if review.branches.creating {
                                return true;
                            }
                            if review.branches.menu.take().is_some() {
                                search.read(cx).focus_handle(cx).focus(window, cx);
                            } else if search.read(cx).value().is_empty() {
                                return true;
                            } else {
                                search.update(cx, |state, cx| {
                                    state.clean(window, cx);
                                    state.focus(window, cx);
                                });
                            }
                            cx.notify();
                            false
                        })
                        .unwrap_or(true)
                })
                .on_close(move |_, _, cx| {
                    let _ = owner.update(cx, |review, cx| {
                        review.branches = BranchPicker::default();
                        cx.notify();
                    });
                })
        });
        search_focus.focus(window, cx);
        self.branches.dialog = Some(id);
        let picker = cx.weak_entity();
        window.on_next_frame(move |window, cx| {
            let active = picker
                .read_with(cx, |review, _| review.branches.dialog == Some(id))
                .unwrap_or(false);
            if active && window.has_active_dialog(cx) && !search_focus.is_focused(window) {
                search_focus.focus(window, cx);
            }
        });
        let action = self.git_console.history.action("List branches", false);
        self.branches.task = Some(cx.spawn_in(window, async move |view, cx| {
            let (catalog, failure) = cx
                .background_executor()
                .spawn(async move {
                    let result = repo.branches(action.clone());
                    let failure = action.failure_id();
                    (result, failure)
                })
                .await;
            let _ = view.update_in(cx, |review, window, cx| {
                review.branches.task = None;
                match catalog {
                    Ok(catalog) => {
                        let refs = std::iter::once("HEAD")
                            .chain(catalog.starting_refs())
                            .map(str::to_owned)
                            .map(StartingRef)
                            .collect::<Vec<_>>();
                        start.update(cx, |select, cx| {
                            select.set_items(SearchableVec::new(refs), window, cx);
                        });
                        review.branches.catalog = Some(Arc::new(catalog));
                    }
                    Err(error) => review.branches.failure = Some((error, failure)),
                }
                cx.notify();
            });
        }));
    }

    fn branch_content(
        &self,
        view: &WeakEntity<Self>,
        inputs: &BranchInputs,
        command: &Entity<CommandState>,
        height: Pixels,
        cx: &App,
    ) -> Div {
        let theme = cx.theme();
        let content = div().flex().flex_col().gap_2().w_full();
        if let Some((error, id)) = &self.branches.failure {
            let view = view.clone();
            return content
                .child(div().text_color(theme.danger).child(error.clone()))
                .children(id.map(|id| {
                    Button::new("branch-diagnostics")
                        .link()
                        .label("View in Git Console")
                        .on_click(move |_, window, cx| {
                            window.close_dialog(cx);
                            let _ = view.update(cx, |review, cx| review.show_git_attempt(id, cx));
                        })
                }));
        }
        if self.branches.creating
            && let Some(catalog) = &self.branches.catalog
        {
            return content.child(self.branch_form(view, inputs, catalog, cx));
        }
        let search = inputs.search.clone();
        let query = search.read(cx).value();
        let can_create = self.branches.catalog.as_ref().is_some_and(|catalog| {
            !catalog.head.is_unborn() || catalog.starting_refs().next().is_some()
        });
        let command_state = command.downgrade();
        let command = Command::new(command)
            .small()
            .bordered(false)
            .searchable(false)
            .header({
                let query = query.clone();
                let command_state = command_state.clone();
                let view = view.clone();
                let inputs = inputs.clone();
                move |state, window, cx| {
                    if state.query(cx) != query {
                        let query = query.clone();
                        let command_state = command_state.clone();
                        let search = search.clone();
                        // Reset the keyboard highlight after the filtered rows are installed.
                        window.on_next_frame(move |window, cx| {
                            if search.read(cx).value() == query {
                                let _ = command_state.update(cx, |state, cx| {
                                    state.set_query(query, window, cx);
                                });
                            }
                        });
                    }
                    let view = view.clone();
                    let inputs = inputs.clone();
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .pb_2()
                        .child(
                            div().flex_1().min_w_0().child(
                                Input::new(&search)
                                    // The palette clips the input's outer focus ring.
                                    .focus_bordered(false)
                                    .when(
                                        search.read(cx).focus_handle(cx).is_focused(window),
                                        |input| input.border_color(cx.theme().muted_foreground),
                                    )
                                    .prefix(IconName::Search)
                                    .aria_label("Search branches")
                                    .cleanable(true),
                            ),
                        )
                        .child(
                            Button::new("new-branch")
                                .flex_none()
                                .label("New branch")
                                .disabled(!can_create)
                                .on_click(move |_, window, cx| {
                                    let _ = view.update(cx, |review, cx| {
                                        review.show_branch_form(&inputs, "", "HEAD", window, cx);
                                    });
                                }),
                        )
                }
            });
        let Some(catalog) = self.branches.catalog.clone() else {
            return content.child(command.empty(|_, _, cx| {
                div()
                    .px_2()
                    .py_3()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child("Reading branches…")
            }));
        };
        let filter = query.trim().to_lowercase();
        let menu_at = |section, row| {
            self.branches
                .menu
                .as_ref()
                .filter(|(path, _)| path.section == section && path.row == row)
                .map(|(_, menu)| menu.clone())
        };
        let mut locals: Vec<_> = catalog
            .locals
            .iter()
            .enumerate()
            .flat_map(|(index, branch)| {
                (0..branch.other_worktrees.len().max(1)).map(move |place| (index, place))
            })
            .collect();
        locals.sort_by_key(|&(index, _)| (!catalog.head.is_current(&catalog.locals[index]), index));
        let tracked: HashMap<_, _> = locals
            .iter()
            .rev()
            .filter_map(|&(index, _)| Some((catalog.locals[index].upstream.as_deref()?, index)))
            .collect();
        let remotes: Vec<_> = catalog
            .remotes
            .iter()
            .map(|branch| tracked.get(branch.reference.as_str()).copied())
            .collect();
        let (locals, local_items): (Vec<_>, Vec<_>) = locals
            .into_iter()
            .filter_map(|(index, place)| {
                let branch = &catalog.locals[index];
                let upstream = branch.upstream.as_deref().map(short_ref);
                let worktree = branch.other_worktrees.get(place);
                let current = catalog.head.is_current(branch);
                let worktree_name = worktree.map(|worktree| {
                    let folder = worktree
                        .directory
                        .file_name()
                        .unwrap_or(worktree.directory.as_os_str());
                    folder.to_string_lossy()
                });
                let detail = match (upstream, worktree_name.as_deref()) {
                    (Some(upstream), Some(folder)) => Some(format!("{folder} · {upstream}")),
                    (Some(upstream), None) => Some(upstream.to_owned()),
                    (None, Some(folder)) => Some(folder.to_owned()),
                    (None, None) => None,
                };
                let row = BranchRow::matching(&branch.name, detail, &filter)?;
                Some(((index, place), row, current, !current || worktree.is_some()))
            })
            .enumerate()
            .map(|(index, (target, row, current, actionable))| {
                (target, row.item(current, actionable, menu_at(0, index)))
            })
            .unzip();
        let (remotes, remote_items): (Vec<_>, Vec<_>) = catalog
            .remotes
            .iter()
            .zip(remotes)
            .enumerate()
            .filter_map(|(index, (branch, tracked))| {
                let local = tracked.map(|index| &catalog.locals[index]);
                let row = BranchRow::matching(
                    branch.label(),
                    local.map(|local| local.name.clone()),
                    &filter,
                )?;
                let actionable = !local.is_some_and(|local| {
                    catalog.head.is_current(local) && local.other_worktrees.is_empty()
                });
                Some(((index, tracked), row, actionable))
            })
            .enumerate()
            .map(|(index, (target, row, actionable))| {
                (target, row.item(false, actionable, menu_at(1, index)))
            })
            .unzip();

        let filtering = !filter.is_empty();
        let command = command
            .max_h(height)
            .group(CommandGroup::new().label("Local").items(local_items))
            .group(CommandGroup::new().label("Remote").items(remote_items))
            .on_select({
                let view = view.clone();
                let command_state = command_state.clone();
                move |path, window, cx| {
                    let active = view
                        .read_with(cx, |review, _| {
                            review.branches.menu.as_ref().map(|(path, _)| *path)
                        })
                        .ok()
                        .flatten();
                    if let Some(active) = active.filter(|active| *active != path) {
                        let _ = command_state.update(cx, |command, cx| {
                            command.set_selected_index(Some(active), window, cx);
                        });
                    }
                }
            })
            .on_confirm({
                let view = view.clone();
                let inputs = inputs.clone();
                move |path, window, cx| {
                    if inputs.search.read(cx).value() != query
                        || command_state
                            .read_with(cx, |state, cx| state.query(cx) == query)
                            .ok()
                            != Some(true)
                    {
                        return;
                    }
                    let actions = match path.section {
                        0 => locals.get(path.row).map(|&(index, place)| {
                            let name = &catalog.locals[index].name;
                            PopupMenu::build(window, cx, |menu, _, cx| {
                                local_branch_actions(
                                    branch_menu(menu, name, &inputs.search, cx),
                                    &view,
                                    &catalog,
                                    index,
                                    place,
                                    true,
                                )
                            })
                        }),
                        1 => remotes.get(path.row).map(|&(index, local)| {
                            let branch = &catalog.remotes[index];
                            PopupMenu::build(window, cx, |menu, _, cx| {
                                let menu = branch_menu(menu, branch.label(), &inputs.search, cx);
                                if let Some(local) = local {
                                    local_branch_actions(menu, &view, &catalog, local, 0, false)
                                } else {
                                    menu.item(track_branch_action(
                                        &view,
                                        &inputs,
                                        &branch.local_name,
                                        &branch.reference,
                                    ))
                                }
                            })
                        }),
                        _ => None,
                    };
                    let Some(menu) = actions else {
                        return;
                    };
                    let _ = command_state.update(cx, |command, cx| {
                        command.set_selected_index(Some(path), window, cx);
                    });
                    let _ = view.update(cx, |review, cx| {
                        review.show_branch_actions(path, menu, &inputs.search, window, cx);
                    });
                }
            })
            .empty({
                let search = inputs.search.clone();
                move |_, _, cx| {
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .px_2()
                        .py_2()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(if filtering {
                            "No matching branches"
                        } else if can_create {
                            "No branches yet"
                        } else {
                            "Make a first commit to create branches."
                        })
                        .children(filtering.then(|| {
                            let search = search.clone();
                            Button::new("clear-branch-search")
                                .small()
                                .ghost()
                                .label("Clear search")
                                .on_click(move |_, window, cx| {
                                    search.update(cx, |state, cx| {
                                        state.clean(window, cx);
                                        state.focus(window, cx);
                                    });
                                })
                        }))
                }
            });
        content
            .children(
                self.branches
                    .catalog
                    .as_ref()
                    .filter(|catalog| {
                        !catalog
                            .locals
                            .iter()
                            .any(|branch| catalog.head.is_current(branch))
                    })
                    .map(|catalog| {
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(catalog.head.label())
                    }),
            )
            .child(command)
    }

    fn show_branch_actions(
        &mut self,
        path: IndexPath,
        menu: Entity<PopupMenu>,
        search: &Entity<InputState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let search = search.read(cx).focus_handle(cx);
        cx.subscribe_in(
            &menu,
            window,
            move |review, dismissed, _: &DismissEvent, window, cx| {
                if review.branches.menu.as_ref().map(|(_, menu)| menu) == Some(&dismissed) {
                    review.branches.menu = None;
                    search.focus(window, cx);
                    cx.notify();
                }
            },
        )
        .detach();
        let focus = menu.focus_handle(cx);
        let menu_id = menu.entity_id();
        focus.focus(window, cx);
        self.branches.menu = Some((path, menu));
        let owner = cx.weak_entity();
        window.on_next_frame(move |window, cx| {
            let active = owner
                .read_with(cx, |review, _| {
                    review
                        .branches
                        .menu
                        .as_ref()
                        .is_some_and(|(_, menu)| menu.entity_id() == menu_id)
                })
                .unwrap_or(false);
            if active && focus.is_rendered(window) && !focus.is_focused(window) {
                focus.focus(window, cx);
            }
        });
        cx.notify();
    }

    fn show_branch_form(
        &mut self,
        inputs: &BranchInputs,
        name: &str,
        start: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.branches.menu = None;
        self.branches.creating = true;
        inputs.start.update(cx, |select, cx| {
            select.set_selected_value(&start.to_owned(), window, cx);
        });
        inputs.name.update(cx, |input, cx| {
            input.set_value(name.to_owned(), window, cx);
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        cx.notify();
    }

    fn branch_form(
        &self,
        view: &WeakEntity<Self>,
        inputs: &BranchInputs,
        catalog: &BranchCatalog,
        cx: &App,
    ) -> Div {
        let theme = cx.theme();
        let start = inputs
            .start
            .read(cx)
            .selected_value()
            .map_or("HEAD", String::as_str);
        let name = inputs.name.read(cx).value();
        let exists = catalog
            .locals
            .iter()
            .any(|branch| branch.name == name.as_str());
        let needs_start = catalog.head.is_unborn() && start == "HEAD";
        let back = view.clone();
        let search = inputs.search.clone();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(div().text_sm().pb_1().child("Branch name"))
                            .child(Input::new(&inputs.name).aria_label("New branch name")),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(div().text_sm().pb_1().child("Start from"))
                            .child(
                                Select::new(&inputs.start)
                                    .placeholder("HEAD")
                                    .accessibility_label("Starting ref"),
                            ),
                    ),
            )
            .children(exists.then(|| {
                div()
                    .text_sm()
                    .text_color(theme.danger)
                    .child("A local branch already has this name.")
            }))
            .children(needs_start.then(|| {
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("Choose a starting ref.")
            }))
            .children(start.strip_prefix("refs/remotes/").map(|upstream| {
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(format!("Tracks {upstream}"))
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Button::new("back-to-branches")
                            .small()
                            .ghost()
                            .label("Back")
                            .on_click(move |_, window, cx| {
                                let _ = back.update(cx, |review, cx| {
                                    review.branches.creating = false;
                                    let focus = search.read(cx).focus_handle(cx);
                                    focus.focus(window, cx);
                                    cx.notify();
                                });
                            }),
                    )
                    .child(div().flex_1())
                    .children([false, true].map(|switch| {
                        let view = view.clone();
                        let inputs = inputs.clone();
                        Button::new(if switch {
                            "create-and-switch"
                        } else {
                            "create-branch"
                        })
                        .small()
                        .when(!switch, |button| button.primary())
                        .label(if switch {
                            "Create and switch"
                        } else {
                            "Create branch"
                        })
                        .disabled(
                            name.is_empty()
                                || exists
                                || needs_start
                                || (switch && catalog.switch_blocked),
                        )
                        .on_click(move |_, window, cx| {
                            let name = inputs.name.read(cx).value().to_string();
                            let start = inputs
                                .start
                                .read(cx)
                                .selected_value()
                                .cloned()
                                .unwrap_or_else(|| "HEAD".into());
                            let _ = view.update(cx, |review, cx| {
                                review.submit_branch(
                                    BranchOperation::Create {
                                        name,
                                        start,
                                        switch,
                                    },
                                    window,
                                    cx,
                                );
                            });
                        })
                    })),
            )
    }

    fn submit_branch(
        &mut self,
        operation: BranchOperation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(catalog) = self
            .branches
            .catalog
            .clone()
            .filter(|_| self.can_open_folder())
        {
            if let Some(dialog) = self.branches.dialog {
                window.close_dialog_by_id(dialog, cx);
            }
            self.write_branch(catalog, operation, cx);
        }
    }
}

struct BranchRow {
    name: SharedString,
    label: SharedString,
    detail: Option<SharedString>,
}

impl BranchRow {
    fn matching(name: &str, detail: Option<String>, query: &str) -> Option<Self> {
        let label = SharedString::from(
            detail
                .as_ref()
                .map_or_else(|| name.to_owned(), |detail| format!("{name}  ·  {detail}")),
        );
        if !query.is_empty() && !label.to_lowercase().contains(query) {
            return None;
        }
        Some(Self {
            name: name.to_owned().into(),
            label,
            detail: detail.map(SharedString::from),
        })
    }

    fn item(self, current: bool, actionable: bool, menu: Option<Entity<PopupMenu>>) -> CommandItem {
        CommandItem::new()
            .label(self.label.clone())
            .checked(current)
            .disabled(!actionable)
            .child(move |window, cx| {
                let label = self.label.clone();
                let compact =
                    window.viewport_size().width < PICKER_WIDTH + (ACTIONS_WIDTH + px(16.)) * 2.;
                let row = div()
                    .id("branch-label")
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap_3()
                    .when(actionable, |row| row.cursor_pointer())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis_middle()
                            .child(self.name.clone()),
                    )
                    .children(self.detail.iter().cloned().map(|detail| {
                        div()
                            .max_w(relative(0.38))
                            .truncate()
                            .text_xs()
                            .child(detail)
                    }))
                    .children(actionable.then(|| {
                        Icon::new(IconName::ChevronRight)
                            .size_4()
                            .flex_none()
                            .text_color(cx.theme().muted_foreground)
                    }));
                if let Some(menu) = &menu {
                    let menu = menu.clone();
                    row.child(
                        canvas(
                            move |bounds, window, cx| {
                                // An outside press dismisses the menu before the next row can be clicked.
                                let viewport = window.viewport_size();
                                let mut backdrop = div()
                                    .w(viewport.width)
                                    .h(viewport.height)
                                    .block_mouse_except_scroll()
                                    .into_any_element();
                                backdrop.layout_as_root(viewport.into(), window, cx);
                                window.defer_draw(backdrop, Point::default(), POPUP_PRIORITY, None);

                                let mut popup = Positioner::side(bounds)
                                    .when(compact, |popup| {
                                        popup.placement(Placement::Bottom).align(Align::End)
                                    })
                                    .when(!compact, |popup| popup.placement(Placement::Right))
                                    .offset(px(14.))
                                    .margin(px(8.))
                                    .occlude()
                                    .child(menu.clone())
                                    .into_any_element();
                                popup.layout_as_root(
                                    size(AvailableSpace::MaxContent, AvailableSpace::MaxContent),
                                    window,
                                    cx,
                                );
                                // Keep the row's anchor while painting above the scroll viewport.
                                window.defer_draw(popup, Point::default(), POPUP_PRIORITY, None);
                                menu.focus_handle(cx)
                            },
                            |_, focus, window, _| {
                                // Dismiss before scrolling can remove the anchor from the list.
                                window.on_mouse_event(move |_: &ScrollEvent, phase, window, cx| {
                                    if phase == DispatchPhase::Capture {
                                        focus.dispatch_action(&Cancel, window, cx);
                                    }
                                });
                            },
                        )
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full(),
                    )
                    .into_any_element()
                } else {
                    row.tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx))
                        .into_any_element()
                }
            })
    }
}

fn branch_menu(menu: PopupMenu, name: &str, search: &Entity<InputState>, cx: &App) -> PopupMenu {
    let title: SharedString = name.to_owned().into();
    menu.action_context(search.read(cx).focus_handle(cx))
        .accessibility_label(format!("Actions for {name}"))
        .min_w(px(174.))
        .max_w(ACTIONS_WIDTH)
        .item(
            PopupMenuItem::element(move |_, cx| {
                div()
                    .flex_1()
                    .min_w_0()
                    .max_w(ACTIONS_WIDTH - px(24.))
                    .overflow_hidden()
                    .text_ellipsis_middle()
                    .whitespace_nowrap()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(title.clone())
            })
            .disabled(true)
            .accessibility_label(name.to_owned()),
        )
}

fn track_branch_action(
    view: &WeakEntity<Review>,
    inputs: &BranchInputs,
    name: &str,
    reference: &str,
) -> PopupMenuItem {
    let view = view.clone();
    let inputs = inputs.clone();
    let name = name.to_owned();
    let reference = reference.to_owned();
    PopupMenuItem::new("Track branch…").on_click(move |_, window, cx| {
        let _ = view.update(cx, |review, cx| {
            review.show_branch_form(&inputs, &name, &reference, window, cx);
        });
    })
}

fn short_ref(reference: &str) -> &str {
    reference
        .strip_prefix("refs/remotes/")
        .or_else(|| reference.strip_prefix("refs/heads/"))
        .unwrap_or(reference)
}

fn local_branch_actions(
    menu: PopupMenu,
    view: &WeakEntity<Review>,
    catalog: &BranchCatalog,
    index: usize,
    place: usize,
    local_row: bool,
) -> PopupMenu {
    let branch = &catalog.locals[index];
    if let Some(location) = branch.other_worktrees.get(place) {
        let view = view.clone();
        let location = location.clone();
        return menu.item(
            PopupMenuItem::new("Open worktree").on_click(move |_, window, cx| {
                let location = location.clone();
                window.close_dialog(cx);
                let _ = view.update(cx, |review, cx| {
                    review.open_worktree(
                        move |action| Repository::open_at(location, Some(action)),
                        cx,
                    );
                });
            }),
        );
    }
    let hint = if catalog.switch_blocked {
        "Finish the Git operation and resolve conflicts before switching branches"
    } else {
        "Compatible edits carry over when switching branches"
    };
    let switch_view = view.clone();
    let switch_branch = branch.clone();
    let switch_label = format!("Switch to {}", branch.name);
    let label: SharedString = if local_row {
        "Switch branch".into()
    } else {
        switch_label.clone().into()
    };
    let menu = menu.item(
        PopupMenuItem::element(move |_, _| {
            div()
                .id("switch-branch-label")
                .flex_1()
                .min_w_0()
                .max_w(ACTIONS_WIDTH - px(24.))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis_middle()
                .child(label.clone())
                .tooltip(move |window, cx| Tooltip::new(hint).build(window, cx))
        })
        .disabled(catalog.switch_blocked)
        .accessibility_label(switch_label)
        .on_click(move |_, window, cx| {
            let branch = switch_branch.clone();
            let _ = switch_view.update(cx, |review, cx| {
                review.submit_branch(BranchOperation::Switch(branch), window, cx);
            });
        }),
    );
    if local_row {
        menu.separator().item(delete_branch_action(
            view,
            branch,
            catalog.delete_comparison(branch),
        ))
    } else {
        menu
    }
}

fn delete_branch_action(
    view: &WeakEntity<Review>,
    branch: &LocalBranch,
    comparison: &str,
) -> PopupMenuItem {
    let view = view.clone();
    let branch = branch.clone();
    let detail = format!(
        "Git will check that commit {} is merged into {}.",
        branch.tip.get(..12).unwrap_or(&branch.tip),
        short_ref(comparison)
    );
    PopupMenuItem::new("Delete branch…")
        .danger()
        .on_click(move |_, window, _| {
            let view = view.clone();
            let branch = branch.clone();
            let detail = detail.clone();
            // Let the menu restore search focus before the alert saves it.
            window.on_next_frame(move |window, cx| {
                if view
                    .read_with(cx, |review, _| review.branches.dialog.is_none())
                    .unwrap_or(true)
                {
                    return;
                }
                window.open_alert_dialog(cx, move |alert, _, cx| {
                    let view = view.clone();
                    let branch = branch.clone();
                    alert
                        .confirm()
                        .title("Delete local branch?")
                        .description(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(
                                    div()
                                        .font_medium()
                                        .text_color(cx.theme().foreground)
                                        .child(branch.name.clone()),
                                )
                                .child(detail.clone()),
                        )
                        .ok_text("Delete")
                        .ok_variant(ButtonVariant::Danger)
                        .on_ok(move |_, window, cx| {
                            let branch = branch.clone();
                            let _ = view.update(cx, |review, cx| {
                                review.submit_branch(BranchOperation::Delete(branch), window, cx);
                            });
                            true
                        })
                });
            });
        })
}
