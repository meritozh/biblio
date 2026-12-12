//! v0.10.0's `TagManager`: the selected tags as removable chips, and a
//! popover with the paginated picker to add, remove and create tags.

use super::{
    CreateFn, Handler, PaginatedPickerProps, PickerItem, PickerMode, paginated_picker, reader,
    tag_badge, tag_page_fetcher,
};
use crate::runtime::backend;
use crate::ui::{self, BtnSize, Icon, Variant};
use biblio_core::commands::Tag;
use nsh_base::theme;
use nsh_core::prelude::*;
use std::rc::Rc;

/// `TagManagerProps`.
#[derive(Clone)]
pub struct TagManagerProps {
    /// Tags known to the owner, to name the selected chips (tracked). The
    /// picker fetches its own rows, so this may be partial.
    pub tags: Rc<dyn Fn() -> Vec<Tag>>,
    /// The selected ids (tracked).
    pub selected_tag_ids: Rc<dyn Fn() -> Vec<i64>>,
    /// The next whole selection.
    pub on_tag_assign: Rc<dyn Fn(Vec<i64>)>,
    /// Creates a tag from the picker's query; without it the picker offers
    /// no Create row.
    pub on_tag_create: Option<CreateFn<Tag>>,
}

/// The tag selector of the metadata form.
pub fn tag_manager(props: TagManagerProps) -> AnyElement {
    let tags = reader(props.tags.clone());
    let selected_ids = reader(props.selected_tag_ids.clone());
    let assign = Handler::new(props.on_tag_assign.clone());
    let selected_tags = computed(move || {
        let ids = selected_ids.get();
        tags.with(|all| {
            all.iter()
                .filter(|t| ids.contains(&t.id))
                .cloned()
                .collect::<Vec<_>>()
        })
    });
    let remove: Rc<dyn Fn(Tag)> = Rc::new(move |tag: Tag| {
        let next = selected_ids
            .get_untracked()
            .into_iter()
            .filter(|id| *id != tag.id)
            .collect();
        assign.call(next);
    });

    let fetcher = tag_page_fetcher(backend());
    let create: Option<CreateFn<PickerItem>> = props.on_tag_create.clone().map(|create| {
        Rc::new(move |name: String| {
            let created = create(name);
            Box::pin(async move {
                let tag = created.await?;
                Ok(PickerItem {
                    id: tag.id,
                    name: tag.name,
                    color: tag.color,
                })
            }) as super::LocalFuture<_>
        }) as CreateFn<PickerItem>
    });
    let on_toggle = props.on_tag_assign.clone();
    let selected_for_picker = props.selected_tag_ids.clone();

    view()
        .gap_2()
        .child(when(
            move || selected_tags.with(|t| !t.is_empty()),
            move || {
                let remove = remove.clone();
                view().flex_row().flex_wrap().gap(px(6.0)).child(each(
                    selected_tags,
                    |tag: &Tag| tag.id,
                    move |tag, _| tag_badge(tag.get_untracked(), Some(remove.clone()), None),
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
                        if selected_tags.with(|t| t.is_empty()) {
                            "Add tags"
                        } else {
                            "Edit tags"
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
                picker.search_placeholder = "Search or create tag…".into();
                picker.empty_label = "No tags yet".into();
                picker.no_match_label = "No matching tags".into();
                paginated_picker(picker)
            })),
        )
        .into_element()
}

/// The popover's box around a picker (`PopoverContent className="p-0"`).
pub(crate) fn picker_panel(content: impl Fn() -> AnyElement + 'static) -> View {
    view()
        .rounded_xl()
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().popover)
        .text_color(move || theme().popover_foreground)
        .shadow_md()
        .overflow_hidden()
        .child(content())
}
