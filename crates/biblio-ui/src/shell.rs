//! The window: v0.10.0's `__root.tsx` (`AppShell`) and `CategorySidebar`,
//! refined into the Obsidian Archive left vault rail, with the Text Reader
//! over both when a book is open.

use crate::{
    pages, reader, settings,
    store::{AppState, Route, app},
    ui::{self, Icon, icon, mono_label, serif_text},
};
use nsh_base::{button, h_resizable, resizable_panel, theme};
use nsh_core::prelude::*;

/// The sidebar's width range and default (`240px`).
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
    state.load_privacy_mode();
    on_key("mod+,", move |_| {
        if !book.is_open() {
            state.set_settings_open(true);
        }
    });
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

fn rail_section_label(label: &'static str) -> impl IntoElement {
    mono_label(label)
        .text_size(px(11.0))
        .text_color(move || theme().muted_foreground)
        .px_2()
        .pb_1()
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
            // 52px traffic-light clearance band; aligns with the Library command bar.
            view()
                .h(px(ui::TITLE_BAR_HEIGHT))
                .flex_shrink_0()
                .window_drag(true),
        )
        .child(
            // Brand masthead directly below the 52px chrome band.
            view()
                .flex_row()
                .items_center()
                .gap_2p5()
                .py_3()
                .px_4()
                .window_drag(true)
                .child(
                    view()
                        .size_8()
                        .rounded_lg()
                        .border_1()
                        .border_color(move || theme().border)
                        .bg(move || ui::token("primary-container"))
                        .items_center()
                        .justify_center()
                        .text_color(move || theme().primary)
                        .child(icon(Icon::BookOpen)),
                )
                .child(
                    view()
                        .gap(px(2.0))
                        .child(
                            serif_text("Biblio")
                                .text_size(px(16.0))
                                .line_height(px(18.0))
                                .text_color(move || theme().foreground),
                        )
                        .child(
                            mono_label("MEDIA VAULT")
                                .text_size(px(10.0))
                                .text_color(move || theme().muted_foreground),
                        ),
                ),
        )
        .child(
            scroll().flex_1().child(
                view()
                    .px_3()
                    .py_2()
                    .gap_5()
                    .child(
                        view()
                            .gap_1()
                            .child(rail_section_label("COLLECTIONS"))
                            .child(each(
                                move || state.categories.get(),
                                |c: &biblio_core::commands::Category| c.id,
                                move |category, _| category_row(state, category),
                            )),
                    )
                    .child(
                        view()
                            .gap_1()
                            .child(rail_section_label("CURATE"))
                            .children(NAV_LINKS.into_iter().map(move |(route, label, glyph)| {
                                nav_link(state, route, label, glyph)
                            })),
                    ),
            ),
        )
        .child(
            view()
                .p_3()
                .border_t_1()
                .border_color(move || theme().sidebar_border)
                .child(
                    button()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .w_full()
                        .px_3()
                        .py_2()
                        .rounded_lg()
                        .transition_colors()
                        .duration(120.0)
                        .ease_out()
                        .accessibility_label("Settings")
                        .text_color(move || theme().sidebar_foreground)
                        .hover(|s| {
                            s.bg(move || theme().secondary)
                                .text_color(move || theme().foreground)
                        })
                        .on_press(move || state.set_settings_open(true))
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .child(icon(Icon::Settings))
                                .child(text("Settings").text_sm().font_weight(FontWeight::MEDIUM)),
                        )
                        .child(
                            view()
                                .test_id("settings-shortcut")
                                .px(px(7.0))
                                .py(px(2.0))
                                .flex_shrink_0()
                                .rounded_md()
                                .border_1()
                                .border_color(move || theme().border)
                                .bg(move || theme().secondary)
                                .child(
                                    mono_label("⌘,")
                                        .text_size(px(13.0))
                                        .letter_spacing(px(0.6))
                                        .text_color(move || ui::token("on-surface-variant")),
                                ),
                        ),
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
    let icon_view = dynamic(move || {
        let custom = category.with(|c| c.icon.clone().filter(|s| !s.is_empty()));
        let slug = category.with(|c| c.schema_slug.clone());
        untracked(move || match custom {
            Some(glyph) => text(glyph).text_sm().into_element(),
            None => {
                let glyph = match slug.as_str() {
                    "novel" => Icon::BookOpen,
                    "comic" => Icon::Layers,
                    "galgame" => Icon::Sparkles,
                    _ => Icon::Folder,
                };
                icon(glyph)
                    .text_color(move || ui::schema_color(&slug))
                    .into_element()
            }
        })
    });
    button()
        .flex_row()
        .items_center()
        .justify_between()
        .w_full()
        .px_3()
        .py_2()
        .rounded_lg()
        .transition_colors()
        .duration(120.0)
        .ease_out()
        .selected(active)
        .text_color(move || theme().sidebar_foreground)
        .hover(|s| {
            s.bg(move || theme().secondary)
                .text_color(move || theme().foreground)
        })
        .style_when(active, |s| {
            s.bg(move || theme().sidebar_accent)
                .text_color(move || theme().sidebar_accent_foreground)
        })
        .on_press(move || state.select_category(id()))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_2p5()
                .min_w(px(0.0))
                .child(icon_view)
                .child(
                    text(move || category.with(|c| c.name.clone()))
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .number_of_lines(1),
                ),
        )
}

fn nav_link(state: AppState, route: Route, label: &'static str, glyph: Icon) -> impl IntoElement {
    let active = move || state.route.get() == route;
    button()
        .flex_row()
        .items_center()
        .gap_2p5()
        .w_full()
        .px_3()
        .py_2()
        .rounded_lg()
        .transition_colors()
        .duration(120.0)
        .ease_out()
        .selected(active)
        .text_color(move || theme().sidebar_foreground)
        .hover(|s| {
            s.bg(move || theme().secondary)
                .text_color(move || theme().foreground)
        })
        .style_when(active, |s| {
            s.bg(move || theme().sidebar_accent)
                .text_color(move || theme().sidebar_accent_foreground)
        })
        .on_press(move || state.navigate(route))
        .child(icon(glyph))
        .child(text(label).text_sm().font_weight(FontWeight::MEDIUM))
}
