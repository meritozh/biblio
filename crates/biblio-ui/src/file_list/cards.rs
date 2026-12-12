//! v0.10.0's `components/cards/*` (`ComicFileCard`, `NovelFileCard`,
//! `CollectionCard`, `CardField`, `CardStatus`, `FavoriteToggleButton`,
//! `constants`), `NovelCover.tsx` and `MiddleEllipsis.tsx`.

use super::{
    Callback, Reader,
    context_menu::{TriggerStyle, file_context_menu_with_style},
};
use crate::{
    model::{
        FileEntry,
        category_schema::{CardFieldKey, schema_for_category_id},
        color_hash::{accent_token_from_seed, tag_seed},
        file_store::{FileStore, file_store},
    },
    runtime::{Backend, backend},
    store::{AppState, app},
    ui::{self, Icon, icon_sized, spinner, token},
};
use biblio_core::commands::{
    Tag, cover::cover_get, file::collections::Collection, file::update_favorite::file_set_favorite,
};
use nsh_base::{button, theme};
use nsh_core::{EllipsizeMode, prelude::*};

/// `CARD_WIDTH`.
pub const CARD_WIDTH: f32 = 180.0;
/// `CARD_HEIGHT`.
pub const CARD_HEIGHT: f32 = 312.0;
/// Inner horizontal/vertical card padding (`.p_2()`), shared with `content.rs`.
pub(crate) const CARD_PAD: f32 = 8.0;

/// `MiddleEllipsis`: one line of title text cut in the middle, the whole
/// text as its hint.
pub fn middle_ellipsis(content: impl Fn() -> String + Clone + 'static) -> Text {
    let hint = content.clone();
    text(move || content())
        .number_of_lines(1u32)
        .text_overflow(EllipsizeMode::Middle)
        .min_w(px(0.0))
        .tooltip(ui::hint(move || SharedString::from(hint())))
}

/// `FileCardProps`: what a file card shows and reports. The id is read in
/// bindings, so a recycled list cell follows the row it shows.
#[derive(Clone)]
pub struct FileCardProps {
    /// The file shown (tracked); `None` draws an empty card.
    pub id: Reader<Option<i64>>,
    pub is_selected: Reader<bool>,
    pub is_uploading: Reader<bool>,
    /// A transfer holds the file: its checkbox is off and disabled.
    pub blocked: Reader<bool>,
    pub selection_mode: Reader<bool>,
    pub on_card_click: Callback<FileEntry>,
    pub on_toggle_select: Callback<i64>,
    /// The context menu shows only with both edit and delete.
    pub on_edit: Option<Callback<FileEntry>>,
    pub on_delete: Option<Callback<FileEntry>>,
    pub remote_enabled: Reader<bool>,
}

/// `ComicFileCard` / `NovelFileCard`: the file's cover (stored artwork for
/// comics, the procedural `NovelCover` for novel-schema categories), its
/// storage badge, title and the schema's card fields; a favorite toggle
/// and the actions menu on hover; a checkbox in selection mode.
///
/// When Privacy Mode is enabled in Settings, renders [`file_card_placeholder`]
/// instead of any real item data.
pub fn file_card(props: FileCardProps) -> View {
    let state = app();
    view()
        .w(px(CARD_WIDTH))
        .h(px(CARD_HEIGHT))
        .child(
            when(move || state.privacy_mode.get(), file_card_placeholder)
                .otherwise(move || file_card_content(props.clone())),
        )
}

/// Placeholder card shown for a file grid item when Privacy Mode is enabled.
pub fn file_card_placeholder() -> View {
    card_placeholder(false)
}

/// Placeholder card shown for a collection grid item when Privacy Mode is enabled.
pub fn collection_card_placeholder() -> View {
    card_placeholder(true)
}

fn card_placeholder(stacked: bool) -> View {
    let cover = view()
        .rounded_xl()
        .overflow_hidden()
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().card)
        .items_center()
        .justify_center()
        .child(
            icon_sized(Icon::EyeOff, 28.0)
                .text_color(move || theme().muted_foreground.opacity(0.35)),
        );
    let cover_area = if stacked {
        view()
            .relative()
            .w_full()
            .aspect_ratio(2.0 / 3.0)
            .child(collection_sheet(6.0, 0.35))
            .child(collection_sheet(2.0, 0.55))
            .child(cover.absolute().top_0().bottom_0().left_0().right_0())
    } else {
        cover.relative().w_full().aspect_ratio(2.0 / 3.0)
    };
    view()
        .relative()
        .w(px(CARD_WIDTH))
        .h(px(CARD_HEIGHT))
        .gap_2()
        .p_2()
        .rounded_xl()
        .test_id(if stacked {
            "collection-card-placeholder"
        } else {
            "file-card-placeholder"
        })
        .label(if stacked {
            "Hidden collection"
        } else {
            "Hidden item"
        })
        .child(cover_area)
        .child(
            view()
                .flex_shrink_0()
                .gap(px(6.0))
                .min_w(px(0.0))
                .px(px(2.0))
                .pt(px(2.0))
                .child(
                    view()
                        .flex_shrink_0()
                        .h(px(12.0))
                        .w(relative(0.75))
                        .rounded_md()
                        .bg(move || theme().muted_foreground.opacity(0.2)),
                )
                .child(
                    view()
                        .flex_shrink_0()
                        .h(px(10.0))
                        .w(relative(0.46))
                        .rounded_md()
                        .bg(move || theme().muted_foreground.opacity(0.12)),
                ),
        )
}

fn file_card_content(props: FileCardProps) -> View {
    let files = file_store();
    let state = app();
    let backend = backend();
    let FileCardProps {
        id,
        is_selected,
        is_uploading,
        blocked,
        selection_mode,
        on_card_click,
        on_toggle_select,
        on_edit,
        on_delete,
        remote_enabled,
    } = props;
    let id = computed(move || id());
    let file = computed(move || id.get().and_then(|id| files.file(id)));
    let selection_mode = computed(move || selection_mode());
    let is_selected = computed(move || is_selected());
    let blocked = computed(move || blocked());
    let name = move || {
        file.with(|f| {
            f.as_ref()
                .map(|f| f.display_name.clone())
                .unwrap_or_default()
        })
    };
    let slug = computed(move || {
        let category_id = file.with(|f| f.as_ref().and_then(|f| f.category_id));
        schema_slug(state, category_id)
    });
    let typeset = computed(move || slug.with(|s| ui::typeset_covers(s)));
    let card_fields = computed(move || {
        let category_id = file.with(|f| f.as_ref().and_then(|f| f.category_id));
        state
            .categories
            .with(|categories| schema_for_category_id(category_id, categories).card_fields)
    });

    let click = on_card_click.clone();
    let main =
        button()
            .w_full()
            .h_full()
            .gap_2()
            .p_2()
            .rounded_xl()
            .transition_colors()
            .duration(120.0)
            .ease_out()
            .hover(|s| s.bg(move || theme().secondary.opacity(0.6)))
            .focus_visible(|s| s.outline(px(2.0)).outline_color(move || theme().ring))
            .style_when(is_selected, |s| {
                s.bg(move || ui::token("primary-container"))
                    .outline(px(1.0))
                    .outline_color(move || theme().primary)
            })
            .accessibility_label(move || -> Option<SharedString> {
                let name = name();
                Some(if selection_mode.get() {
                    format!("Toggle selection of {name}").into()
                } else {
                    format!("View {name}").into()
                })
            })
            .selected(move || selection_mode.get() && is_selected.get())
            .on_press(move || {
                if let Some(f) = file.get_untracked() {
                    click(f);
                }
            })
            .child(
                view()
                    .relative()
                    .w_full()
                    .aspect_ratio(2.0 / 3.0)
                    .rounded_xl()
                    .overflow_hidden()
                    .border_1()
                    .border_color(move || theme().border)
                    .bg(move || theme().card)
                    .items_center()
                    .justify_center()
                    .child(
                        when(typeset, move || novel_cover_of(file, true))
                            .otherwise(move || artwork_cover(backend, move || id.get(), true)),
                    )
                    .child(view().absolute().bottom(px(7.0)).left(px(10.0)).child(
                        card_status_styled(
                            move || file.with(|f| f.as_ref().and_then(|f| f.storage_kind.clone())),
                            is_uploading,
                            move || {
                                file.with(|f| {
                                    f.as_ref().is_some_and(|f| {
                                        f.local_cache_path.as_deref().is_some_and(|p| !p.is_empty())
                                    })
                                })
                            },
                            || true,
                        )),
                )
                .child(when(
                    move || slug.with(|s| !s.is_empty()),
                    move || {
                        view()
                            .absolute()
                            .bottom(px(7.0))
                            .right(px(10.0))
                            .h(px(20.0))
                            .items_center()
                            .justify_center()
                            .child(
                                ui::mono_label(move || slug.with(|s| s.to_ascii_uppercase()))
                                    .text_size(px(10.0))
                                    .text_color(move || {
                                        slug.with(|s| ui::schema_color(s)).opacity(0.88)
                                    }),
                            )
                    },
                )),
        )
        .child(
            view()
                .gap(px(2.0))
                .min_w(px(0.0))
                .px(px(2.0))
                .child(
                    middle_ellipsis(name)
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM),
                )
                .child(dynamic(move || {
                    let fields = card_fields.get();
                    untracked(move || {
                        view()
                            .gap(px(2.0))
                            .children(fields.into_iter().map(move |field| card_field(field, file)))
                            .into_element()
                    })
                })),
        );

    let menu = match (on_edit, on_delete) {
        (Some(on_edit), Some(on_delete)) => Some({
            let on_edit_novel = on_edit.clone();
            let on_delete_novel = on_delete.clone();
            let remote_novel = remote_enabled.clone();
            view()
                .absolute()
                .top(move || px(if typeset.get() { 23.0 } else { 16.0 }))
                .right(move || px(if typeset.get() { 23.0 } else { 16.0 }))
                .z_index(10)
                .opacity(0.0)
                .group_hover(|s| s.opacity(1.0))
                .focus_within(|s| s.opacity(1.0))
                .style_when(selection_mode, |s| s.hidden())
                .child(
                    when(typeset, move || {
                        file_context_menu_with_style(
                            std::rc::Rc::new(move || file.get()),
                            on_edit_novel.clone(),
                            on_delete_novel.clone(),
                            remote_novel.clone(),
                            TriggerStyle::EditorialGhost,
                        )
                    })
                    .otherwise(move || {
                        file_context_menu_with_style(
                            std::rc::Rc::new(move || file.get()),
                            on_edit.clone(),
                            on_delete.clone(),
                            remote_enabled.clone(),
                            TriggerStyle::ArtworkOverlay,
                        )
                    }),
                )
        }),
        _ => None,
    };

    view()
        .relative()
        .w(px(CARD_WIDTH))
        .h(px(CARD_HEIGHT))
        .group()
        .child(main)
        .child(when(selection_mode, move || {
            let toggle = on_toggle_select.clone();
            let make_checkbox = move || {
                let toggle = toggle.clone();
                ui::check_box(move || !blocked.get() && is_selected.get())
                    .disabled(blocked)
                    .accessibility_label(move || -> Option<SharedString> {
                        Some(format!("Select {}", name()).into())
                    })
                    .on_change(move |_: &bool| {
                        if !blocked.get_untracked()
                            && let Some(id) = id.get_untracked()
                        {
                            toggle(id);
                        }
                    })
            };
            let make_checkbox_novel = make_checkbox.clone();
            when(typeset, move || {
                view()
                    .absolute()
                    .top(px(23.0))
                    .left(px(23.0))
                    .z_index(10)
                    .size(px(22.0))
                    .items_center()
                    .justify_center()
                    .child(make_checkbox_novel())
            })
            .otherwise(move || {
                view()
                    .absolute()
                    .top(px(16.0))
                    .left(px(16.0))
                    .z_index(10)
                    .size(px(22.0))
                    .items_center()
                    .justify_center()
                    .rounded_sm()
                    .border_1()
                    .border_color(move || token("cover-overlay-border"))
                    .bg(move || token("cover-overlay-bg"))
                    .transition_colors()
                    .duration(120.0)
                    .ease_out()
                    .child(make_checkbox())
            })
        }))
        .child(
            view()
                .absolute()
                .top(move || px(if typeset.get() { 23.0 } else { 16.0 }))
                .left(move || px(if typeset.get() { 23.0 } else { 16.0 }))
                .z_index(10)
                .opacity(0.0)
                .group_hover(|s| s.opacity(1.0))
                .focus_within(|s| s.opacity(1.0))
                .style_when(
                    move || file.with(|f| f.as_ref().is_some_and(|f| f.is_favorite)),
                    |s| s.opacity(1.0),
                )
                .style_when(selection_mode, |s| s.hidden())
                .child(favorite_toggle(files, backend, file, typeset, slug)),
        )
        .child(menu)
}

/// The slug of a category's schema (`schemaForCategoryId(..).slug`),
/// tracked.
fn schema_slug(state: AppState, category_id: Option<i64>) -> String {
    state
        .categories
        .with(|categories| schema_for_category_id(category_id, categories).slug)
}

/// `CardField`: one body row, or nothing when the file has no value.
fn card_field(field: CardFieldKey, file: Memo<Option<FileEntry>>) -> AnyElement {
    let value = move || -> String {
        file.with(|f| {
            let Some(f) = f else { return String::new() };
            match field {
                CardFieldKey::Authors => f
                    .authors
                    .iter()
                    .map(|a| a.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", "),
                CardFieldKey::Progress => f.progress.clone().unwrap_or_default(),
                CardFieldKey::Tags => f
                    .tags
                    .iter()
                    .take(3)
                    .map(|t| format!("#{}", t.name))
                    .collect::<Vec<_>>()
                    .join(" "),
            }
        })
    };
    let is_authors = field == CardFieldKey::Authors;
    when(
        move || !value().is_empty(),
        move || {
            if is_authors {
                text(value)
                    .text_size(px(12.0))
                    .number_of_lines(1u32)
                    .text_color(move || ui::token("on-surface-variant"))
                    .into_element()
            } else {
                ui::mono(value)
                    .text_size(px(11.0))
                    .number_of_lines(1u32)
                    .text_color(move || theme().muted_foreground)
                    .into_element()
            }
        },
    )
    .into_element()
}

/// `CardStatus`: the storage badge (uploading, synced to cloud with a dot
/// when cached locally, or local only), one 24-point square in every
/// state.
pub fn card_status(
    storage_kind: impl Fn() -> Option<String> + 'static,
    is_uploading: Reader<bool>,
    has_local_cache: impl Fn() -> bool + 'static,
) -> impl IntoElement {
    card_status_styled(storage_kind, is_uploading, has_local_cache, || false)
}

fn card_status_styled(
    storage_kind: impl Fn() -> Option<String> + 'static,
    is_uploading: Reader<bool>,
    has_local_cache: impl Fn() -> bool + 'static,
    flat: impl Fn() -> bool + 'static,
) -> impl IntoElement {
    #[derive(Clone, Copy, PartialEq)]
    enum Shown {
        Uploading,
        Remote(bool),
        Local,
    }
    let state = computed(move || {
        let shown = if is_uploading() {
            Shown::Uploading
        } else if storage_kind().as_deref() == Some("remote") {
            Shown::Remote(has_local_cache())
        } else {
            Shown::Local
        };
        (shown, flat())
    });
    let floating_badge = || {
        view()
            .relative()
            .size_6()
            .items_center()
            .justify_center()
            .rounded_md()
            .border_1()
            .border_color(move || theme().border.opacity(0.4))
            .bg(move || theme().background.opacity(0.9))
            .shadow_sm()
    };
    let flat_badge = || {
        view()
            .relative()
            .size(px(20.0))
            .items_center()
            .justify_center()
    };
    dynamic(move || {
        let (shown, is_flat) = state.get();
        untracked(move || {
            let icon_size = if is_flat { 13.0 } else { 14.0 };
            let box_el = if is_flat {
                flat_badge()
            } else {
                floating_badge()
            };
            match shown {
                Shown::Uploading => box_el
                    .label("Uploading")
                    .tooltip(ui::hint("Uploading…"))
                    .child(
                        spinner()
                            .size(px(icon_size))
                            .text_color(move || token("warning")),
                    )
                    .into_element(),
                Shown::Remote(cached) => {
                    let title = if cached {
                        "Synced to cloud · cached locally"
                    } else {
                        "Synced to cloud"
                    };
                    box_el
                        .label(title)
                        .tooltip(ui::hint(title))
                        .child(icon_sized(Icon::Cloud, icon_size).text_color(move || theme().primary))
                        .child(cached.then(|| {
                            let dot = view()
                                .absolute()
                                .rounded_full()
                                .border_1()
                                .bg(move || token("success"));
                            if is_flat {
                                dot.bottom(px(1.0))
                                    .right(px(1.0))
                                    .size(px(7.0))
                                    .border_color(move || token("novel-cover-bottom"))
                            } else {
                                dot.bottom(px(-2.0))
                                    .right(px(-2.0))
                                    .size_2()
                                    .border_color(move || theme().background)
                            }
                        }))
                        .into_element()
                }
                Shown::Local => box_el
                    .label("Local only")
                    .tooltip(ui::hint("Local only"))
                    .child(icon_sized(Icon::HardDrive, icon_size).text_color(move || {
                        if is_flat {
                            theme().muted_foreground.opacity(0.8)
                        } else {
                            theme().muted_foreground
                        }
                    }))
                    .into_element(),
            }
        })
    })
}

/// `FavoriteToggleButton`: stars or unstars the file, then patches the
/// cached row; a failure is reported with the system alert.
fn favorite_toggle(
    files: FileStore,
    backend: Backend,
    file: Memo<Option<FileEntry>>,
    typeset: Memo<bool>,
    slug: Memo<String>,
) -> impl IntoElement {
    // The id being saved, so a recycled cell shows its own row's state.
    let saving = signal(None::<i64>);
    let is_favorite = move || file.with(|f| f.as_ref().is_some_and(|f| f.is_favorite));
    let is_saving = move || {
        let id = file.with(|f| f.as_ref().map(|f| f.id));
        id.is_some() && saving.get() == id
    };
    let label = move || {
        if is_favorite() {
            "Remove from favorites"
        } else {
            "Add to favorites"
        }
    };
    let wire_button = move |btn_el: nsh_base::ButtonElement| {
        btn_el
            .transition_colors()
            .duration(120.0)
            .ease_out()
            .focus_visible(|s| s.outline(px(2.0)).outline_color(move || theme().ring))
            .disabled_style(|s| s.opacity(0.7))
            .disabled(is_saving)
            .accessibility_label(move || -> Option<SharedString> {
                let name = file.with(|f| {
                    f.as_ref()
                        .map(|f| f.display_name.clone())
                        .unwrap_or_default()
                });
                Some(format!("{}: {name}", label()).into())
            })
            .selected(is_favorite)
            .on_press(move || {
                let Some(f) = file.get_untracked() else {
                    return;
                };
                if saving.get_untracked().is_some() {
                    return;
                }
                let (id, next) = (f.id, !f.is_favorite);
                saving.set(Some(id));
                backend.run(
                    move |lib| file_set_favorite(lib, id, next),
                    move |_| {
                        files.patch_file(id, |f| f.is_favorite = next);
                        let _ = saving.try_set(None);
                    },
                    move |error| {
                        log::error!("Failed to update favorite: {error}");
                        ui::alert(format!("Failed to update favorite: {error}"));
                        let _ = saving.try_set(None);
                    },
                );
            })
            .child(dynamic(move || {
                let busy = is_saving();
                let filled = is_favorite();
                untracked(move || {
                    if busy {
                        spinner().size(px(14.0)).into_element()
                    } else {
                        star(filled).into_element()
                    }
                })
            }))
    };
    let wire_novel = wire_button.clone();
    view()
        .tooltip(ui::hint(move || SharedString::from(label())))
        .child(
            when(typeset, move || {
                wire_novel(
                    button()
                        .size(px(22.0))
                        .items_center()
                        .justify_center()
                        .rounded_sm()
                        .cursor_pointer()
                        .hover(|s| s.bg(move || theme().foreground.opacity(0.07)))
                        .text_color(move || {
                            if is_favorite() {
                                slug.with(|s| ui::schema_color(s))
                            } else {
                                theme().muted_foreground
                            }
                        }),
                )
            })
            .otherwise(move || {
                wire_button(
                    button()
                        .size(px(22.0))
                        .items_center()
                        .justify_center()
                        .rounded_sm()
                        .border_1()
                        .border_color(move || token("cover-overlay-border"))
                        .bg(move || token("cover-overlay-bg"))
                        .cursor_pointer()
                        .hover(|s| s.bg(move || token("cover-overlay-bg-hover")))
                        .text_color(move || {
                            if is_favorite() {
                                token("cover-overlay-star")
                            } else {
                                token("cover-overlay-fg")
                            }
                        }),
                )
            }),
        )
}

/// Lucide's `Star`, filled with the text color when `filled`.
pub(crate) fn star(filled: bool) -> Svg {
    if filled {
        use base64::Engine;
        let svg = Icon::Star
            .svg()
            .replacen("fill=\"none\"", "fill=\"currentColor\"", 1);
        let data = base64::engine::general_purpose::STANDARD.encode(svg);
        nsh_core::prelude::svg(format!("data:image/svg+xml;base64,{data}"))
            .size(px(14.0))
            .flex_shrink_0()
    } else {
        icon_sized(Icon::Star, 14.0)
    }
}

/// `NovelCover`: the neutral paper jacket with a tag-seeded inner hairline
/// frame, serif title, reading progress, and up to two tags.
pub fn novel_cover(
    tags: impl Fn() -> Vec<Tag> + 'static,
    file_id: impl Fn() -> i64 + 'static,
    display_name: impl Fn() -> String + 'static,
    progress: impl Fn() -> Option<String> + 'static,
) -> View {
    novel_cover_with_inset(tags, file_id, display_name, progress, 34.0)
}

fn novel_cover_with_inset(
    tags: impl Fn() -> Vec<Tag> + 'static,
    file_id: impl Fn() -> i64 + 'static,
    display_name: impl Fn() -> String + 'static,
    progress: impl Fn() -> Option<String> + 'static,
    bottom_inset: f32,
) -> View {
    let tags_memo = computed(move || tags());
    let accent_token =
        computed(move || tags_memo.with(|t| accent_token_from_seed(tag_seed(t, file_id()))));
    let cover_tags = computed(move || {
        tags_memo.with(|t| {
            t.iter()
                .filter(|tag| !tag.name.is_empty())
                .take(2)
                .map(|tag| tag.name.clone())
                .collect::<Vec<_>>()
        })
    });
    let progress = computed(move || progress().filter(|p| !p.is_empty()));
    view()
        .relative()
        .w_full()
        .h_full()
        .bg_linear_to_b()
        .gradient_from(move || token("novel-cover-top"))
        .gradient_to(move || token("novel-cover-bottom"))
        .child(
            view()
                .absolute()
                .top(px(10.0))
                .right(px(10.0))
                .bottom(px(bottom_inset))
                .left(px(10.0))
                .flex_col()
                .rounded_sm()
                .border_1()
                .border_color(move || token(accent_token.get()).opacity(0.45))
                .overflow_hidden()
                .child(
                    view()
                        .flex_1()
                        .w_full()
                        .min_h(px(0.0))
                        .items_center()
                        .justify_center()
                        .gap(px(8.0))
                        .px(px(10.0))
                        .pt(px(if bottom_inset > 10.0 { 22.0 } else { 10.0 }))
                        .pb(px(4.0))
                        .child(
                            ui::serif_text(move || display_name())
                                .text_size(px(15.0))
                                .line_height(px(19.0))
                                .text_center()
                                .number_of_lines(4u32)
                                .text_overflow(EllipsizeMode::Tail)
                                .text_color(move || theme().foreground),
                        )
                        .child(
                            view()
                                .w(px(18.0))
                                .h(px(1.5))
                                .rounded_full()
                                .bg(move || theme().muted_foreground.opacity(0.35)),
                        )
                        .child(when(
                            move || progress.with(Option::is_some),
                            move || {
                                ui::serif_italic(move || progress.get().unwrap_or_default())
                                    .text_size(px(11.0))
                                    .text_center()
                                    .number_of_lines(1u32)
                                    .text_overflow(EllipsizeMode::Tail)
                                    .text_color(move || theme().muted_foreground)
                            },
                        )),
                )
                .child(when(
                    move || !cover_tags.with(Vec::is_empty),
                    move || {
                        dynamic(move || {
                            let items = cover_tags.get();
                            untracked(move || {
                                let max_chip_w = if items.len() > 1 { 62.0 } else { 128.0 };
                                view()
                                    .flex_shrink_0()
                                    .w_full()
                                    .flex_row()
                                    .items_center()
                                    .justify_end()
                                    .gap(px(4.0))
                                    .px(px(6.0))
                                    .pb(px(6.0))
                                    .children(items.into_iter().map(move |tag_name| {
                                        view()
                                            .min_w(px(0.0))
                                            .max_w(px(max_chip_w))
                                            .px(px(5.0))
                                            .py(px(1.5))
                                            .rounded_sm()
                                            .overflow_hidden()
                                            .bg(move || token(accent_token.get()).opacity(0.18))
                                            .child(
                                                text(tag_name)
                                                    .text_size(px(10.0))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .number_of_lines(1u32)
                                                    .text_overflow(EllipsizeMode::Tail)
                                                    .text_color(move || {
                                                        token("on-surface-variant")
                                                    }),
                                            )
                                    }))
                                    .into_element()
                            })
                        })
                    },
                )),
        )
}

fn novel_cover_of(file: Memo<Option<FileEntry>>, has_footer_badges: bool) -> View {
    novel_cover_with_inset(
        move || file.with(|f| f.as_ref().map(|f| f.tags.clone()).unwrap_or_default()),
        move || file.with(|f| f.as_ref().map_or(0, |f| f.id)),
        move || {
            file.with(|f| {
                f.as_ref()
                    .map(|f| f.display_name.clone())
                    .unwrap_or_default()
            })
        },
        move || file.with(|f| f.as_ref().and_then(|f| f.progress.clone())),
        if has_footer_badges { 34.0 } else { 10.0 },
    )
}

fn artwork_cover(
    backend: Backend,
    file_id: impl Fn() -> Option<i64> + 'static,
    has_footer_bar: bool,
) -> View {
    view()
        .relative()
        .w_full()
        .h_full()
        .flex_col()
        .bg(move || token("novel-cover-bottom"))
        .child(
            view()
                .flex_1()
                .w_full()
                .min_h(px(0.0))
                .overflow_hidden()
                .items_center()
                .justify_center()
                .bg_linear_to_b()
                .gradient_from(move || token("novel-cover-top"))
                .gradient_to(move || token("novel-cover-bottom"))
                .child(comic_cover(backend, file_id)),
        )
        .child(has_footer_bar.then(|| {
            view()
                .flex_shrink_0()
                .w_full()
                .h(px(34.0))
                .border_t_1()
                .border_color(move || theme().border)
                .bg(move || token("novel-cover-bottom"))
        }))
}

fn book_placeholder() -> Svg {
    icon_sized(Icon::BookOpen, 32.0).text_color(move || theme().muted_foreground.opacity(0.4))
}

/// `ComicCover` / `ComicCollectionCover`: the stored cover art through
/// `cover_get`, or a book icon while it loads or when there is none.
fn comic_cover(backend: Backend, file_id: impl Fn() -> Option<i64> + 'static) -> AnyElement {
    let file_id = computed(file_id);
    // The id the loaded image belongs to, so a recycled cell never shows
    // the cover of the row it showed before.
    let loaded = signal(None::<(i64, SharedString)>);
    effect(move || {
        let Some(id) = file_id.get() else { return };
        if untracked(|| loaded.with(|l| l.as_ref().is_some_and(|(i, _)| *i == id))) {
            return;
        }
        let request = backend.call(move |lib| cover_get(lib, id));
        spawn(async move {
            if let Ok(cover) = request.await {
                let uri = format!("data:{};base64,{}", cover.mime_type, cover.data);
                let _ = loaded.try_set(Some((id, uri.into())));
            }
        });
    });
    let shown = move || {
        let id = file_id.get();
        loaded.with(|l| {
            l.as_ref()
                .filter(|(i, _)| Some(*i) == id)
                .map(|(_, uri)| uri.clone())
        })
    };
    let has_image = computed(move || shown().is_some());
    when(has_image, move || {
        image(move || nsh_core::element::ImageSrc::from(shown().unwrap_or_default()))
            .w_full()
            .h_full()
            .object_fit(ResizeMode::Cover)
            .label("Cover")
            .transition_transform()
            .duration(250.0)
            .ease_bezier(0.2, 0.0, 0.0, 1.0)
            .group_hover(|s| s.scale(1.05))
    })
    .otherwise(book_placeholder)
    .into_element()
}

fn collection_sheet(offset: f32, opacity: f32) -> View {
    view()
        .absolute()
        .top(px(offset))
        .left(px(offset))
        .right(px(-offset))
        .bottom(px(-offset))
        .rounded_xl()
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().secondary.opacity(opacity))
}

/// `CollectionCard`: a stack of two offset sheets behind the preview
/// cover, the title and the volume count; pressing it opens the
/// collection.
///
/// When Privacy Mode is enabled in Settings, renders
/// [`collection_card_placeholder`] instead of any real item data.
pub fn collection_card(
    collection: impl Fn() -> Option<Collection> + 'static,
    on_open: Callback<Collection>,
) -> View {
    let state = app();
    let collection: Reader<Option<Collection>> = std::rc::Rc::new(collection);
    view().w(px(CARD_WIDTH)).h(px(CARD_HEIGHT)).child(
        when(
            move || state.privacy_mode.get(),
            collection_card_placeholder,
        )
        .otherwise(move || collection_card_content(collection.clone(), on_open.clone())),
    )
}

fn collection_card_content(
    collection: Reader<Option<Collection>>,
    on_open: Callback<Collection>,
) -> View {
    let files = file_store();
    let backend = backend();
    let collection = computed(move || collection());
    let title =
        move || collection.with(|c| c.as_ref().map(|c| c.title.clone()).unwrap_or_default());
    let count = move || collection.with(|c| c.as_ref().map_or(0, |c| c.file_ids.len()));
    let cover_id = computed(move || collection.with(|c| c.as_ref().and_then(|c| c.cover_file_id)));
    let typeset = computed(move || {
        collection.with(|c| {
            c.as_ref()
                .is_some_and(|c| ui::typeset_covers(&c.schema_slug))
        })
    });
    view()
        .relative()
        .w(px(CARD_WIDTH))
        .h(px(CARD_HEIGHT))
        .group()
        .child(
            button()
                .w_full()
                .h_full()
                .gap_2()
                .p_2()
                .rounded_xl()
                .transition_colors()
                .duration(120.0)
                .ease_out()
                .hover(|s| s.bg(move || theme().secondary.opacity(0.6)))
                .focus_visible(|s| s.outline(px(2.0)).outline_color(move || theme().ring))
                .accessibility_label(move || -> Option<SharedString> {
                    Some(format!("Open {} ({} items)", title(), count()).into())
                })
                .on_press(move || {
                    if let Some(c) = collection.get_untracked() {
                        on_open(c);
                    }
                })
                .child(
                    view()
                        .relative()
                        .w_full()
                        .aspect_ratio(2.0 / 3.0)
                        .child(collection_sheet(6.0, 0.4))
                        .child(collection_sheet(2.0, 0.6))
                        .child(
                            view()
                                .absolute()
                                .top_0()
                                .bottom_0()
                                .left_0()
                                .right_0()
                                .rounded_xl()
                                .overflow_hidden()
                                .border_1()
                                .border_color(move || theme().border)
                                .bg(move || theme().card)
                                .items_center()
                                .justify_center()
                                .child(
                                    when(typeset, move || {
                                        // `NovelCollectionCover`: the preview row
                                        // from the cache, the book icon until the
                                        // page hydrates it.
                                        let file = computed(move || {
                                            cover_id.get().and_then(|id| files.file(id))
                                        });
                                        when(
                                            move || file.with(Option::is_some),
                                            move || novel_cover_of(file, false),
                                        )
                                        .otherwise(book_placeholder)
                                    })
                                    .otherwise(move || {
                                        artwork_cover(backend, move || cover_id.get(), false)
                                    }),
                                ),
                        ),
                )
                .child(
                    view()
                        .gap(px(2.0))
                        .min_w(px(0.0))
                        .px(px(2.0))
                        .child(
                            middle_ellipsis(title)
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM),
                        )
                        .child(
                            ui::mono(move || {
                                let n = count();
                                format!("{n} {}", if n == 1 { "volume" } else { "volumes" })
                            })
                            .text_size(px(11.0))
                            .text_color(move || theme().muted_foreground),
                        ),
                ),
        )
}
