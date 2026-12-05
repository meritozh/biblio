//! v0.10.0's `components/cards/*` (`ComicFileCard`, `NovelFileCard`,
//! `CollectionCard`, `CardField`, `CardStatus`, `FavoriteToggleButton`,
//! `constants`), `NovelCover.tsx` and `MiddleEllipsis.tsx`.

use super::{Callback, Reader, context_menu::file_context_menu};
use crate::{
    model::{
        FileEntry,
        category_schema::{CardFieldKey, schema_for_category_id},
        color_hash::{gradient_from_seed, tag_seed},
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
pub const CARD_HEIGHT: f32 = 280.0;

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
                        .w(px(124.0))
                        .rounded_md()
                        .bg(move || theme().muted_foreground.opacity(0.2)),
                )
                .child(
                    view()
                        .flex_shrink_0()
                        .h(px(10.0))
                        .w(px(76.0))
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
    let is_novel = computed(move || slug.with(|s| s == "novel"));
    let card_fields = computed(move || {
        let category_id = file.with(|f| f.as_ref().and_then(|f| f.category_id));
        state.schemas.with(|schemas| {
            state.categories.with(|categories| {
                schema_for_category_id(schemas, category_id, categories).card_fields
            })
        })
    });

    let click = on_card_click.clone();
    let main = button()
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
                    when(is_novel, move || novel_cover_of(file))
                        .otherwise(move || comic_cover(backend, move || id.get())),
                )
                .child(
                    view()
                        .absolute()
                        .bottom(px(6.0))
                        .left(px(6.0))
                        .child(card_status(
                            move || file.with(|f| f.as_ref().and_then(|f| f.storage_kind.clone())),
                            is_uploading,
                            move || {
                                file.with(|f| {
                                    f.as_ref().is_some_and(|f| {
                                        f.local_cache_path.as_deref().is_some_and(|p| !p.is_empty())
                                    })
                                })
                            },
                        )),
                )
                .child(when(
                    move || slug.with(|s| !s.is_empty()),
                    move || {
                        view()
                            .absolute()
                            .bottom(px(6.0))
                            .right(px(6.0))
                            .px(px(6.0))
                            .py(px(2.0))
                            .rounded_md()
                            .border_1()
                            .border_color(move || theme().border)
                            .bg(move || theme().background.opacity(0.9))
                            .child(
                                ui::mono_label(move || slug.with(|s| s.to_ascii_uppercase()))
                                    .text_size(px(10.0))
                                    .text_color(move || slug.with(|s| ui::schema_color(s))),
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
        (Some(on_edit), Some(on_delete)) => Some(
            view()
                .absolute()
                .top_2()
                .right_2()
                .z_index(10)
                .opacity(0.0)
                .group_hover(|s| s.opacity(1.0))
                .focus_within(|s| s.opacity(1.0))
                .style_when(selection_mode, |s| s.hidden())
                .child(file_context_menu(
                    std::rc::Rc::new(move || file.get()),
                    on_edit,
                    on_delete,
                    remote_enabled,
                )),
        ),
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
            view()
                .absolute()
                .top_2()
                .left_2()
                .z_index(10)
                .size_6()
                .items_center()
                .justify_center()
                .rounded_md()
                .border_1()
                .border_color(move || theme().border.opacity(0.6))
                .bg(move || theme().background.opacity(0.9))
                .transition_colors()
                .duration(120.0)
                .ease_out()
                .shadow_sm()
                .child(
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
                        }),
                )
        }))
        .child(
            view()
                .absolute()
                .top(px(14.0))
                .left(px(14.0))
                .z_index(10)
                .opacity(0.0)
                .group_hover(|s| s.opacity(1.0))
                .focus_within(|s| s.opacity(1.0))
                .style_when(
                    move || file.with(|f| f.as_ref().is_some_and(|f| f.is_favorite)),
                    |s| s.opacity(1.0),
                )
                .style_when(selection_mode, |s| s.hidden())
                .child(favorite_toggle(files, backend, file)),
        )
        .child(menu)
}

/// The slug of a category's schema (`schemaForCategoryId(..).slug`),
/// tracked.
fn schema_slug(state: AppState, category_id: Option<i64>) -> String {
    state.schemas.with(|schemas| {
        state
            .categories
            .with(|categories| schema_for_category_id(schemas, category_id, categories).slug)
    })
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
    #[derive(Clone, Copy, PartialEq)]
    enum Shown {
        Uploading,
        Remote(bool),
        Local,
    }
    let shown = computed(move || {
        if is_uploading() {
            Shown::Uploading
        } else if storage_kind().as_deref() == Some("remote") {
            Shown::Remote(has_local_cache())
        } else {
            Shown::Local
        }
    });
    let badge = || {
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
    dynamic(move || {
        let shown = shown.get();
        untracked(move || match shown {
            Shown::Uploading => badge()
                .label("Uploading")
                .tooltip(ui::hint("Uploading…"))
                .child(
                    spinner()
                        .size(px(14.0))
                        .text_color(move || token("warning")),
                )
                .into_element(),
            Shown::Remote(cached) => {
                let title = if cached {
                    "Synced to cloud · cached locally"
                } else {
                    "Synced to cloud"
                };
                badge()
                    .label(title)
                    .tooltip(ui::hint(title))
                    .child(icon_sized(Icon::Cloud, 14.0).text_color(move || theme().primary))
                    .child(cached.then(|| {
                        view()
                            .absolute()
                            .bottom(px(-2.0))
                            .right(px(-2.0))
                            .size_2()
                            .rounded_full()
                            .border_1()
                            .border_color(move || theme().background)
                            .bg(move || token("success"))
                    }))
                    .into_element()
            }
            Shown::Local => badge()
                .label("Local only")
                .tooltip(ui::hint("Local only"))
                .child(
                    icon_sized(Icon::HardDrive, 14.0).text_color(move || theme().muted_foreground),
                )
                .into_element(),
        })
    })
}

/// `FavoriteToggleButton`: stars or unstars the file, then patches the
/// cached row; a failure is reported with the system alert.
fn favorite_toggle(
    files: FileStore,
    backend: Backend,
    file: Memo<Option<FileEntry>>,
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
    view()
        .tooltip(ui::hint(move || SharedString::from(label())))
        .child(
            button()
                .size_6()
                .items_center()
                .justify_center()
                .rounded_md()
                .border_1()
                .border_color(move || theme().border.opacity(0.6))
                .bg(move || theme().background.opacity(0.9))
                .transition_colors()
                .duration(120.0)
                .ease_out()
                .shadow_sm()
                .hover(|s| s.bg(move || theme().background))
                .focus_visible(|s| s.outline(px(2.0)).outline_color(move || theme().ring))
                .disabled_style(|s| s.opacity(0.7))
                .disabled(is_saving)
                .text_color(move || {
                    if is_favorite() {
                        theme().primary
                    } else {
                        theme().muted_foreground
                    }
                })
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
                })),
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

/// `NovelCover`: the gradient seeded from the file's tags, the title in
/// the serif and the reading progress under it.
pub fn novel_cover(
    tags: impl Fn() -> Vec<Tag> + 'static,
    file_id: impl Fn() -> i64 + 'static,
    display_name: impl Fn() -> String + 'static,
    progress: impl Fn() -> Option<String> + 'static,
) -> View {
    let gradient = computed(move || gradient_from_seed(tag_seed(&tags(), file_id())));
    let progress = computed(move || progress().filter(|p| !p.is_empty()));
    view()
        .relative()
        .w_full()
        .h_full()
        .bg_linear(move || deg(gradient.get().angle))
        .gradient_from(move || AdaptiveColor::from(gradient.get().from))
        .gradient_to(move || AdaptiveColor::from(gradient.get().to))
        .child(
            view()
                .absolute()
                .top_0()
                .bottom_0()
                .left_0()
                .w(px(5.0))
                .bg_linear_to_r()
                .gradient_from(move || AdaptiveColor::from(rgba(0x0000_0033)))
                .gradient_to(move || AdaptiveColor::from(nsh_core::Color::TRANSPARENT)),
        )
        .child(
            view()
                .absolute()
                .top_0()
                .bottom_0()
                .left_0()
                .right_0()
                .items_center()
                .justify_center()
                .gap_2()
                .px_4()
                .py_6()
                .child(
                    ui::serif_text(move || display_name())
                        .text_size(px(15.0))
                        .line_height(px(17.25))
                        .text_center()
                        .number_of_lines(5u32)
                        .text_color(move || theme().foreground.opacity(0.85)),
                )
                .child(when(
                    move || progress.with(Option::is_some),
                    move || {
                        ui::serif_italic(move || progress.get().unwrap_or_default())
                            .text_size(px(11.0))
                            .text_center()
                            .number_of_lines(1u32)
                            .text_color(move || theme().foreground.opacity(0.65))
                    },
                )),
        )
}

fn novel_cover_of(file: Memo<Option<FileEntry>>) -> View {
    novel_cover(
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
    )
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
    view()
        .w(px(CARD_WIDTH))
        .h(px(CARD_HEIGHT))
        .child(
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
    let is_novel =
        computed(move || collection.with(|c| c.as_ref().is_some_and(|c| c.schema_slug == "novel")));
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
                                    when(is_novel, move || {
                                        // `NovelCollectionCover`: the preview row
                                        // from the cache, the book icon until the
                                        // page hydrates it.
                                        let file = computed(move || {
                                            cover_id.get().and_then(|id| files.file(id))
                                        });
                                        when(
                                            move || file.with(Option::is_some),
                                            move || novel_cover_of(file),
                                        )
                                        .otherwise(book_placeholder)
                                    })
                                    .otherwise(move || {
                                        comic_cover(backend, move || cover_id.get())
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
