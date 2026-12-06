//! Manga reader top toolbar with Back to library, spread readout, RTL/LTR
//! quick switch, side panel toggles, and direction-aware 2px progress hairline.

use super::session::MangaSession;
use crate::{
    reader::{
        kit::{compact, toggle_tool, tool},
        navigation::ReaderNav,
    },
    ui::{self, BtnSize, Icon, Variant, btn, btn_label, icon},
};
use biblio_core::manga_reader::layout::ReadingDirection;
use nsh_base::theme;
use nsh_core::prelude::*;

/// Minimal toolbar shown while downloading, opening, or displaying an open error.
pub(super) fn minimal_header(nav: ReaderNav, title: String) -> View {
    base_toolbar(
        nav,
        title,
        || false,
        || 0.0,
        view().into_element(),
    )
}

/// Full interactive manga toolbar with spread counter, RTL/LTR switch, and tools.
pub(super) fn header(session: MangaSession) -> View {
    let nav = session.nav;
    let title = session.title.with(|t| t.clone());
    let toggle_pages = move || {
        session.open_settings.set(false);
        session.open_pages.update(|v| *v = !*v);
    };
    let toggle_settings = move || {
        session.open_pages.set(false);
        session.open_settings.update(|v| *v = !*v);
    };

    let tools = view()
        .flex_row()
        .items_center()
        .gap_1p5()
        .window_drag(false)
        .child(when(
            move || !compact(),
            move || {
                ui::mono_label(move || {
                    let spread = session.current_spread().label();
                    let total = session.page_count();
                    SharedString::from(format!("{spread} / {total}"))
                })
                .text_color(move || theme().muted_foreground)
                .mr_2()
            },
        ))
        .child(
            btn(Variant::Outline, BtnSize::Sm)
                .h_8()
                .rounded_lg()
                .accessibility_label("Toggle reading direction")
                .on_press(move || session.toggle_direction())
                .child(btn_label(
                    move || match session.state.get().effective_direction() {
                        ReadingDirection::Rtl => SharedString::from("RTL"),
                        ReadingDirection::Ltr => SharedString::from("LTR"),
                    },
                    BtnSize::Sm,
                )),
        )
        .child(toggle_tool(
            "Pages",
            Icon::LayoutGrid,
            move || session.open_pages.get(),
            toggle_pages,
        ))
        .child(tool("Hide controls", Icon::EyeOff, move || {
            session.hud_visible.set(false)
        }))
        .child(toggle_tool(
            "Reading settings",
            Icon::Settings2,
            move || session.open_settings.get(),
            toggle_settings,
        ))
        .into_element();

    base_toolbar(
        nav,
        title,
        move || session.state.get().effective_direction() == ReadingDirection::Rtl,
        move || session.progress_ratio(),
        tools,
    )
}

fn base_toolbar(
    nav: ReaderNav,
    title: String,
    is_rtl: impl Fn() -> bool + Copy + 'static,
    progress: impl Fn() -> f32 + Copy + 'static,
    right_tools: AnyElement,
) -> View {
    view()
        .test_id("reader-toolbar")
        .flex_col()
        .flex_shrink_0()
        .bg(move || theme().background)
        .child(
            nsh_base::title_bar()
                .h(px(ui::TITLE_BAR_HEIGHT))
                .w_full()
                .child(
                    view()
                        .flex_1()
                        .h_full()
                        .flex_row()
                        .items_center()
                        .gap_3()
                        .pl(move || {
                            if nsh_core::element::desktop::title_bar().left.0 > 0.0 {
                                px(8.0)
                            } else {
                                px(16.0)
                            }
                        })
                        .pr(move || {
                            if nsh_core::element::desktop::title_bar().right.0 > 0.0 {
                                px(8.0)
                            } else {
                                px(16.0)
                            }
                        })
                        .child(
                            view().window_drag(false).child(
                                btn(Variant::Outline, BtnSize::Sm)
                                    .h_8()
                                    .rounded_lg()
                                    .gap_1p5()
                                    .accessibility_label("Back to library")
                                    .on_press(move || nav.back())
                                    .child(icon(Icon::ArrowLeft))
                                    .child(when(
                                        move || !compact(),
                                        move || btn_label("Library", BtnSize::Sm),
                                    )),
                            ),
                        )
                        .child(view().w(px(1.0)).h_4().bg(move || theme().border))
                        .child(
                            ui::serif_text(title)
                                .text_size(px(16.0))
                                .line_height(px(22.0))
                                .number_of_lines(1)
                                .min_w(px(0.0))
                                .flex_1()
                                .role(AccessibilityRole::Header),
                        )
                        .child(right_tools),
                ),
        )
        .child(
            view()
                .h(px(2.0))
                .w_full()
                .flex_row()
                .style_when(is_rtl, |s| s.justify_end())
                .bg(move || theme().border.opacity(0.55))
                .child(
                    view()
                        .test_id("manga-progress-fill")
                        .h_full()
                        .w(move || percentage(progress().clamp(0.0, 1.0)))
                        .bg(move || theme().primary),
                ),
        )
}
