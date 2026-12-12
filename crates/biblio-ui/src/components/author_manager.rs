//! v0.10.0's `AuthorManager`: the selected authors as removable chips, and a
//! popover with the paginated picker to add, remove and create authors.

use super::{
    CreateFn, Handler, PaginatedPickerProps, PickerItem, PickerMode, author_badge,
    author_page_fetcher, paginated_picker, reader, tag_manager::picker_panel,
};
use crate::runtime::backend;
use crate::ui::{self, BtnSize, Icon, Variant};
use biblio_core::commands::Author;
use nsh_base::theme;
use nsh_core::prelude::*;
use std::rc::Rc;

/// `AuthorManagerProps`.
#[derive(Clone)]
pub struct AuthorManagerProps {
    /// Authors known to the owner, to name the selected chips (tracked). The
    /// picker fetches its own rows, so this may be partial.
    pub authors: Rc<dyn Fn() -> Vec<Author>>,
    /// The selected ids (tracked).
    pub selected_author_ids: Rc<dyn Fn() -> Vec<i64>>,
    /// The next whole selection.
    pub on_author_assign: Rc<dyn Fn(Vec<i64>)>,
    /// Creates an author from the picker's query; without it the picker offers
    /// no Create row.
    pub on_author_create: Option<CreateFn<Author>>,
}

/// The author selector of the metadata form.
pub fn author_manager(props: AuthorManagerProps) -> AnyElement {
    let authors = reader(props.authors.clone());
    let selected_ids = reader(props.selected_author_ids.clone());
    let assign = Handler::new(props.on_author_assign.clone());
    let selected_authors = computed(move || {
        let ids = selected_ids.get();
        authors.with(|all| {
            all.iter()
                .filter(|t| ids.contains(&t.id))
                .cloned()
                .collect::<Vec<_>>()
        })
    });
    let remove: Rc<dyn Fn(Author)> = Rc::new(move |author: Author| {
        let next = selected_ids
            .get_untracked()
            .into_iter()
            .filter(|id| *id != author.id)
            .collect();
        assign.call(next);
    });

    let fetcher = author_page_fetcher(backend());
    let create: Option<CreateFn<PickerItem>> = props.on_author_create.clone().map(|create| {
        Rc::new(move |name: String| {
            let created = create(name);
            Box::pin(async move {
                let author = created.await?;
                Ok(PickerItem {
                    id: author.id,
                    name: author.name,
                    color: None,
                })
            }) as super::LocalFuture<_>
        }) as CreateFn<PickerItem>
    });
    let on_toggle = props.on_author_assign.clone();
    let selected_for_picker = props.selected_author_ids.clone();

    view()
        .gap_2()
        .child(when(
            move || selected_authors.with(|t| !t.is_empty()),
            move || {
                let remove = remove.clone();
                view().flex_row().flex_wrap().gap(px(6.0)).child(each(
                    selected_authors,
                    |author: &Author| author.id,
                    move |author, _| {
                        author_badge(author.get_untracked(), Some(remove.clone()), None)
                    },
                ))
            },
        ))
        .child(
            ui::popover_panel(
                ui::button_with(
                    Variant::Outline,
                    BtnSize::Default,
                    Some(Icon::Plus),
                    move || {
                        if selected_authors.with(|t| t.is_empty()) {
                            "Add authors"
                        } else {
                            "Edit authors"
                        }
                    },
                )
                .self_start()
                .text_color(move || theme().muted_foreground),
            )
            .align(Align::Start)
            .child(picker_panel(move || {
                let mut picker = PaginatedPickerProps::new(
                    PickerMode::Multi,
                    fetcher.clone(),
                    selected_for_picker.clone(),
                );
                picker.on_toggle = Some(on_toggle.clone());
                picker.on_create = create.clone();
                picker.search_placeholder = "Search or create author…".into();
                picker.empty_label = "No authors yet".into();
                picker.no_match_label = "No matching authors".into();
                paginated_picker(picker)
            })),
        )
        .into_element()
}
