//! `FileListContent.tsx`, `file-list/FileListContentConnected.tsx` and
//! `VirtualGrid.tsx`: the virtualized card grid, file cards or collection
//! cards, with its empty states and the load-more footer.
//!
//! Both grids stay mounted and the one not shown is hidden, so the
//! collection grid keeps its scroll position across a drill-down (what
//! v0.10.0 saved and restored by hand).

use super::{
    Reader,
    cards::{CARD_HEIGHT, CARD_WIDTH, FileCardProps, collection_card, file_card},
    controller::Controller,
};
use crate::{model::ViewMode, ui::spinner};
use biblio_core::commands::file::collections::Collection;
use nsh_base::theme;
use nsh_core::prelude::*;
use std::rc::Rc;

const GRID_GAP: f32 = 16.0;
const GRID_PAD: f32 = 4.0;

/// `colCount`: how many cards fit across `width`, at least one.
pub(crate) fn column_count(width: f32) -> u32 {
    (((width - GRID_PAD * 2.0 + GRID_GAP) / (CARD_WIDTH + GRID_GAP)).floor() as i64).max(1) as u32
}

pub(crate) fn content(c: Controller) -> impl IntoElement {
    let width = signal(0.0_f32);
    let columns = computed(move || column_count(width.get()));
    let show_collections = computed(move || c.show_collections());
    let collections = computed(move || c.read(|p| &p.collections).unwrap_or_default());
    view()
        .flex_1()
        .min_h(px(0.0))
        // A hidden list (under the reader) keeps its columns and its scroll.
        .on_layout(move |bounds: &Bounds<Points>| {
            if bounds.size.width.0 > 0.0 {
                width.set(bounds.size.width.0)
            }
        })
        .child(dynamic(move || {
            let columns = columns.get();
            untracked(|| {
                file_grid(c, columns)
                    .style_when(show_collections, |s| s.hidden())
                    .key(format!("files-{columns}"))
                    .into_element()
            })
        }))
        .child(dynamic(move || {
            let columns = columns.get();
            untracked(|| {
                collection_grid(c, collections, columns)
                    .style_when(move || !show_collections.get(), |s| s.hidden())
                    .key(format!("collections-{columns}"))
                    .into_element()
            })
        }))
}

fn grid_layout(list: VirtualList, columns: u32) -> VirtualList {
    list.columns(columns)
        .estimated_item_size(px(CARD_HEIGHT))
        .content_padding(px(GRID_PAD))
        .row_gap(px(GRID_GAP))
        .column_gap(px(GRID_GAP))
        .flex_1()
}

fn empty_message(message: impl Fn() -> &'static str + 'static) -> View {
    view().h_24().items_center().justify_center().child(
        text(message)
            .text_sm()
            .text_color(move || theme().muted_foreground),
    )
}

fn file_grid(c: Controller, columns: u32) -> VirtualList {
    let has_more = move || {
        let loaded = c.read(|p| &p.ids).len() as i64;
        loaded < c.read(|p| &p.total).unwrap_or(0)
    };
    let loading_more = move || c.read(|p| &p.loading_more);
    let on_edit = c.prop(|p| p.on_file_edit.clone());
    let on_delete = c.prop(|p| p.on_file_delete.clone());
    let list = virtual_list(
        move || c.visible.with(|v| v.ids.len()),
        move |at| {
            let id = computed(move || c.visible.with(|v| v.ids.get(at.index()).copied()));
            let holds = move |held: fn(Controller, i64) -> bool| -> Reader<bool> {
                Rc::new(move || id.get().is_some_and(|id| held(c, id)))
            };
            view().items_start().child(file_card(FileCardProps {
                id: Rc::new(move || id.get()),
                is_selected: holds(|c, id| c.is_selected(id)),
                is_uploading: holds(|c, id| c.queues.uploads.is_in_flight(id)),
                blocked: holds(|c, id| {
                    c.queues.uploads.is_in_flight(id)
                        || c.queues.downloads.is_in_flight(id)
                        || c.queues.deletes.is_in_flight(id)
                }),
                selection_mode: Rc::new(move || c.selection_mode.get()),
                on_card_click: Rc::new(move |file| c.card_click(file)),
                on_toggle_select: Rc::new(move |id| c.toggle_selection(id)),
                on_edit: on_edit.clone(),
                on_delete: on_delete.clone(),
                remote_enabled: Rc::new(move || c.read(|p| &p.remote_enabled)),
            }))
        },
    )
    .keys(move || c.visible.with(|v| v.ids.clone()))
    .empty(empty_message(move || {
        if c.visible.with(|v| v.importable == 0) {
            "No files in library."
        } else {
            "No files match the active filters."
        }
    }))
    .footer(when(loading_more, move || {
        view()
            .flex_row()
            .items_center()
            .justify_center()
            .gap_2()
            .py_3()
            .text_color(move || theme().muted_foreground)
            .child(spinner().size(px(12.0)))
            .child(
                text(move || match c.read(|p| &p.total) {
                    Some(total) => {
                        let shown = c.visible.with(|v| v.ids.len()) as i64;
                        format!("loading {} more…", total - shown)
                    }
                    None => "loading more…".to_owned(),
                })
                .text_xs(),
            )
    }))
    .on_load_more(move || {
        if untracked(has_more) {
            c.load_more();
        }
    })
    .element_ref(&c.files_list);
    grid_layout(list, columns)
}

fn collection_grid(c: Controller, collections: Memo<Vec<Collection>>, columns: u32) -> VirtualList {
    let on_open = c.prop(|p| p.on_open_collection.clone());
    let list = virtual_list(
        move || collections.with(Vec::len),
        move |at| {
            let on_open = on_open.clone();
            view().items_start().child(collection_card(
                move || collections.with(|all| all.get(at.index()).cloned()),
                Rc::new(move |collection| {
                    if let Some(open) = &on_open {
                        open(collection);
                    }
                }),
            ))
        },
    )
    .keys(move || {
        collections.with(|all| {
            all.iter()
                .map(|c| format!("{}:{}", c.mode, c.key))
                .collect::<Vec<_>>()
        })
    })
    .empty(empty_message(move || {
        if c.read(|p| &p.view_mode) == ViewMode::Author {
            "No multi-volume authors in this category yet."
        } else {
            "No series detected — file names look too unique to group."
        }
    }))
    .element_ref(&c.collections_list);
    grid_layout(list, columns)
}

#[cfg(test)]
mod tests {
    use super::column_count;

    #[test]
    fn fits_cards_across_the_width() {
        assert_eq!(column_count(0.0), 1);
        assert_eq!(column_count(380.0), 1);
        // 2 × 180 + 16 + 2 × 4 = 384.
        assert_eq!(column_count(384.0), 2);
        assert_eq!(column_count(1000.0), 5);
    }
}
