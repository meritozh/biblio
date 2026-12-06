//! Bottom manga scrubber bar with RTL-aware direction arrows, clickable
//! progress track, page/spread readout, and zoom indicator.

use super::session::MangaSession;
use crate::{
    reader::kit::tool,
    ui::{self, Icon},
};
use biblio_core::manga_reader::layout::ReadingDirection;
use nsh_base::{button, theme};
use nsh_core::prelude::*;

/// 44px bottom scrubber bar.
pub(super) fn bar(session: MangaSession) -> View {
    let track_width = signal(320.0_f32);
    let is_rtl = move || session.state.get().effective_direction() == ReadingDirection::Rtl;

    let left_btn = dynamic(move || {
        if is_rtl() {
            tool("Next page", Icon::ArrowLeft, move || session.next_step()).into_element()
        } else {
            tool("Previous page", Icon::ArrowLeft, move || session.prev_step()).into_element()
        }
    });

    let right_btn = dynamic(move || {
        if is_rtl() {
            tool("Previous page", Icon::ArrowRight, move || session.prev_step()).into_element()
        } else {
            tool("Next page", Icon::ArrowRight, move || session.next_step()).into_element()
        }
    });

    let scrub_track = view()
        .flex_1()
        .h(px(24.0))
        .justify_center()
        .cursor_pointer()
        .label("Page scrubber")
        .on_layout(move |b: &Bounds<Points>| {
            if b.size.width.0 > 0.0 {
                track_width.set(b.size.width.0);
            }
        })
        .on_press(move |e: &PressEvent| {
            let w = track_width.get_untracked().max(1.0);
            let ratio = (e.position.x.0 / w).clamp(0.0, 1.0);
            let progress = if session.state.get_untracked().effective_direction()
                == ReadingDirection::Rtl
            {
                1.0 - ratio
            } else {
                ratio
            };
            session.spreads.with_untracked(|spreads| {
                if spreads.is_empty() {
                    return;
                }
                let target_idx = ((progress * (spreads.len() - 1) as f32).round() as usize)
                    .min(spreads.len() - 1);
                session.go_to_page(spreads[target_idx].primary_page());
            });
        })
        .child(
            view()
                .test_id("manga-scrubber-track")
                .h(px(6.0))
                .w_full()
                .rounded_full()
                .overflow_hidden()
                .flex_row()
                .style_when(is_rtl, |s| s.justify_end())
                .bg(move || theme().secondary)
                .border_1()
                .border_color(move || theme().border)
                .child(
                    view()
                        .test_id("manga-scrubber-fill")
                        .h_full()
                        .rounded_full()
                        .w(move || percentage(session.progress_ratio().clamp(0.0, 1.0)))
                        .bg(move || theme().primary),
                ),
        );

    view()
        .test_id("manga-scrubber")
        .h(px(44.0))
        .flex_shrink_0()
        .flex_row()
        .items_center()
        .gap_3()
        .px_4()
        .border_t_1()
        .border_color(move || theme().border)
        .bg(move || theme().card)
        .child(left_btn)
        .child(scrub_track)
        .child(right_btn)
        .child(
            ui::mono_label(move || {
                let spread = session.current_spread().label();
                let total = session.page_count();
                SharedString::from(format!("{spread} / {total}"))
            })
            .text_color(move || theme().muted_foreground)
            .tabular_nums(),
        )
        .child(
            button()
                .px_2()
                .py_1()
                .rounded_md()
                .border_1()
                .border_color(move || theme().border)
                .bg(move || theme().secondary)
                .accessibility_label("Reset zoom")
                .on_press(move || session.zoom_reset())
                .child(
                    ui::mono_label(move || {
                        let pct = (session.zoom.get() * 100.0).round() as u32;
                        SharedString::from(format!("{pct}%"))
                    })
                    .text_size(px(11.0))
                    .text_color(move || theme().foreground)
                    .tabular_nums(),
                ),
        )
}
