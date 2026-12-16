mod official;

use std::sync::Arc;

use gpui_kit::{
    base::{Disableable as _, StyledExt as _},
    component::{
        WindowExt as _,
        button::{Button, ButtonVariant, ButtonVariants as _},
        theme::ActiveTheme as _,
    },
    prelude::FluentBuilder as _,
    *,
};

use crate::{
    languages::{self, Catalog},
    repository::Result,
};

use super::{
    Review,
    diff::{DiffSnapshot, highlight},
};

#[derive(Default)]
pub(super) struct LanguageSettings {
    pub(super) catalog: Arc<Catalog>,
    pub(super) working: bool,
    error: Option<String>,
    operation: Option<Task<()>>,
    rehighlighting: Option<Task<()>>,
    official: official::Downloads,
}

impl Review {
    pub(super) fn load_languages(&mut self, cx: &mut Context<Self>) {
        self.change_languages(cx, languages::load);
    }

    fn change_languages(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce() -> Result<Catalog> + Send + 'static,
    ) {
        if self.languages.working {
            return;
        }
        self.languages.working = true;
        self.languages.error = None;
        cx.notify();
        self.languages.operation = Some(cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { change() })
                .await;
            let _ = view.update(cx, |view, cx| {
                view.languages.working = false;
                view.languages.operation = None;
                view.languages.official.cancel = None;
                match result {
                    Ok(catalog) => view.apply_languages(catalog, cx),
                    Err(error) => view.languages.error = Some(error),
                }
                cx.notify();
            });
        }));
    }

    fn apply_languages(&mut self, mut catalog: Catalog, cx: &mut Context<Self>) {
        let changed = catalog.advance_generation(&self.languages.catalog);
        let catalog = Arc::new(catalog);
        self.languages.official.prune_selection(&catalog);
        self.languages.catalog = catalog.clone();
        if !changed {
            return;
        }
        self.languages.rehighlighting = None;
        self.revoke_navigation();
        self.reload_commit_diff(cx);
        self.reload_comparison(cx);
        self.diff.clear_hunk_position();
        self.diff.cache.clear();
        self.navigation.jump = None;
        self.diff.loading = None;
        if let Some(index) = self.diff.pending {
            self.request_file(index, cx);
        }
        let Some(repo) = self.worktree.repo.clone() else {
            return;
        };
        let current = self.diff.current.clone();
        let source = self.navigation.source.as_ref().map(|source| {
            (
                source.view.clone(),
                source.position.clone(),
                source.view.read(cx).files().to_vec(),
            )
        });
        if current.is_none() && source.is_none() {
            return;
        }
        self.languages.rehighlighting = Some(cx.spawn(async move |view, cx| {
            let generation = catalog.generation;
            let (current, source) = cx
                .background_executor()
                .spawn(async move {
                    let configure = |files: Vec<_>| {
                        files
                            .into_iter()
                            .map(|file| highlight(file, &repo, &catalog))
                            .collect::<Vec<_>>()
                    };
                    let current = current.map(|file| {
                        let snapshot = DiffSnapshot {
                            files: configure(file.snapshot.files.clone()),
                            hunks: file.snapshot.hunks.clone(),
                            revision: file.snapshot.revision.clone(),
                            cost: file.snapshot.cost,
                        };
                        (file.view, Arc::new(snapshot))
                    });
                    let source =
                        source.map(|(view, position, files)| (view, position, configure(files)));
                    (current, source)
                })
                .await;
            let _ = view.update(cx, |review, cx| {
                if review.languages.catalog.generation != generation {
                    return;
                }
                if let Some((view, snapshot)) = current
                    && let Some(file) = review
                        .diff
                        .current
                        .as_mut()
                        .filter(|file| file.view == view)
                {
                    view.update(cx, |diff, cx| diff.set_files(snapshot.files.clone(), cx));
                    file.snapshot = snapshot;
                }
                if let Some((view, position, files)) = source
                    && review
                        .navigation
                        .source
                        .as_ref()
                        .is_some_and(|source| source.view == view)
                {
                    view.update(cx, |diff, cx| {
                        diff.set_files(files, cx);
                        diff.scroll_to_line(position, cx);
                    });
                }
                review.languages.rehighlighting = None;
                cx.notify();
            });
        }));
    }

    pub(super) fn language_button(&self, cx: &Context<Self>) -> Button {
        Button::new("language-settings")
            .ghost()
            .label("Languages")
            .on_click(cx.listener(|review, _, window, cx| {
                if !review.languages.official.requested {
                    review.discover_language_packs(cx);
                }
                let view = cx.weak_entity();
                window.open_dialog(cx, move |dialog, _, cx| {
                    let content = view
                        .read_with(cx, |review, cx| {
                            review.language_settings_content(view.clone(), cx)
                        })
                        .ok();
                    dialog
                        .title("Language packs")
                        .max_w(px(600.))
                        .children(content)
                });
            }))
    }

    fn language_settings_content(&self, view: WeakEntity<Self>, cx: &App) -> Div {
        let theme = cx.theme();
        let settings = &self.languages;
        let catalog = &settings.catalog;
        let reload = view.clone();
        let stop = view.clone();
        div().flex().flex_col().gap_3()
            .child(div().text_sm().text_color(theme.muted_foreground)
                .child(if catalog.portable {
                    "Unstaged reads ZIPs from the language-packs folder beside the app. Add or remove trusted ZIPs there, then reload."
                } else {
                    "Install trusted ZIPs here, or put them in a language-packs folder beside the app and reload."
                }))
            .child(self.official_language_packs(view.clone(), cx))
            .child(div().font_medium().child("Installed packs"))
            .child(div().id("installed-languages").max_h(px(160.)).overflow_y_scroll()
                .children((catalog.installed().len() == 0).then(|| {
                    div().p_3().text_sm().rounded(theme.radius).bg(theme.muted).child(if settings.working {
                        "Checking language packs…"
                    } else {
                        "No language packs loaded"
                    })
                }))
                .children(catalog.installed().map(|(id, name)| {
                    let id = id.to_owned();
                    let name = name.to_owned();
                    let view = view.clone();
                    div().flex().items_center().justify_between().gap_3().py_2()
                        .border_b_1().border_color(theme.border)
                        .child(div().min_w_0().truncate().font_medium().child(name.clone()))
                        .when(!catalog.portable, |row| row.child(Button::new(SharedString::from(format!("remove-language-{id}")))
                            .ghost().label("Remove").disabled(settings.working)
                            .on_click(move |_, window, cx| {
                                let id = id.clone();
                                let view = view.clone();
                                let name = name.clone();
                                window.open_alert_dialog(cx, move |alert, _, _| {
                                    let id = id.clone();
                                    let view = view.clone();
                                    alert.confirm().title(format!("Remove {name}?")).ok_text("Remove")
                                        .ok_variant(ButtonVariant::Danger).on_ok(move |_, _, cx| {
                                            let id = id.clone();
                                            let _ = view.update(cx, |review, cx| {
                                                review.change_languages(cx, move || languages::remove(&id));
                                            });
                                            true
                                        })
                                });
                            })))
                })))
            .children(settings.error.iter().chain(&catalog.problems).map(|error| {
                div().text_sm().text_color(theme.danger).child(error.clone())
            }))
            .child(div().flex().justify_end().gap_2()
                .when(self.navigation_enabled(), |actions| actions.child(
                    Button::new("disable-navigation").ghost().label("Disable navigation")
                        .on_click(move |_, _, cx| {
                            let _ = stop.update(cx, |review, cx| {
                                review.revoke_navigation();
                                cx.notify();
                            });
                        }),
                ))
                .child(Button::new("reload-languages")
                    .with_variant(if catalog.portable { ButtonVariant::Primary } else { ButtonVariant::Ghost })
                    .label("Reload packs").disabled(settings.working)
                    .on_click(move |_, _, cx| {
                        let _ = reload.update(cx, |review, cx| review.load_languages(cx));
                    }))
                .when(!catalog.portable, |actions| actions.child(
                    Button::new("install-language").ghost().label("Install local ZIPs…")
                        .disabled(settings.working).on_click(move |_, _, cx| {
                            let _ = view.update(cx, |review, cx| review.choose_language_pack(cx));
                        }),
                )))
    }

    fn choose_language_pack(&mut self, cx: &mut Context<Self>) {
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Install language packs".into()),
        });
        cx.spawn(async move |view, cx| {
            let selection = picker.await;
            let _ = view.update(cx, |review, cx| match selection {
                Ok(Ok(Some(paths))) if !paths.is_empty() => {
                    review.change_languages(cx, move || languages::install(&paths));
                }
                Ok(Err(error)) => {
                    review.languages.error =
                        Some(format!("Could not open the file picker. {error}"));
                    cx.notify();
                }
                _ => {}
            });
        })
        .detach();
    }
}
