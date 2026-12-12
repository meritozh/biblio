//! The import dialog (v0.10.0's `ProcessingPipelineDialog` and
//! `ProcessingPipelineParts`) and its minimized pill.
//!
//! v0.10.0 opened the dialog with `modal={false}`: no dimmed layer, and
//! the page behind it stays usable (Add more files, drop them, scroll),
//! while presses outside and Escape do not close it. It is drawn here as a
//! panel over the page, not as a modal `dialog()`.

use super::{
    ImportController,
    duplicate_warning::{NewSide, duplicate_warning},
    state::{FileItem, TabKey, status},
    vndb_panel::vndb_panel,
};
use crate::components::{MetadataFormProps, metadata_form, suggested_tag_chip};
use crate::model::category_schema::{
    CategorySchema, default_schema, folder_schema, schema_for_category_id, schema_for_path,
    schema_has_step,
};
use crate::ui::{self, BadgeVariant, BtnSize, Icon, Variant};
use biblio_core::commands::author::FALLBACK_AUTHOR_NAME;
use nsh_base::{button, tab, tabs, theme};
use nsh_core::prelude::*;
use std::rc::Rc;

impl ImportController {
    /// The schema an item's form and duplicate panel use: the picked
    /// category's, else the path's, else comic for a folder and the
    /// default otherwise.
    fn resolved_schema(self, item: &FileItem) -> CategorySchema {
        match item.form_values.category_id {
            Some(id) => self
                .actions
                .categories
                .with(|c| schema_for_category_id(Some(id), c)),
            None => schema_for_path(Some(&item.path)).unwrap_or_else(|| {
                if item.source_is_directory() {
                    folder_schema()
                } else {
                    default_schema()
                }
            }),
        }
    }

    /// The dialog, the minimized pill, and nothing while closed. Place it
    /// as the last child of the page's root, which must fill the page: it
    /// covers the page without taking its presses.
    pub fn overlays(self) -> impl IntoElement {
        let open = self.open;
        let minimized = self.minimized;
        view()
            .absolute()
            .inset_0()
            .pointer_events(PointerEvents::BoxNone)
            .child(when(
                move || open.get() && !minimized.get(),
                move || self.dialog_panel(),
            ))
            .child(when(
                move || open.get() && minimized.get(),
                move || self.minimized_pill(),
            ))
    }

    fn dialog_panel(self) -> View {
        let counts = self.counts;
        let importing = self.importing;
        let analyzing = move || counts.get().processing > 0;
        view()
            .flex_1()
            .items_center()
            .justify_center()
            .p_6()
            .pointer_events(PointerEvents::BoxNone)
            .child(
                view()
                    .role(AccessibilityRole::Dialog)
                    .label("Import")
                    .w_full()
                    .max_w(px(768.0))
                    .max_h(percentage(0.9))
                    .bg(move || theme().background)
                    .text_color(move || theme().foreground)
                    .rounded_2xl()
                    .border_1()
                    .border_color(move || theme().border)
                    .shadow_lg()
                    .p_6()
                    .gap_4()
                    .on_press(|| {})
                    .child(
                        view()
                            .flex_row()
                            .items_baseline()
                            .gap_3()
                            .pr(px(80.0))
                            .child(ui::modal_title("Import"))
                            .child(
                                ui::mono_label(move || {
                                    let n = counts.get().total;
                                    format!("- {n} {}", if n == 1 { "file" } else { "files" })
                                })
                                .text_color(move || theme().muted_foreground),
                            ),
                    )
                    .child(when(analyzing, move || self.analyzing_row()))
                    .child(self.tab_row())
                    // Sized by its rows and shrunk to the panel's 90% cap: a
                    // zero flex basis (`flex_1`) would collapse the list, as
                    // the panel's height comes from its content.
                    .child(
                        view()
                            .flex_shrink(1.0)
                            .min_h(px(0.0))
                            .child(self.tab_panel(TabKey::Review, || "No files need review."))
                            .child(self.tab_panel(TabKey::Ready, move || {
                                if counts.get().processing > 0 {
                                    "Waiting for analysis to finish..."
                                } else {
                                    "No files are ready yet."
                                }
                            }))
                            .child(self.tab_panel(TabKey::Failed, || "Nothing failed.")),
                    )
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(
                                ui::mono_label(move || counts.get().summary())
                                    .text_color(move || theme().muted_foreground),
                            )
                            .child(
                                view()
                                    .flex_row()
                                    .gap_2()
                                    .child(
                                        ui::btn(Variant::Outline, BtnSize::Default)
                                            .on_press(move || {
                                                if counts.get_untracked().processing > 0 {
                                                    self.cancel_analysis();
                                                } else {
                                                    self.close();
                                                }
                                            })
                                            .child(ui::btn_label(
                                                move || {
                                                    if analyzing() { "Cancel" } else { "Close" }
                                                },
                                                BtnSize::Default,
                                            )),
                                    )
                                    .child(
                                        ui::btn(Variant::Default, BtnSize::Default)
                                            .disabled(move || {
                                                counts.get().import_disabled(importing.get())
                                            })
                                            .on_press(move || self.import())
                                            .child(when(importing, || ui::spinner()))
                                            .child(ui::btn_label(
                                                move || counts.get().import_label(importing.get()),
                                                BtnSize::Default,
                                            )),
                                    ),
                            ),
                    )
                    // Over the title row, as the last children.
                    .child(
                        view()
                            .absolute()
                            .top_4()
                            .right(px(56.0))
                            .tooltip(ui::hint("Minimize - analysis keeps running"))
                            .child(
                                ui::btn(Variant::Outline, BtnSize::Icon)
                                    .size_8()
                                    .accessibility_label("Minimize import dialog")
                                    .on_press(move || self.minimize())
                                    .child(ui::icon(Icon::Minus)),
                            ),
                    )
                    .child(ui::modal_close(move || self.close())),
            )
    }

    /// "Analyzing n of m..." with its thin bar.
    fn analyzing_row(self) -> View {
        let counts = self.counts;
        view()
            .flex_row()
            .items_center()
            .gap_2()
            .px_1()
            .text_xs()
            .text_color(move || theme().muted_foreground)
            .child(
                ui::icon_sized(Icon::Loader2, 14.0)
                    .animate_spin()
                    .text_color(move || theme().primary),
            )
            .child(text(move || {
                let c = counts.get();
                format!("Analyzing {} of {}...", c.analyzed() + 1, c.total)
            }))
            .child(
                view()
                    .flex_1()
                    .ml_2()
                    .h(px(3.0))
                    .rounded_full()
                    .bg(move || theme().muted)
                    .overflow_hidden()
                    .child(view().h_full().bg(move || theme().primary).w(move || {
                        let c = counts.get();
                        percentage(c.analyzed() as f32 / c.total.max(1) as f32)
                    })),
            )
    }

    /// `TabsList`: Review, Ready and Failed with their counts.
    fn tab_row(self) -> impl IntoElement {
        let active = self.active_tab;
        let counts = self.counts;
        let item = move |key: TabKey, label: &'static str, variant: BadgeVariant| {
            let selected = move || active.get() == key;
            tab()
                .selected(selected)
                .on_press(move |_: &()| active.set(key))
                .accessibility_label(label)
                .flex_row()
                .items_center()
                .gap_2()
                .px_3()
                .py_1()
                .child(
                    text(label)
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || {
                            if selected() {
                                theme().foreground
                            } else {
                                theme().muted_foreground
                            }
                        }),
                )
                .child(
                    when(
                        move || counts.get().of_tab(key) == 0,
                        || {
                            ui::mono("0")
                                .text_xs()
                                .text_color(move || theme().muted_foreground.opacity(0.6))
                        },
                    )
                    .otherwise(move || {
                        ui::badge_box(variant)
                            .px(px(6.0))
                            .py(px(0.0))
                            .h_5()
                            .justify_center()
                            .child(
                                ui::mono(move || counts.get().of_tab(key).to_string())
                                    .text_size(px(11.0)),
                            )
                    }),
                )
        };
        tabs()
            .flex_row()
            .self_start()
            .gap_1()
            .p_1()
            .rounded_lg()
            .border_1()
            .border_color(move || theme().border)
            .bg(move || theme().secondary)
            .indicator_style(|s| {
                s.top_1()
                    .bottom_1()
                    .rounded_md()
                    .bg(move || theme().card)
                    .shadow_sm()
            })
            .child(item(TabKey::Review, "Review", BadgeVariant::Orange))
            .child(item(TabKey::Ready, "Ready", BadgeVariant::Green))
            .child(item(TabKey::Failed, "Failed", BadgeVariant::Destructive))
    }

    /// `TabPanel`: kept mounted and hidden while another tab shows, so its
    /// rows keep their state.
    fn tab_panel(self, key: TabKey, empty_label: impl Fn() -> &'static str + 'static) -> View {
        let items = self.items;
        let active = self.active_tab;
        let bucket = key.bucket();
        let rows = computed(move || {
            items.with(|all| {
                all.iter()
                    .filter(|i| i.bucket() == bucket)
                    .cloned()
                    .collect::<Vec<_>>()
            })
        });
        let selected_count = move || rows.with(|r| r.iter().filter(|i| i.selected).count());
        let missing_author_count =
            move || rows.with(|r| r.iter().filter(|i| i.needs_author()).count());
        let all_selected = move || {
            key != TabKey::Failed
                && rows.with(|r| !r.is_empty())
                && selected_count() == rows.with(Vec::len)
        };
        view()
            .flex_shrink(1.0)
            .min_h(px(0.0))
            .style_when(move || active.get() != key, |s| s.hidden())
            .child(when(
                move || key != TabKey::Failed && rows.with(|r| !r.is_empty()),
                move || {
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .px_1()
                        .pt_1()
                        .pb_2()
                        .child(
                            text(move || {
                                format!("{} of {} selected", selected_count(), rows.with(Vec::len))
                            })
                            .text_xs()
                            .text_color(move || theme().muted_foreground),
                        )
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap_3()
                                .child(when(
                                    move || key == TabKey::Review && missing_author_count() > 0,
                                    move || {
                                        ui::btn(Variant::Outline, BtnSize::Sm)
                                            .accessibility_label(format!(
                                                "Assign {FALLBACK_AUTHOR_NAME} to missing authors"
                                            ))
                                            .on_press(move || {
                                                self.assign_fallback_author_to_missing()
                                            })
                                            .child(ui::btn_label(
                                                move || {
                                                    format!(
                                                        "Assign {FALLBACK_AUTHOR_NAME} ({})",
                                                        missing_author_count()
                                                    )
                                                },
                                                BtnSize::Sm,
                                            ))
                                    },
                                ))
                                .child(
                                    button()
                                        .on_press(move || self.toggle_all_in_tab(key, !all_selected()))
                                        .child(
                                            text(move || {
                                                if all_selected() {
                                                    "Deselect all"
                                                } else {
                                                    "Select all"
                                                }
                                            })
                                            .text_xs()
                                            .text_color(move || theme().primary)
                                            .hover(|s| s.underline()),
                                        ),
                                ),
                        )
                },
            ))
            .child(
                when(
                    move || rows.with(Vec::is_empty),
                    move || {
                        view().py_10().items_center().child(
                            text(empty_label())
                                .text_sm()
                                .text_color(move || theme().muted_foreground),
                        )
                    },
                )
                .otherwise(move || {
                    scroll()
                        .flex_shrink(1.0)
                        .min_h(px(0.0))
                        .child(view().gap_2().child(each(
                            rows,
                            |i: &FileItem| i.path.clone(),
                            move |item, _| self.file_row(key, item),
                        )))
                }),
            )
    }

    /// `FileCardRow`.
    fn file_row(self, tab_key: TabKey, item: ReadSignal<FileItem>) -> View {
        let path = item.with_untracked(|i| i.path.clone());
        let file_name = item.with_untracked(|i| i.file_name.clone());
        let can_expand = move || tab_key != TabKey::Failed && item.with(|i| i.analyzed());
        let expanded_path = path.clone();
        let expanded = self.expanded;
        let is_expanded = move || expanded.with(|e| e.contains(&expanded_path));
        let toggle_path = path.clone();
        let select_path = path.clone();
        let form_path = path.clone();
        let expanded_border = is_expanded.clone();
        ui::card()
            .border_1()
            .border_color(move || {
                if expanded_border() {
                    theme().primary
                } else if item.with(|i| i.duplicate_of().is_some()) {
                    theme().destructive.opacity(0.45)
                } else {
                    theme().border
                }
            })
            .p_3()
            .style_when(
                move || tab_key != TabKey::Failed && !item.with(|i| i.selected),
                |s| s.opacity(0.6),
            )
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .child(
                        ui::check_box(move || item.with(|i| i.selected))
                            .disabled(tab_key == TabKey::Failed)
                            .accessibility_label(format!("Include {file_name}"))
                            .on_change(move |_: &bool| self.toggle_selected(&select_path)),
                    )
                    .child(
                        button()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex_row()
                            .items_center()
                            .gap_3()
                            .disabled(move || !can_expand())
                            .on_press(move || self.toggle_expand(&toggle_path))
                            .child(status_icon(item))
                            .child(
                                view()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .child(
                                        view()
                                            .flex_row()
                                            .items_center()
                                            .gap_2()
                                            .child(
                                                text(item.with_untracked(|i| i.file_name.clone()))
                                                    .text_sm()
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .truncate(),
                                            )
                                            .child(when(
                                                move || item.with(|i| i.source_is_directory()),
                                                folder_to_zip_hint,
                                            )),
                                    )
                                    .child(status_subtitle(item)),
                            )
                            .child(when(can_expand, move || {
                                view().text_color(move || theme().muted_foreground).child(
                                    when(is_expanded.clone(), || ui::icon(Icon::ChevronDown))
                                        .otherwise(|| ui::icon(Icon::ChevronRight)),
                                )
                            })),
                    ),
            )
            .child(when(
                move || is_expanded_now(expanded, &form_path) && can_expand(),
                move || self.expanded_panel(item),
            ))
            .child(when(
                move || item.with(|i| i.status == status::ERROR && i.error.is_some()),
                move || {
                    text(move || item.with(|i| i.error.clone().unwrap_or_default()))
                        .mt_2()
                        .ml(px(28.0))
                        .text_xs()
                        .text_color(move || theme().destructive)
                },
            ))
    }

    /// The expanded part of a row: the duplicate panel, the suggestions,
    /// the VNDB panel where the schema's `vndb` step is on, and the
    /// metadata form.
    fn expanded_panel(self, item: ReadSignal<FileItem>) -> View {
        let path = item.with_untracked(|i| i.path.clone());
        let schema = computed(move || item.with(|i| self.resolved_schema(i)));
        let slug = computed(move || schema.with(|s| s.slug.clone()));
        let authors = self.actions.authors;
        let new_side = move || {
            item.with(|i| {
                let v = &i.form_values;
                NewSide {
                    display_name: v.display_name.clone(),
                    author_names: authors.with(|all| {
                        v.author_ids
                            .iter()
                            .map(|id| {
                                all.iter()
                                    .find(|a| a.id == *id)
                                    .map(|a| a.name.clone())
                                    .unwrap_or_else(|| format!("#{id}"))
                            })
                            .collect()
                    }),
                    progress: v.progress.clone(),
                    cover_data: v.cover_data.clone(),
                    cover_mime_type: v.cover_mime_type.clone(),
                    staged_cover_path: v.staged_cover_path.clone(),
                }
            })
        };
        let duplicate = computed(move || item.with(|i| i.duplicate_of().cloned()));
        let dup_path = path.clone();
        let missing_author_path = path.clone();
        let tag_path = path.clone();
        let author_path = path.clone();
        let vndb_path = path.clone();
        let form_path = path.clone();
        let actions = self.actions;
        view()
            .mt_4()
            .pt_4()
            .border_t_1()
            .border_color(move || theme().border)
            .gap_4()
            .child(dynamic(move || {
                let info = duplicate.get();
                let path = dup_path.clone();
                untracked(move || match info {
                    Some(info) => duplicate_warning(
                        info,
                        move || slug.get(),
                        new_side,
                        move || item.with(|i| i.duplicate_action),
                        move |action| self.set_duplicate_action(&path, action),
                    )
                    .into_element(),
                    None => view().into_element(),
                })
            }))
            .child(when(
                move || item.with(|i| i.needs_author()),
                move || {
                    let path = missing_author_path.clone();
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .rounded_lg()
                        .border_1()
                        .border_color(move || ui::token("warning").opacity(0.4))
                        .bg(move || ui::token("warning-muted"))
                        .px_3()
                        .py_2()
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .flex_1()
                                .min_w(px(0.0))
                                .child(
                                    ui::icon_sized(Icon::AlertTriangle, 14.0)
                                        .text_color(move || ui::token("warning")),
                                )
                                .child(
                                    text(format!(
                                        "No author assigned — will default to {FALLBACK_AUTHOR_NAME} on import."
                                    ))
                                    .text_xs()
                                    .text_color(move || theme().foreground),
                                ),
                        )
                        .child(
                            ui::btn(Variant::Outline, BtnSize::Sm)
                                .on_press(move || self.assign_fallback_author_to_item(path.clone()))
                                .child(ui::btn_label(
                                    format!("Use {FALLBACK_AUTHOR_NAME}"),
                                    BtnSize::Sm,
                                )),
                        )
                },
            ))
            .child(self.suggestions(
                item,
                author_path,
                "Suggested authors:",
                Some("author"),
                |i| i.suggested_authors.clone(),
            ))
            .child(
                self.suggestions(item, tag_path, "Suggested new tags:", None, |i| {
                    i.suggested_tags.clone()
                }),
            )
            // VNDB enrichment is a step of the galgame category.
            .child(when(
                move || slug.with(|s| schema_has_step(Some(s), "vndb")),
                move || vndb_panel(self, vndb_path.clone(), item),
            ))
            .child(metadata_form(MetadataFormProps {
                values: Rc::new(move || item.with(|i| i.form_values.clone())),
                on_change: Rc::new(move |values| self.form_change(&form_path, values)),
                schema: Some(Rc::new(move || schema.get())),
                categories: Rc::new(move || actions.categories.get()),
                tags: Rc::new(move || actions.tags.get()),
                authors: Rc::new(move || actions.authors.get()),
                on_tag_create: Some(Rc::new(move |name| actions.handle_tag_create(name))),
                on_author_create: Some(Rc::new(move |name| actions.handle_author_create(name))),
                file_id: None,
                in_storage: false,
                on_category_change: None,
            }))
    }

    /// The chips of suggested authors (`noun` "author") or tags.
    fn suggestions(
        self,
        item: ReadSignal<FileItem>,
        path: String,
        title: &'static str,
        noun: Option<&'static str>,
        names: fn(&FileItem) -> Vec<String>,
    ) -> impl IntoElement {
        let list = computed(move || item.with(names));
        when(
            move || list.with(|l| !l.is_empty()),
            move || {
                let path = path.clone();
                view()
                    .gap_2()
                    .child(
                        text(title)
                            .text_xs()
                            .text_color(move || theme().muted_foreground),
                    )
                    .child(view().flex_row().flex_wrap().gap(px(6.0)).child(each(
                        list,
                        |n: &String| n.clone(),
                        move |name, _| {
                            let (approve_path, dismiss_path) = (path.clone(), path.clone());
                            let on_approve: Rc<dyn Fn(String)> = if noun.is_some() {
                                Rc::new(move |n| {
                                    self.approve_suggested_author(approve_path.clone(), n)
                                })
                            } else {
                                Rc::new(move |n| {
                                    self.approve_suggested_tag(approve_path.clone(), n)
                                })
                            };
                            let on_dismiss: Rc<dyn Fn(String)> = if noun.is_some() {
                                Rc::new(move |n: String| {
                                    self.dismiss_suggested_author(&dismiss_path, &n)
                                })
                            } else {
                                Rc::new(move |n: String| {
                                    self.dismiss_suggested_tag(&dismiss_path, &n)
                                })
                            };
                            suggested_tag_chip(name.get_untracked(), on_approve, on_dismiss, noun)
                        },
                    )))
            },
        )
    }

    /// `MinimizedPipelinePill`: the counts, live while the analysis runs;
    /// a press opens the dialog again.
    fn minimized_pill(self) -> View {
        let counts = self.counts;
        let analyzing = move || counts.get().processing > 0;
        view()
            .flex_1()
            .justify_end()
            .items_end()
            .p_4()
            .pointer_events(PointerEvents::BoxNone)
            .child(
                button()
                    .accessibility_label("Expand import dialog")
                    .on_press(move || self.expand())
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .pl_3()
                    .pr_2()
                    .py_1()
                    .rounded_full()
                    .border_1()
                    .border_color(move || theme().border)
                    .bg(move || theme().background)
                    .shadow_lg()
                    .hover(|s| s.bg(move || theme().secondary.opacity(0.4)))
                    .child(dynamic(move || {
                        let icon = if analyzing() {
                            0
                        } else if counts.get().failed > 0 {
                            1
                        } else {
                            2
                        };
                        untracked(move || match icon {
                            0 => ui::icon_sized(Icon::Loader2, 14.0)
                                .animate_spin()
                                .text_color(move || theme().primary)
                                .into_element(),
                            1 => ui::icon_sized(Icon::AlertCircle, 14.0)
                                .text_color(move || theme().destructive)
                                .into_element(),
                            _ => ui::icon_sized(Icon::CheckCircle2, 14.0)
                                .text_color(move || ui::token("success"))
                                .into_element(),
                        })
                    }))
                    .child(
                        view()
                            .flex_row()
                            .gap(px(6.0))
                            .child(
                                text(move || {
                                    let c = counts.get();
                                    format!("Import {}/{}", c.review + c.ready + c.failed, c.total)
                                })
                                .text_xs()
                                .text_color(move || theme().foreground.opacity(0.8)),
                            )
                            .child(when(
                                move || counts.get().processing > 0,
                                move || {
                                    text(move || format!("· {} analyzing", counts.get().processing))
                                        .text_xs()
                                        .text_color(move || theme().muted_foreground)
                                },
                            ))
                            .child(when(
                                move || counts.get().failed > 0,
                                move || {
                                    text(move || format!("· {} failed", counts.get().failed))
                                        .text_xs()
                                        .text_color(move || theme().destructive)
                                },
                            )),
                    )
                    .child(
                        ui::icon_sized(Icon::ChevronUp, 14.0)
                            .text_color(move || theme().muted_foreground),
                    ),
            )
    }
}

fn is_expanded_now(expanded: Signal<std::collections::HashSet<String>>, path: &str) -> bool {
    expanded.with(|e| e.contains(path))
}

/// `FolderToZipHint`.
fn folder_to_zip_hint() -> impl IntoElement {
    view()
        .tooltip(ui::hint(
            "This folder of images will be packaged as a .zip on import",
        ))
        .flex_row()
        .items_center()
        .gap_1()
        .rounded_full()
        .border_1()
        .border_color(move || theme().border.opacity(0.6))
        .bg(move || theme().secondary.opacity(0.4))
        .px(px(6.0))
        .text_color(move || theme().muted_foreground)
        .child(ui::icon_sized(Icon::FolderArchive, 12.0))
        .child(text("Folder → .zip").text_size(px(10.0)))
}

/// `StatusIcon`.
fn status_icon(item: ReadSignal<FileItem>) -> impl IntoElement {
    let kind = computed(move || {
        item.with(|i| match i.status.as_str() {
            status::EXTRACTING_NAME | status::ANALYZING_CONTENT => 0,
            status::READY => 1,
            status::PARTIAL => 2,
            status::ERROR => 3,
            _ => 4,
        })
    });
    view().flex_shrink_0().child(dynamic(move || {
        let k = kind.get();
        untracked(move || match k {
            0 => ui::spinner()
                .text_color(move || theme().primary)
                .into_element(),
            1 => ui::icon(Icon::CheckCircle2)
                .text_color(move || ui::token("notion-green"))
                .into_element(),
            2 => ui::icon(Icon::AlertTriangle)
                .text_color(move || ui::token("notion-orange"))
                .into_element(),
            3 => ui::icon(Icon::AlertCircle)
                .text_color(move || theme().destructive)
                .into_element(),
            _ => ui::icon(Icon::FileText)
                .text_color(move || theme().muted_foreground)
                .into_element(),
        })
    }))
}

/// `StatusSubtitle`.
fn status_subtitle(item: ReadSignal<FileItem>) -> impl IntoElement {
    let line = computed(move || {
        item.with(|i| match i.status.as_str() {
            status::EXTRACTING_NAME => Some(("Extracting name…".to_owned(), false)),
            status::ANALYZING_CONTENT => Some(("Analyzing content…".to_owned(), false)),
            status::PARTIAL => Some((
                "Partial extraction — please fill missing fields".to_owned(),
                true,
            )),
            _ => i
                .duplicate_of()
                .map(|d| {
                    let progress = d
                        .existing_progress
                        .as_deref()
                        .filter(|p| !p.is_empty())
                        .map(|p| format!(" ({p})"))
                        .unwrap_or_default();
                    (
                        format!("Duplicate of {}{progress}", d.existing_display_name),
                        false,
                    )
                })
                .or_else(|| {
                    i.needs_author().then(|| {
                        (
                            format!("No author — will default to {FALLBACK_AUTHOR_NAME}"),
                            true,
                        )
                    })
                }),
        })
    });
    when(
        move || line.with(Option::is_some),
        move || {
            text(move || line.with(|l| l.as_ref().map(|l| l.0.clone()).unwrap_or_default()))
                .text_xs()
                .text_color(move || {
                    if line.with(|l| l.as_ref().is_some_and(|l| l.1)) {
                        ui::token("notion-orange")
                    } else {
                        theme().muted_foreground
                    }
                })
        },
    )
}
