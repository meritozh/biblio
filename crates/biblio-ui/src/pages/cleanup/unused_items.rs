//! v0.10.0's `cleanup/UnusedItemsSection`: zero-usage tags or authors as
//! chips with a confirmed "Delete all".

use crate::{
    components::LocalFuture,
    ui::{self, ActionDialog, BtnSize, Icon, Variant},
};
use nsh_base::theme;
use nsh_core::prelude::*;
use std::rc::Rc;

/// One chip.
#[derive(Clone, PartialEq, Debug)]
pub struct Chip {
    pub id: i64,
    pub name: String,
}

/// How many chips show before the "+N more" tail.
const PREVIEW_LIMIT: usize = 12;

/// `UnusedItemsSectionProps`.
pub struct Props {
    /// "Unused tags" / "Unused authors".
    pub title: &'static str,
    pub items: Signal<Vec<Chip>>,
    /// Shown inside each chip: `#` for tags.
    pub chip_prefix: &'static str,
    /// The page's bulk delete is running.
    pub busy: Signal<bool>,
    /// The page's owner, which runs the delete so closing the dialog does
    /// not cancel it.
    pub owner: Owner,
    /// Runs the bulk delete; resolves after the backend answers.
    pub on_delete_all: Rc<dyn Fn() -> LocalFuture<()>>,
}

/// The section; nothing while `items` is empty.
pub fn unused_items_section(props: Props) -> impl IntoElement {
    let Props {
        title,
        items,
        chip_prefix,
        busy,
        owner,
        on_delete_all,
    } = props;
    let confirm_open = signal(false);
    let deleting = signal(false);
    let on_delete_all = stored(on_delete_all);

    let confirm = move || {
        if deleting.get_untracked() {
            return;
        }
        deleting.set(true);
        let done = on_delete_all.with(|f| f());
        owner.run(|| {
            spawn(async move {
                done.await;
                batch(|| {
                    deleting.try_set(false);
                    confirm_open.try_set(false);
                });
            })
        });
    };

    when(
        move || items.with(|i| !i.is_empty()),
        move || {
            view()
                .gap_2()
                .child(
                    view()
                        .flex_row()
                        .items_baseline()
                        .justify_between()
                        .gap_3()
                        .child(
                            text(format!("{title} "))
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(move || theme().foreground)
                                .child(
                                    text(move || format!("· {}", items.with(Vec::len)))
                                        .font_weight(FontWeight::NORMAL)
                                        .text_color(move || theme().muted_foreground),
                                ),
                        )
                        .child(
                            ui::btn(Variant::Outline, BtnSize::Sm)
                                .disabled(move || busy.get() || deleting.get())
                                .on_press(move || confirm_open.set(true))
                                .child(dynamic(move || {
                                    if deleting.get() {
                                        ui::spinner().size(px(14.0)).into_element()
                                    } else {
                                        ui::icon_sized(Icon::Trash2, 14.0).into_element()
                                    }
                                }))
                                .child(ui::btn_label(
                                    move || format!("Delete all {}", items.with(Vec::len)),
                                    BtnSize::Sm,
                                )),
                        ),
                )
                .child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .gap(px(6.0))
                        .child(each(
                            move || {
                                items.with(|i| i.iter().take(PREVIEW_LIMIT).cloned().collect::<Vec<_>>())
                            },
                            |chip: &Chip| chip.id,
                            move |chip, _| {
                                let name = chip.with_untracked(|c| c.name.clone());
                                view()
                                    .flex_row()
                                    .items_center()
                                    .rounded_full()
                                    .border_1()
                                    .border_color(move || theme().border)
                                    .bg(move || theme().secondary.opacity(0.4))
                                    .px(px(10.0))
                                    .py(px(2.0))
                                    .child(
                                        text(format!("{chip_prefix}{name}"))
                                            .text_size(px(11.0))
                                            .text_color(move || theme().muted_foreground),
                                    )
                            },
                        ))
                        .child(text(move || {
                            let overflow = items.with(Vec::len).saturating_sub(PREVIEW_LIMIT);
                            if overflow > 0 {
                                format!("+{overflow} more")
                            } else {
                                String::new()
                            }
                        })
                        .px_2()
                        .py(px(2.0))
                        .text_size(px(11.0))
                        .text_color(move || theme().muted_foreground.opacity(0.8))
                        .style_when(
                            move || items.with(Vec::len) <= PREVIEW_LIMIT,
                            |s| s.hidden(),
                        )),
                )
                .child(ui::action_dialog(
                    confirm_open,
                    move || ActionDialog {
                        title: format!(
                            "Delete {} {}?",
                            items.with_untracked(Vec::len),
                            title.to_lowercase()
                        )
                        .into(),
                        description: ui::modal_description(
                            "This removes them from the library. Files that previously referenced \
                             them are untouched — only the join rows are dropped. This cannot be undone.",
                        ),
                        cancel_label: "Cancel".into(),
                        action_label: Box::new(move || {
                            if deleting.get() {
                                "Deleting…".into()
                            } else {
                                "Delete all".into()
                            }
                        }),
                        action_disabled: Box::new(move || deleting.get()),
                        destructive: false,
                    },
                    confirm,
                    move || {
                        if !deleting.get_untracked() {
                            confirm_open.set(false);
                        }
                    },
                ))
        },
    )
}
