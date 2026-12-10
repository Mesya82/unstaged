use std::{
    collections::HashSet,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use gpui_kit::{
    base::{Disableable as _, StyledExt as _},
    component::{
        button::{Button, ButtonVariants as _},
        theme::ActiveTheme as _,
    },
    prelude::FluentBuilder as _,
    *,
};

use super::Review;
use crate::languages;
use crate::languages::{Catalog, OfficialCatalog, OfficialStatus};

#[derive(Default)]
pub(super) struct Downloads {
    pub(super) requested: bool,
    catalog: Option<Arc<OfficialCatalog>>,
    loading: Option<Task<()>>,
    error: Option<String>,
    selected: HashSet<String>,
    pub(super) cancel: Option<Arc<AtomicBool>>,
}

impl Drop for Downloads {
    fn drop(&mut self) {
        if let Some(cancel) = &self.cancel {
            cancel.store(true, Ordering::Relaxed);
        }
    }
}

impl Downloads {
    pub(super) fn prune_selection(&mut self, installed: &Catalog) {
        let catalog = &self.catalog;
        self.selected.retain(|id| {
            catalog.as_ref().is_some_and(|catalog| {
                catalog.packs.iter().any(|pack| {
                    &pack.id == id && pack.status(installed) == OfficialStatus::Available
                })
            })
        });
    }
}

impl Review {
    pub(super) fn discover_language_packs(&mut self, cx: &mut Context<Self>) {
        let downloads = &mut self.languages.official;
        if downloads.loading.is_some() {
            return;
        }
        downloads.requested = true;
        downloads.error = None;
        downloads.loading = Some(cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async { languages::discover_packs() })
                .await;
            let _ = view.update(cx, |review, cx| {
                let downloads = &mut review.languages.official;
                downloads.loading = None;
                match result {
                    Ok(catalog) => {
                        downloads.catalog = Some(Arc::new(catalog));
                        downloads.prune_selection(&review.languages.catalog);
                    }
                    Err(error) => downloads.error = Some(error),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn download_language_packs(&mut self, cx: &mut Context<Self>) {
        if self.languages.working {
            return;
        }
        let Some(catalog) = self.languages.official.catalog.clone() else {
            return;
        };
        let selection =
            match catalog.plan(&self.languages.catalog, &self.languages.official.selected) {
                Ok(selection) if !selection.is_empty() => selection,
                Ok(_) => return,
                Err(error) => {
                    self.languages.error = Some(error);
                    cx.notify();
                    return;
                }
            };
        let cancel = Arc::new(AtomicBool::new(false));
        self.languages.official.cancel = Some(cancel.clone());
        self.change_languages(cx, move || catalog.download(&selection, &cancel));
    }

    pub(super) fn official_language_packs(&self, view: WeakEntity<Self>, cx: &App) -> Div {
        let settings = &self.languages;
        let downloads = &settings.official;
        let theme = cx.theme();
        let refresh = view.clone();
        let mut content = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().font_medium().child("Official packs"))
                    .child(
                        Button::new("refresh-official-packs")
                            .ghost()
                            .label(if downloads.error.is_some() {
                                "Retry"
                            } else {
                                "Refresh"
                            })
                            .disabled(downloads.loading.is_some() || settings.working)
                            .on_click(move |_, _, cx| {
                                let _ = refresh
                                    .update(cx, |review, cx| review.discover_language_packs(cx));
                            }),
                    ),
            )
            .when(downloads.loading.is_some(), |content| {
                content.child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child("Finding official packs…"),
                )
            })
            .children(downloads.error.iter().map(|error| {
                div()
                    .text_sm()
                    .text_color(theme.danger)
                    .child(error.clone())
            }));
        let Some(catalog) = &downloads.catalog else {
            return content;
        };
        if catalog.packs.is_empty() {
            return content.child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("No official packs available yet. You can still load local ZIPs."),
            );
        }
        content = content.child(
            div()
                .id("official-language-packs")
                .max_h(px(200.))
                .overflow_y_scroll()
                .children(catalog.packs.iter().map(|pack| {
                    let status = pack.status(&settings.catalog);
                    let available = matches!(status, OfficialStatus::Available);
                    let selected = downloads.selected.contains(&pack.id);
                    let id = pack.id.clone();
                    let view = view.clone();
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .py_2()
                        .border_b_1()
                        .border_color(theme.border)
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .min_w_0()
                                .child(div().font_medium().child(pack.name.clone()))
                                .child(div().text_sm().text_color(theme.muted_foreground).child(
                                    format!(
                                        "{} · {}",
                                        size_label(pack.size),
                                        match status {
                                            OfficialStatus::Available => "Available",
                                            OfficialStatus::Installed => "Installed",
                                            OfficialStatus::Conflict =>
                                                "Conflict: remove the existing pack first",
                                        }
                                    ),
                                )),
                        )
                        .child(
                            Button::new(SharedString::from(format!("select-official-{id}")))
                                .ghost()
                                .label(if selected && available {
                                    "Selected"
                                } else {
                                    "Select"
                                })
                                .disabled(
                                    !available || settings.working || downloads.loading.is_some(),
                                )
                                .on_click(move |_, _, cx| {
                                    let _ = view.update(cx, |review, cx| {
                                        if review.languages.working {
                                            return;
                                        }
                                        let selected = &mut review.languages.official.selected;
                                        if !selected.remove(&id) {
                                            selected.insert(id.clone());
                                        }
                                        cx.notify();
                                    });
                                }),
                        )
                })),
        );
        let plan = catalog.plan(&settings.catalog, &downloads.selected);
        match &plan {
            Ok(packs) if !packs.is_empty() => {
                content = content.child(div().text_sm().child(format!(
                        "Download: {} ({})",
                        packs
                            .iter()
                            .map(|pack| pack.name.as_str())
                            .collect::<Vec<_>>()
                            .join(", "),
                        size_label(packs.iter().map(|pack| pack.size).sum())
                    )));
                let dependencies = packs
                    .iter()
                    .filter(|pack| !downloads.selected.contains(&pack.id))
                    .map(|pack| pack.name.as_str())
                    .collect::<Vec<_>>();
                if !dependencies.is_empty() {
                    content = content.child(div().text_sm().child(format!(
                        "Required dependencies: {}",
                        dependencies.join(", ")
                    )));
                }
            }
            Err(error) => {
                content = content.child(
                    div()
                        .text_sm()
                        .text_color(theme.danger)
                        .child(error.clone()),
                )
            }
            _ => {}
        }
        let cancel = downloads.cancel.clone();
        let cancel_view = view.clone();
        content
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(format!("Save to: {}", catalog.directory.display())),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap_2()
                    .when_some(cancel, |row, cancel| {
                        row.child(div().text_sm().child(if cancel.load(Ordering::Relaxed) {
                            "Cancelling…"
                        } else {
                            "Downloading packs…"
                        }))
                        .child(
                            Button::new("cancel-pack-download")
                                .ghost()
                                .label("Cancel")
                                .disabled(cancel.load(Ordering::Relaxed))
                                .on_click(move |_, _, cx| {
                                    cancel.store(true, Ordering::Relaxed);
                                    let _ = cancel_view.update(cx, |_, cx| cx.notify());
                                }),
                        )
                    })
                    .child(
                        Button::new("download-language-packs")
                            .primary()
                            .label("Download")
                            .disabled(
                                settings.working
                                    || downloads.loading.is_some()
                                    || !plan.as_ref().is_ok_and(|packs| !packs.is_empty()),
                            )
                            .on_click(move |_, _, cx| {
                                let _ = view
                                    .update(cx, |review, cx| review.download_language_packs(cx));
                            }),
                    ),
            )
    }
}

fn size_label(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MiB", bytes as f64 / (1024. * 1024.))
    } else {
        format!("{:.1} KiB", bytes as f64 / 1024.)
    }
}
