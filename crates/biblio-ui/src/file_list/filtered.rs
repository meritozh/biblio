//! `FilteredFileList.tsx`: the library list scoped by seeded conditions,
//! which the Tags and Authors routes show for one tag or author across
//! every category.

use super::{Callback, FileListProps, Reader, file_list, reader};
use crate::{
    model::{
        FileEntry, SortKey,
        file_store::{FetchFilesParams, fetch_files, file_store, use_view},
        filters::{Condition, Field, Op, conditions_key},
    },
    runtime::backend,
    transfers::transfers,
    ui::{self, Icon, icon_sized},
};
use biblio_core::commands::text_open::Entry;
use biblio_core::commands::{Author, Tag, cache::cache_clear};
use nsh_base::{button, theme};
use nsh_core::prelude::*;
use std::{collections::HashMap, rc::Rc};

const FILES_PAGE_SIZE: i32 = 200;

/// What a [`filtered_file_list`] shows. The edit and delete dialogs are
/// the caller's (v0.10.0 mounted them here through `useFileActions`); so
/// are the tag and author lists that hook loaded.
#[derive(Clone)]
pub struct FilteredFileListProps {
    /// The header title; `None` derives it from the seeded conditions
    /// (`Tag: sci-fi`), else "Filtered files".
    pub title: Option<Reader<SharedString>>,
    /// The back chip's label (`Tags`, `Authors`).
    pub back_label: SharedString,
    /// The back chip's action (v0.10.0's `backHref` link).
    pub on_back: Rc<dyn Fn()>,
    /// The fixed conditions; the user's filter chips AND with them.
    pub seeded_conditions: Reader<Vec<Condition>>,
    /// The view cache key, distinct per page (`tag::3`).
    pub view_key: Reader<String>,
    pub tags: Reader<Vec<Tag>>,
    pub authors: Reader<Vec<Author>>,
    pub on_file_edit: Option<Callback<FileEntry>>,
    pub on_file_delete: Option<Callback<FileEntry>>,
}

/// `deriveTitle`: `Tag: x`, `Tags: a, b`, `Tags: a, b +N more` or
/// `Author: x` for one seeded condition of those shapes; `None` otherwise.
pub fn derive_title(
    seeded: &[Condition],
    tags_by_id: &HashMap<i64, Tag>,
    authors_by_id: &HashMap<i64, Author>,
) -> Option<String> {
    let [c] = seeded else { return None };
    let tag_name = |id: i64| {
        tags_by_id
            .get(&id)
            .map(|t| t.name.clone())
            .unwrap_or_else(|| format!("#{id}"))
    };
    let author_name = |id: i64| {
        authors_by_id
            .get(&id)
            .map(|a| a.name.clone())
            .unwrap_or_else(|| format!("#{id}"))
    };
    match (c.field, c.op) {
        (Field::Tags, Op::Includes) => c.tag_id.map(|id| format!("Tag: {}", tag_name(id))),
        (Field::Tags, Op::IncludesAny) if !c.tag_ids.is_empty() => {
            let names: Vec<String> = c.tag_ids.iter().map(|id| tag_name(*id)).collect();
            Some(match names.len() {
                1 => format!("Tag: {}", names[0]),
                2 | 3 => format!("Tags: {}", names.join(", ")),
                n => format!("Tags: {} +{} more", names[..2].join(", "), n - 2),
            })
        }
        (Field::Authors, Op::Includes) => {
            c.author_id.map(|id| format!("Author: {}", author_name(id)))
        }
        (Field::Authors, Op::IncludesAny) if !c.author_ids.is_empty() => {
            let names: Vec<String> = c.author_ids.iter().map(|id| author_name(*id)).collect();
            Some(match names.len() {
                1 => format!("Author: {}", names[0]),
                2 | 3 => format!("Authors: {}", names.join(", ")),
                n => format!("Authors: {} +{} more", names[..2].join(", "), n - 2),
            })
        }
        _ => None,
    }
}

/// `FilteredFileList`: a header with the back chip, the title and the
/// volume count over a [`file_list`] fetched with the seeded conditions
/// plus the user's, sorted on the server.
pub fn filtered_file_list(props: FilteredFileListProps) -> AnyElement {
    let backend = backend();
    let files = file_store();
    let queues = transfers();
    let sort_by = signal(SortKey::Name);
    let sort_desc = signal(false);
    let extra = signal(Vec::<Condition>::new());
    let loading_more = signal(false);

    let seeded = props.seeded_conditions.clone();
    let effective = computed(move || {
        let mut all = seeded();
        all.extend(extra.get());
        all
    });
    let base_key = props.view_key.clone();
    let sort_key = move || {
        format!(
            "{}::sort={}:{}",
            base_key(),
            sort_by.get(),
            if sort_desc.get() { "desc" } else { "asc" }
        )
    };
    let list_key = sort_key.clone();
    let full_key = move || {
        format!(
            "{}::filters={}",
            sort_key(),
            effective.with(|c| conditions_key(c))
        )
    };
    let params = move |offset: i32| FetchFilesParams {
        sort_by: Some(sort_by.get_untracked()),
        sort_desc: Some(sort_desc.get_untracked()),
        conditions: effective.get_untracked(),
        limit: Some(FILES_PAGE_SIZE),
        offset: Some(offset),
        ..FetchFilesParams::default()
    };
    let handle = use_view(full_key, move || fetch_files(backend, params(0)));

    let load_more = move || {
        if loading_more.get_untracked() {
            return;
        }
        loading_more.set(true);
        let offset = handle.state().ids.len() as i32;
        let request = fetch_files(backend, untracked(|| params(offset)));
        spawn(async move {
            if let Ok(more) = request.await {
                handle.append_more(more);
            }
            let _ = loading_more.try_set(false);
        });
    };

    let names_for = move |ids: &[i64]| -> HashMap<i64, String> {
        files.with_by_id_untracked(|by_id| {
            ids.iter()
                .filter_map(|id| by_id.get(id).map(|f| (*id, f.display_name.clone())))
                .collect()
        })
    };

    let tags = props.tags.clone();
    let authors = props.authors.clone();
    let seeded = props.seeded_conditions.clone();
    let title_override = props.title.clone();
    let title = move || -> SharedString {
        if let Some(title) = &title_override {
            return title();
        }
        let tags_by_id: HashMap<i64, Tag> = tags().into_iter().map(|t| (t.id, t)).collect();
        let authors_by_id: HashMap<i64, Author> =
            authors().into_iter().map(|a| (a.id, a)).collect();
        derive_title(&seeded(), &tags_by_id, &authors_by_id)
            .unwrap_or_else(|| "Filtered files".into())
            .into()
    };
    let total = move || handle.total();
    let back = props.on_back.clone();
    let back_label = props.back_label.clone();

    let book = use_context::<crate::reader::ReaderNav>();
    let list_props = FileListProps {
        ids: reader(move || handle.ids()),
        total: reader(move || Some(handle.total())),
        loading_more: reader(move || loading_more.get()),
        on_load_more: Some(Rc::new(load_more)),
        // The seeded key and the sort: the user's own conditions stay when
        // they change (see the port notes in the module's report).
        filter_key: Rc::new(list_key),
        // As on the Library page: a TXT opens in the reader (or the
        // external application chosen for TXT files).
        on_file_click: Some(Rc::new(move |file: FileEntry| match book {
            Some(book) => book.activate(file.id, file.display_name, Entry::Shelf),
            None => log::info!("File clicked: {}", file.display_name),
        })),
        on_file_edit: props.on_file_edit.clone(),
        on_file_delete: props.on_file_delete.clone(),
        on_bulk_upload: Some(Rc::new(move |ids: Vec<i64>| {
            let names = names_for(&ids);
            queues.uploads.enqueue(ids, names);
        })),
        on_bulk_download: Some(Rc::new(move |ids: Vec<i64>| {
            let names = names_for(&ids);
            queues.downloads.enqueue(ids, names);
        })),
        on_bulk_delete: Some(Rc::new(move |ids: Vec<i64>| {
            let names = names_for(&ids);
            queues.deletes.enqueue(ids, names);
        })),
        on_bulk_clear_cache: Some(Rc::new(move |ids: Vec<i64>| {
            for id in ids {
                backend.run(
                    move |lib| cache_clear(lib, id),
                    move |_| files.patch_file(id, |f| f.local_cache_path = None),
                    move |error| log::error!("Failed to clear cache for file {id}: {error}"),
                );
            }
        })),
        available_tags: props.tags.clone(),
        available_authors: props.authors.clone(),
        sort_by: Some(reader(move || sort_by.get())),
        sort_desc: Some(reader(move || sort_desc.get())),
        on_sort_change: Some(Rc::new(move |key: SortKey, desc: bool| {
            batch(|| {
                sort_by.set(key);
                sort_desc.set(desc);
            })
        })),
        apply_sort: reader(|| false),
        conditions: Some(reader(move || extra.get())),
        on_conditions_change: Some(Rc::new(move |next: Vec<Condition>| extra.set(next))),
        apply_conditions_client_side: reader(|| false),
        gutter_x: 32.0,
        ..FileListProps::default()
    };

    view()
        .flex_1()
        .child(
            view()
                .flex_row()
                .items_end()
                .justify_between()
                .px_8()
                .pt(px(ui::TITLE_BAR_HEIGHT))
                .pb_5()
                .border_b_1()
                .border_color(move || theme().border)
                .window_drag(true)
                .child(
                    view()
                        .flex_row()
                        .items_baseline()
                        .gap_3()
                        .min_w(px(0.0))
                        .child(
                            view().window_drag(false).child(
                                button()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(6.0))
                                    .h_8()
                                    .px_3()
                                    .flex_shrink_0()
                                    .rounded_lg()
                                    .border_1()
                                    .border_color(move || theme().border)
                                    .bg(move || theme().card)
                                    .transition_colors()
                                    .duration(120.0)
                                    .ease_out()
                                    .hover(|s| s.bg(move || theme().secondary))
                                    .accessibility_label(format!("Back to {back_label}"))
                                    .on_press(move || back())
                                    .child(icon_sized(Icon::ArrowLeft, 12.0))
                                    .child(
                                        text(props.back_label.clone())
                                            .text_xs()
                                            .text_color(move || theme().muted_foreground),
                                    ),
                            ),
                        )
                        .child(
                            ui::serif_text(title)
                                .text_size(px(28.0))
                                .line_height(px(36.0))
                                .letter_spacing(px(-0.25))
                                .number_of_lines(1u32)
                                .min_w(px(0.0))
                                .role(AccessibilityRole::Header),
                        )
                        .child(
                            view()
                                .px_2()
                                .py(px(2.0))
                                .flex_shrink_0()
                                .rounded_md()
                                .border_1()
                                .border_color(move || theme().border)
                                .bg(move || theme().card)
                                .child(
                                    ui::mono_label(move || {
                                        let n = total();
                                        format!(
                                            "— {n} {}",
                                            if n == 1 { "volume" } else { "volumes" }
                                        )
                                    })
                                    .label(move || SharedString::from(format!("{} files", total())))
                                    .text_color(move || theme().muted_foreground),
                                ),
                        ),
                ),
        )
        .child(
            view().flex_1().py_6().overflow_hidden().child(
                when(
                    move || handle.loading(),
                    || view().px_8().child(ui::loading_state()),
                )
                .otherwise(move || file_list(list_props.clone())),
            ),
        )
        .into_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tag(id: i64, name: &str) -> Tag {
        Tag {
            id,
            name: name.into(),
            color: None,
            created_at: String::new(),
        }
    }

    #[test]
    fn derives_titles_from_one_seeded_condition() {
        let tags: HashMap<i64, Tag> = [tag(1, "sci-fi"), tag(2, "space"), tag(3, "war")]
            .into_iter()
            .map(|t| (t.id, t))
            .collect();
        let authors = HashMap::new();
        let includes = Condition {
            tag_id: Some(1),
            ..Condition::bare("a", Field::Tags, Op::Includes)
        };
        assert_eq!(
            derive_title(std::slice::from_ref(&includes), &tags, &authors).as_deref(),
            Some("Tag: sci-fi")
        );
        let any = |ids: Vec<i64>| Condition {
            tag_ids: ids,
            ..Condition::bare("b", Field::Tags, Op::IncludesAny)
        };
        assert_eq!(
            derive_title(&[any(vec![2])], &tags, &authors).as_deref(),
            Some("Tag: space")
        );
        assert_eq!(
            derive_title(&[any(vec![1, 2, 9])], &tags, &authors).as_deref(),
            Some("Tags: sci-fi, space, #9")
        );
        assert_eq!(
            derive_title(&[any(vec![1, 2, 3, 9])], &tags, &authors).as_deref(),
            Some("Tags: sci-fi, space +2 more")
        );
        let author = Condition {
            author_id: Some(5),
            ..Condition::bare("c", Field::Authors, Op::Includes)
        };
        assert_eq!(
            derive_title(&[author], &tags, &authors).as_deref(),
            Some("Author: #5")
        );
        let authors_any = |ids: Vec<i64>| Condition {
            author_ids: ids,
            ..Condition::bare("d", Field::Authors, Op::IncludesAny)
        };
        assert_eq!(
            derive_title(&[authors_any(vec![5])], &tags, &authors).as_deref(),
            Some("Author: #5")
        );
        assert_eq!(
            derive_title(&[authors_any(vec![5, 6])], &tags, &authors).as_deref(),
            Some("Authors: #5, #6")
        );
        assert_eq!(
            derive_title(&[authors_any(vec![1, 2, 3, 4])], &tags, &authors).as_deref(),
            Some("Authors: #1, #2 +2 more")
        );
        assert!(derive_title(&[includes.clone(), includes], &tags, &authors).is_none());
    }
}
