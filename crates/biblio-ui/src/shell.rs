//! The window: v0.10.0's `__root.tsx` (`AppShell`) and `CategorySidebar`,
//! with the Text Reader over both when a book is open.

use crate::{
    pages, reader, settings,
    store::{AppState, Route, app},
    ui::{self, Icon, icon, serif_italic},
};
use nsh_base::{button, h_resizable, resizable_panel, theme};
use nsh_core::prelude::*;

/// The sidebar's width range and default (`MIN_WIDTH`, `MAX_WIDTH`,
/// `DEFAULT_WIDTH`).
const SIDEBAR_MIN: f32 = 180.0;
const SIDEBAR_MAX: f32 = 320.0;
const SIDEBAR_DEFAULT: f32 = 240.0;

const NAV_LINKS: [(Route, &str, Icon); 6] = [
    (Route::Categories, "Categories", Icon::LayoutGrid),
    (Route::Schemas, "Schemas", Icon::Shapes),
    (Route::Tags, "Tags", Icon::Tag),
    (Route::Authors, "Authors", Icon::User),
    (Route::Cleanup, "Cleanup", Icon::Sparkles),
    (Route::Prompts, "Prompts", Icon::MessageSquare),
];

/// The sidebar, the page of the current route, and Settings over them.
pub fn shell() -> impl IntoElement {
    let state = AppState::new();
    provide_context(state);
    crate::model::file_store::provide_file_store();
    crate::transfers::provide_transfers();
    let book = reader::provide_reader();
    state.load_schemas();
    state.load_categories();
    view()
        .flex_1()
        .bg(move || theme().background)
        .text_color(move || theme().foreground)
        .child(
            // An open book covers the window. The library stays mounted
            // beneath it, so returning finds it where it was.
            view()
                .flex_1()
                .style_when(move || book.is_open(), |s| s.hidden())
                .child(
                    h_resizable()
                        .flex_1()
                        .handle_class("w-1 hover:bg-primary/10 active:bg-primary/20")
                        .child(
                            resizable_panel()
                                .size(px(SIDEBAR_DEFAULT))
                                .size_range(px(SIDEBAR_MIN)..px(SIDEBAR_MAX))
                                .child(sidebar()),
                        )
                        .child(
                            resizable_panel().child(view().flex_1().overflow_hidden().child(
                                dynamic(move || {
                                    let route = state.route.get();
                                    let _ = state.visit.get();
                                    untracked(|| pages::page(route))
                                }),
                            )),
                        ),
                ),
        )
        .child(reader::layer())
        .child(settings::settings_dialog())
}

fn sidebar() -> impl IntoElement {
    let state = app();
    view()
        .flex_1()
        .bg(move || theme().sidebar)
        .border_r_1()
        .border_color(move || theme().sidebar_border)
        .role(AccessibilityRole::Navigation)
        .label("Category navigation")
        .child(
            // Room for the traffic lights; drags the window.
            view()
                .h_14()
                .flex_row()
                .items_end()
                .px_3()
                .pb_1()
                .window_drag(true)
                .child(
                    serif_italic("Categories")
                        .px_3()
                        .text_size(px(15.0))
                        .text_color(move || theme().muted_foreground),
                ),
        )
        .child(scroll().flex_1().child(view().px_2().pb_2().child(each(
            move || state.categories.get(),
            |c: &biblio_core::commands::Category| c.id,
            move |category, _| category_row(state, category),
        ))))
        .child(
            view()
                .child(ui::ornament().px_4().pt_3().pb_2())
                .child(
                    view().px_1().py_1().children(
                        NAV_LINKS
                            .into_iter()
                            .map(move |(route, label, glyph)| nav_link(state, route, label, glyph)),
                    ),
                )
                .child(view().h(px(1.0)).bg(move || theme().sidebar_border))
                .child(
                    button()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .h_8()
                        .px(px(10.0))
                        .accessibility_label("Settings")
                        .text_color(move || theme().muted_foreground)
                        .hover(|s| {
                            s.bg(move || theme().secondary)
                                .text_color(move || theme().foreground)
                        })
                        .on_press(move || state.set_settings_open(true))
                        .child(icon(Icon::Settings))
                        .child(text("Settings").text_xs().font_weight(FontWeight::MEDIUM)),
                ),
        )
}

fn category_row(
    state: AppState,
    category: ReadSignal<biblio_core::commands::Category>,
) -> impl IntoElement {
    let id = move || category.with(|c| c.id);
    // Only the Library highlights its category; management pages keep the
    // list visible with no row active.
    let active = move || {
        state.route.get() == Route::Library && state.selected_category_id.get() == Some(id())
    };
    button()
        .flex_row()
        .items_center()
        .justify_between()
        .w_full()
        .px_3()
        .py_1p5()
        .rounded_sm()
        .transition_colors()
        .duration(100.0)
        .selected(active)
        .text_color(move || theme().sidebar_foreground)
        .hover(|s| s.bg(move || theme().secondary.opacity(0.6)))
        .style_when(active, |s| {
            s.bg(move || theme().secondary)
                .text_color(move || theme().foreground)
        })
        .on_press(move || state.select_category(id()))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .min_w(px(0.0))
                .child(
                    text(move || category.with(|c| c.icon.clone().unwrap_or_default())).text_sm(),
                )
                .child(
                    text(move || category.with(|c| c.name.clone()))
                        .text_sm()
                        .number_of_lines(1),
                ),
        )
}

fn nav_link(state: AppState, route: Route, label: &'static str, glyph: Icon) -> impl IntoElement {
    let active = move || state.route.get() == route;
    button()
        .flex_row()
        .items_center()
        .gap_2()
        .w_full()
        .px_3()
        .py_1p5()
        .rounded_sm()
        .transition_colors()
        .selected(active)
        .text_color(move || theme().muted_foreground)
        .hover(|s| {
            s.bg(move || theme().secondary.opacity(0.6))
                .text_color(move || theme().foreground)
        })
        .style_when(active, |s| {
            s.bg(move || theme().secondary)
                .text_color(move || theme().foreground)
        })
        .on_press(move || state.navigate(route))
        .child(icon(glyph))
        .child(text(label).text_sm())
}
