//! Left Pages & Chapters drawer: 2-column thumbnail grid and multi-folder
//! chapter index.

use super::session::{MangaSession, PageLoadState};
use crate::ui::{self, Segment, spinner};
use nsh_base::{button, theme};
use nsh_core::prelude::*;

/// Pages / Chapters browser panel.
pub(super) fn panel(session: MangaSession) -> View {
    let sections = session.book.with(|b| b.sections().to_vec());
    let has_chapters = sections.len() >= 2;
    let tab = signal("pages");

    view()
        .flex_1()
        .min_h(px(0.0))
        .child(when(
            move || has_chapters,
            move || {
                view().px_3().pt_3().pb_2().child(ui::segmented(
                    "Browse pages",
                    vec![
                        Segment::new("pages", "Thumbnails"),
                        Segment::new("chapters", "Chapters"),
                    ],
                    move || tab.get(),
                    move |k| tab.set(k),
                ))
            },
        ))
        .child(dynamic(move || match tab.get() {
            "chapters" if has_chapters => {
                let list = sections.clone();
                untracked(|| chapters_list(session, list))
            }
            _ => untracked(|| thumbnails_grid(session)),
        }))
}

fn chapters_list(
    session: MangaSession,
    sections: Vec<biblio_core::manga_reader::archive::MangaSection>,
) -> AnyElement {
    let count = sections.len();
    virtual_list(
        move || count,
        move |at| {
            let sec = sections[at.index()].clone();
            let start = sec.start_page;
            let end = start + sec.page_count;
            let active = move || {
                let cur = session.current_page.get();
                cur >= start && cur < end
            };
            view()
                .px_2()
                .py(px(2.0))
                .child(
                    button()
                        .w_full()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .px_3()
                        .py_2()
                        .rounded_lg()
                        .transition_colors()
                        .duration(120.0)
                        .ease_out()
                        .selected(active)
                        .text_color(move || ui::token("on-surface-variant"))
                        .hover(|s| {
                            s.bg(move || theme().secondary)
                                .text_color(move || theme().foreground)
                        })
                        .style_when(active, |s| {
                            s.bg(move || theme().primary)
                                .text_color(move || theme().primary_foreground)
                        })
                        .accessibility_label(sec.title.clone())
                        .on_press(move || session.go_to_page(start))
                        .child(
                            text(sec.title)
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .number_of_lines(1)
                                .min_w(px(0.0))
                                .flex_1(),
                        )
                        .child(
                            ui::mono_label(format!("{}p", sec.page_count))
                                .text_size(px(11.0))
                                .tabular_nums(),
                        ),
                )
        },
    )
    .flex_1()
    .min_h(px(0.0))
    .estimated_item_size(px(40.0))
    .content_padding_y(px(8.0))
    .into_element()
}

fn thumbnails_grid(session: MangaSession) -> AnyElement {
    let total = session.page_count();
    let row_count = total.div_ceil(2);

    virtual_list(
        move || row_count,
        move |at| {
            let first = at.index() * 2;
            let second = first + 1;
            view()
                .flex_row()
                .gap_2()
                .px_3()
                .py_1()
                .child(thumb_cell(session, first))
                .child(if second < total {
                    thumb_cell(session, second)
                } else {
                    view().flex_1().into_element()
                })
        },
    )
    .flex_1()
    .min_h(px(0.0))
    .estimated_item_size(px(184.0))
    .content_padding_y(px(8.0))
    .into_element()
}

fn thumb_cell(session: MangaSession, page_index: usize) -> AnyElement {
    let active = move || session.current_spread().contains(page_index);
    button()
        .flex_1()
        .min_w(px(0.0))
        .p_1()
        .gap_1()
        .rounded_lg()
        .border_1()
        .border_color(move || {
            if active() {
                theme().primary
            } else {
                theme().border
            }
        })
        .bg(move || {
            if active() {
                ui::token("primary-container")
            } else {
                theme().background
            }
        })
        .accessibility_label(format!("Go to page {}", page_index + 1))
        .on_press(move || session.go_to_page(page_index))
        .child(
            view()
                .w_full()
                .aspect_ratio(2.0 / 3.0)
                .rounded_md()
                .overflow_hidden()
                .bg(move || theme().card)
                .items_center()
                .justify_center()
                .child(dynamic(move || match session.thumbnail_image(page_index) {
                    PageLoadState::Loading => spinner()
                        .size(px(14.0))
                        .text_color(move || theme().muted_foreground)
                        .into_element(),
                    PageLoadState::Failed(_) => ui::mono_label(format!("{}", page_index + 1))
                        .text_color(move || theme().muted_foreground)
                        .into_element(),
                    PageLoadState::Ready(cached) => image(cached.src)
                        .w_full()
                        .h_full()
                        .object_fit(ResizeMode::Contain)
                        .fade_duration(0.0)
                        .into_element(),
                })),
        )
        .child(
            ui::mono_label(format!("{}", page_index + 1))
                .text_size(px(11.0))
                .text_center()
                .tabular_nums()
                .text_color(move || {
                    if active() {
                        ui::token("on-primary-container")
                    } else {
                        theme().muted_foreground
                    }
                }),
        )
        .into_element()
}
