//! Page structure shared by every route: `PageHeader`, `EmptyState`,
//! `LoadingState`, the ornament, and banners.

use super::{Icon, icon, icon_sized, mono_label, serif_italic, serif_text};
use nsh_base::theme;
use nsh_core::prelude::*;

/// Unified top chrome band height across the window, sidebar clearance,
/// Library command bar, and Text Reader toolbar.
pub const TITLE_BAR_HEIGHT: f32 = 52.0;

/// macOS window control origin `(x, y)` inside the `52pt` title bar:
/// `x = 16pt` aligns with the sidebar's `px_4` (`16px`) content gutter;
/// `y = 18pt` centers a `16pt` button vertically inside `52pt`.
pub const TRAFFIC_LIGHT_OFFSET: (f32, f32) = (16.0, 18.0);

/// v0.10.0's `PageHeader`: an icon and a serif headline (`headline-lg`:
/// 28px/36px -0.25px) with a monospace hint, controls at the right,
/// `px-8 pb-5 border-b` with `52px` top clearance (`TITLE_BAR_HEIGHT`). The band
/// drags the window, as the Tauri overlay title bar did.
pub fn page_header(
    glyph: Icon,
    title: impl IntoReactive<SharedString>,
    subtitle: Option<Box<dyn Fn() -> SharedString>>,
    actions: Option<AnyElement>,
) -> View {
    view()
        .flex_row()
        .items_end()
        .justify_between()
        .px_8()
        .pt(px(TITLE_BAR_HEIGHT))
        .pb_5()
        .border_b_1()
        .border_color(move || theme().border)
        .window_drag(true)
        .child(
            view()
                .flex_row()
                .items_baseline()
                .gap_3()
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_3()
                        .child(icon_sized(glyph, 22.0).text_color(move || theme().muted_foreground))
                        .child(
                            serif_text(title)
                                .text_size(px(28.0))
                                .line_height(px(36.0))
                                .letter_spacing(px(-0.25))
                                .text_color(move || theme().foreground)
                                .role(AccessibilityRole::Header),
                        ),
                )
                .child(subtitle.map(|hint| {
                    mono_label(move || hint()).text_color(move || theme().muted_foreground)
                })),
        )
        .child(actions.map(|actions| {
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .window_drag(false)
                .child(actions)
        }))
}

/// v0.10.0's `EmptyState`: a large faded icon over a muted message.
pub fn empty_state(glyph: Icon, message: impl IntoReactive<SharedString>) -> View {
    view()
        .items_center()
        .justify_center()
        .py_12()
        .gap_4()
        .child(icon_sized(glyph, 48.0).text_color(move || theme().muted_foreground.opacity(0.5)))
        .child(
            text(message)
                .text_center()
                .text_color(move || theme().muted_foreground),
        )
}

/// v0.10.0's `LoadingState`: a centered muted "Loading...".
pub fn loading_state() -> View {
    view().h_32().items_center().justify_center().child(
        text("Loading...")
            .text_sm()
            .text_color(move || theme().muted_foreground),
    )
}

/// The `.ornament`: a fleuron between two hairlines.
pub fn ornament() -> View {
    let line = || view().flex_1().h(px(1.0)).bg(move || theme().border);
    view()
        .flex_row()
        .items_center()
        .gap_3()
        .opacity(0.6)
        .child(line())
        .child(
            serif_italic("❦")
                .text_xs()
                .text_color(move || theme().muted_foreground),
        )
        .child(line())
}

/// A notice row (`p-4 rounded` with an `AlertCircle`): a title, a hint and
/// an action at the end.
pub fn notice(
    destructive: bool,
    title: &'static str,
    hint: &'static str,
    action: impl IntoElement,
) -> View {
    view()
        .flex_row()
        .items_center()
        .gap_3()
        .p_4()
        .mb_6()
        .rounded_xl()
        .border_1()
        .border_color(move || {
            if destructive {
                theme().destructive.opacity(0.3)
            } else {
                theme().border
            }
        })
        .bg(move || {
            if destructive {
                theme().destructive.opacity(0.06)
            } else {
                theme().card
            }
        })
        .child(icon(Icon::AlertCircle).text_color(move || {
            if destructive {
                theme().destructive
            } else {
                theme().muted_foreground
            }
        }))
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .child(
                    text(title)
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || theme().foreground),
                )
                .child(
                    text(hint)
                        .text_xs()
                        .mt(px(2.0))
                        .text_color(move || theme().muted_foreground),
                ),
        )
        .child(action)
}
